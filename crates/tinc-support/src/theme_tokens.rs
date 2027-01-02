//! 零 GUI 依赖的共享视觉与会话语义表：
//! - Tinc 精选的 4 深 + 4 浅内置主题纯 RGB 色板（与 `crates/winc-theme` 严格对齐）；
//! - 外部会话环境（SSH / Docker / Herdr / Podman / kubectl 等）规范归类与 FNV-1a 徽章槽位；
//! - 9 种内置 AI Coding Agent 的进程/标题快速识别表。

use winc_json::JsonWriter;

/// 单套精选内置主题的纯 RGB 色板定义（无 `cpui-render` 依赖，供 Web 端与桌面端对齐）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CuratedTheme {
    /// 主题配置 ID（与桌面端 `CURATED_DARK_THEMES` / `CURATED_LIGHT_THEMES` 完全一致）。
    pub id: &'static str,
    /// 中文显示名称。
    pub name_zh: &'static str,
    /// 英文显示名称。
    pub name_en: &'static str,
    /// 是否深色主题。
    pub dark: bool,
    /// 窗口外框/底色。
    pub frame: u32,
    /// 面板/终端卡片底色。
    pub card: u32,
    /// 浮层/命令面板底色。
    pub popup: u32,
    /// 正文文字色。
    pub text: u32,
    /// 次要文字色。
    pub text_muted: u32,
    /// 更淡的提示文字色。
    pub text_dim: u32,
    /// 强调色（Working 状态点 / 进度条 / 链接）。
    pub accent: u32,
    /// 填充按钮强调色。
    pub accent_fill: u32,
    /// 选区底色。
    pub selection: u32,
    /// 错误 / Root 危险色。
    pub error: u32,
    /// 警告 / Blocked 状态色。
    pub warning: u32,
    /// 成功 / `DoneUnread` 状态色（对齐 `Palette.git_added`）。
    pub done: u32,
    /// 16 色 ANSI 终端色板。
    pub ansi: [u32; 16],
}

/// 深色主题外部环境染色用的 9 个彩色徽章槽位（对齐 `winc-theme` `Palette.badges[0..9]`）。
pub const BADGES_DARK: [u32; 9] = [
    0xF2949F, 0xF5B07E, 0xEBCB72, 0x9AD3A2, 0x7DD3CB, 0x86C5EE, 0x9FB4F7, 0xC4A8F2, 0xEBA0D2,
];

/// 浅色主题外部环境染色用的 9 个彩色徽章槽位（对齐 `winc-theme` `Palette.badges[0..9]`）。
pub const BADGES_LIGHT: [u32; 9] = [
    0xD9475D, 0xDE7333, 0xB98618, 0x3E9C58, 0x1F948C, 0x2E86C7, 0x4767DB, 0x8454D4, 0xC14596,
];

/// 桌面与 Web 端共享的默认深色内置主题 ID（与 `winc-theme` 默认深色一致）。
pub const DEFAULT_DARK_THEME_ID: &str = "winc-night";

/// 桌面与 Web 端共享的默认浅色内置主题 ID（与 `winc-theme` 默认浅色一致）。
pub const DEFAULT_LIGHT_THEME_ID: &str = "winc-day";

/// 桌面与 Web 端共享的精选深色内置主题 ID 列表（顺序即 UI 展示顺序，首项为默认深色）。
pub const CURATED_DARK_THEME_IDS: &[&str] = &[
    DEFAULT_DARK_THEME_ID,
    "ember",
    "veil-night",
    "veil-umber",
];

/// 桌面与 Web 端共享的精选浅色内置主题 ID 列表（顺序即 UI 展示顺序，首项为默认浅色）。
pub const CURATED_LIGHT_THEME_IDS: &[&str] = &[
    DEFAULT_LIGHT_THEME_ID,
    "winc-paper",
    "vermilion",
    "veil-snow",
];

/// Tinc 精选的 8 套内置主题（4 深 + 4 浅，色值直接与 `crates/winc-theme/src/{winc,palettes,veil}.rs` 对齐）。
pub const CURATED_THEMES: &[CuratedTheme] = &[
    CuratedTheme {
        id: "winc-night",
        name_zh: "Winc 夜航",
        name_en: "Winc Night",
        dark: true,
        frame: 0x15171C,
        card: 0x1B1E24,
        popup: 0x23272E,
        text: 0xD4D8DF,
        text_muted: 0x959CA8,
        text_dim: 0x656C78,
        accent: 0x78AEF2,
        accent_fill: 0x3D6FC4,
        selection: 0x2C4468,
        error: 0xF07F7F,
        warning: 0xE2BA6A,
        done: 0x5FBFA0,
        ansi: [
            0x2A2E36, 0xEC7A7A, 0x8EC48A, 0xDDBB6E, 0x6FA6EE, 0xC890D0, 0x5FC6C2, 0xC9CED6,
            0x6B7280, 0xF59A98, 0xA6D6A0, 0xEBCD88, 0x91BCF5, 0xDAAAE0, 0x80DAD6, 0xEEF0F4,
        ],
    },
    CuratedTheme {
        id: "ember",
        name_zh: "炭火",
        name_en: "Ember",
        dark: true,
        frame: 0x313335,
        card: 0x2B2B2B,
        popup: 0x3C3F41,
        text: 0xBBBBBB,
        text_muted: 0x8C8C8C,
        text_dim: 0x666666,
        accent: 0x589DF6,
        accent_fill: 0x365880,
        selection: 0x214283,
        error: 0xFF6B68,
        warning: 0xBBB529,
        done: 0x629755,
        ansi: [
            0x3C3F41, 0xFF6B68, 0xA8C023, 0xD6BF55, 0x5394EC, 0xAE8ABE, 0x299999, 0xBBBBBB,
            0x787878, 0xFF8785, 0xB8D433, 0xE8D06B, 0x7EAEF1, 0xC69DD6, 0x6CDADA, 0xFFFFFF,
        ],
    },
    CuratedTheme {
        id: "veil-night",
        name_zh: "夜幕",
        name_en: "Veil Night",
        dark: true,
        frame: 0x0A0B0D,
        card: 0x101114,
        popup: 0x1C1E23,
        text: 0xF4F5F8,
        text_muted: 0xA8AFBC,
        text_dim: 0x828995,
        accent: 0x8DBBFF,
        accent_fill: 0x3A6FCC,
        selection: 0x2B4A78,
        error: 0xFFBFBF,
        warning: 0xF1C97B,
        done: 0x66D0A8,
        ansi: [
            0x2A2E36, 0xF7A494, 0xA3DBB3, 0xF0D987, 0x90BCF6, 0xE3C4E8, 0x7FE3DE, 0xD5DAE2,
            0x808794, 0xFFBFBF, 0xB9E8C6, 0xF7E6A6, 0xB4D4FF, 0xEED6F2, 0xA6F0EC, 0xF4F5F8,
        ],
    },
    CuratedTheme {
        id: "veil-umber",
        name_zh: "檀幕",
        name_en: "Veil Umber",
        dark: true,
        frame: 0x0D0B09,
        card: 0x14110E,
        popup: 0x221D18,
        text: 0xF8F5EF,
        text_muted: 0xB8AD9E,
        text_dim: 0x91877A,
        accent: 0xF0B463,
        accent_fill: 0x9A5E14,
        selection: 0x4A3A22,
        error: 0xFFBFB7,
        warning: 0xF2C96D,
        done: 0x8FCB8A,
        ansi: [
            0x2E2924, 0xF5A691, 0xC1D79D, 0xF2CE7A, 0x92BDEF, 0xEAC4DA, 0x9FDACB, 0xDDD4C6,
            0x8F887D, 0xFFBFB7, 0xD3E4B5, 0xF7DC9A, 0xB7D1F2, 0xF2D6E6, 0xB8E6DA, 0xF8F5EF,
        ],
    },
    CuratedTheme {
        id: "winc-day",
        name_zh: "Winc 晴昼",
        name_en: "Winc Day",
        dark: false,
        frame: 0xE9EBEF,
        card: 0xFBFBFC,
        popup: 0xFFFFFF,
        text: 0x24272E,
        text_muted: 0x5C6370,
        text_dim: 0x9AA0AB,
        accent: 0x2B66D2,
        accent_fill: 0x2B66D2,
        selection: 0xC9DCFA,
        error: 0xC2373A,
        warning: 0x9A6200,
        done: 0x16805F,
        ansi: [
            0x24272E, 0xC23B3B, 0x2E7D32, 0x8A6400, 0x2563C9, 0x8E3FB0, 0x0F7480, 0x6B7280,
            0x575E6A, 0xD14B4B, 0x3C8F3F, 0x9E7400, 0x3577E0, 0xA052C4, 0x1A8794, 0xB4B9C2,
        ],
    },
    CuratedTheme {
        id: "winc-paper",
        name_zh: "Winc 宣纸",
        name_en: "Winc Paper",
        dark: false,
        frame: 0xEAE6DE,
        card: 0xF7F4EE,
        popup: 0xFCFAF6,
        text: 0x2A2824,
        text_muted: 0x5F5A52,
        text_dim: 0x9C968C,
        accent: 0x2A62C8,
        accent_fill: 0x2A62C8,
        selection: 0xD6E0EE,
        error: 0xBB3434,
        warning: 0x935C00,
        done: 0x157A5A,
        ansi: [
            0x2A2824, 0xBA3737, 0x2C772F, 0x846000, 0x245EC0, 0x8A3CA9, 0x0E6E7A, 0x67625A,
            0x55504A, 0xC94646, 0x388839, 0x966E00, 0x3472D6, 0x9C4EBC, 0x18818E, 0xB0AAA0,
        ],
    },
    CuratedTheme {
        id: "vermilion",
        name_zh: "朱砂",
        name_en: "Vermilion",
        dark: false,
        frame: 0xEFF2F5,
        card: 0xFFFFFF,
        popup: 0xFFFFFF,
        text: 0x1F2328,
        text_muted: 0x656D76,
        text_dim: 0x8C959F,
        accent: 0x0969DA,
        accent_fill: 0x1F883D,
        selection: 0xB6DCFF,
        error: 0xCF222E,
        warning: 0x9A6700,
        done: 0x1A7F37,
        ansi: [
            0x24292F, 0xCF222E, 0x116329, 0x4D2D00, 0x0969DA, 0x8250DF, 0x1B7C83, 0x6E7781,
            0x57606A, 0xA40E26, 0x1A7F37, 0x633C01, 0x218BFF, 0xA475F9, 0x3192AA, 0x8C959F,
        ],
    },
    CuratedTheme {
        id: "veil-snow",
        name_zh: "雪幕",
        name_en: "Veil Snow",
        dark: false,
        frame: 0xEDEFF2,
        card: 0xFCFCFD,
        popup: 0xFFFFFF,
        text: 0x14171C,
        text_muted: 0x4C5462,
        text_dim: 0x717986,
        accent: 0x194DA8,
        accent_fill: 0x194DA8,
        selection: 0xC4D8F7,
        error: 0x831C16,
        warning: 0x5E3D00,
        done: 0x0F5D3E,
        ansi: [
            0x14171C, 0x942D19, 0x164D2A, 0x574000, 0x14408A, 0x602E76, 0x064B4E, 0x565E6B,
            0x4C5462, 0xB3261E, 0x1E6B3A, 0x7A5A00, 0x1A56B8, 0x7A3A96, 0x08676B, 0xB4B9C2,
        ],
    },
];

/// 按进程名返回外部会话环境规范名（与桌面端 `ipc_ops::remote_or_container_env_name` 一致）。
pub fn remote_or_container_env_name(process: &str) -> Option<&'static str> {
    const TABLE: &[(&[&str], &str)] = &[
        (
            &["ssh", "mosh", "mosh-client", "ssm-session-manager-plugin"],
            "SSH",
        ),
        (&["docker", "docker-cli", "com.docker.cli"], "Docker"),
        (&["hc", "herdr", "herdr-core"], "Herdr"),
        (&["podman"], "Podman"),
        (&["nerdctl"], "nerdctl"),
        (&["kubectl"], "kubectl"),
        (&["tmux"], "tmux"),
        (&["screen"], "screen"),
        (&["vagrant"], "Vagrant"),
        (&["limactl"], "Lima"),
        (&["orb", "orbctl", "orbstack"], "OrbStack"),
    ];
    let base = process.trim().rsplit('/').next().unwrap_or("");
    TABLE
        .iter()
        .find(|(bins, _)| bins.iter().any(|b| base.eq_ignore_ascii_case(b)))
        .map(|(_, env)| *env)
}

/// 按环境名使用 ASCII 小写 FNV-1a 哈希映射到指定数量的彩色徽章槽位（桌面与 Web 唯一实现）。
pub fn env_badge_slot_in(env_name: &str, chromatic_slots: usize) -> usize {
    let mut hash: u32 = 0x811c_9dc5;
    for b in env_name.as_bytes() {
        hash ^= u32::from(b.to_ascii_lowercase());
        hash = hash.wrapping_mul(0x0100_0193);
    }
    (hash as usize) % chromatic_slots.max(1)
}

/// 按环境名使用 ASCII 小写 FNV-1a 哈希映射到前 9 个彩色徽章槽位（与桌面端一致）。
pub fn env_badge_slot(env_name: &str) -> usize {
    env_badge_slot_in(env_name, BADGES_DARK.len())
}

/// 内置 9 种 AI Coding Agent 的精简静态描述（用于 Web 端快速识别与命令面板快捷启动）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BuiltinAgentInfo {
    /// 显示名称（与桌面端一致）。
    pub display_name: &'static str,
    /// 启动命令名。
    pub command: &'static str,
    /// 进程短名或关键字别名。
    pub aliases: &'static [&'static str],
}

/// Tinc 内置 9 种核心 AI Coding Agent 列表。
pub const BUILTIN_AGENTS: &[BuiltinAgentInfo] = &[
    BuiltinAgentInfo {
        display_name: "Claude Code",
        command: "claude",
        aliases: &["claude"],
    },
    BuiltinAgentInfo {
        display_name: "Codex CLI",
        command: "codex",
        aliases: &["codex"],
    },
    BuiltinAgentInfo {
        display_name: "Antigravity",
        command: "agy",
        aliases: &["agy", "gemini"],
    },
    BuiltinAgentInfo {
        display_name: "OpenCode",
        command: "opencode",
        aliases: &["opencode"],
    },
    BuiltinAgentInfo {
        display_name: "Copilot CLI",
        command: "copilot",
        aliases: &["copilot"],
    },
    BuiltinAgentInfo {
        display_name: "Qoder",
        command: "qodercli",
        aliases: &["qodercli", "qoder"],
    },
    BuiltinAgentInfo {
        display_name: "Pi",
        command: "pi",
        aliases: &["pi", "pig"],
    },
    BuiltinAgentInfo {
        display_name: "Grok Build",
        command: "grok",
        aliases: &["grok", "cursor-agent"],
    },
    BuiltinAgentInfo {
        display_name: "Kimi",
        command: "kimi",
        aliases: &["kimi"],
    },
];

/// 按前台进程名、OSC 7501 `app` 或终端标题启发式识别内置 Agent 名称。
pub fn detect_builtin_agent(
    process: &str,
    status_app: Option<&str>,
    title: &str,
) -> Option<&'static str> {
    let base = process.trim().rsplit('/').next().unwrap_or("");
    for agent in BUILTIN_AGENTS {
        if agent
            .aliases
            .iter()
            .any(|a| base.eq_ignore_ascii_case(a))
        {
            return Some(agent.display_name);
        }
    }
    if let Some(app) = status_app.map(str::trim).filter(|s| !s.is_empty()) {
        for agent in BUILTIN_AGENTS {
            if app.eq_ignore_ascii_case(agent.display_name)
                || agent
                    .aliases
                    .iter()
                    .any(|a| app.eq_ignore_ascii_case(a))
            {
                return Some(agent.display_name);
            }
        }
    }
    let title_trimmed = title.trim();
    if !title_trimmed.is_empty() {
        let title_lower = title_trimmed.to_ascii_lowercase();
        let lead = title_lower
            .split(['·', '—', '–', '|', ':', '-'])
            .next()
            .map(str::trim)
            .unwrap_or("");
        for agent in BUILTIN_AGENTS {
            let display_lower = agent.display_name.to_ascii_lowercase();
            let display_matches = if display_lower.contains(' ') {
                contains_ascii_word(&title_lower, &display_lower)
            } else {
                lead == display_lower
            };
            if display_matches
                || agent
                    .aliases
                    .iter()
                    .any(|a| a.len() >= 4 && lead == *a)
            {
                return Some(agent.display_name);
            }
        }
    }
    None
}

/// 检查 `haystack` 中是否以 ASCII 词边界包含 `needle`（避免误命中目录/文件名或长词子串）。
fn contains_ascii_word(haystack: &str, needle: &str) -> bool {
    let h = haystack.as_bytes();
    let n = needle.as_bytes();
    if n.is_empty() || h.len() < n.len() {
        return false;
    }
    let is_word = |b: u8| b.is_ascii_alphanumeric() || b == b'_' || b == b'-';
    let mut start = 0;
    while start + n.len() <= h.len() {
        if let Some(pos) = haystack[start..].find(needle) {
            let idx = start + pos;
            let left_ok = idx == 0 || !is_word(h[idx - 1]);
            let end = idx + n.len();
            let right_ok = end == h.len() || !is_word(h[end]);
            if left_ok && right_ok {
                return true;
            }
            start = idx + 1;
        } else {
            break;
        }
    }
    false
}

fn hex_str(rgb: u32) -> String {
    format!("#{:06x}", rgb & 0x00FF_FFFF)
}

/// 将 8 套精选主题与深浅徽章色槽序列化为 JSON 字符串（供 `GET /api/themes` 使用）。
pub fn themes_catalog_json() -> String {
    let mut w = JsonWriter::with_capacity(4096);
    w.object(|w| {
        w.field_bool("ok", true);
        w.field_array("badges_dark", |w| {
            for &c in &BADGES_DARK {
                w.val_str(&hex_str(c));
            }
        });
        w.field_array("badges_light", |w| {
            for &c in &BADGES_LIGHT {
                w.val_str(&hex_str(c));
            }
        });
        w.field_array("agents", |w| {
            for a in BUILTIN_AGENTS {
                w.object(|w| {
                    w.field_str("name", a.display_name);
                    w.field_str("cmd", a.command);
                });
            }
        });
        w.field_array("themes", |w| {
            for t in CURATED_THEMES {
                w.object(|w| {
                    w.field_str("id", t.id);
                    w.field_str("name_zh", t.name_zh);
                    w.field_str("name_en", t.name_en);
                    w.field_bool("dark", t.dark);
                    w.field_str("frame", &hex_str(t.frame));
                    w.field_str("card", &hex_str(t.card));
                    w.field_str("popup", &hex_str(t.popup));
                    w.field_str("text", &hex_str(t.text));
                    w.field_str("text_muted", &hex_str(t.text_muted));
                    w.field_str("text_dim", &hex_str(t.text_dim));
                    w.field_str("accent", &hex_str(t.accent));
                    w.field_str("accent_fill", &hex_str(t.accent_fill));
                    w.field_str("selection", &hex_str(t.selection));
                    w.field_str("error", &hex_str(t.error));
                    w.field_str("warning", &hex_str(t.warning));
                    w.field_str("done", &hex_str(t.done));
                    w.field_array("ansi", |w| {
                        for &c in &t.ansi {
                            w.val_str(&hex_str(c));
                        }
                    });
                });
            }
        });
    });
    w.into_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn curated_themes_has_four_dark_and_four_light() {
        assert_eq!(CURATED_THEMES.len(), 8);
        let dark_ids: Vec<&str> = CURATED_THEMES
            .iter()
            .filter(|t| t.dark)
            .map(|t| t.id)
            .collect();
        let light_ids: Vec<&str> = CURATED_THEMES
            .iter()
            .filter(|t| !t.dark)
            .map(|t| t.id)
            .collect();
        assert_eq!(dark_ids.as_slice(), CURATED_DARK_THEME_IDS);
        assert_eq!(light_ids.as_slice(), CURATED_LIGHT_THEME_IDS);
        let json = themes_catalog_json();
        assert!(winc_json::Json::parse(&json).is_some());
        assert!(json.contains(DEFAULT_DARK_THEME_ID));
        assert!(json.contains(DEFAULT_LIGHT_THEME_ID));
    }

    #[test]
    fn env_classification_and_builtin_agent_detection_work() {
        assert_eq!(remote_or_container_env_name("/usr/bin/ssh"), Some("SSH"));
        assert_eq!(remote_or_container_env_name("docker"), Some("Docker"));
        assert_eq!(remote_or_container_env_name("hc"), Some("Herdr"));
        assert_eq!(remote_or_container_env_name("zsh"), None);
        assert!(env_badge_slot("SSH") < BADGES_DARK.len());
        // 大小写无关，与桌面端 `session_env_tint_index` 严格一致
        assert_eq!(env_badge_slot("SSH"), env_badge_slot("ssh"));
        assert_eq!(env_badge_slot("Docker"), env_badge_slot("docker"));

        assert_eq!(
            detect_builtin_agent("claude", None, ""),
            Some("Claude Code")
        );
        assert_eq!(
            detect_builtin_agent("node", Some("codex"), ""),
            Some("Codex CLI")
        );
        assert_eq!(
            detect_builtin_agent("node", None, "OpenCode - project"),
            Some("OpenCode")
        );
        assert_eq!(
            detect_builtin_agent("zsh", None, "✳ Claude Code — Tinc"),
            Some("Claude Code")
        );
        // 普通目录/文件名或模型名不应误判为运行中的 Agent
        assert_eq!(detect_builtin_agent("zsh", None, "~/work/claude-docs"), None);
        assert_eq!(detect_builtin_agent("vim", None, "gemini.rs - vim"), None);
        assert_eq!(detect_builtin_agent("zsh", None, "~/codex-demo"), None);
    }
}
