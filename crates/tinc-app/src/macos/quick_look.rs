//! macOS Quick Look 面板速览（`tinc preview` / 媒体与文档预览）。

use super::*;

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

