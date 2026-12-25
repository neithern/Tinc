//! 窗口创建、布局定位、焦点/下拉终端/设置窗口管理与退出收尾。

use std::sync::Arc;

use cpui_render::FontSystem;
use winc_config::WindowFrame;
use winit::dpi::{LogicalPosition, LogicalSize, PhysicalPosition, Position};
use winit::event_loop::ActiveEventLoop;
use winit::window::{Window, WindowAttributes};

use super::{ShellBridge, TincEvent, TincShell, WindowSlot};
use crate::app::state::{DEFAULT_HEIGHT, DEFAULT_WIDTH, MIN_HEIGHT, MIN_WIDTH, SavedWindow};
use crate::app::{TincApp, TincAppInit, build_font_set};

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
        if let Some(&(_, _, sw, sh, scale)) = primary
            && sw > 0.0
            && sh > 0.0
            && scale > 0.0
        {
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
    if let Some(&(_, _, sw, sh, scale)) = screen
        && sw > 0.0
        && sh > 0.0
        && scale > 0.0
    {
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

/// 检测当前事件循环是否运行在 Wayland 显示服务器上。
#[cfg(all(unix, not(target_os = "macos")))]
fn is_wayland_display(event_loop: &ActiveEventLoop) -> bool {
    use winit::raw_window_handle::{HasDisplayHandle, RawDisplayHandle};
    event_loop
        .display_handle()
        .is_ok_and(|h| matches!(h.as_raw(), RawDisplayHandle::Wayland(_)))
}

#[cfg(not(all(unix, not(target_os = "macos"))))]
fn is_wayland_display(_event_loop: &ActiveEventLoop) -> bool {
    false
}

/// 构造 Tinc 窗口通用基础属性（含 macOS 透明沉浸式标题栏），供终端窗口与设置窗口共用。
fn base_window_attributes(
    title: &str,
    width: f64,
    height: f64,
    min_w: f64,
    min_h: f64,
    #[allow(unused_variables)] wayland_transparent: bool,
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
    #[cfg(not(target_os = "macos"))]
    {
        // 非 macOS 使用应用自绘顶栏与窗口按钮；Wayland 下启用透明表面以支持真圆角裁剪，
        // X11 下保持不透明避免无合成器环境四角发黑。
        attrs = attrs.with_decorations(false);
        if wayland_transparent {
            attrs = attrs.with_transparent(true);
        }
        #[cfg(unix)]
        {
            use winit::platform::wayland::WindowAttributesExtWayland;
            use winit::platform::x11::WindowAttributesExtX11;
            attrs = WindowAttributesExtWayland::with_name(attrs, "tinc", "tinc");
            attrs = WindowAttributesExtX11::with_name(attrs, "tinc", "tinc");
        }
        if let Some(icon) = cached_window_icon() {
            attrs = attrs.with_window_icon(Some(icon));
        }
    }
    attrs
}

#[cfg(not(target_os = "macos"))]
fn cached_window_icon() -> Option<winit::window::Icon> {
    static ICON: std::sync::OnceLock<Option<winit::window::Icon>> = std::sync::OnceLock::new();
    ICON.get_or_init(|| {
        const SIZE: u32 = 128;
        let rgba = crate::view::window_icon_rgba(SIZE);
        winit::window::Icon::from_rgba(rgba, SIZE, SIZE).ok()
    })
    .clone()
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

    fn ensure_themes_ready(&mut self) {
        if let Some(handle) = self.theme_preload.take()
            && let Ok((loaded, _)) = handle.join()
        {
            self.themes = Arc::new(loaded);
            self.custom_themes_loaded = true;
        }
    }

    fn create_app(
        &mut self,
        font_system: FontSystem,
        restored: Option<SavedWindow>,
        is_settings_window: bool,
    ) -> (u32, TincApp) {
        self.ensure_themes_ready();
        let (key, prewarmed_client, prewarm_pending) = if !is_settings_window {
            if let Some((pre_key, slot)) = self.prewarmed_transport.take() {
                // 极短有界等待（最多 120ms）：覆盖常规 `tinc-pty --daemon` 15–50ms 冷启动窗口，
                // 让 Linux / macOS 首帧直接带上标签页与终端，避免先闪空窗口；超时再非阻塞延后挂接。
                const PREWARM_CLAIM_BUDGET: std::time::Duration =
                    std::time::Duration::from_millis(120);
                let ready = {
                    let guard = slot.0.lock().unwrap_or_else(|e| e.into_inner());
                    let (mut guard, _) = slot
                        .1
                        .wait_timeout_while(guard, PREWARM_CLAIM_BUDGET, |v| v.is_none())
                        .unwrap_or_else(|e| e.into_inner());
                    guard.take()
                };
                match ready {
                    Some(client) => (pre_key, client, false),
                    None => {
                        self.in_flight_prewarm = Some((pre_key, slot));
                        (pre_key, None, true)
                    }
                }
            } else {
                let key = self.next_key;
                self.next_key += 1;
                (key, None, false)
            }
        } else {
            let key = self.next_key;
            self.next_key += 1;
            (key, None, false)
        };
        let proxy = self.proxy.clone();
        let wake = Arc::new(move || {
            let _ = proxy.send_event(TincEvent::Terminal(key));
        });
        let shells = self
            .shells
            .clone()
            .unwrap_or_else(crate::app::terminal::minimal_local_shells);
        let mut app = TincApp::new(TincAppInit {
            window_key: key,
            settings_rev: self.settings_rev,
            config: self.config.clone(),
            themes: Arc::clone(&self.themes),
            font_system,
            wake,
            shell: ShellBridge::new(self.proxy.clone(), key),
            restore_state: restored,
            shared_state: self.shared_state.clone(),
            shells,
            prefs: self.prefs.clone(),
            hc_config: self.hc_config.clone(),
            hc_available: self.hc_available,
            is_settings_window,
            prewarmed_client,
            prewarm_pending,
        });
        app.adopt_shortcuts(Arc::clone(&self.shortcuts));
        #[cfg(not(target_os = "macos"))]
        app.adopt_window_controls(self.window_controls.clone());
        app.adopt_update_state(self.update_state.clone());
        if let Some(agents) = &self.installed_agents {
            app.adopt_installed_agents(agents.clone());
        } else if self.agents_probing {
            app.runtime_caches.probes.agents_probe_started_at = Some(std::time::Instant::now());
        }
        if self.hc_probed && crate::app::ssh_config::is_ssh_hosts_cached() {
            app.runtime_caches.probes.connect_probed = true;
        }
        app.runtime_caches.probes.shells_probed = self.shells.is_some();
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
        #[cfg(all(unix, not(target_os = "macos")))]
        crate::wayland_dnd::ensure_init(&window, &self.proxy);
        app.attach_window(window, background);
        if !quick && !app.window_host.flags.is_settings_window {
            let mode = if app.has_any_transport() {
                "first_window_shown (prewarm=attached)"
            } else {
                "first_window_shown (prewarm=pending)"
            };
            self.startup_trace.mark_first_window(mode);
        }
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
        app.window_host.flags.is_quick_terminal = quick;
        if !quick && std::mem::take(&mut self.show_welcome_help) {
            app.set_welcome_help_replay(crate::cli::welcome_help_replay());
        }
        let wayland_transparent = is_wayland_display(event_loop);
        let mut attrs = base_window_attributes(
            "Tinc",
            width,
            height,
            MIN_WIDTH,
            MIN_HEIGHT,
            wayland_transparent,
        )
            .with_maximized(maximized && cfg!(not(windows)));
        #[cfg(all(unix, not(target_os = "macos")))]
        if !self.startup_token_consumed {
            self.startup_token_consumed = true;
            use winit::platform::startup_notify::{
                EventLoopExtStartupNotify, WindowAttributesExtStartupNotify,
            };
            if let Some(token) = event_loop.read_token_from_env() {
                attrs = attrs.with_activation_token(token);
            }
        }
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
                .find(|s| s.key == key && !s.app.window_host.flags.should_close)
        {
            slot.app.open_settings_page(page);
            self.raise_window(key);
            return;
        }
        if let Some(key) = self.spawn_settings_window(event_loop, page) {
            self.raise_window(key);
        }
    }

    /// 打开或聚焦独立设置窗口的「Agent」页并展开「添加自定义 Agent」内联表单。
    pub(super) fn open_add_custom_agent_window(&mut self, event_loop: &ActiveEventLoop) {
        self.open_settings_window(event_loop, Some(crate::app::settings::Page::Agent));
        if let Some(key) = self.settings_key
            && let Some(slot) = self.slot_mut(key)
            && !slot.app.window_host.flags.should_close
        {
            slot.app.open_add_custom_agent_form();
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
            if size.width > 0 && size.height > 0 && scale > 0.0 {
                let mon_w = f64::from(size.width) / scale;
                let mon_h = f64::from(size.height) / scale;
                width = width.min(mon_w).max(min_w.min(mon_w));
                height = height.min(mon_h).max(min_h.min(mon_h));
            }
        }

        let (key, mut app) = self.create_app(font_system, None, true);
        let restored_scroll = if page.is_none()
            && let Some(view) = &self.settings_view
        {
            app.settings.restore_view(view);
            Some(app.settings.scroll)
        } else {
            None
        };
        app.open_settings_page(page);
        if let Some(scroll) = restored_scroll {
            app.settings.scroll = scroll;
        }

        let wayland_transparent = is_wayland_display(event_loop);
        let attrs = base_window_attributes(
            crate::i18n::tr("设置", "Settings"),
            width,
            height,
            min_w,
            min_h,
            wayland_transparent,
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
            && let Some(window) = &slot.app.window_host.window
            && crate::macos::is_window_visible_and_active(window)
        {
            let other_visible = self.windows.iter().any(|s| {
                s.key != qkey
                    && !s.app.window_host.flags.should_close
                    && s.app
                        .window_host.window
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
            Some(k) if self.slot(k).is_some_and(|s| !s.app.window_host.flags.should_close) => k,
            _ => match self.spawn_window_inner(event_loop, true, None, false) {
                Some(k) => k,
                None => return,
            },
        };
        if let Some(slot) = self.slot(qkey)
            && let Some(window) = &slot.app.window_host.window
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
                .position(|s| s.key == key && !s.app.window_host.flags.should_close)
        {
            return Some(&mut self.windows[pos].app);
        }
        self.windows
            .iter_mut()
            .find(|s| !s.app.window_host.flags.should_close)
            .map(|s| &mut s.app)
    }

    /// 定位首选终端窗口索引（优先当前聚焦的可见终端，其次普通终端，最后回退到任意存活终端）。
    fn terminal_window_index(&self) -> Option<usize> {
        if let Some(key) = self.focused_key
            && let Some(pos) = self.windows.iter().position(|s| {
                s.key == key
                    && s.is_open_terminal()
                    && (!s.app.window_host.flags.is_quick_terminal || Self::is_slot_visible(s))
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
                .window_host.window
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
        let any_closing = self.windows.iter().any(|slot| slot.app.window_host.flags.should_close);
        if !any_closing {
            return;
        }
        let mut settings_closed = false;
        for slot in &mut self.windows {
            if slot.app.window_host.flags.should_close && Some(slot.key) == self.settings_key {
                self.settings_view = Some(slot.app.settings.view_snapshot());
                self.settings_key = None;
                settings_closed = true;
            }
        }
        // 最后一个普通终端窗口关闭时，连带关闭独立设置窗口和已隐藏的下拉终端并退出应用。
        if self.windows.iter().all(|slot| {
            slot.app.window_host.flags.should_close
                || slot.app.window_host.flags.is_settings_window
                || (slot.app.window_host.flags.is_quick_terminal && !Self::is_slot_visible(slot))
        }) {
            for slot in &mut self.windows {
                if (slot.app.window_host.flags.is_settings_window || slot.app.window_host.flags.is_quick_terminal)
                    && !slot.app.window_host.flags.should_close
                {
                    slot.app.window_host.flags.should_close = true;
                }
            }
            self.settings_key = None;
            self.quick_key = None;
        }
        let all_closing = self.windows.iter().all(|slot| slot.app.window_host.flags.should_close);
        if all_closing {
            // 即将退出整个应用：直接走统一退出收尾，避免随后 `exiting()` 重复保存与清理。
            self.prepare_app_exit();
        } else {
            if settings_closed {
                self.save_all_windows();
            }
            let has_open_normal = self.windows.iter().any(WindowSlot::is_open_normal);
            for slot in &mut self.windows {
                if slot.app.window_host.flags.should_close {
                    slot.app.cancel_upload();
                    slot.app
                        .await_pending_daemon_sessions(std::time::Duration::from_millis(50));
                    slot.app.flush_pending_config_saves();
                    slot.app.discard_terminal_outputs();
                }
            }
            // 先让关窗路径提交设置页尚在编辑的输入框，再把所有窗口尚未送达外壳的本地设置 delta
            // 补提交进权威快照并落盘（合并后的广播会覆盖窗口本地状态，必须一次性先捕获）。
            self.flush_settings_authority();
            // 仍有其他普通窗口存活时，磁盘快照里保留的都是运行中窗口，应按 `Runtime` 保留其全部存活保活会话；
            // 若是最后一个普通窗口关闭（仅剩可见的下拉终端），则按 `Closing` 保存末窗并与下方 `force_kill = false` 一致。
            let mode = if has_open_normal {
                crate::app::tabs::SnapshotMode::Runtime
            } else {
                crate::app::tabs::SnapshotMode::Closing
            };
            self.persist_windows_state(mode);
            for slot in &mut self.windows {
                if slot.app.window_host.flags.should_close {
                    let force_kill = !slot.app.window_host.flags.is_quick_terminal && has_open_normal;
                    slot.app.cleanup_daemon_sessions_on_close(force_kill);
                }
            }
        }
        for slot in &mut self.windows {
            if slot.app.window_host.flags.should_close {
                // 先释放挂载在窗口上的 Wayland 阴影子表面、门户父窗口句柄与渲染器，再隐藏窗口，
                // 避免析构顺序倒置（`wl_display` 先关闭或 `windowShouldClose:` 内析构 `NSThemeFrame`）。
                #[cfg(all(unix, not(target_os = "macos")))]
                {
                    if let Some(window) = &slot.app.window_host.window {
                        crate::x11::xim::close(window);
                    }
                    slot.app.window_host.platform_state.wayland_shadow = None;
                    slot.app.window_host.platform_state.portal_parent = None;
                }
                slot.app.window_host.renderer = None;
                if let Some(window) = &slot.app.window_host.window {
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
                    .tabs_state.tabs
                    .get(s.app.tabs_state.active)
                    .map(|t| t.label().to_owned())
                    .filter(|l| !l.is_empty())
                    .unwrap_or_else(|| "Tinc".to_owned());
                let count = s.app.tabs_state.tabs.len();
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
                slot.app.runtime_caches.other_windows = summaries
                    .iter()
                    .filter(|(k, _)| *k != slot.key)
                    .cloned()
                    .collect();
            } else {
                slot.app.runtime_caches.other_windows.clear();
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
            .filter(|s| s.is_open_normal() && s.app.tabs_state.tabs.len() > 1)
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
                let idx = s.app.tabs_state.active;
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

    /// 取消最小化并将指定窗口带到前台聚焦（对齐 Winc `d832180b`，Wayland 下通过 `xdg-activation-v1` 切前台）。
    pub(super) fn raise_window(&mut self, key: u32) {
        #[cfg(all(unix, not(target_os = "macos")))]
        {
            let prev_key = self.focused_key.filter(|&prev| prev != key);
            if let Some(prev_key) = prev_key
                && let Some(src_slot) = self.slot(prev_key)
                && let Some(src_win) = src_slot.app.window_host.window.as_ref()
                && crate::wayland::is_wayland(src_win)
            {
                use winit::platform::startup_notify::WindowExtStartupNotify;
                if let Ok(serial) = src_win.request_activation_token() {
                    self.pending_raise = Some((serial, key));
                }
            }
        }
        self.focused_key = Some(key);
        if let Some(slot) = self.slot(key)
            && let Some(window) = &slot.app.window_host.window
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
            if slot.app.window_host.flags.is_settings_window {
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

    pub(super) fn active_normal_window_key(&self) -> Option<u32> {
        self.focused_key
            .filter(|&k| self.slot(k).is_some_and(super::WindowSlot::is_open_normal))
            .or_else(|| {
                self.windows
                    .iter()
                    .find(|s| s.is_open_normal())
                    .map(|s| s.key)
            })
    }

    /// 统一应用退出收尾（`exiting`、更新重启 `RelaunchApp` 与关闭末窗共用，严格只执行一次）：
    /// 刷盘配置并取消崩溃输出录制 → 排空 `SessionCreated` 并保存全部窗口/标签/窗格状态 → 清理非保活 daemon 会话并释放连接 → 排空异步写队列 → 标记正常退出。
    pub(super) fn prepare_app_exit(&mut self) {
        if self.exit_prepared {
            return;
        }
        self.exit_prepared = true;
        #[cfg(target_os = "linux")]
        crate::dbus_instance::stop_service();
        for slot in &mut self.windows {
            slot.app.cancel_upload();
            slot.app.flush_pending_config_saves();
            slot.app.discard_terminal_outputs();
        }
        // 先提交设置页尚在编辑的输入框，再补提交所有窗口尚未送达外壳的本地 delta 并排空权威
        // 配置写队列（含多窗口并发修改的合并结果），避免销毁窗口后丢失改动。
        self.flush_settings_authority();
        for slot in &mut self.windows {
            slot.app
                .await_pending_daemon_sessions(std::time::Duration::from_millis(50));
        }
        self.persist_windows_state(crate::app::tabs::SnapshotMode::Closing);
        for slot in &mut self.windows {
            slot.app.cleanup_daemon_sessions_on_close(false);
        }
        crate::app::paste::close_ssh_control_masters();
        crate::paths::flush_async_writes();
        if let Some(marker) = self.running_marker.take() {
            marker.mark_clean_exit();
        }
    }
}
