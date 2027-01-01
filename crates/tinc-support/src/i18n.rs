//! Tinc 专属多语言界面文案辅助（复用 `winc_i18n` 全局语言状态，支持简体中文与英文）。

use std::sync::OnceLock;
pub use winc_i18n::Locale;
use winc_i18n::LocaleChoice;

static LOCALE_INITIALIZED: OnceLock<()> = OnceLock::new();

/// 幂等懒初始化 CLI 语言：仅在首次访问面向用户的本地化文案时执行一次，
/// 使 `--version` / `--json` / `mcp` / `send` / `wait` 等自动化快路径完全跳过读取 `config.json`。
/// GUI 入口通过 [`apply_choice`] 立即标记已初始化，不受影响。
#[inline]
pub fn ensure_cli_locale() {
    #[cfg(not(test))]
    let _ = LOCALE_INITIALIZED.get_or_init(|| {
        let _ = init_cli_locale();
    });
}

/// 当前界面语言。
#[inline]
pub fn locale() -> Locale {
    ensure_cli_locale();
    winc_i18n::locale()
}

/// 当前界面语言是否为英文。
#[inline]
pub fn is_en() -> bool {
    ensure_cli_locale();
    winc_i18n::locale() == Locale::EnUs
}

/// 按当前界面语言惰性展开对应的 `format!(...)` 分支（单次读取语言，零无效参数格式化）。
///
/// 支持两种用法：
/// - 仅使用捕获变量：`tr_fmt!("简体 {x}", "EN {x}")`
/// - 带共享格式参数：`tr_fmt!("简体 {}", "EN {}"; val)`
#[macro_export]
macro_rules! tr_fmt {
    ($zh_cn:literal, $en:literal $(,)?) => {{
        match $crate::i18n::locale() {
            $crate::i18n::Locale::EnUs => format!($en),
            $crate::i18n::Locale::ZhCn => format!($zh_cn),
        }
    }};
    ($zh_cn:literal, $en:literal; $($arg:tt)+) => {{
        match $crate::i18n::locale() {
            $crate::i18n::Locale::EnUs => format!($en, $($arg)+),
            $crate::i18n::Locale::ZhCn => format!($zh_cn, $($arg)+),
        }
    }};
}
pub use crate::tr_fmt;

/// 按当前界面语言返回简体中文或英文静态文案。
#[inline]
pub fn tr(zh: &'static str, en: &'static str) -> &'static str {
    ensure_cli_locale();
    match winc_i18n::locale() {
        Locale::EnUs => en,
        Locale::ZhCn => zh,
    }
}

/// 返回汉字字形所用的语言，按界面语言决定（对齐 Winc `cjk_language`）。
pub fn cjk_language() -> Option<&'static str> {
    ensure_cli_locale();
    match winc_i18n::locale() {
        Locale::ZhCn => Some("zh-cn"),
        Locale::EnUs => None,
    }
}

/// 应用配置中的界面语言选择（`None` 视为跟随系统）。
pub fn apply_choice(choice: Option<&LocaleChoice>) -> Locale {
    let locale = choice.map_or_else(Locale::system, LocaleChoice::resolve);
    winc_i18n::set_locale(locale);
    let _ = LOCALE_INITIALIZED.set(());
    locale
}

/// 仅解析 `config.json` 顶层 `language` 字段，避免 CLI 依赖完整 `winc-config`。
#[cfg(not(test))]
fn configured_language() -> Option<LocaleChoice> {
    let path = crate::paths::config_path()?;
    let text = std::fs::read_to_string(path).ok()?;
    let (json, _) = winc_json::Json::parse_jsonc(&text)?;
    let obj = json.as_object()?;
    obj.get("language")?
        .as_str()
        .and_then(LocaleChoice::from_key)
}

/// 初始化 CLI 子命令使用的语言：
/// 1. 显式设置 `LC_ALL` / `LC_MESSAGES` 时优先遵循环境变量；
/// 2. 否则若 `config.json` 中固定了界面语言，遵循 Tinc 设置；
/// 3. 否则在「跟随系统」模式下：若在 Tinc 终端内且 `LANG` 为 Tinc 兜底注入的
///    `C.UTF-8` / `en_US.UTF-8`，回退到系统语言 `Locale::system()`；其余按 `Locale::terminal()`。
#[cfg(not(test))]
pub fn init_cli_locale() -> Locale {
    let explicit_lc = ["LC_ALL", "LC_MESSAGES"]
        .iter()
        .any(|k| std::env::var(k).ok().is_some_and(|v| !v.is_empty()));
    let locale = if explicit_lc {
        Locale::terminal()
    } else {
        let configured = configured_language();
        match configured {
            Some(choice) if choice != LocaleChoice::Auto => choice.resolve(),
            _ => {
                let in_tinc = std::env::var("TERM_PROGRAM").ok().as_deref() == Some("tinc");
                let lang = std::env::var("LANG").ok();
                if matches!(lang.as_deref(), Some("C.UTF-8" | "C.utf8"))
                    || (in_tinc && matches!(lang.as_deref(), Some("en_US.UTF-8")))
                {
                    Locale::system()
                } else {
                    Locale::terminal()
                }
            }
        }
    };
    winc_i18n::set_locale(locale);
    locale
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn locale_cjk_language_and_translations() {
        let prev = winc_i18n::locale();
        let n = 3;

        winc_i18n::set_locale(Locale::ZhCn);
        assert_eq!(cjk_language(), Some("zh-cn"));
        assert!(!is_en());
        assert_eq!(tr("新建标签", "New Tab"), "新建标签");
        assert_eq!(tr_fmt!("共 {n} 项", "{n} items"), "共 3 项");

        winc_i18n::set_locale(Locale::EnUs);
        assert_eq!(cjk_language(), None);
        assert!(is_en());
        assert_eq!(tr("新建标签", "New Tab"), "New Tab");
        assert_eq!(tr_fmt!("值 {}", "val {}"; n), "val 3");

        winc_i18n::set_locale(prev);
    }
}
