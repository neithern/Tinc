//! `app/shortcuts.rs` 内联测试模块，按模块治理要求独立成文件。

use super::*;

#[test]
fn key_chord_is_compact_four_bytes() {
    assert_eq!(std::mem::size_of::<KeySpec>(), 2);
    assert_eq!(std::mem::size_of::<KeyChord>(), 4);
}

#[test]
fn action_ids_are_unique_and_roundtrip() {
    let mut seen = std::collections::HashSet::new();
    for (i, action) in ShortcutAction::ALL.into_iter().enumerate() {
        assert_eq!(action.index(), i);
        assert!(
            seen.insert(action.id()),
            "duplicate shortcut action id: {}",
            action.id()
        );
        assert_eq!(ShortcutAction::from_id(action.id()), Some(action));
    }
    assert_eq!(seen.len(), ShortcutAction::COUNT);
}

#[test]
fn chord_parse_and_format_roundtrip_with_aliases_and_shift_symbols() {
    let cases = [
        ("Cmd+Shift+D", "Shift+Cmd+D", "⇧⌘D"),
        ("Super+Shift+d", "Shift+Cmd+D", "⇧⌘D"),
        ("Ctrl+`", "Ctrl+`", "⌃`"),
        ("Control+Grave", "Ctrl+`", "⌃`"),
        ("Opt+Space", "Opt+Space", "⌥Space"),
        ("Alt+Option+ArrowLeft", "Opt+ArrowLeft", "⌥←"),
        ("Cmd+Return", "Cmd+Enter", "⌘↩"),
        ("Cmd++", "Cmd+=", "⌘="),
        ("Cmd+Shift++", "Shift+Cmd+=", "⇧⌘="),
        ("Cmd+Shift+{", "Shift+Cmd+[", "⇧⌘["),
        ("Ctrl+Opt+Shift+Cmd+F12", "Ctrl+Opt+Shift+Cmd+F12", "⌃⌥⇧⌘F12"),
    ];
    for (input, expected_canonical, expected_mac_display) in cases {
        let chord = KeyChord::parse(input).unwrap_or_else(|| panic!("failed to parse {input}"));
        let canonical = chord.to_canonical_string();
        assert_eq!(canonical, expected_canonical, "canonical mismatch for {input}");
        assert_eq!(KeyChord::parse(&canonical), Some(chord));
        assert_eq!(chord.format_display(true), expected_mac_display);
    }
    assert_eq!(KeyChord::parse(""), None);
    assert_eq!(KeyChord::parse("   "), None);
    assert_eq!(KeyChord::parse("UnknownMod+A"), None);
}

#[test]
fn default_mac_map_has_no_duplicate_in_app_chords_and_zoom_in_compat() {
    let prefs = TincPrefs::default();
    let map = ShortcutMap::from_prefs_for(&prefs, true);

    // 验证默认 macOS 映射中不存在非全局键冲突
    for w in map.by_chord.windows(2) {
        assert_ne!(
            w[0].0, w[1].0,
            "duplicate default chord {:?} for {:?} and {:?}",
            w[0].0, w[0].1, w[1].1
        );
    }

    // `Cmd+=` 与 `Cmd+Shift+=`（美式 `+`）均应命中 ZoomIn
    let cmd_eq = KeyChord::new(ModMask::SUPER, KeySpec::Char(b'='));
    let cmd_plus = KeyChord::new(ModMask::SUPER.union(ModMask::SHIFT), KeySpec::Char(b'='));
    assert_eq!(
        map.lookup(cmd_eq, ShortcutScope::Terminal),
        Some(ShortcutAction::ZoomIn)
    );
    assert_eq!(
        map.lookup(cmd_plus, ShortcutScope::Terminal),
        Some(ShortcutAction::ZoomIn)
    );
    assert_eq!(
        map.lookup(cmd_plus, ShortcutScope::Window),
        Some(ShortcutAction::ZoomIn)
    );

    // 设置窗作用域不应命中终端专属快捷键（如 NewTab），但应命中 OpenSettings
    let cmd_t = KeyChord::new(ModMask::SUPER, KeySpec::Char(b't'));
    let cmd_comma = KeyChord::new(ModMask::SUPER, KeySpec::Char(b','));
    assert_eq!(map.lookup(cmd_t, ShortcutScope::Window), None);
    assert_eq!(
        map.lookup(cmd_t, ShortcutScope::Terminal),
        Some(ShortcutAction::NewTab)
    );
    assert_eq!(
        map.lookup(cmd_comma, ShortcutScope::Window),
        Some(ShortcutAction::OpenSettings)
    );
}

#[test]
fn sparse_overrides_and_legacy_quick_hotkey_migration() {
    let mut prefs = TincPrefs::default();
    prefs.quick_terminal_hotkey = QuickTerminalHotkey::OptionSpace;
    let map = ShortcutMap::from_prefs_for(&prefs, true);
    assert_eq!(
        map.chord(ShortcutAction::ToggleQuickTerminal),
        Some(KeyChord::new(ModMask::ALT, KeySpec::Space))
    );

    // `shortcuts` 中显式指定 `quickTerminal.toggle` 覆盖旧枚举
    prefs
        .shortcuts
        .insert("quickTerminal.toggle".to_owned(), "Ctrl+Opt+Space".to_owned());
    prefs
        .shortcuts
        .insert("tab.new".to_owned(), "Opt+Cmd+T".to_owned());
    prefs
        .shortcuts
        .insert("pane.splitDown".to_owned(), String::new());
    let map2 = ShortcutMap::from_prefs_for(&prefs, true);
    assert_eq!(
        map2.chord(ShortcutAction::ToggleQuickTerminal),
        Some(KeyChord::new(
            ModMask::CTRL.union(ModMask::ALT),
            KeySpec::Space
        ))
    );
    assert_eq!(
        map2.chord(ShortcutAction::NewTab),
        Some(KeyChord::new(
            ModMask::ALT.union(ModMask::SUPER),
            KeySpec::Char(b't')
        ))
    );
    assert_eq!(map2.chord(ShortcutAction::SplitDown), None);

    let sparse = map2.to_sparse_overrides(true);
    assert_eq!(sparse.len(), 3);
    assert_eq!(sparse.get("tab.new").map(String::as_str), Some("Opt+Cmd+T"));
    assert_eq!(sparse.get("pane.splitDown").map(String::as_str), Some(""));
    assert_eq!(
        sparse.get("quickTerminal.toggle").map(String::as_str),
        Some("Ctrl+Opt+Space")
    );
}

#[test]
fn validate_binding_catches_forbidden_conflicts_and_warnings() {
    let map = ShortcutMap::from_prefs_for(&TincPrefs::default(), true);

    // 裸字符 / 纯 Shift 字符 / 无修饰编辑键 -> Forbidden
    assert_eq!(
        validate_binding(
            &map,
            ShortcutAction::NewTab,
            KeyChord::new(ModMask::NONE, KeySpec::Char(b'a')),
            OptionAsMeta::Left
        ),
        BindingCheck::Forbidden(BindingForbiddenReason::BareCharacter)
    );
    assert_eq!(
        validate_binding(
            &map,
            ShortcutAction::NewTab,
            KeyChord::new(ModMask::SHIFT, KeySpec::Char(b'a')),
            OptionAsMeta::Left
        ),
        BindingCheck::Forbidden(BindingForbiddenReason::ShiftOnlyCharacter)
    );
    assert_eq!(
        validate_binding(
            &map,
            ShortcutAction::NewTab,
            KeyChord::new(ModMask::NONE, KeySpec::Enter),
            OptionAsMeta::Left
        ),
        BindingCheck::Forbidden(BindingForbiddenReason::BareEditingKey)
    );
    assert_eq!(
        validate_binding(
            &map,
            ShortcutAction::NewTab,
            KeyChord::new(ModMask::SUPER, KeySpec::Tab),
            OptionAsMeta::Left
        ),
        BindingCheck::Forbidden(BindingForbiddenReason::SystemReserved)
    );
    assert_eq!(
        validate_binding(
            &map,
            ShortcutAction::ToggleQuickTerminal,
            KeyChord::new(ModMask::SHIFT, KeySpec::Space),
            OptionAsMeta::Left
        ),
        BindingCheck::Forbidden(BindingForbiddenReason::GlobalNeedsModifier)
    );

    // 内部冲突：Cmd+W 已被 ClosePane 占用
    assert_eq!(
        validate_binding(
            &map,
            ShortcutAction::NewTab,
            KeyChord::new(ModMask::SUPER, KeySpec::Char(b'w')),
            OptionAsMeta::Left
        ),
        BindingCheck::Conflict(ShortcutAction::ClosePane)
    );
    // 绑回自身当前键不算冲突
    assert_eq!(
        validate_binding(
            &map,
            ShortcutAction::NewTab,
            KeyChord::new(ModMask::SUPER, KeySpec::Char(b't')),
            OptionAsMeta::Left
        ),
        BindingCheck::Ok
    );

    // 终端高危预警：Ctrl+C、Opt+X（option_as_meta 开启）、Cmd+Q
    assert_eq!(
        validate_binding(
            &map,
            ShortcutAction::NewTab,
            KeyChord::new(ModMask::CTRL, KeySpec::Char(b'c')),
            OptionAsMeta::Left
        ),
        BindingCheck::Warning(BindingWarningReason::TerminalCtrlKey)
    );
    assert_eq!(
        validate_binding(
            &map,
            ShortcutAction::NewTab,
            KeyChord::new(ModMask::ALT, KeySpec::Char(b'x')),
            OptionAsMeta::Left
        ),
        BindingCheck::Warning(BindingWarningReason::OptionAsMetaConflict)
    );
    assert_eq!(
        validate_binding(
            &map,
            ShortcutAction::NewTab,
            KeyChord::new(ModMask::ALT, KeySpec::Char(b'x')),
            OptionAsMeta::None
        ),
        BindingCheck::Ok
    );
    assert_eq!(
        validate_binding(
            &map,
            ShortcutAction::NewTab,
            KeyChord::new(ModMask::SUPER, KeySpec::Char(b'q')),
            OptionAsMeta::Left
        ),
        BindingCheck::Warning(BindingWarningReason::SystemAppMenuKey)
    );
}

#[test]
fn open_inline_agent_shortcut_defaults_unbound_and_supports_custom_roundtrip() {
    let mut prefs = TincPrefs::default();
    let def_mac = ShortcutMap::from_prefs_for(&prefs, true);
    let def_other = ShortcutMap::from_prefs_for(&prefs, false);
    assert_eq!(ShortcutAction::OpenInlineAgent.id(), "agent.inlinePrompt");
    assert_eq!(ShortcutAction::OpenInlineAgent.scope(), ShortcutScope::Terminal);
    assert_eq!(ShortcutAction::OpenInlineAgent.menu_cmd(), None);
    assert_eq!(def_mac.chord(ShortcutAction::OpenInlineAgent), None);
    assert_eq!(def_other.chord(ShortcutAction::OpenInlineAgent), None);

    // 自定义绑定 Cmd+/：校验无冲突并可持久化往返
    let cmd_slash = KeyChord::new(ModMask::SUPER, KeySpec::Char(b'/'));
    assert_eq!(
        validate_binding(
            &def_mac,
            ShortcutAction::OpenInlineAgent,
            cmd_slash,
            OptionAsMeta::Left
        ),
        BindingCheck::Ok
    );
    // 与已占用的 Cmd+T 冲突检测正常
    assert_eq!(
        validate_binding(
            &def_mac,
            ShortcutAction::OpenInlineAgent,
            KeyChord::new(ModMask::SUPER, KeySpec::Char(b't')),
            OptionAsMeta::Left
        ),
        BindingCheck::Conflict(ShortcutAction::NewTab)
    );

    let canonical = cmd_slash.to_canonical_string();
    assert_eq!(KeyChord::parse(&canonical), Some(cmd_slash));
    prefs
        .shortcuts
        .insert(ShortcutAction::OpenInlineAgent.id().to_owned(), canonical);
    let custom = ShortcutMap::from_prefs_for(&prefs, true);
    assert_eq!(custom.chord(ShortcutAction::OpenInlineAgent), Some(cmd_slash));
    assert_eq!(
        custom.lookup(cmd_slash, ShortcutScope::Terminal),
        Some(ShortcutAction::OpenInlineAgent)
    );
}

#[test]
fn menu_key_equivalent_respects_appkit_rules_and_special_keys() {
    let mut prefs = TincPrefs::default();
    // 1. 默认绑定：特殊键映射准确
    let def_map = ShortcutMap::from_prefs_for(&prefs, true);
    assert_eq!(
        def_map.menu_key_equivalent(MenuCommand::ToggleZoomPane),
        ("\r", APPKIT_MOD_COMMAND | APPKIT_MOD_SHIFT)
    );
    assert_eq!(
        def_map.menu_key_equivalent(MenuCommand::FocusPaneLeft),
        ("\u{F702}", APPKIT_MOD_COMMAND | APPKIT_MOD_OPTION)
    );
    assert_eq!(
        def_map.menu_key_equivalent(MenuCommand::PrevBlock),
        ("\u{F700}", APPKIT_MOD_COMMAND)
    );
    assert_eq!(
        def_map.menu_key_equivalent(MenuCommand::Cut),
        ("x", APPKIT_MOD_COMMAND)
    );
    // 全局下拉终端热键不挂到顶部菜单加速键
    assert_eq!(
        def_map.menu_key_equivalent(MenuCommand::ToggleQuickTerminal),
        ("", 0)
    );

    // 2. 改绑为纯 Opt、纯功能键 F2 或禁绑 -> 必须返回 ("", 0) 解绑菜单加速键
    prefs
        .shortcuts
        .insert("tab.new".to_owned(), "Opt+T".to_owned());
    prefs
        .shortcuts
        .insert("pane.splitRight".to_owned(), "F2".to_owned());
    prefs
        .shortcuts
        .insert("pane.splitDown".to_owned(), String::new());
    // 改绑为 Ctrl+Opt+N（包含 Ctrl）-> 允许挂到菜单
    prefs
        .shortcuts
        .insert("window.new".to_owned(), "Ctrl+Opt+N".to_owned());

    let custom = ShortcutMap::from_prefs_for(&prefs, true);
    assert_eq!(custom.menu_key_equivalent(MenuCommand::NewTab), ("", 0));
    assert_eq!(custom.menu_key_equivalent(MenuCommand::SplitRight), ("", 0));
    assert_eq!(custom.menu_key_equivalent(MenuCommand::SplitDown), ("", 0));
    assert_eq!(
        custom.menu_key_equivalent(MenuCommand::NewWindow),
        ("n", APPKIT_MOD_CONTROL | APPKIT_MOD_OPTION)
    );
}

#[test]
fn carbon_hotkey_mapping_covers_keys_and_never_mixes_appkit_masks() {
    // 确认 Carbon 掩码与 AppKit 掩码数值完全独立
    assert_ne!(CARBON_CMD_KEY as usize, APPKIT_MOD_COMMAND);
    assert_ne!(CARBON_CONTROL_KEY as usize, APPKIT_MOD_CONTROL);
    assert_ne!(CARBON_OPTION_KEY as usize, APPKIT_MOD_OPTION);
    assert_ne!(CARBON_SHIFT_KEY as usize, APPKIT_MOD_SHIFT);

    // 常见组合键映射校验
    assert_eq!(
        KeyChord::parse("Ctrl+`").unwrap().to_carbon_hotkey(),
        Some((0x32, CARBON_CONTROL_KEY))
    );
    assert_eq!(
        KeyChord::parse("Opt+Space").unwrap().to_carbon_hotkey(),
        Some((0x31, CARBON_OPTION_KEY))
    );
    assert_eq!(
        KeyChord::parse("Cmd+Shift+Enter").unwrap().to_carbon_hotkey(),
        Some((0x24, CARBON_CMD_KEY | CARBON_SHIFT_KEY))
    );
    assert_eq!(
        KeyChord::parse("F12").unwrap().to_carbon_hotkey(),
        Some((0x6F, 0))
    );
    assert_eq!(
        KeyChord::parse("Ctrl+Cmd+ArrowUp").unwrap().to_carbon_hotkey(),
        Some((0x7E, CARBON_CONTROL_KEY | CARBON_CMD_KEY))
    );

    // 裸字符与纯 Shift 字符必须拒绝注册为 Carbon 全局热键
    assert_eq!(
        KeyChord::new(ModMask::NONE, KeySpec::Char(b'a')).to_carbon_hotkey(),
        None
    );
    assert_eq!(
        KeyChord::new(ModMask::SHIFT, KeySpec::Char(b'a')).to_carbon_hotkey(),
        None
    );
    assert_eq!(
        KeyChord::new(ModMask::NONE, KeySpec::Space).to_carbon_hotkey(),
        None
    );
    assert_eq!(
        KeyChord::new(ModMask::SHIFT, KeySpec::Space).to_carbon_hotkey(),
        None
    );
}

#[test]
fn apply_override_and_reset_all_maintain_sparse_diff_and_legacy_sync() {
    let mut prefs = TincPrefs::default();
    let custom_tab = KeyChord::parse("Opt+Cmd+T").unwrap();
    apply_shortcut_override(&mut prefs, ShortcutAction::NewTab, Some(custom_tab), true);
    assert_eq!(prefs.shortcuts.get("tab.new").map(String::as_str), Some("Opt+Cmd+T"));

    // 恢复为默认值时自动从稀疏 map 删除
    apply_shortcut_override(
        &mut prefs,
        ShortcutAction::NewTab,
        ShortcutAction::NewTab.default_chord_for(true),
        true,
    );
    assert!(!prefs.shortcuts.contains_key("tab.new"));

    // 显式禁绑写入 ""
    apply_shortcut_override(&mut prefs, ShortcutAction::SplitDown, None, true);
    assert_eq!(prefs.shortcuts.get("pane.splitDown").map(String::as_str), Some(""));

    // 全局下拉终端热键双向同步旧字段
    apply_shortcut_override(
        &mut prefs,
        ShortcutAction::ToggleQuickTerminal,
        KeyChord::parse("Opt+Space"),
        true,
    );
    assert_eq!(prefs.quick_terminal_hotkey, QuickTerminalHotkey::OptionSpace);
    assert_eq!(
        prefs.shortcuts.get("quickTerminal.toggle").map(String::as_str),
        Some("Opt+Space")
    );

    let map = ShortcutMap::from_prefs_for(&prefs, true);
    assert!(map.has_any_override(true));
    assert!(map.is_customized(ShortcutAction::SplitDown, true));
    assert!(map.is_customized(ShortcutAction::ToggleQuickTerminal, true));

    // 全部恢复默认
    reset_all_shortcuts(&mut prefs);
    assert!(prefs.shortcuts.is_empty());
    assert_eq!(prefs.quick_terminal_hotkey, QuickTerminalHotkey::platform_default());
    let host_macos = cfg!(target_os = "macos");
    assert!(!ShortcutMap::from_prefs_for(&prefs, host_macos).has_any_override(host_macos));
}

#[test]
fn duplicate_custom_shortcuts_disable_later_bindings_deterministically() {
    let mut prefs = TincPrefs::default();
    let shared = "Opt+Cmd+K";
    prefs
        .shortcuts
        .insert(ShortcutAction::NewWindow.id().to_owned(), shared.to_owned());
    prefs
        .shortcuts
        .insert(ShortcutAction::NewTab.id().to_owned(), shared.to_owned());

    let map = ShortcutMap::from_prefs_for(&prefs, true);
    let chord = KeyChord::parse(shared).unwrap();
    // 按动作枚举顺序保留 NewWindow，禁用后接入的同键 NewTab，避免静默歧义。
    assert_eq!(map.chord(ShortcutAction::NewWindow), Some(chord));
    assert_eq!(map.chord(ShortcutAction::NewTab), None);
    assert!(map.label(ShortcutAction::NewTab).is_empty());
    assert_eq!(map.lookup(chord, ShortcutScope::Terminal), Some(ShortcutAction::NewWindow));
}

#[test]
fn global_and_in_app_duplicate_shortcuts_are_deduplicated_in_enum_order() {
    let mut prefs = TincPrefs::default();
    let shared = "Opt+Cmd+K";
    prefs
        .shortcuts
        .insert(ShortcutAction::NewWindow.id().to_owned(), shared.to_owned());
    prefs.shortcuts.insert(
        ShortcutAction::ToggleQuickTerminal.id().to_owned(),
        shared.to_owned(),
    );

    let map = ShortcutMap::from_prefs_for(&prefs, true);
    let chord = KeyChord::parse(shared).unwrap();
    // NewWindow 先于 ToggleQuickTerminal；冲突时后者（Global）必须一并禁用，
    // 不能因为 Global 不进入反向表而让两个动作都保留同一个地址。
    assert_eq!(map.chord(ShortcutAction::NewWindow), Some(chord));
    assert_eq!(map.chord(ShortcutAction::ToggleQuickTerminal), None);
    assert!(map.label(ShortcutAction::ToggleQuickTerminal).is_empty());
}
