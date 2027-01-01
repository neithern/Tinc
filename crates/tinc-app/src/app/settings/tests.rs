use super::{
    ALL_SETTINGS, BellMode, Osc52Policy, Page, QuickTerminalPosition, SettingKey, SettingsUi,
    TincPrefs,
};
use std::time::{Duration, Instant};

#[test]
fn invalidate_backdrop_pty_throttles_when_open_with_backdrop() {
    let mut ui = SettingsUi::default();
    let t0 = Instant::now();
    // 未打开或无 backdrop 时直接清零且不记录节流时刻。
    ui.invalidate_backdrop_pty(t0);
    assert!(ui.backdrop_at.is_none());

    // 模拟设置浮层打开且已有背景快照时的 300ms 节流边界。
    ui.open = true;
    ui.backdrop_at = Some(t0);
    assert!(ui.should_throttle_backdrop_pty(t0 + Duration::from_millis(150)));
    assert!(!ui.should_throttle_backdrop_pty(t0 + Duration::from_millis(300)));

    // 非 PTY 强制失效必须立即清除节流时刻。
    ui.invalidate_backdrop();
    assert!(ui.backdrop.is_none());
    assert!(ui.backdrop_at.is_none());
}

#[test]
fn settings_sections_cover_all_settings_consistently_on_all_platforms() {
    assert_eq!(Page::ALL.len(), 7);
    for is_macos in [true, false] {
        let mut seen = Vec::new();
        for &page in Page::ALL {
            for section in page.sections_for_platform(is_macos) {
                assert!(
                    !section.items.is_empty(),
                    "empty section on page {:?} (macos={is_macos})",
                    page
                );
                for &key in section.items {
                    assert!(
                        key.is_available_on(is_macos),
                        "unavailable key {:?} listed in page {:?} (macos={is_macos})",
                        key,
                        page
                    );
                    assert_eq!(
                        key.spec().page,
                        page,
                        "spec().page mismatch for {:?} (macos={is_macos})",
                        key
                    );
                    assert!(
                        !seen.contains(&key),
                        "duplicate key {:?} across sections (macos={is_macos})",
                        key
                    );
                    seen.push(key);
                }
            }
        }

        let expected: Vec<SettingKey> = ALL_SETTINGS
            .iter()
            .copied()
            .filter(|&k| k.is_available_on(is_macos))
            .collect();
        assert_eq!(
            seen.len(),
            expected.len(),
            "section item count mismatch (macos={is_macos})"
        );
        for key in expected {
            assert!(
                seen.contains(&key),
                "missing key {:?} from Page::sections (macos={is_macos})",
                key
            );
        }
        assert_eq!(SettingKey::QuickTerminalPosition.spec().page, Page::Terminal);
        assert_eq!(SettingKey::AgentNotify.spec().page, Page::Agent);
        assert_eq!(SettingKey::InlineAgentEnabled.spec().page, Page::Agent);
    }
}

#[test]
fn setting_control_classification_matches_rendering_families() {
    use super::SettingControl;

    assert_eq!(SettingKey::UiFont.control(), SettingControl::Font);
    assert_eq!(SettingKey::Zoom.control(), SettingControl::Stepper);
    assert_eq!(SettingKey::ThemeMode.control(), SettingControl::Segmented);
    assert_eq!(SettingKey::Prompt.control(), SettingControl::Switch);
    assert_eq!(SettingKey::DefaultShell.control(), SettingControl::Command);
    assert_eq!(SettingKey::InlineAgentExtraArgs.control(), SettingControl::Command);
    assert_eq!(SettingKey::TerminalFontFeatures.control(), SettingControl::Command);
    assert_eq!(SettingKey::TerminalTheme.control(), SettingControl::Choice);
    assert_eq!(SettingKey::TerminalApplicationPriority.control(), SettingControl::Switch);
    assert_eq!(SettingKey::Language.control(), SettingControl::Choice);

    for &key in ALL_SETTINGS {
        assert_eq!(
            key.is_text_field(),
            matches!(key, SettingKey::InlineAgentExtraArgs | SettingKey::TerminalFontFeatures),
            "unexpected text-field classification for {key:?}"
        );
        if key.is_text_field() {
            assert_eq!(key.control(), SettingControl::Command);
        }
    }

    let cfg = winc_config::Config::default();
    let mut prefs = TincPrefs::default();
    assert!(SettingKey::InlineAgentEnabled.switch_on(&cfg, &prefs));
    prefs.inline_agent_enabled = false;
    assert!(!SettingKey::InlineAgentEnabled.switch_on(&cfg, &prefs));
}

#[test]
fn settings_slide_animations_progress_and_respect_animation_switch() {
    use super::{Hit, HitEffect, apply_hit};

    let mut ui = SettingsUi::default();
    ui.open = true;
    let mut cfg = winc_config::Config::default();
    let mut prefs = TincPrefs::default();
    let themes = crate::theme::Themes::built_in();

    assert_eq!(ui.switch_progress(Hit::Prompt, true, true), 1.0);
    assert_eq!(
        apply_hit(&mut ui, Hit::Prompt, &mut cfg, &mut prefs, &themes),
        HitEffect::ConfigChanged
    );
    assert!(ui.has_active_animation());
    let p = ui.switch_progress(Hit::Prompt, false, true);
    assert!((0.0..=1.0).contains(&p));
    assert_eq!(ui.switch_progress(Hit::Prompt, false, false), 0.0);
    assert!(Hit::Prompt.is_switch());
    assert!(!Hit::Zoom(true).is_switch());

    assert_eq!(
        ui.segment_slide_progress(SettingKey::ThemeMode, Some(0), true),
        None
    );
    let (from, t) = ui
        .segment_slide_progress(SettingKey::ThemeMode, Some(2), true)
        .expect("segment change should start slide");
    assert_eq!(from, 0);
    assert!((0.0..=1.0).contains(&t));
    assert!(ui.has_active_animation());
    assert_eq!(
        ui.segment_slide_progress(SettingKey::ThemeMode, Some(2), false),
        None
    );
}

#[test]
fn stepper_value_hit_starts_font_weight_direct_edit() {
    use super::{Hit, HitEffect, SettingsTextField, apply_hit};

    let mut ui = SettingsUi::default();
    ui.open = true;
    let mut cfg = winc_config::Config::default();
    cfg.ui_font_weight = Some(600);
    let mut prefs = TincPrefs::default();
    let themes = crate::theme::Themes::built_in();

    assert_eq!(
        apply_hit(
            &mut ui,
            Hit::StepperValueInput(SettingKey::UiFontWeight),
            &mut cfg,
            &mut prefs,
            &themes,
        ),
        HitEffect::FocusField(SettingsTextField::StepperValue(SettingKey::UiFontWeight))
    );
    assert_eq!(
        ui.text_field(SettingsTextField::StepperValue(SettingKey::UiFontWeight))
            .map(|f| f.text().to_owned()),
        Some("600".to_owned())
    );
    assert!(
        ui.text_field(SettingsTextField::StepperValue(SettingKey::TermFontWeight))
            .is_none()
    );
    assert_eq!(
        apply_hit(
            &mut ui,
            Hit::StepperValueInput(SettingKey::Zoom),
            &mut cfg,
            &mut prefs,
            &themes,
        ),
        HitEffect::None
    );
    ui.clear_stepper_value_edit();
    assert!(
        ui.text_field(SettingsTextField::StepperValue(SettingKey::UiFontWeight))
            .is_none()
    );
}

#[test]
fn prefs_roundtrips_inline_agent_fields() {
    use crate::agent::AgentPermissionMode;

    let mut prefs = TincPrefs::default();
    assert!(prefs.inline_agent_enabled);
    assert_eq!(prefs.inline_agent_permission, AgentPermissionMode::Safe);
    assert!(prefs.inline_agent_extra_args.is_empty());
    assert!(prefs.inline_agent_attach_error_context);
    assert!(prefs.session_history);

    prefs.inline_agent_enabled = false;
    prefs.inline_agent_permission = AgentPermissionMode::AllowAll;
    prefs.inline_agent_extra_args = "--model gemini-2.5".to_owned();
    prefs.inline_agent_attach_error_context = false;
    prefs.session_history = false;

    let json = prefs.to_json_string();
    assert!(json.contains("\"inlineAgentEnabled\": false"));
    assert!(!json.contains("\"defaultAgent\""));
    assert!(!json.contains("\"inlineAgentSplit\""));
    assert!(json.contains("\"inlineAgentPermissionMode\": \"allow_all\""));
    assert!(json.contains("\"inlineAgentExtraArgs\": \"--model gemini-2.5\""));
    assert!(json.contains("\"inlineAgentAttachErrorContext\": false"));
    assert!(json.contains("\"sessionHistory\": false"));

    let parsed = TincPrefs::from_json_str(&json);
    assert_eq!(parsed, prefs);

    // 未知旧字段 "defaultAgent"/"inlineAgentSplit" 与已放弃的 "inlineAgentAllowWrite" 均被忽略
    let legacy = TincPrefs::from_json_str(
        r#"{ "defaultAgent": "gemini", "inlineAgentSplit": true, "inlineAgentAllowWrite": true, "sessionHistory": "off" }"#,
    );
    assert!(!legacy.session_history);
    assert_eq!(legacy.inline_agent_permission, AgentPermissionMode::Safe);
}

#[test]
fn osc52_policy_roundtrips_and_defaults_to_ask() {
    for policy in [Osc52Policy::Allow, Osc52Policy::Ask, Osc52Policy::Deny] {
        assert_eq!(Osc52Policy::parse(policy.as_str()), policy);
    }
    assert_eq!(Osc52Policy::parse("unexpected"), Osc52Policy::Ask);
}

#[test]
fn bell_mode_roundtrips_and_defaults_to_visual() {
    for mode in [
        BellMode::Off,
        BellMode::Visual,
        BellMode::Sound,
        BellMode::Both,
    ] {
        assert_eq!(BellMode::parse(mode.as_str()), mode);
    }
    assert_eq!(BellMode::parse("unexpected"), BellMode::Visual);
}

#[test]
fn tinc_default_cursor_and_sound_match_brand_defaults() {
    assert_eq!(
        crate::app::terminal::cursor::DEFAULT_TERMINAL_CURSOR_STYLE,
        winc_config::CursorStyle::Underline
    );
    let mut cfg = winc_config::Config::default();
    let prefs = TincPrefs::default();
    assert!(!super::is_changed(
        &cfg,
        &prefs,
        SettingKey::CursorStyle
    ));
    cfg.terminal_cursor_style = Some(winc_config::CursorStyle::Underline);
    assert!(!super::is_changed(
        &cfg,
        &prefs,
        SettingKey::CursorStyle
    ));
    cfg.terminal_cursor_style = Some(winc_config::CursorStyle::Block);
    assert!(super::is_changed(
        &cfg,
        &prefs,
        SettingKey::CursorStyle
    ));
    #[cfg(target_os = "macos")]
    assert_eq!(prefs.agent_notify_sound, "Tink");
    #[cfg(target_os = "macos")]
    assert_eq!(prefs.bell_sound, "Tink");
    #[cfg(not(target_os = "macos"))]
    assert_eq!(prefs.bell_sound, "bell");
}

#[test]
fn notification_sound_prefs_roundtrip_and_sparse_default() {
    let def = TincPrefs::default();
    assert_eq!(def.bell_sound, super::prefs::DEFAULT_NOTIFICATION_SOUND);
    assert_eq!(def.agent_notify_sound, super::prefs::DEFAULT_NOTIFICATION_SOUND);
    let json_def = def.to_json_string();
    assert!(!json_def.contains("bellSound"));
    assert!(!json_def.contains("agentNotifySound"));

    let custom = TincPrefs {
        bell_sound: "Ping".to_owned(),
        agent_notify_sound: String::new(),
        ..TincPrefs::default()
    };
    let json_custom = custom.to_json_string();
    assert!(json_custom.contains("\"bellSound\": \"Ping\""));
    assert!(json_custom.contains("\"agentNotifySound\": \"\""));
    let parsed = TincPrefs::from_json_str(&json_custom);
    assert_eq!(parsed.bell_sound, "Ping");
    assert_eq!(parsed.agent_notify_sound, "");

    let cfg = winc_config::Config::default();
    // 仅在启用声音提醒时，对应的提示音效选项才可用。
    assert!(!super::is_setting_enabled(
        SettingKey::BellSound,
        &cfg,
        &def
    ));
    assert!(super::is_setting_enabled(
        SettingKey::AgentNotifySound,
        &cfg,
        &def
    ));
    let mut sound_bell = TincPrefs::default();
    sound_bell.bell_mode = BellMode::Sound;
    sound_bell.agent_notify = super::AgentNotifyMode::System;
    assert!(super::is_setting_enabled(
        SettingKey::BellSound,
        &cfg,
        &sound_bell
    ));
    assert!(!super::is_setting_enabled(
        SettingKey::AgentNotifySound,
        &cfg,
        &sound_bell
    ));
    sound_bell.bell_mode = BellMode::Both;
    assert!(super::is_setting_enabled(
        SettingKey::BellSound,
        &cfg,
        &sound_bell
    ));

    // 行内快捷指令总开关关闭时，其 4 项子设置均置灰禁用。
    for key in [
        SettingKey::InlineAgentPermissionMode,
        SettingKey::InlineAgentExtraArgs,
        SettingKey::InlineAgentContinue,
        SettingKey::InlineAgentAttachErrorContext,
    ] {
        assert!(super::is_setting_enabled(key, &cfg, &def));
    }
    let mut inline_off = TincPrefs::default();
    inline_off.inline_agent_enabled = false;
    for key in [
        SettingKey::InlineAgentPermissionMode,
        SettingKey::InlineAgentExtraArgs,
        SettingKey::InlineAgentContinue,
        SettingKey::InlineAgentAttachErrorContext,
    ] {
        assert!(!super::is_setting_enabled(key, &cfg, &inline_off));
    }

    // 毛玻璃关闭时背景不透明度置灰禁用。
    let mut vib_off = TincPrefs::default();
    vib_off.window_vibrancy = super::WindowVibrancyMode::Off;
    assert!(!super::is_setting_enabled(
        SettingKey::WindowOpacity,
        &cfg,
        &vib_off
    ));
    assert!(super::is_setting_enabled(
        SettingKey::WindowOpacity,
        &cfg,
        &def
    ));

    // 关闭恢复会话时恢复输出置灰禁用。
    let mut no_restore_session = winc_config::Config::default();
    no_restore_session.terminal_restore_session = Some(false);
    assert!(!super::is_setting_enabled(
        SettingKey::RestoreOutput,
        &no_restore_session,
        &def
    ));
    assert!(super::is_setting_enabled(
        SettingKey::RestoreOutput,
        &cfg,
        &def
    ));

    // 关闭 Shell 集成时优化提示符置灰禁用。
    let mut no_shell_integration = winc_config::Config::default();
    no_shell_integration.terminal_shell_integration = Some(false);
    assert!(!super::is_setting_enabled(
        SettingKey::Prompt,
        &no_shell_integration,
        &def
    ));
    assert!(super::is_setting_enabled(SettingKey::Prompt, &cfg, &def));

    // 下拉终端停靠左侧/右侧时高度占比置灰禁用（左右停靠固定占满全高）。
    for position in [
        QuickTerminalPosition::Top,
        QuickTerminalPosition::Bottom,
        QuickTerminalPosition::Center,
    ] {
        let mut prefs = TincPrefs::default();
        prefs.quick_terminal_position = position;
        assert!(super::is_setting_enabled(
            SettingKey::QuickTerminalHeight,
            &cfg,
            &prefs
        ));
    }
    for position in [QuickTerminalPosition::Left, QuickTerminalPosition::Right] {
        let mut prefs = TincPrefs::default();
        prefs.quick_terminal_position = position;
        assert!(!super::is_setting_enabled(
            SettingKey::QuickTerminalHeight,
            &cfg,
            &prefs
        ));
    }
}

#[test]
fn quick_terminal_position_roundtrips_and_defaults_to_top() {
    for pos in [
        QuickTerminalPosition::Top,
        QuickTerminalPosition::Bottom,
        QuickTerminalPosition::Left,
        QuickTerminalPosition::Right,
        QuickTerminalPosition::Center,
    ] {
        assert_eq!(QuickTerminalPosition::parse(pos.as_str()), pos);
    }
    assert_eq!(
        QuickTerminalPosition::parse("unexpected"),
        QuickTerminalPosition::Top
    );
}

#[test]
fn window_vibrancy_mode_roundtrips_and_ignores_legacy_fields() {
    use super::WindowVibrancyMode;

    for mode in [
        WindowVibrancyMode::Off,
        WindowVibrancyMode::Chrome,
        WindowVibrancyMode::Whole,
    ] {
        assert_eq!(WindowVibrancyMode::parse(mode.as_str()), mode);
    }
    assert_eq!(
        WindowVibrancyMode::parse("unexpected"),
        WindowVibrancyMode::Chrome
    );

    let mut prefs = TincPrefs::default();
    assert_eq!(prefs.window_vibrancy, WindowVibrancyMode::Chrome);
    assert!(!prefs.to_json_string().contains("windowVibrancy"));

    prefs.window_vibrancy = WindowVibrancyMode::Whole;
    let json = prefs.to_json_string();
    assert!(json.contains("\"windowVibrancy\": \"whole\""));
    assert_eq!(TincPrefs::from_json_str(&json), prefs);

    // 不再兼容旧版 bool windowVibrancy 与 windowVibrancyScope 字段
    assert_eq!(
        TincPrefs::from_json_str(r#"{ "windowVibrancy": false }"#).window_vibrancy,
        WindowVibrancyMode::Chrome
    );
    assert_eq!(
        TincPrefs::from_json_str(r#"{ "windowVibrancy": true }"#).window_vibrancy,
        WindowVibrancyMode::Chrome
    );
    assert_eq!(
        TincPrefs::from_json_str(
            r#"{ "windowVibrancy": "whole", "windowVibrancyScope": "off" }"#
        )
        .window_vibrancy,
        WindowVibrancyMode::Whole
    );
    assert_eq!(
        TincPrefs::from_json_str(r#"{ "windowVibrancyScope": "whole" }"#).window_vibrancy,
        WindowVibrancyMode::Chrome
    );
}

#[test]
fn prefs_roundtrips_quick_terminal_and_keep_alive_fields() {
    use super::prefs::LocalKeepAlive;

    let mut prefs = TincPrefs::default();
    assert_eq!(prefs.local_keep_alive, LocalKeepAlive::BusyOnly);
    assert_eq!(prefs.quick_terminal_position, QuickTerminalPosition::Top);
    assert_eq!(prefs.quick_terminal_width, 100);
    assert!(prefs.quick_terminal_animate);

    prefs.local_keep_alive = LocalKeepAlive::All;
    prefs.quick_terminal_position = QuickTerminalPosition::Right;
    prefs.quick_terminal_width = 55;
    prefs.quick_terminal_animate = false;

    let json = prefs.to_json_string();
    assert!(json.contains("\"localKeepAlive\": \"all\""));
    assert!(json.contains("\"quickTerminalPosition\": \"right\""));
    assert!(json.contains("\"quickTerminalWidth\": 55"));
    assert!(json.contains("\"quickTerminalAnimate\": false"));
    // 未偏离默认值的字段不应被写入（稀疏落盘）
    assert!(!json.contains("\"clickToMoveCursor\""));
    assert!(!json.contains("\"windowOpacity\""));
    assert!(!json.contains("\"bellMode\""));

    let parsed = TincPrefs::from_json_str(&json);
    assert_eq!(parsed, prefs);
}

#[test]
fn prefs_roundtrips_sparse_shortcuts_and_legacy_quick_hotkey() {
    // 全部为默认值的 prefs 仅输出空对象 `{}\n`
    let default_json = TincPrefs::default().to_json_string();
    assert_eq!(default_json, "{}\n");
    assert_eq!(TincPrefs::from_json_str(&default_json), TincPrefs::default());

    let mut prefs = TincPrefs::default();
    prefs
        .shortcuts
        .insert("tab.new".to_owned(), "Opt+Cmd+T".to_owned());
    prefs
        .shortcuts
        .insert("pane.splitDown".to_owned(), String::new());
    prefs
        .shortcuts
        .insert("quickTerminal.toggle".to_owned(), "Opt+Space".to_owned());

    let json = prefs.to_json_string();
    assert!(json.contains("\"shortcuts\": {"));
    assert!(json.contains("\"tab.new\": \"Opt+Cmd+T\""));
    assert!(json.contains("\"pane.splitDown\": \"\""));

    let parsed = TincPrefs::from_json_str(&json);
    assert_eq!(parsed.shortcuts, prefs.shortcuts);
    // `quickTerminal.toggle` 命中旧 4 档之一时自动回写 `quick_terminal_hotkey`
    assert_eq!(parsed.quick_terminal_hotkey, super::QuickTerminalHotkey::OptionSpace);

    // 非法非空字符串不应误把旧字段改成 Off，且与 ShortcutMap 保持一致
    let malformed = r#"{ "quickTerminalHotkey": "ctrl_grave", "shortcuts": { "quickTerminal.toggle": "InvalidKey" } }"#;
    let parsed_bad = TincPrefs::from_json_str(malformed);
    assert_eq!(
        parsed_bad.quick_terminal_hotkey,
        super::QuickTerminalHotkey::CtrlGrave
    );
    let map_bad = crate::app::shortcuts::ShortcutMap::from_prefs_for(&parsed_bad, true);
    assert_eq!(
        map_bad.chord(crate::app::shortcuts::ShortcutAction::ToggleQuickTerminal),
        crate::app::shortcuts::KeyChord::parse("Ctrl+`")
    );
}

#[test]
fn merge_tinc_root_preserves_other_sections_comments_and_roundtrips_with_winc_config() {
    use super::prefs::merge_tinc_root;

    let base = "{\n  // 用户注释\n  \"appearance\": {\n    \"theme\": \"dark\"\n  }\n}\n";
    let mut prefs = TincPrefs::default();
    // 全默认且无旧 tinc 节时无需改写
    assert_eq!(merge_tinc_root(base, &prefs), None);

    // 插入根级 Tinc 字段：保留注释与 Winc 节，不写 tinc 子节
    prefs.window_opacity = 90;
    prefs
        .shortcuts
        .insert("tab.new".to_owned(), "Opt+Cmd+T".to_owned());
    let inserted = merge_tinc_root(base, &prefs).expect("should insert root tinc fields");
    assert!(inserted.contains("// 用户注释"));
    assert!(inserted.contains("\"appearance\""));
    assert!(!inserted.contains("\"tinc\""));
    assert!(inserted.contains("\"windowOpacity\": 90"));
    assert_eq!(TincPrefs::from_config_json_str(&inserted), prefs);

    // 原地更新根字段，未改动的根字段保持原地
    prefs.window_opacity = 95;
    let updated = merge_tinc_root(&inserted, &prefs).expect("should update root tinc fields");
    assert!(updated.contains("// 用户注释"));
    assert!(updated.contains("\"windowOpacity\": 95"));
    assert_eq!(TincPrefs::from_config_json_str(&updated), prefs);

    // 恢复全默认时自动移除全部 Tinc 根字段，剩余 JSON 合法且保留原节与注释
    let removed = merge_tinc_root(&updated, &TincPrefs::default())
        .expect("should remove root tinc fields");
    assert!(removed.contains("// 用户注释"));
    assert!(removed.contains("\"appearance\""));
    assert!(!removed.contains("\"tinc\""));
    assert!(!removed.contains("\"windowOpacity\""));
    assert!(!removed.contains("\"shortcuts\""));
    assert!(super::prefs::parse_jsonc(&removed).is_some());
    assert_eq!(TincPrefs::from_config_json_str(&removed), TincPrefs::default());

    // 与 winc_config::Config::save_to 交替写入互不覆盖
    let dir = tempfile::tempdir().unwrap();
    let cfg_path = dir.path().join("config.json");
    let mut cfg = winc_config::Config::default();
    cfg.ui_zoom = Some(110);
    let saved = cfg.save_to(&cfg_path, &winc_config::Config::default()).unwrap();
    prefs.save_to_config(&cfg_path).unwrap();
    let mut cfg2 = saved.config.clone();
    cfg2.terminal_size = Some(15.0);
    cfg2.save_to(&cfg_path, &saved.config).unwrap();
    let final_text = std::fs::read_to_string(&cfg_path).unwrap();
    assert_eq!(TincPrefs::from_config_json_str(&final_text), prefs);
    assert!(!final_text.contains("\"tinc\""));
    let (reloaded_cfg, _) = winc_config::Config::parse(&final_text);
    assert_eq!(reloaded_cfg.ui_zoom, Some(110));
    assert_eq!(reloaded_cfg.terminal_size, Some(15.0));

    // 1. 损坏的 JSONC 文件不会被静默清空或覆写
    let broken = "{\n  \"appearance\": { \"theme\": \"dark\" \n";
    assert_eq!(merge_tinc_root(broken, &prefs), None);
    assert_eq!(merge_tinc_root(broken, &TincPrefs::default()), None);

    // 2. 空对象内的注释与 JSONC 尾逗号在插入根字段时保持合法
    let comment_only = "{\n  // 仅含注释\n}\n";
    let with_root = merge_tinc_root(comment_only, &prefs).expect("should insert");
    assert!(with_root.contains("// 仅含注释"));
    assert_eq!(TincPrefs::from_config_json_str(&with_root), prefs);

    let trailing_comma = "{\n  \"terminal\": { \"size\": 14.0 },\n}\n";
    let with_trailing = merge_tinc_root(trailing_comma, &prefs).expect("should insert");
    assert!(super::prefs::parse_jsonc(&with_trailing).is_some());
    assert_eq!(TincPrefs::from_config_json_str(&with_trailing), prefs);

    // 3. 旧版 tinc 子节：读取时根字段优先，写入时只迁移发生变化的 key
    let legacy = "{\n  \"ui\": { \"zoom\": 110 },\n  // tinc comment\n  \"tinc\": { \"windowOpacity\": 88, \"quickTerminalWidth\": 70 }\n}\n";
    let legacy_prefs = TincPrefs::from_config_json_str(legacy);
    assert_eq!(legacy_prefs.window_opacity, 88);
    assert_eq!(legacy_prefs.quick_terminal_width, 70);
    let mixed = "{\n  \"windowOpacity\": 95,\n  \"tinc\": { \"windowOpacity\": 88, \"quickTerminalWidth\": 70 }\n}\n";
    let mixed_prefs = TincPrefs::from_config_json_str(mixed);
    assert_eq!(mixed_prefs.window_opacity, 95);
    assert_eq!(mixed_prefs.quick_terminal_width, 70);

    // 只改 quickTerminalWidth：该 key 迁到根并从 tinc 删除，未改的 windowOpacity 继续留在 tinc
    let mut migrated = legacy_prefs.clone();
    migrated.quick_terminal_width = 80;
    let partial = merge_tinc_root(legacy, &migrated).expect("should migrate changed key");
    assert!(partial.contains("// tinc comment"));
    assert!(partial.contains("\"quickTerminalWidth\": 80"));
    let (cfg_partial, _) = winc_config::Config::parse(&partial);
    assert_eq!(cfg_partial.ui_zoom, Some(110));
    assert_eq!(TincPrefs::from_config_json_str(&partial), migrated);
    let partial_json = super::prefs::parse_jsonc(&partial).expect("valid json");
    let tinc_obj = partial_json
        .get("tinc")
        .and_then(winc_config::Json::as_object)
        .expect("tinc kept");
    assert_eq!(
        tinc_obj.get("windowOpacity").and_then(winc_config::Json::as_number),
        Some(88.0)
    );
    assert!(!tinc_obj.contains_key("quickTerminalWidth"));

    // 再改 windowOpacity：从 tinc 迁出后 tinc 变空被整体移除
    migrated.window_opacity = 95;
    let flattened = merge_tinc_root(&partial, &migrated).expect("should migrate last key");
    assert!(!flattened.contains("\"tinc\""));
    assert!(flattened.contains("\"windowOpacity\": 95"));
    assert!(flattened.contains("\"quickTerminalWidth\": 80"));
    assert_eq!(TincPrefs::from_config_json_str(&flattened), migrated);

    // 4. 恢复默认后，根字段与旧 tinc 节均移除
    TincPrefs::default().save_to_config(&cfg_path).unwrap();
    let after_reset = std::fs::read_to_string(&cfg_path).unwrap();
    assert!(!after_reset.contains("\"tinc\""));
}

#[test]
fn about_logo_next_delay_throttles_morph_and_sleeps_through_plateaus() {
    use super::{ABOUT_LOGO_INTRO_MS, ABOUT_LOGO_MORPH_INTERVAL, about_logo_next_delay_for};
    use std::time::Duration;

    // 入场期与变形期均按 ~30fps（33ms）节流
    assert_eq!(about_logo_next_delay_for(120.0), ABOUT_LOGO_MORPH_INTERVAL);
    assert_eq!(
        about_logo_next_delay_for(ABOUT_LOGO_INTRO_MS + 200.0),
        ABOUT_LOGO_MORPH_INTERVAL
    );
    assert_eq!(
        about_logo_next_delay_for(ABOUT_LOGO_INTRO_MS + 1800.0),
        ABOUT_LOGO_MORPH_INTERVAL
    );
    // 两个 500ms 停顿期直接睡到停顿结束
    assert_eq!(
        about_logo_next_delay_for(ABOUT_LOGO_INTRO_MS + 1000.0),
        Duration::from_millis(400)
    );
    assert_eq!(
        about_logo_next_delay_for(ABOUT_LOGO_INTRO_MS + 2400.0),
        Duration::from_millis(400)
    );
}

#[test]
fn local_keep_alive_hit_reset_and_prune() {
    use super::prefs::LocalKeepAlive;
    use super::{Hit, HitEffect, SettingKey, SettingsUi, apply_hit, is_changed};
    use crate::app::settings::TincPrefs;

    let mut ui = SettingsUi::default();
    let mut cfg = winc_config::Config::default();
    let mut prefs = TincPrefs::default();
    let themes = crate::theme::Themes::built_in();

    assert_eq!(prefs.local_keep_alive, LocalKeepAlive::BusyOnly);
    assert!(!is_changed(&cfg, &prefs, SettingKey::LocalKeepAlive));
    assert_eq!(
        apply_hit(
            &mut ui,
            Hit::LocalKeepAlive(LocalKeepAlive::BusyOnly),
            &mut cfg,
            &mut prefs,
            &themes,
        ),
        HitEffect::None
    );

    assert_eq!(
        apply_hit(
            &mut ui,
            Hit::LocalKeepAlive(LocalKeepAlive::Off),
            &mut cfg,
            &mut prefs,
            &themes,
        ),
        HitEffect::PrefsChanged
    );
    assert_eq!(prefs.local_keep_alive, LocalKeepAlive::Off);
    assert!(is_changed(&cfg, &prefs, SettingKey::LocalKeepAlive));

    assert_eq!(
        apply_hit(
            &mut ui,
            Hit::LocalKeepAlive(LocalKeepAlive::All),
            &mut cfg,
            &mut prefs,
            &themes,
        ),
        HitEffect::PrefsChanged
    );
    assert_eq!(prefs.local_keep_alive, LocalKeepAlive::All);

    assert_eq!(
        apply_hit(
            &mut ui,
            Hit::Reset(SettingKey::LocalKeepAlive),
            &mut cfg,
            &mut prefs,
            &themes,
        ),
        HitEffect::PrefsChanged
    );
    assert_eq!(prefs.local_keep_alive, LocalKeepAlive::BusyOnly);

    assert_eq!(
        apply_hit(
            &mut ui,
            Hit::PrunePtyDaemon,
            &mut cfg,
            &mut prefs,
            &themes,
        ),
        HitEffect::PrunePtyDaemon
    );
}

#[test]
fn disabled_sound_choice_cannot_mutate_prefs() {
    use super::actions::apply_setting_choice;
    use super::{AgentNotifyMode, HitEffect};

    let mut cfg = winc_config::Config::default();
    let mut prefs = TincPrefs::default();
    prefs.bell_mode = BellMode::Visual;
    prefs.agent_notify = AgentNotifyMode::System;

    assert_eq!(
        apply_setting_choice(SettingKey::BellSound, 0, &mut cfg, &mut prefs),
        HitEffect::None
    );
    assert_eq!(prefs.bell_sound, super::prefs::DEFAULT_NOTIFICATION_SOUND);

    assert_eq!(
        apply_setting_choice(SettingKey::AgentNotifySound, 0, &mut cfg, &mut prefs),
        HitEffect::None
    );
    assert_eq!(
        prefs.agent_notify_sound,
        super::prefs::DEFAULT_NOTIFICATION_SOUND
    );
}

#[test]
fn disabled_dependent_settings_ignore_hits_and_resets() {
    use super::{Hit, HitEffect, SettingsUi, WindowVibrancyMode, apply_hit};

    let themes = crate::theme::Themes::built_in();

    // 毛玻璃关闭：背景不透明度步进与重置均被忽略。
    let mut ui = SettingsUi::default();
    let mut cfg = winc_config::Config::default();
    let mut prefs = TincPrefs::default();
    prefs.window_vibrancy = WindowVibrancyMode::Off;
    prefs.window_opacity = 90;
    assert_eq!(
        apply_hit(
            &mut ui,
            Hit::WindowOpacity(true),
            &mut cfg,
            &mut prefs,
            &themes,
        ),
        HitEffect::None
    );
    assert_eq!(prefs.window_opacity, 90);
    assert_eq!(
        apply_hit(
            &mut ui,
            Hit::Reset(SettingKey::WindowOpacity),
            &mut cfg,
            &mut prefs,
            &themes,
        ),
        HitEffect::None
    );
    assert_eq!(prefs.window_opacity, 90);

    // 关闭恢复会话：恢复输出开关与重置均被忽略。
    let mut ui = SettingsUi::default();
    let mut cfg = winc_config::Config::default();
    let mut prefs = TincPrefs::default();
    cfg.terminal_restore_session = Some(false);
    cfg.terminal_restore_output = Some(true);
    assert_eq!(
        apply_hit(
            &mut ui,
            Hit::RestoreOutput,
            &mut cfg,
            &mut prefs,
            &themes,
        ),
        HitEffect::None
    );
    assert_eq!(cfg.terminal_restore_output, Some(true));
    assert_eq!(
        apply_hit(
            &mut ui,
            Hit::Reset(SettingKey::RestoreOutput),
            &mut cfg,
            &mut prefs,
            &themes,
        ),
        HitEffect::None
    );
    assert_eq!(cfg.terminal_restore_output, Some(true));

    // 关闭 Shell 集成：优化提示符开关被忽略。
    let mut ui = SettingsUi::default();
    let mut cfg = winc_config::Config::default();
    let mut prefs = TincPrefs::default();
    cfg.terminal_shell_integration = Some(false);
    cfg.terminal_prompt = Some(true);
    assert_eq!(
        apply_hit(&mut ui, Hit::Prompt, &mut cfg, &mut prefs, &themes),
        HitEffect::None
    );
    assert_eq!(cfg.terminal_prompt, Some(true));

    // 下拉终端停靠左侧：高度占比步进被忽略。
    let mut ui = SettingsUi::default();
    let mut cfg = winc_config::Config::default();
    let mut prefs = TincPrefs::default();
    prefs.quick_terminal_position = QuickTerminalPosition::Left;
    prefs.quick_terminal_height = 55;
    assert_eq!(
        apply_hit(
            &mut ui,
            Hit::QuickTerminalHeight(true),
            &mut cfg,
            &mut prefs,
            &themes,
        ),
        HitEffect::None
    );
    assert_eq!(prefs.quick_terminal_height, 55);
}

#[test]
fn from_config_json_str_parses_tinc_section_fallback() {
    use super::prefs::LocalKeepAlive;

    let raw = r#"{
        // JSONC comment
        "tinc": {
            "bellMode": "sound",
            "bellSound": "Ping",
            "localKeepAlive": "all"
        }
    }"#;
    let prefs = TincPrefs::from_config_json_str(raw);
    assert_eq!(prefs.bell_mode, BellMode::Sound);
    assert_eq!(prefs.bell_sound, "Ping");
    assert_eq!(prefs.local_keep_alive, LocalKeepAlive::All);

    // 只兼容 tinc 子对象，不再读取 hc 嵌套旧结构
    let hc_only = TincPrefs::from_config_json_str(r#"{"tinc":{"hc":{"localKeepAlive":"all"}}}"#);
    assert_eq!(hc_only.local_keep_alive, LocalKeepAlive::BusyOnly);

    // 缺失或非法内容时回退默认值
    let empty_prefs = TincPrefs::from_config_json_str("");
    assert_eq!(empty_prefs, TincPrefs::default());
}

#[test]
fn settings_cursor_icon_keeps_default_on_controls_and_text_on_inputs() {
    use crate::app::mouse::settings_cursor_icon;
    use winit::window::CursorIcon;

    assert_eq!(
        settings_cursor_icon(Some(super::Hit::SettingMenu(SettingKey::BellMode))),
        CursorIcon::Default
    );
    assert_eq!(
        settings_cursor_icon(Some(super::Hit::Card)),
        CursorIcon::Default
    );
    assert_eq!(
        settings_cursor_icon(Some(super::Hit::Search)),
        CursorIcon::Text
    );
    assert_eq!(
        settings_cursor_icon(Some(super::Hit::AgentExtraArgsInput)),
        CursorIcon::Text
    );
    assert_eq!(
        settings_cursor_icon(Some(super::Hit::TerminalFontFeaturesInput)),
        CursorIcon::Text
    );
    assert_eq!(
        settings_cursor_icon(Some(super::Hit::Close)),
        CursorIcon::Default
    );
    assert_eq!(
        settings_cursor_icon(Some(super::Hit::UserGuide)),
        CursorIcon::Default
    );
    assert_eq!(
        settings_cursor_icon(Some(super::Hit::Page(Page::Agent))),
        CursorIcon::Default
    );
}

#[test]
fn keyboard_navigation_skips_modal_chrome_and_cycles_both_ways() {
    assert!(!super::is_keyboard_navigable(super::Hit::Backdrop));
    assert!(!super::is_keyboard_navigable(super::Hit::Card));
    assert!(!super::is_keyboard_navigable(super::Hit::Close));
    assert!(super::is_keyboard_navigable(super::Hit::Search));
    assert!(super::is_keyboard_navigable(super::Hit::Page(Page::Agent)));
    // 搜索态跳过左侧导航/搜索框，直接进入正文结果控件。
    assert!(!super::is_keyboard_result_hit(super::Hit::Search));
    assert!(!super::is_keyboard_result_hit(super::Hit::Page(Page::Agent)));
    assert!(!super::is_keyboard_result_hit(super::Hit::OpenConfig));
    assert!(super::is_keyboard_result_hit(super::Hit::InlineAgentEnabled));

    assert_eq!(super::step_keyboard_index(None, 0, true), None);
    assert_eq!(super::step_keyboard_index(None, 3, true), Some(0));
    assert_eq!(super::step_keyboard_index(None, 3, false), Some(2));
    assert_eq!(super::step_keyboard_index(Some(2), 3, true), Some(0));
    assert_eq!(super::step_keyboard_index(Some(0), 3, false), Some(2));
    assert_eq!(super::step_keyboard_index(Some(1), 3, true), Some(2));
}

#[test]
fn custom_agent_probe_binary_filter_and_inline_command_quoting() {
    use super::prefs::CustomAgentConfig;

    let ok_cli = CustomAgentConfig {
        name: "Forge".to_owned(),
        command: "/usr/local/bin/forge-cli".to_owned(),
        acp_command: String::new(),
        inline_args: "-p".to_owned(),
        continue_args: "--continue".to_owned(),
    };
    assert_eq!(ok_cli.probe_binary_name(), Some("forge-cli"));
    assert!(ok_cli.supports_inline());
    assert!(ok_cli.supports_continue());
    assert_eq!(
        ok_cli.render_inline_command("it's $(rm -rf /)", false),
        "/usr/local/bin/forge-cli -p 'it'\\''s $(rm -rf /)'"
    );
    assert_eq!(
        ok_cli.render_inline_command("follow up", true),
        "/usr/local/bin/forge-cli --continue -p 'follow up'"
    );

    let eq_flag = CustomAgentConfig {
        name: "Brief".to_owned(),
        command: "brief_v2".to_owned(),
        acp_command: String::new(),
        inline_args: "--prompt=".to_owned(),
        continue_args: "--resume".to_owned(),
    };
    assert_eq!(eq_flag.probe_binary_name(), Some("brief_v2"));
    assert_eq!(
        eq_flag.render_inline_command("hello world", false),
        "brief_v2 --prompt='hello world'"
    );
    assert_eq!(
        eq_flag.render_inline_command("hello world", true),
        "brief_v2 --resume --prompt='hello world'"
    );

    for bad_cmd in [
        "sh -c foo",
        "bash script.sh",
        "python3 agent.py",
        "npx my-agent",
        "uvx agent",
        "cargo run",
        "env FOO=1 agent",
        "forge;rm",
        "'forge'",
        "$(evil)",
        "foo|bar",
    ] {
        let bad = CustomAgentConfig {
            name: "Bad".to_owned(),
            command: bad_cmd.to_owned(),
            acp_command: String::new(),
            inline_args: String::new(),
            continue_args: String::new(),
        };
        assert_eq!(
            bad.probe_binary_name(),
            None,
            "expected `{bad_cmd}` to be rejected"
        );
    }
}

#[test]
fn custom_agents_prefs_json_roundtrip_and_limits() {
    use super::prefs::{CustomAgentConfig, MAX_CUSTOM_AGENTS};

    let def = TincPrefs::default();
    assert!(def.custom_agents.is_empty());
    assert!(!def.to_json_string().contains("customAgents"));

    let mut prefs = TincPrefs::default();
    prefs.custom_agents.push(CustomAgentConfig {
        name: "Forge".to_owned(),
        command: "forge".to_owned(),
        acp_command: "forge acp".to_owned(),
        inline_args: "-p".to_owned(),
        continue_args: "--continue".to_owned(),
    });
    prefs.custom_agents.push(CustomAgentConfig {
        name: "Kimi".to_owned(),
        command: "kimi".to_owned(),
        acp_command: String::new(),
        inline_args: String::new(),
        continue_args: String::new(),
    });
    let json = prefs.to_json_string();
    assert!(json.contains("\"customAgents\""));
    assert!(json.contains("\"acpCommand\""));
    assert!(json.contains("\"inlineArgs\""));
    assert!(json.contains("\"continueArgs\""));
    assert!(!json.contains("custom_agents"));
    let parsed = TincPrefs::from_json_str(&json);
    assert_eq!(parsed.custom_agents, prefs.custom_agents);

    // 旧下划线 key 不再兼容读取
    let legacy = TincPrefs::from_json_str(
        r#"{"custom_agents":[{"name":"Old","command":"old","acp_command":"old acp","inline_args":"-p","continue_args":"--continue"}]}"#,
    );
    assert!(legacy.custom_agents.is_empty());

    // 忽略大小写去重与上限 16 条校验
    let mut many = TincPrefs::default();
    for i in 0..(MAX_CUSTOM_AGENTS + 4) {
        many.custom_agents.push(CustomAgentConfig {
            name: format!("Agent{i}"),
            command: format!("agent-{i}"),
            acp_command: String::new(),
            inline_args: String::new(),
            continue_args: String::new(),
        });
    }
    let parsed_many = TincPrefs::from_json_str(&many.to_json_string());
    assert_eq!(parsed_many.custom_agents.len(), MAX_CUSTOM_AGENTS);
}

#[test]
fn parse_custom_agent_help_flags_detects_prompt_and_continue_without_false_positives() {
    use super::prefs::{parse_custom_agent_help_flags, probe_discovered_agent_cli};

    // 标准带颜色的 AI CLI 帮助输出
    let help = "\x1b[1mOptions:\x1b[0m\n  -p, --print <prompt>   Run non-interactive prompt\n  -c, --continue         Continue the latest session\n";
    assert_eq!(
        parse_custom_agent_help_flags(help),
        ("-p".to_owned(), "--continue".to_owned())
    );

    // -p 用于 --port / --profile 以及 --continue-from 时不得误判
    let false_p = "Options:\n  -p, --port <num>       Listen port\n  -p, --profile <name>   Profile name\n  --continue-from <id>   Resume from a specific id\n";
    assert_eq!(
        parse_custom_agent_help_flags(false_p),
        (String::new(), String::new())
    );

    // 不存在或运行失败的命令仍返回保留 osc_app 名称的配置，参数留空
    let missing = probe_discovered_agent_cli("definitely-nonexistent-agent-bin-xyz", "My Agent");
    assert_eq!(missing.name, "My Agent");
    assert_eq!(missing.command, "definitely-nonexistent-agent-bin-xyz");
    assert!(missing.inline_args.is_empty());
    assert!(missing.continue_args.is_empty());
    #[cfg(unix)]
    {
        let failed = probe_discovered_agent_cli("/usr/bin/false", "my-agent");
        assert_eq!(failed.name, "My Agent");
        assert!(failed.inline_args.is_empty());
        assert!(failed.continue_args.is_empty());
    }
}

#[test]
fn settings_action_results_update_agent_skill_state_and_notices() {
    use super::SettingsActionResult;

    let mut ui = SettingsUi::default();

    // 清理后台会话成功：只更新 prune 提示。
    ui.pty_daemon_pruning = true;
    ui.action_tx
        .send(SettingsActionResult::PtyDaemonPruned { result: Ok(None) })
        .expect("send prune result");
    assert!(ui.poll_action());
    assert!(!ui.pty_daemon_pruning);
    assert!(ui.pty_daemon_notice.is_some());

    // 清理后台会话失败：设置错误提示。
    ui.pty_daemon_pruning = true;
    ui.action_tx
        .send(SettingsActionResult::PtyDaemonPruned {
            result: Err("daemon busy".to_owned()),
        })
        .expect("send prune error");
    assert!(ui.poll_action());
    assert!(!ui.pty_daemon_pruning);
    assert!(ui.pty_daemon_notice.as_ref().is_some_and(|(_, err)| *err));

    // macOS 切换默认终端：普通 UI 变化。
    #[cfg(target_os = "macos")]
    {
        ui.toggling_default_terminal = true;
        ui.action_tx
            .send(SettingsActionResult::DefaultTerminalToggled(true))
            .expect("send default terminal result");
        assert!(ui.poll_action());
        assert!(!ui.toggling_default_terminal);
        assert!(ui.default_terminal);
    }

    // Skill 安装成功：更新 installed 与非错误提示。
    ui.agent_skill_busy = true;
    ui.action_tx
        .send(SettingsActionResult::AgentSkillToggled {
            installed: true,
            result: Ok(()),
        })
        .expect("send skill install ok");
    assert!(ui.poll_action());
    assert!(!ui.agent_skill_busy);
    assert!(ui.agent_skill_installed);
    assert!(ui.agent_skill_notice.as_ref().is_some_and(|(_, err)| !*err));

    // Skill 卸载失败：保持实际状态并设置错误提示。
    ui.agent_skill_busy = true;
    ui.action_tx
        .send(SettingsActionResult::AgentSkillToggled {
            installed: true,
            result: Err("permission denied".to_owned()),
        })
        .expect("send skill uninstall err");
    assert!(ui.poll_action());
    assert!(!ui.agent_skill_busy);
    assert!(ui.agent_skill_installed);
    assert!(ui.agent_skill_notice.as_ref().is_some_and(|(_, err)| *err));

    // 无消息时返回 false。
    assert!(!ui.poll_action());
}

#[test]
fn custom_agent_acp_command_parsing_safety_and_tui_launch() {
    use super::prefs::{CustomAgentConfig, parse_custom_agent_acp_command};

    assert_eq!(
        parse_custom_agent_acp_command(
            "kiro-cli",
            "Commands:\n  \x1b[32macp\x1b[0m  Start ACP server\n  chat  Start chat\n",
        ),
        Some("kiro-cli acp".to_owned())
    );
    assert_eq!(
        parse_custom_agent_acp_command(
            "qwen",
            "Options:\n  --acp  Run in Agent Client Protocol stdio mode\n",
        ),
        Some("qwen --acp".to_owned())
    );
    assert_eq!(
        parse_custom_agent_acp_command(
            "goose",
            "Options:\n  --experimental-acp  Start experimental ACP mode\n",
        ),
        Some("goose --experimental-acp".to_owned())
    );
    // 独立子命令优先于标志
    assert_eq!(
        parse_custom_agent_acp_command("demo", "  --acp  flag\n  acp  subcommand\n"),
        Some("demo acp".to_owned())
    );
    // 普通帮助文案或编辑器不应误命中
    assert_eq!(
        parse_custom_agent_acp_command("vim", "Usage: vim [options] [file]\n  -r  Recovery mode\n"),
        None
    );

    assert!(CustomAgentConfig::is_safe_acp_command("kiro-cli acp"));
    assert!(CustomAgentConfig::is_safe_acp_command("qwen --acp"));
    for unsafe_cmd in [
        "",
        "kiro-cli acp; rm -rf /",
        "kiro-cli acp | cat",
        "node acp.js",
        "python3 -m acp",
        "$(evil) acp",
        "kiro-cli acp\nwhoami",
    ] {
        assert!(
            !CustomAgentConfig::is_safe_acp_command(unsafe_cmd),
            "expected `{unsafe_cmd}` to be rejected"
        );
    }

    let acp_agent = CustomAgentConfig {
        name: "My Kiro".to_owned(),
        command: "kiro-cli".to_owned(),
        acp_command: "kiro-cli acp".to_owned(),
        inline_args: "-p".to_owned(),
        continue_args: String::new(),
    };
    let (_, acp_args) =
        crate::agent::resolve_custom_agent_tui_shell(&acp_agent, Some("/bin/zsh"));
    assert!(acp_args[1].contains("acp-tty"));
    assert!(acp_args[1].contains("--app 'kiro-cli'"));
    assert!(acp_args[1].contains("--cmd kiro-cli 'acp'"));
    // 行内 `?` 仍只走原生命令行
    assert_eq!(
        acp_agent.render_inline_command("hello", false),
        "kiro-cli -p 'hello'"
    );

    let cli_agent = CustomAgentConfig {
        acp_command: String::new(),
        ..acp_agent
    };
    let (_, cli_args) =
        crate::agent::resolve_custom_agent_tui_shell(&cli_agent, Some("/bin/zsh"));
    assert_eq!(cli_args[1], "exec kiro-cli");
}

#[test]
fn agent_auto_detect_mode_defaults_roundtrips_and_resets() {
    use super::actions::{apply_hit, is_changed};
    use super::{AgentAutoDetectMode, Hit, HitEffect, SettingsUi};

    let def = TincPrefs::default();
    assert_eq!(def.agent_auto_detect, AgentAutoDetectMode::Osc7501);
    assert!(!def.to_json_string().contains("agentAutoDetect"));
    assert!(!is_changed(&winc_config::Config::default(), &def, SettingKey::AgentAutoDetect));
    assert_eq!(SettingKey::AgentAutoDetect.spec().page, Page::Agent);

    assert_eq!(AgentAutoDetectMode::parse("off"), AgentAutoDetectMode::Off);
    assert_eq!(AgentAutoDetectMode::parse("OFF"), AgentAutoDetectMode::Off);
    assert_eq!(AgentAutoDetectMode::parse("osc7501"), AgentAutoDetectMode::Osc7501);
    assert_eq!(AgentAutoDetectMode::parse("acp"), AgentAutoDetectMode::AcpProxy);
    assert_eq!(AgentAutoDetectMode::parse("acp-proxy"), AgentAutoDetectMode::AcpProxy);
    assert_eq!(AgentAutoDetectMode::parse("all"), AgentAutoDetectMode::AcpProxy);
    assert_eq!(AgentAutoDetectMode::parse("unknown"), AgentAutoDetectMode::Osc7501);

    let mut cfg = winc_config::Config::default();
    let mut prefs = TincPrefs::default();
    let mut ui = SettingsUi::default();
    let themes = crate::theme::Themes::built_in();

    assert_eq!(
        apply_hit(
            &mut ui,
            Hit::AgentAutoDetect(AgentAutoDetectMode::Osc7501),
            &mut cfg,
            &mut prefs,
            &themes,
        ),
        HitEffect::None
    );
    assert_eq!(
        apply_hit(
            &mut ui,
            Hit::AgentAutoDetect(AgentAutoDetectMode::AcpProxy),
            &mut cfg,
            &mut prefs,
            &themes,
        ),
        HitEffect::PrefsChanged
    );
    assert_eq!(prefs.agent_auto_detect, AgentAutoDetectMode::AcpProxy);
    assert!(is_changed(&cfg, &prefs, SettingKey::AgentAutoDetect));

    let json = prefs.to_json_string();
    assert!(json.contains("\"agentAutoDetect\": \"acp\""));
    assert_eq!(
        TincPrefs::from_json_str(&json).agent_auto_detect,
        AgentAutoDetectMode::AcpProxy
    );
    assert_eq!(
        TincPrefs::from_json_str(r#"{"agent_auto_detect":"off"}"#).agent_auto_detect,
        AgentAutoDetectMode::Osc7501
    );

    assert_eq!(
        apply_hit(
            &mut ui,
            Hit::Reset(SettingKey::AgentAutoDetect),
            &mut cfg,
            &mut prefs,
            &themes,
        ),
        HitEffect::PrefsChanged
    );
    assert_eq!(prefs.agent_auto_detect, AgentAutoDetectMode::Osc7501);
}

#[test]
fn legacy_smooth_scroll_output_field_is_ignored_on_parse() {
    let parsed = TincPrefs::from_json_str(r#"{"smoothScrollOutput": false, "terminalPadding": 12}"#);
    assert_eq!(parsed.terminal_padding, 12);
    assert!(!parsed.to_json_string().contains("smoothScrollOutput"));
}

#[test]
fn custom_agent_help_flags_parse_rpi() {
    use super::prefs::parse_custom_agent_help_flags;

    let rpi_help = "\
Options:
  --print, -p                    Non-interactive: process prompt(s) and exit
  --continue, -c                 Continue the most recent session
";
    assert_eq!(
        parse_custom_agent_help_flags(rpi_help),
        ("-p".to_owned(), "--continue".to_owned())
    );
}

#[test]
fn terminal_theme_application_priority_and_font_features_settings_roundtrip() {
    use super::{
        apply_hit, apply_setting_choice, is_changed, setting_choice_label, Hit, HitEffect,
        SettingsTextField,
    };
    // 固定界面语言，避免单元测试受运行机系统语言/外部配置影响。
    crate::i18n::apply_choice(Some(&winc_i18n::LocaleChoice::Fixed(
        winc_i18n::Locale::ZhCn,
    )));
    let mut ui = SettingsUi::default();
    ui.open = true;
    let mut cfg = winc_config::Config::default();
    let mut prefs = TincPrefs::default();
    let themes = crate::theme::Themes::built_in();

    assert_eq!(
        apply_setting_choice(SettingKey::TerminalTheme, 2, &mut cfg, &mut prefs),
        HitEffect::ConfigChanged
    );
    assert_eq!(cfg.terminal_theme, Some(winc_config::ThemeChoice::Dark));
    assert!(is_changed(&cfg, &prefs, SettingKey::TerminalTheme));
    assert_eq!(
        setting_choice_label(
            SettingKey::TerminalTheme,
            &cfg,
            &prefs
        ),
        "深色"
    );
    assert_eq!(
        apply_hit(
            &mut ui,
            Hit::Reset(SettingKey::TerminalTheme),
            &mut cfg,
            &mut prefs,
            &themes,
        ),
        HitEffect::ConfigChanged
    );
    assert_eq!(cfg.terminal_theme, None);
    assert!(!is_changed(&cfg, &prefs, SettingKey::TerminalTheme));

    assert_eq!(
        apply_hit(
            &mut ui,
            Hit::TerminalApplicationPriority,
            &mut cfg,
            &mut prefs,
            &themes,
        ),
        HitEffect::ConfigChanged
    );
    assert_eq!(cfg.terminal_application_priority, Some(true));
    assert!(SettingKey::TerminalApplicationPriority.switch_on(&cfg, &prefs));
    assert!(Hit::TerminalApplicationPriority.is_switch());
    assert_eq!(
        apply_hit(
            &mut ui,
            Hit::Reset(SettingKey::TerminalApplicationPriority),
            &mut cfg,
            &mut prefs,
            &themes,
        ),
        HitEffect::ConfigChanged
    );
    assert_eq!(cfg.terminal_application_priority, None);
    assert!(!SettingKey::TerminalApplicationPriority.switch_on(&cfg, &prefs));

    assert_eq!(
        apply_hit(
            &mut ui,
            Hit::TerminalFontFeaturesInput,
            &mut cfg,
            &mut prefs,
            &themes,
        ),
        HitEffect::FocusField(SettingsTextField::TerminalFontFeatures)
    );
    cfg.terminal_font_features = Some("ss01, -calt".to_owned());
    assert!(is_changed(&cfg, &prefs, SettingKey::TerminalFontFeatures));
    assert_eq!(
        apply_hit(
            &mut ui,
            Hit::Reset(SettingKey::TerminalFontFeatures),
            &mut cfg,
            &mut prefs,
            &themes,
        ),
        HitEffect::ConfigChanged
    );
    assert_eq!(cfg.terminal_font_features, None);
    assert!(ui.terminal_font_features.text().is_empty());
}
