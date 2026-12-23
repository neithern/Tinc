//! `herdr-core`（`hc`）终端后端集成。
//!
//! 采用「PTY 套壳 `hc attach`」双后端方案：
//! - 无需重写 `winc-pty` 的 VT 解析与渲染层；
//! - `herdr-core` 负责托管真实 Shell / Agent 进程并跨窗口重启与远程保活；
//! - Tinc 通过 `tinc-pty` 在窗格中运行 `hc attach [--history 1000] <addr>`，
//!   并在关闭窗格、关闭窗口、异常断线及 `Ctrl+\` 时做好生命周期桥接。

use crate::i18n::tr;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use winc_config::Json;

/// 启动等待期间最多缓存的抢跑输入字节数（4 KiB）。
pub(crate) const PENDING_INPUT_MAX: usize = 4 * 1024;

/// 远端或核心不可达时的重连退避基础间隔（2s → 4s → 8s → 16s → 30s 封顶）。
pub(crate) const RETRY_BASE_INTERVAL: Duration = Duration::from_secs(2);

/// 远端或核心不可达时的最大重连间隔（30 秒）。
pub(crate) const RETRY_MAX_INTERVAL: Duration = Duration::from_secs(30);

/// 计算第 `attempt` 次（从 0 开始）断线重连的指数退避时长。
pub(crate) fn retry_delay(attempt: u32) -> Duration {
    let factor = 1u32.checked_shl(attempt.min(4)).unwrap_or(16);
    RETRY_BASE_INTERVAL
        .saturating_mul(factor)
        .min(RETRY_MAX_INTERVAL)
}

/// 防秒退重连死循环的最小存活时长。
pub(crate) const QUICK_EXIT_GUARD: Duration = Duration::from_secs(1);

/// 终端后端选择（与 [`LocalKeepAlive`] 正交）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum TerminalBackend {
    /// 默认本地终端后端（结合 [`LocalKeepAlive`] 决定是否走内置 `tinc pty-daemon` 保活）。
    #[default]
    Local,
    /// `herdr-core`（`hc`）远程机器、外部附加与跨端协同后端。
    HerdrCore,
}

/// 本地终端内置后台保活策略（`tinc-pty --daemon`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum LocalKeepAlive {
    /// 关闭：终端随窗口或应用退出结束。
    Off,
    /// 默认仅活跃：仅保活正在运行子进程/Agent 的终端；关窗或退出时自动结束空闲 Shell 与已退出窗格。
    #[default]
    BusyOnly,
    /// 保活全部本地终端（含空闲 Shell），保留环境变量与目录并秒级恢复。
    All,
}

/// Tinc 独立的后端与 `herdr-core` 配置（持久化在 `config.json` 的 `"tinc"."hc"` 子节，不侵入 `winc-config`）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct HcConfig {
    /// 当前启用的默认终端后端（`Local` 或 `HerdrCore`）。
    pub backend: TerminalBackend,
    /// 本地终端内置后台保活策略（与 `backend` 正交，切换 `herdr-core` 开关不丢失此选择）。
    pub local_keep_alive: LocalKeepAlive,
    /// 自定义 `hc` 可执行文件路径（为空时自动探测）。
    pub hc_path: Option<String>,
    /// 透传给 `hc` 子进程的额外环境变量（`KEY=VALUE`）。
    pub env: Vec<String>,
}

impl Default for HcConfig {
    fn default() -> Self {
        Self {
            backend: TerminalBackend::Local,
            local_keep_alive: LocalKeepAlive::BusyOnly,
            hc_path: None,
            env: Vec::new(),
        }
    }
}

impl HcConfig {
    /// 当前配置是否与默认值完全一致（稀疏写入时用于省略 `"hc"` 子节）。
    pub(crate) fn is_default(&self) -> bool {
        *self == Self::default()
    }

    /// 从完整 `config.json` 文本解析 `"tinc"."hc"` 子节；缺失或格式无效时返回默认值。
    #[cfg(test)]
    pub(crate) fn from_config_json_str(text: &str) -> Self {
        let Some(json) = crate::app::settings::prefs::parse_jsonc(text) else {
            return Self::default();
        };
        let Some(obj) = json
            .as_object()
            .and_then(|root| root.get("tinc"))
            .and_then(Json::as_object)
            .and_then(|tinc| tinc.get("hc"))
            .and_then(Json::as_object)
        else {
            return Self::default();
        };
        Self::from_json_object(obj)
    }

    pub(crate) fn from_json_object(obj: &BTreeMap<String, Json>) -> Self {
        let raw_backend = obj.get("backend").and_then(Json::as_str);
        let backend = match raw_backend {
            Some("hc" | "herdr_core") => TerminalBackend::HerdrCore,
            _ => TerminalBackend::Local,
        };
        let explicit_keep_alive = obj.get("localKeepAlive").and_then(Json::as_str).and_then(|s| {
            match s {
                "off" => Some(LocalKeepAlive::Off),
                "busy_only" => Some(LocalKeepAlive::BusyOnly),
                "all" => Some(LocalKeepAlive::All),
                _ => None,
            }
        });
        let local_keep_alive = match explicit_keep_alive {
            Some(mode) => mode,
            // 兼容旧配置 `"backend": "local_persistent"` → `Local` + `LocalKeepAlive::All`。
            None if raw_backend == Some("local_persistent") => LocalKeepAlive::All,
            None => LocalKeepAlive::BusyOnly,
        };
        let hc_path = obj
            .get("hcPath")
            .and_then(Json::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let mut env = Vec::new();
        if let Some(arr) = obj.get("env").and_then(Json::as_array) {
            for item in arr {
                if let Some(kv) = item.as_str()
                    && let Some((k, _)) = kv.split_once('=')
                    && !k.is_empty()
                    && !kv.contains('\0')
                {
                    env.push(kv.to_owned());
                }
            }
        }
        Self {
            backend,
            local_keep_alive,
            hc_path,
            env,
        }
    }

    /// 将偏离默认值的字段稀疏写入 `JsonWriter` 的 `"hc"` 对象体。
    pub(crate) fn write_json_fields(&self, w: &mut crate::ipc::JsonWriter) {
        let def = Self::default();
        if self.backend != def.backend {
            w.field_str("backend", "hc");
        }
        if self.local_keep_alive != def.local_keep_alive {
            let mode = match self.local_keep_alive {
                LocalKeepAlive::Off => "off",
                LocalKeepAlive::BusyOnly => "busy_only",
                LocalKeepAlive::All => "all",
            };
            w.field_str("localKeepAlive", mode);
        }
        if let Some(p) = &self.hc_path {
            w.field_str("hcPath", p);
        }
        if !self.env.is_empty() {
            w.field_array("env", |w| {
                for kv in &self.env {
                    w.val_str(kv);
                }
            });
        }
    }

    /// 仅测试/离线工具使用：将 `hc` 配置合并写回 `config.json` 的 `"tinc"."hc"` 子节。
    #[cfg(test)]
    pub(crate) fn save_to_config(&self, path: &Path) -> std::io::Result<()> {
        crate::app::settings::prefs::save_hc_to_config(path, self)
    }

    /// `hc` 配置持久化由外壳权威快照统一负责（见 `prefs::schedule_canonical_save`）。
    /// 窗口本地不再直接写盘；保留该方法以兼容既有调用点（随后都会 `notify_settings_changed`）。
    pub(crate) fn save(&self) {}
}

/// 窗格与 `herdr-core` 终端的归属关系。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum HcMode {
    /// 由 Tinc 创建并拥有：关闭窗格时调用 `hc kill`，关闭窗口仅断开 `hc attach`。
    Owned,
    /// 从外部（如 Herdr App）附加：关闭窗格只断开 `hc attach`，不结束原进程。
    Attached,
}

/// 单个窗格关联的 `herdr-core` 旁路状态（存放在 `TincApp.hc_panes`）。
#[derive(Debug, Clone)]
pub(crate) struct HcPane {
    /// 窗格托管状态的代际序号（用于丢弃旧异步探测/重连回包）。
    pub generation: u64,
    /// `herdr-core` 返回的终端地址（如 `t1` 或 `machine/t1`）；启动中为空。
    pub addr: String,
    /// 远端启动阶段的目标机器名（避免 `addr` 尚未就绪时被误判为本机 Herdr）。
    pub target_machine: Option<String>,
    /// 归属模式（决定关闭窗格时是否 `hc kill`）。
    pub mode: HcMode,
    /// 是否正在后台执行 `hc run` 或重启恢复探测。
    pub starting: bool,
    /// 是否因断线/核心不可达而处于等待重连状态。
    pub lost: bool,
    /// 连续重连失败次数（用于指数退避，成功 attach/恢复后归零）。
    pub retry_count: u32,
    /// 最近一次发起 `hc attach` 的时间（用于识别 1 秒内秒退）。
    pub attached_at: Instant,
    /// `starting` 期间缓存的用户按键输入，attach 就绪后立即重放。
    pub pending_input: Vec<u8>,
    /// 远端 SSH 启动失败时用于平滑回退本地 `ssh` 的命令行参数。
    pub fallback_ssh: Option<Vec<String>>,
}

impl HcPane {
    /// 构造处于后台启动阶段的窗格状态。
    pub(crate) fn starting(mode: HcMode, generation: u64) -> Self {
        Self {
            generation,
            addr: String::new(),
            target_machine: None,
            mode,
            starting: true,
            lost: false,
            retry_count: 0,
            attached_at: Instant::now(),
            pending_input: Vec::new(),
            fallback_ssh: None,
        }
    }

    /// 构造处于重启恢复探测阶段的窗格状态。
    pub(crate) fn restoring(addr: String, mode: HcMode, generation: u64) -> Self {
        Self {
            generation,
            addr,
            target_machine: None,
            mode,
            starting: true,
            lost: false,
            retry_count: 0,
            attached_at: Instant::now(),
            pending_input: Vec::new(),
            fallback_ssh: None,
        }
    }

    /// 返回该窗格关联的远端机器名（优先从已就绪 `addr` 提取，启动期回退 `target_machine`）。
    #[inline]
    pub(crate) fn remote_machine(&self) -> Option<&str> {
        remote_machine(&self.addr)
            .or_else(|| self.target_machine.as_deref().filter(|m| !m.is_empty()))
    }

    /// 在启动等待期追加用户抢跑输入（不超过 [`PENDING_INPUT_MAX`]）。
    pub(crate) fn buffer_input(&mut self, bytes: &[u8]) {
        let room = PENDING_INPUT_MAX.saturating_sub(self.pending_input.len());
        if room > 0 {
            self.pending_input.extend_from_slice(&bytes[..bytes.len().min(room)]);
        }
    }
}

/// `hc` 子进程返回的结构化错误。
#[derive(Debug, Clone)]
pub(crate) struct HcError {
    /// 错误类型（如 `not_found`、`finished`）。
    pub kind: String,
    /// 人类可读的错误消息。
    pub message: String,
}

impl HcError {
    /// 该错误是否明确表明目标终端已结束或不存在（而非网络/核心不可达）。
    pub(crate) fn is_gone(&self) -> bool {
        matches!(self.kind.as_str(), "not_found" | "finished")
    }
}

/// `hc attach` 退出后对目标终端状态的复查结果。
#[derive(Debug, Clone)]
pub(crate) enum HcExitCheck {
    /// 目标终端仍在运行，应重新 `hc attach`。
    Live,
    /// 目标终端已结束或不存在，可关闭窗格。
    Gone,
    /// 暂时无法联系到 `herdr-core` 或远端主机，进入等待重连状态。
    Unreachable(String),
}

/// 窗格与标签的克制背景微染色语义分级。
/// 仅对 Herdr 本机 / Herdr 远程 / 断线叠加极低透明度语义色；普通本地与本地保活均为 `None`（0% 叠层）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum BackendTint {
    /// 本地普通（直连 Pipe）或本地保活（`tinc-pty --daemon`）：纯净基线，零额外色彩。
    None = 0,
    /// Herdr 本机跨端会话（`p.git_added` 青绿系 5% / 10%）。
    HerdrLocal = 1,
    /// Herdr 远程机器会话（`p.warning` 7% / 13%）。
    HerdrRemote = 2,
    /// 连接异常 / 断线重连（`p.error` 8% / 14%）。
    Lost = 3,
}

impl BackendTint {
    /// 返回当前主题 `Palette` 与激活态对应的微染色叠层（普通本地与本地保活返回 `None`）。
    #[inline]
    pub(crate) fn overlay_color(
        self,
        p: &crate::theme::Palette,
        active: bool,
    ) -> Option<cpui_render::Color> {
        match self {
            Self::None => None,
            Self::HerdrLocal => Some(p.git_added.alpha(if active { 0.10 } else { 0.05 })),
            Self::HerdrRemote => Some(p.warning.alpha(if active { 0.13 } else { 0.07 })),
            Self::Lost => Some(p.error.alpha(if active { 0.14 } else { 0.08 })),
        }
    }
}

/// 从 `herdr-core` 终端地址提取远程机器名（本地如 `"1"` 返回 `None`，远端如 `"gpu-box/3"` 返回 `Some("gpu-box")`）。
#[inline]
pub(crate) fn remote_machine(addr: &str) -> Option<&str> {
    addr.split_once('/')
        .map(|(machine, _)| machine)
        .filter(|m| !m.is_empty())
}

/// `hc ls --json` 返回的一条运行中终端记录。
#[derive(Debug, Clone)]
pub(crate) struct HcLiveItem {
    /// `herdr-core` 终端地址（本地如 `1`，远端如 `host/1`）。
    pub address: String,
    /// 终端名称（可能为空）。
    pub name: String,
    /// 当前工作目录（可能为空）。
    pub cwd: String,
}

/// `hc machine ls --json` 返回的一条远程机器记录。
#[derive(Debug, Clone)]
pub(crate) struct HcMachine {
    /// 机器名称（用于 `hc run --on <name>`）。
    pub name: String,
    /// SSH 连接目标（如 `user@host` 或 `~/.ssh/config` 别名，可能为空）。
    pub target: String,
    /// 连接状态（如 `connected`、`disconnected`）。
    pub state: String,
}

/// 后台 `hc` 线程回传给主线程的事件。
#[derive(Debug, Clone)]
pub(crate) enum HcEvent {
    /// 后台 `hc run --bg` 完成。
    Started {
        /// 对应的 Tinc 窗格编号。
        pane_id: u16,
        /// 任务发出时的 `HcPane` 代际序号。
        generation: u64,
        /// 成功时为 `herdr-core` 终端地址，失败时为错误描述。
        result: Result<String, String>,
    },
    /// 后台重启恢复探测（`hc get`）完成。
    Restored {
        /// 对应的 Tinc 窗格编号。
        pane_id: u16,
        /// 任务发出时的 `HcPane` 代际序号。
        generation: u64,
        /// 原记录的 `herdr-core` 地址。
        addr: String,
        /// 回退或最新的工作目录。
        cwd: String,
        /// 目标终端是否仍处于 `live` 状态。
        alive: bool,
        /// 本地终端是否缺少 `herdr.space` 归属标签。
        missing_space: bool,
    },
    /// `hc attach` 退出后的状态复查完成。
    ExitChecked {
        /// 对应的 Tinc 窗格编号。
        pane_id: u16,
        /// 任务发出时的 `HcPane` 代际序号。
        generation: u64,
        /// 复查结果。
        check: HcExitCheck,
    },
    /// 后台 `hc ls --json` 列出运行中终端完成。
    LiveListed {
        /// 运行中终端列表或错误描述。
        result: Result<Vec<HcLiveItem>, String>,
    },
    /// 后台 `hc machine ls --json` 列出已配置远程机器完成。
    MachinesListed {
        /// 远程机器列表或错误描述。
        result: Result<Vec<HcMachine>, String>,
    },
    /// 后台安装或更新 `herdr-core` 完成。
    Installed {
        /// 成功时为安装目录（如 `~/.local/bin`），失败时为错误描述。
        result: Result<String, String>,
    },
}

/// 构造 `hc attach` 启动参数。
pub(crate) fn attach_args(addr: &str, with_history: bool) -> Vec<String> {
    if with_history {
        vec![
            "attach".to_owned(),
            "--history".to_owned(),
            "1000".to_owned(),
            addr.to_owned(),
        ]
    } else {
        vec!["attach".to_owned(), addr.to_owned()]
    }
}

type HcBinCacheEntry = Option<(Option<String>, Option<String>)>;
static HC_BIN_CACHE: OnceLock<Mutex<HcBinCacheEntry>> = OnceLock::new();

/// 使 `hc` 可执行路径缓存失效（在安装 `hc` 或用户显式刷新集成页时调用）。
pub(crate) fn invalidate_hc_bin_cache() {
    if let Some(cache) = HC_BIN_CACHE.get() {
        *cache.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }
}

/// 探测本机可用的 `hc` 可执行文件路径（按 `cfg.hc_path` 缓存，避免每次 `hc_run` 重复扫描 PATH）。
pub(crate) fn resolve_hc_bin(cfg: &HcConfig) -> Option<String> {
    let cache = HC_BIN_CACHE.get_or_init(|| Mutex::new(None));
    {
        let guard = cache.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((cached_custom, cached_bin)) = guard.as_ref()
            && *cached_custom == cfg.hc_path
        {
            return cached_bin.clone();
        }
    }
    let found = resolve_hc_bin_uncached(cfg);
    let mut guard = cache.lock().unwrap_or_else(|e| e.into_inner());
    *guard = Some((cfg.hc_path.clone(), found.clone()));
    found
}

fn resolve_hc_bin_uncached(cfg: &HcConfig) -> Option<String> {
    if let Some(custom) = cfg.hc_path.as_deref()
        && let Some(found) = resolve_custom_path(custom)
    {
        return Some(found);
    }
    if let Some(found) = find_in_path("hc") {
        return Some(found);
    }
    if let Some(home) = crate::paths::cached_home() {
        let local_bin = PathBuf::from(home).join(".local").join("bin");
        for name in ["hc", "herdr-core"] {
            let p = local_bin.join(name);
            if crate::paths::is_executable_file(&p) {
                return Some(p.to_string_lossy().into_owned());
            }
        }
    }
    for dir in ["/opt/homebrew/bin", "/usr/local/bin"] {
        for name in ["hc", "herdr-core"] {
            let p = Path::new(dir).join(name);
            if crate::paths::is_executable_file(&p) {
                return Some(p.to_string_lossy().into_owned());
            }
        }
    }
    None
}

/// 返回当前环境下是否能找到可用的 `hc` 可执行文件。
pub(crate) fn is_available(cfg: &HcConfig) -> bool {
    resolve_hc_bin(cfg).is_some()
}

/// `herdr-core` 官方安装脚本地址。
pub(crate) const HC_INSTALLER_URL: &str = "https://releases.herdr.dev/core/install.sh";

/// 当前平台是否支持通过官方脚本安装 `herdr-core`（macOS / Linux）。
pub(crate) fn can_install() -> bool {
    cfg!(any(target_os = "macos", target_os = "linux"))
}

/// 返回官方安装脚本默认写入的本地目录（`~/.local/bin`）。
pub(crate) fn hc_local_bin() -> Option<PathBuf> {
    let home = crate::paths::cached_home()?;
    Some(PathBuf::from(home).join(".local").join("bin"))
}


/// 在后台线程安装或更新 `herdr-core`：
/// - 若本机已安装 `hc`，优先调用 `hc update --json` 安全热更新（已是最新时不覆写正在运行的 bundle，有新版时保持终端存活）；
/// - 若尚未安装，则执行官方安装脚本（先完整下载再执行，并校验发布哈希）。
pub(crate) fn spawn_install(
    cfg: HcConfig,
    tx: Sender<HcEvent>,
    wake: Arc<dyn Fn() + Send + Sync>,
) {
    let _ = crate::worker::run_blocking(move || {
        let result = run_install(&cfg);
        let _ = tx.send(HcEvent::Installed { result });
        wake();
    });
}

fn run_install(cfg: &HcConfig) -> Result<String, String> {
    if let Some(bin) = resolve_hc_bin(cfg) {
        return run_hc_update(&bin);
    }
    let Some(install_dir) = hc_local_bin() else {
        return Err(tr("无法确定用户主目录（HOME）", "Unable to determine user home directory (HOME)").to_owned());
    };
    // 先通过 curl 完整下载脚本，失败时直接报错而不把空内容传给 sh。
    const SCRIPT: &str = r#"s=$(curl -fsSL "$1") || { echo "hc: cannot download $1" >&2; exit 1; }; printf '%s\n' "$s" | sh"#;
    let output = Command::new("/bin/sh")
        .args(["-c", SCRIPT, "sh", HC_INSTALLER_URL])
        .env("HC_INSTALL_DIR", &install_dir)
        .output()
        .map_err(|e| e.to_string())?;
    if output.status.success() {
        let dir = crate::paths::shorten_home(&install_dir.to_string_lossy());
        return Ok(crate::i18n::tr_fmt!("已安装至 {dir}，新建终端将自动生效", "Installed to {dir}; applies to new terminals"));
    }
    let stderr = String::from_utf8_lossy(&output.stderr);
    let stdout = String::from_utf8_lossy(&output.stdout);
    if let Some(msg) = extract_hc_error(&stderr, &stdout) {
        Err(msg)
    } else {
        Err(crate::i18n::tr_fmt!("安装脚本退出异常（{}）", "Install script exited with error ({})"; output.status))
    }
}

/// 通过已安装的 `hc update --json` 检查并安全热更新 `herdr-core`。
fn run_hc_update(bin: &str) -> Result<String, String> {
    let output = Command::new(bin)
        .args(["update", "--json"])
        .output()
        .map_err(|e| e.to_string())?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    if output.status.success() {
        let parsed = Json::parse(&stdout);
        let obj = parsed.as_ref().and_then(Json::as_object);
        let updated = obj
            .and_then(|o| o.get("updated"))
            .and_then(Json::as_bool)
            .unwrap_or(true);
        let ver = obj
            .and_then(|o| {
                o.get("release").and_then(Json::as_str).or_else(|| {
                    o.get("now")
                        .and_then(Json::as_str)
                        .map(|s| s.strip_prefix("hc ").unwrap_or(s))
                })
            })
            .unwrap_or("");
        return Ok(if !updated {
            if ver.is_empty() {
                tr("已是最新版本", "Already up to date").to_owned()
            } else {
                crate::i18n::tr_fmt!("已是最新版本（v{ver}）", "Already up to date (v{ver})")
            }
        } else if ver.is_empty() {
            tr(
                "已更新 Herdr，运行中的终端已保留",
                "Updated Herdr; running terminals were kept",
            )
            .to_owned()
        } else {
            crate::i18n::tr_fmt!("已更新至 v{ver}，运行中的终端已保留", "Updated to v{ver}; running terminals were kept")
        });
    }
    if let Some(msg) = extract_hc_error(&stderr, &stdout) {
        Err(msg)
    } else {
        Err(crate::i18n::tr_fmt!("hc update 退出异常（{}）", "hc update exited with error ({})"; output.status))
    }
}

/// 从 `hc update` 或 `install.sh` 的输出中提取最具体的错误行（避免只保留泛化尾行掩盖根因），
/// 并在 macOS 遇到 App 管理权限拦截时补充排查提示。
fn extract_hc_error(stderr: &str, stdout: &str) -> Option<String> {
    // 优先解析 `hc --json` 的结构化错误对象（`{"error": {"message": ...}}`）。
    for raw in [stderr, stdout] {
        if let Some(json) = Json::parse(raw.trim())
            && let Some(msg) = json
                .as_object()
                .and_then(|o| o.get("error"))
                .and_then(Json::as_object)
                .and_then(|e| e.get("message"))
                .and_then(Json::as_str)
            && !msg.trim().is_empty()
        {
            return Some(append_macos_app_mgmt_hint(msg.trim()));
        }
    }
    let lines: Vec<&str> = stderr
        .lines()
        .chain(stdout.lines())
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    if lines.is_empty() {
        return None;
    }
    // 跳过仅总结失败的泛化尾行，优先取前面带具体原因的 `hc:` 报错行。
    let picked = lines
        .iter()
        .copied()
        .find(|l| {
            !l.ends_with("installing Herdr Core.app failed")
                && !l.ends_with("restarting the core failed")
                && !l.ends_with("(see above)")
        })
        .unwrap_or_else(|| *lines.last().unwrap());
    let cleaned = picked.strip_prefix("hc: ").unwrap_or(picked);
    Some(append_macos_app_mgmt_hint(cleaned))
}

fn append_macos_app_mgmt_hint(msg: &str) -> String {
    #[cfg(target_os = "macos")]
    if msg.contains("belongs to system package manager") {
        return crate::i18n::tr_fmt!("{msg}（macOS 请在「系统设置 → 隐私与安全性 → App 管理」中允许 Tinc）", "{msg} (on macOS, allow Tinc in System Settings → Privacy & Security → App Management)");
    }
    msg.to_owned()
}

/// 在后台线程执行 `hc run --bg` 创建托管终端（本地或指定远程机器），完成后通过 `tx` 通知主线程并唤醒事件循环。
#[allow(clippy::too_many_arguments)]
pub(crate) fn spawn_start(
    cfg: HcConfig,
    pane_id: u16,
    generation: u64,
    cwd: String,
    machine: Option<String>,
    shell_integration: bool,
    window_key: u32,
    tx: Sender<HcEvent>,
    wake: Arc<dyn Fn() + Send + Sync>,
) {
    let _ = crate::worker::run_blocking(move || {
        let result = run_start(&cfg, &cwd, machine.as_deref(), shell_integration, window_key)
            .map_err(|e| e.message);
        let _ = tx.send(HcEvent::Started {
            pane_id,
            generation,
            result,
        });
        wake();
    });
}

/// 在后台线程池确保 SSH 目标已注册到 `herdr-core`（必要时执行 `hc machine add`），随后在该机器上启动托管终端。
#[allow(clippy::too_many_arguments)]
pub(crate) fn spawn_start_ssh(
    cfg: HcConfig,
    pane_id: u16,
    generation: u64,
    target: String,
    host_name: String,
    cwd: String,
    window_key: u32,
    tx: Sender<HcEvent>,
    wake: Arc<dyn Fn() + Send + Sync>,
) {
    let _ = crate::worker::run_blocking(move || {
        let result = run_start_ssh(&cfg, &target, &host_name, &cwd, window_key)
            .map_err(|e| e.message);
        let _ = tx.send(HcEvent::Started {
            pane_id,
            generation,
            result,
        });
        wake();
    });
}

/// 在后台线程池检查持久化的 `hc` 地址是否仍存活，供重启恢复时决定 attach 还是新建。
#[allow(clippy::too_many_arguments)]
pub(crate) fn spawn_restore_check(
    cfg: HcConfig,
    pane_id: u16,
    generation: u64,
    addr: String,
    fallback_cwd: String,
    tx: Sender<HcEvent>,
    wake: Arc<dyn Fn() + Send + Sync>,
) {
    let _ = crate::worker::run_blocking(move || {
        let (alive, cwd, missing_space) = match run_get(&cfg, &addr) {
            Ok((state, live_cwd, where_space)) if state == "live" => {
                let chosen = if live_cwd.is_empty() {
                    fallback_cwd
                } else {
                    live_cwd
                };
                let missing = !addr.contains('/') && where_space.is_empty();
                (true, chosen, missing)
            }
            _ => (false, fallback_cwd, false),
        };
        let _ = tx.send(HcEvent::Restored {
            pane_id,
            generation,
            addr,
            cwd,
            alive,
            missing_space,
        });
        wake();
    });
}

/// 在后台线程池检查 `hc attach` 退出后目标终端是否仍然存活（可选延迟用于断线重试）。
pub(crate) fn spawn_check_exit(
    cfg: HcConfig,
    pane_id: u16,
    generation: u64,
    addr: String,
    delay: Option<Duration>,
    tx: Sender<HcEvent>,
    wake: Arc<dyn Fn() + Send + Sync>,
) {
    let _ = crate::worker::run_blocking(move || {
        if let Some(d) = delay {
            std::thread::sleep(d);
        }
        let check = match run_get(&cfg, &addr) {
            Ok((state, _, _)) if state == "live" => HcExitCheck::Live,
            Ok(_) => HcExitCheck::Gone,
            Err(err) if err.is_gone() => HcExitCheck::Gone,
            Err(err) => HcExitCheck::Unreachable(err.message),
        };
        let _ = tx.send(HcEvent::ExitChecked {
            pane_id,
            generation,
            check,
        });
        wake();
    });
}

/// 在后台线程池执行 `hc ls --json` 列出所有运行中的 `herdr-core` 终端。
pub(crate) fn spawn_list_live(
    cfg: HcConfig,
    tx: Sender<HcEvent>,
    wake: Arc<dyn Fn() + Send + Sync>,
) {
    let _ = crate::worker::run_blocking(move || {
        let result = run_list_live(&cfg).map_err(|e| e.message);
        let _ = tx.send(HcEvent::LiveListed { result });
        wake();
    });
}

enum HcFireJob {
    Kill { cfg: HcConfig, addr: String },
    SendCtrlBackslash { cfg: HcConfig, addr: String },
    Label { cfg: HcConfig, addr: String, cwd: String },
}

#[derive(Default)]
struct HcFireQueue {
    /// 按 `addr` 去重覆盖的 `label` 请求（同一窗格快速切换目录时只保留最新 cwd）。
    labels: std::collections::HashMap<String, (HcConfig, String)>,
    /// 保持提交顺序的 `kill` / `keys` 请求。
    fifo: std::collections::VecDeque<HcFireJob>,
}

impl HcFireQueue {
    fn push_label(&mut self, cfg: HcConfig, addr: String, cwd: String) {
        self.labels.insert(addr, (cfg, cwd));
    }

    fn push_kill(&mut self, cfg: HcConfig, addr: String) {
        self.labels.remove(&addr);
        self.fifo.push_back(HcFireJob::Kill { cfg, addr });
    }

    fn push_ctrl_backslash(&mut self, cfg: HcConfig, addr: String) {
        self.fifo
            .push_back(HcFireJob::SendCtrlBackslash { cfg, addr });
    }
}

impl crate::worker::WorkerQueue for HcFireQueue {
    type Job = HcFireJob;

    fn pop_next(&mut self) -> Option<Self::Job> {
        if let Some(job) = self.fifo.pop_front() {
            return Some(job);
        }
        let addr = self.labels.keys().next().cloned()?;
        self.labels
            .remove(&addr)
            .map(|(cfg, cwd)| HcFireJob::Label { cfg, addr, cwd })
    }
}

static HC_FIRE_WORKER: crate::worker::QueueWorker<HcFireQueue> =
    crate::worker::QueueWorker::new("tinc-hc-worker", run_hc_fire_job);

fn run_hc_fire_job(job: HcFireJob) {
    match job {
        HcFireJob::Kill { cfg, addr } => {
            let _ = hc_run(&cfg, &["kill", "--json", &addr]);
        }
        HcFireJob::SendCtrlBackslash { cfg, addr } => {
            let _ = hc_run(&cfg, &["keys", "--json", &addr, r"ctrl+\"]);
        }
        HcFireJob::Label { cfg, addr, cwd } => {
            let scope = if cwd.is_empty() { "tinc" } else { cwd.as_str() };
            let label = herdr_space_label(scope);
            let _ = hc_run(&cfg, &["label", "--json", &addr, &label]);
        }
    }
}

/// 在复用后台 worker 线程为恢复后的本地 `herdr-core` 终端补打 `herdr.space` 归属标签（同 `addr` 自动覆盖最新 cwd）。
pub(crate) fn spawn_ensure_space_label(cfg: HcConfig, addr: String, cwd: String) {
    HC_FIRE_WORKER.update(|q| q.push_label(cfg, addr, cwd));
}

/// 在后台线程池执行 `hc machine ls --json` 列出所有已添加的远程机器。
pub(crate) fn spawn_list_machines(
    cfg: HcConfig,
    tx: Sender<HcEvent>,
    wake: Arc<dyn Fn() + Send + Sync>,
) {
    let _ = crate::worker::run_blocking(move || {
        let result = run_list_machines(&cfg).map_err(|e| e.message);
        let _ = tx.send(HcEvent::MachinesListed { result });
        wake();
    });
}

/// 在复用后台 worker 线程结束 `herdr-core` 中对应的终端进程（同时取消该终端尚未执行的旧打标任务）。
pub(crate) fn spawn_kill(cfg: HcConfig, addr: String) {
    HC_FIRE_WORKER.update(|q| q.push_kill(cfg, addr));
}

/// 在复用后台 worker 线程通过 `hc keys` 向目标终端透传 `Ctrl+\`（避免被 `hc attach` 吞掉导致 detach）。
pub(crate) fn spawn_send_ctrl_backslash(cfg: HcConfig, addr: String) {
    HC_FIRE_WORKER.update(|q| q.push_ctrl_backslash(cfg, addr));
}

/// 按机器名从 `hc machine ls --json` 中查找对应的 SSH 目标（供远端文件上传使用）。
pub(crate) fn resolve_machine_target(cfg: &HcConfig, machine_name: &str) -> Option<String> {
    let machines = run_list_machines(cfg).ok()?;
    machines
        .into_iter()
        .find(|m| m.name == machine_name)
        .map(|m| if !m.target.is_empty() { m.target } else { m.name })
}

/// `herdr-core` 本地 `zsh` 包装脚本：复用 `winc-pty` 的 OSC 133 / OSC 7 集成，并在 `PS1` 开头补齐
/// `OSC 133;A;redraw=1`，确保 `hc attach` 首次重绘与窗口/侧栏缩放时 `winc-pty` 识别提示符行，
/// 避免对右侧 `RPROMPT` 误折行产生多余空行。
#[cfg(unix)]
const HC_ZSH_ZSHENV: &str = r#"# Tinc herdr-core local zsh integration (OSC 133 redraw=1 + winc.zsh)
builtin typeset -g _tinc_hc_zdotdir=${${(%):-%x}:A:h}
[[ -f "$_tinc_hc_zdotdir/../zsh/.zshenv" ]] && builtin source -- "$_tinc_hc_zdotdir/../zsh/.zshenv"
if [[ -o interactive ]]; then
  _tinc_hc_mark_ps1() {
    if [[ ${precmd_functions[-1]} != _tinc_hc_mark_ps1 ]]; then
      precmd_functions=(${precmd_functions:#_tinc_hc_mark_ps1} _tinc_hc_mark_ps1)
    fi
    [[ $PS1 == *$'\e]133;A;'* ]] || PS1=$'%{\e]133;A;redraw=1\a%}'$PS1
  }
  (( ${precmd_functions[(Ie)_tinc_hc_mark_ps1]} )) || precmd_functions+=(_tinc_hc_mark_ps1)
fi
builtin unset _tinc_hc_zdotdir
"#;

#[cfg(unix)]
fn write_file_if_changed(path: &Path, content: &str) -> bool {
    if let Ok(existing) = std::fs::read_to_string(path)
        && existing == content
    {
        return true;
    }
    if let Some(parent) = path.parent()
        && std::fs::create_dir_all(parent).is_err()
    {
        return false;
    }
    std::fs::write(path, content).is_ok()
}

/// 为本地 `herdr-core` 终端准备带 OSC 133 `redraw=1` 集成的 `zsh` 启动参数；
/// 非 `zsh` 或目录不可写时返回 `None`（回退 `hc run` 默认启动行为）。
#[cfg(unix)]
fn prepare_local_hc_zsh_argv() -> Option<Vec<String>> {
    let shell = std::env::var("SHELL")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "/bin/zsh".to_owned());
    let is_zsh = Path::new(&shell)
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n == "zsh");
    if !is_zsh {
        return None;
    }
    let shell_dir = crate::paths::shell_dir()?;
    for &(rel, body) in winc_pty::scripts::ZSH {
        if !write_file_if_changed(&shell_dir.join(rel), body) {
            return None;
        }
    }
    let hc_zdotdir = shell_dir.join("hc-zsh");
    if !write_file_if_changed(&hc_zdotdir.join(".zshenv"), HC_ZSH_ZSHENV) {
        return None;
    }
    let mut argv = vec!["/usr/bin/env".to_owned()];
    if let Ok(old_zdotdir) = std::env::var("ZDOTDIR")
        && !old_zdotdir.is_empty()
        && Path::new(&old_zdotdir) != hc_zdotdir
    {
        argv.push(format!("WINC_ZDOTDIR={old_zdotdir}"));
    }
    argv.push(format!("ZDOTDIR={}", hc_zdotdir.to_string_lossy()));
    argv.push(shell);
    argv.push("-l".to_owned());
    Some(argv)
}

fn run_start(
    cfg: &HcConfig,
    cwd: &str,
    machine: Option<&str>,
    shell_integration: bool,
    window_key: u32,
) -> Result<String, HcError> {
    let win_label = format!("tinc.window={window_key}");
    let mut args: Vec<String> = vec![
        "run".to_owned(),
        "--bg".to_owned(),
        "--json".to_owned(),
        "--no-parent".to_owned(),
        "--rm".to_owned(),
        "--label".to_owned(),
        win_label,
    ];
    if let Some(m) = machine.filter(|s| !s.is_empty()) {
        args.push("--on".to_owned());
        args.push(m.to_owned());
    }
    if !cwd.is_empty() {
        args.push("--cwd".to_owned());
        args.push(cwd.to_owned());
    }
    if machine.is_none() {
        let scope = if cwd.is_empty() { "tinc" } else { cwd };
        args.push("--label".to_owned());
        args.push(herdr_space_label(scope));
    }
    #[cfg(unix)]
    if machine.is_none()
        && shell_integration
        && let Some(shell_argv) = prepare_local_hc_zsh_argv()
    {
        args.push("--".to_owned());
        args.extend(shell_argv);
    }
    #[cfg(not(unix))]
    let _ = shell_integration;
    let arg_refs: Vec<&str> = args.iter().map(String::as_str).collect();
    let out = hc_run(cfg, &arg_refs)?;
    let parsed = Json::parse(&out).ok_or_else(|| HcError {
        kind: "invalid_json".to_owned(),
        message: tr("hc run 返回了无法解析的 JSON", "hc run returned invalid JSON").to_owned(),
    })?;
    let addr = parsed
        .as_object()
        .and_then(|o| o.get("address"))
        .and_then(Json::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| HcError {
            kind: "missing_address".to_owned(),
            message: tr("hc run 未返回终端地址", "hc run did not return a terminal address").to_owned(),
        })?;
    Ok(addr.to_owned())
}

fn run_get(cfg: &HcConfig, addr: &str) -> Result<(String, String, String), HcError> {
    let out = hc_run(cfg, &["get", "--json", addr])?;
    let parsed = Json::parse(&out).ok_or_else(|| HcError {
        kind: "invalid_json".to_owned(),
        message: tr("hc get 返回了无法解析的 JSON", "hc get returned invalid JSON").to_owned(),
    })?;
    let obj = parsed.as_object().ok_or_else(|| HcError {
        kind: "invalid_json".to_owned(),
        message: tr("hc get 返回的不是 JSON 对象", "hc get did not return a JSON object").to_owned(),
    })?;
    let state = obj
        .get("state")
        .and_then(Json::as_str)
        .unwrap_or("")
        .to_owned();
    let cwd = obj
        .get("foreground")
        .and_then(Json::as_object)
        .and_then(|fg| fg.get("cwd"))
        .and_then(Json::as_str)
        .or_else(|| obj.get("cwd").and_then(Json::as_str))
        .unwrap_or("")
        .to_owned();
    let where_space = obj
        .get("where")
        .and_then(Json::as_str)
        .unwrap_or("")
        .to_owned();
    Ok((state, cwd, where_space))
}

fn run_list_live(cfg: &HcConfig) -> Result<Vec<HcLiveItem>, HcError> {
    let out = hc_run(cfg, &["ls", "--json"])?;
    let parsed = Json::parse(&out).ok_or_else(|| HcError {
        kind: "invalid_json".to_owned(),
        message: tr("hc ls 返回了无法解析的 JSON", "hc ls returned invalid JSON").to_owned(),
    })?;
    let arr = parsed
        .as_array()
        .or_else(|| {
            parsed
                .as_object()
                .and_then(|o| o.get("terminals"))
                .and_then(Json::as_array)
        })
        .ok_or_else(|| HcError {
            kind: "invalid_json".to_owned(),
            message: tr("hc ls 返回格式异常", "Unexpected hc ls response format").to_owned(),
        })?;
    let mut items = Vec::new();
    for entry in arr {
        let Some(obj) = entry.as_object() else {
            continue;
        };
        let state = obj.get("state").and_then(Json::as_str).unwrap_or("");
        if state != "live" {
            continue;
        }
        let Some(address) = obj
            .get("address")
            .and_then(Json::as_str)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        let name = obj
            .get("name")
            .and_then(Json::as_str)
            .unwrap_or("")
            .to_owned();
        let cwd = obj
            .get("foreground")
            .and_then(Json::as_object)
            .and_then(|fg| fg.get("cwd"))
            .and_then(Json::as_str)
            .or_else(|| obj.get("cwd").and_then(Json::as_str))
            .unwrap_or("")
            .to_owned();
        items.push(HcLiveItem {
            address: address.to_owned(),
            name,
            cwd,
        });
    }
    Ok(items)
}

fn run_list_machines(cfg: &HcConfig) -> Result<Vec<HcMachine>, HcError> {
    let out = hc_run(cfg, &["machine", "ls", "--json"])?;
    let parsed = Json::parse(&out).ok_or_else(|| HcError {
        kind: "invalid_json".to_owned(),
        message: tr("hc machine ls 返回了无法解析的 JSON", "hc machine ls returned invalid JSON").to_owned(),
    })?;
    let arr = parsed
        .as_array()
        .or_else(|| {
            parsed
                .as_object()
                .and_then(|o| o.get("machines"))
                .and_then(Json::as_array)
        })
        .ok_or_else(|| HcError {
            kind: "invalid_json".to_owned(),
            message: tr("hc machine ls 返回格式异常", "Unexpected hc machine ls response format").to_owned(),
        })?;
    let mut machines = Vec::new();
    for entry in arr {
        let Some(obj) = entry.as_object() else {
            continue;
        };
        let Some(name) = obj
            .get("name")
            .and_then(Json::as_str)
            .or_else(|| obj.get("id").and_then(Json::as_str))
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        let target = obj
            .get("target")
            .and_then(Json::as_str)
            .or_else(|| obj.get("ssh_target").and_then(Json::as_str))
            .or_else(|| obj.get("ssh").and_then(Json::as_str))
            .or_else(|| obj.get("host").and_then(Json::as_str))
            .unwrap_or("")
            .to_owned();
        let state = obj
            .get("state")
            .and_then(Json::as_str)
            .unwrap_or("")
            .to_owned();
        machines.push(HcMachine {
            name: name.to_owned(),
            target,
            state,
        });
    }
    Ok(machines)
}

fn ensure_machine(cfg: &HcConfig, target: &str, host_name: &str) -> Result<String, HcError> {
    if let Ok(machines) = run_list_machines(cfg)
        && let Some(found) = machines
            .into_iter()
            .find(|m| m.target == target || m.name == target || m.name == host_name)
    {
        return Ok(found.name);
    }
    let out = hc_run(cfg, &["machine", "add", "--json", target])?;
    if let Some(parsed) = Json::parse(&out)
        && let Some(obj) = parsed.as_object()
    {
        let name = obj
            .get("name")
            .and_then(Json::as_str)
            .or_else(|| {
                obj.get("machine")
                    .and_then(Json::as_object)
                    .and_then(|m| m.get("name"))
                    .and_then(Json::as_str)
            })
            .filter(|s| !s.is_empty());
        if let Some(name) = name {
            return Ok(name.to_owned());
        }
    }
    Ok(host_name.to_owned())
}

fn run_start_ssh(
    cfg: &HcConfig,
    target: &str,
    host_name: &str,
    cwd: &str,
    window_key: u32,
) -> Result<String, HcError> {
    let machine = ensure_machine(cfg, target, host_name)?;
    run_start(cfg, cwd, Some(&machine), false, window_key)
}

fn hc_run(cfg: &HcConfig, args: &[&str]) -> Result<String, HcError> {
    use std::io::Read as _;
    use std::process::Stdio;

    let bin = resolve_hc_bin(cfg).ok_or_else(|| HcError {
        kind: "not_installed".to_owned(),
        message: tr("未找到 Herdr（hc）可执行文件", "Herdr (hc) binary not found").to_owned(),
    })?;
    let mut cmd = Command::new(&bin);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for kv in &cfg.env {
        if let Some((k, v)) = kv.split_once('=') {
            cmd.env(k, v);
        }
    }
    let mut child = cmd.spawn().map_err(|err| HcError {
        kind: "spawn_failed".to_owned(),
        message: crate::i18n::tr_fmt!("启动 {bin} 失败：{err}", "Failed to launch {bin}: {err}"),
    })?;
    let stdout_pipe = child.stdout.take();
    let stderr_pipe = child.stderr.take();
    let stdout_thread = std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(mut r) = stdout_pipe {
            let _ = r.read_to_end(&mut buf);
        }
        buf
    });
    let stderr_thread = std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(mut r) = stderr_pipe {
            let _ = r.read_to_end(&mut buf);
        }
        buf
    });

    let timeout = if args.iter().any(|a| matches!(*a, "--on" | "machine")) {
        Duration::from_secs(30)
    } else {
        Duration::from_secs(15)
    };
    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    let _ = stdout_thread.join();
                    let _ = stderr_thread.join();
                    return Err(HcError {
                        kind: "timeout".to_owned(),
                        message: tr("hc 命令执行超时", "hc command timed out").to_owned(),
                    });
                }
                std::thread::sleep(Duration::from_millis(25));
            }
            Err(err) => {
                let _ = child.kill();
                let _ = stdout_thread.join();
                let _ = stderr_thread.join();
                return Err(HcError {
                    kind: "wait_failed".to_owned(),
                    message: crate::i18n::tr_fmt!("等待 {bin} 结束失败：{err}", "Failed to wait for {bin}: {err}"),
                });
            }
        }
    };
    let stdout = stdout_thread.join().unwrap_or_default();
    let stderr = stderr_thread.join().unwrap_or_default();
    if status.success() {
        Ok(String::from_utf8_lossy(&stdout).into_owned())
    } else {
        Err(parse_hc_error(&stderr, status.code()))
    }
}

fn parse_hc_error(stderr: &[u8], code: Option<i32>) -> HcError {
    let text = String::from_utf8_lossy(stderr);
    if let Some(json) = Json::parse(&text)
        && let Some(err_obj) = json
            .as_object()
            .and_then(|o: &BTreeMap<String, Json>| o.get("error"))
            .and_then(Json::as_object)
    {
        let kind = err_obj
            .get("kind")
            .and_then(Json::as_str)
            .unwrap_or("")
            .to_owned();
        let message = err_obj
            .get("message")
            .and_then(Json::as_str)
            .unwrap_or("")
            .to_owned();
        if !message.is_empty() {
            return HcError { kind, message };
        }
    }
    let trimmed = text.trim();
    if !trimmed.is_empty() {
        HcError {
            kind: String::new(),
            message: trimmed.to_owned(),
        }
    } else {
        HcError {
            kind: String::new(),
            message: crate::i18n::tr_fmt!("hc 退出码 {}", "hc exited with code {}"; code.unwrap_or(-1)),
        }
    }
}

fn herdr_space_label(scope: &str) -> String {
    // 稳定的双 FNV-1a 64-bit 摘要，生成 32 位十六进制空间标识，避免引入额外哈希依赖。
    let mut h1: u64 = 0xcbf29ce484222325;
    let mut h2: u64 = 0x84222325cbf29ce4;
    for &b in scope.as_bytes() {
        h1 ^= u64::from(b);
        h1 = h1.wrapping_mul(0x100000001b3);
        h2 = h2.wrapping_mul(0x100000001b3);
        h2 ^= u64::from(b).wrapping_add(0x9e);
    }
    format!("herdr.space=sp{h1:016x}{h2:016x}")
}

fn resolve_custom_path(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let expanded = crate::paths::expand_home(trimmed)?;
    if !expanded.is_absolute() && expanded.components().count() == 1 {
        return find_in_path(trimmed);
    }
    if crate::paths::is_executable_file(&expanded) {
        return Some(expanded.to_string_lossy().into_owned());
    }
    if expanded.is_dir() {
        for name in ["hc", "herdr-core"] {
            let p = expanded.join(name);
            if crate::paths::is_executable_file(&p) {
                return Some(p.to_string_lossy().into_owned());
            }
        }
    }
    None
}

fn find_in_path(bin: &str) -> Option<String> {
    let path_var = std::env::var_os("PATH")?;
    let dirs: Vec<PathBuf> = std::env::split_paths(&path_var).collect();
    crate::paths::find_in_dirs(bin, dirs.iter().map(PathBuf::as_path))
        .map(|p| p.to_string_lossy().into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retry_delay_exponential_backoff_caps_at_30s() {
        assert_eq!(retry_delay(0), Duration::from_secs(2));
        assert_eq!(retry_delay(1), Duration::from_secs(4));
        assert_eq!(retry_delay(2), Duration::from_secs(8));
        assert_eq!(retry_delay(3), Duration::from_secs(16));
        assert_eq!(retry_delay(4), Duration::from_secs(30));
        assert_eq!(retry_delay(10), Duration::from_secs(30));
    }

    #[test]
    fn remote_machine_extracts_host_prefix_only() {
        assert_eq!(remote_machine("1"), None);
        assert_eq!(remote_machine(""), None);
        assert_eq!(remote_machine("/1"), None);
        assert_eq!(remote_machine("gpu-box/3"), Some("gpu-box"));
        assert_eq!(remote_machine("prod.us-east/42"), Some("prod.us-east"));

        let mut hp = HcPane::starting(HcMode::Owned, 1);
        assert_eq!(hp.remote_machine(), None);
        hp.target_machine = Some("gpu-box".to_owned());
        assert_eq!(hp.remote_machine(), Some("gpu-box"));
        hp.addr = "prod-box/9".to_owned();
        assert_eq!(hp.remote_machine(), Some("prod-box"));
    }

    #[test]
    fn backend_tint_priority_and_overlay_alphas() {
        assert!(BackendTint::Lost > BackendTint::HerdrRemote);
        assert!(BackendTint::HerdrRemote > BackendTint::HerdrLocal);
        assert!(BackendTint::HerdrLocal > BackendTint::None);

        let (themes, _) = crate::theme::Themes::load(None);
        let p = crate::app::palette_for(&winc_config::Config::default(), &themes, true);
        assert!(BackendTint::None.overlay_color(&p, false).is_none());
        assert!(BackendTint::None.overlay_color(&p, true).is_none());

        let hl_in = BackendTint::HerdrLocal.overlay_color(&p, false).unwrap();
        let hl_ac = BackendTint::HerdrLocal.overlay_color(&p, true).unwrap();
        assert!((hl_in.a - 0.05).abs() < 1e-6);
        assert!((hl_ac.a - 0.10).abs() < 1e-6);

        let hr_in = BackendTint::HerdrRemote.overlay_color(&p, false).unwrap();
        let hr_ac = BackendTint::HerdrRemote.overlay_color(&p, true).unwrap();
        assert!((hr_in.a - 0.07).abs() < 1e-6);
        assert!((hr_ac.a - 0.13).abs() < 1e-6);

        let ls_in = BackendTint::Lost.overlay_color(&p, false).unwrap();
        let ls_ac = BackendTint::Lost.overlay_color(&p, true).unwrap();
        assert!((ls_in.a - 0.08).abs() < 1e-6);
        assert!((ls_ac.a - 0.14).abs() < 1e-6);
    }

    #[test]
    fn hc_fire_queue_coalesces_labels_and_prioritizes_kill() {
        use crate::worker::WorkerQueue as _;

        let mut q = HcFireQueue::default();
        let cfg = HcConfig::default();
        q.push_label(cfg.clone(), "1".into(), "/old".into());
        q.push_label(cfg.clone(), "1".into(), "/new".into());
        q.push_label(cfg.clone(), "2".into(), "/keep".into());
        // kill 会取消同 addr 的旧 label，并优先于其他 label 执行。
        q.push_kill(cfg.clone(), "1".into());
        q.push_ctrl_backslash(cfg, "2".into());

        assert!(matches!(q.pop_next(), Some(HcFireJob::Kill { addr, .. }) if addr == "1"));
        assert!(matches!(
            q.pop_next(),
            Some(HcFireJob::SendCtrlBackslash { addr, .. }) if addr == "2"
        ));
        assert!(matches!(
            q.pop_next(),
            Some(HcFireJob::Label { addr, cwd, .. }) if addr == "2" && cwd == "/keep"
        ));
        assert!(q.pop_next().is_none());
    }
}
