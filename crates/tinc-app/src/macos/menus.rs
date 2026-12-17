//! macOS 原生顶部菜单栏、程序坞（Dock）菜单、右键菜单与文件夹选择器。

use super::*;

/// 统一菜单动作名，挂在 `winit` 应用委托上。
const MENU_ACTION: &CStr = c"tincMenuCommand:";

const MOD_SHIFT: usize = 1 << 17;
const MOD_CONTROL: usize = 1 << 18;
const MOD_OPTION: usize = 1 << 19;
const MOD_COMMAND: usize = 1 << 20;

/// 菜单命令回调（主线程调用）。
type CommandHandler = Box<dyn Fn(MenuCommand) + Send + Sync>;

static COMMAND_HANDLER: OnceLock<CommandHandler> = OnceLock::new();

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
            at_x -= size.width;
        }
        let point = CGPoint::new(at_x, f64::from(y));
        let Some(mode) = ns_string("kCFRunLoopDefaultMode") else {
            return;
        };
        let block = RcBlock::new(move || {
            // SAFETY: 已退出 `winit` 事件回调，在主运行循环默认模式下执行；先确认视图仍挂载于窗口。
            let ns_win: *mut AnyObject = msg_send![&*view, window];
            if !ns_win.is_null() {
                let _: bool = msg_send![
                    &*menu,
                    popUpMenuPositioningItem: None::<&AnyObject>,
                    atLocation: point,
                    inView: &*view
                ];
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
