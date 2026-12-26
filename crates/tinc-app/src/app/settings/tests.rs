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
            .into_iter()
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
        assert_eq!(SettingKey::DefaultAgent.spec().page, Page::Agent);
    }
}

#[test]
fn prefs_roundtrips_inline_agent_fields() {
    use crate::agent::{AgentKind, AgentPermissionMode};

    let mut prefs = TincPrefs::default();
    assert!(prefs.inline_agent_enabled);
    assert_eq!(prefs.default_agent, None);
    assert_eq!(prefs.inline_agent_permission, AgentPermissionMode::Safe);
    assert!(prefs.inline_agent_extra_args.is_empty());
    assert!(prefs.inline_agent_attach_error_context);
    assert!(prefs.session_history);

    prefs.inline_agent_enabled = false;
    prefs.default_agent = Some(AgentKind::Agy);
    prefs.inline_agent_permission = AgentPermissionMode::AllowAll;
    prefs.inline_agent_extra_args = "--model gemini-2.5".to_owned();
    prefs.inline_agent_attach_error_context = false;
    prefs.session_history = false;

    let json = prefs.to_json_string();
    assert!(json.contains("\"inlineAgentEnabled\": false"));
    assert!(json.contains("\"defaultAgent\": \"agy\""));
    assert!(!json.contains("\"inlineAgentSplit\""));
    assert!(json.contains("\"inlineAgentPermissionMode\": \"allow_all\""));
    assert!(json.contains("\"inlineAgentExtraArgs\": \"--model gemini-2.5\""));
    assert!(json.contains("\"inlineAgentAttachErrorContext\": false"));
    assert!(json.contains("\"sessionHistory\": false"));

    let parsed = TincPrefs::from_json_str(&json);
    assert_eq!(parsed, prefs);

    // 兼容旧配置里可能写入的 "gemini" 别名、"inlineAgentAllowWrite" 与已移除的 "inlineAgentSplit"
    let legacy = TincPrefs::from_json_str(
        r#"{ "defaultAgent": "gemini", "inlineAgentSplit": true, "inlineAgentAllowWrite": true, "sessionHistory": "off" }"#,
    );
    assert_eq!(legacy.default_agent, Some(AgentKind::Agy));
    assert!(!legacy.session_history);
    assert_eq!(
        legacy.inline_agent_permission,
        AgentPermissionMode::WorkspaceWrite
    );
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

    // 仅在启用声音提醒时，对应的提示音效选项才可用。
    assert!(!super::is_setting_enabled(SettingKey::BellSound, &def));
    assert!(super::is_setting_enabled(SettingKey::AgentNotifySound, &def));
    let mut sound_bell = TincPrefs::default();
    sound_bell.bell_mode = BellMode::Sound;
    sound_bell.agent_notify = super::AgentNotifyMode::System;
    assert!(super::is_setting_enabled(SettingKey::BellSound, &sound_bell));
    assert!(!super::is_setting_enabled(SettingKey::AgentNotifySound, &sound_bell));
    sound_bell.bell_mode = BellMode::Both;
    assert!(super::is_setting_enabled(SettingKey::BellSound, &sound_bell));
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
fn window_vibrancy_mode_roundtrips_and_supports_legacy_fields() {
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

    // 兼容旧版 bool windowVibrancy 与 windowVibrancyScope 字段
    assert_eq!(
        TincPrefs::from_json_str(r#"{ "windowVibrancy": false }"#).window_vibrancy,
        WindowVibrancyMode::Off
    );
    assert_eq!(
        TincPrefs::from_json_str(r#"{ "windowVibrancy": true }"#).window_vibrancy,
        WindowVibrancyMode::Chrome
    );
    assert_eq!(
        TincPrefs::from_json_str(
            r#"{ "windowVibrancy": true, "windowVibrancyScope": "whole" }"#
        )
        .window_vibrancy,
        WindowVibrancyMode::Whole
    );
}

#[test]
fn prefs_roundtrips_hc_guide_and_quick_terminal_fields() {
    let mut prefs = TincPrefs::default();
    assert!(!prefs.hc_guide_dismissed);
    assert_eq!(prefs.quick_terminal_position, QuickTerminalPosition::Top);
    assert_eq!(prefs.quick_terminal_width, 100);
    assert!(prefs.quick_terminal_animate);

    prefs.hc_guide_dismissed = true;
    prefs.quick_terminal_position = QuickTerminalPosition::Right;
    prefs.quick_terminal_width = 55;
    prefs.quick_terminal_animate = false;

    let json = prefs.to_json_string();
    assert!(json.contains("\"hcGuideDismissed\": true"));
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
fn merge_tinc_section_preserves_other_sections_comments_and_roundtrips_with_winc_config() {
    use super::prefs::merge_tinc_section;

    let base = "{\n  // 用户注释\n  \"appearance\": {\n    \"theme\": \"dark\"\n  }\n}\n";
    let mut prefs = TincPrefs::default();
    // 全默认且无 tinc 节时无需改写
    assert_eq!(merge_tinc_section(base, &prefs), None);

    // 插入 tinc 节：保留注释与 appearance 节
    prefs.window_opacity = 85;
    prefs
        .shortcuts
        .insert("tab.new".to_owned(), "Opt+Cmd+T".to_owned());
    let inserted = merge_tinc_section(base, &prefs).expect("should insert tinc section");
    assert!(inserted.contains("// 用户注释"));
    assert!(inserted.contains("\"appearance\""));
    assert!(inserted.contains("\"tinc\": {"));
    assert_eq!(TincPrefs::from_config_json_str(&inserted), prefs);

    // 原地更新 tinc 节
    prefs.window_opacity = 90;
    let updated = merge_tinc_section(&inserted, &prefs).expect("should update tinc section");
    assert!(updated.contains("// 用户注释"));
    assert!(updated.contains("\"windowOpacity\": 90"));
    assert_eq!(TincPrefs::from_config_json_str(&updated), prefs);

    // 恢复全默认时自动移除 tinc 节，剩余 JSON 合法且保留原节与注释
    let removed = merge_tinc_section(&updated, &TincPrefs::default())
        .expect("should remove tinc section");
    assert!(removed.contains("// 用户注释"));
    assert!(removed.contains("\"appearance\""));
    assert!(!removed.contains("\"tinc\""));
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
    let (reloaded_cfg, _) = winc_config::Config::parse(&final_text);
    assert_eq!(reloaded_cfg.ui_zoom, Some(110));
    assert_eq!(reloaded_cfg.terminal_size, Some(15.0));

    // 1. 损坏的 JSONC 文件不会被静默清空或覆写
    let broken = "{\n  \"appearance\": { \"theme\": \"dark\" \n";
    assert_eq!(merge_tinc_section(broken, &prefs), None);
    assert_eq!(merge_tinc_section(broken, &TincPrefs::default()), None);

    // 2. 空对象内的注释在插入 tinc 节时完整保留
    let comment_only = "{\n  // 仅含注释\n}\n";
    let with_tinc = merge_tinc_section(comment_only, &prefs).expect("should insert");
    assert!(with_tinc.contains("// 仅含注释"));
    assert_eq!(TincPrefs::from_config_json_str(&with_tinc), prefs);

    // 3. hc 子节与 prefs 交替写入 config.json 互不覆盖，恢复全默认时自动移除
    let mut hc = crate::app::hc::HcConfig {
        backend: crate::app::hc::TerminalBackend::HerdrCore,
        local_keep_alive: crate::app::hc::LocalKeepAlive::All,
        hc_path: Some("/opt/bin/hc".to_owned()),
        env: vec!["TOKEN=secret".to_owned()],
    };
    hc.save_to_config(&cfg_path).unwrap();
    let after_hc = std::fs::read_to_string(&cfg_path).unwrap();
    assert_eq!(TincPrefs::from_config_json_str(&after_hc), prefs);
    assert_eq!(crate::app::hc::HcConfig::from_config_json_str(&after_hc), hc);
    // 含 hc.env 时自动以 0600 私有权限落盘，后续 prefs.save_to_config 也保持 0600 不降级
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&cfg_path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }
    prefs.window_opacity = 80;
    prefs.save_to_config(&cfg_path).unwrap();
    let after_prefs = std::fs::read_to_string(&cfg_path).unwrap();
    assert_eq!(TincPrefs::from_config_json_str(&after_prefs), prefs);
    assert_eq!(crate::app::hc::HcConfig::from_config_json_str(&after_prefs), hc);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&cfg_path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }
    // 两者都恢复默认后，tinc 节整体移除
    hc = crate::app::hc::HcConfig::default();
    hc.save_to_config(&cfg_path).unwrap();
    TincPrefs::default().save_to_config(&cfg_path).unwrap();
    let after_reset = std::fs::read_to_string(&cfg_path).unwrap();
    assert!(!after_reset.contains("\"tinc\""));
    assert_eq!(
        crate::app::hc::HcConfig::from_config_json_str(&after_reset),
        crate::app::hc::HcConfig::default()
    );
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
fn local_keep_alive_and_herdr_backend_hit_reset_and_prune() {
    use super::{Hit, HitEffect, SettingKey, SettingsUi, apply_hit, is_changed};
    use crate::app::hc::{HcConfig, LocalKeepAlive, TerminalBackend};
    use crate::app::settings::TincPrefs;

    let mut ui = SettingsUi::default();
    let mut cfg = winc_config::Config::default();
    let mut hc = HcConfig::default();
    let mut prefs = TincPrefs::default();
    let themes = crate::theme::Themes::built_in();

    assert_eq!(hc.local_keep_alive, LocalKeepAlive::BusyOnly);
    assert_eq!(hc.backend, TerminalBackend::Local);
    assert!(!is_changed(&cfg, &hc, &prefs, SettingKey::LocalKeepAlive));
    assert!(!is_changed(&cfg, &hc, &prefs, SettingKey::TerminalBackend));
    assert_eq!(
        apply_hit(
            &mut ui,
            Hit::LocalKeepAlive(LocalKeepAlive::BusyOnly),
            &mut cfg,
            &mut hc,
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
            &mut hc,
            &mut prefs,
            &themes,
        ),
        HitEffect::HcConfigChanged
    );
    assert_eq!(hc.local_keep_alive, LocalKeepAlive::Off);
    assert!(is_changed(&cfg, &hc, &prefs, SettingKey::LocalKeepAlive));

    // 切换 `herdr-core` 开关与 `local_keep_alive` 正交，不丢失原保活模式。
    assert_eq!(
        apply_hit(
            &mut ui,
            Hit::TerminalBackend,
            &mut cfg,
            &mut hc,
            &mut prefs,
            &themes,
        ),
        HitEffect::HcConfigChanged
    );
    assert_eq!(hc.backend, TerminalBackend::HerdrCore);
    assert_eq!(hc.local_keep_alive, LocalKeepAlive::Off);
    assert!(is_changed(&cfg, &hc, &prefs, SettingKey::TerminalBackend));

    assert_eq!(
        apply_hit(
            &mut ui,
            Hit::LocalKeepAlive(LocalKeepAlive::All),
            &mut cfg,
            &mut hc,
            &mut prefs,
            &themes,
        ),
        HitEffect::HcConfigChanged
    );
    assert_eq!(hc.local_keep_alive, LocalKeepAlive::All);

    assert_eq!(
        apply_hit(
            &mut ui,
            Hit::Reset(SettingKey::LocalKeepAlive),
            &mut cfg,
            &mut hc,
            &mut prefs,
            &themes,
        ),
        HitEffect::HcConfigChanged
    );
    assert_eq!(hc.local_keep_alive, LocalKeepAlive::BusyOnly);
    assert_eq!(hc.backend, TerminalBackend::HerdrCore);

    assert_eq!(
        apply_hit(
            &mut ui,
            Hit::Reset(SettingKey::TerminalBackend),
            &mut cfg,
            &mut hc,
            &mut prefs,
            &themes,
        ),
        HitEffect::HcConfigChanged
    );
    assert_eq!(hc.backend, TerminalBackend::Local);

    assert_eq!(
        apply_hit(
            &mut ui,
            Hit::PrunePtyDaemon,
            &mut cfg,
            &mut hc,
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
fn from_config_json_str_with_hc_parses_both_sections_in_single_pass() {
    use crate::app::hc::{LocalKeepAlive, TerminalBackend};

    let raw = r#"{
        // JSONC comment
        "tinc": {
            "bellMode": "sound",
            "bellSound": "Ping",
            "hc": {
                "backend": "hc",
                "localKeepAlive": "all"
            }
        }
    }"#;
    let (prefs, hc) = TincPrefs::from_config_json_str_with_hc(raw);
    assert_eq!(prefs.bell_mode, BellMode::Sound);
    assert_eq!(prefs.bell_sound, "Ping");
    assert_eq!(hc.backend, TerminalBackend::HerdrCore);
    assert_eq!(hc.local_keep_alive, LocalKeepAlive::All);

    // 缺失或非法内容时回退默认值
    let (empty_prefs, empty_hc) = TincPrefs::from_config_json_str_with_hc("");
    assert_eq!(empty_prefs, TincPrefs::default());
    assert_eq!(empty_hc, crate::app::hc::HcConfig::default());
}

#[test]
fn settings_cursor_icon_keeps_default_on_row_and_text_on_inputs() {
    use crate::app::mouse::settings_cursor_icon;
    use winit::window::CursorIcon;

    assert_eq!(
        settings_cursor_icon(Some(super::Hit::Row(SettingKey::BellMode))),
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
        settings_cursor_icon(Some(super::Hit::HcPathInput)),
        CursorIcon::Text
    );
    assert_eq!(
        settings_cursor_icon(Some(super::Hit::AgentExtraArgsInput)),
        CursorIcon::Text
    );
    assert_eq!(
        settings_cursor_icon(Some(super::Hit::Close)),
        CursorIcon::Pointer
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
fn hovered_setting_controls_map_to_their_setting_keys() {
    assert_eq!(
        super::setting_key_for_hit(super::Hit::CursorBlinking),
        Some(SettingKey::CursorBlinking)
    );
    assert_eq!(
        super::setting_key_for_hit(super::Hit::ThemeMode(crate::app::settings::ThemeChoice::Auto)),
        Some(SettingKey::ThemeMode)
    );
    assert_eq!(
        super::setting_key_for_hit(super::Hit::Reset(SettingKey::Scrollback)),
        Some(SettingKey::Scrollback)
    );
    assert_eq!(super::setting_key_for_hit(super::Hit::RefreshAgents), None);
}

#[test]
fn custom_agent_probe_binary_filter_and_inline_command_quoting() {
    use super::prefs::CustomAgentConfig;

    let ok_cli = CustomAgentConfig {
        name: "Forge".to_owned(),
        command: "/usr/local/bin/forge-cli".to_owned(),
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
    assert!(!def.to_json_string().contains("custom_agents"));

    let mut prefs = TincPrefs::default();
    prefs.custom_agents.push(CustomAgentConfig {
        name: "Forge".to_owned(),
        command: "forge".to_owned(),
        inline_args: "-p".to_owned(),
        continue_args: "--continue".to_owned(),
    });
    prefs.custom_agents.push(CustomAgentConfig {
        name: "Kimi".to_owned(),
        command: "kimi".to_owned(),
        inline_args: String::new(),
        continue_args: String::new(),
    });
    let json = prefs.to_json_string();
    assert!(json.contains("\"custom_agents\""));
    assert!(json.contains("\"inline_args\""));
    assert!(json.contains("\"continue_args\""));
    let parsed = TincPrefs::from_json_str(&json);
    assert_eq!(parsed.custom_agents, prefs.custom_agents);

    // 忽略大小写去重与上限 16 条校验
    let mut many = TincPrefs::default();
    for i in 0..(MAX_CUSTOM_AGENTS + 4) {
        many.custom_agents.push(CustomAgentConfig {
            name: format!("Agent{i}"),
            command: format!("agent-{i}"),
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

    // 不存在或运行失败的命令应返回 None
    assert!(probe_discovered_agent_cli("definitely-nonexistent-agent-bin-xyz").is_none());
    #[cfg(unix)]
    assert!(probe_discovered_agent_cli("/usr/bin/false").is_none());
}

#[test]
fn unrelated_settings_action_results_do_not_report_or_mark_agents_probed() {
    use super::SettingsActionResult;
    use crate::agent::{AgentKind, AgentStatus};
    use crate::app::ProbeState;
    use crate::app::helper::apply_agents_action_update;

    fn status() -> AgentStatus {
        AgentStatus {
            skill_installed: true,
            hooks_installed: true,
            supports_hooks: true,
        }
    }

    let installed = vec![(AgentKind::Claude, status())];
    let mut ui = SettingsUi::default();
    ui.installed_agents = installed.clone();
    let mut probes = ProbeState::default();

    // 清理后台会话成功：只更新 prune 提示与重绘，不清空 Agent 列表、不标记探测完成。
    ui.pty_daemon_pruning = true;
    ui.action_tx
        .send(SettingsActionResult::PtyDaemonPruned { result: Ok(None) })
        .expect("send prune result");
    let update = ui.poll_action();
    assert!(update.changed);
    assert!(!update.agents_updated);
    assert!(!probes.agents_probed);
    assert!(!apply_agents_action_update(
        update,
        &mut probes,
        &ui.installed_agents,
    ));
    assert!(!probes.agents_probed);
    assert_eq!(probes.installed_agents_mask, 0);
    assert!(!ui.pty_daemon_pruning);
    assert!(ui.pty_daemon_notice.is_some());
    assert_eq!(ui.installed_agents, installed);

    // 清理后台会话失败：同样只走错误提示，不能把已安装 Agent 视为已刷新。
    ui.pty_daemon_pruning = true;
    ui.action_tx
        .send(SettingsActionResult::PtyDaemonPruned {
            result: Err("daemon busy".to_owned()),
        })
        .expect("send prune error");
    let update = ui.poll_action();
    assert!(update.changed);
    assert!(!update.agents_updated);
    assert!(!apply_agents_action_update(
        update,
        &mut probes,
        &ui.installed_agents,
    ));
    assert!(!probes.agents_probed);
    assert!(!ui.pty_daemon_pruning);
    assert!(ui.pty_daemon_notice.as_ref().is_some_and(|(_, err)| *err));
    assert_eq!(ui.installed_agents, installed);

    // macOS 切换默认终端：普通 UI 变化，不代表 Agent 探测完成。
    #[cfg(target_os = "macos")]
    {
        ui.toggling_default_terminal = true;
        ui.action_tx
            .send(SettingsActionResult::DefaultTerminalToggled(true))
            .expect("send default terminal result");
        let update = ui.poll_action();
        assert!(update.changed);
        assert!(!update.agents_updated);
        assert!(!apply_agents_action_update(
            update,
            &mut probes,
            &ui.installed_agents,
        ));
        assert!(!probes.agents_probed);
        assert!(!ui.toggling_default_terminal);
        assert!(ui.default_terminal);
        assert_eq!(ui.installed_agents, installed);
    }

    // Agent 安装失败：即使后台带回空快照，也不能清空现有列表或标记探测完成。
    ui.installing_agents.insert(AgentKind::Codex);
    ui.action_tx
        .send(SettingsActionResult::AgentInstalled {
            kind: AgentKind::Codex,
            result: Err("hook write failed".to_owned()),
            installed_agents: Vec::new(),
        })
        .expect("send failed agent install");
    let update = ui.poll_action();
    assert!(update.changed);
    assert!(!update.agents_updated);
    assert!(!apply_agents_action_update(
        update,
        &mut probes,
        &ui.installed_agents,
    ));
    assert!(!probes.agents_probed);
    assert_eq!(ui.installed_agents, installed);
    assert!(!ui.installing_agents.contains(&AgentKind::Codex));
    assert!(ui.agent_notice.as_ref().is_some_and(|(_, _, err)| *err));
}

#[test]
fn successful_agent_install_reports_agents_updated_and_marks_probe_state() {
    use super::SettingsActionResult;
    use crate::agent::{AgentKind, AgentStatus};
    use crate::app::ProbeState;
    use crate::app::helper::apply_agents_action_update;

    fn status() -> AgentStatus {
        AgentStatus {
            skill_installed: true,
            hooks_installed: true,
            supports_hooks: true,
        }
    }

    let refreshed = vec![
        (AgentKind::Claude, status()),
        (AgentKind::Codex, AgentStatus::default()),
    ];
    let mut ui = SettingsUi::default();
    ui.installing_agents.insert(AgentKind::Codex);
    let mut probes = ProbeState::default();
    probes.agents_probe_started_at = Some(Instant::now());

    ui.action_tx
        .send(SettingsActionResult::AgentInstalled {
            kind: AgentKind::Codex,
            result: Ok(()),
            installed_agents: refreshed.clone(),
        })
        .expect("send successful agent install");
    let update = ui.poll_action();
    assert!(update.changed);
    assert!(update.agents_updated);
    assert_eq!(ui.installed_agents, refreshed);
    assert!(!ui.installing_agents.contains(&AgentKind::Codex));
    assert!(ui.agent_notice.as_ref().is_some_and(|(_, _, err)| !*err));
    assert!(apply_agents_action_update(
        update,
        &mut probes,
        &ui.installed_agents,
    ));
    assert!(probes.agents_probed);
    assert!(probes.agents_probe_started_at.is_none());
    assert_eq!(
        probes.installed_agents_mask,
        crate::agent::installed_agents_mask(&refreshed)
    );
}
