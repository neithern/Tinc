//! macOS 原生顶部菜单栏、程序坞（Dock）菜单、右键菜单与文件夹选择器。

use std::cell::RefCell;

use super::*;
use crate::app::shortcuts::{
    APPKIT_MOD_COMMAND as MOD_COMMAND, APPKIT_MOD_CONTROL as MOD_CONTROL, ShortcutMap,
};

/// 统一菜单动作名，挂在 `winit` 应用委托上。
const MENU_ACTION: &CStr = c"tincMenuCommand:";

/// 菜单命令回调（主线程调用）。
type CommandHandler = Box<dyn Fn(MenuCommand) + Send + Sync>;

static COMMAND_HANDLER: OnceLock<CommandHandler> = OnceLock::new();

/// 当前生效的快捷键映射（主线程菜单构建、原地更新与右键菜单共用）。
static CURRENT_SHORTCUTS: Mutex<Option<Arc<ShortcutMap>>> = Mutex::new(None);

/// 录制暂停期间暂存的菜单项加速键：`(item, keyEquivalent, modifierMask)`。
type SuspendedShortcuts = Vec<(Retained<AnyObject>, Retained<AnyObject>, usize)>;

thread_local! {
    /// 录制快捷键期间被临时清空的菜单项列表（主线程独占，非空即表示处于暂停态）。
    static SUSPENDED_SHORTCUTS: RefCell<SuspendedShortcuts> = const { RefCell::new(Vec::new()) };
}

fn current_shortcuts() -> Option<Arc<ShortcutMap>> {
    CURRENT_SHORTCUTS.lock().ok().and_then(|g| g.clone())
}

fn current_menu_key_equivalent(command: MenuCommand) -> (&'static str, usize) {
    current_shortcuts().map_or(("", 0), |map| map.menu_key_equivalent(command))
}

/// 持有构建好的 Dock 菜单对象，保证 `applicationDockMenu:` 返回指针在进程生命周期内有效。
struct DockMenu(Retained<AnyObject>);

// SAFETY: `DockMenu` 仅在主线程经由 `Mutex` 读取与替换（`install_menus` / `rebuild_menus` /
// `applicationDockMenu:` 均运行在 AppKit 主线程）。
unsafe impl Send for DockMenu {}

static DOCK_MENU: Mutex<Option<DockMenu>> = Mutex::new(None);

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
pub(crate) fn install_menus(
    shortcuts: Arc<ShortcutMap>,
    on_command: impl Fn(MenuCommand) + Send + Sync + 'static,
) {
    if let Ok(mut guard) = CURRENT_SHORTCUTS.lock() {
        *guard = Some(Arc::clone(&shortcuts));
    }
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

        build_main_menu(&shortcuts);
    }
}

/// 界面语言切换后原地重建 macOS 原生顶部菜单栏与程序坞菜单（沿用当前自定义快捷键）。
pub fn rebuild_menus() {
    if COMMAND_HANDLER.get().is_none() {
        return;
    }
    let Some(shortcuts) = current_shortcuts() else {
        return;
    };
    let was_suspended = SUSPENDED_SHORTCUTS.with_borrow(|s| !s.is_empty());
    if was_suspended {
        // 先还原应用菜单中的 `⌘Q`/`⌘H`/`⌥⌘H`，避免清空暂存后系统菜单加速键永久丢失。
        suspend_menu_shortcuts(false);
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
        build_main_menu(&shortcuts);
    }
    if was_suspended {
        suspend_menu_shortcuts(true);
    }
}

/// 快捷键变更后原地遍历 `NSApp.mainMenu` 更新全部 `tincMenuCommand:` 菜单项加速键（无需重建菜单）。
///
/// 若当前正处于录制暂停态，仅更新缓存与暂存还原记录，不提前暴露加速键；恢复暂停时自动应用最新表。
pub(crate) fn update_menu_shortcuts(shortcuts: Arc<ShortcutMap>) {
    if let Ok(mut guard) = CURRENT_SHORTCUTS.lock() {
        *guard = Some(Arc::clone(&shortcuts));
    }
    if COMMAND_HANDLER.get().is_none() {
        return;
    }
    let is_suspended = SUSPENDED_SHORTCUTS.with_borrow_mut(|saved| {
        if saved.is_empty() {
            return false;
        }
        let action_sel = Sel::register(MENU_ACTION);
        for (item, key_slot, mask_slot) in saved.iter_mut() {
            // SAFETY: 主线程读取暂存的 `NSMenuItem` 属性。
            unsafe {
                let act: Option<Sel> = msg_send![&**item, action];
                if act != Some(action_sel) {
                    continue;
                }
                let tag: isize = msg_send![&**item, tag];
                if let Some(cmd) = MenuCommand::from_tag(tag) {
                    let (key, mask) = shortcuts.menu_key_equivalent(cmd);
                    if let Some(ns_key) = ns_string(key) {
                        *key_slot = ns_key;
                        *mask_slot = mask;
                    }
                }
            }
        }
        true
    });
    if is_suspended {
        return;
    }
    // SAFETY: 主线程遍历 `mainMenu` 原地更新 `keyEquivalent` 与 `keyEquivalentModifierMask`。
    unsafe {
        let app: *mut AnyObject = msg_send![class!(NSApplication), sharedApplication];
        let Some(app) = app.as_ref() else {
            return;
        };
        let main_menu: *mut AnyObject = msg_send![app, mainMenu];
        if let Some(main_menu) = main_menu.as_ref() {
            apply_menu_shortcuts(main_menu, &shortcuts);
        }
    }
}

/// 暂停（`true`）或恢复（`false`）顶部菜单栏全部菜单项的快捷键（供设置页录制快捷键期间防抢占）。
///
/// 幂等：重复暂停不会覆盖已保存记录，重复恢复为空操作；恢复后自动同步最新 `CURRENT_SHORTCUTS`。
pub(crate) fn suspend_menu_shortcuts(suspend: bool) {
    let resumed = SUSPENDED_SHORTCUTS.with_borrow_mut(|saved| {
        if !suspend {
            if saved.is_empty() {
                return false;
            }
            for (item, key, mask) in saved.drain(..) {
                // SAFETY: `item` 与 `key` 均为暂停时 retain 的有效 AppKit 对象，在主线程还原。
                unsafe {
                    let () = msg_send![&*item, setKeyEquivalent: &*key];
                    let () = msg_send![&*item, setKeyEquivalentModifierMask: mask];
                }
            }
            return true;
        }
        if !saved.is_empty() {
            return false;
        }
        // SAFETY: 主线程递归清空 `mainMenu`（含应用菜单 `⌘Q`/`⌘H`/`⌘,` 与窗口菜单 `⌘M`/`⌃⌘F`）加速键。
        unsafe {
            let app: *mut AnyObject = msg_send![class!(NSApplication), sharedApplication];
            let Some(app) = app.as_ref() else {
                return false;
            };
            let main_menu: *mut AnyObject = msg_send![app, mainMenu];
            let Some(empty) = ns_string("") else {
                return false;
            };
            if let Some(main_menu) = main_menu.as_ref() {
                clear_menu_shortcuts_recursive(main_menu, &empty, saved);
            }
        }
        false
    });
    if resumed && let Some(shortcuts) = current_shortcuts() {
        // 恢复后补刷一遍所有 `tincMenuCommand:` 项，确保录制期间从空变为非空的绑定也立即生效。
        // SAFETY: 主线程调用公开 AppKit setter。
        unsafe {
            let app: *mut AnyObject = msg_send![class!(NSApplication), sharedApplication];
            if let Some(app) = app.as_ref() {
                let main_menu: *mut AnyObject = msg_send![app, mainMenu];
                if let Some(main_menu) = main_menu.as_ref() {
                    apply_menu_shortcuts(main_menu, &shortcuts);
                }
            }
        }
    }
}

unsafe fn clear_menu_shortcuts_recursive(
    menu: &AnyObject,
    empty: &AnyObject,
    saved: &mut SuspendedShortcuts,
) {
    // SAFETY: 调用方保证在主线程且 `menu` / `empty` 有效。
    unsafe {
        let count: isize = msg_send![menu, numberOfItems];
        for i in 0..count {
            let item: *mut AnyObject = msg_send![menu, itemAtIndex: i];
            let Some(item) = Retained::retain(item) else {
                continue;
            };
            let submenu: *mut AnyObject = msg_send![&*item, submenu];
            if let Some(submenu) = submenu.as_ref() {
                clear_menu_shortcuts_recursive(submenu, empty, saved);
            }
            let key: *mut AnyObject = msg_send![&*item, keyEquivalent];
            let Some(key) = Retained::retain(key) else {
                continue;
            };
            let len: usize = msg_send![&*key, length];
            if len == 0 {
                continue;
            }
            let mask: usize = msg_send![&*item, keyEquivalentModifierMask];
            let () = msg_send![&*item, setKeyEquivalent: empty];
            let () = msg_send![&*item, setKeyEquivalentModifierMask: 0usize];
            saved.push((item, key, mask));
        }
    }
}

unsafe fn apply_menu_shortcuts(menu: &AnyObject, shortcuts: &ShortcutMap) {
    let action_sel = Sel::register(MENU_ACTION);
    // SAFETY: 调用方保证在主线程且 `menu` 有效。
    unsafe {
        let count: isize = msg_send![menu, numberOfItems];
        for i in 0..count {
            let item: *mut AnyObject = msg_send![menu, itemAtIndex: i];
            let Some(item) = item.as_ref() else {
                continue;
            };
            let submenu: *mut AnyObject = msg_send![item, submenu];
            if let Some(submenu) = submenu.as_ref() {
                apply_menu_shortcuts(submenu, shortcuts);
            }
            let act: Option<Sel> = msg_send![item, action];
            if act != Some(action_sel) {
                continue;
            }
            let tag: isize = msg_send![item, tag];
            let Some(cmd) = MenuCommand::from_tag(tag) else {
                continue;
            };
            let (key, mask) = shortcuts.menu_key_equivalent(cmd);
            if let Some(ns_key) = ns_string(key) {
                let () = msg_send![item, setKeyEquivalent: &*ns_key];
                let () = msg_send![item, setKeyEquivalentModifierMask: mask];
            }
        }
    }
}


/// 在下一轮主运行循环默认模式中于窗口逻辑坐标 `(x, y)` 处弹出原生 macOS 菜单
/// （统一支持副标题、勾选状态与子菜单）。
///
/// 不在 `winit` 事件回调内同步进入 `NSMenu` 的嵌套运行循环（同步自上游 Winc `d6369355b` / `d5bc647a2`）：
/// 菜单跟踪期间 `AppKit` 派发延迟手势或 `RunLoop` 块时，若外层 `winit` 回调尚未返回会重入崩溃。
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
    // SAFETY: 在主线程操作 AppKit 公开 API；`Retained::retain` 确保延迟块执行时视图仍有效。
    unsafe {
        let Some(view) = Retained::retain(std::ptr::from_ref(view).cast_mut()) else {
            return;
        };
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
            at_x = (at_x - size.width).max(4.0);
        }
        let point = CGPoint::new(at_x, f64::from(y));
        let Some(mode) = ns_string("kCFRunLoopDefaultMode") else {
            return;
        };
        let block = RcBlock::new(move || {
            // SAFETY: 已退出 `winit` 事件回调，在主运行循环默认模式下执行；先确认视图仍挂载于窗口，
            // 再将翻转视图坐标换算为屏幕坐标并以 `inView: nil` 弹出（对齐上游 Winc #2080，
            // 避免屏幕底部弹出时触发 AppKit 翻转定位错误导致菜单跳顶、高度塌陷与无法滚动）。
            let ns_win: *mut AnyObject = msg_send![&*view, window];
            if !ns_win.is_null() {
                let window_point: CGPoint = msg_send![
                    &*view,
                    convertPoint: point,
                    toView: std::ptr::null::<AnyObject>()
                ];
                let screen_point: CGPoint = msg_send![
                    ns_win,
                    convertPointToScreen: window_point
                ];
                // `inView: nil` 不继承窗口外观：弹出期间临时同步 `NSApp` 外观为窗口外观，关闭后还原。
                let ns_app: *mut AnyObject = msg_send![class!(NSApplication), sharedApplication];
                let prev_app = (!ns_app.is_null())
                    .then(|| {
                        let appearance: *mut AnyObject = msg_send![ns_app, appearance];
                        Retained::retain(appearance)
                    })
                    .flatten();
                let win_app: *mut AnyObject = msg_send![ns_win, appearance];
                let prev_ptr = prev_app
                    .as_deref()
                    .map_or(std::ptr::null::<AnyObject>(), std::ptr::from_ref);
                let synced = !ns_app.is_null() && prev_ptr != win_app.cast_const();
                if synced {
                    let () = msg_send![ns_app, setAppearance: win_app];
                }
                let _: bool = msg_send![
                    &*menu,
                    popUpMenuPositioningItem: None::<&AnyObject>,
                    atLocation: screen_point,
                    inView: std::ptr::null::<AnyObject>()
                ];
                if synced {
                    let () = msg_send![ns_app, setAppearance: prev_ptr];
                }
            }
        });
        let run_loop: *mut AnyObject = msg_send![class!(NSRunLoop), mainRunLoop];
        let Some(run_loop) = run_loop.as_ref() else {
            return;
        };
        let modes: *mut AnyObject = msg_send![class!(NSArray), arrayWithObject: &*mode];
        let Some(modes) = modes.as_ref() else {
            return;
        };
        let () = msg_send![run_loop, performInModes: modes, block: &*block];
    }
}

/// 判断当前 macOS 应用有效外观是否为深色（用于原生菜单混合图标配色）。
unsafe fn app_is_dark_appearance() -> bool {
    // SAFETY: 主线程查询 `NSApplication.sharedApplication.effectiveAppearance.name`。
    unsafe {
        let app: *mut AnyObject = msg_send![class!(NSApplication), sharedApplication];
        let Some(app) = app.as_ref() else {
            return false;
        };
        let appearance: *mut AnyObject = msg_send![app, effectiveAppearance];
        let Some(appearance) = appearance.as_ref() else {
            return false;
        };
        let name: *mut AnyObject = msg_send![appearance, name];
        let Some(name) = name.as_ref() else {
            return false;
        };
        let utf8: *const c_char = msg_send![name, UTF8String];
        if utf8.is_null() {
            return false;
        }
        CStr::from_ptr(utf8).to_string_lossy().contains("Dark")
    }
}

/// 将 `AgentKind` 光栅化为 16×16 pt（32×32 px `@2x`）原生 `NSImage` 供 `NSMenuItem.image` 使用，
/// 并按 `(AgentKind, dark)` 在主线程缓存，避免每次弹出菜单重复解码与面积滤波降采样。
unsafe fn make_agent_menu_image(
    kind: crate::agent::AgentKind,
    dark: bool,
) -> Option<Retained<AnyObject>> {
    use std::cell::RefCell;
    use std::collections::HashMap;

    thread_local! {
        static MENU_ICON_CACHE: RefCell<HashMap<(crate::agent::AgentKind, bool), Retained<AnyObject>>> =
            RefCell::new(HashMap::new());
    }

    if let Some(cached) = MENU_ICON_CACHE.with(|c| c.borrow().get(&(kind, dark)).cloned()) {
        return Some(cached);
    }

    const PX: isize = 32;
    const PT: f64 = 16.0;
    let (rgba, is_template) = crate::view::agent_icons::rasterize_menu_icon(kind, PX as u32, dark);
    // SAFETY: 主线程通过 AppKit `NSBitmapImageRep` + `NSImage` 构造位图并拷贝像素数据。
    let img = unsafe {
        let color_space = ns_string("NSDeviceRGBColorSpace")?;
        let rep_alloc: *mut AnyObject = msg_send![class!(NSBitmapImageRep), alloc];
        if rep_alloc.is_null() {
            return None;
        }
        let null_planes: *mut *mut u8 = std::ptr::null_mut();
        let rep: *mut AnyObject = msg_send![
            rep_alloc,
            initWithBitmapDataPlanes: null_planes,
            pixelsWide: PX,
            pixelsHigh: PX,
            bitsPerSample: 8isize,
            samplesPerPixel: 4isize,
            hasAlpha: true,
            isPlanar: false,
            colorSpaceName: &*color_space,
            bytesPerRow: PX * 4,
            bitsPerPixel: 32isize
        ];
        let rep = Retained::from_raw(rep)?;
        let dst: *mut u8 = msg_send![&*rep, bitmapData];
        if dst.is_null() {
            return None;
        }
        std::ptr::copy_nonoverlapping(rgba.as_ptr(), dst, rgba.len());

        let img_alloc: *mut AnyObject = msg_send![class!(NSImage), alloc];
        if img_alloc.is_null() {
            return None;
        }
        let size = CGSize::new(PT, PT);
        let img: *mut AnyObject = msg_send![img_alloc, initWithSize: size];
        let img = Retained::from_raw(img)?;
        let () = msg_send![&*img, addRepresentation: &*rep];
        let () = msg_send![&*img, setTemplate: is_template];
        img
    };
    MENU_ICON_CACHE.with(|c| {
        c.borrow_mut().insert((kind, dark), img.clone());
    });
    Some(img)
}

/// 将自定义 Agent 的双字母（中文单字）圆角徽标绘制为 16×16 pt（32×32 px `@2x`）原生 `NSImage`，
/// 按 `(monogram, dark)` 在主线程缓存（上限 64 项）。
unsafe fn make_custom_agent_menu_image(name: &str, dark: bool) -> Option<Retained<AnyObject>> {
    use std::cell::RefCell;
    use std::collections::HashMap;

    thread_local! {
        static CUSTOM_MENU_ICON_CACHE: RefCell<HashMap<(String, bool), Retained<AnyObject>>> =
            RefCell::new(HashMap::new());
    }

    let mut buf = [0u8; 8];
    let monogram = crate::view::agent_icons::custom_agent_monogram(name, &mut buf);
    let key = (monogram.to_owned(), dark);
    if let Some(cached) = CUSTOM_MENU_ICON_CACHE.with(|c| c.borrow().get(&key).cloned()) {
        return Some(cached);
    }

    const PX: isize = 32;
    const PT: f64 = 16.0;
    unsafe extern "C" {
        static NSFontAttributeName: &'static AnyObject;
        static NSForegroundColorAttributeName: &'static AnyObject;
    }

    // SAFETY: 主线程通过离屏 `NSBitmapImageRep` + `NSGraphicsContext` 绘制 2x 圆角字母徽标。
    let img = unsafe {
        let color_space = ns_string("NSDeviceRGBColorSpace")?;
        let rep_alloc: *mut AnyObject = msg_send![class!(NSBitmapImageRep), alloc];
        if rep_alloc.is_null() {
            return None;
        }
        let null_planes: *mut *mut u8 = std::ptr::null_mut();
        let rep: *mut AnyObject = msg_send![
            rep_alloc,
            initWithBitmapDataPlanes: null_planes,
            pixelsWide: PX,
            pixelsHigh: PX,
            bitsPerSample: 8isize,
            samplesPerPixel: 4isize,
            hasAlpha: true,
            isPlanar: false,
            colorSpaceName: &*color_space,
            bytesPerRow: PX * 4,
            bitsPerPixel: 32isize
        ];
        let rep = Retained::from_raw(rep)?;
        let () = msg_send![&*rep, setSize: CGSize::new(PT, PT)];

        let ctx: *mut AnyObject = msg_send![
            class!(NSGraphicsContext),
            graphicsContextWithBitmapImageRep: &*rep
        ];
        if ctx.is_null() {
            return None;
        }
        let () = msg_send![class!(NSGraphicsContext), saveGraphicsState];
        let () = msg_send![class!(NSGraphicsContext), setCurrentContext: ctx];

        let accent: *mut AnyObject = msg_send![class!(NSColor), controlAccentColor];
        let bg: *mut AnyObject = if !accent.is_null() {
            msg_send![accent, colorWithAlphaComponent: 0.22f64]
        } else {
            msg_send![class!(NSColor), colorWithWhite: if dark { 1.0f64 } else { 0.0f64 }, alpha: 0.16f64]
        };
        if !bg.is_null() {
            let () = msg_send![bg, setFill];
            let rect = CGRect::new(CGPoint::new(0.5, 0.5), CGSize::new(15.0, 15.0));
            let path: *mut AnyObject = msg_send![
                class!(NSBezierPath),
                bezierPathWithRoundedRect: rect,
                xRadius: 3.5f64,
                yRadius: 3.5f64
            ];
            if !path.is_null() {
                let () = msg_send![path, fill];
            }
        }

        if let Some(ns_text) = ns_string(monogram) {
            let font: *mut AnyObject =
                msg_send![class!(NSFont), systemFontOfSize: 8.5f64, weight: 0.23f64];
            let fg: *mut AnyObject = if dark {
                msg_send![class!(NSColor), colorWithWhite: 0.94f64, alpha: 1.0f64]
            } else {
                msg_send![class!(NSColor), colorWithWhite: 0.12f64, alpha: 1.0f64]
            };
            let attrs: *mut AnyObject =
                msg_send![class!(NSMutableDictionary), dictionaryWithCapacity: 2usize];
            if !attrs.is_null() && !font.is_null() && !fg.is_null() {
                let () = msg_send![attrs, setObject: font, forKey: NSFontAttributeName];
                let () = msg_send![attrs, setObject: fg, forKey: NSForegroundColorAttributeName];
                let text_size: CGSize = msg_send![&*ns_text, sizeWithAttributes: attrs];
                let tx = ((PT - text_size.width) * 0.5).max(0.0);
                let ty = ((PT - text_size.height) * 0.5).max(0.0);
                let () = msg_send![&*ns_text, drawAtPoint: CGPoint::new(tx, ty), withAttributes: attrs];
            }
        }

        let () = msg_send![class!(NSGraphicsContext), restoreGraphicsState];

        let img_alloc: *mut AnyObject = msg_send![class!(NSImage), alloc];
        if img_alloc.is_null() {
            return None;
        }
        let img: *mut AnyObject = msg_send![img_alloc, initWithSize: CGSize::new(PT, PT)];
        let img = Retained::from_raw(img)?;
        let () = msg_send![&*img, addRepresentation: &*rep];
        let () = msg_send![&*img, setTemplate: false];
        img
    };

    CUSTOM_MENU_ICON_CACHE.with(|c| {
        let mut cache = c.borrow_mut();
        if cache.len() >= 64 {
            cache.clear();
        }
        cache.insert(key, img.clone());
    });
    Some(img)
}

unsafe fn populate_popup_menu(
    menu: &AnyObject,
    entries: &[PopupEntry],
    delegate: &AnyObject,
) {
    // SAFETY: 调用方保证 `menu` 与 `delegate` 在主线程有效。
    unsafe {
        let dark = app_is_dark_appearance();
        for entry in entries {
            match entry {
                PopupEntry::Separator => add_separator(menu),
                PopupEntry::Item {
                    title,
                    subtitle,
                    command,
                    enabled,
                    checked,
                    icon,
                } => {
                    let (key, mask) = current_menu_key_equivalent(*command);
                    if let Some(mi) =
                        add_cmd_item(menu, title, *command, key, mask, delegate)
                    {
                        let () = msg_send![&*mi, setEnabled: *enabled];
                        if *checked {
                            let () = msg_send![&*mi, setState: 1isize];
                        }
                        let menu_img = match icon {
                            Some(crate::menu::MenuIcon::Agent(kind)) => {
                                make_agent_menu_image(*kind, dark)
                            }
                            Some(crate::menu::MenuIcon::CustomAgent(name)) => {
                                make_custom_agent_menu_image(name, dark)
                            }
                            None => None,
                        };
                        if let Some(img) = menu_img {
                            let () = msg_send![&*mi, setImage: &*img];
                            let vis_sel = sel!(setPreferredImageVisibility:);
                            let responds: Bool = msg_send![&*mi, respondsToSelector: vis_sel];
                            if responds.as_bool() {
                                // macOS 27+ SDK 起 AppKit 默认隐藏 `NSMenuItem` 图标，显式设为
                                // `NSMenuItemImageVisibilityVisible` (`1`) 以确保 Agent 图标可见。
                                let () = msg_send![&*mi, setPreferredImageVisibility: 1isize];
                            }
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

/// 按 `ShortcutMap` 查表向菜单添加命令项（统一单一数据源，消除菜单内硬编码加速键）。
unsafe fn add_mapped_cmd_item(
    menu: &AnyObject,
    title: &str,
    command: MenuCommand,
    shortcuts: &ShortcutMap,
    target: &AnyObject,
) -> Option<Retained<AnyObject>> {
    let (key, mask) = shortcuts.menu_key_equivalent(command);
    // SAFETY: 调用方保证 `menu` 和 `target` 在主线程有效。
    unsafe { add_cmd_item(menu, title, command, key, mask, target) }
}

/// 构建完整顶部菜单栏与程序坞菜单。
///
/// # Safety
///
/// 只能在主线程调用，且 `MENU_ACTION` 已注册在应用委托类上。
unsafe fn build_main_menu(shortcuts: &ShortcutMap) {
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

        // 1. 本地化「Tinc」应用菜单（并将「关于」改绑到设置关于页），首次安装时插入「设置…」，重建时原地更新标题与加速键。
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
                if !has_settings {
                    let (key, mask) = shortcuts.menu_key_equivalent(MenuCommand::Settings);
                    if let Some(settings) = make_cmd_item(
                        tr("设置…", "Settings…"),
                        MenuCommand::Settings,
                        key,
                        mask,
                        delegate,
                    ) {
                        let count: isize = msg_send![app_menu, numberOfItems];
                        let index = count.min(3);
                        let () = msg_send![app_menu, insertItem: &*settings, atIndex: index];
                        let sep: *mut AnyObject = msg_send![class!(NSMenuItem), separatorItem];
                        if let Some(sep) = sep.as_ref() {
                            let () = msg_send![app_menu, insertItem: sep, atIndex: index + 1];
                        }
                    }
                } else {
                    apply_menu_shortcuts(app_menu, shortcuts);
                }
            }
        }

        // 2. 「Shell」菜单：按「新建 / 分屏 / 输入与 Agent / herdr-core / 关闭」分组整理。
        if let Some(menu) = new_menu("Shell") {
            // 新建
            add_mapped_cmd_item(&menu, tr("新建标签", "New Tab"), MenuCommand::NewTab, shortcuts, delegate);
            add_mapped_cmd_item(&menu, tr("新建窗口", "New Window"), MenuCommand::NewWindow, shortcuts, delegate);

            // 分屏
            add_separator(&menu);
            add_mapped_cmd_item(&menu, tr("向右拆分", "Split Right"), MenuCommand::SplitRight, shortcuts, delegate);
            add_mapped_cmd_item(&menu, tr("向下拆分", "Split Down"), MenuCommand::SplitDown, shortcuts, delegate);

            // 输入与 Agent
            add_separator(&menu);
            add_mapped_cmd_item(
                &menu,
                tr("广播输入到所有窗格", "Broadcast Input to All Panes"),
                MenuCommand::ToggleBroadcastInput,
                shortcuts,
                delegate,
            );
            let lock_title = tr("锁定 / 解锁当前窗格", "Lock / Unlock Current Pane");
            if let Some(mi) = add_mapped_cmd_item(
                &menu,
                lock_title,
                MenuCommand::ToggleLockPane,
                shortcuts,
                delegate,
            ) {
                set_item_subtitle(&mi, lock_title, tr("防止外部写入", "Prevent external writes"));
            }
            add_mapped_cmd_item(
                &menu,
                tr("发送选区 / 命令给 Agent", "Send Selection / Command to Agent"),
                MenuCommand::SendToAgent,
                shortcuts,
                delegate,
            );

            // Herdr
            add_separator(&menu);
            if let Some(hc_menu) = new_menu("Herdr") {
                add_mapped_cmd_item(
                    &hc_menu,
                    tr("新建 Herdr 终端", "New Herdr Terminal"),
                    MenuCommand::NewHcTab,
                    shortcuts,
                    delegate,
                );
                add_mapped_cmd_item(
                    &hc_menu,
                    tr("附加到运行中终端…", "Attach to Running Terminal…"),
                    MenuCommand::AttachHcMenu,
                    shortcuts,
                    delegate,
                );
                add_mapped_cmd_item(
                    &hc_menu,
                    tr("在远程机器新建终端…", "New Terminal on Remote Machine…"),
                    MenuCommand::RemoteHcMachinesMenu,
                    shortcuts,
                    delegate,
                );
                append_submenu(&menu, "Herdr", &hc_menu);
            }

            // 关闭
            add_separator(&menu);
            add_mapped_cmd_item(&menu, tr("关闭窗格", "Close Pane"), MenuCommand::ClosePane, shortcuts, delegate);
            add_mapped_cmd_item(&menu, tr("关闭窗口", "Close Window"), MenuCommand::CloseWindow, shortcuts, delegate);
            append_submenu(main_menu, "Shell", &menu);
        }

        // 3. 「编辑」菜单。
        let edit_title = tr("编辑", "Edit");
        if let Some(menu) = new_menu(edit_title) {
            add_mapped_cmd_item(&menu, tr("剪切", "Cut"), MenuCommand::Cut, shortcuts, delegate);
            add_mapped_cmd_item(&menu, tr("复制", "Copy"), MenuCommand::Copy, shortcuts, delegate);
            add_mapped_cmd_item(&menu, tr("粘贴", "Paste"), MenuCommand::Paste, shortcuts, delegate);
            add_mapped_cmd_item(&menu, tr("全选", "Select All"), MenuCommand::SelectAll, shortcuts, delegate);
            add_separator(&menu);
            add_mapped_cmd_item(&menu, tr("查找…", "Find…"), MenuCommand::Find, shortcuts, delegate);
            add_mapped_cmd_item(&menu, tr("全局查找…", "Global Find…"), MenuCommand::GlobalFind, shortcuts, delegate);
            add_mapped_cmd_item(&menu, tr("清屏", "Clear"), MenuCommand::Clear, shortcuts, delegate);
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
            // 命令面板
            add_mapped_cmd_item(
                &menu,
                tr("显示命令面板…", "Show Command Palette…"),
                MenuCommand::ShowCommands,
                shortcuts,
                delegate,
            );
            add_mapped_cmd_item(
                &menu,
                tr("快速切换目录…", "Quick Open Directory…"),
                MenuCommand::QuickOpenDir,
                shortcuts,
                delegate,
            );
            add_separator(&menu);

            // 面板与关注
            add_mapped_cmd_item(&menu, tr("Agent 面板", "Agent Panel"), MenuCommand::ToggleAgentPanel, shortcuts, delegate);
            add_mapped_cmd_item(
                &menu,
                tr("跳到需要关注的终端", "Jump to Terminal Needing Attention"),
                MenuCommand::NextAttention,
                shortcuts,
                delegate,
            );
            add_mapped_cmd_item(
                &menu,
                tr("显示 / 隐藏下拉终端", "Show / Hide Quick Terminal"),
                MenuCommand::ToggleQuickTerminal,
                shortcuts,
                delegate,
            );

            // 标签与窗格
            add_separator(&menu);
            add_mapped_cmd_item(&menu, tr("上一个标签", "Previous Tab"), MenuCommand::PrevTab, shortcuts, delegate);
            add_mapped_cmd_item(&menu, tr("下一个标签", "Next Tab"), MenuCommand::NextTab, shortcuts, delegate);
            add_mapped_cmd_item(&menu, tr("放大 / 还原当前窗格", "Zoom / Restore Current Pane"), MenuCommand::ToggleZoomPane, shortcuts, delegate);
            add_mapped_cmd_item(&menu, tr("均分窗格", "Equalize Panes"), MenuCommand::EqualizeSplits, shortcuts, delegate);
            add_mapped_cmd_item(&menu, tr("与下一窗格互换位置", "Swap with Next Pane"), MenuCommand::SwapPaneNext, shortcuts, delegate);
            add_mapped_cmd_item(&menu, tr("拆出为独立标签", "Detach Pane to New Tab"), MenuCommand::DetachPane, shortcuts, delegate);
            let switch_pane_title = tr("切换窗格", "Switch Pane");
            if let Some(pane_menu) = new_menu(switch_pane_title) {
                add_mapped_cmd_item(&pane_menu, tr("上一个窗格", "Previous Pane"), MenuCommand::PrevPane, shortcuts, delegate);
                add_mapped_cmd_item(&pane_menu, tr("下一个窗格", "Next Pane"), MenuCommand::NextPane, shortcuts, delegate);
                add_separator(&pane_menu);
                add_mapped_cmd_item(&pane_menu, tr("切换到左侧窗格", "Focus Left Pane"), MenuCommand::FocusPaneLeft, shortcuts, delegate);
                add_mapped_cmd_item(&pane_menu, tr("切换到右侧窗格", "Focus Right Pane"), MenuCommand::FocusPaneRight, shortcuts, delegate);
                add_mapped_cmd_item(&pane_menu, tr("切换到上方窗格", "Focus Upper Pane"), MenuCommand::FocusPaneUp, shortcuts, delegate);
                add_mapped_cmd_item(&pane_menu, tr("切换到下方窗格", "Focus Lower Pane"), MenuCommand::FocusPaneDown, shortcuts, delegate);
                append_submenu(&menu, switch_pane_title, &pane_menu);
            }

            // 命令与输出
            add_separator(&menu);
            add_mapped_cmd_item(&menu, tr("上一个命令", "Previous Command"), MenuCommand::PrevBlock, shortcuts, delegate);
            add_mapped_cmd_item(&menu, tr("下一个命令", "Next Command"), MenuCommand::NextBlock, shortcuts, delegate);
            add_mapped_cmd_item(&menu, tr("折叠输出", "Fold Output"), MenuCommand::FoldOutput, shortcuts, delegate);
            add_mapped_cmd_item(&menu, tr("展开输出", "Unfold Output"), MenuCommand::UnfoldOutput, shortcuts, delegate);

            // 显示缩放
            add_separator(&menu);
            add_mapped_cmd_item(&menu, tr("放大", "Zoom In"), MenuCommand::ZoomIn, shortcuts, delegate);
            add_mapped_cmd_item(&menu, tr("缩小", "Zoom Out"), MenuCommand::ZoomOut, shortcuts, delegate);
            add_mapped_cmd_item(&menu, tr("实际大小", "Actual Size"), MenuCommand::ZoomReset, shortcuts, delegate);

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
            add_cmd_item(&menu, tr("更新日志", "Release Notes"), MenuCommand::ReleaseNotes, "", 0, delegate);
            add_cmd_item(&menu, tr("项目主页", "Project Homepage"), MenuCommand::OpenGitHub, "", 0, delegate);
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
