//! 窗口创建、布局定位、焦点/下拉终端/设置窗口管理与退出收尾。

use std::sync::Arc;

use cpui_render::FontSystem;
use winc_config::WindowFrame;
use winit::dpi::{LogicalPosition, LogicalSize, PhysicalPosition, Position};
use winit::event_loop::ActiveEventLoop;
use winit::window::{Window, WindowAttributes};

use super::{TincEvent, TincShell, WindowSlot};
use crate::app::state::{DEFAULT_HEIGHT, DEFAULT_WIDTH, MIN_HEIGHT, MIN_WIDTH, SavedWindow};
use crate::app::{TincApp, build_font_set};
use crate::menu::MenuCommand;

/// 窗口至少要有该尺寸（逻辑像素）留在显示器内（对齐 Winc `placement::VISIBLE_MARGIN`）。
const VISIBLE_MARGIN: f64 = 128.0;

/// 校验并计算新建窗口的位置与尺寸（对齐 Winc `app/lifecycle/placement.rs`）。
fn place_window(
    frame: Option<WindowFrame>,
    event_loop: &ActiveEventLoop,
) -> (f64, f64, Option<Position>, bool) {
    let monitors: Vec<_> = event_loop
        .available_monitors()
        .map(|m| {
            let (at, size) = (m.position(), m.size());
            (
                f64::from(at.x),
                f64::from(at.y),
                f64::from(size.width),
                f64::from(size.height),
                m.scale_factor(),
            )
        })
        .collect();
    let primary = monitors
        .iter()
        .find(|m| (m.0, m.1) == (0.0, 0.0))
        .or_else(|| monitors.first());

    let Some(frame) = frame else {
        let mut width = DEFAULT_WIDTH;
        let mut height = DEFAULT_HEIGHT;
        if let Some(&(_, _, sw, sh, scale)) = primary {
            width = width.min(sw / scale);
            height = height.min(sh / scale);
        }
        return (width.max(MIN_WIDTH), height.max(MIN_HEIGHT), None, false);
    };

    let margin = VISIBLE_MARGIN * frame.scale;
    let reachable = |&&(sx, sy, sw, sh, _): &&(f64, f64, f64, f64, f64), (x, y): (f64, f64)| {
        let right = x + frame.width * frame.scale;
        let overlap = right.min(sx + sw) - x.max(sx);
        overlap >= margin && y >= sy && y <= sy + sh - margin
    };
    let found = frame
        .position
        .and_then(|at| Some((monitors.iter().find(|m| reachable(m, at))?, at)));
    let screen = found.map(|(m, _)| m).or(primary);

    let mut width = frame.width;
    let mut height = frame.height;
    if let Some(&(_, _, sw, sh, scale)) = screen {
        width = width.min(sw / scale);
        height = height.min(sh / scale);
    }
    let position = found.map(|(_, (x, y))| {
        if cfg!(target_os = "macos") {
            LogicalPosition::new(x / frame.scale, y / frame.scale).into()
        } else {
            PhysicalPosition::new(x, y).into()
        }
    });
    (
        width.max(MIN_WIDTH),
        height.max(MIN_HEIGHT),
        position,
        frame.maximized,
    )
}

/// 构造 Tinc 窗口通用基础属性（含 macOS 透明沉浸式标题栏），供终端窗口与设置窗口共用。
fn base_window_attributes(
    title: &str,
    width: f64,
    height: f64,
    min_w: f64,
    min_h: f64,
) -> WindowAttributes {
    #[allow(unused_mut)]
    let mut attrs = Window::default_attributes()
        .with_title(title)
        .with_inner_size(LogicalSize::new(width, height))
        .with_min_inner_size(LogicalSize::new(min_w, min_h))
        .with_visible(false);
    #[cfg(target_os = "macos")]
    {
        use winit::platform::macos::WindowAttributesExtMacOS;
        attrs = attrs
            .with_titlebar_transparent(true)
            .with_title_hidden(true)
            .with_fullsize_content_view(true);
    }
    attrs
}

impl TincShell {
    pub(super) fn slot(&self, key: u32) -> Option<&WindowSlot> {
        self.windows.iter().find(|s| s.key == key)
    }

    pub(super) fn slot_mut(&mut self, key: u32) -> Option<&mut WindowSlot> {
        self.windows.iter_mut().find(|s| s.key == key)
    }

    pub(super) fn spawn_window(&mut self, event_loop: &ActiveEventLoop) -> Option<u32> {
        self.spawn_window_inner(event_loop, false, None, false)
    }

    pub(super) fn spawn_and_raise_window(&mut self, event_loop: &ActiveEventLoop) {
        if let Some(key) = self.spawn_window(event_loop) {
            self.raise_window(key);
        }
    }

    pub(super) fn ensure_font_system(&mut self) -> Option<FontSystem> {
        if let Some(fs) = &self.font_system {
            return Some(fs.clone());
        }
        let result = if let Some(handle) = self.font_preload.take() {
            match handle.join() {
                Ok(Ok(preload)) => Ok(FontSystem::from_preload(preload)),
                Ok(Err(err)) => Err(err),
                Err(_) => FontSystem::new(&build_font_set(&self.config)),
            }
        } else {
            FontSystem::new(&build_font_set(&self.config))
        };
        match result {
            Ok(fs) => {
                self.font_system = Some(fs.clone());
                Some(fs)
            }
            Err(err) => {
                eprintln!(
                    "{}",
                    crate::i18n::tr_fmt!(
                        "tinc: 无法初始化字体系统：{err}",
                        "tinc: failed to initialize font system: {err}"
                    )
                );
                None
            }
        }
    }

    fn create_app(
        &mut self,
        font_system: FontSystem,
        restored: Option<SavedWindow>,
        is_settings_window: bool,
    ) -> (u32, TincApp) {
        let (key, prewarmed_client) = if !is_settings_window {
            if let Some((pre_key, rx)) = self.prewarmed_transport_rx.take() {
                // 等待正在进行的后台预热（若后台失败丢弃 tx 会立即返回 Disconnected），
                // 避免丢弃在途连接并在主线程重复派生子进程。
                let client = rx.recv_timeout(std::time::Duration::from_secs(2)).ok();
                (pre_key, client)
            } else {
                let key = self.next_key;
                self.next_key += 1;
                (key, None)
            }
        } else {
            let key = self.next_key;
            self.next_key += 1;
            (key, None)
        };
        let proxy = self.proxy.clone();
        let wake = Arc::new(move || {
            let _ = proxy.send_event(TincEvent::Terminal(key));
        });
        let new_window_proxy = self.proxy.clone();
        let open_window = Arc::new(move || {
            let _ = new_window_proxy.send_event(TincEvent::NewWindow);
        });
        let settings_proxy = self.proxy.clone();
        let open_settings_cb = Arc::new(move |page| {
            let _ = settings_proxy.send_event(TincEvent::OpenSettings(page));
        });
        let cfg_proxy = self.proxy.clone();
        let notify_config = Arc::new(move || {
            let _ = cfg_proxy.send_event(TincEvent::ConfigChanged(key));
        });
        let history_proxy = self.proxy.clone();
        let notify_search_history = Arc::new(move || {
            let _ = history_proxy.send_event(TincEvent::SearchHistoryChanged(key));
        });
        let save_proxy = self.proxy.clone();
        let save_state_cb = Arc::new(move || {
            let _ = save_proxy.send_event(TincEvent::SaveState);
        });
        let update_proxy = self.proxy.clone();
        let check_updates_cb = Arc::new(move || {
            let _ = update_proxy.send_event(TincEvent::MenuCommand(MenuCommand::CheckForUpdates));
        });
        let install_proxy = self.proxy.clone();
        let install_update_cb = Arc::new(move |version, release_url| {
            let _ = install_proxy.send_event(TincEvent::InstallUpdate(version, release_url));
        });
        let update_state_proxy = self.proxy.clone();
        let notify_update_state = Arc::new(move |state| {
            let _ = update_state_proxy.send_event(TincEvent::UpdateStateChanged(state));
        });
        let relaunch_proxy = self.proxy.clone();
        let relaunch_cb = Arc::new(move |app_path| {
            let _ = relaunch_proxy.send_event(TincEvent::RelaunchApp(app_path));
        });
        let agents_probe_proxy = self.proxy.clone();
        let request_agents_probe = Arc::new(move |force| {
            let _ = agents_probe_proxy.send_event(TincEvent::ProbeInstalledAgents(force));
        });
        let connect_probe_proxy = self.proxy.clone();
        let request_connect_probe = Arc::new(move || {
            let _ = connect_probe_proxy.send_event(TincEvent::ProbeConnectMenu);
        });
        #[cfg(target_os = "macos")]
        let notify_shell_command = {
            let sc_proxy = self.proxy.clone();
            Arc::new(move |done| {
                let _ = sc_proxy.send_event(TincEvent::ShellCommandDone(key, done));
            })
        };
        let shells = self
            .shells
            .clone()
            .unwrap_or_else(crate::app::terminal::minimal_local_shells);
        let mut app = TincApp::new(
            key,
            self.config.clone(),
            Arc::clone(&self.themes),
            font_system,
            wake,
            open_window,
            open_settings_cb,
            notify_config,
            notify_search_history,
            save_state_cb,
            check_updates_cb,
            install_update_cb,
            notify_update_state,
            relaunch_cb,
            request_agents_probe,
            request_connect_probe,
            #[cfg(target_os = "macos")]
            notify_shell_command,
            restored,
            self.search_history.clone(),
            self.recent_remotes.clone(),
            shells,
            self.prefs.clone(),
            self.hc_config.clone(),
            self.hc_available,
            is_settings_window,
            prewarmed_client,
        );
        app.adopt_shortcuts(Arc::clone(&self.shortcuts));
        app.adopt_update_state(self.update_state.clone());
        if let Some(agents) = &self.installed_agents {
            app.adopt_installed_agents(agents.clone());
        } else if self.agents_probing {
            app.agents_probe_started_at = Some(std::time::Instant::now());
        }
        if self.hc_probed && crate::app::ssh_config::is_ssh_hosts_cached() {
            app.connect_probed = true;
        }
        app.shells_probed = self.shells.is_some();
        (key, app)
    }

    fn attach_created_window(
        &mut self,
        key: u32,
        mut app: TincApp,
        window: Window,
        quick: bool,
        background: bool,
    ) {
        let window = Arc::new(window);
        window.set_ime_allowed(true);
        #[cfg(target_os = "macos")]
        let text_input = {
            crate::macos::keep_title_bar_drags(&window);
            crate::macos::expose_selection(&window);
            if quick {
                crate::macos::configure_quick_window(&window);
            }
            let text_proxy = self.proxy.clone();
            crate::macos::hook_text_input(&window, move |text| {
                let _ = text_proxy.send_event(TincEvent::NativeText(key, text));
            })
        };
        app.attach_window(window, background);
        self.windows.push(WindowSlot {
            key,
            app,
            #[cfg(target_os = "macos")]
            _text_input: text_input,
        });
    }

    pub(super) fn spawn_window_inner(
        &mut self,
        event_loop: &ActiveEventLoop,
        quick: bool,
        restored: Option<SavedWindow>,
        background: bool,
    ) -> Option<u32> {
        let Some(font_system) = self.ensure_font_system() else {
            if self.windows.is_empty() {
                event_loop.exit();
            }
            return None;
        };
        let restored = if quick {
            if self.config.terminal_restore_session != Some(false) {
                self.quick_saved.clone()
            } else {
                None
            }
        } else {
            restored
        };
        let frame = if quick || self.config.restore_window == Some(false) {
            None
        } else {
            restored.as_ref().and_then(|s| s.window)
        };
        let (width, height, position, maximized) = place_window(frame, event_loop);
        let (key, mut app) = self.create_app(font_system, restored, false);
        app.is_quick_terminal = quick;
        if !quick && std::mem::take(&mut self.show_welcome_help) {
            app.set_welcome_help_replay(crate::cli::welcome_help_replay());
        }
        let mut attrs = base_window_attributes("Tinc", width, height, MIN_WIDTH, MIN_HEIGHT)
            .with_maximized(maximized && cfg!(not(windows)));
        if let Some(pos) = position {
            attrs = attrs.with_position(pos);
        }
        match event_loop.create_window(attrs) {
            Ok(window) => {
                self.attach_created_window(key, app, window, quick, background);
                if quick {
                    self.quick_key = Some(key);
                } else if !background {
                    self.focused_key = Some(key);
                }
                self.sync_other_window_lists();
                Some(key)
            }
            Err(err) => {
                eprintln!(
                    "{}",
                    crate::i18n::tr_fmt!(
                        "tinc: 无法创建窗口：{err}",
                        "tinc: failed to create window: {err}"
                    )
                );
                if self.windows.is_empty() {
                    event_loop.exit();
                }
                None
            }
        }
    }

    /// 打开或聚焦独立单例设置窗口（对齐 Winc `46fedcf85`）。
    pub(super) fn open_settings_window(
        &mut self,
        event_loop: &ActiveEventLoop,
        page: Option<crate::app::settings::Page>,
    ) {
        self.trigger_settings_warmup();
        if let Some(key) = self.settings_key
            && let Some(slot) = self
                .windows
                .iter_mut()
                .find(|s| s.key == key && !s.app.should_close)
        {
            slot.app.open_settings_page(page);
            self.raise_window(key);
            return;
        }
        if let Some(key) = self.spawn_settings_window(event_loop, page) {
            self.raise_window(key);
        }
    }

    fn spawn_settings_window(
        &mut self,
        event_loop: &ActiveEventLoop,
        page: Option<crate::app::settings::Page>,
    ) -> Option<u32> {
        let font_system = self.ensure_font_system()?;

        let zoom = f32::from(self.config.ui_zoom.unwrap_or(100)) / 100.0;
        let (min_w, min_h) = crate::app::settings_window_min(zoom);
        let mut width = (f64::from(crate::theme::SETTINGS_W) * f64::from(zoom)).round();
        let mut height = (f64::from(crate::theme::SETTINGS_H) * f64::from(zoom)).round();
        if let Some(monitor) = event_loop
            .primary_monitor()
            .or_else(|| event_loop.available_monitors().next())
        {
            let size = monitor.size();
            let scale = monitor.scale_factor();
            let mon_w = f64::from(size.width) / scale;
            let mon_h = f64::from(size.height) / scale;
            width = width.min(mon_w).max(min_w.min(mon_w));
            height = height.min(mon_h).max(min_h.min(mon_h));
        }

        let (key, mut app) = self.create_app(font_system, None, true);
        app.open_settings_page(page);

        let attrs = base_window_attributes(
            crate::i18n::tr("设置", "Settings"),
            width,
            height,
            min_w,
            min_h,
        );
        match event_loop.create_window(attrs) {
            Ok(window) => {
                self.attach_created_window(key, app, window, false, false);
                self.settings_key = Some(key);
                self.focused_key = Some(key);
                Some(key)
            }
            Err(err) => {
                eprintln!(
                    "{}",
                    crate::i18n::tr_fmt!(
                        "tinc: 无法创建设置窗口：{err}",
                        "tinc: failed to create settings window: {err}"
                    )
                );
                None
            }
        }
    }

    #[cfg(target_os = "macos")]
    pub(super) fn toggle_quick_terminal(&mut self, event_loop: &ActiveEventLoop) {
        if let Some(qkey) = self.quick_key
            && let Some(slot) = self.slot(qkey)
            && let Some(window) = &slot.app.window
            && crate::macos::is_window_visible_and_active(window)
        {
            let other_visible = self.windows.iter().any(|s| {
                s.key != qkey
                    && !s.app.should_close
                    && s.app
                        .window
                        .as_ref()
                        .is_some_and(|w| crate::macos::is_window_visible(w))
            });
            crate::macos::hide_quick_window(
                window,
                !other_visible,
                self.prefs.quick_terminal_position,
                self.prefs.quick_terminal_animate,
            );
            if let Some(slot) = self.slot_mut(qkey) {
                slot.app.release_offscreen_caches();
            }
            if !other_visible {
                crate::view::agent_icons::clear_rgba_cache();
                crate::view::clear_about_logo_caches();
            }
            if self.focused_key == Some(qkey) {
                self.focused_key = None;
            }
            return;
        }
        let qkey = match self.quick_key {
            Some(k) if self.slot(k).is_some_and(|s| !s.app.should_close) => k,
            _ => match self.spawn_window_inner(event_loop, true, None, false) {
                Some(k) => k,
                None => return,
            },
        };
        if let Some(slot) = self.slot(qkey)
            && let Some(window) = &slot.app.window
        {
            crate::macos::show_quick_window(
                window,
                self.prefs.quick_terminal_position,
                self.prefs.quick_terminal_width,
                self.prefs.quick_terminal_height,
                self.prefs.quick_terminal_animate,
            );
            self.focused_key = Some(qkey);
        }
    }

    pub(super) fn target_window_mut(&mut self) -> Option<&mut TincApp> {
        if let Some(key) = self.focused_key
            && let Some(pos) = self
                .windows
                .iter()
                .position(|s| s.key == key && !s.app.should_close)
        {
            return Some(&mut self.windows[pos].app);
        }
        self.windows
            .iter_mut()
            .find(|s| !s.app.should_close)
            .map(|s| &mut s.app)
    }

    /// 定位首选终端窗口索引（优先当前聚焦的可见终端，其次普通终端，最后回退到任意存活终端）。
    fn terminal_window_index(&self) -> Option<usize> {
        if let Some(key) = self.focused_key
            && let Some(pos) = self.windows.iter().position(|s| {
                s.key == key
                    && s.is_open_terminal()
                    && (!s.app.is_quick_terminal || Self::is_slot_visible(s))
            })
        {
            return Some(pos);
        }
        self.windows
            .iter()
            .position(WindowSlot::is_open_normal)
            .or_else(|| self.windows.iter().position(WindowSlot::is_open_terminal))
    }

    pub(super) fn terminal_window_mut(&mut self) -> Option<&mut TincApp> {
        let pos = self.terminal_window_index()?;
        Some(&mut self.windows[pos].app)
    }

    /// 判断当前前台窗口是否为独立设置窗口或正展开内嵌设置浮层的窗口。
    pub(super) fn is_settings_focused(&self) -> bool {
        (self.focused_key.is_some() && self.focused_key == self.settings_key)
            || self
                .focused_key
                .and_then(|k| self.slot(k))
                .is_some_and(|s| s.app.settings.open)
    }

    /// 在主终端窗口（若当前无终端窗口则退回到焦点/设置窗口）执行更新后台任务调度。
    pub(super) fn with_update_host(&mut self, f: impl FnOnce(&mut TincApp)) {
        if let Some(app) = self.terminal_window_mut() {
            f(app);
        } else if let Some(app) = self.target_window_mut() {
            f(app);
        }
    }

    pub(super) fn terminal_window(&self) -> Option<&TincApp> {
        let pos = self.terminal_window_index()?;
        Some(&self.windows[pos].app)
    }

    pub(super) fn is_slot_visible(slot: &WindowSlot) -> bool {
        #[cfg(target_os = "macos")]
        {
            slot.app
                .window
                .as_deref()
                .is_some_and(crate::macos::is_window_visible)
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = slot;
            true
        }
    }

    pub(super) fn drop_closed(&mut self, event_loop: &ActiveEventLoop) {
        let any_closing = self.windows.iter().any(|slot| slot.app.should_close);
        if !any_closing {
            return;
        }
        for slot in &mut self.windows {
            if slot.app.should_close && Some(slot.key) == self.settings_key {
                self.settings_key = None;
            }
        }
        // 最后一个普通终端窗口关闭时，连带关闭独立设置窗口和已隐藏的下拉终端并退出应用。
        if self.windows.iter().all(|slot| {
            slot.app.should_close
                || slot.app.is_settings_window
                || (slot.app.is_quick_terminal && !Self::is_slot_visible(slot))
        }) {
            for slot in &mut self.windows {
                if (slot.app.is_settings_window || slot.app.is_quick_terminal)
                    && !slot.app.should_close
                {
                    slot.app.should_close = true;
                }
            }
            self.settings_key = None;
            self.quick_key = None;
        }
        let all_closing = self.windows.iter().all(|slot| slot.app.should_close);
        if all_closing {
            // 即将退出整个应用：直接走统一退出收尾，避免随后 `exiting()` 重复保存与清理。
            self.prepare_app_exit();
        } else {
            let has_open_normal = self.windows.iter().any(WindowSlot::is_open_normal);
            for slot in &mut self.windows {
                if slot.app.should_close {
                    slot.app.flush_pending_config_saves();
                    slot.app.discard_terminal_outputs();
                }
            }
            // 仍有其他普通窗口存活时，磁盘快照里保留的都是运行中窗口，应按 `Runtime` 保留其全部存活保活会话；
            // 若是最后一个普通窗口关闭（仅剩可见的下拉终端），则按 `Closing` 保存末窗并与下方 `force_kill = false` 一致。
            let mode = if has_open_normal {
                crate::app::tabs::SnapshotMode::Runtime
            } else {
                crate::app::tabs::SnapshotMode::Closing
            };
            self.persist_windows_state(mode);
            for slot in &mut self.windows {
                if slot.app.should_close {
                    let force_kill = !slot.app.is_quick_terminal && has_open_normal;
                    slot.app.cleanup_daemon_sessions_on_close(force_kill);
                }
            }
        }
        for slot in &mut self.windows {
            if slot.app.should_close {
                // 先释放挂载在 NSView 上的渲染器，再隐藏窗口，避免析构顺序倒置与
                // `windowShouldClose:` 栈帧内直接释放 NSWindow 触发 NSThemeFrame 崩溃。
                slot.app.renderer = None;
                if let Some(window) = &slot.app.window {
                    window.set_visible(false);
                }
            }
        }
        if all_closing {
            event_loop.exit();
        }
        self.sync_other_window_lists();
    }

    /// 同步每个普通终端窗口可见的「其他已打开窗口」列表（供标签右键「移至窗口」菜单使用）。
    pub(super) fn sync_other_window_lists(&mut self) {
        let summaries: Vec<(u32, String)> = self
            .windows
            .iter()
            .filter(|s| s.is_open_normal())
            .enumerate()
            .map(|(ord, s)| {
                let n = ord + 1;
                let title = s
                    .app
                    .tabs
                    .get(s.app.active)
                    .map(|t| t.label().to_owned())
                    .filter(|l| !l.is_empty())
                    .unwrap_or_else(|| "Tinc".to_owned());
                let count = s.app.tabs.len();
                let label = if count > 1 {
                    crate::i18n::tr_fmt!(
                        "窗口 {n} — {title}（{count} 个标签）",
                        "Window {n} — {title} ({count} tabs)"
                    )
                } else {
                    crate::i18n::tr_fmt!("窗口 {n} — {title}", "Window {n} — {title}")
                };
                (s.key, label)
            })
            .collect();
        for slot in &mut self.windows {
            if slot.is_open_normal() {
                slot.app.other_windows = summaries
                    .iter()
                    .filter(|(k, _)| *k != slot.key)
                    .cloned()
                    .collect();
            } else {
                slot.app.other_windows.clear();
            }
        }
    }

    /// 将当前聚焦窗口中指定下标的标签页移动到新窗口。
    pub(super) fn move_tab_to_new_window(&mut self, event_loop: &ActiveEventLoop, tab_idx: usize) {
        let Some(src_key) = self.focused_key else {
            return;
        };
        let Some(saved_tab) = self
            .slot_mut(src_key)
            .filter(|s| s.is_open_normal() && s.app.tabs.len() > 1)
            .and_then(|s| s.app.detach_tab_for_move(tab_idx))
        else {
            return;
        };
        let saved_win = SavedWindow {
            window: None,
            active: 0,
            agent_sidebar_open: false,
            agent_sidebar_width: None,
            tabs: vec![saved_tab],
        };
        if let Some(new_key) = self.spawn_window_inner(event_loop, false, Some(saved_win), false) {
            self.raise_window(new_key);
        }
        self.drop_closed(event_loop);
    }

    /// 将当前聚焦窗口的活动标签页移动到指定已打开窗口。
    pub(super) fn move_tab_to_window(&mut self, event_loop: &ActiveEventLoop, target_key: u32) {
        let Some(src_key) = self.focused_key else {
            return;
        };
        if src_key == target_key
            || !self
                .slot(target_key)
                .is_some_and(|s| s.is_open_normal() && s.app.can_accept_moved_tab())
        {
            return;
        }
        let Some(saved_tab) = self
            .slot_mut(src_key)
            .filter(|s| s.is_open_normal())
            .and_then(|s| {
                let idx = s.app.active;
                s.app.detach_tab_for_move(idx)
            })
        else {
            return;
        };
        if let Some(dst) = self.slot_mut(target_key) {
            dst.app.append_saved_tab(saved_tab, true);
        }
        self.raise_window(target_key);
        self.drop_closed(event_loop);
    }

    /// 取消最小化并将指定窗口带到前台聚焦（对齐 Winc `d832180b`）。
    pub(super) fn raise_window(&mut self, key: u32) {
        self.focused_key = Some(key);
        if let Some(slot) = self.slot(key)
            && let Some(window) = &slot.app.window
        {
            window.set_minimized(false);
            window.focus_window();
        }
    }

    pub(super) fn jump_next_attention(&mut self) {
        if let Some(app) = self.terminal_window_mut()
            && app.jump_next_attention()
        {
            return;
        }
        let mut best: Option<(u8, usize)> = None;
        for (idx, slot) in self.windows.iter().enumerate() {
            if slot.app.is_settings_window {
                continue;
            }
            if let Some(prio) = slot.app.top_attention_priority()
                && best.is_none_or(|(bp, _)| prio > bp)
            {
                best = Some((prio, idx));
            }
        }
        if let Some((_, idx)) = best {
            let key = self.windows[idx].key;
            self.focused_key = Some(key);
            let _ = self.windows[idx].app.jump_next_attention();
        }
    }

    /// 统一应用退出收尾（`exiting`、更新重启 `RelaunchApp` 与关闭末窗共用，严格只执行一次）：
    /// 刷盘配置并取消崩溃输出录制 → 排空 `SessionCreated` 并保存全部窗口/标签/窗格状态 → 清理非保活 daemon 会话并释放连接 → 排空异步写队列 → 标记正常退出。
    pub(super) fn prepare_app_exit(&mut self) {
        if self.exit_prepared {
            return;
        }
        self.exit_prepared = true;
        for slot in &mut self.windows {
            slot.app.flush_pending_config_saves();
            slot.app.discard_terminal_outputs();
        }
        self.persist_windows_state(crate::app::tabs::SnapshotMode::Closing);
        for slot in &mut self.windows {
            slot.app.cleanup_daemon_sessions_on_close(false);
        }
        crate::app::paste::close_ssh_control_masters();
        crate::paths::flush_async_writes();
        if let Some(marker) = self.running_marker.take() {
            crate::app::output::mark_clean_exit(&marker);
        }
    }
}
