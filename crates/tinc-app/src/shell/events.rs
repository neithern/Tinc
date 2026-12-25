//! `winit::application::ApplicationHandler` 事件分发（窗口事件、自定义事件、菜单与空闲调度）。

use std::sync::Arc;

use winit::application::ApplicationHandler;
use winit::event::{Ime, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow};
use winit::window::WindowId;

use super::{TincEvent, TincShell, take_focused_pending_window};
use crate::menu::MenuCommand;

/// 窗口移除后兜底焦点的候选类别（优先级：普通终端 > 其他终端 > 任意剩余窗口）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FocusSlotKind {
    Normal,
    Terminal,
    Other,
}

fn focus_slot_kind(slot: &super::WindowSlot) -> FocusSlotKind {
    if slot.is_open_normal() {
        FocusSlotKind::Normal
    } else if slot.is_open_terminal() {
        FocusSlotKind::Terminal
    } else {
        FocusSlotKind::Other
    }
}

/// 移除已关闭窗口后选择兜底焦点，避免 `focused_key` 指向已不存在的窗口。
fn pick_fallback_focus(
    slots: impl IntoIterator<Item = (u32, FocusSlotKind)>,
) -> Option<u32> {
    let slots: Vec<_> = slots.into_iter().collect();
    slots
        .iter()
        .find(|(_, kind)| *kind == FocusSlotKind::Normal)
        .or_else(|| {
            slots
                .iter()
                .find(|(_, kind)| *kind == FocusSlotKind::Terminal)
        })
        .or_else(|| slots.first())
        .map(|(key, _)| *key)
}

impl TincShell {
    fn handle_menu_command(&mut self, event_loop: &ActiveEventLoop, cmd: MenuCommand) {
        match cmd {
            MenuCommand::NewWindow => self.spawn_and_raise_window(event_loop),
            MenuCommand::Settings => {
                if let Some(skey) = self.settings_key
                    && self.focused_key == Some(skey)
                    && let Some(slot) = self.slot_mut(skey)
                    && !slot.app.window_host.flags.should_close
                {
                    slot.app.close_settings();
                } else {
                    self.open_settings_window(event_loop, None);
                }
            }
            MenuCommand::Shortcuts => {
                self.open_settings_window(event_loop, Some(crate::app::settings::Page::Shortcuts));
            }
            MenuCommand::AddCustomAgent => {
                self.open_add_custom_agent_window(event_loop);
            }
            MenuCommand::OpenGitHub => {
                crate::app::open_url(&crate::app::update::repo_url());
            }
            MenuCommand::About => {
                self.open_settings_window(event_loop, Some(crate::app::settings::Page::About));
            }
            MenuCommand::ReleaseNotes => {
                if let Some(app) = self.target_window_mut() {
                    app.open_release_notes();
                } else {
                    crate::app::open_url(&crate::app::update::release_tag_url(
                        winc_version::VERSION,
                    ));
                }
            }
            MenuCommand::MoveTabToNewWindow(idx) => {
                self.move_tab_to_new_window(event_loop, idx);
            }
            MenuCommand::MoveTabToWindow(target_key) => {
                self.move_tab_to_window(event_loop, target_key);
            }
            MenuCommand::NextAttention => self.jump_next_attention(),
            MenuCommand::ToggleQuickTerminal => {
                #[cfg(target_os = "macos")]
                self.toggle_quick_terminal(event_loop);
            }
            MenuCommand::CheckForUpdates => {
                if self.focused_key.is_some()
                    && self.focused_key == self.settings_key
                    && let Some(sk) = self.settings_key
                    && let Some(slot) = self.windows.iter_mut().find(|s| s.key == sk)
                    && slot.app.settings.page != crate::app::settings::Page::About
                {
                    slot.app
                        .open_settings_page(Some(crate::app::settings::Page::About));
                }
                let suppress_toast = self.is_settings_focused();
                self.with_update_host(|app| {
                    app.start_update_check_with(true, suppress_toast);
                });
            }
            other => {
                if self.focused_key.is_some() && self.focused_key == self.settings_key {
                    if matches!(other, MenuCommand::Find)
                        && let Some(app) = self.target_window_mut()
                    {
                        app.set_focus(crate::app::Focus::SettingsField(
                            crate::app::settings::SettingsTextField::Search,
                        ));
                        app.request_redraw();
                        return;
                    }
                    if !other.is_settings_window_command() {
                        return;
                    }
                }
                let target = if other.is_settings_window_command() {
                    self.target_window_mut()
                } else {
                    self.terminal_window_mut()
                };
                if let Some(app) = target {
                    app.execute_menu_command(other);
                }
            }
        }
    }
}

impl ApplicationHandler<TincEvent> for TincShell {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.windows.is_empty() {
            if let Some(focused_win) =
                take_focused_pending_window(&mut self.pending_windows, self.initial_focused)
            {
                if let Some(key) =
                    self.spawn_window_inner(event_loop, false, Some(focused_win), false)
                {
                    self.raise_window(key);
                }
                if !self.pending_windows.is_empty() {
                    let _ = self.proxy.send_event(TincEvent::RestoreNextWindow);
                }
            } else {
                self.spawn_window(event_loop);
            }
        }
        if !self.initial_open_targets.is_empty() {
            let targets = std::mem::take(&mut self.initial_open_targets);
            let _ = self.proxy.send_event(TincEvent::OpenTargets(targets));
        }
        if !self.menus_installed {
            self.menus_installed = true;
            #[cfg(target_os = "macos")]
            {
                let proxy = self.proxy.clone();
                crate::macos::install_menus(Arc::clone(&self.shortcuts), move |cmd| {
                    let _ = proxy.send_event(TincEvent::MenuCommand(cmd));
                });
                let hotkey_proxy = self.proxy.clone();
                let quick_chord = self
                    .shortcuts
                    .chord(crate::app::shortcuts::ShortcutAction::ToggleQuickTerminal);
                let _ = crate::macos::install_quick_hotkey(quick_chord, move || {
                    let _ = hotkey_proxy.send_event(TincEvent::ToggleQuickTerminal);
                });
            }
        }
        self.deliver_pending_upgrade_notice();
    }

    fn user_event(&mut self, event_loop: &ActiveEventLoop, event: TincEvent) {
        match event {
            TincEvent::Terminal(key) => {
                if let Some(slot) = self.slot_mut(key)
                    && !slot.app.window_host.flags.should_close
                {
                    slot.app.poll_terminal();
                }
            }
            TincEvent::PrewarmReady(key) => {
                // 仅当首窗已认领并处于 `in_flight_prewarm` 时才取出挂接；
                // 若预热在首窗创建前就已完成，保留在 `prewarmed_transport` 中供 `create_app` 直接认领。
                let transport = if self
                    .in_flight_prewarm
                    .as_ref()
                    .is_some_and(|(pre_key, _)| *pre_key == key)
                {
                    self.in_flight_prewarm
                        .take()
                        .and_then(|(_, slot)| slot.0.lock().unwrap_or_else(|e| e.into_inner()).take())
                } else {
                    None
                };
                if let Some(transport_opt) = transport {
                    let ok = transport_opt.is_some();
                    if let Some(slot) = self.slot_mut(key)
                        && !slot.app.window_host.flags.should_close
                    {
                        slot.app.finish_prewarm(transport_opt);
                    }
                    self.startup_trace.mark(if ok {
                        "pty_prewarm_attached"
                    } else {
                        "pty_prewarm_fallback"
                    });
                }
            }
            TincEvent::ReplayReady {
                window_key,
                pane_id,
                bytes,
            } => {
                if let Some(slot) = self.slot_mut(window_key)
                    && !slot.app.window_host.flags.should_close
                {
                    slot.app.complete_deferred_replay(pane_id, bytes);
                }
            }

            TincEvent::NewWindow => self.spawn_and_raise_window(event_loop),
            TincEvent::OpenSettings(page) => {
                self.open_settings_window(event_loop, page);
            }
            TincEvent::OpenAddCustomAgent => {
                self.open_add_custom_agent_window(event_loop);
            }
            TincEvent::SettingsChanged(change) => {
                self.sync_settings_change(*change);
            }
            TincEvent::SaveState => {
                self.save_all_windows();
            }
            TincEvent::Quit => {
                self.prepare_app_exit();
                event_loop.exit();
            }
            TincEvent::MenuCommand(cmd) => {
                self.handle_menu_command(event_loop, cmd);
            }
            TincEvent::Ipc(req, reply) => {
                self.handle_ipc(req, reply, event_loop);
            }
            #[cfg(target_os = "macos")]
            TincEvent::NativeText(key, text) => {
                if let Some(slot) = self.slot_mut(key)
                    && !slot.app.window_host.flags.should_close
                {
                    slot.app.on_ime_commit(&text);
                }
            }
            TincEvent::OpenTargets(targets) => {
                if !self.windows.iter().any(super::WindowSlot::is_open_normal) {
                    self.spawn_window(event_loop);
                }
                if let Some(key) = self.active_normal_window_key() {
                    if let Some(slot) = self.slot_mut(key) {
                        slot.app.open_targets(&targets);
                    }
                    self.raise_window(key);
                }
            }
            #[cfg(target_os = "linux")]
            TincEvent::ActivateInstance {
                targets,
                activation_token,
            } => {
                if !self.windows.iter().any(super::WindowSlot::is_open_normal) {
                    self.spawn_window(event_loop);
                }
                if let Some(key) = self.active_normal_window_key() {
                    if !targets.is_empty()
                        && let Some(slot) = self.slot_mut(key)
                    {
                        slot.app.open_targets(&targets);
                    }
                    if let Some(token) = activation_token
                        && let Some(slot) = self.slot(key)
                        && let Some(win) = slot.app.window_host.window.as_ref()
                        && crate::wayland::is_wayland(win)
                    {
                        let _ = crate::wayland::activate(
                            win,
                            winit::window::ActivationToken::from_raw(token),
                        );
                    }
                    self.raise_window(key);
                }
            }
            #[cfg(all(unix, not(target_os = "macos")))]
            TincEvent::WaylandDroppedFiles {
                surface_id,
                pos,
                paths,
            } => {
                if paths.is_empty() {
                    return;
                }
                let target_key = surface_id
                    .and_then(|sid| {
                        self.windows.iter().find_map(|s| {
                            let win = s.app.window_host.window.as_ref()?;
                            (s.is_open_normal()
                                && crate::wayland_dnd::window_surface_id(win) == Some(sid))
                            .then_some(s.key)
                        })
                    })
                    .or_else(|| self.active_normal_window_key());
                if let Some(key) = target_key
                    && let Some(slot) = self.slot_mut(key)
                {
                    let zoom = slot.app.ui_zoom_factor();
                    slot.app.pointer.input_state.mouse = (pos.0 / zoom, pos.1 / zoom);
                    for path in &paths {
                        slot.app.on_dropped_file(path);
                    }
                }
            }
            #[cfg(target_os = "macos")]
            TincEvent::ShellCommandDone(key, done) => {
                if let Some(slot) = self.slot_mut(key)
                    && !slot.app.window_host.flags.should_close
                {
                    slot.app.on_shell_command_done(done);
                }
            }
            #[cfg(target_os = "macos")]
            TincEvent::ToggleQuickTerminal => {
                self.toggle_quick_terminal(event_loop);
            }
            #[cfg(target_os = "macos")]
            TincEvent::RepositionTrafficLights(key) => {
                if let Some(slot) = self.slot_mut(key)
                    && !slot.app.window_host.flags.should_close
                {
                    slot.app.place_traffic_lights();
                    slot.app.request_redraw();
                }
            }
            TincEvent::PostUpgradeNotice(msg) => {
                self.pending_upgrade_notice = Some(msg);
                self.deliver_pending_upgrade_notice();
            }
            TincEvent::UpdateStateChanged(state) => {
                self.update_state = state.clone();
                for slot in &mut self.windows {
                    slot.app.adopt_update_state(state.clone());
                }
            }
            TincEvent::InstallUpdate(version, release_url) => {
                let suppress_toast = self.is_settings_focused();
                self.with_update_host(|app| {
                    app.start_update_download_with(version, release_url, suppress_toast);
                });
            }
            TincEvent::RelaunchApp(app_path) => {
                self.prepare_app_exit();
                #[cfg(target_os = "macos")]
                if let Some(path_str) = app_path.to_str() {
                    let _ = std::process::Command::new("sh")
                        .args(["-c", "sleep 0.3 && open -n \"$1\"", "_", path_str])
                        .spawn();
                }
                #[cfg(all(unix, not(target_os = "macos")))]
                if let Some(path_str) = app_path.to_str() {
                    use std::process::{Command, Stdio};
                    let _ = Command::new("/bin/sh")
                        .args([
                            "-c",
                            "sleep 0.3; exec \"$1\" >/dev/null 2>&1 </dev/null",
                            "_",
                            path_str,
                        ])
                        .stdin(Stdio::null())
                        .stdout(Stdio::null())
                        .stderr(Stdio::null())
                        .spawn();
                }
                #[cfg(not(unix))]
                let _ = app_path;
                event_loop.exit();
                return;
            }
            TincEvent::ShellsDetected(shells) => {
                self.shells_probing = false;
                self.shells = Some(shells.clone());
                for slot in &mut self.windows {
                    slot.app.runtime_caches.probes.shells = shells.clone();
                    slot.app.runtime_caches.probes.shells_probed = true;
                    slot.app.refresh_palette_after_shells_probed();
                    if slot.app.window_host.flags.is_settings_window || slot.app.settings.open {
                        slot.app.request_redraw();
                    }
                }
            }
            TincEvent::ProbeShells => {
                self.trigger_shells_probe();
            }
            TincEvent::InstalledAgentsDetected(agents) => {
                self.agents_probing = false;
                self.installed_agents = Some(agents.clone());
                for slot in &mut self.windows {
                    slot.app.adopt_installed_agents(agents.clone());
                }
            }
            TincEvent::ProbeInstalledAgents(force) => {
                self.trigger_agents_probe(force);
            }
            TincEvent::ProbeConnectMenu => {
                self.trigger_connect_probe();
            }
            TincEvent::ConnectMenuReady(hc_avail) => {
                self.connect_probing = false;
                if let Some(available) = hc_avail {
                    self.hc_probed = true;
                    self.hc_available = available;
                }
                for slot in &mut self.windows {
                    slot.app.adopt_connect_ready(hc_avail);
                }
            }
            TincEvent::ThemesLoaded(themes) => {
                self.custom_themes_loading = false;
                self.custom_themes_loaded = true;
                self.themes = Arc::clone(&themes);
                for slot in &mut self.windows {
                    slot.app.theme_state.themes = Arc::clone(&themes);
                    if slot.app.window_host.flags.is_settings_window || slot.app.settings.open {
                        slot.app.request_redraw();
                    }
                }
            }
            TincEvent::RestoreNextWindow => {
                if !self.pending_windows.is_empty() {
                    let next_win = self.pending_windows.remove(0);
                    let prev_focused = self.focused_key;
                    let _ = self.spawn_window_inner(event_loop, false, Some(next_win), true);
                    if let Some(fkey) = prev_focused
                        && self
                            .windows
                            .iter()
                            .any(|s| s.key == fkey && !s.app.window_host.flags.should_close)
                    {
                        self.focused_key = Some(fkey);
                        #[cfg(not(target_os = "macos"))]
                        self.raise_window(fkey);
                    }
                    if !self.pending_windows.is_empty() {
                        let _ = self.proxy.send_event(TincEvent::RestoreNextWindow);
                    }
                }
            }
            #[cfg(not(target_os = "macos"))]
            TincEvent::WindowControlsChanged(controls) => {
                self.window_controls = controls.clone();
                for slot in &mut self.windows {
                    slot.app.adopt_window_controls(controls.clone());
                }
            }
            #[cfg(not(target_os = "macos"))]
            TincEvent::SystemFontsChanged => {
                let mut reloaded = false;
                for slot in &mut self.windows {
                    slot.app.adopt_system_fonts(!reloaded);
                    reloaded = true;
                }
            }
            #[cfg(not(target_os = "macos"))]
            TincEvent::SystemThemeChanged(theme) => {
                for slot in &mut self.windows {
                    slot.app.apply_system_theme(theme);
                }
            }
            #[cfg(not(target_os = "macos"))]
            TincEvent::StartFolderPicked(key, path) => {
                if let Some(slot) = self.slot_mut(key)
                    && !slot.app.window_host.flags.should_close
                {
                    slot.app.apply_picked_start_folder(path);
                }
            }
        }
        self.drop_closed(event_loop);
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, id: WindowId, event: WindowEvent) {
        let Some(pos) = self
            .windows
            .iter()
            .position(|s| s.app.window_host.window.as_ref().is_some_and(|w| w.id() == id))
        else {
            return;
        };
        let key = self.windows[pos].key;
        let closing = self.windows[pos].app.window_host.flags.should_close;
        if matches!(event, WindowEvent::Focused(true)) && !closing {
            self.focused_key = Some(key);
            self.sync_other_window_lists();
        }
        let mut check_all_hidden = false;
        let app = &mut self.windows[pos].app;
        if closing {
            return;
        }
        match event {
            WindowEvent::CloseRequested => {
                app.request_close_window();
            }
            WindowEvent::Moved(_) => {
                app.on_moved();
            }
            WindowEvent::Resized(_) | WindowEvent::ScaleFactorChanged { .. } => {
                app.dismiss_popup();
                app.on_resized();
            }
            WindowEvent::Occluded(occluded) => {
                app.on_occluded(occluded);
                check_all_hidden = occluded;
            }
            WindowEvent::ThemeChanged(theme) => {
                app.apply_system_theme(theme);
                #[cfg(target_os = "macos")]
                let _ = self
                    .proxy
                    .send_event(TincEvent::RepositionTrafficLights(key));
            }
            WindowEvent::Focused(focused) => {
                if !focused {
                    app.dismiss_popup();
                }
                #[cfg(all(unix, not(target_os = "macos")))]
                if let Some(window) = &app.window_host.window {
                    crate::x11::xim::focus(window, focused);
                }
                app.on_focus(focused);
                #[cfg(target_os = "macos")]
                if !focused
                    && Some(key) == self.quick_key
                    && self.prefs.quick_terminal_hide_on_blur
                    && !app.settings.open
                    && app.window_host.confirm.is_none()
                    && let Some(window) = &app.window_host.window
                    && crate::macos::is_window_visible(window)
                {
                    crate::macos::hide_quick_window(
                        window,
                        false,
                        self.prefs.quick_terminal_position,
                        self.prefs.quick_terminal_animate,
                    );
                    app.release_offscreen_caches();
                    if self.focused_key == Some(key) {
                        self.focused_key = None;
                    }
                }
            }
            WindowEvent::ModifiersChanged(mods) => {
                app.on_modifiers_changed(mods.state());
            }
            WindowEvent::DroppedFile(path) => {
                #[cfg(all(unix, not(target_os = "macos")))]
                if let Some(window) = &app.window_host.window
                    && let Some((x, y)) = crate::x11::mouse_location(window)
                {
                    let zoom = app.ui_zoom_factor();
                    app.pointer.input_state.mouse = (x / zoom, y / zoom);
                }
                app.on_dropped_file(&path);
            }
            WindowEvent::KeyboardInput {
                event,
                is_synthetic: false,
                ..
            } => {
                app.track_option_side(&event);
                #[cfg(all(unix, not(target_os = "macos")))]
                let forwarded = app
                    .window_host
                    .window
                    .as_ref()
                    .is_some_and(|window| crate::x11::xim::key(window, &event));
                #[cfg(not(all(unix, not(target_os = "macos"))))]
                let forwarded = false;
                if forwarded {
                    #[cfg(all(unix, not(target_os = "macos")))]
                    app.poll_xim();
                } else {
                    #[cfg(target_os = "macos")]
                    let event = crate::macos::with_inserted_text(event);
                    app.on_key(&event);
                }
            }
            WindowEvent::Ime(Ime::Preedit(text, cursor)) => {
                app.on_ime_preedit(&text, cursor);
            }
            WindowEvent::Ime(Ime::Commit(text)) => {
                app.on_ime_commit(&text);
            }
            WindowEvent::CursorMoved { position, .. } => {
                let scale = app.window_host.renderer.as_ref().map_or(1.0, |r| r.scale());
                app.on_cursor_moved(position.x as f32 / scale, position.y as f32 / scale);
            }
            WindowEvent::CursorLeft { .. } => {
                app.on_cursor_left();
            }
            WindowEvent::MouseInput { state, button, .. } => {
                app.on_mouse_input(state, button);
            }
            WindowEvent::MouseWheel { delta, phase, .. } => {
                app.on_wheel(delta, phase);
            }
            WindowEvent::PinchGesture { delta, .. } => {
                app.on_pinch(delta as f32);
            }
            WindowEvent::RedrawRequested => {
                app.redraw();
            }
            #[cfg(all(unix, not(target_os = "macos")))]
            WindowEvent::ActivationTokenDone { serial, token } => {
                if let Some((expected, target_key)) = self.pending_raise
                    && expected == serial
                {
                    self.pending_raise = None;
                    if let Some(slot) = self.slot(target_key)
                        && let Some(target_win) = &slot.app.window_host.window
                    {
                        let _ = crate::wayland::activate(target_win, token);
                    }
                }
                return;
            }
            _ => {}
        }
        app.settle_focus();
        if check_all_hidden
            && self
                .windows
                .iter()
                .all(|s| s.app.window_host.flags.should_close || s.app.is_hidden())
        {
            crate::view::agent_icons::clear_rgba_cache();
            crate::view::clear_about_logo_caches();
        }
        self.drop_closed(event_loop);
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        // 在 window_event 完全返回 AppKit 后再真正释放已关闭窗口，避免在
        // `windowShouldClose:` 回调栈内析构 NSWindow / NSThemeFrame。
        if self.windows.iter().any(|slot| slot.app.window_host.flags.should_close) {
            let previous_focused = self.focused_key;
            self.windows.retain(|slot| !slot.app.window_host.flags.should_close);
            if let Some(skey) = self.settings_key
                && !self.windows.iter().any(|slot| slot.key == skey)
            {
                self.settings_key = None;
                crate::view::clear_about_logo_caches();
            }
            if let Some(qkey) = self.quick_key
                && !self.windows.iter().any(|slot| slot.key == qkey)
            {
                self.quick_key = None;
            }
            if self.windows.is_empty() {
                self.focused_key = None;
                event_loop.exit();
                return;
            }
            if previous_focused.is_some_and(|key| {
                !self.windows.iter().any(|slot| slot.key == key)
            }) {
                self.focused_key = pick_fallback_focus(
                    self.windows
                        .iter()
                        .map(|slot| (slot.key, focus_slot_kind(slot))),
                );
            }
        }
        #[cfg(all(unix, not(target_os = "macos")))]
        let xim_wake = {
            crate::wayland_dnd::poll();
            if crate::x11::xim::poll() {
                for slot in &mut self.windows {
                    if !slot.app.window_host.flags.should_close {
                        slot.app.poll_xim();
                    }
                }
            }
            crate::x11::xim::poll_interval().map(|delay| std::time::Instant::now() + delay)
        };
        #[cfg(not(all(unix, not(target_os = "macos"))))]
        let xim_wake: Option<std::time::Instant> = None;
        let update_wake = self.poll_auto_update_check();
        let wake = self
            .windows
            .iter_mut()
            .filter_map(|slot| slot.app.next_wake())
            .chain(update_wake)
            .chain(xim_wake)
            .min();
        event_loop.set_control_flow(wake.map_or(ControlFlow::Wait, ControlFlow::WaitUntil));
    }

    fn exiting(&mut self, _event_loop: &ActiveEventLoop) {
        self.prepare_app_exit();
    }
}

#[cfg(test)]
mod tests {
    use super::{FocusSlotKind, pick_fallback_focus};

    #[test]
    fn removed_focus_falls_back_to_normal_then_terminal_then_any_window() {
        assert_eq!(
            pick_fallback_focus([
                (1, FocusSlotKind::Other),
                (2, FocusSlotKind::Terminal),
                (3, FocusSlotKind::Normal),
            ]),
            Some(3)
        );
        assert_eq!(
            pick_fallback_focus([
                (1, FocusSlotKind::Other),
                (2, FocusSlotKind::Terminal),
            ]),
            Some(2)
        );
        assert_eq!(
            pick_fallback_focus([(1, FocusSlotKind::Other)]),
            Some(1)
        );
        assert_eq!(pick_fallback_focus([]), None);
    }
}
