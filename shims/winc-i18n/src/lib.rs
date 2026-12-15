//! 轻量多语言文案查找与格式化（替代完整 `winc-i18n` + `fluent-bundle`）。

mod locale;
mod messages;

use std::fmt::Display;
use std::sync::atomic::{AtomicU8, Ordering};

pub use locale::{Locale, LocaleChoice};

/// 当前界面语言在 [`Locale::ALL`] 中的序号。
static CURRENT: AtomicU8 = AtomicU8::new(0);

/// 设定界面语言，之后的查找都使用这种语言。
pub fn set_locale(locale: Locale) {
    CURRENT.store(locale.index() as u8, Ordering::Relaxed);
}

/// 返回当前的界面语言。
pub fn locale() -> Locale {
    Locale::ALL[usize::from(CURRENT.load(Ordering::Relaxed))]
}

/// 当前平台标识，保持与 `winc-i18n::PLATFORM` 接口一致。
pub const PLATFORM: &str = if cfg!(target_os = "macos") {
    "macos"
} else if cfg!(windows) {
    "windows"
} else {
    "linux"
};

/// 查找无参数消息，返回静态字符串切片；未收录的键直接返回 `id` 自身。
#[doc(hidden)]
pub fn lookup_static(id: &'static str) -> &'static str {
    let idx = locale().index();
    messages::lookup(id).map_or(id, |entry| entry[idx])
}

/// 查找并代入 `{ $name }` 参数占位符。
#[doc(hidden)]
pub fn format(id: &str, args: &[(&str, &dyn Display)]) -> String {
    let current = locale();
    if id == "terminal-close-window-confirm-many" && current == Locale::EnUs {
        let count = args
            .iter()
            .find(|(k, _)| *k == "count")
            .map(|(_, v)| v.to_string())
            .unwrap_or_default();
        return if count == "1" {
            format!("Close the window and end {count} running program?")
        } else {
            format!("Close the window and end {count} running programs?")
        };
    }

    let Some(entry) = messages::lookup(id) else {
        return id.to_owned();
    };
    let mut text = entry[current.index()].to_owned();
    for (name, value) in args {
        let placeholder = format!("{{ ${name} }}");
        if text.contains(&placeholder) {
            text = text.replace(&placeholder, &value.to_string());
        }
    }
    text
}

/// 按消息 id 取得当前语言的界面文案。
#[macro_export]
macro_rules! t {
    ($id:literal) => {
        $crate::lookup_static($id)
    };
    ($id:literal, $($name:ident = $value:expr),+ $(,)?) => {
        $crate::format($id, &[$( (stringify!($name), &$value as &dyn ::std::fmt::Display) ),+])
    };
}
