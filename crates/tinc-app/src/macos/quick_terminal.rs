//! macOS 全局下拉终端（Quick Terminal）：Carbon 全局热键注册与浮动窗口定位/动画。

use super::*;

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
static QUICK_HOTKEY_CHORD: Mutex<Option<crate::app::shortcuts::KeyChord>> = Mutex::new(None);
static QUICK_HOTKEY_SUSPENDED: AtomicBool = AtomicBool::new(false);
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

fn carbon_hotkey_params(
    hotkey: Option<crate::app::shortcuts::KeyChord>,
) -> Result<Option<(u32, u32)>, i32> {
    let Some(chord) = hotkey else {
        return Ok(None);
    };
    chord.to_carbon_hotkey().map(Some).ok_or(-50)
}

fn unregister_active_hotkey(slot: &mut usize) {
    if *slot != 0 {
        // SAFETY: `*slot` 来自先前 `RegisterEventHotKey` 返回的有效句柄。
        unsafe {
            let _ = UnregisterEventHotKey(*slot as *mut c_void);
        }
        *slot = 0;
    }
}

fn apply_hotkey_registration(
    hotkey: Option<crate::app::shortcuts::KeyChord>,
) -> Result<(), i32> {
    let Ok(mut slot) = QUICK_HOTKEY_REF.lock() else {
        return Ok(());
    };
    unregister_active_hotkey(&mut slot);
    let Some((key_code, modifiers)) = carbon_hotkey_params(hotkey)? else {
        return Ok(());
    };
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
        Ok(())
    } else {
        Err(if status != 0 { status } else { -1 })
    }
}

/// 注册全局下拉终端热键（基于 Carbon `RegisterEventHotKey`，无需辅助功能权限）。
pub(crate) fn install_quick_hotkey(
    hotkey: Option<crate::app::shortcuts::KeyChord>,
    on_trigger: impl Fn() + Send + Sync + 'static,
) -> Result<(), i32> {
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
    update_quick_hotkey(hotkey)
}

/// 动态更新全局下拉终端热键（支持任意合法 `KeyChord` 或关闭，返回 Carbon `OSStatus` 错误码）。
pub(crate) fn update_quick_hotkey(
    hotkey: Option<crate::app::shortcuts::KeyChord>,
) -> Result<(), i32> {
    let prev = QUICK_HOTKEY_CHORD.lock().ok().map(|mut guard| {
        let old = *guard;
        *guard = hotkey;
        old
    });
    if QUICK_HOTKEY_SUSPENDED.load(Ordering::Acquire) {
        if let Ok(mut slot) = QUICK_HOTKEY_REF.lock() {
            unregister_active_hotkey(&mut slot);
        }
        return Ok(());
    }
    if prev == Some(hotkey)
        && let Ok(slot) = QUICK_HOTKEY_REF.lock()
        && (hotkey.is_none() && *slot == 0 || hotkey.is_some() && *slot != 0)
    {
        return Ok(());
    }
    apply_hotkey_registration(hotkey)
}

/// 暂停（`true`）或恢复（`false`）全局下拉终端热键（供设置页录制快捷键期间防误唤醒，幂等）。
pub(crate) fn suspend_quick_hotkey(suspend: bool) -> Result<(), i32> {
    if suspend {
        QUICK_HOTKEY_SUSPENDED.store(true, Ordering::Release);
        if let Ok(mut slot) = QUICK_HOTKEY_REF.lock() {
            unregister_active_hotkey(&mut slot);
        }
        return Ok(());
    }
    let was_suspended = QUICK_HOTKEY_SUSPENDED.swap(false, Ordering::AcqRel);
    if !was_suspended {
        return Ok(());
    }
    let chord = QUICK_HOTKEY_CHORD.lock().ok().and_then(|g| *g);
    apply_hotkey_registration(chord)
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

    #[test]
    fn carbon_hotkey_params_validates_chords_and_rejects_bare_keys() {
        use super::carbon_hotkey_params;
        use crate::app::shortcuts::{CARBON_CONTROL_KEY, CARBON_OPTION_KEY, KeyChord, KeySpec, ModMask};

        assert_eq!(carbon_hotkey_params(None), Ok(None));
        assert_eq!(
            carbon_hotkey_params(KeyChord::parse("Ctrl+`")),
            Ok(Some((50, CARBON_CONTROL_KEY)))
        );
        assert_eq!(
            carbon_hotkey_params(KeyChord::parse("Opt+Space")),
            Ok(Some((49, CARBON_OPTION_KEY)))
        );
        // 裸键被拒并返回 -50 (paramErr)
        assert_eq!(
            carbon_hotkey_params(Some(KeyChord::new(ModMask::NONE, KeySpec::Char(b't')))),
            Err(-50)
        );
    }
}


