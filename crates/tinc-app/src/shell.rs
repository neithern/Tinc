//! 独立多窗口事件循环（基于 `winit` 的 `ApplicationHandler`）。

mod events;
mod ipc_dispatch;
mod state_sync;
#[cfg(test)]
mod tests;
mod windows;

use std::path::PathBuf;
use std::sync::{Arc, Mutex, mpsc};

use cpui_render::FontSystem;
use winc_config::Config;
use winit::event_loop::{EventLoop, EventLoopProxy};

use crate::app::OpenTarget;
use crate::app::state::{SavedWindow, SharedUiState, TincState};
use crate::app::{NoticeLevel, SettingsChange, TincApp, ToastAction, ToastActionKind};
use crate::ipc::IpcRequest;
use crate::menu::MenuCommand;
use crate::theme::Themes;

/// 可选的轻量冷启动阶段计时器（设置 `TINC_STARTUP_TRACE=1` 时向 stderr 输出各阶段毫秒耗时，未设置时零开销）。
pub(super) struct StartupTrace {
    start: Option<std::time::Instant>,
    first_window_logged: bool,
}

impl StartupTrace {
    fn from_env() -> Self {
        let enabled = std::env::var_os("TINC_STARTUP_TRACE")
            .is_some_and(|v| !v.is_empty() && v != "0");
        Self {
            start: enabled.then(std::time::Instant::now),
            first_window_logged: false,
        }
    }

    pub(super) fn mark(&self, label: &str) {
        if let Some(start) = self.start {
            let ms = start.elapsed().as_secs_f64() * 1000.0;
            eprintln!("[tinc:startup] +{ms:.1}ms {label}");
        }
    }

    pub(super) fn mark_first_window(&mut self, label: &str) {
        if !self.first_window_logged {
            self.first_window_logged = true;
            self.mark(label);
        }
    }
}

/// 后台 `tinc-pty` 预热槽：`None` 表示仍在握手中，`Some(result)` 表示已结束（成功或失败）。
type PrewarmSlot = Arc<(
    Mutex<Option<Option<crate::app::helper::PtyTransport>>>,
    std::sync::Condvar,
)>;

/// 后台预热工作线程的 RAII 兜底守卫：即使提前返回或 panic 也保证向槽位写入 `Some(None)` 并通知事件循环，避免主窗口永久等待。
struct PrewarmNotifyGuard {
    key: u32,
    slot: PrewarmSlot,
    proxy: EventLoopProxy<TincEvent>,
    completed: bool,
}

impl PrewarmNotifyGuard {
    fn finish(mut self, transport: Option<crate::app::helper::PtyTransport>) {
        self.completed = true;
        {
            let mut guard = self.slot.0.lock().unwrap_or_else(|e| e.into_inner());
            *guard = Some(transport);
        }
        self.slot.1.notify_all();
        let _ = self.proxy.send_event(TincEvent::PrewarmReady(self.key));
    }
}

impl Drop for PrewarmNotifyGuard {
    fn drop(&mut self) {
        if !self.completed {
            {
                let mut guard = self.slot.0.lock().unwrap_or_else(|e| e.into_inner());
                if guard.is_none() {
                    *guard = Some(None);
                }
            }
            self.slot.1.notify_all();
            let _ = self.proxy.send_event(TincEvent::PrewarmReady(self.key));
        }
    }
}

/// 窗口向 `TincShell` 事件循环发送异步通知的统一轻量桥接器（替代原先 12 个 `Arc<dyn Fn>` 回调）。
#[derive(Clone)]
pub(crate) struct ShellBridge {
    proxy: EventLoopProxy<TincEvent>,
    window_key: u32,
}

impl ShellBridge {
    pub(crate) fn new(proxy: EventLoopProxy<TincEvent>, window_key: u32) -> Self {
        Self { proxy, window_key }
    }

    pub(crate) fn open_window(&self) {
        let _ = self.proxy.send_event(TincEvent::NewWindow);
    }

    pub(crate) fn open_settings(&self, page: Option<crate::app::settings::Page>) {
        let _ = self.proxy.send_event(TincEvent::OpenSettings(page));
    }

    pub(crate) fn open_add_custom_agent(&self) {
        let _ = self.proxy.send_event(TincEvent::OpenAddCustomAgent);
    }

    pub(crate) fn notify_settings(&self, change: Box<SettingsChange>) {
        let _ = self.proxy.send_event(TincEvent::SettingsChanged(change));
    }

    /// 后台读完崩溃回放后通知对应窗口发出延迟的 Spawn。
    pub(crate) fn notify_replay_ready(&self, pane_id: u16, bytes: Vec<u8>) {
        let _ = self.proxy.send_event(TincEvent::ReplayReady {
            window_key: self.window_key,
            pane_id,
            bytes,
        });
    }

    pub(crate) fn save_state(&self) {
        let _ = self.proxy.send_event(TincEvent::SaveState);
    }

    pub(crate) fn quit(&self) {
        let _ = self.proxy.send_event(TincEvent::Quit);
    }

    pub(crate) fn check_updates(&self) {
        let _ = self
            .proxy
            .send_event(TincEvent::MenuCommand(MenuCommand::CheckForUpdates));
    }

    pub(crate) fn install_update(&self, version: String, release_url: String) {
        let _ = self
            .proxy
            .send_event(TincEvent::InstallUpdate(version, release_url));
    }

    pub(crate) fn notify_update_state(&self, state: crate::app::update::UpdateUiState) {
        let _ = self.proxy.send_event(TincEvent::UpdateStateChanged(state));
    }

    pub(crate) fn relaunch(&self, app_path: PathBuf) {
        let _ = self.proxy.send_event(TincEvent::RelaunchApp(app_path));
    }

    pub(crate) fn request_agents_probe(&self, force: bool) {
        let _ = self
            .proxy
            .send_event(TincEvent::ProbeInstalledAgents(force));
    }

    pub(crate) fn request_connect_probe(&self) {
        let _ = self.proxy.send_event(TincEvent::ProbeConnectMenu);
    }

    pub(crate) fn request_shells_probe(&self) {
        let _ = self.proxy.send_event(TincEvent::ProbeShells);
    }

    #[cfg(not(target_os = "macos"))]
    pub(crate) fn notify_start_folder_picked(&self, path: Option<PathBuf>) {
        let _ = self
            .proxy
            .send_event(TincEvent::StartFolderPicked(self.window_key, path));
    }

    #[cfg(target_os = "macos")]
    pub(crate) fn notify_shell_command(&self, done: crate::shell_command::Done) {
        let _ = self
            .proxy
            .send_event(TincEvent::ShellCommandDone(self.window_key, done));
    }
}

/// 发往 Tinc 事件循环的自定义事件。
#[derive(Debug)]
pub(crate) enum TincEvent {
    /// 指定窗口的终端辅助进程 `tinc-pty` 有新消息到达。
    Terminal(u32),
    /// 请求新建一个独立终端窗口（`⌘N`）。
    NewWindow,
    /// 打开或聚焦独立单例设置窗口（可选指定初始分类页）。
    OpenSettings(Option<crate::app::settings::Page>),
    /// 打开或聚焦独立设置窗口「Agent」页并展开「添加自定义 Agent」内联表单。
    OpenAddCustomAgent,
    /// 指定窗口提交了一份设置变更快照（配置/偏好/hc），由外壳权威合并并广播。
    SettingsChanged(Box<SettingsChange>),
    /// 汇总所有普通窗口状态并写回 `state.json`。
    SaveState,
    /// 请求退出整个应用（保存会话并结束事件循环）。
    Quit,
    /// 顶部菜单栏或右键菜单触发的命令。
    MenuCommand(MenuCommand),
    /// 本地 Unix Socket IPC 控制请求（供 `tinc` CLI 与 AI Agent 使用）。
    Ipc(IpcRequest, mpsc::Sender<String>),
    /// macOS 字符面板（表情与符号）等在按键外提交的原生文字。
    #[cfg(target_os = "macos")]
    NativeText(u32, String),
    /// 访达/桌面文件管理器「打开方式」、拖到程序坞、`ssh://` 链接或命令行位置参数交来的打开目标。
    OpenTargets(Vec<OpenTarget>),
    /// Linux D-Bus 单实例（`org.freedesktop.Application`）转发来的激活请求、打开目标与 Wayland 激活令牌。
    #[cfg(target_os = "linux")]
    ActivateInstance {
        targets: Vec<OpenTarget>,
        activation_token: Option<String>,
    },
    /// Wayland 原生 `wl_data_device` 拖放落入的文件/目录路径及表面内坐标。
    #[cfg(all(unix, not(target_os = "macos")))]
    WaylandDroppedFiles {
        surface_id: Option<u32>,
        pos: (f32, f32),
        paths: Vec<PathBuf>,
    },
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
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    PostUpgradeNotice(String),
    /// 任意窗口的软件更新状态变更（同步给外壳及其他窗口的设置页）。
    UpdateStateChanged(crate::app::update::UpdateUiState),
    /// 触发指定版本的应用内下载与安装。
    InstallUpdate(String, String),
    /// 应用内升级替换 `.app` 完成后重启新版本并退出当前进程。
    RelaunchApp(PathBuf),
    /// 后台异步探测完成后的完整本地 Shell 列表。
    ShellsDetected(Vec<crate::app::terminal::ShellChoice>),
    /// 按需请求后台异步探测完整本地 Shell 列表（例如命令面板进入「选择 Shell」子选择器）。
    ProbeShells,
    /// 后台异步探测完成后的本机已安装 AI Agent 及其集成状态列表。
    InstalledAgentsDetected(Vec<(crate::agent::AgentKind, crate::agent::AgentStatus)>),
    /// 窗口首次使用 Agent 相关入口或设置页点击刷新时，按需请求后台异步探测本机已安装 AI Agent（`force = true` 强制重扫）。
    ProbeInstalledAgents(bool),
    /// 窗口首次点击顶栏「连接到…」按钮时按需请求后台探测 `~/.ssh/config` 与 `hc` 可用性。
    ProbeConnectMenu,
    /// 按需「连接到…」后台探测完成（附带本次探测到的 `hc` 可用性）。
    ConnectMenuReady(Option<bool>),
    /// 后台异步加载完成后的完整主题列表（含自定义主题目录）。
    ThemesLoaded(Arc<Themes>),
    /// 后台 `tinc-pty` 预热完成（成功或失败），通知对应窗口非阻塞挂接或回退。
    PrewarmReady(u32),
    /// 错峰恢复下一个尚未创建的后台会话窗口（每次 1 个，避免阻塞首窗绘制与抢占焦点）。
    RestoreNextWindow,
    /// 后台崩溃回放读取完成，可发出之前延迟的 Spawn。
    ReplayReady {
        window_key: u32,
        pane_id: u16,
        bytes: Vec<u8>,
    },
    /// 非 macOS 后台经 XDG 桌面门户监听到 GTK/GNOME 窗口按钮排布变化。
    #[cfg(not(target_os = "macos"))]
    WindowControlsChanged(crate::linux_chrome::WindowControls),
    /// 非 macOS 后台经 XDG 桌面门户监听到 GTK/GNOME 系统界面或等宽字体变化。
    #[cfg(not(target_os = "macos"))]
    SystemFontsChanged,
    /// 非 macOS 后台经 XDG 桌面门户监听到系统深浅色外观变化。
    #[cfg(not(target_os = "macos"))]
    SystemThemeChanged(winit::window::Theme),
    /// 非 macOS 经 XDG 桌面门户目录选择器结束（确认返回路径，取消返回 `None` 以释放父窗口导出守卫）。
    #[cfg(not(target_os = "macos"))]
    StartFolderPicked(u32, Option<PathBuf>),
}

struct WindowSlot {
    key: u32,
    app: TincApp,
    /// 持有 `text_input` 返回的 `InputContext`，确保窗口存活期间 `firstRectForCharacterRange:` 与原生文字事件保持有效。
    #[cfg(target_os = "macos")]
    _text_input: Option<std::rc::Rc<crate::macos::InputContext>>,
}

impl WindowSlot {
    /// 是否为尚未关闭的终端窗口（含下拉终端，不含独立设置窗口）。
    fn is_open_terminal(&self) -> bool {
        !self.app.window_host.flags.is_settings_window && !self.app.window_host.flags.should_close
    }

    /// 是否为尚未关闭的普通终端窗口（不含独立设置窗口与下拉终端）。
    fn is_open_normal(&self) -> bool {
        self.is_open_terminal() && !self.app.window_host.flags.is_quick_terminal
    }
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
    /// 外壳权威设置快照的单调版本号，每次提交设置变更后递增。
    settings_rev: u64,
    /// 各窗口最近一次已提交的设置变更序号，用于丢弃同窗口乱序旧事件。
    settings_change_seq: std::collections::HashMap<u32, u64>,
    prefs: crate::app::settings::TincPrefs,
    shortcuts: Arc<crate::app::shortcuts::ShortcutMap>,
    hc_config: crate::app::hc::HcConfig,
    hc_available: bool,
    hc_probed: bool,
    connect_probing: bool,
    shells: Option<Vec<crate::app::terminal::ShellChoice>>,
    shells_probing: bool,
    installed_agents: Option<Vec<(crate::agent::AgentKind, crate::agent::AgentStatus)>>,
    agents_probing: bool,
    fonts_warmed: bool,
    custom_themes_loaded: bool,
    custom_themes_loading: bool,
    /// 后台预热的 `tinc-pty` 传输句柄槽（尚未被首窗认领）。
    prewarmed_transport: Option<(u32, PrewarmSlot)>,
    /// 已被首窗认领、仍在后台握手中的 `tinc-pty` 预热槽（与 `prewarmed_transport` 分离，避免第二窗口误认领同一 `key`）。
    in_flight_prewarm: Option<(u32, PrewarmSlot)>,
    themes: Arc<Themes>,
    /// 自定义主题目录后台并行加载句柄（仅当配置指定了非内置主题时启动，首窗创建前认领）。
    theme_preload: Option<std::thread::JoinHandle<(Themes, Vec<String>)>>,
    /// 启动期后台线程预加载的字体句柄（首窗初始化 `FontSystem::from_preload` 时认领，与事件循环/PTY 预热并行）。
    font_preload: Option<std::thread::JoinHandle<Result<cpui_render::FontPreload, cpui_render::Error>>>,
    font_system: Option<FontSystem>,
    startup_trace: StartupTrace,
    pending_windows: Vec<SavedWindow>,
    /// 上次保存的下拉终端独立会话（首次创建下拉终端窗口时一次性恢复）。
    quick_saved: Option<SavedWindow>,
    /// 上次关闭设置窗口时停留的分类页与滚动位置（下次打开 `⌘,` 时恢复）。
    settings_view: Option<winc_config::SettingsView>,
    shared_state: SharedUiState,
    initial_focused: usize,
    show_welcome_help: bool,
    /// 已记录的最高运行版本号（保存 `state.json` 时沿用，防止旧版本退出时回退覆盖高版本）。
    recorded_version: String,
    running_marker: Option<crate::app::output::RunningMarkerGuard>,
    /// 退出收尾是否已执行（防止 `RelaunchApp` → `exiting()` 重复执行）。
    exit_prepared: bool,
    /// 每日自动检查更新的最早触发时刻（含启动延迟与失败退避）。
    auto_update_not_before: std::time::Instant,
    /// 升级后首次启动等待主窗口出现再展示的提示文案。
    pending_upgrade_notice: Option<String>,
    /// 跨窗口共享的软件更新实时状态。
    update_state: crate::app::update::UpdateUiState,
    /// 启动时通过命令行位置参数传入的待打开目标（首窗就绪后一次性派发）。
    initial_open_targets: Vec<OpenTarget>,
    /// 非 macOS 自绘顶栏窗口按钮排布（跟随 GTK/GNOME `button-layout`）。
    #[cfg(not(target_os = "macos"))]
    window_controls: crate::linux_chrome::WindowControls,
    /// Wayland 跨窗口切前台等待中的 `xdg-activation-v1` 令牌请求 `(serial, target_key)`。
    #[cfg(all(unix, not(target_os = "macos")))]
    pending_raise: Option<(winit::event_loop::AsyncRequestSerial, u32)>,
    /// 进程启动时从环境读取的 `XDG_ACTIVATION_TOKEN` 是否已消费。
    #[cfg(all(unix, not(target_os = "macos")))]
    startup_token_consumed: bool,
}

/// 创建 [`TincShell`] 所需的冷启动初始化参数包。
struct TincShellInit {
    proxy: EventLoopProxy<TincEvent>,
    config: Config,
    prefs: crate::app::settings::TincPrefs,
    hc_config: crate::app::hc::HcConfig,
    themes: Arc<Themes>,
    custom_themes_loaded: bool,
    theme_preload: Option<std::thread::JoinHandle<(Themes, Vec<String>)>>,
    font_preload: Option<
        std::thread::JoinHandle<Result<cpui_render::FontPreload, cpui_render::Error>>,
    >,
    startup_trace: StartupTrace,
    initial_open_targets: Vec<OpenTarget>,
}

impl TincShell {
    fn new(init: TincShellInit) -> Self {
        let TincShellInit {
            proxy,
            config,
            prefs,
            hc_config,
            themes,
            custom_themes_loaded,
            theme_preload,
            font_preload,
            startup_trace,
            initial_open_targets,
        } = init;
        // 尽早启动 `tinc-pty` 后台预热，与 `TincState::load()`、running_marker 及主题/字体加载完全并行。
        let prewarmed_transport = spawn_pty_prewarm(&proxy, &hc_config);
        let next_key = if prewarmed_transport.is_some() { 1 } else { 0 };
        let mut state = TincState::load();
        let (crashed_last_time, running_marker) =
            match crate::app::output::running_marker_path() {
                Some(path) => crate::app::output::acquire_running_marker(&path),
                None => (false, None),
            };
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
        let (upgraded, save_version) =
            check_version_upgrade(state.last_version.as_deref(), winc_version::VERSION);
        if save_version {
            state.last_version = Some(winc_version::VERSION.to_owned());
            state.save();
        }
        let recorded_version = state
            .last_version
            .clone()
            .unwrap_or_else(|| winc_version::VERSION.to_owned());
        if upgraded {
            spawn_post_upgrade_sync(proxy.clone());
        }
        let initial_focused = state.focused;
        let pending_windows = state.windows;
        let quick_saved = if restore_session {
            state.quick_terminal
        } else {
            None
        };
        let settings_view = state.settings_view;
        let shared_state = SharedUiState {
            search_history: state.search_history,
            recent_remotes: state.recent_remotes,
        };
        // 统一后台启动清理与孤儿会话对账（收口至通用阻塞池，零裸线程、零主线程等待）。
        let restored_sessions =
            collect_restored_daemon_sessions(restore_session, &pending_windows, quick_saved.as_ref());
        let kill_busy_unclaimed =
            hc_config.local_keep_alive == crate::app::hc::LocalKeepAlive::Off;
        spawn_startup_hygiene(restored_sessions, kill_busy_unclaimed);
        let probe_hc_now =
            should_probe_hc_on_startup(&hc_config, &pending_windows, quick_saved.as_ref());
        let hc_available = if probe_hc_now {
            crate::app::hc::is_available(&hc_config)
        } else {
            false
        };
        let shortcuts = Arc::new(crate::app::shortcuts::ShortcutMap::from_prefs(&prefs));
        #[cfg(not(target_os = "macos"))]
        {
            let ctrl_proxy = proxy.clone();
            let font_proxy = proxy.clone();
            let theme_proxy = proxy.clone();
            crate::linux_chrome::watch_desktop_settings(
                move |controls| {
                    let _ = ctrl_proxy.send_event(TincEvent::WindowControlsChanged(controls));
                },
                move |_fonts| {
                    let _ = font_proxy.send_event(TincEvent::SystemFontsChanged);
                },
                move |theme| {
                    let _ = theme_proxy.send_event(TincEvent::SystemThemeChanged(theme));
                },
            );
        }
        startup_trace.mark("shell_ready");
        Self {
            proxy,
            windows: Vec::new(),
            next_key,
            focused_key: None,
            quick_key: None,
            settings_key: None,
            menus_installed: false,
            config,
            settings_rev: 0,
            settings_change_seq: std::collections::HashMap::new(),
            prefs,
            shortcuts,
            hc_config,
            hc_available,
            hc_probed: probe_hc_now,
            connect_probing: false,
            shells: None,
            shells_probing: false,
            installed_agents: None,
            agents_probing: false,
            fonts_warmed: false,
            custom_themes_loaded,
            custom_themes_loading: false,
            prewarmed_transport,
            in_flight_prewarm: None,
            themes,
            theme_preload,
            font_preload,
            font_system: None,
            startup_trace,
            pending_windows,
            quick_saved,
            settings_view,
            shared_state,
            initial_focused,
            show_welcome_help,
            recorded_version,
            running_marker,
            exit_prepared: false,
            auto_update_not_before: std::time::Instant::now() + std::time::Duration::from_secs(3),
            pending_upgrade_notice: None,
            update_state: crate::app::update::UpdateUiState::default(),
            initial_open_targets,
            #[cfg(not(target_os = "macos"))]
            window_controls: crate::linux_chrome::WindowControls::default(),
            #[cfg(all(unix, not(target_os = "macos")))]
            pending_raise: None,
            #[cfg(all(unix, not(target_os = "macos")))]
            startup_token_consumed: false,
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
                    label: crate::i18n::tr("打开集成设置", "Open Integration Settings").to_owned(),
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

    /// 首次打开设置窗口时在单条后台线程中按需预热自定义主题、完整本地 Shell 列表与系统字体列表
    /// （先加载自定义主题与 Shell 列表回填设置页，再枚举系统字体供字体菜单使用，普通终端启动零额外开销）。
    pub(super) fn trigger_settings_warmup(&mut self) {
        let need_themes = !self.custom_themes_loaded && !self.custom_themes_loading;
        let need_shells = self.shells.is_none() && !self.shells_probing;
        let need_fonts = !self.fonts_warmed;
        if !need_themes && !need_shells && !need_fonts {
            return;
        }
        if need_themes {
            self.custom_themes_loading = true;
        }
        if need_shells {
            self.shells_probing = true;
        }
        if need_fonts {
            self.fonts_warmed = true;
        }
        let proxy = self.proxy.clone();
        if !crate::worker::run_blocking(move || {
            if need_themes {
                let themes_dir = crate::paths::themes_dir();
                let (loaded, _) = Themes::load(themes_dir.as_deref());
                let _ = proxy.send_event(TincEvent::ThemesLoaded(Arc::new(loaded)));
            }
            if need_shells {
                let shells = crate::app::terminal::detect_local_shells();
                let _ = proxy.send_event(TincEvent::ShellsDetected(shells));
            }
            if need_fonts {
                let _ = cpui_render::installed_fonts();
            }
        }) {
            if need_themes {
                self.custom_themes_loading = false;
            }
            if need_shells {
                self.shells_probing = false;
            }
            if need_fonts {
                self.fonts_warmed = false;
            }
        }
    }

    /// 首次点击顶栏「连接到…」按钮时按需在后台异步扫描 `~/.ssh/config` 与（如尚未探测）`hc` 可用性。
    /// 按需在后台线程异步探测本机可用 Shell 列表并广播给全部窗口。
    pub(super) fn trigger_shells_probe(&mut self) {
        if let Some(shells) = self.shells.clone() {
            for slot in &mut self.windows {
                if !slot.app.runtime_caches.probes.shells_probed {
                    slot.app.runtime_caches.probes.shells = shells.clone();
                    slot.app.runtime_caches.probes.shells_probed = true;
                    slot.app.refresh_palette_after_shells_probed();
                }
            }
            return;
        }
        if self.shells_probing {
            return;
        }
        self.shells_probing = true;
        let proxy = self.proxy.clone();
        if !crate::worker::run_blocking(move || {
            let shells = crate::app::terminal::detect_local_shells();
            let _ = proxy.send_event(TincEvent::ShellsDetected(shells));
        }) {
            self.shells_probing = false;
        }
    }

    pub(super) fn trigger_connect_probe(&mut self) {
        if self.connect_probing {
            return;
        }
        let need_ssh = !crate::app::ssh_config::is_ssh_hosts_cached();
        let need_hc = !self.hc_probed;
        if !need_ssh && !need_hc {
            for slot in &mut self.windows {
                if !slot.app.runtime_caches.probes.connect_probed || slot.app.runtime_caches.probes.pending_connect_menu.is_some() {
                    slot.app.adopt_connect_ready(Some(self.hc_available));
                }
            }
            return;
        }
        self.connect_probing = true;
        let proxy = self.proxy.clone();
        let hc_config = need_hc.then(|| self.hc_config.clone());
        if !crate::worker::run_blocking(move || {
            if need_ssh {
                crate::app::ssh_config::refresh_ssh_hosts_blocking();
            }
            let hc_avail = hc_config.map(|cfg| crate::app::hc::is_available(&cfg));
            let _ = proxy.send_event(TincEvent::ConnectMenuReady(hc_avail));
        }) {
            self.connect_probing = false;
            for slot in &mut self.windows {
                if slot.app.runtime_caches.probes.pending_connect_menu.take().is_some() {
                    slot.app.request_redraw();
                }
            }
        }
    }

    /// 首次使用 Agent 相关入口（新建 Agent 终端、行内 `?` 指令、设置页）或点击「重新检测」时，
    /// 统一通过唯一的后台线程异步探测本机已安装 AI Agent 并广播给全部窗口。
    pub(super) fn trigger_agents_probe(&mut self, force: bool) {
        if self.agents_probing {
            return;
        }
        if !force
            && let Some(agents) = self.installed_agents.clone()
        {
            for slot in &mut self.windows {
                if !slot.app.runtime_caches.probes.agents_probed || slot.app.runtime_caches.probes.agents_probe_started_at.is_some() {
                    slot.app.adopt_installed_agents(agents.clone());
                }
            }
            return;
        }
        self.agents_probing = true;
        let now = std::time::Instant::now();
        for slot in &mut self.windows {
            if slot.app.runtime_caches.probes.agents_probe_started_at.is_none() {
                slot.app.runtime_caches.probes.agents_probe_started_at = Some(now);
            }
            if slot.app.window_host.flags.is_settings_window || slot.app.settings.open {
                slot.app.request_redraw();
            }
        }
        // Agent 探测包含 `acp-tty probe dsh`（单次握手约 0.8s），在独立后台线程异步执行并广播结果。
        let proxy = self.proxy.clone();
        if !crate::worker::run_blocking(move || {
            let agents = crate::agent::detect_installed_agents();
            let _ = proxy.send_event(TincEvent::InstalledAgentsDetected(agents));
        }) {
            self.agents_probing = false;
            for slot in &mut self.windows {
                slot.app.runtime_caches.probes.agents_probe_started_at = None;
            }
        }
    }
}

/// 为即将创建的首个非设置窗口提前在后台线程并行拉起底层 `tinc-pty` 传输（与 EventLoop/GUI/字体初始化并行）：
/// - 本地启用后台保活（`BusyOnly` / `All`）时预热 `tinc-pty --daemon` 并完成握手；
/// - 其余模式后台拉起 `tinc-pty` 直连子进程，避免在主线程同步 fork/exec 与握手阻塞首帧。
fn spawn_pty_prewarm(
    proxy: &EventLoopProxy<TincEvent>,
    hc_config: &crate::app::hc::HcConfig,
) -> Option<(u32, PrewarmSlot)> {
    let prewarmed_key = 0u32;
    let use_daemon_prewarm = hc_config.backend == crate::app::hc::TerminalBackend::Local
        && hc_config.local_keep_alive != crate::app::hc::LocalKeepAlive::Off;
    let helper_bin = crate::app::helper::helper_path()?;
    let slot: PrewarmSlot = Arc::new((Mutex::new(None), std::sync::Condvar::new()));
    let worker_slot = Arc::clone(&slot);
    let notify_proxy = proxy.clone();
    let wake_proxy = proxy.clone();
    if !crate::worker::run_blocking(move || {
        let guard = PrewarmNotifyGuard {
            key: prewarmed_key,
            slot: worker_slot,
            proxy: notify_proxy,
            completed: false,
        };
        let transport = if use_daemon_prewarm {
            let daemon_wake_proxy = wake_proxy.clone();
            let wake: tinc_pty::client::WakeFn = Arc::new(move || {
                let _ = daemon_wake_proxy.send_event(TincEvent::Terminal(prewarmed_key));
            });
            tinc_pty::client::DaemonClient::connect_or_spawn_with_wake(&helper_bin, Some(wake))
                .ok()
                .map(|dc| crate::app::helper::PtyTransport::Daemon(Box::new(dc)))
                .or_else(|| {
                    // 守护进程预热失败时在后台直接回退直连 Pipe，避免主线程 `start_helper()` 重复再等一轮 daemon 拉起超时。
                    winc_pty::client::Client::start(&helper_bin, move || {
                        let _ = wake_proxy.send_event(TincEvent::Terminal(prewarmed_key));
                    })
                    .ok()
                    .map(crate::app::helper::PtyTransport::Pipe)
                })
        } else {
            winc_pty::client::Client::start(&helper_bin, move || {
                let _ = wake_proxy.send_event(TincEvent::Terminal(prewarmed_key));
            })
            .ok()
            .map(crate::app::helper::PtyTransport::Pipe)
        };
        guard.finish(transport);
    }) {
        return None;
    }
    Some((prewarmed_key, slot))
}

/// 版本升级后首次启动时在后台同步已安装的 Agent Hooks/Skill，并检测 `/usr/local/bin/tinc` 是否需要更新。
fn spawn_post_upgrade_sync(proxy: EventLoopProxy<TincEvent>) {
    let _ = crate::worker::run_blocking(move || {
        for (kind, status) in crate::agent::detect_installed_agents() {
            if status.hooks_installed || status.skill_installed {
                let _ = crate::agent::install_all_for(kind);
            }
        }
        #[cfg(target_os = "macos")]
        {
            use crate::shell_command::{Outcome, install, needs_upgrade_sync, placement};
            if let Some(place) = placement()
                && needs_upgrade_sync(&place, winc_version::VERSION)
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
pub fn run(initial_open_targets: Vec<OpenTarget>) {
    let startup_trace = StartupTrace::from_env();
    crate::shell_command::enter_real_path();
    // 单次读取 `config.json` 源码，同时解析 `Config`、`TincPrefs` 与 `HcConfig`，避免冷启动重复读盘。
    let (config, prefs, hc_config) = crate::paths::config_path()
        .map(|path| {
            let (cfg, _problems, source) = Config::load_with_source(&path);
            let (prefs, hc) = crate::app::settings::TincPrefs::from_config_json_str_with_hc(&source);
            (cfg, prefs, hc)
        })
        .unwrap_or_default();
    startup_trace.mark("config_loaded");
    crate::i18n::apply_choice(config.language.as_ref());
    #[cfg(target_os = "macos")]
    crate::macos::sync_apple_languages(
        config
            .language
            .as_ref()
            .unwrap_or(&winc_i18n::LocaleChoice::Auto),
    );
    // 读完配置立即在后台线程预加载字体（`cpui_render::FontPreload` 为 `Send`），
    // 与主题加载、`EventLoop::build()`、IPC 监听及 `tinc-pty` 预热并行。
    let font_preload = {
        let set = crate::app::build_font_set(&config);
        std::thread::Builder::new()
            .name("tinc-fonts-load".to_owned())
            .spawn(move || cpui_render::FontPreload::new(&set))
            .ok()
    };
    let built_in = Themes::built_in();
    let (themes, custom_themes_loaded, theme_preload) =
        if config_uses_only_builtin_themes(&config, &built_in) {
            (Arc::new(built_in), false, None)
        } else {
            let themes_dir = crate::paths::themes_dir();
            let handle = std::thread::Builder::new()
                .name("tinc-themes-load".to_owned())
                .spawn(move || Themes::load(themes_dir.as_deref()))
                .ok();
            if handle.is_some() {
                (Arc::new(built_in), false, handle)
            } else {
                let (loaded, _) = Themes::load(crate::paths::themes_dir().as_deref());
                (Arc::new(loaded), true, None)
            }
        };
    let event_loop = match EventLoop::<TincEvent>::with_user_event().build() {
        Ok(el) => el,
        Err(err) => {
            eprintln!(
                "{}",
                crate::i18n::tr_fmt!(
                    "tinc: 无法创建事件循环：{err}",
                    "tinc: failed to create event loop: {err}"
                )
            );
            return;
        }
    };
    startup_trace.mark("event_loop_ready");
    #[cfg(target_os = "macos")]
    {
        let proxy = event_loop.create_proxy();
        crate::macos::on_open_files(move |targets| {
            let _ = proxy.send_event(TincEvent::OpenTargets(targets));
        });
    }
    #[cfg(target_os = "linux")]
    crate::dbus_instance::start_service(event_loop.create_proxy());
    let _ipc_guard = crate::ipc::start_server({
        let proxy = event_loop.create_proxy();
        move |req, reply| {
            let _ = proxy.send_event(TincEvent::Ipc(req, reply));
        }
    });
    let mut shell = TincShell::new(TincShellInit {
        proxy: event_loop.create_proxy(),
        config,
        prefs,
        hc_config,
        themes,
        custom_themes_loaded,
        theme_preload,
        font_preload,
        startup_trace,
        initial_open_targets,
    });
    if let Err(err) = event_loop.run_app(&mut shell) {
        eprintln!(
            "{}",
            crate::i18n::tr_fmt!(
                "tinc: 事件循环异常退出：{err}",
                "tinc: event loop exited abnormally: {err}"
            )
        );
    }
}

/// 比较已记录的最高版本与当前版本，返回 `(是否严格升级, 是否需要更新 state.last_version)`。
///
/// 仅当当前版本严格高于上次记录时触发升级后同步；切回旧版本时不触发升级也不回退 `last_version`，
/// 避免在高低版本间切换时反复触发升级提示。
pub(super) fn check_version_upgrade(last_version: Option<&str>, current: &str) -> (bool, bool) {
    let Some(prev) = last_version else {
        return (false, true);
    };
    match crate::app::update::is_newer(current, prev) {
        Some(true) => (true, true),
        Some(false) => (false, false),
        None => (false, prev != current),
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

/// 收集本次启动将恢复的全部本地保活会话 ID（包含普通窗口、错峰排队窗口与下拉终端快照）。
pub(super) fn collect_restored_daemon_sessions(
    restore_session: bool,
    pending_windows: &[SavedWindow],
    quick_saved: Option<&SavedWindow>,
) -> Vec<String> {
    if !restore_session {
        return Vec::new();
    }
    let mut ids = Vec::new();
    for sid in pending_windows
        .iter()
        .chain(quick_saved)
        .flat_map(|w| w.tabs.iter())
        .flat_map(|t| t.panes.iter())
        .filter(|p| p.hc.is_none())
        .filter_map(|p| p.daemon_session.as_deref())
        .filter(|s| !s.is_empty())
    {
        if !ids.iter().any(|existing| existing == sid) {
            ids.push(sid.to_owned());
        }
    }
    ids
}

/// 统一后台启动清理与守护进程孤儿会话对账（收口到 `worker::run_blocking`，零裸线程、零首帧阻塞）：
/// 1. 清理全协议版本已死的 `tinc-pty`、`tinc-ipc` 与 `tinc-ssh` 残留套接字/锁/指针文件；
/// 2. 当确认本机无其他存活 Tinc GUI 实例时，与当前活跃 `tinc-pty --daemon` 对账并回收未认领的空闲/已退出孤儿会话。
fn spawn_startup_hygiene(restored_sessions: Vec<String>, kill_busy_unclaimed: bool) {
    let _ = crate::worker::run_blocking(move || {
        tinc_pty::client::cleanup_stale_sockets();
        let ipc_sweep = crate::ipc::sweep_stale_ipc_sockets();
        crate::app::paste::sweep_stale_ssh_control_sockets();
        if ipc_sweep.other_live_instances == 0 {
            tinc_pty::client::reconcile_active_detached(restored_sessions, kill_busy_unclaimed);
        }
    });
}
