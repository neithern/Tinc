//! `acp-tty` 轻量双语（简体中文 / 英文）本地化辅助，零外部依赖。
//!
//! 优先级：`TINC_LANG`（由 Tinc 终端注入，随应用设置同步）→ `LC_ALL` → `LC_MESSAGES` → `LANG`。

use std::sync::OnceLock;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Lang {
    ZhCn,
    EnUs,
}

static DETECTED_LANG: OnceLock<Lang> = OnceLock::new();

pub(crate) fn parse_lang_tag(raw: &str) -> Option<Lang> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("zh") {
        Some(Lang::ZhCn)
    } else {
        Some(Lang::EnUs)
    }
}

fn detect_lang() -> Lang {
    for key in ["TINC_LANG", "LC_ALL", "LC_MESSAGES", "LANG"] {
        if let Ok(val) = std::env::var(key)
            && let Some(lang) = parse_lang_tag(&val)
        {
            return lang;
        }
    }
    Lang::EnUs
}

#[inline]
pub(crate) fn lang() -> Lang {
    *DETECTED_LANG.get_or_init(detect_lang)
}

#[inline]
pub(crate) fn tr(zh: &'static str, en: &'static str) -> &'static str {
    match lang() {
        Lang::ZhCn => zh,
        Lang::EnUs => en,
    }
}

macro_rules! tr_fmt {
    ($zh:literal, $en:literal $(,)?) => {{
        match $crate::i18n::lang() {
            $crate::i18n::Lang::ZhCn => format!($zh),
            $crate::i18n::Lang::EnUs => format!($en),
        }
    }};
    ($zh:literal, $en:literal; $($arg:tt)+) => {{
        match $crate::i18n::lang() {
            $crate::i18n::Lang::ZhCn => format!($zh, $($arg)+),
            $crate::i18n::Lang::EnUs => format!($en, $($arg)+),
        }
    }};
}
pub(crate) use tr_fmt;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_lang_tag_recognizes_zh_and_en_variants() {
        assert_eq!(parse_lang_tag("zh-CN"), Some(Lang::ZhCn));
        assert_eq!(parse_lang_tag("zh_CN.UTF-8"), Some(Lang::ZhCn));
        assert_eq!(parse_lang_tag("ZH_TW"), Some(Lang::ZhCn));
        assert_eq!(parse_lang_tag("en-US"), Some(Lang::EnUs));
        assert_eq!(parse_lang_tag("en_US.UTF-8"), Some(Lang::EnUs));
        assert_eq!(parse_lang_tag("C.UTF-8"), Some(Lang::EnUs));
        assert_eq!(parse_lang_tag("   "), None);
    }
}
