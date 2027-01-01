//! macOS 系统深浅色外观探测、窗口不透明度与毛玻璃（`NSVisualEffectView`）管理。

use super::*;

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
/// 当不透明度 `< 100%` 时，渲染图层统一保持 `opacity = 1.0` 与 `opaque = false`，
/// 由 `cpui-render` 逐像素 premultiplied alpha 合成，使背景透出底层毛玻璃（或桌面）的同时
/// 文字、光标与图标始终保持 100% 锐利；「仅外框」使用原生 `UnderWindowBackground`（21）材质，
/// 「整窗」使用 `HUDWindow`（13）材质；当不透明度为 `100%` 时恢复不透明窗口并隐藏毛玻璃以省去合成开销。
///
/// 当 `follow_system` 为 `true`（主题模式为「跟随系统」）时，必须将 `NSWindow.appearance`
/// 设为 `nil` 以继承系统外观；若强行给窗口锁定 `Aqua`/`DarkAqua`，`AppKit` 将不再向窗口派发
/// `viewDidChangeEffectiveAppearance`（`WindowEvent::ThemeChanged`），导致跟随系统失效。
pub(crate) fn apply_window_appearance(
    window: &Window,
    opacity_pct: u8,
    vibrancy: crate::app::settings::WindowVibrancyMode,
    follow_system: bool,
    dark: bool,
) {
    use crate::app::settings::WindowVibrancyMode;

    let (Some(ns_win), Some(content_view)) = (ns_window(window), ns_view(window)) else {
        return;
    };
    let alpha = crate::app::settings::TincPrefs::window_alpha_for(opacity_pct);
    let transparent = alpha < 0.999;
    let show_vibrancy = transparent && vibrancy != WindowVibrancyMode::Off;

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

        // 在 contentView 内放置毛玻璃背景，使用 zPosition 置于渲染子层下方；
        // 通过动态子类覆盖 hitTest: 返回 nil，让鼠标事件穿透到 winit 的 contentView。
        // 避免直接向 NSThemeFrame 添加子视图触发 AppKit 的 unknown subview 警告。
        let tag_str: Option<Retained<AnyObject>> =
            msg_send![class!(NSString), stringWithUTF8String: c"tinc.vibrancy".as_ptr()];
        let existing = find_vibrancy_view(content_view, tag_str.as_deref());
        let effect_view = if show_vibrancy {
            match existing {
                Some(v) => Some(v),
                None => vibrancy_view_class().and_then(|cls| {
                    let frame: CGRect = msg_send![content_view, bounds];
                    let alloc: *mut AnyObject = msg_send![cls, alloc];
                    let raw: *mut AnyObject = msg_send![alloc, initWithFrame: frame];
                    let v = Retained::from_raw(raw)?;
                    if let Some(tag) = &tag_str {
                        let _: () = msg_send![&*v, setIdentifier: &**tag];
                    }
                    // NSViewWidthSizable (2) | NSViewHeightSizable (16)
                    let _: () = msg_send![&*v, setAutoresizingMask: 18usize];
                    let _: () = msg_send![&*v, setWantsLayer: Bool::YES];
                    // NSWindowBelow = -1，加在 contentView 的其他子视图之下
                    let _: () = msg_send![
                        content_view,
                        addSubview: &*v,
                        positioned: -1isize,
                        relativeTo: std::ptr::null::<AnyObject>()
                    ];
                    Some(v)
                }),
            }
        } else {
            if let Some(v) = existing {
                let _: () = msg_send![&*v, setHidden: Bool::YES];
            }
            None
        };
        if let Some(effect_view) = effect_view {
            // 显式低于渲染子层，避免 AppKit 按子视图顺序把毛玻璃放到渲染层上方。
            let layer: Option<Retained<AnyObject>> = msg_send![&*effect_view, layer];
            if let Some(layer) = layer {
                let _: () = msg_send![&*layer, setZPosition: -1.0_f64];
            }
            // blendingMode: BehindWindow (0), state: Active (1)
            // 仅外框采用原生 UnderWindowBackground (21) 材质，整窗采用 HUDWindow (13) 材质。
            let material: isize = match vibrancy {
                WindowVibrancyMode::Chrome => 21,
                WindowVibrancyMode::Whole | WindowVibrancyMode::Off => 13,
            };
            let _: () = msg_send![&*effect_view, setBlendingMode: 0isize];
            let _: () = msg_send![&*effect_view, setMaterial: material];
            let _: () = msg_send![&*effect_view, setState: 1isize];
            let _: () = msg_send![&*effect_view, setHidden: Bool::NO];
        }

        // 调整 contentView 及其渲染子图层的不透明标志；图层 opacity 始终保持 1.0，由逐像素 alpha 控制透明度。
        let _: () = msg_send![class!(CATransaction), begin];
        let _: () = msg_send![class!(CATransaction), setDisableActions: Bool::YES];
        let root_layer: Option<Retained<AnyObject>> = msg_send![content_view, layer];
        if let Some(root_layer) = root_layer {
            let is_opaque = !transparent;
            let _: () = msg_send![&*root_layer, setOpaque: Bool::new(is_opaque)];
            let sublayers: Option<Retained<AnyObject>> = msg_send![&*root_layer, sublayers];
            if let Some(sublayers) = sublayers {
                let count: usize = msg_send![&*sublayers, count];
                for i in 0..count {
                    let sub: Option<Retained<AnyObject>> =
                        msg_send![&*sublayers, objectAtIndex: i];
                    if let Some(sub) = sub {
                        let _: () = msg_send![&*sub, setOpaque: Bool::new(is_opaque)];
                        let _: () = msg_send![&*sub, setOpacity: 1.0_f32];
                    }
                }
            }
        }
        let _: () = msg_send![class!(CATransaction), commit];
    }
}

/// 毛玻璃背景视图的透明命中子类：`hitTest:` 返回空，让事件穿透到 contentView。
fn vibrancy_view_class() -> Option<&'static AnyClass> {
    static CLASS: OnceLock<Option<&'static AnyClass>> = OnceLock::new();
    *CLASS.get_or_init(|| {
        if let Some(existing) = AnyClass::get(c"TincVibrancyView") {
            return Some(existing);
        }
        let mut builder = objc2::runtime::ClassBuilder::new(
            c"TincVibrancyView",
            class!(NSVisualEffectView),
        )?;
        type HitTest = extern "C-unwind" fn(*mut AnyObject, Sel, CGPoint) -> *mut AnyObject;
        extern "C-unwind" fn hit_test(
            _this: *mut AnyObject,
            _cmd: Sel,
            _point: CGPoint,
        ) -> *mut AnyObject {
            std::ptr::null_mut()
        }
        // SAFETY: 方法与 NSView -hitTest: 的签名一致（self、_cmd、NSPoint，返回 NSView*）。
        unsafe { builder.add_method(sel!(hitTest:), hit_test as HitTest) };
        Some(builder.register())
    })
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
