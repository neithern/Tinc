//! 独立多窗口事件循环（基于 `winit` 的 `ApplicationHandler`）。

use std::path::PathBuf;
use std::sync::{Arc, mpsc};

use cpui_render::FontSystem;
use winc_config::{Config, WindowFrame};
use winit::application::ApplicationHandler;
use winit::dpi::{LogicalPosition, LogicalSize, PhysicalPosition, Position};
use winit::event::{Ime, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy};
use winit::window::{Window, WindowId};

use crate::app::state::{DEFAULT_HEIGHT, DEFAULT_WIDTH, MIN_HEIGHT, MIN_WIDTH, SavedWindow, TincState};
use crate::app::{NoticeLevel, OpenTarget, TincApp, ToastAction, ToastActionKind, build_font_set};
use crate::ipc::IpcRequest;
use crate::menu::MenuCommand;
use crate::theme::Themes;

/// 窗口至少要有该尺寸（逻辑像素）留在显示器内（对齐 Winc `placement::VISIBLE_MARGIN`）。
const VISIBLE_MARGIN: f64 = 128.0;

/// 发往 Tinc 事件循环的自定义事件。
#[derive(Debug)]
pub(crate) enum TincEvent {
    /// 指定窗口的终端辅助进程 `tinc-pty` 有新消息到达。
    Terminal(u32),
    /// 请求新建一个独立终端窗口（`⌘N`）。
    NewWindow,
    /// 打开或聚焦独立单例设置窗口（可选指定初始分类页）。
    OpenSettings(Option<crate::app::settings::Page>),
    /// 指定窗口修改了配置，需同步到其他窗口。
    ConfigChanged(u32),
    /// 指定窗口更新了查找条搜索历史，需同步到其他窗口并写回 `state.json`。
    SearchHistoryChanged(u32),
    /// 汇总所有普通窗口状态并写回 `state.json`。
    SaveState,
    /// 顶部菜单栏或右键菜单触发的命令。
    MenuCommand(MenuCommand),
    /// 本地 Unix Socket IPC 控制请求（供 `tinc` CLI 与 AI Agent 使用）。
    Ipc(IpcRequest, mpsc::Sender<String>),
    /// macOS 字符面板（表情与符号）等在按键外提交的原生文字。
    #[cfg(target_os = "macos")]
    NativeText(u32, String),
    /// 访达「打开方式」、拖到程序坞、`ssh://` 链接或「服务 → 在 Tinc 中打开」交来的目标。
    #[cfg(target_os = "macos")]
    OpenTargets(Vec<OpenTarget>),
    /// 后台 macOS 管理员授权安装/卸载 `/usr/local/bin/tinc` 完成。
    #[cfg(target_os = "macos")]
    ShellCommandDone(u32, crate::shell_command::Done),
    /// 全局热键或菜单触发显示/隐藏下拉终端。
    #[cfg(target_os = "macos")]
    ToggleQuickTerminal,
    /// 外观切换后在下一轮事件循环重摆红绿灯（AppKit 可能在外观通知返回后重设标题栏高度）。
    #[cfg(target_os = "macos")]
    RepositionTrafficLights(u32),
    /// 后台升级后同步结果提示（如需要管理员权限更新 `/usr/local/bin/tinc`）。
    PostUpgradeNotice(String),
    /// 任意窗口的软件更新状态变更（同步给外壳及其他窗口的设置页）。
    UpdateStateChanged(crate::app::update::UpdateUiState),
    /// 触发指定版本的应用内下载与安装。
    InstallUpdate(String, String),
    /// 应用内升级替换 `.app` 完成后重启新版本并退出当前进程。
    RelaunchApp(PathBuf),
    /// 后台异步探测完成后的完整本地 Shell 列表。
    ShellsDetected(Vec<crate::app::terminal::ShellChoice>),
    /// 后台异步探测完成后的本机已安装 AI Agent 及其集成状态列表。
    InstalledAgentsDetected(Vec<(crate::agent::AgentKind, crate::agent::AgentStatus)>),
    /// 后台异步探测完成后的 `herdr-core` (`hc`) 可用性结果。
    HcAvailabilityProbed(bool),
    /// 后台异步加载完成后的完整主题列表（含自定义主题目录）。
    ThemesLoaded(Arc<Themes>),
    /// 错峰恢复下一个尚未创建的后台会话窗口（每次 1 个，避免阻塞首窗绘制与抢占焦点）。
    RestoreNextWindow,
}

struct WindowSlot {
    key: u32,
    app: TincApp,
    /// 持有 `text_input` 返回的 `InputContext`，确保窗口存活期间 `firstRectForCharacterRange:` 与原生文字事件保持有效。
    #[cfg(target_os = "macos")]
    _text_input: Option<std::rc::Rc<crate::macos::InputContext>>,
}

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

/// Tinc 多窗口应用外壳。
pub struct TincShell {
    proxy: EventLoopProxy<TincEvent>,
    windows: Vec<WindowSlot>,
    next_key: u32,
    focused_key: Option<u32>,
    quick_key: Option<u32>,
    settings_key: Option<u32>,
    menus_installed: bool,
    config: Config,
    prefs: crate::app::settings::TincPrefs,
    shortcuts: Arc<crate::app::shortcuts::ShortcutMap>,
    hc_config: crate::app::hc::HcConfig,
    hc_available: bool,
    hc_probed: bool,
    shells: Option<Vec<crate::app::terminal::ShellChoice>>,
    shells_probing: bool,
    installed_agents: Option<Vec<(crate::agent::AgentKind, crate::agent::AgentStatus)>>,
    agents_probing: bool,
    fonts_warmed: bool,
    ssh_hosts_refreshed: bool,
    custom_themes_loaded: bool,
    custom_themes_loading: bool,
    /// 首窗预启动的 `tinc-pty` 传输句柄（含预分配的窗口 `key`），首个非设置窗口创建时直接认领。
    prewarmed_client: Option<(u32, crate::app::helper::PtyTransport)>,
    /// 后台预热的 `tinc-pty --daemon` 已握手连接接收端（首窗认领时零阻塞 `try_recv`，避免无效短连接）。
    prewarmed_daemon_rx: Option<(u32, std::sync::mpsc::Receiver<tinc_pty::client::DaemonClient>)>,
    /// 首帧完成后的后台延迟预热（字体列表、本地 Shell、`hc` 可用性、自定义主题）触发时刻。
    deferred_warmup_at: Option<std::time::Instant>,
    themes: Arc<Themes>,
    font_system: Option<FontSystem>,
    pending_windows: Vec<SavedWindow>,
    /// 上次保存的下拉终端独立会话（首次创建下拉终端窗口时一次性恢复）。
    quick_saved: Option<SavedWindow>,
    search_history: Vec<String>,
    initial_focused: usize,
    show_welcome_help: bool,
    running_marker: Option<std::path::PathBuf>,
    /// 退出收尾是否已执行（防止 `RelaunchApp` → `exiting()` 重复执行）。
    exit_prepared: bool,
    /// 每日自动检查更新的最早触发时刻（含启动延迟与失败退避）。
    auto_update_not_before: std::time::Instant,
    /// 升级后首次启动等待主窗口出现再展示的提示文案。
    pending_upgrade_notice: Option<String>,
    /// 跨窗口共享的软件更新实时状态。
    update_state: crate::app::update::UpdateUiState,
}

impl TincShell {
    fn new(
        proxy: EventLoopProxy<TincEvent>,
        config: Config,
        themes: Arc<Themes>,
        custom_themes_loaded: bool,
    ) -> Self {
        let mut state = TincState::load();
        let running_marker = crate::app::output::running_marker_path();
        let crashed_last_time = running_marker
            .as_deref()
            .is_some_and(crate::app::output::mark_session_started);
        if !crashed_last_time {
            state.clear_outputs();
        }
        let restore_session = config.terminal_restore_session != Some(false);
        if !restore_session {
            let kept = state
                .windows
                .get(state.focused)
                .or_else(|| state.windows.first())
                .cloned();
            state.windows = kept
                .map(|mut w| {
                    w.tabs.clear();
                    w.active = 0;
                    w
                })
                .into_iter()
                .collect();
            state.focused = 0;
        }
        if let Some(dir) = crate::app::state::state_path()
            .as_deref()
            .and_then(winc_config::terminal_outputs_dir)
        {
            let keep = if !restore_session || config.terminal_restore_output == Some(false) {
                std::collections::HashSet::new()
            } else {
                state.output_names()
            };
            crate::app::output::prune_in_background(dir, keep);
        }
        let show_welcome_help = state.last_version.is_none();
        let upgraded = state
            .last_version
            .as_deref()
            .is_some_and(|prev| prev != winc_version::VERSION);
        if state.last_version.as_deref() != Some(winc_version::VERSION) {
            state.last_version = Some(winc_version::VERSION.to_owned());
            state.save();
        }
        if upgraded {
            spawn_post_upgrade_sync(proxy.clone());
        }
        let initial_focused = state.focused;
        let pending_windows = state.windows;
        let quick_saved = state.quick_terminal;
        let search_history = state.search_history;
        let (prefs, hc_config) = crate::app::settings::TincPrefs::load_with_hc();
        // 后台异步清理已失效的 tinc-pty daemon stale socket（绝不误删存活中的旧版本 daemon）。
        tinc_pty::client::spawn_stale_socket_cleanup();
        let probe_hc_now =
            should_probe_hc_on_startup(&hc_config, &pending_windows, quick_saved.as_ref());
        let hc_available = if probe_hc_now {
            crate::app::hc::is_available(&hc_config)
        } else {
            false
        };
        // 为即将创建的首个非设置窗口提前拉起底层传输：
        // - 本地启用后台保活（`BusyOnly` / `All`）时在后台线程并行预热 `tinc-pty --daemon`，不阻塞冷启动首帧；
        // - 其余模式提前拉起 `tinc-pty` 直连子进程与 GUI/字体初始化并行。
        let prewarmed_key = 0u32;
        let (prewarmed_client, prewarmed_daemon_rx) = if hc_config.backend
            == crate::app::hc::TerminalBackend::Local
            && hc_config.local_keep_alive != crate::app::hc::LocalKeepAlive::Off
        {
            let rx = crate::app::helper::helper_path().and_then(|helper_bin| {
                let (tx, rx) = std::sync::mpsc::sync_channel(1);
                let wake_proxy = proxy.clone();
                let wake: tinc_pty::client::WakeFn = Arc::new(move || {
                    let _ = wake_proxy.send_event(TincEvent::Terminal(prewarmed_key));
                });
                std::thread::Builder::new()
                    .name("tinc-pty-prewarm".to_owned())
                    .spawn(move || {
                        if let Ok(dc) =
                            tinc_pty::client::DaemonClient::connect_or_spawn_with_wake(
                                &helper_bin,
                                Some(wake),
                            )
                            && dc.hello(std::time::Duration::from_secs(2)).is_ok()
                        {
                            let _ = tx.send(dc);
                        }
                    })
                    .ok()?;
                Some((prewarmed_key, rx))
            });
            (None, rx)
        } else {
            let client = crate::app::helper::helper_path().and_then(|path| {
                let wake_proxy = proxy.clone();
                winc_pty::client::Client::start(&path, move || {
                    let _ = wake_proxy.send_event(TincEvent::Terminal(prewarmed_key));
                })
                .ok()
                .map(|client| (prewarmed_key, crate::app::helper::PtyTransport::Pipe(client)))
            });
            (client, None)
        };
        let next_key = if prewarmed_client.is_some() || prewarmed_daemon_rx.is_some() {
            1
        } else {
            0
        };
        let shortcuts = Arc::new(crate::app::shortcuts::ShortcutMap::from_prefs(&prefs));
        Self {
            proxy,
            windows: Vec::new(),
            next_key,
            focused_key: None,
            quick_key: None,
            settings_key: None,
            menus_installed: false,
            config,
            prefs,
            shortcuts,
            hc_config,
            hc_available,
            hc_probed: probe_hc_now,
            shells: None,
            shells_probing: false,
            installed_agents: None,
            agents_probing: false,
            fonts_warmed: false,
            ssh_hosts_refreshed: false,
            custom_themes_loaded,
            custom_themes_loading: false,
            prewarmed_client,
            prewarmed_daemon_rx,
            deferred_warmup_at: None,
            themes,
            font_system: None,
            pending_windows,
            quick_saved,
            search_history,
            initial_focused,
            show_welcome_help,
            running_marker,
            exit_prepared: false,
            auto_update_not_before: std::time::Instant::now() + std::time::Duration::from_secs(3),
            pending_upgrade_notice: None,
            update_state: crate::app::update::UpdateUiState::default(),
        }
    }

    fn deliver_pending_upgrade_notice(&mut self) {
        let Some(msg) = self.pending_upgrade_notice.take() else {
            return;
        };
        if let Some(app) = self.terminal_window_mut() {
            app.show_notice_with_action(
                NoticeLevel::Warning,
                msg,
                ToastAction {
                    label: crate::i18n::tr("前往更新", "Settings").to_owned(),
                    kind: ToastActionKind::OpenIntegrationSettings,
                },
                std::time::Duration::from_secs(15),
            );
        } else {
            self.pending_upgrade_notice = Some(msg);
        }
    }

    /// 每日自动检查更新调度：开启且距上次成功检查满 24 小时时在主窗口静默触发一次检查。
    fn poll_auto_update_check(&mut self) -> Option<std::time::Instant> {
        if !self.prefs.auto_check_updates {
            return None;
        }
        let now_inst = std::time::Instant::now();
        if now_inst < self.auto_update_not_before {
            return Some(self.auto_update_not_before);
        }
        let now_secs = crate::app::update::now_unix_secs();
        if crate::app::update::should_auto_check_now(self.prefs.last_update_check_secs, now_secs) {
            if let Some(app) = self.terminal_window_mut() {
                app.start_update_check(false);
                self.auto_update_not_before = now_inst
                    + std::time::Duration::from_secs(crate::app::update::AUTO_UPDATE_RETRY_SECS);
                return Some(self.auto_update_not_before);
            }
            return None;
        }
        let elapsed = now_secs.saturating_sub(self.prefs.last_update_check_secs);
        let rem = crate::app::update::AUTO_UPDATE_INTERVAL_SECS
            .saturating_sub(elapsed)
            .max(1);
        Some(now_inst + std::time::Duration::from_secs(rem))
    }

    /// 汇总当前所有普通窗口状态与焦点索引并写回 `state.json`（运行期防抖保存）。
    fn save_all_windows(&mut self) {
        self.persist_windows_state(crate::app::tabs::SnapshotMode::Runtime);
    }

    /// 采集所有终端窗口（普通窗口、未恢复的错峰窗口队列与下拉终端）的完整持久化状态。
    fn collect_windows_state(&mut self, mode: crate::app::tabs::SnapshotMode) -> Option<TincState> {
        let has_open_normal = self.windows.iter().any(|s| {
            !s.app.is_quick_terminal && !s.app.is_settings_window && !s.app.should_close
        });
        let mut saved = Vec::new();
        let mut quick = None;
        let mut focused = 0usize;
        for slot in &mut self.windows {
            if slot.app.is_settings_window {
                continue;
            }
            // 仍有其他普通窗口打开时跳过正在关闭的窗口；若全部窗口都在退出，则完整采集它们（含下拉终端）。
            if has_open_normal && slot.app.should_close {
                continue;
            }
            if slot.app.is_quick_terminal {
                if let Some(snapshot) = slot.app.snapshot_window(mode)
                    && !snapshot.tabs.is_empty()
                {
                    quick = Some(snapshot);
                }
                continue;
            }
            if let Some(snapshot) = slot.app.snapshot_window(mode) {
                if self.focused_key == Some(slot.key) {
                    focused = saved.len();
                }
                saved.push(snapshot);
            }
        }
        // 尚有错峰排队等待恢复的后台窗口时一并保留到保存快照中，防止中途保存或退出导致未恢复窗口丢失。
        if !self.pending_windows.is_empty() {
            saved.extend(self.pending_windows.iter().cloned());
        }
        if quick.is_none() {
            // 下拉终端窗口尚未创建（或已无标签）时沿用上次保存的快照，避免被覆盖丢失。
            quick = self.quick_saved.clone();
        } else {
            self.quick_saved = quick.clone();
        }
        build_state_for_save(
            saved,
            focused,
            quick,
            self.search_history.clone(),
            TincState::load,
        )
    }

    /// 采集并落盘当前全部窗口、标签页与窗格状态到 `state.json`。
    fn persist_windows_state(&mut self, mode: crate::app::tabs::SnapshotMode) {
        if let Some(state) = self.collect_windows_state(mode) {
            state.save();
        }
    }

    fn spawn_window(&mut self, event_loop: &ActiveEventLoop) -> Option<u32> {
        self.spawn_window_inner(event_loop, false, None, false)
    }

    fn ensure_font_system(&mut self) -> Option<FontSystem> {
        if let Some(fs) = &self.font_system {
            return Some(fs.clone());
        }
        match FontSystem::new(&build_font_set(&self.config)) {
            Ok(fs) => {
                self.font_system = Some(fs.clone());
                Some(fs)
            }
            Err(err) => {
                eprintln!("{}", crate::i18n::tr_fmt!("tinc: 无法初始化字体系统：{err}", "tinc: 無法初始化字型系統：{err}", "tinc: failed to initialize font system: {err}"));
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
            if let Some((pre_key, client)) = self.prewarmed_client.take() {
                (pre_key, Some(client))
            } else if let Some((pre_key, rx)) = self.prewarmed_daemon_rx.take() {
                // 等待正在进行的后台预热握手（若后台失败丢弃 tx 会立即返回 Disconnected），
                // 避免丢弃在途连接并在主线程重复 connect_or_spawn。
                let client = rx
                    .recv_timeout(std::time::Duration::from_secs(2))
                    .ok()
                    .map(|dc| crate::app::helper::PtyTransport::Daemon(Box::new(dc)));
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
            #[cfg(target_os = "macos")]
            notify_shell_command,
            restored,
            self.search_history.clone(),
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
        }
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
        if self.deferred_warmup_at.is_none()
            && (!self.fonts_warmed
                || !self.ssh_hosts_refreshed
                || (!self.shells_probing && self.shells.is_none())
                || (!self.agents_probing && self.installed_agents.is_none())
                || !self.hc_probed
                || (!self.custom_themes_loaded && !self.custom_themes_loading))
        {
            self.deferred_warmup_at =
                Some(std::time::Instant::now() + std::time::Duration::from_millis(500));
        }
    }

    /// 在首帧空闲或打开设置窗口时后台预热系统字体列表，避免冷启动阶段与主线程 `FontSystem::new()` 争抢 CoreText 锁。
    fn trigger_fonts_warmup(&mut self) {
        if self.fonts_warmed {
            return;
        }
        self.fonts_warmed = true;
        let _ = std::thread::Builder::new()
            .name("tinc-fonts-warmup".to_owned())
            .spawn(|| {
                let _ = cpui_render::installed_fonts();
            });
    }

    /// 后台异步探测完整本地 Shell 列表、（如尚未探测）`hc` 可用性、自定义主题目录与 `~/.ssh/config` 主机列表，完成后回填到全部窗口。
    fn trigger_deferred_probes(&mut self) {
        if !self.ssh_hosts_refreshed {
            self.ssh_hosts_refreshed = true;
            crate::app::ssh_config::spawn_refresh_ssh_hosts();
        }
        let need_shells = self.shells.is_none() && !self.shells_probing;
        let need_agents = self.installed_agents.is_none() && !self.agents_probing;
        let need_hc = !self.hc_probed;
        let need_themes = !self.custom_themes_loaded && !self.custom_themes_loading;
        if !need_shells && !need_agents && !need_hc && !need_themes {
            return;
        }
        if need_shells {
            self.shells_probing = true;
        }
        if need_agents {
            self.agents_probing = true;
        }
        if need_hc {
            self.hc_probed = true;
        }
        if need_themes {
            self.custom_themes_loading = true;
        }
        let proxy = self.proxy.clone();
        let hc_config = need_hc.then(|| self.hc_config.clone());
        let _ = std::thread::Builder::new()
            .name("tinc-startup-probe".to_owned())
            .spawn(move || {
                if need_shells {
                    let shells = crate::app::terminal::detect_local_shells();
                    let _ = proxy.send_event(TincEvent::ShellsDetected(shells));
                }
                if need_agents {
                    let agents = crate::agent::detect_installed_agents();
                    let _ = proxy.send_event(TincEvent::InstalledAgentsDetected(agents));
                }
                if let Some(cfg) = hc_config {
                    let available = crate::app::hc::is_available(&cfg);
                    let _ = proxy.send_event(TincEvent::HcAvailabilityProbed(available));
                }
                if need_themes {
                    let themes_dir = crate::paths::themes_dir();
                    let (loaded, _) = Themes::load(themes_dir.as_deref());
                    let _ = proxy.send_event(TincEvent::ThemesLoaded(Arc::new(loaded)));
                }
            });
    }

    /// 轮询首帧后的延迟后台预热定时点；到期后一次性触发字体预热与环境探测。
    fn poll_deferred_warmup(&mut self) -> Option<std::time::Instant> {
        let at = self.deferred_warmup_at?;
        if std::time::Instant::now() >= at {
            self.deferred_warmup_at = None;
            self.trigger_fonts_warmup();
            self.trigger_deferred_probes();
            None
        } else {
            Some(at)
        }
    }

    fn spawn_window_inner(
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
        #[allow(unused_mut)]
        let mut attrs = Window::default_attributes()
            .with_title("Tinc")
            .with_inner_size(LogicalSize::new(width, height))
            .with_min_inner_size(LogicalSize::new(MIN_WIDTH, MIN_HEIGHT))
            .with_visible(false)
            .with_maximized(maximized && cfg!(not(windows)));
        if let Some(pos) = position {
            attrs = attrs.with_position(pos);
        }
        #[cfg(target_os = "macos")]
        {
            use winit::platform::macos::WindowAttributesExtMacOS;
            attrs = attrs
                .with_titlebar_transparent(true)
                .with_title_hidden(true)
                .with_fullsize_content_view(true);
        }
        match event_loop.create_window(attrs) {
            Ok(window) => {
                self.attach_created_window(key, app, window, quick, background);
                if quick {
                    self.quick_key = Some(key);
                } else if !background {
                    self.focused_key = Some(key);
                }
                Some(key)
            }
            Err(err) => {
                eprintln!("{}", crate::i18n::tr_fmt!("tinc: 无法创建窗口：{err}", "tinc: 無法建立視窗：{err}", "tinc: failed to create window: {err}"));
                if self.windows.is_empty() {
                    event_loop.exit();
                }
                None
            }
        }
    }

    /// 打开或聚焦独立单例设置窗口（对齐 Winc `46fedcf85`）。
    fn open_settings_window(
        &mut self,
        event_loop: &ActiveEventLoop,
        page: Option<crate::app::settings::Page>,
    ) {
        self.deferred_warmup_at = None;
        self.trigger_fonts_warmup();
        self.trigger_deferred_probes();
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

        #[allow(unused_mut)]
        let mut attrs = Window::default_attributes()
            .with_title(crate::i18n::tr("设置", "Settings"))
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
        match event_loop.create_window(attrs) {
            Ok(window) => {
                self.attach_created_window(key, app, window, false, false);
                self.settings_key = Some(key);
                self.focused_key = Some(key);
                Some(key)
            }
            Err(err) => {
                eprintln!("{}", crate::i18n::tr_fmt!("tinc: 无法创建设置窗口：{err}", "tinc: 無法建立設定視窗：{err}", "tinc: failed to create settings window: {err}"));
                None
            }
        }
    }

    fn sync_config_from(&mut self, from_key: u32) {
        let Some((config, mut prefs, hc_config, from_agents, sync_agents)) = self
            .windows
            .iter()
            .find(|s| s.key == from_key)
            .map(|s| {
                let agents = s.app.settings.installed_agents.clone();
                let sync_agents = !s.app.settings.probe_in_flight
                    && (s.app.is_settings_window || !agents.is_empty())
                    && self.installed_agents.as_ref() != Some(&agents);
                (
                    s.app.config.clone(),
                    s.app.prefs.clone(),
                    s.app.hc_config.clone(),
                    agents,
                    sync_agents,
                )
            })
        else {
            return;
        };
        if sync_agents {
            self.installed_agents = Some(from_agents.clone());
        }
        let merged_check_secs = self
            .prefs
            .last_update_check_secs
            .max(prefs.last_update_check_secs);
        prefs.last_update_check_secs = merged_check_secs;
        let hotkey_changed = self.prefs.quick_terminal_hotkey != prefs.quick_terminal_hotkey;
        let shortcuts_changed = self.prefs.shortcuts != prefs.shortcuts || hotkey_changed;
        let old_quick_chord = self
            .shortcuts
            .chord(crate::app::shortcuts::ShortcutAction::ToggleQuickTerminal);
        let auto_update_enabled_now = !self.prefs.auto_check_updates && prefs.auto_check_updates;
        let language_changed = self.config.language != config.language;
        self.config = (*config).clone();
        self.prefs = prefs.clone();
        if shortcuts_changed {
            self.shortcuts = Arc::new(crate::app::shortcuts::ShortcutMap::from_prefs(&self.prefs));
        }
        let new_quick_chord = self
            .shortcuts
            .chord(crate::app::shortcuts::ShortcutAction::ToggleQuickTerminal);
        self.hc_config = hc_config.clone();
        if auto_update_enabled_now {
            self.auto_update_not_before = std::time::Instant::now();
        }
        if language_changed {
            crate::i18n::apply_choice(config.language);
            #[cfg(target_os = "macos")]
            {
                crate::macos::sync_apple_languages(config.language.unwrap_or_default());
                crate::macos::rebuild_menus();
            }
        }
        #[cfg(target_os = "macos")]
        if shortcuts_changed {
            crate::macos::update_menu_shortcuts(Arc::clone(&self.shortcuts));
        }
        #[cfg(target_os = "macos")]
        let quick_hotkey_err = if new_quick_chord != old_quick_chord {
            crate::macos::update_quick_hotkey(new_quick_chord).err()
        } else {
            None
        };
        #[cfg(not(target_os = "macos"))]
        let _ = (hotkey_changed, old_quick_chord, new_quick_chord);
        for slot in &mut self.windows {
            if language_changed
                && slot.app.is_settings_window
                && let Some(window) = &slot.app.window
            {
                window.set_title(crate::i18n::tr("设置", "Settings"));
            }
            if slot.key != from_key {
                slot.app.adopt_config((*config).clone());
                slot.app.adopt_prefs(prefs.clone());
                slot.app.adopt_hc_config(hc_config.clone());
                if sync_agents {
                    slot.app.adopt_installed_agents(from_agents.clone());
                }
            } else if slot.app.prefs.last_update_check_secs < merged_check_secs {
                slot.app.prefs.last_update_check_secs = merged_check_secs;
            }
            if shortcuts_changed {
                slot.app.adopt_shortcuts(Arc::clone(&self.shortcuts));
            }
            #[cfg(target_os = "macos")]
            let _ = self.proxy.send_event(TincEvent::RepositionTrafficLights(slot.key));
        }
        #[cfg(target_os = "macos")]
        if let Some(status) = quick_hotkey_err {
            let target_app = if let Some(idx) = self.windows.iter().position(|s| s.key == from_key)
            {
                Some(&mut self.windows[idx].app)
            } else {
                self.target_window_mut()
            };
            if let Some(app) = target_app {
                app.show_notice_level(
                    NoticeLevel::Warning,
                    crate::i18n::tr_fmt!(
                        "全局快捷键注册失败（错误码 {status}），可能已被系统或其他应用占用",
                        "全域快捷鍵註冊失敗（錯誤碼 {status}），可能已被系統或其他應用程式佔用",
                        "Failed to register global shortcut (code {status}); it may already be in use by the system or another app"
                    ),
                );
            }
        }
    }

    fn sync_search_history_from(&mut self, from_key: u32) {
        let Some(history) = self
            .windows
            .iter()
            .find(|s| s.key == from_key)
            .map(|s| s.app.search_history.clone())
        else {
            return;
        };
        self.search_history = history.clone();
        for slot in &mut self.windows {
            if slot.key != from_key {
                slot.app.adopt_search_history(history.clone());
            }
        }
        self.save_all_windows();
    }

    #[cfg(target_os = "macos")]
    fn toggle_quick_terminal(&mut self, event_loop: &ActiveEventLoop) {
        if let Some(qkey) = self.quick_key
            && let Some(slot) = self.windows.iter().find(|s| s.key == qkey)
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
            if let Some(slot) = self.windows.iter_mut().find(|s| s.key == qkey) {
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
            Some(k) if self.windows.iter().any(|s| s.key == k && !s.app.should_close) => k,
            _ => match self.spawn_window_inner(event_loop, true, None, false) {
                Some(k) => k,
                None => return,
            },
        };
        if let Some(slot) = self.windows.iter().find(|s| s.key == qkey)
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

    fn target_window_mut(&mut self) -> Option<&mut TincApp> {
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

    fn terminal_window_mut(&mut self) -> Option<&mut TincApp> {
        if let Some(key) = self.focused_key
            && let Some(pos) = self.windows.iter().position(|s| {
                s.key == key
                    && !s.app.is_settings_window
                    && !s.app.should_close
                    && (!s.app.is_quick_terminal || Self::is_slot_visible(s))
            })
        {
            return Some(&mut self.windows[pos].app);
        }
        let pos = self
            .windows
            .iter()
            .position(|s| {
                !s.app.is_settings_window && !s.app.should_close && !s.app.is_quick_terminal
            })
            .or_else(|| {
                self.windows
                    .iter()
                    .position(|s| !s.app.is_settings_window && !s.app.should_close)
            })?;
        Some(&mut self.windows[pos].app)
    }

    /// 判断当前前台窗口是否为独立设置窗口或正展开内嵌设置浮层的窗口。
    fn is_settings_focused(&self) -> bool {
        (self.focused_key.is_some() && self.focused_key == self.settings_key)
            || self
                .windows
                .iter()
                .any(|s| self.focused_key == Some(s.key) && s.app.settings.open)
    }

    /// 在主终端窗口（若当前无终端窗口则退回到焦点/设置窗口）执行更新后台任务调度。
    fn with_update_host(&mut self, f: impl FnOnce(&mut TincApp)) {
        if let Some(app) = self.terminal_window_mut() {
            f(app);
        } else if let Some(app) = self.target_window_mut() {
            f(app);
        }
    }

    fn terminal_window(&self) -> Option<&TincApp> {
        if let Some(key) = self.focused_key
            && let Some(slot) = self.windows.iter().find(|s| {
                s.key == key
                    && !s.app.is_settings_window
                    && !s.app.should_close
                    && (!s.app.is_quick_terminal || Self::is_slot_visible(s))
            })
        {
            return Some(&slot.app);
        }
        self.windows
            .iter()
            .find(|s| {
                !s.app.is_settings_window && !s.app.should_close && !s.app.is_quick_terminal
            })
            .or_else(|| {
                self.windows
                    .iter()
                    .find(|s| !s.app.is_settings_window && !s.app.should_close)
            })
            .map(|s| &s.app)
    }

    fn is_slot_visible(slot: &WindowSlot) -> bool {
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

    fn drop_closed(&mut self, event_loop: &ActiveEventLoop) {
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
            let has_open_normal = self.windows.iter().any(|s| {
                !s.app.is_quick_terminal && !s.app.is_settings_window && !s.app.should_close
            });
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
    }

    fn resolve_ipc_pane(
        &self,
        pane: Option<u16>,
        tag: Option<&str>,
    ) -> Result<Option<u16>, String> {
        if let Some(id) = pane {
            return Ok(Some(id));
        }
        if let Some(tag) = tag.map(str::trim).filter(|s| !s.is_empty()) {
            if let Some(id) = self
                .windows
                .iter()
                .find_map(|s| s.app.ipc_find_pane_by_tag(tag))
            {
                return Ok(Some(id));
            }
            return Err(crate::i18n::tr_fmt!("未找到标签为 '{tag}' 的窗格", "找不到標籤為 '{tag}' 的窗格", "No pane found with tag '{tag}'"));
        }
        Ok(None)
    }

    fn handle_ipc(
        &mut self,
        req: IpcRequest,
        reply: mpsc::Sender<String>,
        event_loop: &ActiveEventLoop,
    ) {
        match req {
            IpcRequest::List => {
                let mut w = crate::ipc::JsonWriter::with_capacity(256);
                w.object(|w| {
                    w.field_bool("ok", true);
                    w.field_array("panes", |w| {
                        for slot in &self.windows {
                            if slot.app.is_settings_window {
                                continue;
                            }
                            let focused = self.focused_key == Some(slot.key);
                            slot.app.write_ipc_panes_json(w, slot.key, focused);
                        }
                    });
                });
                let _ = reply.send(w.into_string());
            }
            IpcRequest::New { cwd, cmd, tag, env } => {
                if !self
                    .windows
                    .iter()
                    .any(|s| !s.app.is_settings_window && !s.app.should_close)
                {
                    self.spawn_window(event_loop);
                }
                let Some(app) = self.terminal_window_mut() else {
                    let _ = reply.send(crate::ipc::json_error(crate::i18n::tr("无可用窗口", "No window available")));
                    return;
                };
                let pane = app.ipc_new_tab(cwd.as_deref(), cmd.as_deref(), tag.as_deref(), env);
                let _ = reply.send(format!(r#"{{"ok":true,"pane":{pane}}}"#));
            }
            IpcRequest::Split {
                pane,
                target_tag,
                direction,
                cwd,
                cmd,
                tag,
            } => {
                let resolved = match self.resolve_ipc_pane(pane, target_tag.as_deref()) {
                    Ok(v) => v,
                    Err(err) => {
                        let _ = reply.send(crate::ipc::json_error(&err));
                        return;
                    }
                };
                let target = if let Some(id) = resolved {
                    self.windows
                        .iter_mut()
                        .find(|s| s.app.ipc_has_pane(id))
                        .map(|s| &mut s.app)
                } else {
                    self.terminal_window_mut()
                };
                let Some(app) = target else {
                    let _ = reply.send(crate::ipc::json_error(crate::i18n::tr("未找到目标窗格", "Target pane not found")));
                    return;
                };
                let resp = match app.ipc_split_pane(
                    resolved,
                    direction,
                    cwd.as_deref(),
                    cmd.as_deref(),
                    tag.as_deref(),
                ) {
                    Ok(new_id) => format!(r#"{{"ok":true,"pane":{new_id}}}"#),
                    Err(err) => crate::ipc::json_error(&err),
                };
                let _ = reply.send(resp);
            }
            IpcRequest::Send {
                pane,
                tag,
                tags,
                text,
                paste,
                enter,
                wait,
                timeout_ms,
            } => {
                if !tags.is_empty() {
                    if wait.is_some() {
                        let _ = reply.send(crate::ipc::json_error(crate::i18n::tr(
                            "批量 --tags 发送暂不支持与 --wait 同时使用，请先执行 tinc send --tags 再配合 tinc wait --tags",
                            "Batch send with --tags cannot be combined with --wait; run `tinc send --tags` followed by `tinc wait --tags`",
                        )));
                        return;
                    }
                    let mut target_ids: Vec<u16> = Vec::new();
                    let mut errors: Vec<String> = Vec::new();
                    for t in &tags {
                        match self.resolve_ipc_pane(None, Some(t.as_str())) {
                            Ok(Some(id)) => {
                                if !target_ids.contains(&id) {
                                    target_ids.push(id);
                                }
                            }
                            Ok(None) => {}
                            Err(err) => errors.push(err),
                        }
                    }
                    let mut sent_ids: Vec<u16> = Vec::new();
                    for id in target_ids {
                        if let Some(slot) = self.windows.iter_mut().find(|s| s.app.ipc_has_pane(id))
                        {
                            match slot.app.ipc_send_input(Some(id), &text, paste, enter) {
                                Ok(pid) => sent_ids.push(pid),
                                Err(err) => errors.push(err),
                            }
                        }
                    }
                    let resp = if sent_ids.is_empty() {
                        let msg = errors.first().cloned().unwrap_or_else(|| {
                            crate::i18n::tr("未找到目标窗格", "Target pane not found").to_owned()
                        });
                        crate::ipc::json_error(&msg)
                    } else {
                        let sent_json: Vec<String> = sent_ids.iter().map(u16::to_string).collect();
                        let err_json: Vec<String> =
                            errors.iter().map(|e| crate::ipc::json_string(e)).collect();
                        format!(
                            r#"{{"ok":true,"sent":[{}],"errors":[{}]}}"#,
                            sent_json.join(","),
                            err_json.join(",")
                        )
                    };
                    let _ = reply.send(resp);
                    return;
                }
                let resolved = match self.resolve_ipc_pane(pane, tag.as_deref()) {
                    Ok(v) => v,
                    Err(err) => {
                        let _ = reply.send(crate::ipc::json_error(&err));
                        return;
                    }
                };
                let target = if let Some(id) = resolved {
                    self.windows
                        .iter_mut()
                        .find(|s| s.app.ipc_has_pane(id))
                        .map(|s| &mut s.app)
                } else {
                    self.terminal_window_mut()
                };
                let Some(app) = target else {
                    let _ = reply.send(crate::ipc::json_error(crate::i18n::tr("未找到目标窗格", "Target pane not found")));
                    return;
                };
                if let Some(cond) = wait {
                    app.ipc_send_and_wait(resolved, &text, paste, enter, cond, timeout_ms, reply);
                } else {
                    let resp = match app.ipc_send_input(resolved, &text, paste, enter) {
                        Ok(id) => format!(r#"{{"ok":true,"pane":{id}}}"#),
                        Err(err) => crate::ipc::json_error(&err),
                    };
                    let _ = reply.send(resp);
                }
            }
            IpcRequest::Wait {
                pane,
                panes,
                tag,
                tags,
                mode,
                until,
                timeout_ms,
            } => {
                let mut resolved_ids: Vec<u16> = Vec::new();
                for id in panes {
                    if !resolved_ids.contains(&id) {
                        resolved_ids.push(id);
                    }
                }
                for t in &tags {
                    match self.resolve_ipc_pane(None, Some(t.as_str())) {
                        Ok(Some(id)) => {
                            if !resolved_ids.contains(&id) {
                                resolved_ids.push(id);
                            }
                        }
                        Ok(None) => {}
                        Err(err) => {
                            let _ = reply.send(crate::ipc::json_error(&err));
                            return;
                        }
                    }
                }
                if resolved_ids.is_empty() {
                    let resolved = match self.resolve_ipc_pane(pane, tag.as_deref()) {
                        Ok(v) => v,
                        Err(err) => {
                            let _ = reply.send(crate::ipc::json_error(&err));
                            return;
                        }
                    };
                    let target = if let Some(id) = resolved {
                        self.windows
                            .iter_mut()
                            .find(|s| s.app.ipc_has_pane(id))
                            .map(|s| &mut s.app)
                    } else {
                        self.terminal_window_mut()
                    };
                    let Some(app) = target else {
                        let _ = reply.send(crate::ipc::json_error(crate::i18n::tr("未找到目标窗格", "Target pane not found")));
                        return;
                    };
                    app.ipc_wait_pane(resolved, until, timeout_ms, reply);
                    return;
                }
                if resolved_ids.len() == 1 {
                    let id = resolved_ids[0];
                    let Some(app) = self
                        .windows
                        .iter_mut()
                        .find(|s| s.app.ipc_has_pane(id))
                        .map(|s| &mut s.app)
                    else {
                        let _ = reply.send(crate::ipc::json_error(&crate::i18n::tr_fmt!("未找到窗格 {id}", "找不到窗格 {id}", "Pane {id} not found")));
                        return;
                    };
                    app.ipc_wait_pane(Some(id), until, timeout_ms, reply);
                    return;
                }
                for &id in &resolved_ids {
                    if !self.windows.iter().any(|s| s.app.ipc_has_pane(id)) {
                        let _ = reply.send(crate::ipc::json_error(&crate::i18n::tr_fmt!("未找到窗格 {id}", "找不到窗格 {id}", "Pane {id} not found")));
                        return;
                    }
                }
                let count = resolved_ids.len();
                let (agg_tx, agg_rx) = mpsc::channel::<String>();
                for id in resolved_ids {
                    if let Some(slot) = self.windows.iter_mut().find(|s| s.app.ipc_has_pane(id)) {
                        slot.app
                            .ipc_wait_pane(Some(id), until, timeout_ms, agg_tx.clone());
                    }
                }
                drop(agg_tx);
                let ms = timeout_ms
                    .unwrap_or(crate::ipc::DEFAULT_WAIT_TIMEOUT_MS)
                    .clamp(100, crate::ipc::MAX_WAIT_TIMEOUT_MS);
                let overall = std::time::Duration::from_millis(ms.saturating_add(1_200));
                let _ = std::thread::Builder::new()
                    .name("tinc-wait-agg".to_owned())
                    .spawn(move || match mode {
                        crate::ipc::WaitMode::Any => {
                            let resp = agg_rx
                                .recv_timeout(overall)
                                .unwrap_or_else(|_| crate::ipc::json_error("wait_timeout"));
                            let _ = reply.send(resp);
                        }
                        crate::ipc::WaitMode::All => {
                            let deadline = std::time::Instant::now() + overall;
                            let mut results = Vec::with_capacity(count);
                            while results.len() < count {
                                let rem = deadline.saturating_duration_since(std::time::Instant::now());
                                if rem.is_zero() {
                                    break;
                                }
                                match agg_rx.recv_timeout(rem) {
                                    Ok(item) => results.push(item),
                                    Err(_) => break,
                                }
                            }
                            let all_ok = results.len() == count
                                && results.iter().all(|r| crate::ipc::json_is_ok(r));
                            let _ = reply.send(format!(
                                r#"{{"ok":{},"mode":"all","results":[{}]}}"#,
                                if all_ok { "true" } else { "false" },
                                results.join(",")
                            ));
                        }
                    });
            }
            IpcRequest::Capture {
                pane,
                tag,
                lines,
                last_command,
                ansi,
            } => {
                let resolved = match self.resolve_ipc_pane(pane, tag.as_deref()) {
                    Ok(v) => v,
                    Err(err) => {
                        let _ = reply.send(crate::ipc::json_error(&err));
                        return;
                    }
                };
                let target = if let Some(id) = resolved {
                    self.windows
                        .iter()
                        .find(|s| s.app.ipc_has_pane(id))
                        .map(|s| &s.app)
                } else {
                    self.terminal_window()
                };
                let Some(app) = target else {
                    let _ = reply.send(crate::ipc::json_error(crate::i18n::tr("未找到目标窗格", "Target pane not found")));
                    return;
                };
                let resp = if last_command {
                    match app.ipc_capture_last_command(resolved, lines, ansi) {
                        Ok(json) => json,
                        Err(err) => crate::ipc::json_error(&err),
                    }
                } else {
                    match app.ipc_capture(resolved, lines, ansi) {
                        Ok((id, text)) => format!(
                            r#"{{"ok":true,"pane":{id},"text":{}}}"#,
                            crate::ipc::json_string(&text)
                        ),
                        Err(err) => crate::ipc::json_error(&err),
                    }
                };
                let _ = reply.send(resp);
            }
            IpcRequest::Rename { pane, tag, name } => {
                let resolved = match self.resolve_ipc_pane(pane, tag.as_deref()) {
                    Ok(v) => v,
                    Err(err) => {
                        let _ = reply.send(crate::ipc::json_error(&err));
                        return;
                    }
                };
                let target = if let Some(id) = resolved {
                    self.windows
                        .iter_mut()
                        .find(|s| s.app.ipc_has_pane(id))
                        .map(|s| &mut s.app)
                } else {
                    self.terminal_window_mut()
                };
                let Some(app) = target else {
                    let _ = reply.send(crate::ipc::json_error(crate::i18n::tr(
                        "未找到目标窗格",
                        "Target pane not found",
                    )));
                    return;
                };
                let resp = match app.ipc_rename_tab(resolved, &name) {
                    Ok(id) => format!(
                        r#"{{"ok":true,"pane":{id},"name":{}}}"#,
                        crate::ipc::json_string(name.trim())
                    ),
                    Err(err) => crate::ipc::json_error(&err),
                };
                let _ = reply.send(resp);
            }
            IpcRequest::Focus { pane, tag } => {
                let resolved = match self.resolve_ipc_pane(pane, tag.as_deref()) {
                    Ok(Some(id)) => id,
                    Ok(None) => {
                        let _ = reply.send(crate::ipc::json_error(crate::i18n::tr("请指定目标窗格或标签", "Please specify a target pane or tag")));
                        return;
                    }
                    Err(err) => {
                        let _ = reply.send(crate::ipc::json_error(&err));
                        return;
                    }
                };
                let Some(pos) = self.windows.iter().position(|s| s.app.ipc_has_pane(resolved))
                else {
                    let _ = reply.send(crate::ipc::json_error(crate::i18n::tr("未找到目标窗格", "Target pane not found")));
                    return;
                };
                let key = self.windows[pos].key;
                self.focused_key = Some(key);
                let resp = match self.windows[pos].app.ipc_focus_pane(resolved) {
                    Ok(()) => format!(r#"{{"ok":true,"pane":{resolved}}}"#),
                    Err(err) => crate::ipc::json_error(&err),
                };
                let _ = reply.send(resp);
            }
            req @ (IpcRequest::Close { .. }
            | IpcRequest::Clear { .. }
            | IpcRequest::Zoom { .. }) => {
                let (pane, tag) = match &req {
                    IpcRequest::Close { pane, tag }
                    | IpcRequest::Clear { pane, tag }
                    | IpcRequest::Zoom { pane, tag } => (*pane, tag.as_deref()),
                    _ => unreachable!(),
                };
                let resolved = match self.resolve_ipc_pane(pane, tag) {
                    Ok(v) => v,
                    Err(err) => {
                        let _ = reply.send(crate::ipc::json_error(&err));
                        return;
                    }
                };
                let target = if let Some(id) = resolved {
                    self.windows
                        .iter_mut()
                        .find(|s| s.app.ipc_has_pane(id))
                        .map(|s| &mut s.app)
                } else {
                    self.terminal_window_mut()
                };
                let Some(app) = target else {
                    let _ = reply.send(crate::ipc::json_error(crate::i18n::tr(
                        "未找到目标窗格",
                        "Target pane not found",
                    )));
                    return;
                };
                let resp = match req {
                    IpcRequest::Close { .. } => match app.ipc_close_pane(resolved) {
                        Ok(id) => format!(r#"{{"ok":true,"pane":{id},"closed":true}}"#),
                        Err(err) => crate::ipc::json_error(&err),
                    },
                    IpcRequest::Clear { .. } => match app.ipc_clear_pane(resolved) {
                        Ok(id) => format!(r#"{{"ok":true,"pane":{id},"cleared":true}}"#),
                        Err(err) => crate::ipc::json_error(&err),
                    },
                    IpcRequest::Zoom { .. } => match app.ipc_zoom_pane(resolved) {
                        Ok((id, zoomed)) => {
                            format!(r#"{{"ok":true,"pane":{id},"zoomed":{zoomed}}}"#)
                        }
                        Err(err) => crate::ipc::json_error(&err),
                    },
                    _ => unreachable!(),
                };
                let _ = reply.send(resp);
            }
            IpcRequest::Tag { pane, tag } => {
                let target = if let Some(id) = pane {
                    self.windows
                        .iter_mut()
                        .find(|s| s.app.ipc_has_pane(id))
                        .map(|s| &mut s.app)
                } else {
                    self.terminal_window_mut()
                };
                let Some(app) = target else {
                    let _ = reply.send(crate::ipc::json_error(crate::i18n::tr("未找到目标窗格", "Target pane not found")));
                    return;
                };
                let resp = match app.ipc_set_tag(pane, &tag) {
                    Ok(id) => format!(
                        r#"{{"ok":true,"pane":{id},"tag":{}}}"#,
                        crate::ipc::json_string(tag.trim())
                    ),
                    Err(err) => crate::ipc::json_error(&err),
                };
                let _ = reply.send(resp);
            }
            IpcRequest::Preview {
                paths,
                close,
                ..
            } => {
                if close {
                    #[cfg(target_os = "macos")]
                    crate::macos::quick_look_close();
                    let _ = reply.send(r#"{"ok":true,"closed":true}"#.to_owned());
                } else {
                    let resolved: Vec<std::path::PathBuf> =
                        paths.into_iter().map(std::path::PathBuf::from).collect();
                    let count = resolved.len();
                    #[cfg(target_os = "macos")]
                    {
                        if !crate::macos::quick_look_preview(&resolved) {
                            crate::app::open_paths_with_system(&resolved);
                        }
                    }
                    #[cfg(not(target_os = "macos"))]
                    crate::app::open_paths_with_system(&resolved);
                    let _ = reply.send(format!(r#"{{"ok":true,"count":{count}}}"#));
                }
            }
        }
    }

    /// 取消最小化并将指定窗口带到前台聚焦（对齐 Winc `d832180b`）。
    fn raise_window(&mut self, key: u32) {
        self.focused_key = Some(key);
        if let Some(slot) = self.windows.iter().find(|s| s.key == key)
            && let Some(window) = &slot.app.window
        {
            window.set_minimized(false);
            window.focus_window();
        }
    }

    fn jump_next_attention(&mut self) {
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
    fn prepare_app_exit(&mut self) {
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
        crate::paths::flush_async_writes();
        if let Some(marker) = self.running_marker.take() {
            crate::app::output::mark_clean_exit(&marker);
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
                if let Some(slot) = self.windows.iter_mut().find(|s| s.key == key) {
                    slot.app.poll_terminal();
                }
            }
            TincEvent::NewWindow => {
                if let Some(key) = self.spawn_window(event_loop) {
                    self.raise_window(key);
                }
            }
            TincEvent::OpenSettings(page) => {
                self.open_settings_window(event_loop, page);
            }
            TincEvent::ConfigChanged(key) => {
                self.sync_config_from(key);
            }
            TincEvent::SearchHistoryChanged(key) => {
                self.sync_search_history_from(key);
            }
            TincEvent::SaveState => {
                self.save_all_windows();
            }
            TincEvent::MenuCommand(cmd) => match cmd {
                MenuCommand::NewWindow => {
                    if let Some(key) = self.spawn_window(event_loop) {
                        self.raise_window(key);
                    }
                }
                MenuCommand::Settings => {
                    if let Some(skey) = self.settings_key
                        && self.focused_key == Some(skey)
                        && let Some(slot) = self
                            .windows
                            .iter_mut()
                            .find(|s| s.key == skey && !s.app.should_close)
                    {
                        slot.app.close_settings();
                    } else {
                        self.open_settings_window(event_loop, None);
                    }
                }
                MenuCommand::Shortcuts => {
                    self.open_settings_window(event_loop, Some(crate::app::settings::Page::Shortcuts));
                }
                MenuCommand::OpenGitHub => {
                    crate::app::open_url(&crate::app::update::repo_url());
                }
                MenuCommand::About => {
                    self.open_settings_window(event_loop, Some(crate::app::settings::Page::About));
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
                            app.set_focus(crate::app::Focus::SettingsSearch);
                            app.request_redraw();
                            self.drop_closed(event_loop);
                            return;
                        }
                        if !other.is_settings_window_command() {
                            self.drop_closed(event_loop);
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
            },
            TincEvent::Ipc(req, reply) => {
                self.handle_ipc(req, reply, event_loop);
            }
            #[cfg(target_os = "macos")]
            TincEvent::NativeText(key, text) => {
                if let Some(slot) = self.windows.iter_mut().find(|s| s.key == key) {
                    slot.app.on_ime_commit(&text);
                }
            }
            #[cfg(target_os = "macos")]
            TincEvent::OpenTargets(targets) => {
                if !self.windows.iter().any(|s| {
                    !s.app.is_settings_window && !s.app.is_quick_terminal && !s.app.should_close
                }) {
                    self.spawn_window(event_loop);
                }
                let target_key = self
                    .focused_key
                    .filter(|&k| {
                        self.windows.iter().any(|s| {
                            s.key == k
                                && !s.app.is_settings_window
                                && !s.app.is_quick_terminal
                                && !s.app.should_close
                        })
                    })
                    .or_else(|| {
                        self.windows
                            .iter()
                            .find(|s| {
                                !s.app.is_settings_window
                                    && !s.app.is_quick_terminal
                                    && !s.app.should_close
                            })
                            .map(|s| s.key)
                    });
                if let Some(key) = target_key {
                    if let Some(slot) = self.windows.iter_mut().find(|s| s.key == key) {
                        slot.app.open_targets(&targets);
                    }
                    self.raise_window(key);
                }
            }
            #[cfg(target_os = "macos")]
            TincEvent::ShellCommandDone(key, done) => {
                if let Some(slot) = self.windows.iter_mut().find(|s| s.key == key) {
                    slot.app.on_shell_command_done(done);
                }
            }
            #[cfg(target_os = "macos")]
            TincEvent::ToggleQuickTerminal => {
                self.toggle_quick_terminal(event_loop);
            }
            #[cfg(target_os = "macos")]
            TincEvent::RepositionTrafficLights(key) => {
                if let Some(slot) = self.windows.iter_mut().find(|s| s.key == key) {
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
                #[cfg(not(target_os = "macos"))]
                let _ = app_path;
                event_loop.exit();
                return;
            }
            TincEvent::ShellsDetected(shells) => {
                self.shells_probing = false;
                self.shells = Some(shells.clone());
                for slot in &mut self.windows {
                    slot.app.shells = shells.clone();
                    if slot.app.is_settings_window {
                        slot.app.request_redraw();
                    }
                }
            }
            TincEvent::InstalledAgentsDetected(agents) => {
                self.agents_probing = false;
                self.installed_agents = Some(agents.clone());
                for slot in &mut self.windows {
                    slot.app.adopt_installed_agents(agents.clone());
                }
            }
            TincEvent::HcAvailabilityProbed(available) => {
                self.hc_available = available;
                for slot in &mut self.windows {
                    slot.app.hc_available = available;
                    if slot.app.is_settings_window {
                        slot.app.request_redraw();
                    }
                }
                if available && let Some(app) = self.terminal_window_mut() {
                    app.maybe_show_hc_guide_notice();
                }
            }
            TincEvent::ThemesLoaded(themes) => {
                self.custom_themes_loading = false;
                self.custom_themes_loaded = true;
                self.themes = Arc::clone(&themes);
                for slot in &mut self.windows {
                    slot.app.themes = Arc::clone(&themes);
                    if slot.app.is_settings_window {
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
                            .any(|s| s.key == fkey && !s.app.should_close)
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
        }
        self.drop_closed(event_loop);
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, id: WindowId, event: WindowEvent) {
        let Some(pos) = self
            .windows
            .iter()
            .position(|s| s.app.window.as_ref().is_some_and(|w| w.id() == id))
        else {
            return;
        };
        let key = self.windows[pos].key;
        if matches!(event, WindowEvent::Focused(true)) {
            self.focused_key = Some(key);
        }
        let mut check_all_hidden = false;
        let app = &mut self.windows[pos].app;
        if app.should_close {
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
                app.on_resized();
            }
            WindowEvent::Occluded(occluded) => {
                app.on_occluded(occluded);
                check_all_hidden = occluded;
            }
            WindowEvent::ThemeChanged(theme) => {
                app.apply_system_theme(theme);
                #[cfg(target_os = "macos")]
                let _ = self.proxy.send_event(TincEvent::RepositionTrafficLights(key));
            }
            WindowEvent::Focused(focused) => {
                app.on_focus(focused);
                #[cfg(target_os = "macos")]
                if !focused
                    && Some(key) == self.quick_key
                    && self.prefs.quick_terminal_hide_on_blur
                    && !app.settings.open
                    && app.confirm.is_none()
                    && let Some(window) = &app.window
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
                app.on_dropped_file(&path);
            }
            WindowEvent::KeyboardInput {
                event,
                is_synthetic: false,
                ..
            } => {
                app.track_option_side(&event);
                #[cfg(target_os = "macos")]
                let event = crate::macos::with_inserted_text(event);
                app.on_key(&event);
            }
            WindowEvent::Ime(Ime::Preedit(text, cursor)) => {
                app.on_ime_preedit(&text, cursor);
            }
            WindowEvent::Ime(Ime::Commit(text)) => {
                app.on_ime_commit(&text);
            }
            WindowEvent::CursorMoved { position, .. } => {
                let scale = app.renderer.as_ref().map_or(1.0, |r| r.scale());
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
            _ => {}
        }
        app.settle_focus();
        if check_all_hidden
            && self
                .windows
                .iter()
                .all(|s| s.app.should_close || s.app.is_hidden())
        {
            crate::view::agent_icons::clear_rgba_cache();
            crate::view::clear_about_logo_caches();
        }
        self.drop_closed(event_loop);
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        // 在 window_event 完全返回 AppKit 后再真正释放已关闭窗口，避免在
        // `windowShouldClose:` 回调栈内析构 NSWindow / NSThemeFrame。
        if self.windows.iter().any(|slot| slot.app.should_close) {
            self.windows.retain(|slot| !slot.app.should_close);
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
                event_loop.exit();
                return;
            }
        }
        let update_wake = self.poll_auto_update_check();
        let warmup_wake = self.poll_deferred_warmup();
        let wake = self
            .windows
            .iter_mut()
            .filter_map(|slot| slot.app.next_wake())
            .chain(update_wake)
            .chain(warmup_wake)
            .min();
        event_loop.set_control_flow(wake.map_or(ControlFlow::Wait, ControlFlow::WaitUntil));
    }

    fn exiting(&mut self, _event_loop: &ActiveEventLoop) {
        self.prepare_app_exit();
    }
}

/// 版本升级后首次启动时在后台同步已安装的 Agent Hooks/Skill，并检测 `/usr/local/bin/tinc` 是否需要更新。
fn spawn_post_upgrade_sync(proxy: EventLoopProxy<TincEvent>) {
    let _ = std::thread::Builder::new()
        .name("tinc-post-upgrade".to_owned())
        .spawn(move || {
            for (kind, status) in crate::agent::detect_installed_agents() {
                if status.hooks_installed || status.skill_installed {
                    let _ = crate::agent::install_all_for(kind);
                }
            }
            #[cfg(target_os = "macos")]
            {
                use crate::shell_command::{InstallStatus, Outcome, current_status, install, placement};
                if current_status() == InstallStatus::Outdated
                    && let Some(place) = placement()
                    && !matches!(install(&place), Outcome::Installed)
                {
                    let msg = crate::i18n::tr(
                        "Tinc 已升级，/usr/local/bin/tinc 需要更新以匹配新版本",
                        "Tinc was updated; /usr/local/bin/tinc needs updating to match",
                    )
                    .to_owned();
                    let _ = proxy.send_event(TincEvent::PostUpgradeNotice(msg));
                }
            }
            #[cfg(not(target_os = "macos"))]
            let _ = proxy;
        });
}

/// 启动 Tinc 事件循环。
pub fn run() {
    crate::shell_command::enter_real_path();
    let config = crate::paths::config_path()
        .and_then(|path| Config::reload_from(&path).map(|(c, _)| c))
        .unwrap_or_default();
    crate::i18n::apply_choice(config.language);
    #[cfg(target_os = "macos")]
    crate::macos::sync_apple_languages(config.language.unwrap_or_default());
    let built_in = Themes::built_in();
    let (themes, custom_themes_loaded) = if config_uses_only_builtin_themes(&config, &built_in) {
        (Arc::new(built_in), false)
    } else {
        let themes_dir = crate::paths::themes_dir();
        let (loaded, _) = Themes::load(themes_dir.as_deref());
        (Arc::new(loaded), true)
    };
    let event_loop = match EventLoop::<TincEvent>::with_user_event().build() {
        Ok(el) => el,
        Err(err) => {
            eprintln!("{}", crate::i18n::tr_fmt!("tinc: 无法创建事件循环：{err}", "tinc: 無法建立事件迴圈：{err}", "tinc: failed to create event loop: {err}"));
            return;
        }
    };
    #[cfg(target_os = "macos")]
    {
        let proxy = event_loop.create_proxy();
        crate::macos::on_open_files(move |targets| {
            let _ = proxy.send_event(TincEvent::OpenTargets(targets));
        });
    }
    let _ipc_guard = crate::ipc::start_server({
        let proxy = event_loop.create_proxy();
        move |req, reply| {
            let _ = proxy.send_event(TincEvent::Ipc(req, reply));
        }
    });
    let mut shell = TincShell::new(
        event_loop.create_proxy(),
        config,
        themes,
        custom_themes_loaded,
    );
    if let Err(err) = event_loop.run_app(&mut shell) {
        eprintln!("{}", crate::i18n::tr_fmt!("tinc: 事件循环异常退出：{err}", "tinc: 事件迴圈異常結束：{err}", "tinc: event loop exited abnormally: {err}"));
    }
}

/// 从待恢复窗口队列中优先取出初始焦点窗口；若索引越界则回退为最后一个窗口。
fn take_focused_pending_window(
    pending: &mut Vec<SavedWindow>,
    initial_focused: usize,
) -> Option<SavedWindow> {
    if pending.is_empty() {
        return None;
    }
    let idx = if initial_focused < pending.len() {
        initial_focused
    } else {
        pending.len() - 1
    };
    Some(pending.remove(idx))
}

/// 判断配置所指定的深/浅色主题是否均已包含在内置主题中（未指定时默认命中内置首项）。
fn config_uses_only_builtin_themes(config: &Config, built_in: &Themes) -> bool {
    let dark_ok = config
        .dark_theme
        .as_deref()
        .is_none_or(|id| built_in.index_of(true, id).is_some());
    let light_ok = config
        .light_theme
        .as_deref()
        .is_none_or(|id| built_in.index_of(false, id).is_some());
    dark_ok && light_ok
}

/// 判断启动阶段是否需要同步探测 `herdr-core` (`hc`) 可执行文件：
/// 仅当配置后端为 `HerdrCore` 或待恢复会话（含下拉终端）存在 `hc` 窗格时返回 `true`。
fn should_probe_hc_on_startup(
    hc_config: &crate::app::hc::HcConfig,
    pending_windows: &[SavedWindow],
    quick_saved: Option<&SavedWindow>,
) -> bool {
    if hc_config.backend == crate::app::hc::TerminalBackend::HerdrCore {
        return true;
    }
    pending_windows
        .iter()
        .chain(quick_saved)
        .flat_map(|w| w.tabs.iter())
        .flat_map(|t| t.panes.iter())
        .any(|p| p.hc.is_some())
}

/// 汇总待落盘的 `TincState`；当普通窗口列表为空且存在下拉终端快照时，保留已有磁盘状态中的
/// `windows` 与 `focused`，仅更新 `quick_terminal` 与 `search_history`，避免清空普通窗口快照。
fn build_state_for_save(
    saved: Vec<crate::app::state::SavedWindow>,
    focused: usize,
    quick: Option<crate::app::state::SavedWindow>,
    search_history: Vec<String>,
    load_existing: impl FnOnce() -> TincState,
) -> Option<TincState> {
    if saved.is_empty() {
        let quick = quick?;
        let mut existing = load_existing();
        existing.last_version = Some(winc_version::VERSION.to_owned());
        existing.quick_terminal = Some(quick);
        existing.search_history = search_history;
        return Some(existing);
    }
    Some(TincState {
        last_version: Some(winc_version::VERSION.to_owned()),
        focused: focused.min(saved.len().saturating_sub(1)),
        windows: saved,
        search_history,
        quick_terminal: quick,
    })
}

#[cfg(test)]
mod tests {
    use super::{
        build_state_for_save, config_uses_only_builtin_themes, should_probe_hc_on_startup,
        take_focused_pending_window,
    };
    use crate::app::hc::{HcConfig, TerminalBackend};
    use crate::app::state::{SavedPane, SavedTab, SavedWindow, TincState};
    use crate::app::tabs::{DeferredPaneSpawn, DeferredTabSpawn, pop_deferred_tab_for_pane};
    use crate::app::TextMetrics;
    use crate::theme::{Themes, ViewFonts};

    fn sample_window(cwd: &str) -> SavedWindow {
        SavedWindow {
            tabs: vec![SavedTab {
                name: String::new(),
                pinned: false,
                broadcast: false,
                zoomed: None,
                panes: vec![SavedPane {
                    cwd: cwd.to_owned(),
                    share: 1.0,
                    hc: None,
                    hc_attached: false,
                    daemon_session: None,
                    daemon_socket: None,
                    output: None,
                    locked: false,
                    tag: None,
                }],
                pane_at: 0,
                layout: None,
            }],
            ..SavedWindow::default()
        }
    }

    #[test]
    fn build_state_for_save_skips_when_both_normal_and_quick_are_empty() {
        let out = build_state_for_save(Vec::new(), 0, None, vec!["foo".to_owned()], || {
            panic!("should not load existing state when nothing to save")
        });
        assert!(out.is_none());
    }

    #[test]
    fn build_state_for_save_preserves_existing_windows_when_only_quick_terminal_is_open() {
        let existing_normal = sample_window("/tmp/normal");
        let new_quick = sample_window("/tmp/quick");
        let existing_state = TincState {
            last_version: Some("0.0.1".to_owned()),
            focused: 0,
            windows: vec![existing_normal],
            search_history: vec!["old".to_owned()],
            quick_terminal: None,
        };
        let out = build_state_for_save(
            Vec::new(),
            0,
            Some(new_quick),
            vec!["new".to_owned()],
            move || existing_state,
        )
        .expect("should produce state when quick terminal snapshot exists");
        assert_eq!(out.windows.len(), 1);
        assert_eq!(out.windows[0].tabs[0].panes[0].cwd, "/tmp/normal");
        assert_eq!(out.focused, 0);
        assert_eq!(
            out.quick_terminal
                .as_ref()
                .and_then(|w| w.tabs.first())
                .and_then(|t| t.panes.first())
                .map(|p| p.cwd.as_str()),
            Some("/tmp/quick")
        );
        assert_eq!(out.search_history, vec!["new".to_owned()]);
    }

    #[test]
    fn should_probe_hc_on_startup_skips_for_local_without_hc_panes() {
        let mut cfg = HcConfig::default();
        cfg.backend = TerminalBackend::Local;
        let normal = vec![sample_window("/tmp/a")];
        let quick = sample_window("/tmp/q");
        assert!(!should_probe_hc_on_startup(&cfg, &normal, Some(&quick)));
    }

    #[test]
    fn should_probe_hc_on_startup_triggers_for_herdr_core_backend() {
        let mut cfg = HcConfig::default();
        cfg.backend = TerminalBackend::HerdrCore;
        assert!(should_probe_hc_on_startup(&cfg, &[], None));
    }

    #[test]
    fn should_probe_hc_on_startup_triggers_when_any_saved_pane_has_hc() {
        let mut cfg = HcConfig::default();
        cfg.backend = TerminalBackend::Local;
        let mut win = sample_window("/tmp/a");
        win.tabs[0].panes[0].hc = Some("127.0.0.1:9999".to_owned());
        assert!(should_probe_hc_on_startup(&cfg, &[win], None));

        let mut quick = sample_window("/tmp/q");
        quick.tabs[0].panes[0].hc = Some("127.0.0.1:9998".to_owned());
        assert!(should_probe_hc_on_startup(&cfg, &[], Some(&quick)));
    }

    #[test]
    fn text_metrics_placeholder_has_positive_non_zero_cell() {
        let fonts = ViewFonts::of(&winc_config::Config::default());
        let metrics = TextMetrics::placeholder(&fonts);
        assert!(metrics.terminal_cell >= 1.0);
        assert!(metrics.terminal.ascent > 0.0);
        assert!(metrics.terminal.descent > 0.0);
        assert!(metrics.ui.cap_height > 0.0);
        assert!(metrics.ui.x_height > 0.0);
    }

    #[test]
    fn config_uses_only_builtin_themes_matches_defaults_and_detects_custom() {
        let built_in = Themes::built_in();
        let mut cfg = winc_config::Config::default();
        assert!(config_uses_only_builtin_themes(&cfg, &built_in));

        cfg.dark_theme = Some("winc-night".to_owned());
        cfg.light_theme = Some("veil-snow".to_owned());
        assert!(config_uses_only_builtin_themes(&cfg, &built_in));

        cfg.dark_theme = Some("my-custom-dark-theme".to_owned());
        assert!(!config_uses_only_builtin_themes(&cfg, &built_in));
    }

    #[test]
    fn take_focused_pending_window_prioritizes_focused_and_preserves_rest_for_save() {
        let mut pending = vec![
            sample_window("/tmp/w0"),
            sample_window("/tmp/w1"),
            sample_window("/tmp/w2"),
        ];
        let focused_win = take_focused_pending_window(&mut pending, 1).expect("focused window");
        assert_eq!(focused_win.tabs[0].panes[0].cwd, "/tmp/w1");
        assert_eq!(pending.len(), 2);
        assert_eq!(pending[0].tabs[0].panes[0].cwd, "/tmp/w0");
        assert_eq!(pending[1].tabs[0].panes[0].cwd, "/tmp/w2");

        // 模拟中途保存：已打开的焦点窗口 + 尚未错峰恢复的 pending_windows 合并保存，不丢失任何窗口。
        let mut merged = vec![focused_win];
        merged.extend(pending.iter().cloned());
        let saved = build_state_for_save(merged, 0, None, Vec::new(), TincState::default)
            .expect("saved state");
        assert_eq!(saved.windows.len(), 3);
        assert_eq!(saved.focused, 0);
        assert_eq!(saved.windows[0].tabs[0].panes[0].cwd, "/tmp/w1");
        assert_eq!(saved.windows[1].tabs[0].panes[0].cwd, "/tmp/w0");
        assert_eq!(saved.windows[2].tabs[0].panes[0].cwd, "/tmp/w2");
    }

    #[test]
    fn pop_deferred_tab_for_pane_pops_matching_tab_on_demand_and_preserves_fifo_order() {
        let mut queue = std::collections::VecDeque::new();
        queue.push_back(DeferredTabSpawn {
            pane_ids: vec![10, 11],
            panes: vec![DeferredPaneSpawn::Hc {
                pane_id: 10,
                generation: 1,
                addr: "127.0.0.1:1".to_owned(),
                cwd_str: "/tmp".to_owned(),
            }],
        });
        queue.push_back(DeferredTabSpawn {
            pane_ids: vec![20, 21],
            panes: vec![DeferredPaneSpawn::Hc {
                pane_id: 20,
                generation: 2,
                addr: "127.0.0.1:2".to_owned(),
                cwd_str: "/tmp".to_owned(),
            }],
        });
        queue.push_back(DeferredTabSpawn {
            pane_ids: vec![30],
            panes: vec![],
        });

        // 按需切换到窗格 21 所在标签：优先弹出第 2 项，且不影响剩余队列 FIFO 顺序。
        let popped = pop_deferred_tab_for_pane(&mut queue, 21).expect("matching deferred tab");
        assert_eq!(popped.pane_ids, vec![20, 21]);
        assert!(pop_deferred_tab_for_pane(&mut queue, 21).is_none());
        assert_eq!(queue.len(), 2);
        assert_eq!(queue.pop_front().unwrap().pane_ids, vec![10, 11]);
        assert_eq!(queue.pop_front().unwrap().pane_ids, vec![30]);
    }
}
