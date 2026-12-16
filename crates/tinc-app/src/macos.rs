//! macOS 原生顶部菜单栏、程序坞菜单、无窗口重开与原生右键菜单。
//!
//! 直接基于 `winit` 已引入的 `objc2` 调用 `AppKit`，不引入额外重型依赖。

#![allow(unsafe_code)]

use std::ffi::{CStr, CString, OsStr, c_char};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::{AnyClass, AnyObject, Bool, Imp, Sel};
use objc2::{Encode, class, ffi, msg_send, sel};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
use winit::window::Window;

use crate::menu::{MenuCommand, PopupEntry};

/// `winit` 0.30 的应用委托类名。
const DELEGATE: &CStr = c"WinitApplicationDelegate";
/// 统一菜单动作名，挂在 `winit` 应用委托上。
const MENU_ACTION: &CStr = c"tincMenuCommand:";

const MOD_SHIFT: usize = 1 << 17;
const MOD_CONTROL: usize = 1 << 18;
const MOD_OPTION: usize = 1 << 19;
const MOD_COMMAND: usize = 1 << 20;

/// 菜单命令回调（主线程调用）。
type CommandHandler = Box<dyn Fn(MenuCommand) + Send + Sync>;

static COMMAND_HANDLER: OnceLock<CommandHandler> = OnceLock::new();

/// 程序坞菜单持有器（仅主线程访问）。
struct DockMenu(Retained<AnyObject>);

// SAFETY: 仅在主线程创建和读取（`applicationDockMenu:` 由 AppKit 在主线程调用）。
unsafe impl Send for DockMenu {}
// SAFETY: 仅在主线程读取，不存在并发可变访问。
unsafe impl Sync for DockMenu {}

static DOCK_MENU: Mutex<Option<DockMenu>> = Mutex::new(None);

/// 系统交来要打开的文件、目录或 `ssh://` 链接时的回调。
type OpenHandler = Box<dyn Fn(Vec<crate::app::OpenTarget>) + Send + Sync>;

static OPEN_HANDLER: OnceLock<OpenHandler> = OnceLock::new();

/// 注册访达「打开方式 → Tinc」、拖到程序坞图标、`ssh://` 链接与「服务 → 在 Tinc 中打开」回调。
///
/// 必须在 `EventLoop::build()` 之后、`run_app` 之前调用，以便冷启动时能收到系统在
/// `applicationDidFinishLaunching:` 之前投递的目标；重复调用会被忽略。
pub fn on_open_files(open: impl Fn(Vec<crate::app::OpenTarget>) + Send + Sync + 'static) {
    if OPEN_HANDLER.set(Box::new(open)).is_err() {
        return;
    }

    type OpenUrls = extern "C-unwind" fn(*mut AnyObject, Sel, *mut AnyObject, *mut AnyObject);
    type OpenService = extern "C-unwind" fn(
        *mut AnyObject,
        Sel,
        *mut AnyObject,
        *mut AnyObject,
        *mut *mut AnyObject,
    );

    extern "C-unwind" fn open_urls(
        _this: *mut AnyObject,
        _cmd: Sel,
        _app: *mut AnyObject,
        urls: *mut AnyObject,
    ) {
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            // SAFETY: `urls` 由 AppKit 传入，非空时为元素均为 `NSURL` 的 `NSArray`。
            let targets = unsafe {
                urls.as_ref()
                    .map(|urls| url_targets(urls))
                    .unwrap_or_default()
            };
            dispatch_open_targets(targets);
        }));
    }

    extern "C-unwind" fn open_service(
        _this: *mut AnyObject,
        _cmd: Sel,
        pasteboard: *mut AnyObject,
        _user_data: *mut AnyObject,
        _error: *mut *mut AnyObject,
    ) {
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            // SAFETY: `pasteboard` 由 AppKit 服务系统传入，在本次调用期间有效。
            let targets = unsafe {
                pasteboard
                    .as_ref()
                    .map(|pb| service_paths(pb))
                    .unwrap_or_default()
                    .into_iter()
                    .map(crate::app::OpenTarget::Path)
                    .collect()
            };
            dispatch_open_targets(targets);
        }));
    }

    let Some(delegate_cls) = AnyClass::get(DELEGATE) else {
        return;
    };

    // SAFETY: 函数指针签名与 Objective-C 类型编码严格一致，且在主线程注册服务提供者。
    unsafe {
        let urls_imp = std::mem::transmute::<OpenUrls, Imp>(open_urls);
        add_raw_method(delegate_cls, sel!(application:openURLs:), urls_imp, c"v@:@@");

        let service_imp = std::mem::transmute::<OpenService, Imp>(open_service);
        if add_raw_method(
            delegate_cls,
            sel!(openInTinc:userData:error:),
            service_imp,
            c"v@:@@^@",
        ) {
            let app: *mut AnyObject = msg_send![class!(NSApplication), sharedApplication];
            if let Some(app) = app.as_ref() {
                let delegate: *mut AnyObject = msg_send![app, delegate];
                if let Some(delegate) = delegate.as_ref() {
                    let () = msg_send![app, setServicesProvider: delegate];
                }
            }
        }
    }
}

fn dispatch_open_targets(targets: Vec<crate::app::OpenTarget>) {
    if !targets.is_empty()
        && let Some(open) = OPEN_HANDLER.get()
    {
        open(targets);
    }
}

/// 取出 `NSArray<NSURL *>` 中的本地文件路径和 `ssh://` 链接，跳过其他网址。
///
/// # Safety
///
/// `urls` 必须是元素均为 `NSURL` 的有效 `NSArray`。
unsafe fn url_targets(urls: &AnyObject) -> Vec<crate::app::OpenTarget> {
    // SAFETY: 由调用方保证 `urls` 有效；`count`、`objectAtIndex:` 与 `absoluteString` 均为公开 API。
    unsafe {
        let count: usize = msg_send![urls, count];
        (0..count)
            .filter_map(|i| {
                let url: *mut AnyObject = msg_send![urls, objectAtIndex: i];
                let url = url.as_ref()?;
                if let Some(path) = files::url_path(url) {
                    return Some(crate::app::OpenTarget::Path(path));
                }
                let text: *mut AnyObject = msg_send![url, absoluteString];
                let text = files::rust_string(text.as_ref()?)?;
                text.get(..6)
                    .is_some_and(|prefix| prefix.eq_ignore_ascii_case("ssh://"))
                    .then_some(crate::app::OpenTarget::SshUrl(text))
            })
            .collect()
    }
}

/// 取出 `NSArray<NSURL *>` 中的本地文件路径。
///
/// # Safety
///
/// `urls` 必须是元素均为 `NSURL` 的有效 `NSArray`。
unsafe fn file_paths(urls: &AnyObject) -> Vec<PathBuf> {
    // SAFETY: 由调用方保证 `urls` 有效；`count` 与 `objectAtIndex:` 为 `NSArray` 公开方法。
    unsafe {
        let count: usize = msg_send![urls, count];
        (0..count)
            .filter_map(|i| {
                let url: *mut AnyObject = msg_send![urls, objectAtIndex: i];
                files::url_path(url.as_ref()?)
            })
            .collect()
    }
}

/// 从服务剪贴板读取本地文件路径。
///
/// # Safety
///
/// `pasteboard` 必须是有效的 `NSPasteboard`。
unsafe fn service_paths(pasteboard: &AnyObject) -> Vec<PathBuf> {
    #[link(name = "AppKit", kind = "framework")]
    unsafe extern "C" {
        static NSPasteboardURLReadingFileURLsOnlyKey: &'static AnyObject;
    }

    // SAFETY: 使用 AppKit 公开 API 读取文件 URL；选项限定只返回 `NSURL` 文件链接。
    unsafe {
        let classes: *mut AnyObject = msg_send![class!(NSArray), arrayWithObject: class!(NSURL)];
        let yes: *mut AnyObject = msg_send![class!(NSNumber), numberWithBool: Bool::YES];
        let options: *mut AnyObject = msg_send![
            class!(NSDictionary),
            dictionaryWithObject: yes,
            forKey: NSPasteboardURLReadingFileURLsOnlyKey
        ];
        let urls: *mut AnyObject =
            msg_send![pasteboard, readObjectsForClasses: classes, options: options];
        urls.as_ref()
            .map(|urls| file_paths(urls))
            .unwrap_or_default()
    }
}

/// 读取系统通用剪贴板中的本地文件路径列表（例如在访达中 `⌘C` 复制的文件或文件夹）。
pub fn clipboard_files() -> Vec<PathBuf> {
    // SAFETY: 主线程调用 AppKit `NSPasteboard.generalPasteboard` 并复用 `service_paths` 读取文件 URL。
    unsafe {
        let pb: *mut AnyObject = msg_send![class!(NSPasteboard), generalPasteboard];
        pb.as_ref().map(|pb| service_paths(pb)).unwrap_or_default()
    }
}

#[link(name = "Quartz", kind = "framework")]
unsafe extern "C" {}

struct QuickLookState {
    urls: Vec<Retained<AnyObject>>,
    temp_files: Vec<PathBuf>,
}

// SAFETY: `QuickLookState` 仅在 macOS 主线程访问（由事件循环与 AppKit Quick Look 回调调用）。
unsafe impl Send for QuickLookState {}
// SAFETY: `QuickLookState` 由 `Mutex` 保护且仅在主线程读写。
unsafe impl Sync for QuickLookState {}

static QUICK_LOOK_STATE: Mutex<QuickLookState> = Mutex::new(QuickLookState {
    urls: Vec::new(),
    temp_files: Vec::new(),
});

static QUICK_LOOK_HOOKED: OnceLock<()> = OnceLock::new();

fn cleanup_temp_files(files: Vec<PathBuf>) {
    for path in files {
        let _ = std::fs::remove_file(path);
    }
}

fn is_preview_temp_file(path: &Path) -> bool {
    let temp_dir = std::env::temp_dir();
    let in_temp = path.starts_with(&temp_dir)
        || std::fs::canonicalize(&temp_dir)
            .ok()
            .is_some_and(|canon| path.starts_with(canon));
    in_temp
        && path
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|name| name.starts_with("tinc-preview-"))
}

fn ensure_quick_look_controller() -> bool {
    let Some(delegate_cls) = AnyClass::get(DELEGATE) else {
        return false;
    };
    QUICK_LOOK_HOOKED.get_or_init(|| {
        type AcceptsImp = extern "C-unwind" fn(*mut AnyObject, Sel, *mut AnyObject) -> Bool;
        type ControlImp = extern "C-unwind" fn(*mut AnyObject, Sel, *mut AnyObject);
        type CountImp = extern "C-unwind" fn(*mut AnyObject, Sel, *mut AnyObject) -> isize;
        type ItemImp =
            extern "C-unwind" fn(*mut AnyObject, Sel, *mut AnyObject, isize) -> *mut AnyObject;

        extern "C-unwind" fn accepts_panel(
            _this: *mut AnyObject,
            _cmd: Sel,
            _panel: *mut AnyObject,
        ) -> Bool {
            Bool::YES
        }

        extern "C-unwind" fn begin_control(
            this: *mut AnyObject,
            _cmd: Sel,
            panel: *mut AnyObject,
        ) {
            // SAFETY: `panel` 由 QuickLookUI 在主线程传入，`this` 为有效的 `WinitApplicationDelegate`。
            unsafe {
                if let Some(panel) = panel.as_ref() {
                    let () = msg_send![panel, setDataSource: this];
                }
            }
        }

        extern "C-unwind" fn end_control(
            _this: *mut AnyObject,
            _cmd: Sel,
            panel: *mut AnyObject,
        ) {
            // SAFETY: `panel` 由 QuickLookUI 在主线程传入，解除数据源绑定并清理临时文件。
            unsafe {
                if let Some(panel) = panel.as_ref() {
                    let () = msg_send![panel, setDataSource: None::<&AnyObject>];
                }
            }
            if let Ok(mut state) = QUICK_LOOK_STATE.lock() {
                state.urls.clear();
                let stale = std::mem::take(&mut state.temp_files);
                cleanup_temp_files(stale);
            }
        }

        extern "C-unwind" fn item_count(
            _this: *mut AnyObject,
            _cmd: Sel,
            _panel: *mut AnyObject,
        ) -> isize {
            QUICK_LOOK_STATE
                .lock()
                .map(|s| s.urls.len() as isize)
                .unwrap_or(0)
        }

        extern "C-unwind" fn item_at(
            _this: *mut AnyObject,
            _cmd: Sel,
            _panel: *mut AnyObject,
            index: isize,
        ) -> *mut AnyObject {
            if index < 0 {
                return std::ptr::null_mut();
            }
            QUICK_LOOK_STATE
                .lock()
                .ok()
                .and_then(|s| s.urls.get(index as usize).cloned())
                .map_or(std::ptr::null_mut(), Retained::autorelease_return)
        }

        let accepts_types = CString::new(format!("{}@:@", Bool::ENCODING)).unwrap_or_default();
        // SAFETY: 所有 Objective-C 方法签名与类型编码均与 `QLPreviewPanelController` /
        // `QLPreviewPanelDataSource` 协议严格一致。
        unsafe {
            add_raw_method(
                delegate_cls,
                sel!(acceptsPreviewPanelControl:),
                std::mem::transmute::<AcceptsImp, Imp>(accepts_panel),
                &accepts_types,
            );
            add_raw_method(
                delegate_cls,
                sel!(beginPreviewPanelControl:),
                std::mem::transmute::<ControlImp, Imp>(begin_control),
                c"v@:@",
            );
            add_raw_method(
                delegate_cls,
                sel!(endPreviewPanelControl:),
                std::mem::transmute::<ControlImp, Imp>(end_control),
                c"v@:@",
            );
            add_raw_method(
                delegate_cls,
                sel!(numberOfPreviewItemsInPreviewPanel:),
                std::mem::transmute::<CountImp, Imp>(item_count),
                c"q@:@",
            );
            add_raw_method(
                delegate_cls,
                sel!(previewPanel:previewItemAtIndex:),
                std::mem::transmute::<ItemImp, Imp>(item_at),
                c"@@:@q",
            );
        }
    });
    true
}

/// 在 Tinc 进程内调起 macOS 原生 Quick Look 悬浮面板（`QLPreviewPanel`）预览指定文件列表。
///
/// 支持图片、PDF、音视频、Office/iWork、代码等系统全部 Quick Look 格式；连续调用时
/// 原地复用并刷新同一面板，按 `Space` / `Esc` 关闭后焦点自动回到终端。
pub fn quick_look_preview(paths: &[PathBuf]) -> bool {
    if paths.is_empty() || !ensure_quick_look_controller() {
        return false;
    }
    let Some(panel_cls) = AnyClass::get(c"QLPreviewPanel") else {
        return false;
    };

    let mut urls = Vec::with_capacity(paths.len());
    let mut temp_files = Vec::new();
    for path in paths {
        let Some(ns_path) = ns_string(&path.to_string_lossy()) else {
            continue;
        };
        // SAFETY: `NSURL fileURLWithPath:` 为 Foundation 公开 API，`retain` 后由 `Retained` 管理。
        let url: Option<Retained<AnyObject>> =
            unsafe { msg_send![class!(NSURL), fileURLWithPath: &*ns_path] };
        if let Some(url) = url {
            urls.push(url);
            if is_preview_temp_file(path) {
                temp_files.push(path.clone());
            }
        }
    }
    if urls.is_empty() {
        return false;
    }

    let stale_temps = if let Ok(mut state) = QUICK_LOOK_STATE.lock() {
        state.urls = urls;
        std::mem::replace(&mut state.temp_files, temp_files)
    } else {
        return false;
    };
    cleanup_temp_files(stale_temps);

    // SAFETY: 主线程调用 QuickLookUI `QLPreviewPanel.sharedPreviewPanel` 公开 API。
    unsafe {
        let panel: *mut AnyObject = msg_send![panel_cls, sharedPreviewPanel];
        let Some(panel) = panel.as_ref() else {
            return false;
        };
        let app: *mut AnyObject = msg_send![class!(NSApplication), sharedApplication];
        if let Some(app) = app.as_ref() {
            let delegate: *mut AnyObject = msg_send![app, delegate];
            if !delegate.is_null() {
                let () = msg_send![panel, setDataSource: delegate];
            }
        }
        let () = msg_send![panel, updateController];
        let () = msg_send![panel, reloadData];
        let () = msg_send![panel, setCurrentPreviewItemIndex: 0isize];
        let () = msg_send![panel, makeKeyAndOrderFront: None::<&AnyObject>];
    }
    true
}

/// 关闭当前显示的 macOS 原生 Quick Look 悬浮面板（若存在）并清理临时预览文件。
pub fn quick_look_close() {
    let Some(panel_cls) = AnyClass::get(c"QLPreviewPanel") else {
        return;
    };
    // SAFETY: 仅在 `sharedPreviewPanelExists` 为真时获取面板并调用 `orderOut:`，避免无谓创建实例。
    unsafe {
        let exists: Bool = msg_send![panel_cls, sharedPreviewPanelExists];
        if exists.as_bool() {
            let panel: *mut AnyObject = msg_send![panel_cls, sharedPreviewPanel];
            if let Some(panel) = panel.as_ref() {
                let () = msg_send![panel, orderOut: None::<&AnyObject>];
            }
        }
    }
    if let Ok(mut state) = QUICK_LOOK_STATE.lock() {
        state.urls.clear();
        let stale = std::mem::take(&mut state.temp_files);
        cleanup_temp_files(stale);
    }
}

/// 读取系统通用剪贴板中的纯文本（`public.utf8-plain-text`）。
pub fn clipboard_text() -> Option<String> {
    let utf8_type = ns_string("public.utf8-plain-text")?;
    // SAFETY: 主线程调用 AppKit `NSPasteboard.generalPasteboard` 与 `stringForType:` 公开 API。
    unsafe {
        let pb: *mut AnyObject = msg_send![class!(NSPasteboard), generalPasteboard];
        let pb = pb.as_ref()?;
        let text: *mut AnyObject = msg_send![pb, stringForType: &*utf8_type];
        files::rust_string(text.as_ref()?)
    }
}

/// 将纯文本写入系统通用剪贴板（`public.utf8-plain-text`）。
pub fn set_clipboard_text(text: &str) -> bool {
    const NS_UTF8_STRING_ENCODING: usize = 4;
    let Some(utf8_type) = ns_string("public.utf8-plain-text") else {
        return false;
    };
    // SAFETY: 使用 `NSString initWithBytes:length:encoding:` 按 UTF-8 字节长度构造（可安全包含 NUL），
    // 再通过 `NSPasteboard` 公开 API `clearContents` + `setString:forType:` 写入系统剪贴板。
    unsafe {
        let alloc: objc2::rc::Allocated<AnyObject> = msg_send![class!(NSString), alloc];
        let ns_text: Option<Retained<AnyObject>> = msg_send![
            alloc,
            initWithBytes: text.as_ptr().cast::<c_void>(),
            length: text.len(),
            encoding: NS_UTF8_STRING_ENCODING
        ];
        let Some(ns_text) = ns_text else {
            return false;
        };
        let pb: *mut AnyObject = msg_send![class!(NSPasteboard), generalPasteboard];
        let Some(pb) = pb.as_ref() else {
            return false;
        };
        let _: isize = msg_send![pb, clearContents];
        let ok: Bool = msg_send![pb, setString: &*ns_text, forType: &*utf8_type];
        ok.as_bool()
    }
}


/// Tinc 的默认 Bundle ID（开发态直接运行二进制时作兜底）。
const TINC_BUNDLE_ID: &str = "com.deeix.tinc";
/// macOS 系统「终端」的 Bundle ID。
const APPLE_TERMINAL_BUNDLE_ID: &str = "com.apple.Terminal";
/// Launch Services `kLSRolesAll`。
const LS_ROLES_ALL: u32 = 0xFFFF_FFFF;
/// 设为默认终端时一并绑定的终端文件类型。
const DEFAULT_TERMINAL_UTIS: [&str; 2] = [
    "com.apple.terminal.shell-script",
    "public.unix-executable",
];

#[link(name = "CoreServices", kind = "framework")]
unsafe extern "C" {
    fn LSCopyDefaultRoleHandlerForContentType(
        content_type: *const AnyObject,
        role: u32,
    ) -> *mut AnyObject;
    fn LSSetDefaultRoleHandlerForContentType(
        content_type: *const AnyObject,
        role: u32,
        handler_bundle_id: *const AnyObject,
    ) -> i32;
    fn LSCopyDefaultHandlerForURLScheme(url_scheme: *const AnyObject) -> *mut AnyObject;
    fn LSSetDefaultHandlerForURLScheme(
        url_scheme: *const AnyObject,
        handler_bundle_id: *const AnyObject,
    ) -> i32;
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFRelease(cf: *const AnyObject);
}

fn current_bundle_id() -> String {
    // SAFETY: `NSBundle.mainBundle.bundleIdentifier` 为 Foundation 公开 API。
    unsafe {
        let bundle: *mut AnyObject = msg_send![class!(NSBundle), mainBundle];
        bundle
            .as_ref()
            .and_then(|b| {
                let id: *mut AnyObject = msg_send![b, bundleIdentifier];
                files::rust_string(id.as_ref()?)
            })
            .filter(|id| !id.is_empty())
            .unwrap_or_else(|| TINC_BUNDLE_ID.to_owned())
    }
}

fn copy_cf_string(raw: *mut AnyObject) -> Option<String> {
    if raw.is_null() {
        return None;
    }
    // SAFETY: `raw` 由 `LSCopy*` 返回且非空，归调用方所有，拷贝后立即 `CFRelease`。
    unsafe {
        let text = raw.as_ref().and_then(|s| files::rust_string(s));
        CFRelease(raw.cast_const());
        text
    }
}

/// 检查 Tinc 当前是否为系统默认终端（`.command` 与 `ssh://` 均指向本应用）。
pub fn is_default_terminal() -> bool {
    let target = current_bundle_id();
    let Some(command_uti) = ns_string(DEFAULT_TERMINAL_UTIS[0]) else {
        return false;
    };
    let Some(ssh_scheme) = ns_string("ssh") else {
        return false;
    };
    // SAFETY: `NSString` 与 `CFStringRef` 免费桥接，调用期间有效；返回值通过 `copy_cf_string` 释放。
    unsafe {
        let uti_handler = copy_cf_string(LSCopyDefaultRoleHandlerForContentType(
            Retained::as_ptr(&command_uti),
            LS_ROLES_ALL,
        ));
        let ssh_handler = copy_cf_string(LSCopyDefaultHandlerForURLScheme(Retained::as_ptr(
            &ssh_scheme,
        )));
        uti_handler.is_some_and(|h| h.eq_ignore_ascii_case(&target))
            && ssh_handler.is_some_and(|h| h.eq_ignore_ascii_case(&target))
    }
}

/// 将 Tinc 设为系统默认终端（`make_default = true`）或恢复为系统「终端」（`false`）。
///
/// 绑定/恢复范围：`.command`（`com.apple.terminal.shell-script`）、Unix 可执行文件
/// （`public.unix-executable`）与 `ssh://` 链接；返回是否全部设置成功。
pub fn set_default_terminal(make_default: bool) -> bool {
    let bundle_id = if make_default {
        current_bundle_id()
    } else {
        APPLE_TERMINAL_BUNDLE_ID.to_owned()
    };
    let Some(handler) = ns_string(&bundle_id) else {
        return false;
    };
    let mut ok = true;
    for uti in DEFAULT_TERMINAL_UTIS {
        if let Some(uti_ns) = ns_string(uti) {
            // SAFETY: `NSString` 与 `CFStringRef` 免费桥接，在调用期间有效。
            let status = unsafe {
                LSSetDefaultRoleHandlerForContentType(
                    Retained::as_ptr(&uti_ns),
                    LS_ROLES_ALL,
                    Retained::as_ptr(&handler),
                )
            };
            if status != 0 {
                ok = false;
            }
        }
    }
    if let Some(ssh_ns) = ns_string("ssh") {
        // SAFETY: `NSString` 与 `CFStringRef` 免费桥接，在调用期间有效。
        let status = unsafe {
            LSSetDefaultHandlerForURLScheme(
                Retained::as_ptr(&ssh_ns),
                Retained::as_ptr(&handler),
            )
        };
        if status != 0 {
            ok = false;
        }
    }
    ok
}

/// 播放一条 macOS 系统提示音（用于「仅提示音」模式，非阻塞）。
pub fn play_notification_sound() {
    // SAFETY: 主线程调用 AppKit `NSSound` 公开 API；未找到指定音效时回退到 `NSBeep`。
    unsafe {
        if let Some(name) = ns_string("Glass") {
            let sound: *mut AnyObject = msg_send![class!(NSSound), soundNamed: &*name];
            if let Some(sound) = sound.as_ref() {
                let _: Bool = msg_send![sound, stop];
                let _: Bool = msg_send![sound, play];
                return;
            }
        }
        #[link(name = "AppKit", kind = "framework")]
        unsafe extern "C" {
            fn NSBeep();
        }
        NSBeep();
    }
}

/// 发送一条 macOS 原生桌面通知（在后台线程异步调用 `osascript`，开发态与 `.app` 均安全可用）。
pub fn post_notification(title: &str, subtitle: &str, body: &str) {
    let title = sanitize_applescript(if title.trim().is_empty() { "Tinc" } else { title }, 120);
    let subtitle = sanitize_applescript(subtitle, 120);
    let body = sanitize_applescript(body, 240);
    let script = if subtitle.is_empty() {
        format!("display notification \"{body}\" with title \"{title}\"")
    } else {
        format!("display notification \"{body}\" with title \"{title}\" subtitle \"{subtitle}\"")
    };
    let _ = std::thread::Builder::new()
        .name("tinc-notify".to_owned())
        .spawn(move || {
            let _ = std::process::Command::new("osascript")
                .args(["-e", &script])
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status();
        });
}

fn sanitize_applescript(input: &str, max_chars: usize) -> String {
    let mut out = String::new();
    for ch in input.chars().take(max_chars) {
        if ch.is_control() {
            if matches!(ch, '\n' | '\r' | '\t') {
                out.push(' ');
            }
            continue;
        }
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            c => out.push(c),
        }
    }
    out.trim().to_owned()
}

/// 判断 `window` 是否为 `winit` 创建的 Tinc 窗口（而非 `NSOpenPanel` / `NSSavePanel` 等系统面板）。
///
/// # Safety
///
/// `window` 必须是有效的 Objective-C 对象，且在主线程调用。
unsafe fn is_winit_window(window: &AnyObject) -> bool {
    const WINDOW: &CStr = c"WinitWindow";
    AnyClass::get(WINDOW).is_some_and(|class| {
        // SAFETY: 由调用方保证 `window` 有效；`isKindOfClass:` 是 `NSObject` 公开方法。
        let kind: Bool = unsafe { msg_send![window, isKindOfClass: class] };
        kind.as_bool()
    })
}

/// 当键盘焦点位于系统面板（如 `NSOpenPanel` 通过 `ViewBridge` 承载的跨进程窗口）或系统原生 `NSText`
/// 控件时，将标准编辑命令（`⌘C`/`⌘V`/`⌘A`）沿 `AppKit` 响应链派发给系统，避免被 Tinc 主菜单截获。
fn dispatch_system_edit_action(cmd: MenuCommand) -> bool {
    let action = match cmd {
        MenuCommand::Copy => sel!(copy:),
        MenuCommand::Paste => sel!(paste:),
        MenuCommand::SelectAll => sel!(selectAll:),
        _ => return false,
    };
    // SAFETY: 在主线程菜单回调中调用 AppKit 公开 API，指针均判空后使用。
    unsafe {
        let app: *mut AnyObject = msg_send![class!(NSApplication), sharedApplication];
        let Some(app) = app.as_ref() else {
            return false;
        };
        let window: *mut AnyObject = msg_send![app, keyWindow];
        let should_forward = window.as_ref().is_some_and(|window| {
            if !is_winit_window(window) {
                return true;
            }
            let responder: *mut AnyObject = msg_send![window, firstResponder];
            responder.as_ref().is_some_and(|responder| {
                let kind: Bool = msg_send![responder, isKindOfClass: class!(NSText)];
                kind.as_bool()
            })
        });
        if should_forward {
            let _: Bool = msg_send![
                app,
                sendAction: action,
                to: None::<&AnyObject>,
                from: None::<&AnyObject>
            ];
            return true;
        }
    }
    false
}

/// 安装 macOS 原生菜单栏、程序坞菜单及无窗口点击 Dock 重开处理。
///
/// 应在事件循环启动后（`resumed` 内）调用一次；重复调用会被忽略。
pub fn install_menus(on_command: impl Fn(MenuCommand) + Send + Sync + 'static) {
    if COMMAND_HANDLER.set(Box::new(on_command)).is_err() {
        return;
    }

    extern "C-unwind" fn menu_command(_this: *mut AnyObject, _cmd: Sel, sender: *mut AnyObject) {
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            // SAFETY: `sender` 是 AppKit 传入的 `NSMenuItem`，在回调期间有效。
            let tag: Option<isize> = unsafe { sender.as_ref().map(|item| msg_send![item, tag]) };
            if let Some(cmd) = tag.and_then(MenuCommand::from_tag) {
                if dispatch_system_edit_action(cmd) {
                    return;
                }
                if let Some(handler) = COMMAND_HANDLER.get() {
                    handler(cmd);
                }
            }
        }));
    }

    extern "C-unwind" fn should_reopen(
        _this: *mut AnyObject,
        _cmd: Sel,
        _app: *mut AnyObject,
        visible: Bool,
    ) -> Bool {
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            if !visible.as_bool()
                && let Some(handler) = COMMAND_HANDLER.get()
            {
                handler(MenuCommand::NewWindow);
            }
        }));
        Bool::YES
    }

    extern "C-unwind" fn should_localize(
        _this: *mut AnyObject,
        _cmd: Sel,
        _app: *mut AnyObject,
    ) -> Bool {
        Bool::NO
    }

    extern "C-unwind" fn dock_menu(
        _this: *mut AnyObject,
        _cmd: Sel,
        _app: *mut AnyObject,
    ) -> *mut AnyObject {
        DOCK_MENU
            .lock()
            .ok()
            .and_then(|g| g.as_ref().map(|m| m.0.clone()))
            .map_or(std::ptr::null_mut(), Retained::autorelease_return)
    }

    let Some(delegate_cls) = AnyClass::get(DELEGATE) else {
        return;
    };

    type ActionImp = extern "C-unwind" fn(*mut AnyObject, Sel, *mut AnyObject);
    type ReopenImp = extern "C-unwind" fn(*mut AnyObject, Sel, *mut AnyObject, Bool) -> Bool;
    type LocalizeImp = extern "C-unwind" fn(*mut AnyObject, Sel, *mut AnyObject) -> Bool;
    type DockImp = extern "C-unwind" fn(*mut AnyObject, Sel, *mut AnyObject) -> *mut AnyObject;

    let reopen_types = CString::new(format!("{0}@:@{0}", Bool::ENCODING)).unwrap_or_default();
    let localize_types = CString::new(format!("{}@:@", Bool::ENCODING)).unwrap_or_default();

    // SAFETY: 所有函数指针签名均与传入的 Objective-C 类型编码严格一致。
    unsafe {
        add_raw_method(
            delegate_cls,
            Sel::register(MENU_ACTION),
            std::mem::transmute::<ActionImp, Imp>(menu_command),
            c"v@:@",
        );
        add_raw_method(
            delegate_cls,
            sel!(applicationShouldHandleReopen:hasVisibleWindows:),
            std::mem::transmute::<ReopenImp, Imp>(should_reopen),
            &reopen_types,
        );
        add_raw_method(
            delegate_cls,
            sel!(applicationShouldAutomaticallyLocalizeKeyEquivalents:),
            std::mem::transmute::<LocalizeImp, Imp>(should_localize),
            &localize_types,
        );
        add_raw_method(
            delegate_cls,
            sel!(applicationDockMenu:),
            std::mem::transmute::<DockImp, Imp>(dock_menu),
            c"@@:@",
        );

        build_main_menu();
    }
}

/// 界面语言切换后原地重建 macOS 原生顶部菜单栏与程序坞菜单。
pub fn rebuild_menus() {
    if COMMAND_HANDLER.get().is_none() {
        return;
    }
    // SAFETY: 仅在主线程事件循环中调用，且 `install_menus` 已完成委托方法注册。
    unsafe {
        let app: *mut AnyObject = msg_send![class!(NSApplication), sharedApplication];
        let Some(app) = app.as_ref() else {
            return;
        };
        let main_menu: *mut AnyObject = msg_send![app, mainMenu];
        if let Some(main_menu) = main_menu.as_ref() {
            let count: isize = msg_send![main_menu, numberOfItems];
            for i in (1..count).rev() {
                let () = msg_send![main_menu, removeItemAtIndex: i];
            }
        }
        build_main_menu();
    }
}


/// 在窗口逻辑坐标 `(x, y)` 处弹出原生 macOS 菜单（统一支持副标题、勾选状态与子菜单）。
///
/// `right_aligned` 为 `true` 时，`(x, y)` 作为菜单右上角坐标，按菜单宽度向左展开；
/// `min_width > 0` 时设置菜单最小宽度（AppKit 点）。
pub fn popup_menu(
    window: &Window,
    x: f32,
    y: f32,
    right_aligned: bool,
    min_width: f32,
    entries: &[PopupEntry],
) {
    let Some(view) = ns_view(window) else {
        return;
    };
    // SAFETY: 在主线程操作 AppKit 公开 API；`view` 在 `window` 存活期间有效。
    unsafe {
        let app: *mut AnyObject = msg_send![class!(NSApplication), sharedApplication];
        let Some(app) = app.as_ref() else {
            return;
        };
        let delegate: *mut AnyObject = msg_send![app, delegate];
        let Some(delegate) = delegate.as_ref() else {
            return;
        };
        let Some(menu) = new_menu("") else {
            return;
        };
        let () = msg_send![&*menu, setAutoenablesItems: false];
        populate_popup_menu(&menu, entries, delegate);
        if min_width > 0.0 {
            let () = msg_send![&*menu, setMinimumWidth: f64::from(min_width)];
        }
        let mut at_x = f64::from(x);
        if right_aligned {
            let size: CGSize = msg_send![&*menu, size];
            at_x -= size.width;
        }
        let point = CGPoint::new(at_x, f64::from(y));
        let _: bool = msg_send![
            &*menu,
            popUpMenuPositioningItem: None::<&AnyObject>,
            atLocation: point,
            inView: view
        ];
    }
}

unsafe fn populate_popup_menu(
    menu: &AnyObject,
    entries: &[PopupEntry],
    delegate: &AnyObject,
) {
    // SAFETY: 调用方保证 `menu` 与 `delegate` 在主线程有效。
    unsafe {
        for entry in entries {
            match entry {
                PopupEntry::Separator => add_separator(menu),
                PopupEntry::Item {
                    title,
                    subtitle,
                    command,
                    enabled,
                    checked,
                } => {
                    let (key, mask) = shortcut_for(*command);
                    if let Some(mi) =
                        add_cmd_item(menu, title, *command, key, mask, delegate)
                    {
                        let () = msg_send![&*mi, setEnabled: *enabled];
                        if *checked {
                            let () = msg_send![&*mi, setState: 1isize];
                        }
                        if let Some(sub) = subtitle.as_deref() {
                            set_item_subtitle(&mi, title, sub);
                        }
                    }
                }
                PopupEntry::Submenu { title, items } => {
                    if let Some(sub) = new_menu(title) {
                        let () = msg_send![&*sub, setAutoenablesItems: false];
                        populate_popup_menu(&sub, items, delegate);
                        append_submenu(menu, title, &sub);
                    }
                }
            }
        }
    }
}

/// 弹出原生 macOS 目录选择器，返回用户选择的本地目录路径。
pub fn pick_folder(initial: Option<&Path>) -> Option<PathBuf> {
    // SAFETY: 主线程调用 AppKit `NSOpenPanel` 公开 API；`NSModalResponseOK == 1`。
    unsafe {
        let panel: *mut AnyObject = msg_send![class!(NSOpenPanel), openPanel];
        let panel = panel.as_ref()?;
        let () = msg_send![panel, setCanChooseFiles: false];
        let () = msg_send![panel, setCanChooseDirectories: true];
        let () = msg_send![panel, setAllowsMultipleSelection: false];
        let () = msg_send![panel, setCanCreateDirectories: true];
        if let Some(dir) = initial.filter(|p| p.is_dir())
            && let Some(ns_dir) = ns_string(&dir.to_string_lossy())
        {
            let url: *mut AnyObject = msg_send![class!(NSURL), fileURLWithPath: &*ns_dir];
            if !url.is_null() {
                let () = msg_send![panel, setDirectoryURL: url];
            }
        }
        let response: isize = msg_send![panel, runModal];
        if response != 1 {
            return None;
        }
        let url: *mut AnyObject = msg_send![panel, URL];
        files::url_path(url.as_ref()?)
    }
}

/// 返回命令对应的标准菜单快捷键 `(keyEquivalent, modifierMask)`。
fn shortcut_for(command: MenuCommand) -> (&'static str, usize) {
    match command {
        MenuCommand::Settings => (",", MOD_COMMAND),
        MenuCommand::NewTab => ("t", MOD_COMMAND),
        MenuCommand::NewWindow => ("n", MOD_COMMAND),
        MenuCommand::SplitRight => ("d", MOD_COMMAND),
        MenuCommand::SplitDown => ("d", MOD_COMMAND | MOD_SHIFT),
        MenuCommand::ToggleZoomPane => ("\r", MOD_COMMAND | MOD_SHIFT),
        MenuCommand::EqualizeSplits => ("=", MOD_COMMAND | MOD_OPTION),
        MenuCommand::SwapPaneNext => ("o", MOD_COMMAND | MOD_OPTION),
        MenuCommand::DetachPane => ("d", MOD_COMMAND | MOD_CONTROL | MOD_SHIFT),
        MenuCommand::ToggleBroadcastInput => ("i", MOD_COMMAND | MOD_OPTION),
        MenuCommand::ToggleQuickTerminal => ("", 0),
        MenuCommand::ToggleAgentPanel => ("a", MOD_COMMAND | MOD_SHIFT),
        MenuCommand::ToggleLockPane => ("l", MOD_COMMAND | MOD_SHIFT),
        MenuCommand::SendToAgent => ("e", MOD_COMMAND | MOD_SHIFT),
        MenuCommand::ClosePane | MenuCommand::CloseTab(_) => ("w", MOD_COMMAND),
        MenuCommand::CloseWindow => ("w", MOD_COMMAND | MOD_SHIFT),
        MenuCommand::Copy => ("c", MOD_COMMAND),
        MenuCommand::Cut => ("x", MOD_COMMAND),
        MenuCommand::Paste => ("v", MOD_COMMAND),
        MenuCommand::SelectAll => ("a", MOD_COMMAND),
        MenuCommand::Find => ("f", MOD_COMMAND),
        MenuCommand::GlobalFind => ("f", MOD_COMMAND | MOD_SHIFT),
        MenuCommand::Clear => ("k", MOD_COMMAND),
        MenuCommand::ZoomIn => ("=", MOD_COMMAND),
        MenuCommand::ZoomOut => ("-", MOD_COMMAND),
        MenuCommand::ZoomReset => ("0", MOD_COMMAND),
        MenuCommand::PrevTab => ("[", MOD_COMMAND | MOD_SHIFT),
        MenuCommand::NextTab => ("]", MOD_COMMAND | MOD_SHIFT),
        MenuCommand::PrevPane => ("[", MOD_COMMAND),
        MenuCommand::NextPane => ("]", MOD_COMMAND),
        MenuCommand::FocusPaneLeft => ("\u{F702}", MOD_COMMAND | MOD_OPTION),
        MenuCommand::FocusPaneRight => ("\u{F703}", MOD_COMMAND | MOD_OPTION),
        MenuCommand::FocusPaneUp => ("\u{F700}", MOD_COMMAND | MOD_OPTION),
        MenuCommand::FocusPaneDown => ("\u{F701}", MOD_COMMAND | MOD_OPTION),
        MenuCommand::PrevBlock => ("\u{F700}", MOD_COMMAND),
        MenuCommand::NextBlock => ("\u{F701}", MOD_COMMAND),
        MenuCommand::FoldOutput => ("[", MOD_COMMAND | MOD_OPTION),
        MenuCommand::UnfoldOutput => ("]", MOD_COMMAND | MOD_OPTION),
        MenuCommand::NextAttention => (".", MOD_COMMAND | MOD_SHIFT),
        MenuCommand::ReopenClosedTab => ("t", MOD_COMMAND | MOD_SHIFT),
        MenuCommand::Shortcuts
        | MenuCommand::About
        | MenuCommand::OpenGitHub
        | MenuCommand::CheckForUpdates
        | MenuCommand::RenameTab(_)
        | MenuCommand::NewTabWithShell(_)
        | MenuCommand::CopyCommand(_)
        | MenuCommand::CopyOutput(_)
        | MenuCommand::RerunCommand(_)
        | MenuCommand::SendBlockToAgent(_)
        | MenuCommand::UiFontDefault
        | MenuCommand::UiFont(_)
        | MenuCommand::UiFallbackFont(_)
        | MenuCommand::TermFontDefault
        | MenuCommand::TermFont(_)
        | MenuCommand::TermFallbackFont(_)
        | MenuCommand::DefaultShellSystem
        | MenuCommand::DefaultShell(_)
        | MenuCommand::StartFolderDefault
        | MenuCommand::StartFolderChoose
        | MenuCommand::AttachHcMenu
        | MenuCommand::AttachHcTerminal(_)
        | MenuCommand::CopyHcAddress(_)
        | MenuCommand::RemoteHcMachinesMenu
        | MenuCommand::NewHcTabOnMachine(_)
        | MenuCommand::ConnectSshHost(_)
        | MenuCommand::PickSearchHistory(_)
        | MenuCommand::ClearSearchHistory
        | MenuCommand::TogglePinTab(_)
        | MenuCommand::DuplicateTab(_)
        | MenuCommand::CloseOtherTabs(_)
        | MenuCommand::SettingChoice(_) => ("", 0),
    }
}

/// 构建完整顶部菜单栏与程序坞菜单。
///
/// # Safety
///
/// 只能在主线程调用，且 `MENU_ACTION` 已注册在应用委托类上。
unsafe fn build_main_menu() {
    use crate::i18n::tr;

    // SAFETY: 全部为 AppKit 主线程公开 API，指针均判空后使用。
    unsafe {
        let app: *mut AnyObject = msg_send![class!(NSApplication), sharedApplication];
        let Some(app) = app.as_ref() else {
            return;
        };
        let delegate: *mut AnyObject = msg_send![app, delegate];
        let main_menu: *mut AnyObject = msg_send![app, mainMenu];
        let (Some(delegate), Some(main_menu)) = (delegate.as_ref(), main_menu.as_ref()) else {
            return;
        };

        // 1. 本地化「Tinc」应用菜单（并将「关于」改绑到设置关于页），首次安装时插入「设置… ⌘,」，重建时原地更新标题。
        let app_item: *mut AnyObject = msg_send![main_menu, itemAtIndex: 0isize];
        if let Some(app_item) = app_item.as_ref() {
            let app_menu: *mut AnyObject = msg_send![app_item, submenu];
            if let Some(app_menu) = app_menu.as_ref() {
                let (has_settings, has_check_updates) = localize_app_menu(app_menu, app, delegate);
                if !has_check_updates
                    && let Some(check) = make_cmd_item(
                        tr("检查更新…", "Check for Updates…"),
                        MenuCommand::CheckForUpdates,
                        "",
                        0,
                        delegate,
                    )
                {
                    let count: isize = msg_send![app_menu, numberOfItems];
                    let index = count.min(1);
                    let () = msg_send![app_menu, insertItem: &*check, atIndex: index];
                }
                if !has_settings
                    && let Some(settings) = make_cmd_item(
                        tr("设置…", "Settings…"),
                        MenuCommand::Settings,
                        ",",
                        MOD_COMMAND,
                        delegate,
                    )
                {
                    let count: isize = msg_send![app_menu, numberOfItems];
                    let index = count.min(3);
                    let () = msg_send![app_menu, insertItem: &*settings, atIndex: index];
                    let sep: *mut AnyObject = msg_send![class!(NSMenuItem), separatorItem];
                    if let Some(sep) = sep.as_ref() {
                        let () = msg_send![app_menu, insertItem: sep, atIndex: index + 1];
                    }
                }
            }
        }

        // 2. 「Shell」菜单：按「新建 / 分屏 / 输入与 Agent / herdr-core / 关闭」分组整理。
        if let Some(menu) = new_menu("Shell") {
            // 新建
            add_cmd_item(&menu, tr("新建标签", "New Tab"), MenuCommand::NewTab, "t", MOD_COMMAND, delegate);
            add_cmd_item(&menu, tr("新建窗口", "New Window"), MenuCommand::NewWindow, "n", MOD_COMMAND, delegate);

            // 分屏
            add_separator(&menu);
            add_cmd_item(&menu, tr("向右拆分终端", "Split Right"), MenuCommand::SplitRight, "d", MOD_COMMAND, delegate);
            add_cmd_item(
                &menu,
                tr("向下拆分终端", "Split Down"),
                MenuCommand::SplitDown,
                "d",
                MOD_COMMAND | MOD_SHIFT,
                delegate,
            );

            // 输入与 Agent
            add_separator(&menu);
            add_cmd_item(
                &menu,
                tr("广播输入到所有窗格", "Broadcast Input to All Panes"),
                MenuCommand::ToggleBroadcastInput,
                "i",
                MOD_COMMAND | MOD_OPTION,
                delegate,
            );
            let lock_title = tr("锁定 / 解锁当前窗格", "Lock / Unlock Current Pane");
            if let Some(mi) = add_cmd_item(
                &menu,
                lock_title,
                MenuCommand::ToggleLockPane,
                "l",
                MOD_COMMAND | MOD_SHIFT,
                delegate,
            ) {
                set_item_subtitle(&mi, lock_title, tr("防止外部写入", "Prevent external writes"));
            }
            add_cmd_item(
                &menu,
                tr("发送选区 / 命令给 Agent", "Send Selection / Command to Agent"),
                MenuCommand::SendToAgent,
                "e",
                MOD_COMMAND | MOD_SHIFT,
                delegate,
            );

            // herdr-core
            add_separator(&menu);
            if let Some(hc_menu) = new_menu("herdr-core") {
                add_cmd_item(
                    &hc_menu,
                    tr("附加到运行中终端…", "Attach to Running Terminal…"),
                    MenuCommand::AttachHcMenu,
                    "",
                    0,
                    delegate,
                );
                add_cmd_item(
                    &hc_menu,
                    tr("在远程机器新建终端…", "New Terminal on Remote Machine…"),
                    MenuCommand::RemoteHcMachinesMenu,
                    "",
                    0,
                    delegate,
                );
                append_submenu(&menu, "herdr-core", &hc_menu);
            }

            // 关闭
            add_separator(&menu);
            add_cmd_item(&menu, tr("关闭窗格", "Close Pane"), MenuCommand::ClosePane, "w", MOD_COMMAND, delegate);
            add_cmd_item(
                &menu,
                tr("关闭窗口", "Close Window"),
                MenuCommand::CloseWindow,
                "w",
                MOD_COMMAND | MOD_SHIFT,
                delegate,
            );
            append_submenu(main_menu, "Shell", &menu);
        }

        // 3. 「编辑」菜单。
        let edit_title = tr("编辑", "Edit");
        if let Some(menu) = new_menu(edit_title) {
            add_cmd_item(&menu, tr("剪切", "Cut"), MenuCommand::Cut, "x", MOD_COMMAND, delegate);
            add_cmd_item(&menu, tr("复制", "Copy"), MenuCommand::Copy, "c", MOD_COMMAND, delegate);
            add_cmd_item(&menu, tr("粘贴", "Paste"), MenuCommand::Paste, "v", MOD_COMMAND, delegate);
            add_cmd_item(&menu, tr("全选", "Select All"), MenuCommand::SelectAll, "a", MOD_COMMAND, delegate);
            add_separator(&menu);
            add_cmd_item(&menu, tr("查找…", "Find…"), MenuCommand::Find, "f", MOD_COMMAND, delegate);
            add_cmd_item(
                &menu,
                tr("全局查找…", "Global Find…"),
                MenuCommand::GlobalFind,
                "f",
                MOD_COMMAND | MOD_SHIFT,
                delegate,
            );
            add_cmd_item(&menu, tr("清屏", "Clear"), MenuCommand::Clear, "k", MOD_COMMAND, delegate);
            add_separator(&menu);
            add_responder_item(&menu, tr("开始听写…", "Start Dictation…"), sel!(startDictation:), "", 0);
            add_responder_item(
                &menu,
                tr("表情与符号", "Emoji & Symbols"),
                sel!(orderFrontCharacterPalette:),
                " ",
                MOD_CONTROL | MOD_COMMAND,
            );
            append_submenu(main_menu, edit_title, &menu);
        }

        // 4. 「视图」菜单：按「面板与关注 / 标签与窗格 / 命令与输出 / 显示缩放」分组整理。
        let view_title = tr("视图", "View");
        if let Some(menu) = new_menu(view_title) {
            // 面板与关注
            add_cmd_item(
                &menu,
                tr("Agent 面板", "Agent Panel"),
                MenuCommand::ToggleAgentPanel,
                "a",
                MOD_COMMAND | MOD_SHIFT,
                delegate,
            );
            add_cmd_item(
                &menu,
                tr("跳到需要关注的终端", "Jump to Terminal Needing Attention"),
                MenuCommand::NextAttention,
                ".",
                MOD_COMMAND | MOD_SHIFT,
                delegate,
            );
            add_cmd_item(
                &menu,
                tr("显示 / 隐藏下拉终端", "Show / Hide Quick Terminal"),
                MenuCommand::ToggleQuickTerminal,
                "",
                0,
                delegate,
            );

            // 标签与窗格
            add_separator(&menu);
            add_cmd_item(
                &menu,
                tr("上一个标签", "Previous Tab"),
                MenuCommand::PrevTab,
                "[",
                MOD_COMMAND | MOD_SHIFT,
                delegate,
            );
            add_cmd_item(
                &menu,
                tr("下一个标签", "Next Tab"),
                MenuCommand::NextTab,
                "]",
                MOD_COMMAND | MOD_SHIFT,
                delegate,
            );
            add_cmd_item(
                &menu,
                tr("放大 / 还原当前窗格", "Zoom / Restore Current Pane"),
                MenuCommand::ToggleZoomPane,
                "\r",
                MOD_COMMAND | MOD_SHIFT,
                delegate,
            );
            add_cmd_item(
                &menu,
                tr("均分窗格", "Equalize Panes"),
                MenuCommand::EqualizeSplits,
                "=",
                MOD_COMMAND | MOD_OPTION,
                delegate,
            );
            add_cmd_item(
                &menu,
                tr("与下一窗格互换位置", "Swap with Next Pane"),
                MenuCommand::SwapPaneNext,
                "o",
                MOD_COMMAND | MOD_OPTION,
                delegate,
            );
            add_cmd_item(
                &menu,
                tr("拆出为独立标签", "Detach Pane to New Tab"),
                MenuCommand::DetachPane,
                "d",
                MOD_COMMAND | MOD_CONTROL | MOD_SHIFT,
                delegate,
            );
            let switch_pane_title = tr("切换窗格", "Switch Pane");
            if let Some(pane_menu) = new_menu(switch_pane_title) {
                add_cmd_item(
                    &pane_menu,
                    tr("上一个窗格", "Previous Pane"),
                    MenuCommand::PrevPane,
                    "[",
                    MOD_COMMAND,
                    delegate,
                );
                add_cmd_item(
                    &pane_menu,
                    tr("下一个窗格", "Next Pane"),
                    MenuCommand::NextPane,
                    "]",
                    MOD_COMMAND,
                    delegate,
                );
                add_separator(&pane_menu);
                add_cmd_item(
                    &pane_menu,
                    tr("切换到左侧窗格", "Focus Left Pane"),
                    MenuCommand::FocusPaneLeft,
                    "\u{F702}",
                    MOD_COMMAND | MOD_OPTION,
                    delegate,
                );
                add_cmd_item(
                    &pane_menu,
                    tr("切换到右侧窗格", "Focus Right Pane"),
                    MenuCommand::FocusPaneRight,
                    "\u{F703}",
                    MOD_COMMAND | MOD_OPTION,
                    delegate,
                );
                add_cmd_item(
                    &pane_menu,
                    tr("切换到上方窗格", "Focus Upper Pane"),
                    MenuCommand::FocusPaneUp,
                    "\u{F700}",
                    MOD_COMMAND | MOD_OPTION,
                    delegate,
                );
                add_cmd_item(
                    &pane_menu,
                    tr("切换到下方窗格", "Focus Lower Pane"),
                    MenuCommand::FocusPaneDown,
                    "\u{F701}",
                    MOD_COMMAND | MOD_OPTION,
                    delegate,
                );
                append_submenu(&menu, switch_pane_title, &pane_menu);
            }

            // 命令与输出
            add_separator(&menu);
            add_cmd_item(
                &menu,
                tr("上一个命令", "Previous Command"),
                MenuCommand::PrevBlock,
                "\u{F700}",
                MOD_COMMAND,
                delegate,
            );
            add_cmd_item(
                &menu,
                tr("下一个命令", "Next Command"),
                MenuCommand::NextBlock,
                "\u{F701}",
                MOD_COMMAND,
                delegate,
            );
            add_cmd_item(
                &menu,
                tr("折叠输出", "Fold Output"),
                MenuCommand::FoldOutput,
                "[",
                MOD_COMMAND | MOD_OPTION,
                delegate,
            );
            add_cmd_item(
                &menu,
                tr("展开输出", "Unfold Output"),
                MenuCommand::UnfoldOutput,
                "]",
                MOD_COMMAND | MOD_OPTION,
                delegate,
            );

            // 显示缩放
            add_separator(&menu);
            add_cmd_item(&menu, tr("放大", "Zoom In"), MenuCommand::ZoomIn, "=", MOD_COMMAND, delegate);
            add_cmd_item(&menu, tr("缩小", "Zoom Out"), MenuCommand::ZoomOut, "-", MOD_COMMAND, delegate);
            add_cmd_item(&menu, tr("实际大小", "Actual Size"), MenuCommand::ZoomReset, "0", MOD_COMMAND, delegate);

            append_submenu(main_menu, view_title, &menu);
        }

        // 5. 「窗口」菜单（交给 AppKit 自动维护窗口列表）。
        let window_title = tr("窗口", "Window");
        if let Some(menu) = new_menu(window_title) {
            add_responder_item(
                &menu,
                tr("进入全屏幕", "Enter Full Screen"),
                sel!(toggleFullScreen:),
                "f",
                MOD_CONTROL | MOD_COMMAND,
            );
            add_responder_item(&menu, tr("最小化", "Minimize"), sel!(performMiniaturize:), "m", MOD_COMMAND);
            add_responder_item(&menu, tr("缩放", "Zoom"), sel!(performZoom:), "", 0);
            add_separator(&menu);
            add_responder_item(&menu, tr("全部前置", "Bring All to Front"), sel!(arrangeInFront:), "", 0);
            append_submenu(main_menu, window_title, &menu);
            let () = msg_send![app, setWindowsMenu: &*menu];
        }

        // 6. 「帮助」菜单。
        let help_title = tr("帮助", "Help");
        if let Some(menu) = new_menu(help_title) {
            add_cmd_item(&menu, tr("快捷键…", "Keyboard Shortcuts…"), MenuCommand::Shortcuts, "", 0, delegate);
            add_cmd_item(&menu, tr("GitHub 仓库", "GitHub Repository"), MenuCommand::OpenGitHub, "", 0, delegate);
            add_cmd_item(&menu, tr("关于 Tinc", "About Tinc"), MenuCommand::About, "", 0, delegate);
            append_submenu(main_menu, help_title, &menu);
            let () = msg_send![app, setHelpMenu: &*menu];
        }

        // 7. 程序坞菜单：「新建窗口」。
        if let Some(dock) = new_menu("") {
            add_cmd_item(&dock, tr("新建窗口", "New Window"), MenuCommand::NewWindow, "", 0, delegate);
            if let Ok(mut guard) = DOCK_MENU.lock() {
                *guard = Some(DockMenu(dock));
            }
        }
    }
}

unsafe fn localize_app_menu(app_menu: &AnyObject, app: &AnyObject, delegate: &AnyObject) -> (bool, bool) {
    use crate::i18n::tr;

    let mut has_settings = false;
    let mut has_check_updates = false;
    // SAFETY: 在主线程遍历 `winit` 默认生成的应用菜单并替换标题，同时将标准「关于」改绑为打开设置关于页。
    unsafe {
        let services: *mut AnyObject = msg_send![app, servicesMenu];
        let count: isize = msg_send![app_menu, numberOfItems];
        for i in 0..count {
            let item: *mut AnyObject = msg_send![app_menu, itemAtIndex: i];
            let Some(item) = item.as_ref() else {
                continue;
            };
            let submenu: *mut AnyObject = msg_send![item, submenu];
            let action: Option<Sel> = msg_send![item, action];
            let action_name = action.and_then(|s| s.name().to_str().ok());
            let tag: isize = msg_send![item, tag];
            let title = if !submenu.is_null() && submenu == services {
                Some(tr("服务", "Services"))
            } else if action_name == Some("tincMenuCommand:") {
                match MenuCommand::from_tag(tag) {
                    Some(MenuCommand::About) => Some(tr("关于 Tinc", "About Tinc")),
                    Some(MenuCommand::CheckForUpdates) => {
                        has_check_updates = true;
                        Some(tr("检查更新…", "Check for Updates…"))
                    }
                    Some(MenuCommand::Settings) => {
                        has_settings = true;
                        Some(tr("设置…", "Settings…"))
                    }
                    _ => None,
                }
            } else {
                match action_name {
                    Some("orderFrontStandardAboutPanel:") => {
                        let () = msg_send![item, setTarget: delegate];
                        let () = msg_send![item, setAction: Sel::register(MENU_ACTION)];
                        let () = msg_send![item, setTag: MenuCommand::About.to_tag()];
                        Some(tr("关于 Tinc", "About Tinc"))
                    }
                    Some("hide:") => Some(tr("隐藏 Tinc", "Hide Tinc")),
                    Some("hideOtherApplications:") => Some(tr("隐藏其他", "Hide Others")),
                    Some("unhideAllApplications:") => Some(tr("全部显示", "Show All")),
                    Some("terminate:") => Some(tr("退出 Tinc", "Quit Tinc")),
                    _ => None,
                }
            };
            if let Some(title) = title.and_then(ns_string) {
                let () = msg_send![item, setTitle: &*title];
            }
        }
    }
    (has_settings, has_check_updates)
}

unsafe fn append_submenu(main_menu: &AnyObject, title: &str, submenu: &AnyObject) {
    let (Some(title), Some(empty)) = (ns_string(title), ns_string("")) else {
        return;
    };
    // SAFETY: AppKit 公开 API，`NSMenuItem` 加入 `main_menu` 后由菜单栏持有。
    unsafe {
        let heading: objc2::rc::Allocated<AnyObject> = msg_send![class!(NSMenuItem), alloc];
        let heading: Retained<AnyObject> = msg_send![
            heading,
            initWithTitle: &*title,
            action: None::<Sel>,
            keyEquivalent: &*empty
        ];
        let () = msg_send![&*heading, setSubmenu: submenu];
        let () = msg_send![main_menu, addItem: &*heading];
    }
}

unsafe fn add_separator(menu: &AnyObject) {
    // SAFETY: `separatorItem` 返回自动释放的标准分隔线菜单项。
    unsafe {
        let sep: *mut AnyObject = msg_send![class!(NSMenuItem), separatorItem];
        if let Some(sep) = sep.as_ref() {
            let () = msg_send![menu, addItem: sep];
        }
    }
}

unsafe fn make_cmd_item(
    title: &str,
    command: MenuCommand,
    key: &str,
    mask: usize,
    target: &AnyObject,
) -> Option<Retained<AnyObject>> {
    let title = ns_string(title)?;
    let key = ns_string(key)?;
    // SAFETY: 创建独立的 `NSMenuItem` 并绑定到应用委托上的统一动作。
    unsafe {
        let item: objc2::rc::Allocated<AnyObject> = msg_send![class!(NSMenuItem), alloc];
        let item: Retained<AnyObject> = msg_send![
            item,
            initWithTitle: &*title,
            action: Sel::register(MENU_ACTION),
            keyEquivalent: &*key
        ];
        if mask != 0 {
            let () = msg_send![&*item, setKeyEquivalentModifierMask: mask];
        }
        let () = msg_send![&*item, setTag: command.to_tag()];
        let () = msg_send![&*item, setTarget: target];
        Some(item)
    }
}

unsafe fn add_cmd_item(
    menu: &AnyObject,
    title: &str,
    command: MenuCommand,
    key: &str,
    mask: usize,
    target: &AnyObject,
) -> Option<Retained<AnyObject>> {
    // SAFETY: 调用方保证 `menu` 和 `target` 在主线程有效。
    unsafe {
        let item = make_cmd_item(title, command, key, mask, target)?;
        let () = msg_send![menu, addItem: &*item];
        Some(item)
    }
}

/// 为 `NSMenuItem` 设置第二行小字说明（macOS 14.4+ 原生 `setSubtitle:`，旧系统回退为 `title — subtitle`，对齐 Winc）。
unsafe fn set_item_subtitle(item: &AnyObject, title: &str, subtitle: &str) {
    // SAFETY: 调用方保证 `item` 在主线程有效；通过 `respondsToSelector:` 兼容旧版 macOS。
    unsafe {
        let supported: Bool = msg_send![item, respondsToSelector: sel!(setSubtitle:)];
        if supported.as_bool() {
            if let Some(ns_sub) = ns_string(subtitle) {
                let () = msg_send![item, setSubtitle: &*ns_sub];
            }
        } else if let Some(combined) = ns_string(&format!("{title} — {subtitle}")) {
            let () = msg_send![item, setTitle: &*combined];
        }
    }
}

unsafe fn add_responder_item(
    menu: &AnyObject,
    title: &str,
    action: Sel,
    key: &str,
    mask: usize,
) {
    let (Some(title), Some(key)) = (ns_string(title), ns_string(key)) else {
        return;
    };
    // SAFETY: 目标为 nil，由 AppKit 沿响应链派发给当前窗口或应用。
    unsafe {
        let item: objc2::rc::Allocated<AnyObject> = msg_send![class!(NSMenuItem), alloc];
        let item: Retained<AnyObject> = msg_send![
            item,
            initWithTitle: &*title,
            action: action,
            keyEquivalent: &*key
        ];
        if mask != 0 {
            let () = msg_send![&*item, setKeyEquivalentModifierMask: mask];
        }
        let () = msg_send![menu, addItem: &*item];
    }
}

unsafe fn new_menu(title: &str) -> Option<Retained<AnyObject>> {
    let title = ns_string(title)?;
    // SAFETY: 分配并初始化 `NSMenu`。
    unsafe {
        let menu: objc2::rc::Allocated<AnyObject> = msg_send![class!(NSMenu), alloc];
        let menu: Retained<AnyObject> = msg_send![menu, initWithTitle: &*title];
        Some(menu)
    }
}

fn ns_view(window: &Window) -> Option<&AnyObject> {
    let handle = window.window_handle().ok()?;
    let RawWindowHandle::AppKit(handle) = handle.as_raw() else {
        return None;
    };
    // SAFETY: `window` 存活期间其 `NSView` 保持有效，且仅在主线程访问。
    Some(unsafe { handle.ns_view.cast().as_ref() })
}

fn ns_window(window: &Window) -> Option<&AnyObject> {
    let view = ns_view(window)?;
    // SAFETY: `view` 来自存活的 winit 窗口，`window` 为 `NSView` 公开属性，仅主线程访问。
    unsafe {
        let win: *mut AnyObject = msg_send![view, window];
        win.as_ref()
    }
}

/// 在后台显示窗口（置于最底层且不抢占当前前台窗口的键盘焦点），用于多窗口错峰恢复。
pub(crate) fn show_window_background(window: &Window) {
    let Some(win) = ns_window(window) else {
        window.set_visible(true);
        return;
    };
    // SAFETY: `win` 为存活的 `NSWindow`，`orderBack:` 为 AppKit 标准无抢焦显示接口，仅在主线程调用。
    unsafe {
        let _: () = msg_send![win, orderBack: std::ptr::null::<AnyObject>()];
    }
}


/// 查询本地路径在 macOS 上的默认关联应用 Bundle ID（如 `com.deeix.winc`）。
pub fn default_app_bundle_id(path: &Path) -> Option<String> {
    let ns_path = ns_string(&path.to_string_lossy())?;
    // SAFETY: `NSURL`、`NSWorkspace` 与 `NSBundle` 均为 Foundation / AppKit 公开 API；
    // 所有返回指针均判空后再拷贝为 Rust `String`。
    unsafe {
        let file_url: *mut AnyObject = msg_send![class!(NSURL), fileURLWithPath: &*ns_path];
        let file_url = file_url.as_ref()?;
        let workspace: *mut AnyObject = msg_send![class!(NSWorkspace), sharedWorkspace];
        let workspace = workspace.as_ref()?;
        let app_url: *mut AnyObject = msg_send![workspace, URLForApplicationToOpenURL: file_url];
        let app_url = app_url.as_ref()?;
        let bundle: *mut AnyObject = msg_send![class!(NSBundle), bundleWithURL: app_url];
        let bundle = bundle.as_ref()?;
        let id: *mut AnyObject = msg_send![bundle, bundleIdentifier];
        files::rust_string(id.as_ref()?)
    }
}


unsafe fn add_raw_method(class: &AnyClass, sel: Sel, imp: Imp, types: &CStr) -> bool {
    let class = (class as *const AnyClass).cast_mut();
    // SAFETY: 由调用方保证 `imp` 与 `types` 签名匹配。
    unsafe { ffi::class_addMethod(class, sel, imp, types.as_ptr()).as_bool() }
}

/// `NSRange`（`<Foundation/NSRange.h>`）：起点和长度。
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct NSRange {
    location: usize,
    length: usize,
}

// SAFETY: `NSRange` 与 `<Foundation/NSRange.h>` 声明布局一致（两个 `NSUInteger`）。
unsafe impl objc2::encode::Encode for NSRange {
    const ENCODING: objc2::encode::Encoding =
        objc2::encode::Encoding::Struct("_NSRange", &[usize::ENCODING, usize::ENCODING]);
}

// SAFETY: 指向 `NSRange` 的指针按指针编码。
unsafe impl objc2::encode::RefEncode for NSRange {
    const ENCODING_REF: objc2::encode::Encoding =
        objc2::encode::Encoding::Pointer(&<Self as objc2::encode::Encode>::ENCODING);
}

/// 直接零拷贝挂载 `winc-app` 的 macOS 字符串与路径转换模块。
#[path = "../../../vendor/winc/crates/winc-app/src/macos/files.rs"]
#[allow(dead_code)]
mod files;

use files::ns_string;

/// 直接零拷贝挂载 `winc-app` 的 macOS 输入法与字符面板挂钩模块（通过符号链接支持 `text_input/tests.rs` 解析）。
mod text_input;

pub use text_input::with_inserted_text;

/// 直接零拷贝挂载 `winc-app` 的 macOS `CADisplayLink`（VSync 60–120Hz）模块（通过符号链接支持 `display_link/tests.rs` 解析）。
mod display_link;

pub use display_link::DisplayLink;

/// 直接零拷贝挂载 `winc-app` 的 macOS 剪贴板图片读写模块（通过符号链接支持 `pasteboard/tests.rs` 解析）。
mod pasteboard;

#[allow(unused_imports)]
pub use pasteboard::{pasteboard_has_image, pasteboard_png, set_pasteboard_png};

/// 从系统剪贴板快速读取的原始图片数据（主线程只拷贝字节，不执行编码）。
pub enum ClipboardImage {
    /// 剪贴板已包含 PNG 数据，无需转码。
    Png(Vec<u8>),
    /// 剪贴板仅提供 TIFF 数据，可移交后台线程转码为 PNG。
    Tiff(Vec<u8>),
}

/// 主线程快速读取系统剪贴板中的原始图片字节（优先 `public.png`，其次 `public.tiff`），
/// 将耗时的 TIFF→PNG 编码留给后台线程执行。
pub fn pasteboard_image_raw() -> Option<ClipboardImage> {
    let png_type = ns_string("public.png")?;
    let tiff_type = ns_string("public.tiff")?;
    // SAFETY: 主线程调用 AppKit `NSPasteboard.generalPasteboard` 与 `dataForType:` 公开 API，
    // 返回的 `NSData` 经判空后立即拷贝为 Rust `Vec<u8>`。
    unsafe {
        let board: *mut AnyObject = msg_send![class!(NSPasteboard), generalPasteboard];
        let board = board.as_ref()?;
        let png: *mut AnyObject = msg_send![board, dataForType: &*png_type];
        if let Some(png) = png.as_ref() {
            return Some(ClipboardImage::Png(ns_data_bytes(png)));
        }
        let tiff: *mut AnyObject = msg_send![board, dataForType: &*tiff_type];
        let tiff = tiff.as_ref()?;
        Some(ClipboardImage::Tiff(ns_data_bytes(tiff)))
    }
}

/// 将 TIFF 字节转码为 PNG（线程安全，可在后台线程调用，内部自带自动释放池）。
pub fn tiff_to_png(tiff: &[u8]) -> Option<Vec<u8>> {
    const BITMAP_PNG: usize = 4;
    if tiff.is_empty() {
        return None;
    }
    objc2::rc::autoreleasepool(|_| {
        // SAFETY: `NSData`、`NSBitmapImageRep` 与 `NSDictionary` 均为公开离屏 API，
        // 在本自动释放池内创建并立即拷贝结果字节。
        unsafe {
            let bytes = tiff.as_ptr().cast::<c_void>();
            let data: *mut AnyObject =
                msg_send![class!(NSData), dataWithBytes: bytes, length: tiff.len()];
            let data = data.as_ref()?;
            let rep: *mut AnyObject = msg_send![class!(NSBitmapImageRep), imageRepWithData: data];
            let rep = rep.as_ref()?;
            let properties: *mut AnyObject = msg_send![class!(NSDictionary), dictionary];
            let png: *mut AnyObject =
                msg_send![rep, representationUsingType: BITMAP_PNG, properties: properties];
            png.as_ref().map(|png| ns_data_bytes(png))
        }
    })
}

unsafe fn ns_data_bytes(data: &AnyObject) -> Vec<u8> {
    // SAFETY: 调用方保证 `data` 为有效的 `NSData`；长度为 0 或指针为空时返回空切片。
    unsafe {
        let length: usize = msg_send![data, length];
        let bytes: *const c_void = msg_send![data, bytes];
        if bytes.is_null() || length == 0 {
            return Vec::new();
        }
        std::slice::from_raw_parts(bytes.cast::<u8>(), length).to_vec()
    }
}

/// 直接零拷贝挂载 `winc-app` 的 macOS 窗口红绿灯、标题栏交互与系统偏好模块。
#[path = "../../../vendor/winc/crates/winc-app/src/macos/window.rs"]
#[allow(dead_code)]
mod window;

#[allow(unused_imports)]
pub use window::{
    TrafficLights, keep_title_bar_drags, mouse_location, reduce_motion, title_bar_double_click,
    window_corner_radii,
};

/// 直接零拷贝挂载 `winc-app` 的 macOS 辅助功能选区暴露模块（通过符号链接支持 `accessibility/tests.rs` 解析）。
mod accessibility;

pub use accessibility::{SelectedText, expose_selection, publish_selection};

#[cfg(test)]
#[path = "../../../vendor/winc/crates/winc-app/src/macos/tests.rs"]
mod tests;

static SELECTED_RANGE_HOOKED: OnceLock<()> = OnceLock::new();

/// 覆盖 `winit` 默认返回 `{NSNotFound, 0}` 的 `selectedRange`，改为返回 `{0, 0}`，
/// 使 macOS 系统听写识别到有效插入点并向视图派发听写文本。
fn install_selected_range_hook(class: &AnyClass) {
    type SelectedRange = extern "C-unwind" fn(*mut AnyObject, Sel) -> NSRange;

    extern "C-unwind" fn selected_range(_this: *mut AnyObject, _cmd: Sel) -> NSRange {
        NSRange {
            location: 0,
            length: 0,
        }
    }

    SELECTED_RANGE_HOOKED.get_or_init(|| {
        // SAFETY: `class` 为有效的 `WinitView` 类对象；`selectedRange` 签名与 `SelectedRange`
        // 一致（返回 `NSRange`，参数为 `self` 和 `_cmd`），与 `Imp` 同为 `extern "C-unwind"` 函数指针。
        unsafe {
            let method = ffi::class_getInstanceMethod(class, sel!(selectedRange));
            if !method.is_null() {
                let imp = std::mem::transmute::<SelectedRange, Imp>(selected_range);
                let _ = ffi::method_setImplementation(method, imp);
            }
        }
    });
}

/// 截获内容视图的按键与输入法提交，补足 `winit` 对系统字符面板（Emoji）、系统听写与输入法直出文字的处理。
pub fn hook_text_input(
    window: &Arc<Window>,
    on_text: impl Fn(String) + Send + Sync + 'static,
) {
    if let Some(view) = ns_view(window) {
        install_selected_range_hook(view.class());
    }
    text_input::hook_text_input(
        window,
        crate::winc::WindowProxy::new(move |crate::app::UserEvent::NativeText(text)| on_text(text)),
    );
}

/// 读取当前 macOS 系统的真实深浅色外观（不受单个窗口固定外观影响）。
///
/// 优先读取 `NSApp.effectiveAppearance`（能准确反映「自动」按日落切换后的实时外观），
/// 若 `NSApp` 尚未初始化则回退读取 `NSUserDefaults` 中的 `AppleInterfaceStyle`。
pub fn system_is_dark() -> bool {
    // SAFETY: 主线程调用 AppKit / Foundation 标准只读选择器，所有对象与指针均判空后使用。
    unsafe {
        let app: Option<Retained<AnyObject>> =
            msg_send![class!(NSApplication), sharedApplication];
        if let Some(app) = app {
            let appearance: Option<Retained<AnyObject>> = msg_send![&*app, effectiveAppearance];
            if let Some(appearance) = appearance {
                let name: Option<Retained<AnyObject>> = msg_send![&*appearance, name];
                if let Some(name) = name {
                    let utf8: *const c_char = msg_send![&*name, UTF8String];
                    if !utf8.is_null() {
                        let s = CStr::from_ptr(utf8).to_string_lossy();
                        return s.contains("Dark");
                    }
                }
            }
        }
        let defaults: Option<Retained<AnyObject>> =
            msg_send![class!(NSUserDefaults), standardUserDefaults];
        let key: Option<Retained<AnyObject>> = msg_send![
            class!(NSString),
            stringWithUTF8String: c"AppleInterfaceStyle".as_ptr()
        ];
        if let (Some(defaults), Some(key)) = (defaults, key) {
            let val: Option<Retained<AnyObject>> = msg_send![&*defaults, stringForKey: &*key];
            if let Some(val) = val {
                let utf8: *const c_char = msg_send![&*val, UTF8String];
                if !utf8.is_null() {
                    let s = CStr::from_ptr(utf8).to_string_lossy();
                    return s.eq_ignore_ascii_case("Dark");
                }
            }
        }
        false
    }
}

/// 应用窗口外观、背景不透明度（40%–100%）与 macOS 毛玻璃（`NSVisualEffectView`）。
///
/// 当 `follow_system` 为 `true`（主题模式为「跟随系统」）时，必须将 `NSWindow.appearance`
/// 设为 `nil` 以继承系统外观；若强行给窗口锁定 `Aqua`/`DarkAqua`，`AppKit` 将不再向窗口派发
/// `viewDidChangeEffectiveAppearance`（`WindowEvent::ThemeChanged`），导致跟随系统失效。
pub fn apply_window_appearance(
    window: &Window,
    opacity_pct: u8,
    vibrancy: bool,
    follow_system: bool,
    dark: bool,
) {
    let (Some(ns_win), Some(content_view)) = (ns_window(window), ns_view(window)) else {
        return;
    };
    let effective_alpha = if vibrancy && opacity_pct >= 100 {
        0.85_f32
    } else {
        f32::from(opacity_pct.clamp(40, 100)) / 100.0
    };
    let transparent = effective_alpha < 0.999 || vibrancy;

    // SAFETY: 主线程调用 AppKit / QuartzCore 标准选择器，所有对象指针均判空后使用。
    unsafe {
        let current: Option<Retained<AnyObject>> = msg_send![ns_win, appearance];
        if follow_system {
            if current.is_some() {
                let nil: *const AnyObject = std::ptr::null();
                let _: () = msg_send![ns_win, setAppearance: nil];
            }
        } else {
            let name = if dark {
                c"NSAppearanceNameDarkAqua"
            } else {
                c"NSAppearanceNameAqua"
            };
            let already_matches = current.as_ref().is_some_and(|cur| {
                let cur_name: Option<Retained<AnyObject>> = msg_send![&**cur, name];
                cur_name.is_some_and(|n| {
                    let utf8: *const c_char = msg_send![&*n, UTF8String];
                    !utf8.is_null() && CStr::from_ptr(utf8) == name
                })
            });
            if !already_matches {
                let ns_name: Option<Retained<AnyObject>> =
                    msg_send![class!(NSString), stringWithUTF8String: name.as_ptr()];
                if let Some(ns_name) = ns_name {
                    let appearance: Option<Retained<AnyObject>> =
                        msg_send![class!(NSAppearance), appearanceNamed: &*ns_name];
                    if let Some(appearance) = appearance {
                        let _: () = msg_send![ns_win, setAppearance: &*appearance];
                    }
                }
            }
        }

        let _: () = msg_send![ns_win, setOpaque: Bool::new(!transparent)];
        let bg: Option<Retained<AnyObject>> = if transparent {
            msg_send![class!(NSColor), clearColor]
        } else {
            msg_send![class!(NSColor), windowBackgroundColor]
        };
        if let Some(bg) = bg {
            let _: () = msg_send![ns_win, setBackgroundColor: &*bg];
        }

        // 在 contentView 的父视图（NSThemeFrame）内放置一个位于 contentView 下方的毛玻璃视图。
        let superview: Option<Retained<AnyObject>> = msg_send![content_view, superview];
        if let Some(superview) = superview {
            let tag_str: Option<Retained<AnyObject>> =
                msg_send![class!(NSString), stringWithUTF8String: c"tinc.vibrancy".as_ptr()];
            let existing = find_vibrancy_view(&superview, tag_str.as_deref());
            if vibrancy {
                let effect_view = match existing {
                    Some(v) => v,
                    None => {
                        let frame: CGRect = msg_send![content_view, frame];
                        let alloc: *mut AnyObject = msg_send![class!(NSVisualEffectView), alloc];
                        let raw: *mut AnyObject = msg_send![alloc, initWithFrame: frame];
                        let init = Retained::from_raw(raw);
                        if let Some(v) = init {
                            if let Some(tag) = &tag_str {
                                let _: () = msg_send![&*v, setIdentifier: &**tag];
                            }
                            // NSViewWidthSizable (2) | NSViewHeightSizable (16)
                            let _: () = msg_send![&*v, setAutoresizingMask: 18usize];
                            // NSWindowBelow = -1
                            let _: () = msg_send![
                                &*superview,
                                addSubview: &*v,
                                positioned: -1isize,
                                relativeTo: content_view
                            ];
                            v
                        } else {
                            return;
                        }
                    }
                };
                // blendingMode: BehindWindow (0), material: HUDWindow (13), state: Active (1)
                let _: () = msg_send![&*effect_view, setBlendingMode: 0isize];
                let _: () = msg_send![&*effect_view, setMaterial: 13isize];
                let _: () = msg_send![&*effect_view, setState: 1isize];
                let _: () = msg_send![&*effect_view, setHidden: Bool::NO];
            } else if let Some(v) = existing {
                let _: () = msg_send![&*v, setHidden: Bool::YES];
            }
        }

        // 调整 contentView 及其渲染子图层的透明度与不透明标志（关闭隐式动画避免闪烁）。
        let _: () = msg_send![class!(CATransaction), begin];
        let _: () = msg_send![class!(CATransaction), setDisableActions: Bool::YES];
        let root_layer: Option<Retained<AnyObject>> = msg_send![content_view, layer];
        if let Some(root_layer) = root_layer {
            let is_opaque = effective_alpha >= 0.999;
            let _: () = msg_send![&*root_layer, setOpaque: Bool::new(is_opaque)];
            let sublayers: Option<Retained<AnyObject>> = msg_send![&*root_layer, sublayers];
            if let Some(sublayers) = sublayers {
                let count: usize = msg_send![&*sublayers, count];
                for i in 0..count {
                    let sub: Option<Retained<AnyObject>> =
                        msg_send![&*sublayers, objectAtIndex: i];
                    if let Some(sub) = sub {
                        let _: () = msg_send![&*sub, setOpaque: Bool::new(is_opaque)];
                        let _: () = msg_send![&*sub, setOpacity: effective_alpha];
                    }
                }
            }
        }
        let _: () = msg_send![class!(CATransaction), commit];
    }
}

unsafe fn find_vibrancy_view(
    superview: &AnyObject,
    tag: Option<&AnyObject>,
) -> Option<Retained<AnyObject>> {
    let tag = tag?;
    let subviews: Option<Retained<AnyObject>> = msg_send![superview, subviews];
    let subviews = subviews?;
    let count: usize = msg_send![&*subviews, count];
    for i in 0..count {
        let sub: Option<Retained<AnyObject>> = msg_send![&*subviews, objectAtIndex: i];
        if let Some(sub) = sub {
            let id: Option<Retained<AnyObject>> = msg_send![&*sub, identifier];
            if let Some(id) = id {
                let eq: Bool = msg_send![&*id, isEqualToString: tag];
                if eq.as_bool() {
                    return Some(sub);
                }
            }
        }
    }
    None
}

// --- 全局下拉终端（Quick Terminal）：Carbon 全局热键 + 浮动窗口定位 ---

#[repr(C)]
#[derive(Clone, Copy)]
struct EventTypeSpec {
    event_class: u32,
    event_kind: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct EventHotKeyID {
    signature: u32,
    id: u32,
}

type EventHandlerUPP =
    extern "C" fn(next_handler: *mut c_void, event: *mut c_void, user_data: *mut c_void) -> i32;

#[link(name = "Carbon", kind = "framework")]
unsafe extern "C" {
    fn GetApplicationEventTarget() -> *mut c_void;
    fn InstallEventHandler(
        in_target: *mut c_void,
        in_handler: EventHandlerUPP,
        in_num_types: u32,
        in_list: *const EventTypeSpec,
        in_user_data: *mut c_void,
        out_ref: *mut *mut c_void,
    ) -> i32;
    fn RegisterEventHotKey(
        in_hot_key_code: u32,
        in_hot_key_modifiers: u32,
        in_hot_key_id: EventHotKeyID,
        in_target: *mut c_void,
        in_options: u32,
        out_ref: *mut *mut c_void,
    ) -> i32;
    fn UnregisterEventHotKey(in_hot_key: *mut c_void) -> i32;
}

static QUICK_HOTKEY_HANDLER: OnceLock<Box<dyn Fn() + Send + Sync>> = OnceLock::new();
static QUICK_HOTKEY_REF: Mutex<usize> = Mutex::new(0);
static QUICK_EVENT_INSTALLED: OnceLock<()> = OnceLock::new();

extern "C" fn quick_hotkey_callback(
    _next_handler: *mut c_void,
    _event: *mut c_void,
    _user_data: *mut c_void,
) -> i32 {
    if let Some(handler) = QUICK_HOTKEY_HANDLER.get() {
        handler();
    }
    0
}

fn carbon_hotkey_params(hotkey: crate::app::settings::QuickTerminalHotkey) -> Option<(u32, u32)> {
    use crate::app::settings::QuickTerminalHotkey as Q;
    const KVK_ANSI_GRAVE: u32 = 50;
    const KVK_SPACE: u32 = 49;
    const CONTROL_KEY: u32 = 1 << 12;
    const OPTION_KEY: u32 = 1 << 11;
    match hotkey {
        Q::Off => None,
        Q::CtrlGrave => Some((KVK_ANSI_GRAVE, CONTROL_KEY)),
        Q::OptionSpace => Some((KVK_SPACE, OPTION_KEY)),
        Q::CtrlSpace => Some((KVK_SPACE, CONTROL_KEY)),
    }
}

/// 注册全局下拉终端热键（基于 Carbon `RegisterEventHotKey`，无需辅助功能权限）。
pub(crate) fn install_quick_hotkey(
    hotkey: crate::app::settings::QuickTerminalHotkey,
    on_trigger: impl Fn() + Send + Sync + 'static,
) {
    let _ = QUICK_HOTKEY_HANDLER.set(Box::new(on_trigger));
    QUICK_EVENT_INSTALLED.get_or_init(|| {
        let spec = EventTypeSpec {
            event_class: 0x6B65_7962,
            event_kind: 5,
        };
        // SAFETY: 向当前应用事件目标安装静态 C 回调，参数均有效。
        unsafe {
            let target = GetApplicationEventTarget();
            let _ = InstallEventHandler(
                target,
                quick_hotkey_callback,
                1,
                &spec,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            );
        }
    });
    update_quick_hotkey(hotkey);
}

/// 动态更新全局下拉终端热键（可随时切换或关闭）。
pub(crate) fn update_quick_hotkey(hotkey: crate::app::settings::QuickTerminalHotkey) {
    let Ok(mut slot) = QUICK_HOTKEY_REF.lock() else {
        return;
    };
    if *slot != 0 {
        // SAFETY: `*slot` 来自先前 `RegisterEventHotKey` 返回的有效句柄。
        unsafe {
            let _ = UnregisterEventHotKey(*slot as *mut c_void);
        }
        *slot = 0;
    }
    if let Some((key_code, modifiers)) = carbon_hotkey_params(hotkey) {
        let id = EventHotKeyID {
            signature: 0x5449_4E43,
            id: 1,
        };
        let mut out_ref: *mut c_void = std::ptr::null_mut();
        // SAFETY: 在主线程或应用上下文注册 Carbon 全局热键，返回值写入 `out_ref`。
        let status = unsafe {
            let target = GetApplicationEventTarget();
            RegisterEventHotKey(key_code, modifiers, id, target, 0, &mut out_ref)
        };
        if status == 0 && !out_ref.is_null() {
            *slot = out_ref as usize;
        }
    }
}

/// 将窗口配置为跨桌面、可覆盖全屏应用的浮动下拉终端窗口。
pub fn configure_quick_window(window: &Window) {
    let Some(ns_win) = ns_window(window) else {
        return;
    };
    // SAFETY: 主线程配置 NSWindow 层级与集合行为。
    unsafe {
        // NSFloatingWindowLevel = 3
        let _: () = msg_send![ns_win, setLevel: 3isize];
        // NSWindowCollectionBehaviorCanJoinAllSpaces (1<<0) | FullScreenAuxiliary (1<<8)
        let behavior: usize = (1 << 0) | (1 << 8);
        let _: () = msg_send![ns_win, setCollectionBehavior: behavior];
    }
}

static QUICK_ANIM_GEN: AtomicU64 = AtomicU64::new(0);
static QUICK_HIDING: AtomicBool = AtomicBool::new(false);

/// 查询系统辅助功能是否启用了「减弱动态效果」（异常或空时返回 `false`）。
fn reduce_motion_enabled() -> bool {
    // SAFETY: `NSWorkspace.sharedWorkspace.accessibilityDisplayShouldReduceMotion` 为 AppKit 公开只读属性。
    unsafe {
        let workspace: *mut AnyObject = msg_send![class!(NSWorkspace), sharedWorkspace];
        workspace.as_ref().is_some_and(|w| {
            let enabled: Bool = msg_send![w, accessibilityDisplayShouldReduceMotion];
            enabled.as_bool()
        })
    }
}

/// 构造 Core Animation 三次贝塞尔缓动曲线 `CAMediaTimingFunction`。
fn timing_function(c1x: f32, c1y: f32, c2x: f32, c2y: f32) -> Option<Retained<AnyObject>> {
    // SAFETY: `CAMediaTimingFunction functionWithControlPoints::::` 为 QuartzCore 公开类方法，返回自动释放对象。
    unsafe {
        let ptr: *mut AnyObject = objc2::runtime::MessageReceiver::send_message(
            class!(CAMediaTimingFunction),
            sel!(functionWithControlPoints::::),
            (c1x, c1y, c2x, c2y),
        );
        Retained::retain(ptr)
    }
}

/// 计算下拉终端呼出起点 / 收起终点的短距偏移 `NSRect`（避免越界到相邻多屏造成闪烁穿帮）。
fn quick_window_animated_rect(
    target: CGRect,
    position: crate::app::settings::QuickTerminalPosition,
    is_show: bool,
) -> CGRect {
    use crate::app::settings::QuickTerminalPosition;
    let offset_y = (target.size.height * 0.18).min(36.0);
    let offset_x = (target.size.width * 0.18).min(36.0);
    let origin = match position {
        QuickTerminalPosition::Top => CGPoint::new(target.origin.x, target.origin.y + offset_y),
        QuickTerminalPosition::Bottom => CGPoint::new(target.origin.x, target.origin.y - offset_y),
        QuickTerminalPosition::Left => CGPoint::new(target.origin.x - offset_x, target.origin.y),
        QuickTerminalPosition::Right => CGPoint::new(target.origin.x + offset_x, target.origin.y),
        QuickTerminalPosition::Center => {
            let dy = if is_show { 14.0 } else { 10.0 };
            CGPoint::new(target.origin.x, target.origin.y - dy)
        }
    };
    CGRect::new(origin, target.size)
}

/// 按屏幕可见区域、停靠位置与宽高百分比计算下拉终端的目标 `NSRect`。
fn quick_window_rect(
    vf: CGRect,
    position: crate::app::settings::QuickTerminalPosition,
    width_pct: u8,
    height_pct: u8,
) -> CGRect {
    use crate::app::settings::QuickTerminalPosition;
    let wp = f64::from(width_pct.clamp(30, 100)) / 100.0;
    let hp = f64::from(height_pct.clamp(30, 80)) / 100.0;
    let w = (vf.size.width * wp)
        .max(crate::app::state::MIN_WIDTH)
        .min(vf.size.width);
    let h = (vf.size.height * hp)
        .max(crate::app::state::MIN_HEIGHT)
        .min(vf.size.height);
    match position {
        QuickTerminalPosition::Top => CGRect::new(
            CGPoint::new(vf.origin.x + (vf.size.width - w) * 0.5, vf.origin.y + vf.size.height - h),
            CGSize::new(w, h),
        ),
        QuickTerminalPosition::Bottom => CGRect::new(
            CGPoint::new(vf.origin.x + (vf.size.width - w) * 0.5, vf.origin.y),
            CGSize::new(w, h),
        ),
        QuickTerminalPosition::Left => CGRect::new(
            CGPoint::new(vf.origin.x, vf.origin.y),
            CGSize::new(w, vf.size.height),
        ),
        QuickTerminalPosition::Right => CGRect::new(
            CGPoint::new(vf.origin.x + vf.size.width - w, vf.origin.y),
            CGSize::new(w, vf.size.height),
        ),
        QuickTerminalPosition::Center => CGRect::new(
            CGPoint::new(
                vf.origin.x + (vf.size.width - w) * 0.5,
                vf.origin.y + (vf.size.height - h) * 0.5,
            ),
            CGSize::new(w, h),
        ),
    }
}

/// 将下拉终端定位到当前鼠标所在屏幕的指定停靠位置并激活置前（可选播放短距滑入 + 淡入动画）。
pub(crate) fn show_quick_window(
    window: &Window,
    position: crate::app::settings::QuickTerminalPosition,
    width_pct: u8,
    height_pct: u8,
    animate: bool,
) {
    QUICK_ANIM_GEN.fetch_add(1, Ordering::AcqRel);
    QUICK_HIDING.store(false, Ordering::Release);
    let Some(ns_win) = ns_window(window) else {
        return;
    };
    // SAFETY: 主线程查询当前屏幕可见区域并更新 NSWindow frame、透明度与焦点。
    unsafe {
        let mouse: CGPoint = msg_send![class!(NSEvent), mouseLocation];
        let screens: Option<Retained<AnyObject>> = msg_send![class!(NSScreen), screens];
        let mut target_screen: Option<Retained<AnyObject>> = None;
        if let Some(screens) = screens {
            let count: usize = msg_send![&*screens, count];
            for i in 0..count {
                let scr: Option<Retained<AnyObject>> = msg_send![&*screens, objectAtIndex: i];
                if let Some(scr) = scr {
                    let frame: CGRect = msg_send![&*scr, frame];
                    if mouse.x >= frame.origin.x
                        && mouse.x <= frame.origin.x + frame.size.width
                        && mouse.y >= frame.origin.y
                        && mouse.y <= frame.origin.y + frame.size.height
                    {
                        target_screen = Some(scr);
                        break;
                    }
                }
            }
        }
        if target_screen.is_none() {
            target_screen = msg_send![class!(NSScreen), mainScreen];
        }
        let target_rect = target_screen.map(|scr| {
            let vf: CGRect = msg_send![&*scr, visibleFrame];
            quick_window_rect(vf, position, width_pct, height_pct)
        });

        let app: Option<Retained<AnyObject>> = msg_send![class!(NSApplication), sharedApplication];
        let nil: *const AnyObject = std::ptr::null();

        if let Some(rect) = target_rect {
            if animate {
                let reduce_motion = reduce_motion_enabled();
                let start = if reduce_motion {
                    rect
                } else {
                    quick_window_animated_rect(rect, position, true)
                };
                let duration: f64 = if reduce_motion { 0.09 } else { 0.18 };
                let _: () = msg_send![ns_win, setFrame: start, display: Bool::YES, animate: Bool::NO];
                let _: () = msg_send![ns_win, setAlphaValue: 0.0f64];
                if let Some(app) = &app {
                    let _: () = msg_send![&**app, activateIgnoringOtherApps: Bool::YES];
                }
                let _: () = msg_send![ns_win, makeKeyAndOrderFront: nil];
                let _: () = msg_send![class!(NSAnimationContext), beginGrouping];
                let ctx: Option<Retained<AnyObject>> =
                    msg_send![class!(NSAnimationContext), currentContext];
                if let Some(ctx) = ctx {
                    let _: () = msg_send![&*ctx, setDuration: duration];
                    if let Some(tf) = timing_function(0.16, 1.0, 0.3, 1.0) {
                        let _: () = msg_send![&*ctx, setTimingFunction: &*tf];
                    }
                    let _: () = msg_send![&*ctx, setAllowsImplicitAnimation: Bool::YES];
                }
                let animator: Option<Retained<AnyObject>> = msg_send![ns_win, animator];
                if let Some(animator) = animator {
                    if !reduce_motion {
                        let _: () = msg_send![&*animator, setFrame: rect, display: Bool::YES];
                    }
                    let _: () = msg_send![&*animator, setAlphaValue: 1.0f64];
                }
                let _: () = msg_send![class!(NSAnimationContext), endGrouping];
                return;
            }
            let _: () = msg_send![ns_win, setAlphaValue: 1.0f64];
            let _: () = msg_send![ns_win, setFrame: rect, display: Bool::YES, animate: Bool::NO];
        }
        if let Some(app) = app {
            let _: () = msg_send![&*app, activateIgnoringOtherApps: Bool::YES];
        }
        let _: () = msg_send![ns_win, makeKeyAndOrderFront: nil];
    }
}

/// 在下拉终端保持打开且不抢占焦点的前提下，按新停靠位置与宽高比例原地调整窗口尺寸。
pub(crate) fn resize_quick_window_in_place(
    window: &Window,
    position: crate::app::settings::QuickTerminalPosition,
    width_pct: u8,
    height_pct: u8,
    animate: bool,
) {
    QUICK_ANIM_GEN.fetch_add(1, Ordering::AcqRel);
    QUICK_HIDING.store(false, Ordering::Release);
    let Some(ns_win) = ns_window(window) else {
        return;
    };
    // SAFETY: 主线程查询当前窗口所在屏幕的可见区域并更新 NSWindow frame。
    unsafe {
        let scr: Option<Retained<AnyObject>> = msg_send![ns_win, screen];
        let scr = scr.or_else(|| msg_send![class!(NSScreen), mainScreen]);
        if let Some(scr) = scr {
            let vf: CGRect = msg_send![&*scr, visibleFrame];
            let rect = quick_window_rect(vf, position, width_pct, height_pct);
            if animate && !reduce_motion_enabled() {
                let _: () = msg_send![class!(NSAnimationContext), beginGrouping];
                let ctx: Option<Retained<AnyObject>> =
                    msg_send![class!(NSAnimationContext), currentContext];
                if let Some(ctx) = ctx {
                    let _: () = msg_send![&*ctx, setDuration: 0.15f64];
                    if let Some(tf) = timing_function(0.16, 1.0, 0.3, 1.0) {
                        let _: () = msg_send![&*ctx, setTimingFunction: &*tf];
                    }
                    let _: () = msg_send![&*ctx, setAllowsImplicitAnimation: Bool::YES];
                }
                let animator: Option<Retained<AnyObject>> = msg_send![ns_win, animator];
                if let Some(animator) = animator {
                    let _: () = msg_send![&*animator, setAlphaValue: 1.0f64];
                    let _: () = msg_send![&*animator, setFrame: rect, display: Bool::YES];
                } else {
                    let _: () = msg_send![ns_win, setAlphaValue: 1.0f64];
                    let _: () = msg_send![ns_win, setFrame: rect, display: Bool::YES, animate: Bool::NO];
                }
                let _: () = msg_send![class!(NSAnimationContext), endGrouping];
            } else {
                let _: () = msg_send![ns_win, setAlphaValue: 1.0f64];
                let _: () = msg_send![ns_win, setFrame: rect, display: Bool::YES, animate: Bool::NO];
            }
        }
    }
}

/// 隐藏下拉终端窗口；仅当无其他可见普通窗口且由热键收起时传入 `hide_app = true`，
/// 此时再调用 `NSApp hide:` 将焦点交回上一个应用（避免连带隐藏其他正常终端窗口）。
pub(crate) fn hide_quick_window(
    window: &Window,
    hide_app: bool,
    position: crate::app::settings::QuickTerminalPosition,
    animate: bool,
) {
    if animate && QUICK_HIDING.load(Ordering::Relaxed) {
        return;
    }
    let Some(ns_win) = ns_window(window) else {
        return;
    };
    let generation = QUICK_ANIM_GEN.fetch_add(1, Ordering::AcqRel) + 1;
    // SAFETY: 主线程执行收起动画或立即隐藏窗口；完成后重置 alpha 避免下次无动画显示透明。
    unsafe {
        let nil: *const AnyObject = std::ptr::null();
        if !animate {
            QUICK_HIDING.store(false, Ordering::Release);
            let _: () = msg_send![ns_win, orderOut: nil];
            let _: () = msg_send![ns_win, setAlphaValue: 1.0f64];
            if hide_app {
                let app: Option<Retained<AnyObject>> =
                    msg_send![class!(NSApplication), sharedApplication];
                if let Some(app) = app {
                    let _: () = msg_send![&*app, hide: nil];
                }
            }
            return;
        }

        let Some(retained_win) = Retained::retain(std::ptr::from_ref(ns_win).cast_mut()) else {
            return;
        };
        QUICK_HIDING.store(true, Ordering::Release);
        let frame: CGRect = msg_send![ns_win, frame];
        let reduce_motion = reduce_motion_enabled();
        let end_rect = if reduce_motion {
            frame
        } else {
            quick_window_animated_rect(frame, position, false)
        };
        let duration: f64 = if reduce_motion { 0.09 } else { 0.13 };

        let completion = RcBlock::new(move || {
            if QUICK_ANIM_GEN.load(Ordering::Acquire) != generation {
                return;
            }
            QUICK_HIDING.store(false, Ordering::Release);
            // SAFETY: `NSAnimationContext` 完成回调在主线程触发，`retained_win` 持有效 `NSWindow`。
            let nil: *const AnyObject = std::ptr::null();
            let _: () = msg_send![&*retained_win, orderOut: nil];
            let _: () = msg_send![&*retained_win, setAlphaValue: 1.0f64];
            if hide_app {
                let app: Option<Retained<AnyObject>> =
                    msg_send![class!(NSApplication), sharedApplication];
                if let Some(app) = app {
                    let _: () = msg_send![&*app, hide: nil];
                }
            }
        });

        let _: () = msg_send![class!(NSAnimationContext), beginGrouping];
        let ctx: Option<Retained<AnyObject>> =
            msg_send![class!(NSAnimationContext), currentContext];
        if let Some(ctx) = ctx {
            let _: () = msg_send![&*ctx, setDuration: duration];
            if let Some(tf) = timing_function(0.4, 0.0, 1.0, 1.0) {
                let _: () = msg_send![&*ctx, setTimingFunction: &*tf];
            }
            let _: () = msg_send![&*ctx, setAllowsImplicitAnimation: Bool::YES];
            let _: () = msg_send![&*ctx, setCompletionHandler: &*completion];
            let animator: Option<Retained<AnyObject>> = msg_send![ns_win, animator];
            if let Some(animator) = animator {
                let _: () = msg_send![&*animator, setAlphaValue: 0.0f64];
                if !reduce_motion {
                    let _: () = msg_send![&*animator, setFrame: end_rect, display: Bool::YES];
                }
            }
        } else {
            QUICK_HIDING.store(false, Ordering::Release);
            let _: () = msg_send![ns_win, orderOut: nil];
            let _: () = msg_send![ns_win, setAlphaValue: 1.0f64];
            if hide_app {
                let app: Option<Retained<AnyObject>> =
                    msg_send![class!(NSApplication), sharedApplication];
                if let Some(app) = app {
                    let _: () = msg_send![&*app, hide: nil];
                }
            }
        }
        let _: () = msg_send![class!(NSAnimationContext), endGrouping];
    }
}

/// 判断窗口当前是否可见且处于前台激活状态。
pub fn is_window_visible_and_active(window: &Window) -> bool {
    if QUICK_HIDING.load(Ordering::Relaxed) {
        return false;
    }
    let Some(ns_win) = ns_window(window) else {
        return false;
    };
    // SAFETY: 主线程查询 NSWindow 与 NSApplication 状态。
    unsafe {
        let visible: Bool = msg_send![ns_win, isVisible];
        if !visible.as_bool() {
            return false;
        }
        let key: Bool = msg_send![ns_win, isKeyWindow];
        let app: Option<Retained<AnyObject>> = msg_send![class!(NSApplication), sharedApplication];
        let active = app.is_some_and(|a| {
            let active: Bool = msg_send![&*a, isActive];
            active.as_bool()
        });
        key.as_bool() && active
    }
}

/// 判断窗口当前是否可见。
pub fn is_window_visible(window: &Window) -> bool {
    let Some(ns_win) = ns_window(window) else {
        return false;
    };
    // SAFETY: 主线程查询 NSWindow 可见状态。
    unsafe {
        let visible: Bool = msg_send![ns_win, isVisible];
        visible.as_bool()
    }
}

#[cfg(test)]
mod quick_terminal_tests {
    use super::{quick_window_animated_rect, quick_window_rect};
    use crate::app::settings::QuickTerminalPosition;
    use objc2_core_foundation::{CGPoint, CGRect, CGSize};

    fn assert_close(actual: f64, expected: f64) {
        assert!(
            (actual - expected).abs() < 1e-6,
            "expected {expected}, got {actual}"
        );
    }

    #[test]
    fn quick_window_rect_positions_and_negative_multiscreen() {
        // 负坐标副屏 visibleFrame：origin = (-1920, -200), size = (1920, 1080)
        let vf = CGRect::new(CGPoint::new(-1920.0, -200.0), CGSize::new(1920.0, 1080.0));

        let top = quick_window_rect(vf, QuickTerminalPosition::Top, 80, 50);
        assert_close(top.size.width, 1536.0);
        assert_close(top.size.height, 540.0);
        assert_close(top.origin.x, -1920.0 + (1920.0 - 1536.0) * 0.5);
        assert_close(top.origin.y, -200.0 + 1080.0 - 540.0);

        let bottom = quick_window_rect(vf, QuickTerminalPosition::Bottom, 80, 50);
        assert_close(bottom.size.width, 1536.0);
        assert_close(bottom.size.height, 540.0);
        assert_close(bottom.origin.x, -1920.0 + (1920.0 - 1536.0) * 0.5);
        assert_close(bottom.origin.y, -200.0);

        let left = quick_window_rect(vf, QuickTerminalPosition::Left, 40, 50);
        assert_close(left.size.width, 768.0);
        assert_close(left.size.height, 1080.0);
        assert_close(left.origin.x, -1920.0);
        assert_close(left.origin.y, -200.0);

        let right = quick_window_rect(vf, QuickTerminalPosition::Right, 40, 50);
        assert_close(right.size.width, 768.0);
        assert_close(right.size.height, 1080.0);
        assert_close(right.origin.x, -1920.0 + 1920.0 - 768.0);
        assert_close(right.origin.y, -200.0);

        let center = quick_window_rect(vf, QuickTerminalPosition::Center, 50, 50);
        assert_close(center.size.width, 960.0);
        assert_close(center.size.height, 540.0);
        assert_close(center.origin.x, -1920.0 + 480.0);
        assert_close(center.origin.y, -200.0 + 270.0);
    }

    #[test]
    fn quick_window_animated_rect_directions_cap_and_center() {
        // 大尺寸：0.18 * 500 = 90 > 36，应被上限截断为 36pt。
        let big = CGRect::new(CGPoint::new(100.0, 200.0), CGSize::new(600.0, 500.0));
        for is_show in [true, false] {
            let top = quick_window_animated_rect(big, QuickTerminalPosition::Top, is_show);
            assert_close(top.origin.x, 100.0);
            assert_close(top.origin.y, 236.0);
            assert_close(top.size.width, 600.0);
            assert_close(top.size.height, 500.0);

            let bottom = quick_window_animated_rect(big, QuickTerminalPosition::Bottom, is_show);
            assert_close(bottom.origin.x, 100.0);
            assert_close(bottom.origin.y, 164.0);

            let left = quick_window_animated_rect(big, QuickTerminalPosition::Left, is_show);
            assert_close(left.origin.x, 64.0);
            assert_close(left.origin.y, 200.0);

            let right = quick_window_animated_rect(big, QuickTerminalPosition::Right, is_show);
            assert_close(right.origin.x, 136.0);
            assert_close(right.origin.y, 200.0);
        }

        // 小尺寸：0.18 * 100 = 18 < 36，按比例偏移 18pt。
        let small = CGRect::new(CGPoint::new(50.0, 80.0), CGSize::new(100.0, 100.0));
        let top_small = quick_window_animated_rect(small, QuickTerminalPosition::Top, true);
        assert_close(top_small.origin.y, 98.0);
        let left_small = quick_window_animated_rect(small, QuickTerminalPosition::Left, false);
        assert_close(left_small.origin.x, 32.0);

        // Center：呼出上浮 14pt（起点 y - 14），收起轻降 10pt（终点 y - 10）。
        let center_show = quick_window_animated_rect(big, QuickTerminalPosition::Center, true);
        assert_close(center_show.origin.x, 100.0);
        assert_close(center_show.origin.y, 186.0);

        let center_hide = quick_window_animated_rect(big, QuickTerminalPosition::Center, false);
        assert_close(center_hide.origin.x, 100.0);
        assert_close(center_hide.origin.y, 190.0);
    }
}


