//! Tinc 独立会话状态持久化（`state.json`）。
//!
//! 存放于 Tinc 独立配置目录中，支持多窗口快照（窗口大小/位置、活动窗口、多标签、固定状态与拆分终端树），
//! 并向后兼容旧版单窗口 `state.json` 格式。

use std::collections::{BTreeMap, HashSet};
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};

use crate::ipc::json_string;
use winc_config::{Json, SettingsView, WindowFrame};

/// 默认窗口逻辑宽度（与 `shell.rs` 一致）。
pub(crate) const DEFAULT_WIDTH: f64 = 1024.0;
/// 默认窗口逻辑高度（与 `shell.rs` 一致）。
pub(crate) const DEFAULT_HEIGHT: f64 = 768.0;
/// 最小窗口逻辑宽度。
pub(crate) const MIN_WIDTH: f64 = 360.0;
/// 最小窗口逻辑高度。
pub(crate) const MIN_HEIGHT: f64 = 240.0;
/// 搜索历史最多保留的条数（对齐 Winc `state.rs`）。
pub(crate) const MAX_SEARCH_HISTORY: usize = 30;
/// 最近连接的远程主机（SSH / Herdr 机器）最多保留的条数（用于菜单置顶）。
pub(crate) const MAX_RECENT_REMOTES: usize = 8;
/// 本机终端最近访问目录最多保留的条数（与 `terminal::recent_dirs::MAX_RECENT_DIRS` 对齐）。
pub(crate) const MAX_RECENT_DIRS: usize = 64;

/// 单个拆分窗格的持久化信息。
#[derive(Debug, Clone)]
pub(crate) struct SavedPane {
    /// 上次的工作目录（UTF-8 路径，空表示默认家目录）。
    pub cwd: String,
    /// 在拆分标签中的宽度份额。
    pub share: f32,
    /// 绑定的本地保活守护进程会话 ID。
    pub daemon_session: Option<String>,
    /// 绑定的本地保活守护进程 Unix Socket 路径（支持跨版本升级共存回连旧 daemon）。
    pub daemon_socket: Option<String>,
    /// 保存最近输出的文件名（位于 `terminals/` 目录下）。
    pub output: Option<String>,
    /// 窗格是否已锁定写入（防止外部写入）。
    pub locked: bool,
    /// 窗格语义标签（`tinc tag`）。
    pub tag: Option<String>,
    /// 显式启动命令字符串（`TermTab.shell`，如 ssh / Agent TUI 命令）；为空表示使用默认 Shell。
    /// 会话恢复与跨窗口移动时通过 `terminal::command_words` 还原为程序与参数后重新启动。
    pub shell: Option<String>,
    /// 远端连接目标主机（恢复 `TermTab.remote_target`，用于远程上传/Agent 识别）。
    pub remote_target: Option<String>,
    /// 关联的 SSH 会话元数据（`ControlMaster` 复用参数、展示主机名与 `ControlPath`）。
    pub ssh: Option<SavedSshSession>,
}

/// 单个窗格关联的 SSH 会话持久化信息（与 `paste::SshSession` 一一对应）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SavedSshSession {
    /// 传给 `ssh` 的连接参数（不含程序名与 `ControlMaster` 选项）。
    pub ssh_args: Vec<String>,
    /// 界面提示用的简短主机名。
    pub display_host: String,
    /// OpenSSH `ControlPath` 复用路径模板。
    pub control_path: Option<String>,
}

/// 单个标签的持久化信息。
#[derive(Debug, Clone)]
pub(crate) struct SavedTab {
    /// 用户自定义标签名（未自定义时为空）。
    pub name: String,
    /// 是否已固定（居左且在「关闭其他标签」中保留）。
    pub pinned: bool,
    /// 是否开启广播输入到全部窗格。
    pub broadcast: bool,
    /// 处于放大状态的窗格下标（对应 `panes`）。
    pub zoomed: Option<usize>,
    /// 标签内的全部拆分窗格（至少 1 个）。
    pub panes: Vec<SavedPane>,
    /// 前台窗格位置。
    pub pane_at: usize,
    /// 嵌套分屏布局树（旧版状态文件无此字段，按水平分屏兼容恢复）。
    pub layout: Option<crate::app::layout::SavedLayout>,
}

/// 单个独立终端窗口的持久化快照。
#[derive(Debug, Clone, Default)]
pub(crate) struct SavedWindow {
    /// 上次记录的窗口大小、位置与最大化状态（对齐 Winc `WindowFrame`）。
    pub window: Option<WindowFrame>,
    /// 活动标签下标。
    pub active: usize,
    /// 左侧 Agent 总览边栏是否展开。
    pub agent_sidebar_open: bool,
    /// 左侧 Agent 总览边栏宽度（逻辑像素）。
    pub agent_sidebar_width: Option<f32>,
    /// 已打开的标签列表。
    pub tabs: Vec<SavedTab>,
}

/// 跨窗口共享且持久化到 `state.json` 的轻量界面状态（搜索历史 + 最近连接的远程主机）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct SharedUiState {
    /// 最近使用过的终端查找搜索词（最新的在前）。
    pub search_history: Vec<String>,
    /// 最近连接过的远程主机名（SSH / Herdr 机器，最新的在前）。
    pub recent_remotes: Vec<String>,
    /// 最近连接过的交互式 SSH 目标（含未写入 `~/.ssh/config` 的手动主机与 `ssh://` URL，最新的在前）。
    pub recent_ssh_targets: Vec<String>,
    /// 本机终端最近访问过的目录（最新的在前）。
    pub recent_local_dirs: Vec<String>,
    /// 最近一次成功检查更新的 Unix 时间戳（秒，0 表示尚未检查）。
    pub last_update_check_secs: u64,
    /// 是否已向用户展示过一次性的 `tinc` 命令 / Agent Skill 安装提示。
    pub agent_setup_prompted: bool,
    /// 全局最近使用或新添加的快捷指令目标 Agent（持久化到 `state.json`）。
    pub last_inline_agent: Option<crate::app::inline_agent::InlineAgentTarget>,
}

/// Tinc 独立多窗口会话状态。
#[derive(Debug, Clone, Default)]
pub(crate) struct TincState {
    /// 上次启动并展示过版本欢迎帮助的 Tinc 版本号。
    pub last_version: Option<String>,
    /// 最近使用过的终端查找搜索词（最新的在前，跨窗口共用，重启后保留）。
    pub search_history: Vec<String>,
    /// 最近连接过的远程主机名（SSH / Herdr 机器，最新的在前，跨窗口共用，重启后保留）。
    pub recent_remotes: Vec<String>,
    /// 最近连接过的交互式 SSH 目标（含未写入 `~/.ssh/config` 的手动主机与 `ssh://` URL，最新的在前）。
    pub recent_ssh_targets: Vec<String>,
    /// 本机终端最近访问过的目录（最新的在前）。
    pub recent_local_dirs: Vec<String>,
    /// 最近一次成功检查更新的 Unix 时间戳（秒，0 表示尚未检查）。
    pub last_update_check_secs: u64,
    /// 是否已向用户展示过一次性的 `tinc` 命令 / Agent Skill 安装提示。
    pub agent_setup_prompted: bool,
    /// 全局最近使用或新添加的快捷指令目标 Agent。
    pub last_inline_agent: Option<crate::app::inline_agent::InlineAgentTarget>,
    /// 上次关闭设置窗口时停留的分类页与滚动位置。
    pub settings_view: Option<SettingsView>,
    /// 最后聚焦的窗口在 `windows` 中的下标。
    pub focused: usize,
    /// 所有打开的普通终端窗口快照（不含下拉终端）。
    pub windows: Vec<SavedWindow>,
    /// 下拉终端（Quick Terminal）独立会话快照（为空时不输出，保持向后兼容）。
    pub quick_terminal: Option<SavedWindow>,
}

/// 返回 Tinc 独立会话状态文件 `state.json` 的存放路径。
pub(crate) fn state_path() -> Option<PathBuf> {
    crate::paths::state_path()
}

/// 零堆分配的不区分大小写 ASCII 字符串比较（大小写相等时按原字节序兜底）。
pub(crate) fn cmp_ascii_ci(a: &str, b: &str) -> std::cmp::Ordering {
    for (ba, bb) in a.bytes().zip(b.bytes()) {
        let ord = ba.to_ascii_lowercase().cmp(&bb.to_ascii_lowercase());
        if ord != std::cmp::Ordering::Equal {
            return ord;
        }
    }
    a.len().cmp(&b.len()).then_with(|| a.cmp(b))
}

/// MRU 列表共享入队内核：非空去重并移至队首，超出 `max_len` 时截断尾部。
fn push_mru(list: &mut Vec<String>, item: &str, max_len: usize) -> bool {
    if item.is_empty() || max_len == 0 {
        return false;
    }
    if list.first().map(String::as_str) == Some(item) {
        return false;
    }
    list.retain(|entry| entry != item);
    list.insert(0, item.to_owned());
    list.truncate(max_len);
    true
}

/// 将非空条目 `item` 记为 MRU 列表最新一条：去重并移至队首，超过 `max_len` 时丢弃最旧条目。
pub(crate) fn remember_recent_in(list: &mut Vec<String>, item: &str, max_len: usize) -> bool {
    push_mru(list, item.trim(), max_len)
}

/// 将非空搜索词 `query` 记为最新一条：去重并移至队首，超过上限时丢弃最旧条目。
pub(crate) fn remember_search_in(history: &mut Vec<String>, query: &str) -> bool {
    push_mru(history, query, MAX_SEARCH_HISTORY)
}

/// 三路合并一个受上限约束的 MRU 列表：源端新增/上移的条目置顶，源端移除的条目移除，保留目标端新增项。
fn merge_mru(base: &[String], current: &[String], target: &[String], max_len: usize) -> Vec<String> {
    if current == target {
        return current.to_vec();
    }
    if current == base {
        return target.to_vec();
    }
    if target == base {
        return current.to_vec();
    }
    let mut merged = target.to_vec();
    for item in base {
        if !current.iter().any(|entry| entry == item) {
            merged.retain(|entry| entry != item);
        }
    }
    for (current_pos, item) in current.iter().enumerate().rev() {
        let source_changed = match base.iter().position(|entry| entry == item) {
            None => true,
            Some(base_pos) => current_pos < base_pos,
        };
        if source_changed {
            push_mru(&mut merged, item, max_len);
        }
    }
    merged.truncate(max_len);
    merged
}

/// 把源窗口相对基准的搜索历史与最近远程主机变化合并进外壳权威共享状态。
pub(crate) fn merge_shared_ui_state(
    base: &SharedUiState,
    current: &SharedUiState,
    target: &SharedUiState,
) -> SharedUiState {
    SharedUiState {
        search_history: merge_mru(
            &base.search_history,
            &current.search_history,
            &target.search_history,
            MAX_SEARCH_HISTORY,
        ),
        recent_remotes: merge_mru(
            &base.recent_remotes,
            &current.recent_remotes,
            &target.recent_remotes,
            MAX_RECENT_REMOTES,
        ),
        recent_ssh_targets: merge_mru(
            &base.recent_ssh_targets,
            &current.recent_ssh_targets,
            &target.recent_ssh_targets,
            MAX_RECENT_REMOTES,
        ),
        recent_local_dirs: merge_mru(
            &base.recent_local_dirs,
            &current.recent_local_dirs,
            &target.recent_local_dirs,
            MAX_RECENT_DIRS,
        ),
        last_update_check_secs: current
            .last_update_check_secs
            .max(target.last_update_check_secs),
        agent_setup_prompted: current.agent_setup_prompted || target.agent_setup_prompted,
        last_inline_agent: if current.last_inline_agent != base.last_inline_agent {
            current.last_inline_agent.clone()
        } else {
            target.last_inline_agent.clone()
        },
    }
}

/// 从 `state.json` 解析快捷指令目标 Agent 字符串（内置优先按 `cli_flag` 解析，其余视为自定义名称）。
fn parse_inline_agent_target(s: &str) -> Option<crate::app::inline_agent::InlineAgentTarget> {
    let trimmed = s.trim();
    if trimmed.is_empty() {
        return None;
    }
    Some(match crate::agent::AgentKind::from_cli_flag(trimmed) {
        Some(kind) => crate::app::inline_agent::InlineAgentTarget::Builtin(kind),
        None => crate::app::inline_agent::InlineAgentTarget::Custom(trimmed.to_owned()),
    })
}

/// 将快捷指令目标 Agent 编码为 `state.json` 字段值。
fn inline_agent_target_str(target: &crate::app::inline_agent::InlineAgentTarget) -> Option<&str> {
    match target {
        crate::app::inline_agent::InlineAgentTarget::Builtin(kind) => Some(kind.cli_flag()),
        crate::app::inline_agent::InlineAgentTarget::Custom(name) => {
            let trimmed = name.trim();
            (!trimmed.is_empty()).then_some(trimmed)
        }
    }
}

/// 按「最近使用置顶（MRU 顺序）+ 其余不区分大小写字母排序」原地重排菜单项，返回置顶的最近使用项数量。
pub(crate) fn order_with_recents<T>(
    items: &mut [T],
    key: impl Fn(&T) -> &str,
    recents: &[String],
) -> usize {
    items.sort_by(|a, b| {
        let ka = key(a);
        let kb = key(b);
        let ra = recents.iter().position(|r| r == ka);
        let rb = recents.iter().position(|r| r == kb);
        match (ra, rb) {
            (Some(ia), Some(ib)) => ia.cmp(&ib),
            (Some(_), None) => std::cmp::Ordering::Less,
            (None, Some(_)) => std::cmp::Ordering::Greater,
            (None, None) => cmp_ascii_ci(ka, kb),
        }
    });
    items
        .iter()
        .take_while(|item| {
            let k = key(item);
            recents.iter().any(|r| r == k)
        })
        .count()
}

fn parse_string_list(obj: &BTreeMap<String, Json>, key: &str, max_len: usize) -> Vec<String> {
    obj.get(key)
        .and_then(Json::as_array)
        .into_iter()
        .flatten()
        .filter_map(Json::as_str)
        .filter(|s| !s.is_empty())
        .take(max_len)
        .map(str::to_owned)
        .collect()
}

fn parse_settings_view(obj: &BTreeMap<String, Json>) -> Option<SettingsView> {
    let page = obj
        .get("page")
        .and_then(Json::as_str)
        .filter(|s| !s.is_empty())?
        .to_owned();
    let finite = |key| {
        obj.get(key)
            .and_then(Json::as_number)
            .filter(|v| v.is_finite() && *v >= 0.0)
            .map_or(0.0, |v| v as f32)
    };
    Some(SettingsView {
        page,
        scroll: finite("scroll"),
        nav_scroll: finite("navScroll"),
    })
}

fn write_string_list_json(out: &mut String, key: &str, items: &[String], max_len: usize) {
    if items.is_empty() {
        return;
    }
    out.push_str(&format!("  \"{key}\": ["));
    for (i, item) in items.iter().take(max_len).enumerate() {
        if i > 0 {
            out.push_str(", ");
        }
        out.push_str(&json_string(item));
    }
    out.push_str("],\n");
}

impl TincState {
    /// 从 JSON 文本解析会话状态（同时兼容新版多窗口与旧版单窗口格式）。
    pub(crate) fn parse_str(text: &str) -> Self {
        let Some(json) = Json::parse(text) else {
            return Self::default();
        };
        let Some(obj) = json.as_object() else {
            return Self::default();
        };
        let last_version = obj
            .get("lastVersion")
            .and_then(Json::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let search_history = parse_string_list(obj, "searchHistory", MAX_SEARCH_HISTORY);
        let recent_remotes = parse_string_list(obj, "recentRemotes", MAX_RECENT_REMOTES);
        let recent_ssh_targets = parse_string_list(obj, "recentSshTargets", MAX_RECENT_REMOTES);
        let recent_local_dirs = parse_string_list(obj, "recentLocalDirs", MAX_RECENT_DIRS);
        let last_update_check_secs = obj
            .get("lastUpdateCheck")
            .and_then(Json::as_number)
            .map_or(0, |v| v.max(0.0).round() as u64);
        let agent_setup_prompted = obj
            .get("agentSetupPrompted")
            .and_then(Json::as_bool)
            .unwrap_or(false);
        let last_inline_agent = obj
            .get("lastInlineAgent")
            .and_then(Json::as_str)
            .and_then(parse_inline_agent_target);
        let settings_view = obj
            .get("settingsView")
            .and_then(Json::as_object)
            .and_then(parse_settings_view);
        let quick_terminal = obj
            .get("quickTerminal")
            .and_then(Json::as_object)
            .map(parse_saved_window)
            .filter(|w| !w.tabs.is_empty());
        if let Some(win_arr) = obj.get("windows").and_then(Json::as_array) {
            let mut windows = Vec::new();
            for item in win_arr {
                if let Some(win_obj) = item.as_object() {
                    let saved = parse_saved_window(win_obj);
                    if saved.window.is_some() || !saved.tabs.is_empty() {
                        windows.push(saved);
                    }
                }
            }
            let focused = obj
                .get("focused")
                .and_then(Json::as_number)
                .map_or(0, |n| n.max(0.0) as usize)
                .min(windows.len().saturating_sub(1));
            return Self {
                last_version,
                search_history,
                recent_remotes,
                recent_ssh_targets,
                recent_local_dirs,
                last_update_check_secs,
                agent_setup_prompted,
                last_inline_agent,
                settings_view,
                focused,
                windows,
                quick_terminal,
            };
        }
        // 兼容旧版单窗口顶层格式。
        let single = parse_saved_window(obj);
        let windows = if single.window.is_some() || !single.tabs.is_empty() {
            vec![single]
        } else {
            Vec::new()
        };
        Self {
            last_version,
            search_history,
            recent_remotes,
            recent_ssh_targets,
            recent_local_dirs,
            last_update_check_secs,
            agent_setup_prompted,
            last_inline_agent,
            settings_view,
            focused: 0,
            windows,
            quick_terminal,
        }
    }

    /// 从 `state.json` 读取上次保存的会话；不存在或解析失败时返回默认值。
    pub(crate) fn load() -> Self {
        let Some(path) = state_path() else {
            return Self::default();
        };
        let Ok(text) = std::fs::read_to_string(&path) else {
            return Self::default();
        };
        let state = Self::parse_str(&text);
        remember_state_snapshot(path, state.clone());
        state
    }

    /// 返回仅剩下拉终端时用于保留普通窗口字段的权威状态：优先用进程内最近一次 `load` 或 `save`
    /// 的提交快照（`save` 是异步写盘，磁盘可能仍是旧内容），仅在没有缓存时才同步读盘一次。
    pub(crate) fn latest_loaded_or_saved() -> Self {
        if let Some(path) = state_path()
            && let Some(state) = cached_state_for(&path)
        {
            return state;
        }
        Self::load()
    }

    /// 序列化为 `state.json` 文本。
    pub(crate) fn to_json_string(&self) -> String {
        let mut out = String::from("{\n");
        if let Some(ver) = self.last_version.as_deref().filter(|s| !s.is_empty()) {
            out.push_str(&format!("  \"lastVersion\": {},\n", json_string(ver)));
        }
        if self.last_update_check_secs > 0 {
            out.push_str(&format!(
                "  \"lastUpdateCheck\": {},\n",
                self.last_update_check_secs
            ));
        }
        if self.agent_setup_prompted {
            out.push_str("  \"agentSetupPrompted\": true,\n");
        }
        if let Some(target) = self
            .last_inline_agent
            .as_ref()
            .and_then(inline_agent_target_str)
        {
            out.push_str(&format!("  \"lastInlineAgent\": {},\n", json_string(target)));
        }
        write_string_list_json(&mut out, "searchHistory", &self.search_history, MAX_SEARCH_HISTORY);
        write_string_list_json(&mut out, "recentRemotes", &self.recent_remotes, MAX_RECENT_REMOTES);
        write_string_list_json(
            &mut out,
            "recentSshTargets",
            &self.recent_ssh_targets,
            MAX_RECENT_REMOTES,
        );
        write_string_list_json(
            &mut out,
            "recentLocalDirs",
            &self.recent_local_dirs,
            MAX_RECENT_DIRS,
        );
        if let Some(view) = &self.settings_view
            && !view.page.is_empty()
        {
            let scroll = if view.scroll.is_finite() {
                view.scroll.max(0.0)
            } else {
                0.0
            };
            let nav_scroll = if view.nav_scroll.is_finite() {
                view.nav_scroll.max(0.0)
            } else {
                0.0
            };
            out.push_str(&format!(
                "  \"settingsView\": {{ \"page\": {}, \"scroll\": {scroll:.2}, \"navScroll\": {nav_scroll:.2} }},\n",
                json_string(&view.page)
            ));
        }
        let focused = self.focused.min(self.windows.len().saturating_sub(1));
        out.push_str(&format!("  \"focused\": {focused},\n"));
        out.push_str("  \"windows\": [\n");
        for (wi, win) in self.windows.iter().enumerate() {
            let comma = if wi + 1 < self.windows.len() { "," } else { "" };
            write_saved_window_json(&mut out, win, "    ", comma);
        }
        if let Some(quick) = &self.quick_terminal {
            out.push_str("  ],\n");
            out.push_str("  \"quickTerminal\": ");
            write_saved_window_json(&mut out, quick, "  ", "");
            out.push_str("}\n");
        } else {
            out.push_str("  ]\n}\n");
        }
        out
    }

    /// 收集当前状态中仍被引用的全部终端输出文件名（用于后台清理孤立文件）。
    pub(crate) fn output_names(&self) -> HashSet<String> {
        self.windows
            .iter()
            .chain(self.quick_terminal.iter())
            .flat_map(|w| &w.tabs)
            .flat_map(|t| &t.panes)
            .filter_map(|p| p.output.as_deref())
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .collect()
    }

    /// 清除全部窗格记录的输出文件名（上次正常退出时调用，避免回放上次命令输出）。
    pub(crate) fn clear_outputs(&mut self) {
        for win in self.windows.iter_mut().chain(self.quick_terminal.iter_mut()) {
            for tab in &mut win.tabs {
                for pane in &mut tab.panes {
                    pane.output = None;
                }
            }
        }
    }

    /// 将当前会话状态提交给单写者线程写入 `state.json`。
    ///
    /// 是否真的需要写盘由写者线程读取磁盘当前内容后判断（内容相同才跳过），而不是在提交时
    /// 以一次未必成功的异步写入更新去重缓存：这样写入失败后下一次相同保存仍会重试，外部改动/
    /// 删除过 `state.json` 也会被覆盖修正。相邻的多次提交由进程内 pending 快照按“最新覆盖”合并。
    pub(crate) fn save(&self) {
        let Some(path) = state_path() else {
            return;
        };
        let out = self.to_json_string();
        // 先记录“已提交”快照：后台写队列尚未落盘时，quick-only 保存也必须读到这一份，
        // 而不是同步重读 state.json 拿到旧内容。
        remember_state_snapshot(path.clone(), self.clone());
        queue_state_write(path, out);
    }
}

/// 待写 `state.json` 的合并队列（只保留最新提交快照，由单写者线程串行落盘）。
struct StateWriteQueue {
    pending: Option<(PathBuf, String)>,
    scheduled: bool,
}

static STATE_WRITE_QUEUE: OnceLock<Mutex<StateWriteQueue>> = OnceLock::new();

fn state_write_queue() -> &'static Mutex<StateWriteQueue> {
    STATE_WRITE_QUEUE.get_or_init(|| {
        Mutex::new(StateWriteQueue {
            pending: None,
            scheduled: false,
        })
    })
}

/// 提交一份新的 `state.json` 文本：覆盖尚未写入的旧 pending（最新快照胜出），必要时投递单写者任务。
fn queue_state_write(path: PathBuf, out: String) {
    let enqueue = {
        let mut queue = state_write_queue().lock().unwrap_or_else(|e| e.into_inner());
        queue.pending = Some((path, out));
        if queue.scheduled {
            false
        } else {
            queue.scheduled = true;
            true
        }
    };
    if enqueue {
        crate::paths::enqueue_write_task(drain_state_writes);
    }
}

/// 写者线程任务：把 pending 的最新快照与磁盘当前内容比较后原子写入；失败不记录“已保存”，
/// 后续相同快照仍会重新尝试。
fn drain_state_writes() {
    loop {
        let pending = { state_write_queue().lock().unwrap_or_else(|e| e.into_inner()).pending.take() };
        let Some((path, out)) = pending else {
            let mut queue = state_write_queue().lock().unwrap_or_else(|e| e.into_inner());
            if queue.pending.is_none() {
                queue.scheduled = false;
                break;
            }
            continue;
        };
        if let Err(err) = write_state_if_changed(&path, &out) {
            eprintln!("tinc: failed to persist session state: {err}");
        }
    }
}

/// 仅当磁盘上的 `state.json` 与待写内容不同时才写（读取/比较发生在单写者线程，不阻塞 UI）。
fn write_state_if_changed(path: &std::path::Path, out: &str) -> std::io::Result<()> {
    if let Ok(existing) = std::fs::read_to_string(path)
        && existing == out
    {
        return Ok(());
    }
    // `state.json` 保存显式启动命令与 SSH 会话参数，按私有文件（0600）原子写入。
    crate::paths::write_atomic(path, out, true)
}

/// 进程内最近一次读取/提交的权威 `TincState`（按路径缓存）。
static LAST_STATE: OnceLock<Mutex<Option<(PathBuf, TincState)>>> = OnceLock::new();

fn last_state_cache() -> &'static Mutex<Option<(PathBuf, TincState)>> {
    LAST_STATE.get_or_init(|| Mutex::new(None))
}

/// 记住一份权威 `TincState` 快照（由 `TincState::load` / `TincState::save` 调用）。
pub(crate) fn remember_state_snapshot(path: PathBuf, state: TincState) {
    *last_state_cache().lock().unwrap_or_else(|e| e.into_inner()) = Some((path, state));
}

/// 返回内存中针对 `path` 的最近权威快照（若有）。
pub(crate) fn cached_state_for(path: &std::path::Path) -> Option<TincState> {
    last_state_cache()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .filter(|(cached_path, _)| cached_path.as_path() == path)
        .map(|(_, state)| state.clone())
}

fn parse_saved_window(obj: &BTreeMap<String, Json>) -> SavedWindow {
    let window = parse_window_frame(obj);
    let active = obj
        .get("active")
        .and_then(Json::as_number)
        .map_or(0, |n| n.max(0.0) as usize);
    let agent_sidebar_open = obj
        .get("agentSidebarOpen")
        .and_then(Json::as_bool)
        .unwrap_or(false);
    let agent_sidebar_width = obj
        .get("agentSidebarWidth")
        .and_then(Json::as_number)
        .map(|w| w as f32)
        .filter(|&w| (crate::theme::MIN_PANEL_WIDTH..=1200.0).contains(&w));
    let mut tabs = Vec::new();
    if let Some(arr) = obj.get("tabs").and_then(Json::as_array) {
        for item in arr {
            let Some(tab_obj) = item.as_object() else {
                continue;
            };
            let name = tab_obj
                .get("name")
                .and_then(Json::as_str)
                .unwrap_or("")
                .to_owned();
            let pinned = tab_obj
                .get("pinned")
                .and_then(Json::as_bool)
                .unwrap_or(false);
            let broadcast = tab_obj
                .get("broadcast")
                .and_then(Json::as_bool)
                .unwrap_or(false);
            let zoomed = tab_obj
                .get("zoomed")
                .and_then(Json::as_number)
                .and_then(|n| (n >= 0.0).then_some(n as usize));
            let pane_at = tab_obj
                .get("paneAt")
                .and_then(Json::as_number)
                .map_or(0, |n| n.max(0.0) as usize);
            let mut panes = Vec::new();
            if let Some(pane_arr) = tab_obj.get("panes").and_then(Json::as_array) {
                for p in pane_arr {
                    let Some(p_obj) = p.as_object() else {
                        continue;
                    };
                    let cwd = p_obj
                        .get("cwd")
                        .and_then(Json::as_str)
                        .unwrap_or("")
                        .to_owned();
                    let share = p_obj
                        .get("share")
                        .and_then(Json::as_number)
                        .map_or(1.0, |s| (s as f32).clamp(0.1, 100.0));
                    let daemon_session = p_obj
                        .get("daemonSession")
                        .and_then(Json::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned);
                    let daemon_socket = p_obj
                        .get("daemonSocket")
                        .and_then(Json::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned);
                    let output = p_obj
                        .get("output")
                        .and_then(Json::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned);
                    let locked = p_obj
                        .get("locked")
                        .and_then(Json::as_bool)
                        .unwrap_or(false);
                    let tag = p_obj
                        .get("tag")
                        .and_then(Json::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned);
                    let shell = p_obj
                        .get("shell")
                        .and_then(Json::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned);
                    let remote_target = p_obj
                        .get("remoteTarget")
                        .and_then(Json::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned);
                    let ssh = parse_saved_ssh_session(p_obj.get("ssh"));
                    panes.push(SavedPane {
                        cwd,
                        share,
                        daemon_session,
                        daemon_socket,
                        output,
                        locked,
                        tag,
                        shell,
                        remote_target,
                        ssh,
                    });
                }
            }
            let layout = tab_obj
                .get("layout")
                .and_then(crate::app::layout::SavedLayout::from_json);
            if !panes.is_empty() {
                let zoomed = zoomed.filter(|&z| z < panes.len());
                tabs.push(SavedTab {
                    name,
                    pinned,
                    broadcast,
                    zoomed,
                    pane_at: pane_at.min(panes.len().saturating_sub(1)),
                    panes,
                    layout,
                });
            }
        }
    }
    SavedWindow {
        window,
        active: active.min(tabs.len().saturating_sub(1)),
        agent_sidebar_open,
        agent_sidebar_width,
        tabs,
    }
}

/// 解析持久化的 SSH 会话元数据；字段缺失或非法时丢弃（保持旧版 `state.json` 兼容）。
fn parse_saved_ssh_session(val: Option<&Json>) -> Option<SavedSshSession> {
    let obj = val?.as_object()?;
    let display_host = obj
        .get("displayHost")
        .and_then(Json::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())?
        .to_owned();
    let ssh_args = obj
        .get("sshArgs")
        .and_then(Json::as_array)
        .map(|args| {
            args.iter()
                .filter_map(Json::as_str)
                .map(str::to_owned)
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    let control_path = obj
        .get("controlPath")
        .and_then(Json::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    Some(SavedSshSession {
        ssh_args,
        display_host,
        control_path,
    })
}

fn parse_window_frame(obj: &BTreeMap<String, Json>) -> Option<WindowFrame> {
    if let Some(win) = obj.get("window").and_then(Json::as_object) {
        let width = win
            .get("width")
            .and_then(Json::as_number)
            .filter(|&w| (MIN_WIDTH..=8000.0).contains(&w))?;
        let height = win
            .get("height")
            .and_then(Json::as_number)
            .filter(|&h| (MIN_HEIGHT..=6000.0).contains(&h))?;
        let position = win
            .get("x")
            .and_then(Json::as_number)
            .zip(win.get("y").and_then(Json::as_number));
        let scale = win
            .get("scale")
            .and_then(Json::as_number)
            .filter(|&s| (0.25..=8.0).contains(&s))
            .unwrap_or(1.0);
        let maximized = win
            .get("maximized")
            .and_then(Json::as_bool)
            .unwrap_or(false);
        let fullscreen = win
            .get("fullscreen")
            .and_then(Json::as_bool)
            .unwrap_or(false);
        return Some(WindowFrame {
            position,
            width,
            height,
            scale,
            maximized,
            fullscreen,
        });
    }
    // 兼容旧版顶层 width/height 字段。
    let width = obj
        .get("width")
        .and_then(Json::as_number)
        .filter(|&w| (MIN_WIDTH..=8000.0).contains(&w))?;
    let height = obj
        .get("height")
        .and_then(Json::as_number)
        .filter(|&h| (MIN_HEIGHT..=6000.0).contains(&h))?;
    Some(WindowFrame {
        position: None,
        width,
        height,
        scale: 1.0,
        maximized: false,
        fullscreen: false,
    })
}

/// 将单个 `SavedWindow` 序列化为缩进 JSON 对象并追加到 `out`。
fn write_saved_window_json(out: &mut String, win: &SavedWindow, indent: &str, trailing: &str) {
    let i1 = format!("{indent}  ");
    let i2 = format!("{indent}    ");
    let i3 = format!("{indent}      ");
    let i4 = format!("{indent}        ");
    out.push_str(&format!("{indent}{{\n"));
    if let Some(frame) = win.window {
        out.push_str(&format!("{i1}\"window\": {{\n"));
        if let Some((x, y)) = frame.position {
            out.push_str(&format!("{i2}\"x\": {:.0},\n", x));
            out.push_str(&format!("{i2}\"y\": {:.0},\n", y));
        }
        out.push_str(&format!(
            "{i2}\"width\": {:.0},\n",
            frame.width.max(MIN_WIDTH)
        ));
        out.push_str(&format!(
            "{i2}\"height\": {:.0},\n",
            frame.height.max(MIN_HEIGHT)
        ));
        out.push_str(&format!("{i2}\"scale\": {:.3},\n", frame.scale.max(0.25)));
        out.push_str(&format!("{i2}\"maximized\": {},\n", frame.maximized));
        out.push_str(&format!("{i2}\"fullscreen\": {}\n", frame.fullscreen));
        out.push_str(&format!("{i1}}},\n"));
    }
    out.push_str(&format!("{i1}\"active\": {},\n", win.active));
    if win.agent_sidebar_open {
        out.push_str(&format!("{i1}\"agentSidebarOpen\": true,\n"));
    }
    if let Some(w) = win.agent_sidebar_width {
        out.push_str(&format!("{i1}\"agentSidebarWidth\": {:.0},\n", w));
    }
    out.push_str(&format!("{i1}\"tabs\": [\n"));
    for (ti, tab) in win.tabs.iter().enumerate() {
        out.push_str(&format!("{i2}{{\n"));
        out.push_str(&format!("{i3}\"name\": {},\n", json_string(&tab.name)));
        if tab.pinned {
            out.push_str(&format!("{i3}\"pinned\": true,\n"));
        }
        if tab.broadcast {
            out.push_str(&format!("{i3}\"broadcast\": true,\n"));
        }
        if let Some(zoomed) = tab.zoomed {
            out.push_str(&format!("{i3}\"zoomed\": {zoomed},\n"));
        }
        out.push_str(&format!("{i3}\"paneAt\": {},\n", tab.pane_at));
        if let Some(layout) = &tab.layout {
            out.push_str(&format!("{i3}\"layout\": {},\n", layout.to_json()));
        }
        out.push_str(&format!("{i3}\"panes\": [\n"));
        for (pi, pane) in tab.panes.iter().enumerate() {
            let comma = if pi + 1 < tab.panes.len() { "," } else { "" };
            let mut extra = String::new();
            if let Some(sid) = pane.daemon_session.as_deref().filter(|s| !s.is_empty()) {
                extra.push_str(&format!(", \"daemonSession\": {}", json_string(sid)));
            }
            if let Some(sock) = pane.daemon_socket.as_deref().filter(|s| !s.is_empty()) {
                extra.push_str(&format!(", \"daemonSocket\": {}", json_string(sock)));
            }
            if let Some(output) = pane.output.as_deref().filter(|s| !s.is_empty()) {
                extra.push_str(&format!(", \"output\": {}", json_string(output)));
            }
            if pane.locked {
                extra.push_str(", \"locked\": true");
            }
            if let Some(tag) = pane.tag.as_deref().filter(|s| !s.is_empty()) {
                extra.push_str(&format!(", \"tag\": {}", json_string(tag)));
            }
            if let Some(shell) = pane.shell.as_deref().filter(|s| !s.is_empty()) {
                extra.push_str(&format!(", \"shell\": {}", json_string(shell)));
            }
            if let Some(target) = pane.remote_target.as_deref().filter(|s| !s.is_empty()) {
                extra.push_str(&format!(", \"remoteTarget\": {}", json_string(target)));
            }
            if let Some(ssh) = &pane.ssh {
                let mut args = String::new();
                for (i, arg) in ssh.ssh_args.iter().enumerate() {
                    if i > 0 {
                        args.push_str(", ");
                    }
                    args.push_str(&json_string(arg));
                }
                extra.push_str(&format!(
                    ", \"ssh\": {{ \"sshArgs\": [{}], \"displayHost\": {}",
                    args,
                    json_string(&ssh.display_host)
                ));
                if let Some(cp) = ssh.control_path.as_deref().filter(|s| !s.is_empty()) {
                    extra.push_str(&format!(", \"controlPath\": {}", json_string(cp)));
                }
                extra.push_str(" }");
            }
            out.push_str(&format!(
                "{i4}{{ \"cwd\": {}, \"share\": {:.3}{extra} }}{comma}\n",
                json_string(&pane.cwd),
                pane.share
            ));
        }
        out.push_str(&format!("{i3}]\n"));
        let comma = if ti + 1 < win.tabs.len() { "," } else { "" };
        out.push_str(&format!("{i2}}}{comma}\n"));
    }
    out.push_str(&format!("{i1}]\n"));
    out.push_str(&format!("{indent}}}{trailing}\n"));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn multi_window_and_pinned_tab_roundtrip() {
        let state = TincState {
            last_version: Some("0.1.0".to_owned()),
            search_history: vec!["error".to_owned(), "panic".to_owned()],
            recent_remotes: vec!["prod-api".to_owned(), "staging".to_owned()],
            recent_ssh_targets: vec!["deploy@10.0.0.8".to_owned()],
            recent_local_dirs: vec!["/Users/test/代码".to_owned(), "/tmp".to_owned()],
            last_update_check_secs: 1_798_363_809,
            agent_setup_prompted: true,
            last_inline_agent: Some(crate::app::inline_agent::InlineAgentTarget::Custom(
                "rpi".to_owned(),
            )),
            settings_view: Some(SettingsView {
                page: "agent".to_owned(),
                scroll: 142.5,
                nav_scroll: 0.0,
            }),
            focused: 1,
            quick_terminal: None,
            windows: vec![
                SavedWindow {
                    window: Some(WindowFrame {
                        position: Some((100.0, 200.0)),
                        width: 1100.0,
                        height: 760.0,
                        scale: 2.0,
                        maximized: false,
                        fullscreen: true,
                    }),
                    active: 0,
                    agent_sidebar_open: true,
                    agent_sidebar_width: Some(310.0),
                    tabs: vec![SavedTab {
                        name: "prod".to_owned(),
                        pinned: true,
                        broadcast: true,
                        zoomed: Some(1),
                        pane_at: 0,
                        layout: None,
                        panes: vec![
                            SavedPane {
                                cwd: "/tmp".to_owned(),
                                share: 1.0,
                                daemon_session: Some("s-100-1".to_owned()),
                                daemon_socket: Some("/tmp/tinc-pty-501/daemon-v1-100.sock".to_owned()),
                                output: Some("abc-1-0".to_owned()),
                                locked: true,
                                tag: Some("claude-main".to_owned()),
                                shell: None,
                                remote_target: None,
                                ssh: None,
                            },
                            SavedPane {
                                cwd: "/var".to_owned(),
                                share: 1.0,
                                daemon_session: None,
                                daemon_socket: None,
                                output: None,
                                locked: false,
                                tag: None,
                                shell: None,
                                remote_target: None,
                                ssh: None,
                            },
                        ],
                    }],
                },
                SavedWindow {
                    window: None,
                    active: 0,
                    agent_sidebar_open: false,
                    agent_sidebar_width: None,
                    tabs: vec![SavedTab {
                        name: String::new(),
                        pinned: false,
                        broadcast: false,
                        zoomed: None,
                        pane_at: 0,
                        layout: None,
                        panes: vec![SavedPane {
                            cwd: "/Users".to_owned(),
                            share: 1.0,
                            daemon_session: None,
                            daemon_socket: None,
                            output: None,
                            locked: false,
                            tag: None,
                            shell: None,
                            remote_target: None,
                            ssh: None,
                        }],
                    }],
                },
            ],
        };
        let parsed = TincState::parse_str(&state.to_json_string());
        assert_eq!(parsed.last_version.as_deref(), Some("0.1.0"));
        assert_eq!(parsed.search_history, vec!["error", "panic"]);
        assert_eq!(parsed.recent_remotes, vec!["prod-api", "staging"]);
        assert_eq!(parsed.recent_ssh_targets, vec!["deploy@10.0.0.8"]);
        assert_eq!(parsed.recent_local_dirs, vec!["/Users/test/代码", "/tmp"]);
        assert_eq!(parsed.windows[0].window.unwrap().fullscreen, true);
        assert_eq!(parsed.last_update_check_secs, 1_798_363_809);
        assert!(parsed.agent_setup_prompted);
        assert_eq!(
            parsed.last_inline_agent,
            Some(crate::app::inline_agent::InlineAgentTarget::Custom(
                "rpi".to_owned(),
            ))
        );
        assert_eq!(parsed.settings_view, state.settings_view);
        assert_eq!(parsed.focused, 1);
        assert_eq!(parsed.windows.len(), 2);
        assert!(parsed.windows[0].agent_sidebar_open);
        assert_eq!(parsed.windows[0].agent_sidebar_width, Some(310.0));
        assert!(!parsed.windows[1].agent_sidebar_open);
        assert_eq!(parsed.windows[1].agent_sidebar_width, None);
        assert!(parsed.windows[0].tabs[0].pinned);
        assert!(parsed.windows[0].tabs[0].broadcast);
        assert_eq!(parsed.windows[0].tabs[0].zoomed, Some(1));
        assert!(parsed.windows[0].tabs[0].panes[0].locked);
        assert_eq!(parsed.windows[0].tabs[0].panes[0].tag.as_deref(), Some("claude-main"));
        assert_eq!(
            parsed.windows[0].tabs[0].panes[0].daemon_session.as_deref(),
            Some("s-100-1")
        );
        assert_eq!(
            parsed.windows[0].tabs[0].panes[0].daemon_socket.as_deref(),
            Some("/tmp/tinc-pty-501/daemon-v1-100.sock")
        );
        assert!(!parsed.windows[1].tabs[0].pinned);
        assert!(!parsed.windows[1].tabs[0].broadcast);
        assert_eq!(parsed.windows[1].tabs[0].zoomed, None);
        assert_eq!(parsed.windows[0].tabs[0].name, "prod");
        assert_eq!(parsed.windows[0].tabs[0].panes[0].output.as_deref(), Some("abc-1-0"));
        assert_eq!(parsed.windows[1].tabs[0].panes[0].output, None);
        assert_eq!(parsed.output_names().len(), 1);
        assert!(parsed.output_names().contains("abc-1-0"));
    }

    #[test]
    fn legacy_single_window_state_remains_compatible() {
        let legacy = r#"{
            "lastVersion": "0.1.0",
            "window": { "width": 900, "height": 600, "scale": 2.0, "maximized": false },
            "active": 0,
            "tabs": [{ "name": "dev", "paneAt": 0, "panes": [{ "cwd": "/tmp", "share": 1.0 }] }]
        }"#;
        let parsed = TincState::parse_str(legacy);
        assert_eq!(parsed.windows.len(), 1);
        assert_eq!(parsed.focused, 0);
        assert_eq!(parsed.windows[0].tabs[0].name, "dev");
        assert!(!parsed.windows[0].tabs[0].pinned);
        assert!(parsed.windows[0].tabs[0].panes[0].daemon_session.is_none());
        assert!(parsed.windows[0].tabs[0].panes[0].daemon_socket.is_none());
        assert!(parsed.windows[0].tabs[0].panes[0].shell.is_none());
        assert!(parsed.windows[0].tabs[0].panes[0].remote_target.is_none());
        assert!(parsed.windows[0].tabs[0].panes[0].ssh.is_none());
        assert!(!parsed.windows[0].window.unwrap().fullscreen);
        assert!(parsed.search_history.is_empty());
    }

    #[test]
    fn pane_shell_remote_target_and_ssh_metadata_roundtrip() {
        let state = TincState {
            focused: 0,
            windows: vec![SavedWindow {
                active: 0,
                tabs: vec![SavedTab {
                    name: "prod".to_owned(),
                    pinned: false,
                    broadcast: false,
                    zoomed: None,
                    pane_at: 0,
                    layout: None,
                    panes: vec![SavedPane {
                        cwd: "/srv/app".to_owned(),
                        share: 1.0,
                        daemon_session: None,
                        daemon_socket: None,
                        output: None,
                        locked: false,
                        tag: None,
                        shell: Some("ssh -p 2222 deploy@prod".to_owned()),
                        remote_target: Some("deploy@prod".to_owned()),
                        ssh: Some(SavedSshSession {
                            ssh_args: vec![
                                "-p".to_owned(),
                                "2222".to_owned(),
                                "--".to_owned(),
                                "deploy@prod".to_owned(),
                            ],
                            display_host: "prod".to_owned(),
                            control_path: Some("/tmp/tinc-ssh-501/%C".to_owned()),
                        }),
                    }],
                }],
                ..SavedWindow::default()
            }],
            ..TincState::default()
        };
        let json = state.to_json_string();
        assert!(json.contains("\"shell\": \"ssh -p 2222 deploy@prod\""));
        assert!(json.contains("\"remoteTarget\": \"deploy@prod\""));
        let parsed = TincState::parse_str(&json);
        let pane = &parsed.windows[0].tabs[0].panes[0];
        assert_eq!(pane.shell.as_deref(), Some("ssh -p 2222 deploy@prod"));
        assert_eq!(pane.remote_target.as_deref(), Some("deploy@prod"));
        let ssh = pane.ssh.as_ref().expect("ssh metadata should roundtrip");
        assert_eq!(
            ssh.ssh_args,
            vec!["-p", "2222", "--", "deploy@prod"]
                .into_iter()
                .map(str::to_owned)
                .collect::<Vec<_>>()
        );
        assert_eq!(ssh.display_host, "prod");
        assert_eq!(ssh.control_path.as_deref(), Some("/tmp/tinc-ssh-501/%C"));

        // 缺失 ssh 必需字段或字段类型错误时静默丢弃，不影响其余持久化信息。
        let broken = r#"{ "windows": [{ "active": 0, "tabs": [{ "name": "x", "paneAt": 0, "panes": [{ "cwd": "/tmp", "share": 1.0, "shell": 42, "remoteTarget": "", "ssh": { "sshArgs": ["host"] } }] }] }] }"#;
        let parsed = TincState::parse_str(broken);
        let pane = &parsed.windows[0].tabs[0].panes[0];
        assert!(pane.shell.is_none());
        assert!(pane.remote_target.is_none());
        assert!(pane.ssh.is_none());
    }

    #[test]
    fn search_history_dedupes_and_caps() {
        let mut h = Vec::new();
        assert!(!remember_search_in(&mut h, ""));
        assert!(remember_search_in(&mut h, "warn"));
        assert!(remember_search_in(&mut h, "error"));
        assert!(!remember_search_in(&mut h, "error"));
        assert!(remember_search_in(&mut h, "warn"));
        assert_eq!(h, vec!["warn", "error"]);
        for i in 0..40 {
            remember_search_in(&mut h, &format!("q{i}"));
        }
        assert_eq!(h.len(), MAX_SEARCH_HISTORY);
        assert_eq!(h[0], "q39");
    }

    #[test]
    fn order_with_recents_pins_recent_and_sorts_rest_alphabetically() {
        let mut hosts = vec![
            "zeta".to_owned(),
            "Beta".to_owned(),
            "alpha".to_owned(),
            "prod-2".to_owned(),
            "prod-1".to_owned(),
        ];
        let recents = vec!["prod-2".to_owned(), "zeta".to_owned(), "missing".to_owned()];
        let pinned = order_with_recents(&mut hosts, String::as_str, &recents);
        assert_eq!(pinned, 2);
        assert_eq!(hosts, vec!["prod-2", "zeta", "alpha", "Beta", "prod-1"]);
    }

    #[test]
    fn quick_terminal_roundtrip_and_omission() {
        let without = TincState::default();
        assert!(!without.to_json_string().contains("\"quickTerminal\""));

        let state = TincState {
            last_version: Some("0.1.0".to_owned()),
            search_history: Vec::new(),
            recent_remotes: Vec::new(),
            recent_ssh_targets: Vec::new(),
            recent_local_dirs: Vec::new(),
            last_update_check_secs: 0,
            agent_setup_prompted: false,
            last_inline_agent: None,
            settings_view: None,
            focused: 0,
            windows: vec![SavedWindow {
                window: None,
                active: 0,
                agent_sidebar_open: false,
                agent_sidebar_width: None,
                tabs: vec![SavedTab {
                    name: "main".to_owned(),
                    pinned: false,
                    broadcast: false,
                    zoomed: None,
                    pane_at: 0,
                    layout: None,
                    panes: vec![SavedPane {
                        cwd: "/tmp".to_owned(),
                        share: 1.0,
                        daemon_session: None,
                        daemon_socket: None,
                        output: None,
                        locked: false,
                        tag: None,
                        shell: None,
                        remote_target: None,
                        ssh: None,
                    }],
                }],
            }],
            quick_terminal: Some(SavedWindow {
                window: None,
                active: 1,
                agent_sidebar_open: false,
                agent_sidebar_width: None,
                tabs: vec![
                    SavedTab {
                        name: "qt-1".to_owned(),
                        pinned: false,
                        broadcast: false,
                        zoomed: None,
                        pane_at: 0,
                        layout: None,
                        panes: vec![SavedPane {
                            cwd: "/Users".to_owned(),
                            share: 1.0,
                            daemon_session: None,
                            daemon_socket: None,
                            output: Some("qt-out".to_owned()),
                            locked: false,
                            tag: None,
                            shell: None,
                            remote_target: None,
                            ssh: None,
                        }],
                    },
                    SavedTab {
                        name: "qt-2".to_owned(),
                        pinned: false,
                        broadcast: false,
                        zoomed: None,
                        pane_at: 0,
                        layout: None,
                        panes: vec![SavedPane {
                            cwd: "/var".to_owned(),
                            share: 1.0,
                            daemon_session: None,
                            daemon_socket: None,
                            output: None,
                            locked: false,
                            tag: None,
                            shell: None,
                            remote_target: None,
                            ssh: None,
                        }],
                    },
                ],
            }),
        };
        let json = state.to_json_string();
        assert!(json.contains("\"quickTerminal\""));
        let parsed = TincState::parse_str(&json);
        let qt = parsed
            .quick_terminal
            .as_ref()
            .expect("quick_terminal should roundtrip");
        assert_eq!(qt.active, 1);
        assert_eq!(qt.tabs.len(), 2);
        assert_eq!(qt.tabs[0].name, "qt-1");
        assert_eq!(qt.tabs[0].panes[0].cwd, "/Users");
        assert_eq!(qt.tabs[1].name, "qt-2");
        assert!(parsed.output_names().contains("qt-out"));
    }

    #[test]
    fn merge_shared_ui_state_keeps_concurrent_mru_additions() {
        let base = SharedUiState::default();
        let source = SharedUiState {
            search_history: vec!["source-query".to_owned()],
            recent_remotes: vec!["source-host".to_owned()],
            recent_ssh_targets: vec!["deploy@source".to_owned()],
            recent_local_dirs: vec!["/source/dir".to_owned()],
            last_update_check_secs: 100,
            agent_setup_prompted: true,
            last_inline_agent: Some(crate::app::inline_agent::InlineAgentTarget::Custom(
                "rpi".to_owned(),
            )),
        };
        let target = SharedUiState {
            search_history: vec!["target-query".to_owned()],
            recent_remotes: vec!["target-host".to_owned()],
            recent_ssh_targets: vec!["deploy@target".to_owned()],
            recent_local_dirs: vec!["/target/dir".to_owned()],
            last_update_check_secs: 250,
            agent_setup_prompted: false,
            last_inline_agent: Some(crate::app::inline_agent::InlineAgentTarget::Builtin(
                crate::agent::AgentKind::Claude,
            )),
        };
        let merged = merge_shared_ui_state(&base, &source, &target);
        assert_eq!(merged.search_history, vec!["source-query", "target-query"]);
        assert_eq!(merged.recent_remotes, vec!["source-host", "target-host"]);
        assert_eq!(
            merged.recent_ssh_targets,
            vec!["deploy@source", "deploy@target"]
        );
        assert_eq!(
            merged.recent_local_dirs,
            vec!["/source/dir", "/target/dir"]
        );
        assert_eq!(merged.last_update_check_secs, 250);
        assert!(merged.agent_setup_prompted);
        assert_eq!(
            merged.last_inline_agent,
            Some(crate::app::inline_agent::InlineAgentTarget::Custom(
                "rpi".to_owned(),
            ))
        );

        let builtin_json = TincState {
            last_inline_agent: Some(crate::app::inline_agent::InlineAgentTarget::Builtin(
                crate::agent::AgentKind::Agy,
            )),
            ..Default::default()
        }
        .to_json_string();
        assert!(builtin_json.contains("\"lastInlineAgent\": \"agy\""));
        assert_eq!(
            TincState::parse_str(&builtin_json).last_inline_agent,
            Some(crate::app::inline_agent::InlineAgentTarget::Builtin(
                crate::agent::AgentKind::Agy,
            ))
        );
    }

    #[test]
    fn merge_shared_ui_state_propagates_clear_without_dropping_target_additions() {
        let base = SharedUiState {
            search_history: vec!["old-a".to_owned(), "old-b".to_owned()],
            ..SharedUiState::default()
        };
        let source = SharedUiState::default();
        let target = SharedUiState {
            search_history: vec!["new-target".to_owned(), "old-a".to_owned(), "old-b".to_owned()],
            ..SharedUiState::default()
        };
        let merged = merge_shared_ui_state(&base, &source, &target);
        assert_eq!(merged.search_history, vec!["new-target"]);
    }

    #[test]
    fn merge_shared_ui_state_brings_moved_source_entry_to_front() {
        let base = SharedUiState {
            search_history: vec!["a".to_owned(), "b".to_owned()],
            ..SharedUiState::default()
        };
        let source = SharedUiState {
            search_history: vec!["b".to_owned(), "a".to_owned()],
            ..SharedUiState::default()
        };
        let target = SharedUiState {
            search_history: vec!["c".to_owned(), "a".to_owned(), "b".to_owned()],
            ..SharedUiState::default()
        };
        let merged = merge_shared_ui_state(&base, &source, &target);
        assert_eq!(merged.search_history, vec!["b", "c", "a"]);
    }

    #[test]
    fn authoritative_snapshot_cache_wins_over_stale_disk_state() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.json");
        let stale = TincState {
            search_history: vec!["stale".to_owned()],
            ..Default::default()
        };
        std::fs::write(&path, stale.to_json_string()).unwrap();

        let submitted = TincState {
            search_history: vec!["submitted".to_owned()],
            ..Default::default()
        };
        remember_state_snapshot(path.clone(), submitted.clone());

        assert_eq!(
            cached_state_for(&path).map(|state| state.to_json_string()),
            Some(submitted.to_json_string()),
            "quick-only save must see the last submitted snapshot, not stale disk"
        );
        let on_disk = TincState::parse_str(&std::fs::read_to_string(&path).unwrap());
        assert_eq!(on_disk.search_history, vec!["stale"]);
        assert!(cached_state_for(std::path::Path::new("/other/state.json")).is_none());
    }

    #[test]
    fn state_save_dedupes_by_disk_content_and_retries_after_failure() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.json");
        let first = "{\"version\": 1}\n";
        let latest = "{\"version\": 2}\n";

        // 连续提交只保留最新快照（pending 合并）。
        queue_state_write(path.clone(), first.to_owned());
        queue_state_write(path.clone(), latest.to_owned());
        crate::paths::flush_async_writes();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), latest);

        // 外部改动 state.json 后，相同的后续快照仍应覆盖它，不能被“上次已写过”的缓存跳过。
        std::fs::write(&path, "{}\n").unwrap();
        queue_state_write(path.clone(), latest.to_owned());
        crate::paths::flush_async_writes();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), latest);

        // 写盘失败的快照不能被记为“已保存”：修复路径后相同的后续保存必须重新尝试并成功。
        let blocker = dir.path().join("blocked");
        std::fs::write(&blocker, "not a directory").unwrap();
        let blocked_path = blocker.join("state.json");
        queue_state_write(blocked_path.clone(), first.to_owned());
        crate::paths::flush_async_writes();
        assert!(!blocked_path.exists());
        std::fs::remove_file(&blocker).unwrap();
        std::fs::create_dir(&blocker).unwrap();
        queue_state_write(blocked_path.clone(), first.to_owned());
        crate::paths::flush_async_writes();
        assert_eq!(std::fs::read_to_string(&blocked_path).unwrap(), first);
    }
}
