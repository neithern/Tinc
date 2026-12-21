//! 支持的界面语言，以及用户在设置中的语言选择（零 `unic-langid` 依赖实现）。

/// 一种界面语言。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Locale {
    /// 简体中文。
    ZhCn,
    /// 繁体中文。
    ZhHant,
    /// 英文（美国）。
    EnUs,
}

impl Locale {
    /// 支持的语言数量（种），等于 [`Locale::ALL`] 的长度。
    pub const COUNT: usize = 3;

    /// 全部语言，顺序与设置中列出的顺序一致。
    pub const ALL: [Locale; Locale::COUNT] = [Locale::ZhCn, Locale::ZhHant, Locale::EnUs];

    /// 源语言：其他语言缺少某条消息时回退使用这种语言的文本。
    pub const SOURCE: Locale = Locale::ZhCn;

    /// 系统的首选语言都不受支持时使用的语言。
    pub const FALLBACK: Locale = Locale::EnUs;

    /// 返回在 [`Locale::ALL`] 中的序号。
    pub const fn index(self) -> usize {
        self as usize
    }

    /// 返回 BCP 47 语言标签，同时是配置文件中的写法。
    pub const fn tag(self) -> &'static str {
        match self {
            Locale::ZhCn => "zh-CN",
            Locale::ZhHant => "zh-Hant",
            Locale::EnUs => "en-US",
        }
    }

    /// 返回以该语言自身书写的名称，在语言选项中显示，不随界面语言变化。
    pub const fn native_name(self) -> &'static str {
        match self {
            Locale::ZhCn => "简体中文",
            Locale::ZhHant => "繁體中文",
            Locale::EnUs => "English",
        }
    }

    /// 返回与 BCP 47 语言标签 `tag` 最接近的受支持语言。
    pub fn matching(tag: &str) -> Option<Locale> {
        let (lang, script, region) = parse_bcp47(tag)?;
        if lang.eq_ignore_ascii_case("zh") || lang.eq_ignore_ascii_case("yue") {
            if script.is_some_and(|s| s.eq_ignore_ascii_case("hans")) {
                return Some(Locale::ZhCn);
            }
            let traditional = script.is_some_and(|s| s.eq_ignore_ascii_case("hant"))
                || lang.eq_ignore_ascii_case("yue")
                || region.is_some_and(|r| {
                    r.eq_ignore_ascii_case("tw")
                        || r.eq_ignore_ascii_case("hk")
                        || r.eq_ignore_ascii_case("mo")
                });
            Some(if traditional {
                Locale::ZhHant
            } else {
                Locale::ZhCn
            })
        } else if lang.eq_ignore_ascii_case("en") {
            Some(Locale::EnUs)
        } else {
            None
        }
    }

    /// 返回系统首选语言的 POSIX 区域名（如 `zh_CN`）；系统给出的标签不含地区时返回 `None`。
    pub fn system_posix() -> Option<String> {
        let tag = sys_locale::get_locales().next()?;
        let (lang, _, region) = parse_bcp47(&tag)?;
        let region = region?;
        Some(format!(
            "{}_{}",
            lang.to_ascii_lowercase(),
            region.to_ascii_uppercase()
        ))
    }

    /// 规范化 BCP 47 语言标签 `tag`（如 `pt_br` → `pt-BR`）；标签不合法时返回 `None`。
    pub fn normalize_tag(tag: &str) -> Option<String> {
        let tag = tag.trim();
        if tag.is_empty() {
            return None;
        }
        let base = tag.split('@').next().unwrap_or(tag);
        if base.is_empty() {
            return None;
        }
        let mut parts = base.split(['-', '_']);
        let lang = parts.next()?;
        if !(2..=3).contains(&lang.len()) || !lang.bytes().all(|b| b.is_ascii_alphabetic()) {
            return None;
        }
        let mut script: Option<&str> = None;
        let mut region: Option<&str> = None;
        for sub in parts {
            if sub.is_empty() {
                return None;
            }
            if script.is_none()
                && region.is_none()
                && sub.len() == 4
                && sub.bytes().all(|b| b.is_ascii_alphabetic())
            {
                script = Some(sub);
            } else if region.is_none()
                && ((sub.len() == 2 && sub.bytes().all(|b| b.is_ascii_alphabetic()))
                    || (sub.len() == 3 && sub.bytes().all(|b| b.is_ascii_digit())))
            {
                region = Some(sub);
            } else {
                return None;
            }
        }
        let mut out = lang.to_ascii_lowercase();
        if let Some(script) = script {
            out.push('-');
            let mut chars = script.chars();
            if let Some(first) = chars.next() {
                out.push(first.to_ascii_uppercase());
                for ch in chars {
                    out.push(ch.to_ascii_lowercase());
                }
            }
        }
        if let Some(region) = region {
            out.push('-');
            out.push_str(&region.to_ascii_uppercase());
        }
        Some(out)
    }

    /// 按系统的首选语言顺序，返回第一种受支持的语言；都不受支持时返回 [`Locale::FALLBACK`]。
    pub fn system() -> Locale {
        sys_locale::get_locales()
            .find_map(|tag| Locale::matching(&tag))
            .unwrap_or(Locale::FALLBACK)
    }

    /// 返回命令行输出使用的语言。
    pub fn terminal() -> Locale {
        let value = ["LC_ALL", "LC_MESSAGES", "LANG"]
            .iter()
            .find_map(|key| std::env::var(key).ok().filter(|value| !value.is_empty()));
        Self::from_environment(value.as_deref())
    }

    fn from_environment(value: Option<&str>) -> Locale {
        let Some(value) = value else {
            return Locale::system();
        };
        let name = value.split(['.', '@']).next().unwrap_or(value);
        if matches!(name, "C" | "POSIX") {
            return Locale::FALLBACK;
        }
        Locale::matching(name).unwrap_or_else(Locale::system)
    }
}

/// 轻量解析 BCP 47 / POSIX 语言标签，返回 `(language, script, region)`。
fn parse_bcp47(tag: &str) -> Option<(&str, Option<&str>, Option<&str>)> {
    let base = tag.split(['@', '.']).next().unwrap_or(tag);
    let mut parts = base.split(['-', '_']).filter(|s| !s.is_empty());
    let lang = parts.next()?;
    if !(2..=3).contains(&lang.len()) || !lang.bytes().all(|b| b.is_ascii_alphabetic()) {
        return None;
    }
    let mut script = None;
    let mut region = None;
    for sub in parts {
        if script.is_none()
            && region.is_none()
            && sub.len() == 4
            && sub.bytes().all(|b| b.is_ascii_alphabetic())
        {
            script = Some(sub);
        } else if region.is_none()
            && ((sub.len() == 2 && sub.bytes().all(|b| b.is_ascii_alphabetic()))
                || (sub.len() == 3 && sub.bytes().all(|b| b.is_ascii_digit())))
        {
            region = Some(sub);
            break;
        }
    }
    Some((lang, script, region))
}

/// 用户在设置中选择的界面语言。
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default)]
pub enum LocaleChoice {
    /// 跟随系统的首选语言，见 [`Locale::system`]。
    #[default]
    Auto,
    /// 固定使用一种内置语言。
    Fixed(Locale),
    /// 固定使用外部语言标签（经 [`Locale::normalize_tag`] 规范化）。
    Custom(String),
}

impl LocaleChoice {
    /// 全部内置选项，顺序与设置中列出的顺序一致。
    pub const ALL: [LocaleChoice; Locale::COUNT + 1] = [
        LocaleChoice::Auto,
        LocaleChoice::Fixed(Locale::ZhCn),
        LocaleChoice::Fixed(Locale::ZhHant),
        LocaleChoice::Fixed(Locale::EnUs),
    ];

    /// 返回实际使用的内置语言。
    pub fn resolve(&self) -> Locale {
        match self {
            LocaleChoice::Auto => Locale::system(),
            LocaleChoice::Fixed(locale) => *locale,
            LocaleChoice::Custom(tag) => Locale::matching(tag).unwrap_or(Locale::FALLBACK),
        }
    }

    /// 返回配置文件中的写法：`auto` 或语言标签。
    pub fn key(&self) -> &str {
        match self {
            LocaleChoice::Auto => "auto",
            LocaleChoice::Fixed(locale) => locale.tag(),
            LocaleChoice::Custom(tag) => tag.as_str(),
        }
    }

    /// 按配置文件中的写法 `key` 返回选项；`key` 不是 `auto` 或合法 BCP 47 语言标签时返回 `None`。
    pub fn from_key(key: &str) -> Option<LocaleChoice> {
        if key == "auto" {
            return Some(LocaleChoice::Auto);
        }
        if let Some(locale) = Locale::ALL
            .into_iter()
            .find(|locale| locale.tag().eq_ignore_ascii_case(key))
        {
            return Some(LocaleChoice::Fixed(locale));
        }
        let normalized = Locale::normalize_tag(key)?;
        if let Some(locale) = Locale::ALL
            .into_iter()
            .find(|locale| locale.tag().eq_ignore_ascii_case(&normalized))
        {
            return Some(LocaleChoice::Fixed(locale));
        }
        Some(LocaleChoice::Custom(normalized))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_tag_canonicalizes_valid_and_rejects_malformed() {
        assert_eq!(Locale::normalize_tag("pt_br").as_deref(), Some("pt-BR"));
        assert_eq!(
            Locale::normalize_tag("zh_hans_cn").as_deref(),
            Some("zh-Hans-CN")
        );
        assert_eq!(Locale::normalize_tag("es-419").as_deref(), Some("es-419"));
        assert_eq!(Locale::normalize_tag("en_US@rg=cnzzzz").as_deref(), Some("en-US"));

        assert_eq!(Locale::normalize_tag(""), None);
        assert_eq!(Locale::normalize_tag("zh--CN"), None);
        assert_eq!(Locale::normalize_tag("en-notvalid"), None);
        assert_eq!(Locale::normalize_tag("en-US-extra"), None);
        assert_eq!(Locale::normalize_tag("en foo"), None);
    }

    #[test]
    fn locale_choice_from_key_distinguishes_builtin_custom_and_invalid() {
        assert_eq!(LocaleChoice::from_key("auto"), Some(LocaleChoice::Auto));
        assert_eq!(
            LocaleChoice::from_key("zh_cn"),
            Some(LocaleChoice::Fixed(Locale::ZhCn))
        );
        assert_eq!(
            LocaleChoice::from_key("ja_jp"),
            Some(LocaleChoice::Custom("ja-JP".to_owned()))
        );
        assert_eq!(LocaleChoice::from_key("en--bad"), None);
    }
}
