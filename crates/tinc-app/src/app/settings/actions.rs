//! 设置项变更判定、交互动作分发、字体/Shell/目录菜单构建与配置应用。

use super::*;

/// 判断某项设置是否偏离默认值（用于显示「恢复默认」链接）。
/// 判断某项设置当前是否处于可交互启用状态（如提示音效仅在启用声音提醒时可用）。
pub(crate) fn is_setting_enabled(key: SettingKey, prefs: &TincPrefs) -> bool {
    match key {
        SettingKey::BellSound => matches!(prefs.bell_mode, BellMode::Sound | BellMode::Both),
        SettingKey::AgentNotifySound => prefs.agent_notify == AgentNotifyMode::Sound,
        _ => true,
    }
}

pub(crate) fn is_changed(
    config: &Config,
    hc: &HcConfig,
    prefs: &TincPrefs,
    key: SettingKey,
) -> bool {
    match key {
        SettingKey::Language => config.language.as_ref().is_some_and(|v| *v != LocaleChoice::Auto),
        SettingKey::ThemeMode => config.theme.is_some_and(|v| v != ThemeChoice::Auto),
        SettingKey::Zoom => config.ui_zoom.is_some_and(|v| v != 100),
        SettingKey::UiFont => config.ui_font.is_some(),
        SettingKey::UiSize => config
            .ui_size
            .is_some_and(|v| (v - UI_FONT).abs() > 0.01),
        SettingKey::UiFontWeight => config
            .ui_font_weight
            .is_some_and(|v| v != DEFAULT_FONT_WEIGHT),
        SettingKey::TermFont => config.terminal_font.is_some(),
        SettingKey::TermSize => config
            .terminal_size
            .is_some_and(|v| (v - CODE_FONT).abs() > 0.01),
        SettingKey::TermFontWeight => config
            .terminal_font_weight
            .is_some_and(|v| v != DEFAULT_FONT_WEIGHT),
        SettingKey::CursorStyle => config
            .terminal_cursor_style
            .is_some_and(|v| v != CursorStyle::Block),
        SettingKey::CursorBlinking => config.terminal_cursor_blinking == Some(false),
        SettingKey::TermLineHeight => prefs.terminal_line_height != 100,
        SettingKey::TermPadding => prefs.terminal_padding != 8,
        SettingKey::Scrollback => config.terminal_scrollback.is_some_and(|v| v != 10_000),
        SettingKey::Contrast => config
            .terminal_minimum_contrast
            .is_some_and(|v| (v - 3.0).abs() > 0.01),
        SettingKey::DefaultShell => config
            .terminal_shell
            .as_deref()
            .is_some_and(|s| !s.trim().is_empty()),
        SettingKey::StartFolder => config
            .terminal_start_folder
            .as_deref()
            .is_some_and(|s| !s.trim().is_empty()),
        SettingKey::OptionAsMeta => config
            .option_as_meta
            .is_some_and(|v| v != OptionAsMeta::Left),
        SettingKey::ShiftEnterNewline => !prefs.shift_enter_newline,
        SettingKey::RightClick => config
            .terminal_right_click
            .is_some_and(|v| v != TerminalRightClick::Menu),
        SettingKey::CopyOnSelect => config.terminal_copy_on_select == Some(true),
        SettingKey::ClickToMoveCursor => !prefs.click_to_move_cursor,
        SettingKey::WheelZoom => config.wheel_zoom == Some(false),
        SettingKey::BoldBright => config.terminal_bold_is_bright == Some(true),
        SettingKey::ShellIntegration => config.terminal_shell_integration == Some(false),
        SettingKey::Prompt => config.terminal_prompt == Some(false),
        SettingKey::RestoreSession => config.terminal_restore_session == Some(false),
        SettingKey::RestoreOutput => config.terminal_restore_output == Some(false),
        SettingKey::ConfirmClose => config.terminal_confirm_close == Some(false),
        SettingKey::CloseOnCleanExit => !prefs.close_on_clean_exit,
        SettingKey::Osc52Write => prefs.osc52_write != Osc52Policy::Ask,
        SettingKey::BellMode => prefs.bell_mode != BellMode::Visual,
        SettingKey::BellSound | SettingKey::AgentNotifySound => sound_pref(key, prefs)
            .is_some_and(|s| !s.eq_ignore_ascii_case(prefs::DEFAULT_NOTIFICATION_SOUND)),
        SettingKey::LocalKeepAlive => hc.local_keep_alive != LocalKeepAlive::BusyOnly,
        SettingKey::TerminalBackend => hc.backend != TerminalBackend::Local,
        SettingKey::HcPath => hc.hc_path.as_deref().is_some_and(|s| !s.trim().is_empty()),
        SettingKey::WindowOpacity => prefs.window_opacity != prefs::DEFAULT_WINDOW_OPACITY,
        SettingKey::WindowVibrancy => prefs.window_vibrancy != WindowVibrancyMode::Chrome,
        SettingKey::QuickTerminalPosition => {
            prefs.quick_terminal_position != QuickTerminalPosition::Top
        }
        SettingKey::QuickTerminalWidth => prefs.quick_terminal_width != 100,
        SettingKey::QuickTerminalHeight => prefs.quick_terminal_height != 45,
        SettingKey::QuickTerminalAnimate => !prefs.quick_terminal_animate,
        SettingKey::QuickTerminalHideOnBlur => !prefs.quick_terminal_hide_on_blur,
        SettingKey::InlineAgentEnabled => !prefs.inline_agent_enabled,
        SettingKey::RemoteMdRender => prefs.remote_md_render,
        SettingKey::RemoteIpcPolicy => {
            prefs.remote_ipc_policy != prefs::RemoteIpcPolicy::ReadAndNotify
                || !prefs.trusted_remote_hosts.is_empty()
        }
        SettingKey::DefaultAgent => prefs.default_agent.is_some(),
        SettingKey::InlineAgentPermissionMode => {
            prefs.inline_agent_permission != crate::agent::AgentPermissionMode::Safe
        }
        SettingKey::InlineAgentExtraArgs => !prefs.inline_agent_extra_args.trim().is_empty(),
        SettingKey::InlineAgentAttachErrorContext => !prefs.inline_agent_attach_error_context,
        SettingKey::InlineAgentContinue => !prefs.inline_agent_continue,
        SettingKey::AgentNotify => prefs.agent_notify != AgentNotifyMode::Sound,
        SettingKey::SessionHistory => !prefs.session_history,
    }
}

/// 按 [`FONT_WEIGHT_STEP`]（50）步进字重并限制在 [`Config::FONT_WEIGHT_RANGE`] 内。
fn step_weight(current: u16, up: bool) -> u16 {
    let min = *Config::FONT_WEIGHT_RANGE.start() as u16;
    let max = *Config::FONT_WEIGHT_RANGE.end() as u16;
    let rem = current % FONT_WEIGHT_STEP;
    let next = if up {
        current.saturating_add(FONT_WEIGHT_STEP - rem)
    } else if rem == 0 {
        current.saturating_sub(FONT_WEIGHT_STEP)
    } else {
        current - rem
    };
    next.clamp(min, max)
}

/// 应用设置点击动作，返回结果供 `TincApp` 同步配置或焦点。
pub(crate) fn apply_hit(
    ui: &mut SettingsUi,
    hit: Hit,
    config: &mut Config,
    hc: &mut HcConfig,
    prefs: &mut TincPrefs,
    themes: &Themes,
) -> HitEffect {
    match hit {
        Hit::Close | Hit::Backdrop => {
            ui.close();
            HitEffect::None
        }
        Hit::Search => HitEffect::FocusField(SettingsTextField::Search),
        Hit::Page(page) => {
            let was_searching = ui.searching();
            ui.search.set_text("");
            if ui.page != page || was_searching {
                if ui.page == Page::About && page != Page::About {
                    crate::view::clear_about_logo_caches();
                }
                ui.page = page;
                ui.scroll = 0.0;
                ui.clear_custom_agent_rename();
                ui.about_logo_at = (page == Page::About).then(Instant::now);
                if page == Page::Agent {
                    ui.agent_notice = None;
                    ui.command_preview_copied = false;
                    return HitEffect::RefreshAgents { force: false };
                }
                if page == Page::Integration {
                    ui.mcp_copied = false;
                    ui.remote_hooks_copied = false;
                    return HitEffect::RefreshIntegration { force: false };
                }
            }
            HitEffect::None
        }
        Hit::SettingMenu(key) => {
            if is_setting_enabled(key, prefs) {
                HitEffect::OpenSettingMenu(key)
            } else {
                HitEffect::None
            }
        }
        Hit::NamedTheme(dark, idx) => {
            if let Some(entry) = themes.list(dark).get(idx) {
                super::super::appearance::set_configured_theme_id(
                    config,
                    dark,
                    Some(entry.id.to_string()),
                );
                HitEffect::ConfigChanged
            } else {
                HitEffect::None
            }
        }
        Hit::Zoom(inc) => {
            let cur = config.ui_zoom.unwrap_or(100);
            let idx = ZOOM_STEPS
                .iter()
                .position(|&z| z >= cur)
                .unwrap_or(ZOOM_STEPS.len() - 1);
            let next = if inc {
                (idx + 1).min(ZOOM_STEPS.len() - 1)
            } else {
                idx.saturating_sub(1)
            };
            let zoom = ZOOM_STEPS[next];
            config.ui_zoom = (zoom != 100).then_some(zoom);
            HitEffect::ConfigChanged
        }
        Hit::UiFontMenu => HitEffect::OpenUiFontMenu,
        Hit::UiSize(inc) => {
            let cur = config.ui_size.unwrap_or(UI_FONT);
            let range = Config::UI_SIZE_RANGE;
            let next = (if inc { cur + 1.0 } else { cur - 1.0 }).clamp(*range.start(), *range.end());
            config.ui_size = Some(next);
            HitEffect::ConfigChanged
        }
        Hit::UiFontWeight(inc) => {
            let cur = config.ui_font_weight.unwrap_or(DEFAULT_FONT_WEIGHT);
            let next = step_weight(cur, inc);
            config.ui_font_weight = (next != DEFAULT_FONT_WEIGHT).then_some(next);
            HitEffect::ConfigChanged
        }
        Hit::TermFontMenu => HitEffect::OpenTermFontMenu,
        Hit::TermSize(inc) => {
            let cur = config.terminal_size.unwrap_or(CODE_FONT);
            let next = if inc {
                (cur + 1.0).min(32.0)
            } else {
                (cur - 1.0).max(8.0)
            };
            config.terminal_size = Some(next);
            HitEffect::ConfigChanged
        }
        Hit::TermFontWeight(inc) => {
            let cur = config.terminal_font_weight.unwrap_or(DEFAULT_FONT_WEIGHT);
            let next = step_weight(cur, inc);
            config.terminal_font_weight = (next != DEFAULT_FONT_WEIGHT).then_some(next);
            HitEffect::ConfigChanged
        }
        Hit::CursorBlinking => {
            let on = config.terminal_cursor_blinking != Some(false);
            config.terminal_cursor_blinking = Some(!on);
            HitEffect::ConfigChanged
        }
        Hit::TermLineHeight(inc) => {
            let cur = prefs.terminal_line_height;
            prefs.terminal_line_height = if inc {
                cur.saturating_add(5).min(160)
            } else {
                cur.saturating_sub(5).max(90)
            };
            HitEffect::PrefsChanged
        }
        Hit::TermPadding(inc) => {
            let cur = prefs.terminal_padding;
            prefs.terminal_padding = if inc {
                cur.saturating_add(2).min(32)
            } else {
                cur.saturating_sub(2)
            };
            HitEffect::PrefsChanged
        }
        Hit::Scrollback(inc) => {
            let cur = config.terminal_scrollback.unwrap_or(10_000);
            let next = if inc {
                cur.saturating_add(5_000).min(100_000)
            } else {
                cur.saturating_sub(5_000).max(1_000)
            };
            config.terminal_scrollback = Some(next);
            HitEffect::ConfigChanged
        }
        Hit::Contrast(inc) => {
            let cur = config.terminal_minimum_contrast.unwrap_or(3.0);
            let next = if inc {
                (cur + 0.5).min(7.0)
            } else {
                (cur - 0.5).max(0.0)
            };
            config.terminal_minimum_contrast = Some((next * 10.0).round() / 10.0);
            HitEffect::ConfigChanged
        }
        Hit::DefaultShellMenu => HitEffect::OpenDefaultShellMenu,
        Hit::StartFolderMenu => HitEffect::OpenStartFolderMenu,
        Hit::HcPathInput => HitEffect::FocusField(SettingsTextField::HcPath),
        Hit::RightClick(choice) => {
            config.terminal_right_click = (choice != TerminalRightClick::Menu).then_some(choice);
            HitEffect::ConfigChanged
        }
        Hit::CopyOnSelect => {
            config.terminal_copy_on_select = Some(config.terminal_copy_on_select != Some(true));
            HitEffect::ConfigChanged
        }
        Hit::ClickToMoveCursor => {
            prefs.click_to_move_cursor = !prefs.click_to_move_cursor;
            HitEffect::PrefsChanged
        }
        Hit::WheelZoom => {
            let on = config.wheel_zoom != Some(false);
            config.wheel_zoom = Some(!on);
            HitEffect::ConfigChanged
        }
        Hit::BoldBright => {
            config.terminal_bold_is_bright = Some(config.terminal_bold_is_bright != Some(true));
            HitEffect::ConfigChanged
        }
        Hit::ShellIntegration => {
            let on = config.terminal_shell_integration != Some(false);
            config.terminal_shell_integration = Some(!on);
            HitEffect::ConfigChanged
        }
        Hit::Prompt => {
            let on = config.terminal_prompt != Some(false);
            config.terminal_prompt = Some(!on);
            HitEffect::ConfigChanged
        }
        Hit::RestoreSession => {
            let on = config.terminal_restore_session != Some(false);
            config.terminal_restore_session = Some(!on);
            HitEffect::ConfigChanged
        }
        Hit::RestoreOutput => {
            let on = config.terminal_restore_output != Some(false);
            config.terminal_restore_output = Some(!on);
            HitEffect::ConfigChanged
        }
        Hit::ConfirmClose => {
            let on = config.terminal_confirm_close != Some(false);
            config.terminal_confirm_close = Some(!on);
            HitEffect::ConfigChanged
        }
        Hit::CloseOnCleanExit => {
            prefs.close_on_clean_exit = !prefs.close_on_clean_exit;
            HitEffect::PrefsChanged
        }
        Hit::LocalKeepAlive(mode) => {
            if hc.local_keep_alive == mode {
                return HitEffect::None;
            }
            hc.local_keep_alive = mode;
            HitEffect::HcConfigChanged
        }
        Hit::TerminalBackend => {
            hc.backend = if hc.backend == TerminalBackend::HerdrCore {
                TerminalBackend::Local
            } else {
                TerminalBackend::HerdrCore
            };
            HitEffect::HcConfigChanged
        }
        Hit::PrunePtyDaemon => HitEffect::PrunePtyDaemon,
        Hit::WindowOpacity(inc) => {
            if prefs.window_vibrancy == WindowVibrancyMode::Off {
                return HitEffect::None;
            }
            let cur = prefs.window_opacity;
            prefs.window_opacity = if inc {
                cur.saturating_add(5).min(100)
            } else {
                cur.saturating_sub(5).max(40)
            };
            HitEffect::PrefsChanged
        }
        Hit::WindowVibrancy(mode) => {
            if prefs.window_vibrancy == mode {
                return HitEffect::None;
            }
            prefs.window_vibrancy = mode;
            HitEffect::PrefsChanged
        }
        Hit::ThemeMode(choice) => {
            if config.theme.unwrap_or(ThemeChoice::Auto) == choice {
                return HitEffect::None;
            }
            config.theme = Some(choice);
            HitEffect::ConfigChanged
        }
        Hit::CursorStyle(style) => {
            if config.terminal_cursor_style.unwrap_or(CursorStyle::Block) == style {
                return HitEffect::None;
            }
            config.terminal_cursor_style = Some(style);
            HitEffect::ConfigChanged
        }
        Hit::Osc52Write(policy) => {
            if prefs.osc52_write == policy {
                return HitEffect::None;
            }
            prefs.osc52_write = policy;
            HitEffect::PrefsChanged
        }
        Hit::InlineAgentPermissionMode(mode) => {
            if prefs.inline_agent_permission == mode {
                return HitEffect::None;
            }
            if mode == crate::agent::AgentPermissionMode::AllowAll {
                return HitEffect::ConfirmAgentAllowAll;
            }
            prefs.inline_agent_permission = mode;
            HitEffect::PrefsChanged
        }
        Hit::AgentNotify(mode) => {
            if prefs.agent_notify == mode {
                return HitEffect::None;
            }
            prefs.agent_notify = mode;
            HitEffect::PrefsChanged
        }
        Hit::SessionHistory(enabled) => {
            if prefs.session_history == enabled {
                return HitEffect::None;
            }
            prefs.session_history = enabled;
            HitEffect::PrefsChanged
        }
        Hit::QuickTerminalWidth(inc) => {
            let cur = prefs.quick_terminal_width;
            prefs.quick_terminal_width = if inc {
                cur.saturating_add(5).min(100)
            } else {
                cur.saturating_sub(5).max(30)
            };
            HitEffect::PrefsChanged
        }
        Hit::QuickTerminalHeight(inc) => {
            let cur = prefs.quick_terminal_height;
            prefs.quick_terminal_height = if inc {
                cur.saturating_add(5).min(80)
            } else {
                cur.saturating_sub(5).max(30)
            };
            HitEffect::PrefsChanged
        }
        Hit::QuickTerminalAnimate => {
            prefs.quick_terminal_animate = !prefs.quick_terminal_animate;
            HitEffect::PrefsChanged
        }
        Hit::QuickTerminalHideOnBlur => {
            prefs.quick_terminal_hide_on_blur = !prefs.quick_terminal_hide_on_blur;
            HitEffect::PrefsChanged
        }
        Hit::InlineAgentEnabled => {
            prefs.inline_agent_enabled = !prefs.inline_agent_enabled;
            HitEffect::PrefsChanged
        }
        Hit::RemoteMdRender => {
            prefs.remote_md_render = !prefs.remote_md_render;
            HitEffect::PrefsChanged
        }
        Hit::RemoteIpcPolicy(policy) => {
            if prefs.remote_ipc_policy == policy {
                return HitEffect::None;
            }
            prefs.remote_ipc_policy = policy;
            HitEffect::PrefsChanged
        }
        Hit::ClearTrustedRemoteHosts => {
            if prefs.trusted_remote_hosts.is_empty() {
                return HitEffect::None;
            }
            prefs.trusted_remote_hosts.clear();
            HitEffect::PrefsChanged
        }
        Hit::DefaultAgentMenu => HitEffect::OpenDefaultAgentMenu,
        Hit::AgentExtraArgsInput => HitEffect::FocusField(SettingsTextField::AgentExtraArgs),
        Hit::RenameCustomAgent(idx) => {
            if ui.custom_agent_rename_idx == Some(idx) {
                if commit_custom_agent_rename_in(ui, prefs) {
                    HitEffect::PrefsChanged
                } else {
                    HitEffect::None
                }
            } else if let Some(agent) = prefs.custom_agents.get(idx) {
                ui.custom_agent_rename.set_text(&agent.name);
                ui.custom_agent_rename.select_all();
                ui.custom_agent_rename_idx = Some(idx);
                HitEffect::FocusField(SettingsTextField::CustomAgentRename)
            } else {
                HitEffect::None
            }
        }
        Hit::CustomAgentRenameInput => HitEffect::FocusField(SettingsTextField::CustomAgentRename),
        Hit::DeleteCustomAgent(idx) => {
            if idx < prefs.custom_agents.len() {
                ui.clear_custom_agent_rename();
                prefs.custom_agents.remove(idx);
                HitEffect::PrefsChanged
            } else {
                HitEffect::None
            }
        }
        Hit::InlineAgentAttachErrorContext => {
            prefs.inline_agent_attach_error_context = !prefs.inline_agent_attach_error_context;
            HitEffect::PrefsChanged
        }
        Hit::InlineAgentContinue => {
            prefs.inline_agent_continue = !prefs.inline_agent_continue;
            HitEffect::PrefsChanged
        }
        Hit::Reset(key) => {
            match key {
                SettingKey::Language => config.language = None,
                SettingKey::ThemeMode => config.theme = None,
                SettingKey::Zoom => config.ui_zoom = None,
                SettingKey::UiFont => config.ui_font = None,
                SettingKey::UiSize => config.ui_size = None,
                SettingKey::UiFontWeight => config.ui_font_weight = None,
                SettingKey::TermFont => config.terminal_font = None,
                SettingKey::TermSize => config.terminal_size = None,
                SettingKey::TermFontWeight => config.terminal_font_weight = None,
                SettingKey::CursorStyle => config.terminal_cursor_style = None,
                SettingKey::CursorBlinking => config.terminal_cursor_blinking = None,
                SettingKey::TermLineHeight => {
                    prefs.terminal_line_height = 100;
                    return HitEffect::PrefsChanged;
                }
                SettingKey::TermPadding => {
                    prefs.terminal_padding = 8;
                    return HitEffect::PrefsChanged;
                }
                SettingKey::Scrollback => config.terminal_scrollback = None,
                SettingKey::Contrast => config.terminal_minimum_contrast = None,
                SettingKey::DefaultShell => config.terminal_shell = None,
                SettingKey::StartFolder => config.terminal_start_folder = None,
                SettingKey::OptionAsMeta => config.option_as_meta = None,
                SettingKey::ShiftEnterNewline => {
                    prefs.shift_enter_newline = true;
                    return HitEffect::PrefsChanged;
                }
                SettingKey::RightClick => config.terminal_right_click = None,
                SettingKey::CopyOnSelect => config.terminal_copy_on_select = None,
                SettingKey::ClickToMoveCursor => {
                    prefs.click_to_move_cursor = true;
                    return HitEffect::PrefsChanged;
                }
                SettingKey::WheelZoom => config.wheel_zoom = None,
                SettingKey::BoldBright => config.terminal_bold_is_bright = None,
                SettingKey::ShellIntegration => config.terminal_shell_integration = None,
                SettingKey::Prompt => config.terminal_prompt = None,
                SettingKey::RestoreSession => config.terminal_restore_session = None,
                SettingKey::RestoreOutput => config.terminal_restore_output = None,
                SettingKey::ConfirmClose => config.terminal_confirm_close = None,
                SettingKey::CloseOnCleanExit => {
                    prefs.close_on_clean_exit = true;
                    return HitEffect::PrefsChanged;
                }
                SettingKey::Osc52Write => {
                    prefs.osc52_write = Osc52Policy::Ask;
                    return HitEffect::PrefsChanged;
                }
                SettingKey::BellMode => {
                    prefs.bell_mode = BellMode::Visual;
                    return HitEffect::PrefsChanged;
                }
                SettingKey::BellSound | SettingKey::AgentNotifySound => {
                    if !is_setting_enabled(key, prefs) {
                        return HitEffect::None;
                    }
                    if let Some(slot) = sound_pref_mut(key, prefs) {
                        *slot = prefs::DEFAULT_NOTIFICATION_SOUND.to_owned();
                        crate::app::play_notification_sound(slot);
                    }
                    return HitEffect::PrefsChanged;
                }
                SettingKey::LocalKeepAlive => {
                    hc.local_keep_alive = LocalKeepAlive::BusyOnly;
                    return HitEffect::HcConfigChanged;
                }
                SettingKey::TerminalBackend => {
                    hc.backend = TerminalBackend::Local;
                    return HitEffect::HcConfigChanged;
                }
                SettingKey::HcPath => {
                    hc.hc_path = None;
                    ui.hc_path.set_text("");
                    return HitEffect::HcConfigChanged;
                }
                SettingKey::WindowOpacity => {
                    prefs.window_opacity = prefs::DEFAULT_WINDOW_OPACITY;
                    return HitEffect::PrefsChanged;
                }
                SettingKey::WindowVibrancy => {
                    prefs.window_vibrancy = WindowVibrancyMode::Chrome;
                    return HitEffect::PrefsChanged;
                }
                SettingKey::QuickTerminalPosition => {
                    prefs.quick_terminal_position = QuickTerminalPosition::Top;
                    return HitEffect::PrefsChanged;
                }
                SettingKey::QuickTerminalWidth => {
                    prefs.quick_terminal_width = 100;
                    return HitEffect::PrefsChanged;
                }
                SettingKey::QuickTerminalHeight => {
                    prefs.quick_terminal_height = 45;
                    return HitEffect::PrefsChanged;
                }
                SettingKey::QuickTerminalAnimate => {
                    prefs.quick_terminal_animate = true;
                    return HitEffect::PrefsChanged;
                }
                SettingKey::QuickTerminalHideOnBlur => {
                    prefs.quick_terminal_hide_on_blur = true;
                    return HitEffect::PrefsChanged;
                }
                SettingKey::InlineAgentEnabled => {
                    prefs.inline_agent_enabled = true;
                    return HitEffect::PrefsChanged;
                }
                SettingKey::RemoteMdRender => {
                    prefs.remote_md_render = false;
                    return HitEffect::PrefsChanged;
                }
                SettingKey::RemoteIpcPolicy => {
                    prefs.remote_ipc_policy = prefs::RemoteIpcPolicy::ReadAndNotify;
                    prefs.trusted_remote_hosts.clear();
                    return HitEffect::PrefsChanged;
                }
                SettingKey::DefaultAgent => {
                    prefs.default_agent = None;
                    return HitEffect::PrefsChanged;
                }
                SettingKey::InlineAgentPermissionMode => {
                    prefs.inline_agent_permission = crate::agent::AgentPermissionMode::Safe;
                    return HitEffect::PrefsChanged;
                }
                SettingKey::InlineAgentExtraArgs => {
                    prefs.inline_agent_extra_args.clear();
                    ui.agent_extra_args.set_text("");
                    return HitEffect::PrefsChanged;
                }
                SettingKey::InlineAgentAttachErrorContext => {
                    prefs.inline_agent_attach_error_context = true;
                    return HitEffect::PrefsChanged;
                }
                SettingKey::InlineAgentContinue => {
                    prefs.inline_agent_continue = true;
                    return HitEffect::PrefsChanged;
                }
                SettingKey::AgentNotify => {
                    prefs.agent_notify = AgentNotifyMode::Sound;
                    return HitEffect::PrefsChanged;
                }
                SettingKey::SessionHistory => {
                    prefs.session_history = true;
                    return HitEffect::PrefsChanged;
                }
            }
            HitEffect::ConfigChanged
        }
        #[cfg(target_os = "macos")]
        Hit::ToggleDefaultTerminal => HitEffect::ToggleDefaultTerminal,
        #[cfg(target_os = "macos")]
        Hit::ToggleShellCommand => HitEffect::ToggleShellCommand,
        Hit::InstallHerdrCore => HitEffect::InstallHerdrCore,
        Hit::InstallAgent(kind) => HitEffect::InstallAgent(kind),
        Hit::RefreshAgents => {
            ui.agent_notice = None;
            HitEffect::RefreshAgents { force: true }
        }
        Hit::CopyMcpConfig => {
            ui.mcp_copied = true;
            HitEffect::CopyMcpConfig
        }
        Hit::CopyRemoteHooks => {
            ui.remote_hooks_copied = true;
            HitEffect::CopyRemoteHooks
        }
        Hit::CopyCommandPreview => {
            ui.command_preview_copied = true;
            HitEffect::CopyCommandPreview
        }
        Hit::ShiftEnterNewline => {
            prefs.shift_enter_newline = !prefs.shift_enter_newline;
            HitEffect::PrefsChanged
        }
        Hit::OpenConfig => HitEffect::OpenConfig,
        Hit::UpdateAction => HitEffect::UpdateAction,
        Hit::ReleaseNotes => HitEffect::OpenReleaseNotes,
        Hit::AutoCheckUpdates => {
            prefs.auto_check_updates = !prefs.auto_check_updates;
            HitEffect::PrefsChanged
        }
        Hit::RecordShortcut(action) => HitEffect::StartShortcutRecord(action),
        Hit::ResetShortcut(action) => HitEffect::ResetShortcut(action),
        Hit::ResetAllShortcuts => HitEffect::ResetAllShortcuts,
        Hit::ConfirmShortcutPending => HitEffect::ConfirmShortcutPending,
        Hit::CancelShortcutRecord => HitEffect::CancelShortcutRecord,
        Hit::Row(_) => HitEffect::None,
        Hit::Card => HitEffect::None,
        #[cfg(not(target_os = "macos"))]
        Hit::WinControl(_) => HitEffect::None,
    }
}

/// 构造「界面字体」弹出菜单（对齐 Winc `font_menu(Setting::UiFont, current)`）。
pub(crate) fn ui_font_menu_entries(current: Option<&str>) -> Vec<PopupEntry> {
    font_menu_entries(
        current,
        COMMON_UI_FONTS,
        false,
        MenuCommand::UiFontDefault,
        MenuCommand::UiFont,
        MenuCommand::UiFallbackFont,
    )
}

/// 构造「终端字体」弹出菜单（对齐 Winc `font_menu(Setting::TerminalFont, current)`）。
pub(crate) fn term_font_menu_entries(current: Option<&str>) -> Vec<PopupEntry> {
    font_menu_entries(
        current,
        COMMON_MONO_FONTS,
        true,
        MenuCommand::TermFontDefault,
        MenuCommand::TermFont,
        MenuCommand::TermFallbackFont,
    )
}

/// 构造界面或终端字体弹出菜单；`mono_first` 为真时在「其他字体」子菜单中先列其余等宽字体。
fn font_menu_entries(
    current: Option<&str>,
    common_list: &[&str],
    mono_first: bool,
    default_cmd: MenuCommand,
    font_cmd: fn(usize) -> MenuCommand,
    fallback_cmd: fn(usize) -> MenuCommand,
) -> Vec<PopupEntry> {
    let fonts = cpui_render::installed_fonts();
    let list = winc_config::font_list(current);
    let (primary, fallbacks) = list
        .split_first()
        .map_or((None, &[][..]), |(first, rest)| (Some(*first), rest));

    let (common, rest): (Vec<_>, Vec<_>) = fonts.iter().enumerate().partition(|(_, family)| {
        common_list.contains(&family.name.as_str()) || primary == Some(family.name.as_str())
    });
    let (mono, other): (Vec<_>, Vec<_>) = rest
        .into_iter()
        .partition(|(_, family)| mono_first && family.monospaced);

    let mut menu = vec![PopupEntry::checked(
        t!("settings-font-default"),
        default_cmd,
        true,
        primary.is_none(),
    )];

    if !common.is_empty() {
        menu.push(PopupEntry::Separator);
        menu.extend(common.into_iter().map(|(i, family)| {
            PopupEntry::checked(
                family.name.clone(),
                font_cmd(i),
                true,
                primary == Some(family.name.as_str()),
            )
        }));
    }

    menu.push(PopupEntry::Separator);
    if !mono.is_empty() || !other.is_empty() {
        let mut items: Vec<PopupEntry> = mono
            .into_iter()
            .map(|(i, family)| PopupEntry::item(family.name.clone(), font_cmd(i), true))
            .collect();
        if !items.is_empty() && !other.is_empty() {
            items.push(PopupEntry::Separator);
        }
        items.extend(
            other
                .into_iter()
                .map(|(i, family)| PopupEntry::item(family.name.clone(), font_cmd(i), true)),
        );
        menu.push(PopupEntry::Submenu {
            title: Cow::Borrowed(t!("settings-font-others")),
            items,
        });
    }

    let index_of = |name: &str| fonts.iter().position(|family| family.name == name);
    let chosen: Vec<usize> = fallbacks.iter().filter_map(|&name| index_of(name)).collect();
    let primary_idx = primary.and_then(index_of);
    let mut fallback_items: Vec<PopupEntry> = chosen
        .iter()
        .map(|&i| PopupEntry::checked(fonts[i].name.clone(), fallback_cmd(i), primary.is_some(), true))
        .collect();
    if !fallback_items.is_empty() {
        fallback_items.push(PopupEntry::Separator);
    }
    fallback_items.extend(
        (0..fonts.len())
            .filter(|&i| !chosen.contains(&i) && Some(i) != primary_idx)
            .map(|i| PopupEntry::item(fonts[i].name.clone(), fallback_cmd(i), primary.is_some())),
    );
    menu.push(PopupEntry::Submenu {
        title: Cow::Borrowed(t!("settings-font-fallbacks")),
        items: fallback_items,
    });
    menu
}

/// 构造「默认 Shell」弹出菜单。
pub(crate) fn default_shell_menu_entries(
    shells: &[ShellChoice],
    current: Option<&str>,
) -> Vec<PopupEntry> {
    let configured = current.map(str::trim).filter(|s| !s.is_empty());
    let parsed = configured.and_then(command_words);
    let mut menu = vec![PopupEntry::checked(
        t!("settings-terminal-shell-default"),
        MenuCommand::DefaultShellSystem,
        true,
        configured.is_none(),
    )];
    if !shells.is_empty() {
        menu.push(PopupEntry::Separator);
        menu.extend(shells.iter().enumerate().map(|(i, choice)| {
            let checked = parsed
                .as_ref()
                .is_some_and(|(prog, args)| prog == &choice.program && args == &choice.args);
            PopupEntry::checked(choice.name.clone(), MenuCommand::DefaultShell(i), true, checked)
        }));
    }
    menu
}

/// 按展示名称字母序向弹出菜单追加带官方图标的 Agent 选项
/// （供设置页「默认 Agent」、行内快捷指令与顶栏「新建 Agent 终端」菜单共用）。
fn append_agent_menu_entries(
    menu: &mut Vec<PopupEntry>,
    mask: u32,
    current: Option<crate::agent::AgentKind>,
    make_cmd: impl Fn(usize) -> MenuCommand,
) {
    let mut items: Vec<(usize, crate::agent::AgentKind)> = crate::agent::AgentKind::ALL
        .iter()
        .enumerate()
        .filter_map(|(idx, &kind)| ((mask & kind.bit()) != 0).then_some((idx, kind)))
        .collect();
    items.sort_by(|(_, a), (_, b)| {
        a.display_name()
            .to_ascii_lowercase()
            .cmp(&b.display_name().to_ascii_lowercase())
            .then_with(|| a.display_name().cmp(b.display_name()))
    });
    for (idx, kind) in items {
        menu.push(
            PopupEntry::checked(
                kind.display_name(),
                make_cmd(idx),
                true,
                current == Some(kind),
            )
            .with_agent_icon(kind),
        );
    }
}

/// 构造「默认 Agent」弹出菜单（自动选择 + 已安装 Agent；若配置值未检测到则额外标注）。
pub(crate) fn default_agent_menu_entries(
    installed: &[(crate::agent::AgentKind, crate::agent::AgentStatus)],
    current: Option<crate::agent::AgentKind>,
) -> Vec<PopupEntry> {
    let mut menu = vec![PopupEntry::checked(
        tr("自动选择（首个已安装）", "Auto (First Installed)"),
        MenuCommand::DefaultAgentAuto,
        true,
        current.is_none(),
    )];
    let mask = crate::agent::installed_agents_mask(installed);
    let missing_current = current.filter(|c| (mask & c.bit()) == 0);
    if mask != 0 || missing_current.is_some() {
        menu.push(PopupEntry::Separator);
    }
    if let Some(kind) = missing_current {
        let title = crate::i18n::tr_fmt!(
            "{}（未检测到）",
            "{} (Not Detected)";
            kind.display_name()
        );
        let idx = crate::agent::AgentKind::ALL
            .iter()
            .position(|k| *k == kind)
            .unwrap_or(0);
        menu.push(
            PopupEntry::checked(title, MenuCommand::DefaultAgent(idx), false, true)
                .with_agent_icon(kind),
        );
    }
    append_agent_menu_entries(&mut menu, mask, current, MenuCommand::DefaultAgent);
    menu
}

/// 按位掩码构造带官方图标、按名称排序的 Agent 选择菜单
/// （供行内快捷指令与顶栏「新建 Agent 终端」菜单共用）。
pub(crate) fn agent_menu_entries(
    mask: u32,
    current: Option<crate::agent::AgentKind>,
    make_cmd: impl Fn(usize) -> MenuCommand,
) -> Vec<PopupEntry> {
    let mut menu = Vec::new();
    append_agent_menu_entries(&mut menu, mask, current, make_cmd);
    menu
}

/// 构造「启动目录」弹出菜单。
pub(crate) fn start_folder_menu_entries(current: Option<&str>) -> Vec<PopupEntry> {
    let custom = current.map(str::trim).filter(|s| !s.is_empty());
    vec![
        PopupEntry::checked(
            t!("settings-terminal-start-folder-default"),
            MenuCommand::StartFolderDefault,
            true,
            custom.is_none(),
        ),
        PopupEntry::Separator,
        PopupEntry::checked(
            tr("选择目录…", "Choose Folder…"),
            MenuCommand::StartFolderChoose,
            true,
            custom.is_some(),
        ),
    ]
}

/// 返回多选下拉设置项当前的选项列表 `(展示文案, 是否为当前选中)`。
fn setting_choices(key: SettingKey, config: &Config, prefs: &TincPrefs) -> Vec<(&'static str, bool)> {
    match key {
        SettingKey::Language => {
            let cur = config.language.as_ref();
            vec![
                (tr("跟随系统", "Auto"), cur.is_none_or(|v| *v == LocaleChoice::Auto)),
                (Locale::ZhCn.native_name(), cur == Some(&LocaleChoice::Fixed(Locale::ZhCn))),
                (Locale::EnUs.native_name(), cur == Some(&LocaleChoice::Fixed(Locale::EnUs))),
            ]
        }
        SettingKey::OptionAsMeta => {
            let cur = config.option_as_meta.unwrap_or(OptionAsMeta::Left);
            vec![
                (t!("settings-terminal-option-as-meta-left"), cur == OptionAsMeta::Left),
                (t!("settings-terminal-option-as-meta-right"), cur == OptionAsMeta::Right),
                (t!("settings-terminal-option-as-meta-both"), cur == OptionAsMeta::Both),
                (t!("settings-terminal-option-as-meta-none"), cur == OptionAsMeta::None),
            ]
        }
        SettingKey::QuickTerminalPosition => {
            let cur = prefs.quick_terminal_position;
            vec![
                (QuickTerminalPosition::Top.label(), cur == QuickTerminalPosition::Top),
                (QuickTerminalPosition::Bottom.label(), cur == QuickTerminalPosition::Bottom),
                (QuickTerminalPosition::Left.label(), cur == QuickTerminalPosition::Left),
                (QuickTerminalPosition::Right.label(), cur == QuickTerminalPosition::Right),
                (QuickTerminalPosition::Center.label(), cur == QuickTerminalPosition::Center),
            ]
        }
        SettingKey::BellMode => {
            let cur = prefs.bell_mode;
            vec![
                (tr("关闭", "Off"), cur == BellMode::Off),
                (tr("视觉闪烁", "Visual"), cur == BellMode::Visual),
                (tr("提示音", "Sound"), cur == BellMode::Sound),
                (tr("闪烁并响铃", "Visual & Sound"), cur == BellMode::Both),
            ]
        }
        _ => Vec::new(),
    }
}

fn sound_pref(key: SettingKey, prefs: &TincPrefs) -> Option<&str> {
    match key {
        SettingKey::BellSound => Some(&prefs.bell_sound),
        SettingKey::AgentNotifySound => Some(&prefs.agent_notify_sound),
        _ => None,
    }
}

fn sound_pref_mut(key: SettingKey, prefs: &mut TincPrefs) -> Option<&mut String> {
    match key {
        SettingKey::BellSound => Some(&mut prefs.bell_sound),
        SettingKey::AgentNotifySound => Some(&mut prefs.agent_notify_sound),
        _ => None,
    }
}

/// 返回多选下拉设置项当前选中的展示文案。
pub(crate) fn setting_choice_label(
    key: SettingKey,
    config: &Config,
    prefs: &TincPrefs,
) -> std::borrow::Cow<'static, str> {
    if let Some(sound) = sound_pref(key, prefs) {
        return if sound.is_empty() {
            std::borrow::Cow::Borrowed(tr("系统默认", "System Default"))
        } else {
            std::borrow::Cow::Owned(sound.to_owned())
        };
    }
    if key == SettingKey::Language
        && let Some(LocaleChoice::Custom(tag)) = config.language.as_ref()
    {
        return std::borrow::Cow::Owned(tag.clone());
    }
    let list = setting_choices(key, config, prefs);
    std::borrow::Cow::Borrowed(
        list.iter()
            .find(|(_, selected)| *selected)
            .or_else(|| list.first())
            .map_or("", |(label, _)| *label),
    )
}

/// 构造多选设置项的弹出菜单。
pub(crate) fn setting_menu_entries(
    key: SettingKey,
    config: &Config,
    prefs: &TincPrefs,
) -> Vec<PopupEntry> {
    if let Some(current) = sound_pref(key, prefs) {
        let sounds = crate::app::system_sound_names();
        let mut entries = Vec::with_capacity(sounds.len() + 2);
        entries.push(PopupEntry::checked(
            tr("系统默认", "System Default"),
            MenuCommand::SettingChoice(0),
            true,
            current.is_empty(),
        ));
        if !sounds.is_empty() {
            entries.push(PopupEntry::Separator);
            for (i, name) in sounds.iter().enumerate() {
                entries.push(PopupEntry::checked(
                    name.clone(),
                    MenuCommand::SettingChoice(i + 1),
                    true,
                    current.eq_ignore_ascii_case(name),
                ));
            }
        }
        return entries;
    }
    setting_choices(key, config, prefs)
        .into_iter()
        .enumerate()
        .map(|(i, (label, checked))| {
            PopupEntry::checked(label, MenuCommand::SettingChoice(i), true, checked)
        })
        .collect()
}

/// 应用从多选设置下拉菜单选中的下标。
pub(crate) fn apply_setting_choice(
    key: SettingKey,
    index: usize,
    config: &mut Config,
    prefs: &mut TincPrefs,
) -> HitEffect {
    match key {
        SettingKey::Language => {
            let choice = match index {
                0 => LocaleChoice::Auto,
                1 => LocaleChoice::Fixed(Locale::ZhCn),
                2 => LocaleChoice::Fixed(Locale::EnUs),
                _ => return HitEffect::None,
            };
            config.language = (choice != LocaleChoice::Auto).then_some(choice);
            HitEffect::ConfigChanged
        }
        SettingKey::OptionAsMeta => {
            let choice = match index {
                0 => OptionAsMeta::Left,
                1 => OptionAsMeta::Right,
                2 => OptionAsMeta::Both,
                3 => OptionAsMeta::None,
                _ => return HitEffect::None,
            };
            config.option_as_meta = (choice != OptionAsMeta::Left).then_some(choice);
            HitEffect::ConfigChanged
        }
        SettingKey::QuickTerminalPosition => {
            let choice = match index {
                0 => QuickTerminalPosition::Top,
                1 => QuickTerminalPosition::Bottom,
                2 => QuickTerminalPosition::Left,
                3 => QuickTerminalPosition::Right,
                4 => QuickTerminalPosition::Center,
                _ => return HitEffect::None,
            };
            prefs.quick_terminal_position = choice;
            HitEffect::PrefsChanged
        }
        SettingKey::BellMode => {
            let mode = match index {
                0 => BellMode::Off,
                1 => BellMode::Visual,
                2 => BellMode::Sound,
                3 => BellMode::Both,
                _ => return HitEffect::None,
            };
            prefs.bell_mode = mode;
            HitEffect::PrefsChanged
        }
        SettingKey::BellSound | SettingKey::AgentNotifySound => {
            if !is_setting_enabled(key, prefs) {
                return HitEffect::None;
            }
            let sounds = crate::app::system_sound_names();
            let next = if index == 0 {
                String::new()
            } else if let Some(name) = sounds.get(index - 1) {
                name.clone()
            } else {
                return HitEffect::None;
            };
            crate::app::play_notification_sound(&next);
            let Some(slot) = sound_pref_mut(key, prefs) else {
                return HitEffect::None;
            };
            if *slot == next {
                return HitEffect::None;
            }
            *slot = next;
            HitEffect::PrefsChanged
        }
        _ => HitEffect::None,
    }
}

/// 将 [`ShellChoice`] 格式化为 `terminal.shell` 配置字符串（与 `command_words` 互逆）。
pub(crate) fn format_shell_command(choice: &ShellChoice) -> String {
    crate::app::terminal::format_command_words(&choice.program, &choice.args)
}

/// 选中主字体：替换列表首位，保留原有后备字体（若新主字体原本在后备中则移去）。
pub(crate) fn choose_primary_font(current: Option<&str>, name: &str) -> String {
    let list = winc_config::font_list(current);
    let rest = list.into_iter().skip(1).filter(|&n| n != name);
    let combined: Vec<&str> = std::iter::once(name).chain(rest).collect();
    combined.join(", ")
}

/// 切换后备字体：不在列表中时追加到末尾，已在其中时移去；未设置主字体或点中主字体时返回 `None`。
pub(crate) fn toggle_fallback_font(current: Option<&str>, name: &str) -> Option<String> {
    let mut list = winc_config::font_list(current);
    if list.first().is_none_or(|&first| first == name) {
        return None;
    }
    match list.iter().position(|&n| n == name) {
        Some(at) => {
            list.remove(at);
        }
        None => list.push(name),
    }
    Some(list.join(", "))
}

/// 提交正在进行的自定义 Agent 行内重命名（非空、不超过 32 字符且不与其他项忽略大小写重名时生效）。
pub(crate) fn commit_custom_agent_rename_in(
    ui: &mut SettingsUi,
    prefs: &mut prefs::TincPrefs,
) -> bool {
    let Some(idx) = ui.custom_agent_rename_idx.take() else {
        return false;
    };
    let next: String = ui
        .custom_agent_rename
        .text()
        .trim()
        .chars()
        .take(prefs::MAX_CUSTOM_AGENT_NAME_CHARS)
        .collect();
    ui.custom_agent_rename.set_text("");
    if next.is_empty() || idx >= prefs.custom_agents.len() {
        return false;
    }
    if prefs.custom_agents[idx].name == next {
        return false;
    }
    if prefs
        .custom_agents
        .iter()
        .enumerate()
        .any(|(i, a)| i != idx && a.name.eq_ignore_ascii_case(&next))
    {
        return false;
    }
    prefs.custom_agents[idx].name = next;
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::AgentKind;

    #[test]
    fn agent_menu_entries_sorts_by_display_name() {
        fn extract(entries: &[PopupEntry]) -> Vec<(&str, MenuCommand, Option<AgentKind>)> {
            entries
                .iter()
                .filter_map(|e| match e {
                    PopupEntry::Item {
                        title,
                        command,
                        icon,
                        ..
                    } => {
                        let kind = match icon {
                            Some(crate::menu::MenuIcon::Agent(k)) => Some(*k),
                            _ => None,
                        };
                        Some((title.as_ref(), *command, kind))
                    }
                    _ => None,
                })
                .collect()
        }

        let mask = AgentKind::OpenCode.bit()
            | AgentKind::Dsh.bit()
            | AgentKind::Claude.bit()
            | AgentKind::Agy.bit();
        let entries = agent_menu_entries(mask, None, MenuCommand::InlineAgentTarget);
        assert_eq!(
            extract(&entries),
            vec![
                (
                    "Antigravity",
                    MenuCommand::InlineAgentTarget(AgentKind::Agy as usize),
                    Some(AgentKind::Agy),
                ),
                (
                    "Claude Code",
                    MenuCommand::InlineAgentTarget(AgentKind::Claude as usize),
                    Some(AgentKind::Claude),
                ),
                (
                    "DeepSeek",
                    MenuCommand::InlineAgentTarget(AgentKind::Dsh as usize),
                    Some(AgentKind::Dsh),
                ),
                (
                    "OpenCode",
                    MenuCommand::InlineAgentTarget(AgentKind::OpenCode as usize),
                    Some(AgentKind::OpenCode),
                ),
            ]
        );

        let installed = vec![
            (AgentKind::OpenCode, crate::agent::AgentStatus::default()),
            (AgentKind::Dsh, crate::agent::AgentStatus::default()),
            (AgentKind::Claude, crate::agent::AgentStatus::default()),
        ];
        let default_entries = default_agent_menu_entries(&installed, Some(AgentKind::Dsh));
        let titles: Vec<&str> = default_entries
            .iter()
            .filter_map(|e| match e {
                PopupEntry::Item { title, .. } => Some(title.as_ref()),
                PopupEntry::Separator => Some("---"),
                PopupEntry::Submenu { .. } => None,
            })
            .collect();
        assert_eq!(&titles[1..], &["---", "Claude Code", "DeepSeek", "OpenCode"]);
    }

    #[test]
    fn delete_custom_agent_removes_entry_and_marks_prefs_changed() {
        let mut config = Config::default();
        let mut prefs = TincPrefs::default();
        prefs.custom_agents.push(prefs::CustomAgentConfig {
            name: "Forge".to_owned(),
            command: "forge".to_owned(),
            inline_args: "-p".to_owned(),
            continue_args: "--continue".to_owned(),
        });
        let mut ui = SettingsUi::default();
        let mut hc = HcConfig::default();
        let themes = crate::theme::Themes::built_in();

        assert_eq!(
            apply_hit(
                &mut ui,
                Hit::DeleteCustomAgent(0),
                &mut config,
                &mut hc,
                &mut prefs,
                &themes,
            ),
            HitEffect::PrefsChanged
        );
        assert!(prefs.custom_agents.is_empty());
        assert_eq!(
            apply_hit(
                &mut ui,
                Hit::DeleteCustomAgent(0),
                &mut config,
                &mut hc,
                &mut prefs,
                &themes,
            ),
            HitEffect::None
        );
    }

    #[test]
    fn rename_custom_agent_updates_name_and_rejects_duplicates_or_empty() {
        let mut config = Config::default();
        let mut prefs = TincPrefs::default();
        prefs.custom_agents.push(prefs::CustomAgentConfig {
            name: "Killi".to_owned(),
            command: "killi".to_owned(),
            inline_args: "-p".to_owned(),
            continue_args: "--continue".to_owned(),
        });
        prefs.custom_agents.push(prefs::CustomAgentConfig {
            name: "Zerostack".to_owned(),
            command: "zerostack".to_owned(),
            inline_args: "-p".to_owned(),
            continue_args: "--continue".to_owned(),
        });
        let mut ui = SettingsUi::default();
        let mut hc = HcConfig::default();
        let themes = crate::theme::Themes::built_in();

        // 点击重命名按钮进入编辑态并预填原名称
        assert_eq!(
            apply_hit(
                &mut ui,
                Hit::RenameCustomAgent(0),
                &mut config,
                &mut hc,
                &mut prefs,
                &themes,
            ),
            HitEffect::FocusField(SettingsTextField::CustomAgentRename)
        );
        assert_eq!(ui.custom_agent_rename_idx, Some(0));
        assert_eq!(ui.custom_agent_rename.text(), "Killi");

        // 合法新名称提交成功
        ui.custom_agent_rename.set_text("  Killi Dev  ");
        assert_eq!(
            apply_hit(
                &mut ui,
                Hit::RenameCustomAgent(0),
                &mut config,
                &mut hc,
                &mut prefs,
                &themes,
            ),
            HitEffect::PrefsChanged
        );
        assert_eq!(ui.custom_agent_rename_idx, None);
        assert_eq!(prefs.custom_agents[0].name, "Killi Dev");

        // 与另一项忽略大小写重名时拒绝修改
        apply_hit(
            &mut ui,
            Hit::RenameCustomAgent(0),
            &mut config,
            &mut hc,
            &mut prefs,
            &themes,
        );
        ui.custom_agent_rename.set_text("zerostack");
        assert_eq!(
            apply_hit(
                &mut ui,
                Hit::RenameCustomAgent(0),
                &mut config,
                &mut hc,
                &mut prefs,
                &themes,
            ),
            HitEffect::None
        );
        assert_eq!(prefs.custom_agents[0].name, "Killi Dev");

        // 空白名称拒绝修改
        apply_hit(
            &mut ui,
            Hit::RenameCustomAgent(0),
            &mut config,
            &mut hc,
            &mut prefs,
            &themes,
        );
        ui.custom_agent_rename.set_text("   ");
        assert!(!commit_custom_agent_rename_in(&mut ui, &mut prefs));
        assert_eq!(prefs.custom_agents[0].name, "Killi Dev");
    }
}

