//! 窗口外观、主题调色板、字体集合与跨窗口配置/偏好同步。

use std::sync::Arc;
use std::time::Instant;

use cpui_render::{Color, FontSet, FontSpec, FontStack, FontSystem, FontWeight};
use winc_config::{Config, ThemeChoice, resolve_font_list};
use winit::window::Theme;

use super::{
    CONFIG_SAVE_DELAY, Focus, SharedConfig, TincApp, apply_terminal_line_height, links,
    settings, settings_window_min, shortcuts,
};
use crate::theme::{Palette, Themes, ViewFonts};

impl TincApp {
    /// 跟随系统深浅色切换主题。
    pub fn apply_system_theme(&mut self, theme: Theme) {
        self.theme_state.system_dark = theme == Theme::Dark;
        self.refresh_palette_with(false);
    }

    pub(super) fn refresh_palette(&mut self) {
        self.refresh_palette_with(true);
    }

    fn refresh_palette_with(&mut self, query_system: bool) {
        let choice = self.config.theme.unwrap_or(ThemeChoice::Auto);
        #[cfg(target_os = "macos")]
        if query_system && choice == ThemeChoice::Auto {
            self.theme_state.system_dark = crate::macos::system_is_dark();
        }
        #[cfg(not(target_os = "macos"))]
        if query_system
            && choice == ThemeChoice::Auto
            && let Some(theme) = crate::linux_chrome::current_system_theme()
        {
            self.theme_state.system_dark = theme == Theme::Dark;
        }
        let _ = query_system;
        let dark = match choice {
            ThemeChoice::Dark => true,
            ThemeChoice::Light => false,
            ThemeChoice::Auto => self.theme_state.system_dark,
        };
        let next = palette_for(&self.config, &self.theme_state.themes, dark);
        let next_terminal = terminal_palette_for(&self.config, &self.theme_state.themes, dark);
        let mut redraw = false;
        if self.theme_state.palette != next {
            self.theme_state.palette = next;
            self.settings.invalidate_backdrop();
            if let Some(renderer) = &mut self.window_host.renderer {
                renderer.set_background(if self.window_host.flags.is_settings_window {
                    self.theme_state.palette.editor_bg
                } else {
                    self.theme_state.palette.frame_bg
                });
            }
            redraw = true;
        }
        if self.theme_state.terminal_palette != next_terminal {
            self.theme_state.terminal_palette = next_terminal;
            self.broadcast_theme();
            redraw = true;
        }
        if redraw {
            self.request_redraw();
        }
        // 即使色板碰巧未变（如系统本身为深色时从固定「深色」切回「跟随系统」），也要同步释放或锁定窗口外观。
        self.apply_window_appearance();
        self.place_traffic_lights();
    }

    /// 按当前配置重新加载字体系统（有渲染器时就地更新，共用字体的窗口同步生效）。
    fn apply_fonts(&mut self) -> Result<(), String> {
        let fonts = build_font_set(&self.config);
        let err_msg = |err| {
            crate::i18n::tr_fmt!(
                "加载字体失败：{err}",
                "Failed to load fonts: {err}"
            )
        };
        match &mut self.window_host.renderer {
            Some(renderer) => renderer.set_fonts(&fonts).map_err(err_msg)?,
            None => {
                self.window_host.font_system = FontSystem::new(&fonts).map_err(err_msg)?;
            }
        }
        Ok(())
    }

    /// 当前界面缩放倍数（`ui_zoom` 百分比换算，默认 `1.0`）。
    pub(crate) fn ui_zoom_factor(&self) -> f32 {
        f32::from(self.config.ui_zoom.unwrap_or(100)) / 100.0
    }

    /// 采用新配置；`reload_fonts` 为 `false` 时（跨窗口同步且源窗口已就地重载共享 `FontSystem`）仅标记本窗口渲染器失效而不重复加载字体。
    pub(crate) fn adopt_config(&mut self, config: SharedConfig, reload_fonts: bool) {
        let fonts_changed = self.prefs_state.settings_sync.applied_config.ui_font != config.ui_font
            || self.prefs_state.settings_sync.applied_config.ui_font_weight != config.ui_font_weight
            || self.prefs_state.settings_sync.applied_config.terminal_font != config.terminal_font
            || self.prefs_state.settings_sync.applied_config.terminal_font_weight != config.terminal_font_weight
            || self.prefs_state.settings_sync.applied_config.editor_font != config.editor_font
            || self.prefs_state.settings_sync.applied_config.editor_font_weight != config.editor_font_weight
            || self.prefs_state.settings_sync.applied_config.editor_font_features != config.editor_font_features
            || self.prefs_state.settings_sync.applied_config.terminal_font_features != config.terminal_font_features
            || self.prefs_state.settings_sync.applied_config.language != config.language;
        let zoom_changed = self.prefs_state.settings_sync.applied_config.ui_zoom != config.ui_zoom;
        let turned_off_restore_output = self.prefs_state.settings_sync.applied_config.terminal_restore_output != Some(false)
            && config.terminal_restore_output == Some(false);
        crate::i18n::apply_choice(config.language.as_ref());
        self.prefs_state.settings_sync.applied_config = config.clone();
        self.config = config;
        if zoom_changed {
            self.ime.last_cursor = None;
        }
        if turned_off_restore_output {
            self.stop_terminal_outputs();
        }
        if fonts_changed {
            if reload_fonts {
                let _ = self.apply_fonts();
            } else if let Some(renderer) = &mut self.window_host.renderer {
                renderer.invalidate();
            }
        }
        self.rebuild_view_fonts();
        let zoom = self.ui_zoom_factor();
        if let Some(renderer) = &mut self.window_host.renderer {
            renderer.set_zoom(zoom);
            self.window_host.window_geometry.window_size = renderer.logical_size();
        }
        if self.window_host.flags.is_settings_window
            && let Some(window) = &self.window_host.window
        {
            let (min_w, min_h) = settings_window_min(zoom);
            window.set_min_inner_size(Some(winit::dpi::LogicalSize::new(min_w, min_h)));
        }
        if self.focus
            != Focus::SettingsField(settings::SettingsTextField::TerminalFontFeatures)
        {
            self.settings
                .terminal_font_features
                .set_text(self.config.terminal_font_features.as_deref().unwrap_or(""));
        }
        self.settings.invalidate_backdrop();
        self.measure_fonts();
        self.place_traffic_lights();
        self.refresh_palette();
        self.sync_terminal_sizes();
        self.request_redraw();
    }

    /// 当前渲染器是否以透明画布绘制（逐像素透明或 Wayland 圆角裁剪；尚未创建渲染器时回退到偏好判断）。
    pub(crate) fn renderer_is_transparent(&self) -> bool {
        self.window_host
            .renderer
            .as_ref()
            .map_or_else(|| self.per_pixel_transparent(), |renderer| renderer.is_transparent())
    }

    /// 当前窗口是否启用逐像素背景透明合成（双端统一逻辑）：
    /// 仅当「毛玻璃背景 / 背景透明」不为 `Off` 且不透明度 `< 100%` 时生效（Linux 仅限 Wayland）。
    pub(crate) fn per_pixel_transparent(&self) -> bool {
        let enabled = self.prefs_state.prefs.window_vibrancy != settings::WindowVibrancyMode::Off
            && self.prefs_state.prefs.window_alpha() < 0.999;
        #[cfg(target_os = "macos")]
        {
            enabled
        }
        #[cfg(all(unix, not(target_os = "macos")))]
        {
            enabled
                && self
                    .window_host
                    .window
                    .as_ref()
                    .is_some_and(|w| crate::wayland::is_wayland(w))
        }
        #[cfg(not(unix))]
        {
            let _ = enabled;
            false
        }
    }

    /// 当前窗口的终端窗格（或设置窗右侧内容区）是否也透出背景（双端统一）：
    /// 选「外框（`Chrome`）」时仅顶栏/侧栏/外框透出背景、终端窗格保持实色；
    /// 选「整窗（`Whole`）」且启用透明时整窗透出背景。
    pub(crate) fn translucent_panes(&self) -> bool {
        self.per_pixel_transparent()
            && self.prefs_state.prefs.window_vibrancy == settings::WindowVibrancyMode::Whole
    }

    /// 返回窗口外框底色：逐像素透明模式下按不透明度带 alpha，其余模式保持不透明 `frame_bg`。
    pub(crate) fn chrome_frame_bg(&self) -> Color {
        if self.per_pixel_transparent() {
            self.theme_state.palette.frame_bg.alpha(self.prefs_state.prefs.window_alpha())
        } else {
            self.theme_state.palette.frame_bg
        }
    }

    /// 返回终端窗格/设置右侧底色：外框模式或 100% 不透明度下保持实色，整窗/关闭毛玻璃且 `< 100%` 时带 alpha。
    pub(crate) fn pane_surface_bg(&self, editor_bg: Color) -> Color {
        if self.translucent_panes() {
            editor_bg.alpha(self.prefs_state.prefs.window_alpha())
        } else {
            editor_bg
        }
    }

    /// Wayland 浮动窗口是否启用客户端透明圆角裁剪（最大化/全屏时关闭，切回不透明快路径）。
    pub(crate) fn uses_wayland_rounded_corners(&self) -> bool {
        #[cfg(all(unix, not(target_os = "macos")))]
        {
            self.window_host
                .window
                .as_ref()
                .is_some_and(|w| {
                    crate::wayland::is_wayland(w)
                        && !w.is_maximized()
                        && w.fullscreen().is_none()
                })
        }
        #[cfg(not(all(unix, not(target_os = "macos"))))]
        {
            false
        }
    }

    /// 应用当前窗口的透明度、外观模式与 macOS 毛玻璃效果。
    pub(crate) fn apply_window_appearance(&mut self) {
        let transparent = self.per_pixel_transparent() || self.uses_wayland_rounded_corners();
        if let Some(renderer) = &mut self.window_host.renderer {
            renderer.set_transparent(transparent);
        }
        #[cfg(target_os = "macos")]
        if let Some(window) = &self.window_host.window {
            let follow_system = self.config.theme.unwrap_or(ThemeChoice::Auto) == ThemeChoice::Auto;
            let (opacity, vibrancy) = if transparent {
                (
                    self.prefs_state.prefs.window_opacity,
                    self.prefs_state.prefs.window_vibrancy,
                )
            } else {
                (100, settings::WindowVibrancyMode::Off)
            };
            crate::macos::apply_window_appearance(
                window,
                opacity,
                vibrancy,
                follow_system,
                self.theme_state.palette.dark,
            );
        }
    }

    /// 应用从桌面环境读取到的窗口控制按钮排布（GTK/GNOME `button-layout`）。
    #[cfg(not(target_os = "macos"))]
    pub(crate) fn adopt_window_controls(
        &mut self,
        controls: crate::linux_chrome::WindowControls,
    ) {
        if self.window_host.platform_state.window_controls != controls {
            self.window_host.platform_state.window_controls = controls;
            self.request_redraw();
        }
    }

    /// 桌面 GTK/GNOME 系统字体变化后，若当前未手动覆盖界面或终端字体则重新加载字体集并刷新网格度量。
    #[cfg(not(target_os = "macos"))]
    pub(crate) fn adopt_system_fonts(&mut self, reload_shared: bool) {
        if self.config.ui_font.is_some()
            && self.config.terminal_font.is_some()
            && self.config.editor_font.is_some()
        {
            return;
        }
        if reload_shared {
            let _ = self.apply_fonts();
        } else if let Some(renderer) = &mut self.window_host.renderer {
            renderer.invalidate();
        }
        self.measure_fonts();
        self.sync_terminal_sizes();
        self.request_redraw();
    }

    /// 采用外壳广播的共享快捷键表（多窗口零拷贝共享 `Arc<ShortcutMap>`）。
    pub(crate) fn adopt_shortcuts(&mut self, shortcuts: Arc<shortcuts::ShortcutMap>) {
        self.prefs_state.shortcuts = shortcuts;
        self.request_redraw();
    }

    /// 采用同步过来的 Tinc 独立偏好并刷新窗口外观与快捷键表。
    pub(crate) fn adopt_prefs(&mut self, prefs: settings::TincPrefs) {
        let height_changed = self.prefs_state.prefs.quick_terminal_height != prefs.quick_terminal_height
            || self.prefs_state.prefs.quick_terminal_position != prefs.quick_terminal_position
            || self.prefs_state.prefs.quick_terminal_width != prefs.quick_terminal_width;
        let line_height_changed = self.prefs_state.prefs.terminal_line_height != prefs.terminal_line_height;
        let padding_changed = self.prefs_state.prefs.terminal_padding != prefs.terminal_padding;
        let shortcuts_changed = self.prefs_state.prefs.shortcuts != prefs.shortcuts
            || self.prefs_state.prefs.quick_terminal_hotkey != prefs.quick_terminal_hotkey;
        let custom_agents_changed = self.prefs_state.prefs.custom_agents != prefs.custom_agents;
        let keep_alive_changed = self.prefs_state.prefs.local_keep_alive != prefs.local_keep_alive;
        let session_history_off = !prefs.session_history;
        self.prefs_state.prefs = prefs;
        if keep_alive_changed {
            self.release_idle_daemon_transports();
        }
        if session_history_off {
            self.tabs_state.agent_panel.session_history.clear_hover();
        }
        if custom_agents_changed {
            self.runtime_caches.remote_collab.cache.clear();
            self.resync_stale_custom_inline_targets();
            self.invalidate_agent_panel_cache();
            if self.settings.custom_agent_rename_idx.is_some() {
                self.settings.clear_custom_agent_rename();
                if self.focus == Focus::SettingsField(settings::SettingsTextField::CustomAgentRename)
                {
                    self.set_focus(Focus::Terminal);
                }
            }
        }
        if self.focus != Focus::SettingsField(settings::SettingsTextField::AgentExtraArgs) {
            self.settings
                .agent_extra_args
                .set_text(&self.prefs_state.prefs.inline_agent_extra_args);
        }
        if shortcuts_changed {
            self.prefs_state.shortcuts = Arc::new(shortcuts::ShortcutMap::from_prefs(&self.prefs_state.prefs));
        }
        if line_height_changed {
            self.rebuild_view_fonts();
            self.measure_fonts();
        }
        if line_height_changed || padding_changed {
            self.sync_terminal_sizes();
        }
        #[cfg(target_os = "macos")]
        if height_changed
            && self.window_host.flags.is_quick_terminal
            && let Some(window) = &self.window_host.window
            && crate::macos::is_window_visible(window)
        {
            crate::macos::resize_quick_window_in_place(
                window,
                self.prefs_state.prefs.quick_terminal_position,
                self.prefs_state.prefs.quick_terminal_width,
                self.prefs_state.prefs.quick_terminal_height,
                self.prefs_state.prefs.quick_terminal_animate,
            );
        }
        let _ = height_changed;
        self.settings.invalidate_backdrop();
        self.apply_window_appearance();
        self.place_traffic_lights();
        self.request_redraw();
    }

    fn rebuild_view_fonts(&mut self) {
        self.theme_state.fonts = ViewFonts::of(&self.config);
        apply_terminal_line_height(&mut self.theme_state.fonts, self.prefs_state.prefs.terminal_line_height);
    }

    /// 根据当前偏好中的行高与内边距缩放刷新字体行高和终端网格尺寸。
    pub(crate) fn refresh_terminal_layout_metrics(&mut self) {
        self.rebuild_view_fonts();
        self.measure_fonts();
        self.sync_terminal_sizes();
    }

    /// 若本机已安装 AI Agent 尚未探测，向外壳发起按需后台异步探测（幂等去重）并开启触发按钮转菊花状态。
    pub(crate) fn ensure_installed_agents_probed(&mut self) {
        self.request_installed_agents_probe(false);
    }

    /// 向外壳请求后台异步探测本机已安装 AI Agent（`force = true` 时忽略缓存强制重扫，供设置页刷新按钮复用）。
    pub(crate) fn request_installed_agents_probe(&mut self, force: bool) {
        if force || !self.runtime_caches.probes.agents_probed {
            if self.runtime_caches.probes.agents_probe_started_at.is_none() {
                self.runtime_caches.probes.agents_probe_started_at = Some(Instant::now());
            }
            self.window_host.shell.request_agents_probe(force);
            self.request_redraw();
        }
    }

    /// 采用外壳后台按需探测到的本机已安装 AI Agent 列表。
    pub(crate) fn adopt_installed_agents(&mut self, agents: Vec<crate::agent::AgentKind>) {
        let was_probing = self.runtime_caches.probes.agents_probe_started_at.take().is_some();
        self.runtime_caches.probes.agents_probed = true;
        self.runtime_caches.probes.installed_agents_mask = crate::agent::installed_agents_mask(&agents);
        self.settings.installed_agents = agents;
        // 探测完成后，活动草稿和切换标签时暂存的草稿都可能从“无目标”变为有目标。
        // 用同一次快照解析并更新两者，避免 stashed 在恢复时还停在旧空态。
        let mut resolved: Vec<(u16, super::inline_agent::InlineAgentTarget, bool, bool)> =
            Vec::new();
        for prompt in self
            .tabs_state.agent_panel.inline_agent
            .active
            .iter()
            .chain(self.tabs_state.agent_panel.inline_agent.stashed.iter())
        {
            if prompt.target_agent.is_some() {
                continue;
            }
            let target = self.resolve_inline_agent_target(prompt.pane_id, prompt.is_remote, None);
            let Some(target) = target else { continue };
            let cwd = self
                .pane_by_id(prompt.pane_id)
                .map(|t| t.cwd.clone())
                .unwrap_or_default();
            let avail = self.can_toggle_continue(Some(&target));
            let default_on = self.default_continue_session(prompt.pane_id, Some(&target), &cwd);
            resolved.push((prompt.pane_id, target, avail, default_on));
        }
        let mut target_changed = false;
        for (pane_id, target, avail, default_on) in resolved {
            let prompt = if let Some(active) = self.tabs_state.agent_panel.inline_agent.active.as_mut()
                && active.pane_id == pane_id
            {
                Some(active)
            } else {
                self.tabs_state.agent_panel.inline_agent
                    .stashed
                    .iter_mut()
                    .find(|prompt| prompt.pane_id == pane_id)
            };
            if let Some(prompt) = prompt {
                prompt.target_agent = Some(target);
                prompt.continue_available = avail;
                prompt.continue_session = default_on;
                target_changed = true;
            }
        }
        if target_changed {
            self.request_redraw();
        }
        if let Some(saved_rect) = self.runtime_caches.probes.pending_new_agent_tab_menu.take()
            && let Some(rect) =
                self.resolve_pending_header_menu(super::HeaderHit::NewAgentTab, saved_rect)
        {
            self.show_new_agent_tab_menu(rect);
        }
        if self
            .tabs_state
            .search_state
            .command_palette
            .as_ref()
            .is_some_and(|p| {
                matches!(
                    p.mode,
                    super::palette::PaletteMode::Connect
                        | super::palette::PaletteMode::SubPicker(
                            super::palette::SubPickerKind::NewAgentTab
                        )
                )
            })
        {
            self.recompute_command_palette();
        }
        if was_probing || self.window_host.flags.is_settings_window || self.settings.open {
            self.request_redraw();
        }
    }

    /// 采用外壳后台按需探测到的「连接到…」就绪结果（`~/.ssh/config` / Docker / Herdr 缓存）。
    pub(crate) fn adopt_connect_ready(&mut self) {
        self.runtime_caches.probes.connect_probed = true;
        self.refresh_palette_after_connect_updated();
        if let Some(pending) = self.runtime_caches.probes.pending_connect_menu.take() {
            match pending {
                super::ui_state::PendingConnectPopup::Header(saved_rect) => {
                    if let Some(rect) =
                        self.resolve_pending_header_menu(super::HeaderHit::ConnectMenu, saved_rect)
                    {
                        self.show_connect_menu(rect);
                    }
                }
                super::ui_state::PendingConnectPopup::TabBar(x, y) => {
                    if self.window_host.flags.focused
                        && !self.window_host.flags.should_close
                        && !self.settings.open
                        && self.window_host.confirm.is_none()
                    {
                        self.show_tab_bar_context_menu(x, y);
                    }
                }
                #[cfg(not(target_os = "macos"))]
                super::ui_state::PendingConnectPopup::AppMenu => {
                    if self.window_host.flags.focused
                        && !self.window_host.flags.should_close
                        && !self.window_host.flags.is_settings_window
                        && !self.settings.open
                        && self.window_host.confirm.is_none()
                        && !self
                            .window_host
                            .popup_menu
                            .as_ref()
                            .is_some_and(|p| p.is_app_menu)
                    {
                        self.open_app_menu();
                    }
                }
            }
            self.request_redraw();
        }
    }

    /// 异步探测就绪后，校验窗口仍处于可弹出菜单的活跃状态，并返回最新的顶栏按钮矩形。
    fn resolve_pending_header_menu(
        &self,
        target: super::HeaderHit,
        saved_rect: cpui_render::Rect,
    ) -> Option<cpui_render::Rect> {
        if !self.window_host.flags.focused || self.window_host.flags.should_close || self.settings.open || self.window_host.confirm.is_some() {
            return None;
        }
        Some(
            self.tabs_state.header_state.header_hits
                .iter()
                .rev()
                .find_map(|&(r, hit)| (hit == target).then_some(r))
                .unwrap_or(saved_rect),
        )
    }

    /// 统一应用 Tinc 独立偏好变更：防抖保存、按需刷新布局外观并跨窗口广播。
    pub(super) fn apply_prefs_change(&mut self, refresh_appearance: bool) {
        if self.prefs_state.prefs.custom_agents != self.prefs_state.settings_sync.base_prefs.custom_agents {
            self.runtime_caches.remote_collab.cache.clear();
            self.resync_stale_custom_inline_targets();
        }
        if self.prefs_state.prefs.local_keep_alive
            != self.prefs_state.settings_sync.base_prefs.local_keep_alive
        {
            self.release_idle_daemon_transports();
            self.spawn_settings_probe(true, true);
        }
        self.schedule_prefs_save();
        if refresh_appearance {
            self.settings.invalidate_backdrop();
            self.refresh_terminal_layout_metrics();
            self.apply_window_appearance();
            self.place_traffic_lights();
        }
        self.notify_settings_changed();
        self.request_redraw();
    }

    /// 提交当前持有焦点的设置页单行输入框（附加 CLI 参数、自定义 Agent 重命名、终端字体特性等）。
    pub(super) fn commit_active_settings_field(&mut self) {
        if self.focus == Focus::SettingsField(settings::SettingsTextField::AgentExtraArgs) {
            self.commit_agent_extra_args();
        } else if self.focus
            == Focus::SettingsField(settings::SettingsTextField::TerminalFontFeatures)
        {
            self.commit_terminal_font_features();
        } else if self.focus
            == Focus::SettingsField(settings::SettingsTextField::CustomAgentRename)
        {
            self.commit_custom_agent_rename();
        } else if matches!(
            self.focus,
            Focus::SettingsField(settings::SettingsTextField::StepperValue(_))
        ) {
            self.commit_stepper_value();
        }
    }

    /// 提交设置页自定义 Agent 行内重命名并同步刷新偏好与边栏快照。
    pub(super) fn commit_custom_agent_rename(&mut self) {
        let rename_target = self.settings.custom_agent_rename_idx.and_then(|idx| {
            self.prefs_state
                .prefs
                .custom_agents
                .get(idx)
                .map(|a| (idx, a.name.clone()))
        });
        if settings::commit_custom_agent_rename_in(
            &mut self.settings,
            &mut self.prefs_state.prefs,
        ) {
            if let Some((idx, old_name)) = rename_target {
                let new_name = self
                    .prefs_state
                    .prefs
                    .custom_agents
                    .get(idx)
                    .map(|a| a.name.clone());
                self.sync_last_inline_agent_on_custom_change(&old_name, new_name.as_deref());
            }
            self.invalidate_agent_panel_cache();
            self.apply_prefs_change(true);
        }
    }

    /// 提交设置页「附加 CLI 参数」输入框内容并防抖持久化到 `config.json`。
    pub(super) fn commit_agent_extra_args(&mut self) {
        let next = self.settings.agent_extra_args.text().trim().to_owned();
        self.settings.agent_extra_args.set_text(&next);
        if self.prefs_state.prefs.inline_agent_extra_args != next {
            self.prefs_state.prefs.inline_agent_extra_args = next;
            self.apply_prefs_change(false);
        }
    }

    /// 取消设置页「附加 CLI 参数」编辑并还原为当前已保存的值。
    pub(super) fn cancel_agent_extra_args_edit(&mut self) {
        self.settings
            .agent_extra_args
            .set_text(&self.prefs_state.prefs.inline_agent_extra_args);
    }

    /// 提交设置页「终端字体特性」输入框；空值回退为 `None`，无效项目拒绝并还原已保存值。
    pub(super) fn commit_terminal_font_features(&mut self) {
        let raw = self.settings.terminal_font_features.text().trim().to_owned();
        let valid = raw.is_empty()
            || winc_config::parse_font_features(Some(raw.as_str())).len()
                == raw.split(',').count();
        if !valid {
            self.cancel_terminal_font_features_edit();
            return;
        }
        self.settings.terminal_font_features.set_text(&raw);
        let next = (!raw.is_empty()).then_some(raw);
        if self.config.terminal_font_features != next {
            self.config.terminal_font_features = next;
            self.save_config();
        }
    }

    /// 取消设置页「终端字体特性」编辑并还原为当前已保存的值。
    pub(super) fn cancel_terminal_font_features_edit(&mut self) {
        let current = self.config.terminal_font_features.clone().unwrap_or_default();
        self.settings.terminal_font_features.set_text(&current);
    }

    /// 提交字重步进数值直接编辑；不是数字或超出范围时保留原来的字重并退出编辑。
    pub(super) fn commit_stepper_value(&mut self) {
        let Some(key) = self.settings.stepper_value_key else {
            return;
        };
        let raw = self.settings.stepper_value.text().trim().to_owned();
        self.settings.clear_stepper_value_edit();
        let weight = raw
            .parse::<f32>()
            .ok()
            .filter(|weight| Config::FONT_WEIGHT_RANGE.contains(weight))
            .map(|weight| weight.round() as u16);
        if let Some(weight) = weight
            && key.set_font_weight(&mut self.config, weight)
        {
            self.save_config();
            return;
        }
        self.request_redraw();
    }

    /// 应用本窗口的配置变更并广播给其他窗口；`config.json` 由外壳权威快照合并后统一原子写回。
    pub(super) fn save_config(&mut self) {
        let cfg = self.config.clone();
        self.adopt_config(cfg, true);
        self.runtime_caches.timers.config_save_due = Some(Instant::now() + CONFIG_SAVE_DELAY);
        self.notify_settings_changed();
    }

    /// 捕获当前设置及上次同步基线，生成一份自包含的设置变更快照（并递增本窗口变更序号）。
    fn build_settings_change(&mut self) -> crate::app::SettingsChange {
        let seq = self.prefs_state.settings_sync.change_seq.wrapping_add(1);
        self.prefs_state.settings_sync.change_seq = seq;
        crate::app::SettingsChange {
            window_key: self.window_host.window_key,
            change_seq: seq,
            base_rev: self.prefs_state.settings_sync.base_rev,
            config: self.config.clone(),
            prefs: self.prefs_state.prefs.clone(),
            base_config: self.prefs_state.settings_sync.base_config.clone(),
            base_prefs: self.prefs_state.settings_sync.base_prefs.clone(),
            shared_history: crate::app::state::SharedUiState {
                search_history: self.tabs_state.search_state.shared_history.search_history.clone(),
                recent_remotes: self.tabs_state.search_state.shared_history.recent_remotes.clone(),
                recent_ssh_targets: self.tabs_state.search_state.shared_history.recent_ssh_targets.clone(),
                recent_local_dirs: self.tabs_state.search_state.shared_history.recent_local_dirs.clone(),
                last_update_check_secs: self.tabs_state.search_state.shared_history.last_update_check_secs,
                agent_setup_prompted: self.tabs_state.search_state.shared_history.agent_setup_prompted,
                last_inline_agent: self.tabs_state.search_state.shared_history.last_inline_agent.clone(),
            },
            base_shared_history: self.prefs_state.settings_sync.base_shared_history.clone(),
            installed_agents: self.settings.installed_agents.clone(),
            agents_ready: self.runtime_caches.probes.agents_probed
                && self.runtime_caches.probes.agents_probe_started_at.is_none(),
            source_has_renderer: self.window_host.renderer.is_some(),
        }
    }

    /// 捕获当前设置及上次同步基线，生成自包含的设置变更提交给外壳权威快照。
    pub(crate) fn notify_settings_changed(&mut self) {
        let change = self.build_settings_change();
        self.window_host.shell.notify_settings(Box::new(change));
    }

    /// 若本窗口存在尚未送达外壳的本地设置 delta，则构造一份新的自包含变更快照（含新序号）。
    ///
    /// 供关窗/退出前的权威补提交使用：外壳广播会以权威快照覆盖窗口本地状态，必须先把
    /// 所有窗口的待提交 delta 捕获下来，再逐个交给外壳合并。
    pub(crate) fn pending_settings_change(&mut self) -> Option<Box<crate::app::SettingsChange>> {
        let dirty = {
            let sync = &self.prefs_state.settings_sync;
            let shared = &self.tabs_state.search_state.shared_history;
            self.config.as_ref() != sync.base_config.as_ref()
                || self.prefs_state.prefs != sync.base_prefs
                || shared.search_history != sync.base_shared_history.search_history
                || shared.recent_remotes != sync.base_shared_history.recent_remotes
                || shared.recent_ssh_targets != sync.base_shared_history.recent_ssh_targets
                || shared.recent_local_dirs != sync.base_shared_history.recent_local_dirs
                || shared.last_update_check_secs != sync.base_shared_history.last_update_check_secs
                || shared.agent_setup_prompted != sync.base_shared_history.agent_setup_prompted
                || shared.last_inline_agent != sync.base_shared_history.last_inline_agent
        };
        dirty.then(|| Box::new(self.build_settings_change()))
    }

    /// 外壳提交权威设置后，记录本窗口已同步到的版本与基准快照。
    pub(crate) fn record_settings_synced(
        &mut self,
        rev: u64,
        config: &SharedConfig,
        prefs: &crate::app::settings::TincPrefs,
        shared_history: &crate::app::state::SharedUiState,
    ) {
        self.prefs_state.settings_sync.base_rev = rev;
        self.prefs_state.settings_sync.base_config = config.clone();
        self.prefs_state.settings_sync.base_prefs = prefs.clone();
        self.prefs_state.settings_sync.base_shared_history = shared_history.clone();
    }

    /// 标记 Tinc 独立偏好已变更（保留防抖计时器字段；实际落盘由外壳权威快照统一完成）。
    pub(super) fn schedule_prefs_save(&mut self) {
        self.runtime_caches.timers.prefs_save_due = Some(Instant::now() + CONFIG_SAVE_DELAY);
    }

    /// 提交当前设置输入框，并排空外壳权威配置的待写快照与异步写盘队列。
    ///
    /// 窗口不再从自身本地快照写 `config.json`：权威合并后的快照由 `sync_settings_change`
    /// 统一投递，关闭/退出前由 `flush_settings_authority` 先补提交窗口尚未送达的本地 delta。
    pub(crate) fn flush_pending_config_saves(&mut self) {
        self.commit_active_settings_field();
        self.runtime_caches.timers.config_save_due = None;
        self.runtime_caches.timers.prefs_save_due = None;
        crate::app::settings::prefs::flush_canonical_save();
    }

    /// 打开全局配置文件（`config.json`）；文件尚未创建时按当前权威快照创建后再交由系统默认编辑器打开。
    pub(super) fn open_config_file(&mut self) {
        self.flush_pending_config_saves();
        let Some(path) = crate::paths::config_path() else {
            return;
        };
        if !path.exists()
            && crate::app::settings::prefs::write_canonical_config(
                &path,
                &self.config,
                &winc_config::Config::default(),
                &self.prefs_state.prefs,
            )
            .is_err()
        {
            if let Some(parent) = path.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            let _ = crate::paths::write_atomic(&path, "{}\n", false);
        }
        links::open_paths_with_system(&[path]);
    }
}

/// 构造 `tinc-app` 所用的字体集合（与 Winc `font_set` 保持一致的默认等宽回退与 CJK 语言提示）。
pub fn build_font_set(config: &Config) -> FontSet {
    let mut mono = configured_fonts(&config.editor_font);
    #[cfg(not(target_os = "macos"))]
    let mut ui = configured_fonts(&config.ui_font);
    #[cfg(target_os = "macos")]
    let ui = configured_fonts(&config.ui_font);
    let terminal = configured_fonts(&config.terminal_font);
    let terminal = if terminal == mono {
        Vec::new()
    } else {
        terminal
    };
    #[cfg(not(target_os = "macos"))]
    if !cfg!(test) {
        let sys = crate::linux_chrome::current_system_fonts();
        if ui.is_empty()
            && let Some(family) = sys.ui
        {
            ui.push(FontSpec::Name(family));
        }
        if mono.is_empty()
            && let Some(family) = sys.mono
        {
            mono.push(FontSpec::Name(family));
        }
    }
    mono.extend(preferred_mono());
    let mut fonts = FontSet::default();
    fonts.mono = mono;
    fonts.ui = ui;
    fonts.weights.ui = FontWeight(
        config
            .ui_font_weight
            .unwrap_or(settings::DEFAULT_FONT_WEIGHT),
    );
    fonts.weights.mono = FontWeight(
        config
            .editor_font_weight
            .unwrap_or(settings::DEFAULT_FONT_WEIGHT),
    );
    fonts.cjk_language = (!cfg!(test))
        .then(crate::i18n::cjk_language)
        .flatten()
        .map(str::to_owned);
    let mono_features = configured_font_features(&config.editor_font_features);
    fonts.features.mono = mono_features.clone();
    let weight = config
        .terminal_font_weight
        .or(config.editor_font_weight)
        .unwrap_or(settings::DEFAULT_FONT_WEIGHT);
    let mut stack = FontStack::monospaced(terminal).weight(FontWeight(weight));
    let terminal_features = match &config.terminal_font_features {
        Some(_) => configured_font_features(&config.terminal_font_features),
        None => mono_features,
    };
    if !terminal_features.is_empty() {
        stack = stack.features(terminal_features);
    }
    let _ = fonts.add(stack);
    fonts
}

/// 把配置中的 OpenType 字体特性字符串转为渲染层的 [`cpui_render::FontFeature`] 列表。
fn configured_font_features(configured: &Option<String>) -> Vec<cpui_render::FontFeature> {
    winc_config::parse_font_features(configured.as_deref())
        .into_iter()
        .map(|(tag, value)| cpui_render::FontFeature::new(tag, value))
        .collect()
}

/// 返回排在配置等宽字体之后、系统等宽字体之前的首选等宽字体（对齐 Winc `preferred_mono`）。
fn preferred_mono() -> Vec<FontSpec> {
    if !cfg!(target_os = "macos") {
        return Vec::new();
    }
    let home = std::env::var_os("HOME").map(|home| std::path::PathBuf::from(home).join("Library/Fonts"));
    let dirs = home
        .into_iter()
        .chain([std::path::PathBuf::from("/Library/Fonts")]);
    dirs.flat_map(|dir| {
        ["JetBrainsMono-Regular.ttf", "JetBrainsMono[wght].ttf"]
            .map(|file| FontSpec::Path(dir.join(file)))
    })
    .collect()
}

pub(super) fn configured_fonts(configured: &Option<String>) -> Vec<FontSpec> {
    resolve_font_list(configured.as_deref())
        .into_iter()
        .map(|req| match req {
            winc_config::FontRequest::Name(name) => FontSpec::Name(name),
            winc_config::FontRequest::Path(path) => FontSpec::Path(path),
        })
        .collect()
}

/// Tinc 精选的 4 深 + 4 浅内置主题（风格差异最大化：现代默认冷灰、经典开发、高对比极简、暖调纸感）。
pub(crate) const CURATED_DARK_THEMES: &[&str] = &[
    "winc-night",
    "ember",
    "veil-night",
    "veil-umber",
];
pub(crate) const CURATED_LIGHT_THEMES: &[&str] = &[
    "winc-day",
    "winc-paper",
    "vermilion",
    "veil-snow",
];

/// 按明暗模式读取当前配置的主题 ID。
pub(crate) fn configured_theme_id(config: &Config, dark: bool) -> Option<&str> {
    if dark {
        config.dark_theme.as_deref()
    } else {
        config.light_theme.as_deref()
    }
}

/// 按明暗模式写入当前配置的主题 ID。
pub(crate) fn set_configured_theme_id(config: &mut Config, dark: bool, id: Option<String>) {
    if dark {
        config.dark_theme = id;
    } else {
        config.light_theme = id;
    }
}

/// 判断主题条目是否应在 Tinc 的主题选择器（设置页 / 命令面板）中展示：
/// - 精选的 4 深 + 4 浅内置主题始终展示；
/// - 用户自定义主题（`path().is_some()`）始终展示；
/// - 若用户现有配置正使用未入选的旧内置主题，临时保留当前项以维持选中态兼容。
pub(crate) fn is_visible_theme_entry(
    entry: &crate::theme::ThemeEntry,
    dark: bool,
    active_id: Option<&str>,
) -> bool {
    if entry.path().is_some() {
        return true;
    }
    let curated = if dark {
        CURATED_DARK_THEMES
    } else {
        CURATED_LIGHT_THEMES
    };
    curated.contains(&entry.id.as_ref()) || active_id == Some(entry.id.as_ref())
}

/// 零堆分配迭代 Tinc 可见主题列表，返回 `(Themes 原始索引, &ThemeEntry)`。
pub(crate) fn visible_theme_entries<'a>(
    themes: &'a Themes,
    dark: bool,
    active_id: Option<&'a str>,
) -> impl Iterator<Item = (usize, &'a crate::theme::ThemeEntry)> + 'a {
    themes
        .list(dark)
        .iter()
        .enumerate()
        .filter(move |(_, entry)| is_visible_theme_entry(entry, dark, active_id))
}

pub(super) fn palette_for(config: &Config, themes: &Themes, dark: bool) -> Arc<Palette> {
    let id = configured_theme_id(config, dark);
    let idx = themes.index(dark, id);
    Arc::clone(&themes.list(dark)[idx].palette)
}

/// 按 `terminal.theme` 计算终端窗格区域配色；设为 `Auto` 时跟随应用明暗模式 `app_dark`。
pub(crate) fn terminal_palette_for(
    config: &Config,
    themes: &Themes,
    app_dark: bool,
) -> Arc<Palette> {
    let dark = match config.terminal_theme.unwrap_or(ThemeChoice::Auto) {
        ThemeChoice::Dark => true,
        ThemeChoice::Light => false,
        ThemeChoice::Auto => app_dark,
    };
    palette_for(config, themes, dark)
}

#[cfg(test)]
mod tests {
    use cpui_render::FontFeature;
    use winc_config::Config;

    use super::build_font_set;

    #[test]
    fn build_font_set_inherits_or_overrides_terminal_font_features() {
        let mut cfg = Config::default();
        cfg.editor_font_features = Some("ss01, zero, -calt".to_owned());
        let inherited = build_font_set(&cfg);
        let expected = vec![
            FontFeature::new(*b"ss01", 1),
            FontFeature::new(*b"zero", 1),
            FontFeature::new(*b"calt", 0),
        ];
        assert_eq!(inherited.features.mono, expected);
        assert_eq!(inherited.stacks[0].features, expected);

        cfg.terminal_font_features = Some(String::new());
        let cleared = build_font_set(&cfg);
        assert_eq!(cleared.features.mono, expected);
        assert!(cleared.stacks[0].features.is_empty());

        cfg.terminal_font_features = Some("cv01=2".to_owned());
        let overridden = build_font_set(&cfg);
        assert_eq!(overridden.features.mono, expected);
        assert_eq!(
            overridden.stacks[0].features,
            vec![FontFeature::new(*b"cv01", 2)]
        );
    }
}
