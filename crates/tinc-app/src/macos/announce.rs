//! 通过 `AppKit` 的辅助功能公告 API 向 `VoiceOver` 播报重要 Toast（警告/错误）。
//!
//! 画布自绘 UI 的完整 AX 树仍待实现；这里先覆盖最需要即时反馈的错误与警告提示。

use super::files::ns_string;
use super::*;

#[link(name = "AppKit", kind = "framework")]
unsafe extern "C" {
    /// `NSAccessibilityPostNotificationWithUserInfo`（`<AppKit/NSAccessibility.h>`）。
    fn NSAccessibilityPostNotificationWithUserInfo(
        element: *mut AnyObject,
        notification: *mut AnyObject,
        user_info: *mut AnyObject,
    );
}

/// `NSAccessibilityAnnouncementRequestedNotification`。
const ANNOUNCEMENT_NOTIFICATION: &str = "AXAnnouncementRequested";
/// `NSAccessibilityAnnouncementKey`。
const ANNOUNCEMENT_KEY: &str = "AXAnnouncementKey";
/// `NSAccessibilityPriorityKey`。
const PRIORITY_KEY: &str = "AXPriorityKey";

/// 播报一条辅助功能公告；`priority` 采用 `NSAccessibilityPriorityLevel` 的整数值（Low=10, Medium=50, High=90）。
///
/// 只在 macOS 主线程调用；消息为空时忽略。
pub(crate) fn announce(message: &str, priority: i32) {
    if message.is_empty() {
        return;
    }
    let Some(text) = ns_string(message) else {
        return;
    };
    let Some(notification) = ns_string(ANNOUNCEMENT_NOTIFICATION) else {
        return;
    };
    let Some(announcement_key) = ns_string(ANNOUNCEMENT_KEY) else {
        return;
    };
    let Some(priority_key) = ns_string(PRIORITY_KEY) else {
        return;
    };
    // SAFETY: 主线程调用；NSString/NSNumber/NSMutableDictionary 均由系统创建并在本块内保持有效，
    // 公告在返回前交给 AppKit 的辅助功能接口。
    unsafe {
        let dict: *mut AnyObject = msg_send![class!(NSMutableDictionary), dictionary];
        if dict.is_null() {
            return;
        }
        let number: *mut AnyObject = msg_send![class!(NSNumber), numberWithInt: priority];
        if number.is_null() {
            return;
        }
        let (): () = msg_send![dict, setObject: Retained::as_ptr(&text).cast_mut(), forKey: Retained::as_ptr(&announcement_key).cast_mut()];
        let (): () = msg_send![dict, setObject: number, forKey: Retained::as_ptr(&priority_key).cast_mut()];
        let app: *mut AnyObject = msg_send![class!(NSApplication), sharedApplication];
        if app.is_null() {
            return;
        }
        NSAccessibilityPostNotificationWithUserInfo(
            app,
            Retained::as_ptr(&notification).cast_mut(),
            dict,
        );
    }
}
