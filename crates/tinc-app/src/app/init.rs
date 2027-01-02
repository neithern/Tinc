//! Tinc 窗口状态初始化与系统窗口挂接（原 `app.rs` 内的 `new` / `attach_window`）。

use super::*;

impl TincApp {

    /// 创建一个新的 Tinc 窗口状态。
    pub(crate) fn new(init: TincAppInit) -> Self {
        let TincAppInit {
            window_key,
            settings_rev,
            config,
            themes,
            font_system,
            wake,
            shell,
            restore_state,
            shared_state,
            shells,
            prefs,
            shortcuts,
            is_settings_window,
            prewarmed_client,
            prewarm_pending,
        } = init;
        let prewarm_pending = prewarm_pending && prewarmed_client.is_none();
        let state::SharedUiState {
            search_history,
            recent_remotes,
            recent_ssh_targets,
            recent_local_dirs,
            last_update_check_secs,
            agent_setup_prompted,
            last_inline_agent,
        } = shared_state;
        let mut fonts = ViewFonts::of(&config);
        apply_terminal_line_height(&mut fonts, prefs.terminal_line_height);
        let metrics = TextMetrics::placeholder(&fonts);
        #[cfg(test)]
        let system_dark = true;
        #[cfg(all(not(test), target_os = "macos"))]
        let system_dark = crate::macos::system_is_dark();
        #[cfg(all(not(test), not(target_os = "macos")))]
        let system_dark = crate::linux_chrome::current_system_theme()
            .is_none_or(|t| t == winit::window::Theme::Dark);
        let dark = match config.theme.unwrap_or(ThemeChoice::Auto) {
            ThemeChoice::Dark => true,
            ThemeChoice::Light => false,
            ThemeChoice::Auto => system_dark,
        };
        let palette = palette_for(&config, &themes, dark);
        let terminal_palette = terminal_palette_for(&config, &themes, dark);
        let window_frame = restore_state.as_ref().and_then(|s| s.window);
        let has_restore = config.terminal_restore_session != Some(false)
            && restore_state.as_ref().is_some_and(|s| !s.tabs.is_empty());
        let pending_spawns = if has_restore || is_settings_window {
            Vec::new()
        } else {
            vec![PendingSpawn {
                id: None,
                cwd: Vec::new(),
                split_into: None,
                shell: None,
                tag: None,
                env: Vec::new(),
                ssh_session: None,
            }]
        };
        let saved_config = config.clone();
        let applied_config = config.clone();
        let mut agent_panel = agent_panel::AgentPanelUi::default();
        if has_restore
            && let Some(saved) = restore_state.as_ref()
        {
            agent_panel.restore_layout(saved.agent_sidebar_open, saved.agent_sidebar_width);
        }
        let restore_state = has_restore.then_some(restore_state).flatten();
        let (paste_tx, paste_rx) = mpsc::channel();
        let window_geometry = Box::new(WindowGeometry {
                window_size: (1024.0, 768.0),
                window_frame,
                last_fullscreen: false,
                corner_radii: [0.0; 4],
        });
        let platform_state = Box::new(PlatformState {
                #[cfg(target_os = "macos")]
                display_link: None,
                #[cfg(target_os = "macos")]
                display_link_running: false,
                #[cfg(target_os = "macos")]
                display_link_unavailable: false,
                #[cfg(target_os = "macos")]
                traffic_lights: None,
                #[cfg(target_os = "macos")]
                published_selection: None,
                #[cfg(target_os = "macos")]
                text_input: None,
                #[cfg(not(target_os = "macos"))]
                window_controls: crate::linux_chrome::WindowControls::default(),
                #[cfg(all(unix, not(target_os = "macos")))]
                portal_parent: None,
                #[cfg(all(unix, not(target_os = "macos")))]
                wayland_shadow: None,
                #[cfg(all(unix, not(target_os = "macos")))]
                xim_proxy: None,
        });
        let initial_shared_history = state::SharedUiState {
            search_history: search_history.clone(),
            recent_remotes: recent_remotes.clone(),
            recent_ssh_targets: recent_ssh_targets.clone(),
            recent_local_dirs: recent_local_dirs.clone(),
            last_update_check_secs,
            agent_setup_prompted,
            last_inline_agent: last_inline_agent.clone(),
        };
        Self {
            window_host: Box::new(WindowHost {
                window_key,
                renderer: None,
                window: None,
                confirm: None,
                confirm_leaving: None,
                popup_menu: None,
                font_system,
                clipboard: None,
                wake,
                shell,
                window_geometry,
                platform_state,
                flags: Box::new(WindowFlags {
                    dirty: false,
                    ready: false,
                    crashed: false,
                    is_quick_terminal: false,
                    is_settings_window,
                    should_close: false,
                    prewarm_pending,
                    focused: true,
                    quick_hidden: false,
                }),
            }),
            config: config.clone(),
            theme_state: Box::new(ThemeState {
                themes,
                system_dark,
                palette,
                terminal_palette,
                fonts,
                metrics,
            }),
            focus: Focus::Terminal,
            blink: Box::new(Blink {
                visible: true,
                at: Instant::now() + BLINK,
                only_redraw: false,
                rects: std::cell::RefCell::new(Vec::new()),
            }),
            ime: Box::new(ImeState {
                field_preedit: String::new(),
                preedit: String::new(),
                preedit_cursor: None,
                terminal_cell: None,
                cursor: None,
                last_cursor: None,
                allowed: None,
                #[cfg(all(unix, not(target_os = "macos")))]
                last_focus: None,
            }),
            settings: Box::new(settings::SettingsUi::default()),
            pointer: Box::new(PointerState {
                drag: Drag::None,
                last_mouse_cell: None,
                last_click: None,
                title_click: None,
                deferred_header_hit: None,
                deferred_confirm_hit: None,
                wheel_zoom_acc: 0.0,
                wheel_zooming: false,
                pinch_acc: 0.0,
                pending_click_move: None,
                input_state: Box::new(InputState {
                    mouse: (0.0, 0.0),
                    modifiers: ModifiersState::empty(),
                    option_side: (false, false),
                }),
            }),
            transport_state: Box::new(TransportState {
                client: prewarmed_client,
                daemon_pool: Box::default(),
                paste_state: Box::new(PasteState {
                    pane_ssh: HashMap::new(),
                    paste_tx,
                    paste_rx,
                    upload_progress: None,
                    upload_seq: 0,
                }),
            }),
            tabs_state: Box::new(TabsState {
                tabs: Vec::new(),
                split_layouts: Vec::new(),
                active: 0,
                session_lifecycle: Box::new(SessionLifecycle {
                    closed_tabs: Vec::new(),
                    pending_spawns,
                    deferred_tab_spawns: std::collections::VecDeque::new(),
                    restore_state: restore_state.map(Box::new),
                    pending_replays: HashMap::new(),
                    remote_recent_dirs: HashMap::new(),
                }),
                pane_ui: Box::new(PaneUiState {
                    pane_tags: HashMap::new(),
                    pane_shell_titles: HashMap::new(),
                    pane_command_titles: HashMap::new(),
                    locked_panes: HashSet::new(),
                    elevated_panes: HashSet::new(),
                    external_writes: HashMap::new(),
                    bell_flashes: HashMap::new(),
                }),
                header_state: Box::new(HeaderState {
                    header_hits: Vec::new(),
                    toolbar_entered: None,
                    toolbar_leaving: None,
                    tab_scroll: 0.0,
                    tab_max_scroll: 0.0,
                    tab_area: Rect::new(0.0, 0.0, 0.0, 0.0),
                    tab_rects: Vec::new(),
                    tab_number_hints: TabNumberHints::default(),
                    toast: Box::default(),
                    hover_state: Box::new(HoverState {
                        hover: None,
                        tooltip: TooltipState::default(),
                        hover_split: None,
                        hover_pane: None,
                        hover_band: None,
                        hover_sticky: false,
                        hover_link: None,
                        hover_link_key: None,
                        context_menu_link: None,
                        link_hints: None,
                    }),
                }),
                search_state: Box::new(SearchState {
                    rename: None,
                    find: None,
                    command_palette: None,
                    command_palette_leaving: None,
                    recent_palette_cmds: Vec::new(),
                    shared_history: Box::new(SharedHistory {
                        search_history,
                        recent_remotes,
                        recent_ssh_targets,
                        recent_local_dirs,
                        last_update_check_secs,
                        agent_setup_prompted,
                        last_inline_agent,
                    }),
                }),
                agent_panel,
            }),
            prefs_state: Box::new(PreferenceState {
                shortcuts,
                settings_sync: Box::new(SettingsSync {
                    saved_config,
                    applied_config,
                    base_rev: settings_rev,
                    change_seq: 0,
                    base_config: config.clone(),
                    base_prefs: prefs.clone(),
                    base_shared_history: initial_shared_history,
                }),
                prefs,
            }),
            runtime_caches: Box::new(RuntimeCaches {
                last_agent_panel_frame_inval: None,
                agent_panel_inval_due: None,
                approve_cooldowns: HashMap::new(),
                pending_ssh_drops: None,
                other_windows: Vec::new(),
                last_link_probe_gen: 0,
                update_channels: Box::new(UpdateChannels {
                    check_rx: None,
                    download_rx: None,
                    notes_rx: None,
                }),
                timers: Box::default(),
                probes: Box::new(ProbeState {
                    installed_agents_mask: 0,
                    agents_probed: false,
                    pending_new_agent_tab_menu: None,
                    agents_probe_started_at: None,
                    connect_probed: false,
                    shells_probed: false,
                    pending_connect_menu: None,
                    shells,
                }),
                request_state: Box::new(RequestState {
                    next_id: 0,
                    next_request: 0,
                    requests: HashMap::new(),
                    ipc_waiters: Vec::new(),
                }),
                render_cache: Box::new(RenderCache {
                    window_cache: Box::new(WindowCache {
                        frame_interval: Duration::from_micros(16_667),
                        wayland_frame_callback: false,
                        minimized: false,
                        occluded: false,
                        last_draw: None,
                        renderer_occluded: false,
                        renderer_foreground: None,
                    }),
                    text_cache: std::cell::RefCell::new(crate::view::TextLayoutCache::default()),
                    scratch: Box::new(ScratchState {
                        text: std::cell::RefCell::new(String::with_capacity(64)),
                        ..Default::default()
                    }),
                    scrollbars: geometry::ScrollbarUiState::default(),
                    partial_frame: false,
                    toast_damage_rect: None,
                    animated_header_dots: super::ui_state::AnimatedDotSlots::default(),
                    animated_sidebar_dots: super::ui_state::AnimatedDotSlots::default(),
                    prev_frame_had_settings_outer_overlay: false,
                    activity: super::activity::ActivityRegistry::default(),
                    visual_diff: super::visual_diff::VisualDiff::default(),
                    settings_row_rects: Vec::new(),
                    settings_row_layout_geom: None,
                    scroll_blit: scroll_blit::ScrollBlitState::default(),
                    perf: perf::PerfStats::from_env(window_key).map(Box::new),
                }),
                remote_collab: Box::default(),
                #[cfg(target_os = "macos")]
                reduce_motion_cache: std::cell::Cell::new(None),
            }),
        }
    }

    /// 同步最新应用更新状态到本窗口的设置界面并按需触发重绘。
    pub(crate) fn adopt_update_state(&mut self, state: update::UpdateUiState) {
        if self.settings.update_state != state {
            self.settings.update_state = state;
            if self.settings.open || self.window_host.flags.is_settings_window {
                self.try_queue_visual_diff();
            }
        }
    }

    /// 绑定系统窗口并初始化渲染器与 `tinc-pty`；`show_background` 为真时以不抢焦方式显示（供多窗口错峰恢复）。
    pub fn attach_window(&mut self, window: Arc<Window>, show_background: bool) {
        if show_background {
            self.window_host.flags.focused = false;
        }
        if self.window_host.flags.is_quick_terminal {
            self.tabs_state.agent_panel.open = false;
        }
        #[cfg(target_os = "macos")]
        let initial_theme = window.theme();
        #[cfg(not(target_os = "macos"))]
        let initial_theme =
            crate::linux_chrome::current_system_theme().or_else(|| window.theme());
        if let Some(theme) = initial_theme {
            self.apply_system_theme(theme);
        }
        let base_bg = if self.window_host.flags.is_settings_window {
            self.theme_state.palette.editor_bg
        } else {
            self.theme_state.palette.frame_bg
        };
        match Renderer::with_font_system(
            window.clone(),
            base_bg,
            self.window_host.font_system.clone(),
        ) {
            Ok(mut renderer) => {
                let zoom = f32::from(self.config.ui_zoom.unwrap_or(100)) / 100.0;
                renderer.set_zoom(zoom);
                self.window_host.window_geometry.window_size = renderer.logical_size();
                self.window_host.renderer = Some(Box::new(renderer));
                self.measure_fonts();
            }
            Err(err) => {
                self.tabs_state.header_state.toast.error = Some(crate::i18n::tr_fmt!("渲染器初始化失败：{err}", "Failed to initialize renderer: {err}"));
                self.tabs_state.header_state.toast.level = NoticeLevel::Error;
            }
        }
        self.window_host.window = Some(window.clone());
        #[cfg(all(unix, not(target_os = "macos")))]
        {
            self.runtime_caches.render_cache.window_cache.wayland_frame_callback =
                crate::wayland::is_wayland(&window);
        }
        self.sync_renderer_visibility();
        #[cfg(all(unix, not(target_os = "macos")))]
        {
            self.window_host.platform_state.wayland_shadow =
                crate::wayland_shadow::WaylandShadow::new(&window);
        }
        self.apply_window_appearance();
        #[cfg(target_os = "macos")]
        {
            let lights_win = Arc::clone(&window);
            self.window_host.platform_state.traffic_lights = crate::macos::TrafficLights::new(
                &window,
                f64::from(HEADER_HEIGHT),
                f64::from(crate::theme::TRAFFIC_LIGHT_LEFT),
                move || lights_win.request_redraw(),
            );
        }
        self.place_traffic_lights();
        self.sync_window_corners();
        self.refresh_frame_interval();
        self.refresh_minimized();
        self.window_host.window_geometry.last_fullscreen = window.fullscreen().is_some();
        self.note_window_frame();
        if !self.window_host.flags.is_settings_window {
            if self.has_any_transport() {
                self.broadcast_theme();
                self.poll_terminal();
            } else if !self.window_host.flags.prewarm_pending {
                self.start_helper();
                if self.has_any_transport() {
                    self.poll_terminal();
                }
            }
        }
        // 先在窗口显示前绘制首帧再显示，避免最大化启动或首帧丢失导致白屏/全空（对齐 Winc）。
        self.redraw();
        if !self.window_host.flags.is_quick_terminal {
            #[cfg(target_os = "macos")]
            if show_background {
                crate::macos::show_window_background(&window);
            } else {
                window.set_visible(true);
            }
            #[cfg(not(target_os = "macos"))]
            {
                let _ = show_background;
                window.set_visible(true);
            }
        }
        if let Some(renderer) = &mut self.window_host.renderer {
            renderer.window_changed();
        }
    }

    /// 创建不挂接系统窗口、不访问主线程 AppKit/Wayland 服务的轻量测试用 `TincApp`。
    #[cfg(test)]
    pub(crate) fn new_for_test() -> Self {
        use std::cell::OnceCell;

        thread_local! {
            static TEST_FONT_SYSTEM: OnceCell<FontSystem> = const { OnceCell::new() };
        }
        let config = SharedConfig::new(Config {
            theme: Some(ThemeChoice::Dark),
            ..Default::default()
        });
        let font_system = TEST_FONT_SYSTEM.with(|cell| {
            cell.get_or_init(|| {
                FontSystem::new(&appearance::build_font_set(&Config::default()))
                    .expect("test FontSystem")
            })
            .clone()
        });
        let prefs = settings::TincPrefs::default();
        let shortcuts = Arc::new(shortcuts::ShortcutMap::from_prefs(&prefs));
        let mut app = Self::new(TincAppInit {
            window_key: 1,
            settings_rev: 0,
            config,
            themes: Arc::new(Themes::built_in()),
            font_system,
            wake: Arc::new(|| {}),
            shell: crate::shell::ShellBridge::dummy(),
            restore_state: None,
            shared_state: state::SharedUiState::default(),
            shells: Vec::new(),
            prefs,
            shortcuts,
            is_settings_window: false,
            prewarmed_client: None,
            prewarm_pending: false,
        });
        app.tabs_state.session_lifecycle.pending_spawns.clear();
        #[cfg(target_os = "macos")]
        app.runtime_caches
            .reduce_motion_cache
            .set(Some((Instant::now() + Duration::from_secs(60), false)));
        app
    }
}
