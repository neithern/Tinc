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

/// 读取系统通用剪贴板中的本地文件路径列表（例如在访达或 VS Code 资源管理器中 `⌘C` 复制的文件或文件夹）。
pub fn clipboard_files() -> Vec<PathBuf> {
    // SAFETY: 主线程调用 AppKit `NSPasteboard.generalPasteboard` 并复用 `service_paths` 读取文件 URL。
    let files = unsafe {
        let pb: *mut AnyObject = msg_send![class!(NSPasteboard), generalPasteboard];
        pb.as_ref().map(|pb| service_paths(pb)).unwrap_or_default()
    };
    if files.is_empty() {
        pasteboard::pasteboard_vscode_files()
    } else {
        files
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

/// 按需枚举本机 macOS 系统与用户音效目录（`/System/Library/Sounds`、`/Library/Sounds`、`~/Library/Sounds`）
/// 中的可用音效名称；首次打开设置下拉菜单时懒扫描一次并缓存，冷启动零 I/O。
pub fn system_sound_names() -> &'static [String] {
    static SOUNDS: std::sync::OnceLock<Vec<String>> = std::sync::OnceLock::new();
    SOUNDS.get_or_init(|| {
        let mut dirs = vec![
            std::path::PathBuf::from("/System/Library/Sounds"),
            std::path::PathBuf::from("/Library/Sounds"),
        ];
        if let Some(home) = std::env::var_os("HOME").filter(|v| !v.is_empty()) {
            dirs.push(std::path::PathBuf::from(home).join("Library/Sounds"));
        }
        let mut names = Vec::new();
        for dir in dirs {
            let Ok(entries) = std::fs::read_dir(dir) else {
                continue;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                if !path.is_file() {
                    continue;
                }
                let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
                    continue;
                };
                if !["aiff", "aif", "wav", "caf", "m4a", "mp3", "au", "snd"]
                    .iter()
                    .any(|allowed| ext.eq_ignore_ascii_case(allowed))
                {
                    continue;
                }
                let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
                    continue;
                };
                if !stem.is_empty() && !stem.starts_with('.') {
                    names.push(stem.to_owned());
                }
            }
        }
        names.sort_by(|a, b| crate::app::state::cmp_ascii_ci(a, b));
        names.dedup_by(|a, b| a.eq_ignore_ascii_case(b));
        names
    })
}

/// 播放一条 macOS 系统提示音（用于终端响铃与 Agent 通知提示音，非阻塞）。
///
/// `sound_name` 为空字符串时使用系统默认提示音（`NSBeep`），否则按名称调用 `NSSound::soundNamed:`，
/// 未找到对应音效时自动回退到 `NSBeep`。切换试听不同音效时自动停止上一条仍在播放的系统音效。
pub fn play_notification_sound(sound_name: &str) {
    thread_local! {
        static LAST_SOUND: std::cell::RefCell<Option<String>> = const { std::cell::RefCell::new(None) };
    }
    // SAFETY: 主线程调用 AppKit `NSSound` 公开 API；未找到指定音效或为空时回退到 `NSBeep`。
    unsafe {
        LAST_SOUND.with(|cell| {
            if let Some(prev) = cell.borrow().as_deref()
                && !prev.eq_ignore_ascii_case(sound_name)
                && let Some(prev_ns) = ns_string(prev)
            {
                let prev_sound: *mut AnyObject =
                    msg_send![class!(NSSound), soundNamed: &*prev_ns];
                if let Some(prev_sound) = prev_sound.as_ref() {
                    let _: Bool = msg_send![prev_sound, stop];
                }
            }
        });
        if !sound_name.is_empty()
            && let Some(name) = ns_string(sound_name)
        {
            let sound: *mut AnyObject = msg_send![class!(NSSound), soundNamed: &*name];
            if let Some(sound) = sound.as_ref() {
                let _: Bool = msg_send![sound, stop];
                let _: Bool = msg_send![sound, play];
                LAST_SOUND.with(|cell| *cell.borrow_mut() = Some(sound_name.to_owned()));
                return;
            }
        }
        LAST_SOUND.with(|cell| *cell.borrow_mut() = None);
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
    let _ = crate::worker::run_blocking(move || {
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
#[allow(dead_code)]
mod text_input;

pub use text_input::{InputContext, with_inserted_text};

/// 直接零拷贝挂载 `winc-app` 的 macOS `CADisplayLink`（VSync 60–120Hz）模块（通过符号链接支持 `display_link/tests.rs` 解析）。
mod display_link;

pub use display_link::DisplayLink;

/// 直接零拷贝挂载 `winc-app` 的 macOS 剪贴板图片读写模块（通过符号链接支持 `pasteboard/tests.rs` 解析）。
#[allow(dead_code)]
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
    TrafficLights, keep_title_bar_drags, mouse_location, reduce_motion, sync_apple_languages,
    title_bar_double_click, window_corner_radii,
};

/// 直接零拷贝挂载 `winc-app` 的 macOS 辅助功能选区暴露模块（通过符号链接支持 `accessibility/tests.rs` 解析）。
#[allow(dead_code)]
mod accessibility;

pub use accessibility::{SelectedText, expose_selection, publish_selection};

#[cfg(test)]
#[path = "../../../vendor/winc/crates/winc-app/src/macos/tests.rs"]
mod tests;

/// 截获内容视图的按键与输入法提交，补足 `winit` 对系统字符面板（Emoji）、系统听写与输入法直出文字的处理。
///
/// 通过上游 [`InputContext::update`] 写入空文档光标 `{0, 0}`，复用 `text_input` 内置的 `selectedRange` 挂钩：
/// 未组字时向系统听写返回 `{0, 0}` 有效插入点，组字期间自动回退给 `winit` 原实现。
/// 调用方必须在窗口存活期间持有返回的 [`InputContext`]（内部仅保存 `Weak` 引用，
/// 若丢弃会导致 `firstRectForCharacterRange:` 判定窗口已关闭并返回 `CGRect::ZERO`，使输入法选框掉到屏幕左下角）。
#[must_use]
pub fn hook_text_input(
    window: &Arc<Window>,
    on_text: impl Fn(String) + Send + Sync + 'static,
) -> Option<std::rc::Rc<InputContext>> {
    let ctx = text_input::hook_text_input(
        window,
        Some(crate::winc::WindowProxy::new(
            move |crate::app::UserEvent::NativeText(text)| on_text(text),
        )),
    )?;
    ctx.update(Some((&ropey::Rope::new(), winc_core::Selection::point(0))));
    Some(ctx)
}



mod announce;
mod appearance;
mod menus;
mod quick_look;
mod quick_terminal;

pub(crate) use announce::announce;
pub(crate) use appearance::apply_window_appearance;
pub use appearance::system_is_dark;
pub(crate) use menus::{install_menus, suspend_menu_shortcuts, update_menu_shortcuts};
pub use menus::{pick_folder, popup_menu, rebuild_menus};
pub use quick_look::{quick_look_close, quick_look_preview};
pub(crate) use quick_terminal::{
    hide_quick_window, install_quick_hotkey, resize_quick_window_in_place, show_quick_window,
    suspend_quick_hotkey, update_quick_hotkey,
};
pub use quick_terminal::{
    configure_quick_window, is_window_visible, is_window_visible_and_active,
};
