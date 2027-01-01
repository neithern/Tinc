//! 终端行首 `?` / `？` 无交互 Agent 快捷指令状态机、触发守卫与历史管理。

use winc_pty::protocol::Modes;

use super::{Focus, TincApp};
use crate::agent::{
    AgentKind, extra_args_has_session_flag, first_agent_in_mask, resolve_headless_command,
};
use crate::app::terminal::TermTab;
use crate::field::TextField;

/// 行内 `?` 指令历史最大保留条数。
pub(crate) const INLINE_AGENT_HISTORY_LIMIT: usize = 20;
/// OSC 133 失败命令上下文最多保留的尾部行数。
const FAILED_CTX_MAX_LINES: usize = 20;
/// OSC 133 失败命令输出尾部的最大字节数（~1.5 KiB，防止长日志撑爆单次命令行）。
const FAILED_CTX_MAX_BYTES: usize = 1536;

/// 行内 `?` 快捷指令的目标 Agent：内置 `AgentKind` 或用户自定义 Agent 名称。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum InlineAgentTarget {
    Builtin(AgentKind),
    Custom(String),
}

impl InlineAgentTarget {
    #[inline]
    pub(crate) fn builtin(&self) -> Option<AgentKind> {
        match self {
            Self::Builtin(kind) => Some(*kind),
            Self::Custom(_) => None,
        }
    }

    #[inline]
    pub(crate) fn display_name(&self) -> &str {
        match self {
            Self::Builtin(kind) => kind.display_name(),
            Self::Custom(name) => name.as_str(),
        }
    }

    #[inline]
    pub(crate) fn matches(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Builtin(a), Self::Builtin(b)) => a == b,
            (Self::Custom(a), Self::Custom(b)) => a.eq_ignore_ascii_case(b),
            _ => false,
        }
    }
}

/// 终端命令行内浮动的 `?` / `？` 无交互 Agent 指令编辑态。
pub(crate) struct InlineAgentPrompt {
    /// 绑定的终端窗格 ID。
    pub pane_id: u16,
    /// 行内指令输入框（支持单行/多行文本、选区、IME 与 `↑`/`↓` 历史翻阅）。
    pub field: TextField,
    /// 当前选中的目标 Agent（`None` 表示本机未检测到任何已安装 Agent）。
    pub target_agent: Option<InlineAgentTarget>,
    /// 本次提交是否附带上一条失败命令（OSC 133 非零退出）上下文。
    pub attach_error_ctx: bool,
    /// 当前目标 Agent 是否支持无交互续接且无附加参数冲突（决定行内是否展示「🔗 / ✨」切换胶囊）。
    pub continue_available: bool,
    /// 本次提交是否追加续接参数（如 `--continue`）；同窗格同目录后续提问在偏好开启时默认自动置真，也可手动随时切换。
    pub continue_session: bool,
    /// 当前窗格是否为 SSH / 容器 / `herdr-core` 等远端环境（展示「远端」徽标且不按本机 PATH 解析二进制）。
    pub is_remote: bool,
}

impl InlineAgentPrompt {
    /// 按最新的可切换与默认续接状态同步 `continue_available` / `continue_session`：
    /// 不可切换时一并关闭；由不可切换变为可切换时采用 `default_on`，已有状态保持用户手动选择不被覆盖。
    pub(super) fn sync_continue_state(&mut self, available: bool, default_on: bool) {
        if !available {
            self.continue_available = false;
            self.continue_session = false;
        } else if !self.continue_available {
            self.continue_available = true;
            self.continue_session = default_on;
        }
    }
}

/// 记录窗格在某个 OSC 133 空提示符上首次稳定渲染时的光标列（避免未知 Shell 主题无法匹配行尾字符）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct PromptIdleCol {
    pub pane_id: u16,
    pub block_id: u32,
    pub abs_line: u64,
    pub col: u16,
    pub user_typed: bool,
}

/// 记录通过 `?` 快捷指令提交、尚未返回提示符的窗格运行态（无原生 OSC 7501 状态时也驱动蓝色忙碌状态点）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct InlineRunningPane {
    pub pane_id: u16,
    pub started_at: std::time::Instant,
    pub seen_busy: bool,
}

/// 窗口级行内 `?` Agent 状态容器（整体装箱挂载于 `TincApp`，仅占 8 字节）。
#[derive(Default)]
pub(crate) struct InlineAgentState {
    /// 当前活动窗格正在编辑的行内指令（若有）。
    pub active: Option<InlineAgentPrompt>,
    /// 切换标签或分屏时按 `pane_id` 暂存的非空草稿，切回该窗格时自动恢复。
    pub stashed: Vec<InlineAgentPrompt>,
    /// 窗口内共享的 `?` 快捷指令历史记录（最多 20 条，供跨次呼出 `↑`/`↓` 翻阅）。
    pub history: Vec<String>,
    /// 每个窗格最近一次显式选择或提交的 `(pane_id, target)`，后续在同一窗格呼出快捷指令时优先沿用。
    pub pane_agents: Vec<(u16, InlineAgentTarget)>,
    /// 每个窗格最近一次通过快捷指令提交的 `(pane_id, target, cwd)`，用于同窗格同目录自动续接对话。
    pub pane_sessions: Vec<(u16, InlineAgentTarget, Vec<u8>)>,
    /// 每个窗格最近一个 OSC 133 空提示符的空闲光标列记录。
    pub prompt_idle_cols: Vec<PromptIdleCol>,
    /// 当前处于 Shell Vi 模式 `Esc` 后抑制态的 `pane_id` 集合（空提示符按 `Esc` 后屏蔽单字符 `?`，
    /// 避免截获 `Esc -> ?` Vi 反向搜索历史；回到插入态或提交/中止命令时自动清除）。
    pub vi_esc_panes: Vec<u16>,
    /// 窗口最近一次获得系统焦点的时间戳，用于识别「点击终端激活窗口」时不误收起/失焦行内输入框。
    pub last_window_focus_at: Option<std::time::Instant>,
    /// 最近一次由键盘事件直接处理 `?` / `？` 的时刻（唤起或 `??` 逃逸），用于抑制同一次物理按键随后产生的重复 `Ime::Commit`。
    pub last_question_key_at: Option<std::time::Instant>,
    /// 正在执行单次 `?` 快捷指令的窗格集合（无原生 OSC 7501 状态时兜底显示忙碌状态）。
    pub running_panes: Vec<InlineRunningPane>,
}

/// 终端按键对 Shell Vi 模式 `Esc` 抑制态的状态转移动作。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ViEscAction {
    /// 按下裸 `Esc`：置位抑制态（不阻断 `Esc` 透传 PTY）。
    Suppress,
    /// 按下回到插入态或提交/中止命令行的按键：清除抑制态。
    Clear,
    /// 其他按键：维持当前抑制态不变。
    Keep,
}

impl InlineAgentState {
    /// 判断指定窗格当前是否处于 `Esc` 后 Vi Normal 抑制态。
    #[inline]
    pub(crate) fn is_vi_esc_suppressed(&self, pane_id: u16) -> bool {
        self.vi_esc_panes.contains(&pane_id)
    }

    /// 判断当前点击是否紧随窗口获得焦点（200ms 内），避免点击终端切回窗口时误失焦行内输入框。
    #[inline]
    pub(crate) fn is_recent_window_focus(&self, now: std::time::Instant) -> bool {
        self.last_window_focus_at
            .is_some_and(|at| now.saturating_duration_since(at) <= std::time::Duration::from_millis(200))
    }

    /// 将指定窗格标记为 `Esc` 后 Vi Normal 抑制态（幂等，典型 1–9 窗格线性查重零额外开销）。
    #[inline]
    pub(crate) fn mark_vi_esc(&mut self, pane_id: u16) {
        if !self.vi_esc_panes.contains(&pane_id) {
            self.vi_esc_panes.push(pane_id);
        }
    }

    /// 清除指定窗格的 `Esc` 后 Vi Normal 抑制态。
    #[inline]
    pub(crate) fn clear_vi_esc(&mut self, pane_id: u16) {
        self.vi_esc_panes.retain(|&id| id != pane_id);
    }

    /// 标记指定窗格刚提交了单次 `?` 快捷指令。
    pub(crate) fn mark_running(&mut self, pane_id: u16, now: std::time::Instant) {
        if let Some(entry) = self.running_panes.iter_mut().find(|e| e.pane_id == pane_id) {
            entry.started_at = now;
            entry.seen_busy = false;
        } else {
            self.running_panes.push(InlineRunningPane {
                pane_id,
                started_at: now,
                seen_busy: false,
            });
        }
    }

    /// 清除指定窗格的所有按窗格维度存储的状态（Vi `Esc` 抑制、运行态、已选 Agent、续接记录、空提示符列与暂存草稿）。
    pub(crate) fn clear_pane(&mut self, pane_id: u16) {
        self.clear_vi_esc(pane_id);
        self.running_panes.retain(|e| e.pane_id != pane_id);
        self.pane_agents.retain(|(id, _)| *id != pane_id);
        self.pane_sessions.retain(|(id, _, _)| *id != pane_id);
        self.prompt_idle_cols.retain(|e| e.pane_id != pane_id);
        self.stashed.retain(|p| p.pane_id != pane_id);
    }

    /// 同步单个窗格的快捷指令运行态；返回 `true` 表示应兜底显示忙碌状态。
    pub(crate) fn sync_running_pane(
        &mut self,
        pane_id: u16,
        ended: bool,
        idle_prompt: bool,
        now: std::time::Instant,
    ) -> bool {
        let Some(pos) = self.running_panes.iter().position(|e| e.pane_id == pane_id) else {
            return false;
        };
        if ended {
            self.running_panes.swap_remove(pos);
            return false;
        }
        if !idle_prompt {
            self.running_panes[pos].seen_busy = true;
            return true;
        }
        let expired = self.running_panes[pos].seen_busy
            || now.saturating_duration_since(self.running_panes[pos].started_at)
                >= std::time::Duration::from_secs(2);
        if expired {
            self.running_panes.swap_remove(pos);
            false
        } else {
            true
        }
    }

    /// 返回指定窗格上一次选择过的目标 Agent（若有）。
    pub(crate) fn pane_agent(&self, pane_id: u16) -> Option<InlineAgentTarget> {
        self.pane_agents
            .iter()
            .find_map(|(id, target)| (*id == pane_id).then(|| target.clone()))
    }

    /// 记录指定窗格最近一次选择的目标 Agent（同一窗格仅保留最新一条）。
    pub(crate) fn record_pane_agent(&mut self, pane_id: u16, target: InlineAgentTarget) {
        if let Some(entry) = self.pane_agents.iter_mut().find(|(id, _)| *id == pane_id) {
            entry.1 = target;
        } else {
            self.pane_agents.push((pane_id, target));
        }
    }

    /// 判断指定窗格在当前 `(target, cwd)` 下是否存在可续接的上一轮快捷指令会话。
    pub(crate) fn can_continue_pane(
        &self,
        pane_id: u16,
        target: &InlineAgentTarget,
        cwd: &[u8],
    ) -> bool {
        if let InlineAgentTarget::Builtin(kind) = target
            && !kind.supports_headless_continue()
        {
            return false;
        }
        self.pane_sessions
            .iter()
            .any(|(id, saved, c)| *id == pane_id && c.as_slice() == cwd && saved.matches(target))
    }

    /// 记录指定窗格最近一次通过快捷指令提交的 `(target, cwd)`（同一窗格仅保留最新一条）。
    pub(crate) fn record_pane_session(
        &mut self,
        pane_id: u16,
        target: InlineAgentTarget,
        cwd: Vec<u8>,
    ) {
        if let Some(entry) = self.pane_sessions.iter_mut().find(|(id, _, _)| *id == pane_id) {
            entry.1 = target;
            entry.2 = cwd;
        } else {
            self.pane_sessions.push((pane_id, target, cwd));
        }
    }

    /// 记录或刷新指定窗格在当前 OSC 133 空提示符上的光标列；用户已开始输入后不再随异步重绘前移。
    pub(crate) fn record_prompt_idle_col(
        &mut self,
        pane_id: u16,
        block_id: u32,
        abs_line: u64,
        col: u16,
    ) {
        if let Some(entry) = self
            .prompt_idle_cols
            .iter_mut()
            .find(|e| e.pane_id == pane_id)
        {
            if entry.block_id == block_id && entry.abs_line == abs_line {
                if !entry.user_typed {
                    entry.col = col;
                }
            } else {
                *entry = PromptIdleCol {
                    pane_id,
                    block_id,
                    abs_line,
                    col,
                    user_typed: false,
                };
            }
        } else {
            self.prompt_idle_cols.push(PromptIdleCol {
                pane_id,
                block_id,
                abs_line,
                col,
                user_typed: false,
            });
        }
    }

    /// 标记指定窗格当前提示符已有用户输入，冻结已记录的空闲列避免后续回显覆盖。
    pub(crate) fn mark_prompt_user_typed(&mut self, pane_id: u16) {
        if let Some(entry) = self
            .prompt_idle_cols
            .iter_mut()
            .find(|e| e.pane_id == pane_id)
        {
            entry.user_typed = true;
        }
    }

    /// 判断指定窗格当前是否恰好停留在已记录的 OSC 133 空提示符空闲列上。
    pub(crate) fn is_at_osc133_idle_col(
        &self,
        pane_id: u16,
        block_id: u32,
        abs_line: u64,
        col: u16,
    ) -> bool {
        self.prompt_idle_cols.iter().any(|e| {
            e.pane_id == pane_id
                && e.block_id == block_id
                && e.abs_line == abs_line
                && e.col == col
        })
    }

    /// 记录最近一次由键盘事件处理 `?` / `？` 的时刻，用于一次性抑制随后紧邻到达的重复 `Ime::Commit`。
    #[inline]
    pub(crate) fn note_question_key_handled(&mut self) {
        self.last_question_key_at = Some(std::time::Instant::now());
    }

    /// 清空重复 `?` IME 抑制守卫。
    #[inline]
    pub(crate) fn clear_question_key_guard(&mut self) {
        self.last_question_key_at = None;
    }

    /// 消费并判断是否应忽略紧跟在 `?` 键盘事件之后的重复 `Ime::Commit`（60ms 窗口内仅抑制一次）。
    #[inline]
    pub(crate) fn consume_duplicate_question_ime(&mut self, text: &str) -> bool {
        let Some(at) = self.last_question_key_at.take() else {
            return false;
        };
        at.elapsed() < std::time::Duration::from_millis(60)
            && is_inline_agent_trigger_text(text)
    }

    /// 按终端按键分类结果更新指定窗格的 Vi `Esc` 抑制态；替代屏幕下不置位也不改写。
    pub(crate) fn apply_vi_esc_action(
        &mut self,
        pane_id: u16,
        alt_screen: bool,
        action: ViEscAction,
    ) {
        if alt_screen {
            return;
        }
        match action {
            ViEscAction::Suppress => self.mark_vi_esc(pane_id),
            ViEscAction::Clear => self.clear_vi_esc(pane_id),
            ViEscAction::Keep => {}
        }
    }

    /// 归档一份行内草稿：与切换标签一致，非空草稿按 `pane_id` 暂存，空草稿直接丢弃。
    pub(crate) fn stash_prompt(&mut self, prompt: InlineAgentPrompt) {
        let pane_id = prompt.pane_id;
        self.stashed.retain(|p| p.pane_id != pane_id);
        if !prompt.field.text().trim().is_empty() {
            self.stashed.push(prompt);
        }
    }

    /// 取出绑定当前窗格的活动草稿；若活动草稿属于其他窗格则先归档，绝不静默丢弃。
    pub(crate) fn take_active_for_pane(&mut self, pane_id: u16) -> Option<InlineAgentPrompt> {
        match self.active.take() {
            Some(prompt) if prompt.pane_id == pane_id => Some(prompt),
            Some(other) => {
                self.stash_prompt(other);
                None
            }
            None => None,
        }
    }
}

/// 判断字符是否属于典型离开 Vi Normal 回到插入态的单个触发字母。
#[inline]
pub(crate) const fn is_vi_insert_trigger_char(ch: char) -> bool {
    matches!(ch, 'i' | 'a' | 'o' | 'I' | 'A' | 'O' | 's' | 'S' | 'c' | 'C')
}

/// 判断 IME 提交文本是否为离开 Vi Normal 回到插入态的单字符（如 `i`/`a`/`o`/`s`/`c` 及其大写）。
#[inline]
pub(crate) fn is_vi_insert_trigger_text(text: &str) -> bool {
    let mut chars = text.chars();
    matches!(
        (chars.next(), chars.next()),
        (Some(ch), None) if is_vi_insert_trigger_char(ch)
    )
}

/// 根据终端键盘事件计算 Shell Vi 模式 `Esc` 抑制态的状态转移：
/// - 裸 `Esc`（无 `Ctrl`/`Alt`/`Super`/`Shift`）-> `Suppress`
/// - 裸 `Enter`、`Ctrl+C`/`Ctrl+D`/`Ctrl+U`（无 `Alt`/`Super`），或无 `Ctrl`/`Alt`/`Super` 时的
///   `i`/`a`/`o`/`I`/`A`/`O`/`s`/`S`/`c`/`C` -> `Clear`
/// - 其他按键 -> `Keep`
pub(crate) fn classify_vi_esc_key(
    key: &winit::keyboard::Key,
    base_char: Option<char>,
    ctrl: bool,
    alt: bool,
    super_key: bool,
    shift: bool,
) -> ViEscAction {
    use winit::keyboard::{Key, NamedKey};
    if !ctrl && !alt && !super_key && !shift {
        match key {
            Key::Named(NamedKey::Escape) => return ViEscAction::Suppress,
            Key::Named(NamedKey::Enter) => return ViEscAction::Clear,
            _ => {}
        }
    }
    if ctrl && !alt && !super_key && !shift && matches!(base_char, Some('c' | 'd' | 'u')) {
        return ViEscAction::Clear;
    }
    if !ctrl && !alt && !super_key {
        if let Key::Character(s) = key
            && is_vi_insert_trigger_text(s.as_str())
        {
            return ViEscAction::Clear;
        }
        if let Some(ch) = base_char
            && is_vi_insert_trigger_char(ch)
        {
            return ViEscAction::Clear;
        }
    }
    ViEscAction::Keep
}

/// 远端 SSH/容器窗格允许切换的内置 CLI Agent 全量位掩码。
const REMOTE_AGENTS_MASK: u32 = (1u32 << AgentKind::ALL.len()) - 1;

/// 根据优先目标 Agent 与本机已安装位掩码解析本地窗格初始目标 Agent。
pub(crate) fn resolve_initial_target_agent(
    preferred: Option<AgentKind>,
    installed_mask: u32,
) -> Option<AgentKind> {
    if let Some(kind) = preferred
        && (installed_mask & kind.bit()) != 0
    {
        return Some(kind);
    }
    first_agent_in_mask(installed_mask)
}

/// 结合远端探测结果解析 SSH/容器窗格的目标 Agent：
/// - 若已探测到远端安装掩码（`Some(probed)`）：严格限制在远端实际已安装的 Agent 集合中
///   （优先尊重 `preferred` 若其在远端已安装，否则选远端首个已安装 Agent，远端均未安装时返回 `None`）；
/// - 若尚未完成探测（`None`，如非 `ControlMaster` 手动 SSH 或容器）：回退到 [`resolve_remote_target_agent`]。
pub(crate) fn resolve_remote_target_agent_with_probe(
    preferred: Option<AgentKind>,
    probed_remote_mask: Option<u32>,
    local_mask: u32,
) -> Option<AgentKind> {
    if let Some(probed) = probed_remote_mask {
        let allowed = probed & REMOTE_AGENTS_MASK;
        if let Some(pref) = preferred
            && (allowed & pref.bit()) != 0
        {
            return Some(pref);
        }
        return first_agent_in_mask(allowed);
    }
    Some(resolve_remote_target_agent(preferred, local_mask))
}

/// 解析远端 SSH/容器窗格的初始目标 Agent（未探测到远端安装集合时的兜底解析）：
/// 优先尊重优先目标 Agent，其次回退本机首个已安装 CLI Agent，最后兜底 `Claude`。
pub(crate) fn resolve_remote_target_agent(
    preferred: Option<AgentKind>,
    installed_mask: u32,
) -> AgentKind {
    preferred
        .or_else(|| first_agent_in_mask(installed_mask & REMOTE_AGENTS_MASK))
        .unwrap_or(AgentKind::Claude)
}

/// 按 [`AgentKind::ALL`] 顺序在已安装 Agent 集合中循环切换至下一项。
#[cfg(test)]
pub(crate) fn next_installed_agent(
    installed_mask: u32,
    current: Option<AgentKind>,
) -> Option<AgentKind> {
    if installed_mask == 0 {
        return None;
    }
    let Some(cur) = current else {
        return first_agent_in_mask(installed_mask);
    };
    let start = AgentKind::ALL
        .iter()
        .position(|&k| k == cur)
        .map_or(0, |i| i + 1);
    for offset in 0..AgentKind::ALL.len() {
        let kind = AgentKind::ALL[(start + offset) % AgentKind::ALL.len()];
        if (installed_mask & kind.bit()) != 0 {
            return Some(kind);
        }
    }
    None
}

/// 将新提交的行内指令写入历史列表（去重后置尾，最多保留 [`INLINE_AGENT_HISTORY_LIMIT`] 条）。
pub(crate) fn push_inline_agent_history(history: &mut Vec<String>, entry: &str) {
    let trimmed = entry.trim();
    if trimmed.is_empty() {
        return;
    }
    history.retain(|item| item != trimmed);
    history.push(trimmed.to_owned());
    let over = history.len().saturating_sub(INLINE_AGENT_HISTORY_LIMIT);
    if over > 0 {
        history.drain(..over);
    }
}

/// 按显示列宽将光标行切分为「光标之前」与「光标之后」两段文本，同时返回「光标之前」已占用的显示列宽。
fn split_line_at_col(line: &str, cursor_col: usize) -> (&str, &str, usize) {
    let mut byte_idx = 0usize;
    let mut col = 0usize;
    for (ch, w) in winc_pty::width::cells(line) {
        if col >= cursor_col {
            return (&line[..byte_idx], &line[byte_idx..], col);
        }
        byte_idx += ch.len_utf8();
        col += w;
    }
    (line, "", col)
}

/// 判断切分后的光标右侧文本是否紧邻非空白命令文本（排除与光标间隔 ≥2 个空格的右侧 `RPROMPT`）。
#[inline]
fn after_has_adjacent_command(after: &str) -> bool {
    !after.trim().is_empty() && !after.starts_with("  ")
}

/// 若窗格当前光标落在尚未回车、无输出的最新 OSC 133 提示符块上，返回该块引用。
fn current_osc133_idle_block(
    tab: &TermTab,
    cursor_abs_line: u64,
) -> Option<&winc_pty::protocol::Block> {
    tab.blocks.last().filter(|b| {
        (b.prompt == cursor_abs_line || b.command == cursor_abs_line)
            && b.output.is_none()
            && b.end.is_none()
    })
}

/// 判断光标所在行是否处于「空命令行提示符」态，确保在普通命令中间输入 `?`（如 `echo foo?`）绝不误触发。
///
/// 兼容带右侧提示符（`RPROMPT`，如时间/Git 分支）的 Shell：右侧提示符与光标之间至少间隔 2 个空格，
/// 而光标紧邻命令文本（如将光标退回 `❯ ls -la` 开头）时 `after` 紧接非空白字符，仍会拦截不触发。
pub(crate) fn is_empty_prompt_line(
    line_text: &str,
    cursor_col: usize,
    has_osc133_prompt: bool,
) -> bool {
    let (before, after, before_cols) = split_line_at_col(line_text, cursor_col);
    // 光标右侧紧邻非空白字符（排除与光标隔开 ≥2 个空格的右侧 `RPROMPT`），说明正在行中编辑命令，绝不触发。
    if after_has_adjacent_command(after) {
        return false;
    }
    let trimmed_before = before.trim_end();
    if trimmed_before.is_empty() {
        return true;
    }
    // `Line::trimmed()` 会裁掉行尾空格，因此当 `cursor_col > before_cols` 时同样代表提示符与光标之间存在空格。
    let has_trailing_space = before.len() > trimmed_before.len() || cursor_col > before_cols;
    let Some(last_ch) = trimmed_before.chars().last() else {
        return true;
    };
    match last_ch {
        // 常见现代 Shell / Powerline / Nerd Font / Oh-My-Zsh 提示符专属符号
        '❯' | '➜' | 'λ' | '›' | '»' | '▸' | '▶' | '→' | '' | '' | '' | '' | '' | '' | '⟩'
        | '➔' | '➤' | '✗' | '✘' | '✔' | '✓' | '⚡' => has_trailing_space || has_osc133_prompt,
        // 经典 POSIX Shell 提示符结尾符号（$ / % / #）：要求后面有空格，避免 `echo $` 误判
        '$' | '%' | '#' => has_trailing_space,
        // `>` 仅在紧贴路径/前缀（非重定向 `cmd > `）时视为提示符（如 `PS C:\> ` 或 `~> `）
        '>' => {
            let without_last = &trimmed_before[..trimmed_before.len() - last_ch.len_utf8()];
            let attached = without_last.is_empty()
                || without_last
                    .chars()
                    .last()
                    .is_some_and(|prev| !prev.is_whitespace());
            attached && (has_trailing_space || has_osc133_prompt)
        }
        _ => false,
    }
}

/// 判断按键/输入法提交文本是否为行内 Agent 触发前缀（仅半角 `?` 或全角 `？`，绝不把未按 Shift 的 `/` 当触发键）。
pub(crate) fn is_inline_agent_trigger_text(text: &str) -> bool {
    text == "?" || text == "？"
}

/// 判断一次 `winit` 按键事件是否表示 `?` 或 `？`（同时兼容 `event.text` 与 `logical_key`）。
pub(crate) fn is_question_key_event(event: &winit::event::KeyEvent) -> bool {
    event
        .text
        .as_deref()
        .is_some_and(is_inline_agent_trigger_text)
        || matches!(
            &event.logical_key,
            winit::keyboard::Key::Character(s) if is_inline_agent_trigger_text(s.as_str())
        )
}

/// 判断行内指令空内容态输入是否应触发双 `?` / `？` 逃逸透传。
pub(crate) fn should_escape_with_question(
    field_empty: bool,
    preedit_empty: bool,
    text: &str,
) -> bool {
    field_empty && preedit_empty && is_inline_agent_trigger_text(text)
}

/// 去除文本中可能破坏 Shell 行或终端输出的危险控制字符（`\t` 转空格，保留 `\n`，避免向交互式 Shell 触发 Tab 补全）。
fn strip_control_chars(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        if ch == '\r' {
            continue;
        }
        if ch == '\t' {
            out.push(' ');
            continue;
        }
        if ch.is_control() && ch != '\n' {
            continue;
        }
        out.push(ch);
    }
    out
}

/// 按窗格是否启用括号粘贴（`Modes::BRACKETED_PASTE`）安全封装待发送的命令行字节流。
///
/// - 含换行且启用括号粘贴：包裹 `ESC[200~ ... ESC[201~` 后追加 `\r`，避免交互式 Shell 逐行触发 `quote>` 续行提示；
/// - 含换行且未启用括号粘贴：将换行压平为空格后追加 `\r`，防止过早回车拆分命令；
/// - 单行命令：直接追加 `\r`。
pub(crate) fn encode_inline_submit_bytes(cmd: &str, bracketed_paste: bool) -> Vec<u8> {
    if cmd.contains('\n') {
        if bracketed_paste {
            let mut bytes = Vec::with_capacity(cmd.len() + 13);
            bytes.extend_from_slice(b"\x1b[200~");
            bytes.extend_from_slice(cmd.as_bytes());
            bytes.extend_from_slice(b"\x1b[201~\r");
            bytes
        } else {
            let mut bytes = Vec::with_capacity(cmd.len() + 1);
            for b in cmd.bytes() {
                bytes.push(if b == b'\n' { b' ' } else { b });
            }
            bytes.push(b'\r');
            bytes
        }
    } else {
        let mut bytes = Vec::with_capacity(cmd.len() + 1);
        bytes.extend_from_slice(cmd.as_bytes());
        bytes.push(b'\r');
        bytes
    }
}

/// 将上一条失败的 OSC 133 命令块格式化为紧凑结构化上下文（最多最后 20 行 / ~1.5 KiB）。
pub(crate) fn format_failed_command_context(
    command: &str,
    exit_code: i32,
    output_lines: &[String],
) -> String {
    let cmd = strip_control_chars(command).trim().to_owned();

    // 去除首尾空行并折叠连续空行。
    let mut cleaned: Vec<String> = Vec::new();
    let mut prev_blank = false;
    for raw in output_lines {
        let line = strip_control_chars(raw);
        let trimmed_end = line.trim_end();
        if trimmed_end.is_empty() {
            if !cleaned.is_empty() && !prev_blank {
                cleaned.push(String::new());
                prev_blank = true;
            }
        } else {
            cleaned.push(trimmed_end.to_owned());
            prev_blank = false;
        }
    }
    while cleaned.last().is_some_and(String::is_empty) {
        cleaned.pop();
    }

    let truncated_by_lines = cleaned.len() > FAILED_CTX_MAX_LINES;
    let tail_slice = if truncated_by_lines {
        &cleaned[cleaned.len() - FAILED_CTX_MAX_LINES..]
    } else {
        &cleaned[..]
    };
    let mut tail = tail_slice.join("\n");
    let mut truncated = truncated_by_lines;
    if tail.len() > FAILED_CTX_MAX_BYTES {
        let mut start = tail.len() - FAILED_CTX_MAX_BYTES;
        while start < tail.len() && !tail.is_char_boundary(start) {
            start += 1;
        }
        tail = tail[start..].to_owned();
        truncated = true;
    }

    let mut out = String::with_capacity(128 + cmd.len() + tail.len());
    use std::fmt::Write;
    let _ = writeln!(out, "Previous command failed (exit code {exit_code}):");
    if !cmd.is_empty() {
        let _ = writeln!(out, "$ {cmd}");
    }
    if !tail.is_empty() {
        if truncated {
            let _ = writeln!(out, "Output (tail, truncated):");
        } else {
            let _ = writeln!(out, "Output (tail):");
        }
        out.push_str(&tail);
    }
    out.trim_end().to_owned()
}

/// 判断用户自定义 `extra_args` 是否请求了机器可读格式（JSON / stream-json 等），此时跳过 OSC 7502 Markdown 过滤。
fn extra_args_requests_machine_output(extra_args: &str) -> bool {
    let mut prev_output_flag = false;
    for tok in extra_args.split_whitespace() {
        let lower = tok.to_ascii_lowercase();
        if matches!(
            lower.as_str(),
            "--json" | "--jsonl" | "--ndjson" | "--output-format=json" | "--output-format=stream-json" | "--format=json"
        ) {
            return true;
        }
        if prev_output_flag && matches!(lower.as_str(), "json" | "stream-json" | "jsonl" | "ndjson") {
            return true;
        }
        prev_output_flag = matches!(lower.as_str(), "--output-format" | "--format" | "-o");
    }
    false
}

/// 为行内 `?` Agent 无交互命令包裹 `OSC 7502` 标记，由本地 `tinc-pty` 的
/// `md_filter` 进程内渲染 Markdown（不依赖远端或本地 `acp-tty`）。
///
/// - 已经是 `acp-tty` 自身的命令（例如 Dsh / 自定义 ACP Agent）由 `acp-tty` 自行输出标记，不重复包裹；
/// - 用户 `extra_args` 指定 JSON 等机器格式时跳过，避免破坏机器输出。
pub(crate) fn wrap_inline_md_render(
    cmd: &str,
    is_remote: bool,
    extra_args: &str,
    helper: Option<&std::path::Path>,
) -> (String, bool) {
    if cmd.contains("acp-tty ")
        || cmd.contains("acp-tty' ")
        || extra_args_requests_machine_output(extra_args)
    {
        return (cmd.to_owned(), false);
    }
    if !is_remote
        && let Some(helper) = helper
    {
        // 本地优先用 tinc-pty 自带的管道包装器：命令行短、可读，且子进程 stdout 不是 TTY。
        let helper = crate::paths::shell_quote_path(helper);
        return (format!("{helper} md-run -- {cmd}"), true);
    }
    // 远端没有本地 helper 时回退 POSIX shell 包装：stdout 经管道转为非 TTY，
    // 退出码经临时文件从管道左侧取回，保持 OSC 133 命令块退出码正确。
    let wrapped = format!(
        "__tinc_md_rc_file=$(mktemp); {{ printf '\\033]7502;md=start\\007'; {{ {cmd}; }}; __tinc_md_rc=$?; printf '\\033]7502;md=end\\007'; printf '%s' \"$__tinc_md_rc\" > \"$__tinc_md_rc_file\"; }} | cat; __tinc_md_rc=$(cat \"$__tinc_md_rc_file\" 2>/dev/null); rm -f \"$__tinc_md_rc_file\"; (exit \"${{__tinc_md_rc:-0}}\")"
    );
    (wrapped, true)
}

/// 将可选的失败命令上下文与用户自然语言指令安全拼装为最终传给 Agent 的 prompt。
pub(crate) fn compose_inline_prompt(user_prompt: &str, failed_ctx: Option<&str>) -> String {
    let clean_prompt = strip_control_chars(user_prompt).trim().to_owned();
    match failed_ctx.map(str::trim).filter(|s| !s.is_empty()) {
        Some(ctx) => format!("{ctx}\n\nUser request:\n{clean_prompt}"),
        None => clean_prompt,
    }
}

/// 从指定终端窗格提取最近一条已结束且退出码非零的 OSC 133 命令块上下文；
/// 若最近一条已完成命令成功（`exit == Some(0)`）或不存在已完成块，返回 `None`。
fn extract_last_failed_block_context(tab: &TermTab) -> Option<String> {
    let block = tab.blocks.iter().rev().find(|b| b.exit.is_some())?;
    let exit_code = block.exit?;
    if exit_code == 0 {
        return None;
    }
    let command = if !block.text.trim().is_empty() {
        block.text.trim().to_owned()
    } else {
        tab.line(block.command)
            .map(|l| winc_pty::strip_ansi(l.trimmed()).into_owned())
            .unwrap_or_default()
    };
    let screen_end = tab.history.1 + tab.rows.len() as u64;
    let out_start = block.output.unwrap_or(block.command.saturating_add(1));
    let out_end = block.end.unwrap_or(screen_end).min(screen_end);
    let read_start = out_end
        .saturating_sub((FAILED_CTX_MAX_LINES * 2) as u64)
        .max(out_start);
    let mut lines = Vec::new();
    for line_no in read_start..out_end {
        if let Some(line) = tab.line(line_no) {
            lines.push(winc_pty::strip_ansi(line.trimmed()).into_owned());
        }
    }
    Some(format_failed_command_context(&command, exit_code, &lines))
}

/// 终端 `?` / `？` 行内 Agent 快捷指令触发守卫（若用户已绑定自定义快捷键，行首 `?` 自动失效）。
#[allow(clippy::too_many_arguments)]
pub(crate) fn should_trigger_inline_agent(
    inline_agent_enabled: bool,
    has_custom_shortcut: bool,
    focus: Focus,
    settings_open: bool,
    confirm_open: bool,
    tab_alive: bool,
    alt_screen: bool,
    command_running: bool,
    is_active_agent_pane: bool,
    on_empty_prompt: bool,
    vi_esc_suppressed: bool,
) -> bool {
    inline_agent_enabled
        && !has_custom_shortcut
        && focus == Focus::Terminal
        && !settings_open
        && !confirm_open
        && tab_alive
        && !alt_screen
        && !command_running
        && !is_active_agent_pane
        && on_empty_prompt
        && !vi_esc_suppressed
}

/// 自定义快捷键直接唤起行内 Agent 快捷指令的守卫：
/// 受总开关 `inline_agent_enabled` 控制，但不要求 `on_empty_prompt` 或 `!vi_esc_suppressed`。
#[allow(clippy::too_many_arguments)]
pub(crate) fn should_open_inline_agent_via_shortcut(
    inline_agent_enabled: bool,
    focus: Focus,
    settings_open: bool,
    confirm_open: bool,
    tab_alive: bool,
    alt_screen: bool,
    command_running: bool,
    is_active_agent_pane: bool,
) -> bool {
    inline_agent_enabled
        && focus == Focus::Terminal
        && !settings_open
        && !confirm_open
        && tab_alive
        && !alt_screen
        && !command_running
        && !is_active_agent_pane
}

impl TincApp {
    /// 返回当前已知的本机已安装 Agent 位掩码（兼顾设置页最新探测列表）。
    pub(crate) fn effective_installed_agents_mask(&self) -> u32 {
        self.runtime_caches.probes.installed_agents_mask
            | crate::agent::installed_agents_mask(&self.settings.installed_agents)
    }

    /// 提取当前活动窗格的前台状态（存活、替代屏幕、前台命令运行、活跃 Agent 窗格）。
    fn active_pane_inline_agent_flags(&self, tab: &TermTab) -> (bool, bool, bool, bool) {
        let tab_alive = tab.ended.is_none() && !self.window_host.flags.crashed;
        let alt_screen = tab.modes.has(Modes::ALT_SCREEN);
        let is_remote = super::ipc_ops::is_remote_or_container_pane(tab);
        // 手动在本地终端内执行 `ssh` 时，外层本地 OSC 133 会将整条 ssh 会话标记为 running；
        // 仅在非套壳远程进程（本地 Shell 或直连 SSH 标签）时用 `block.running()` 拦截前台命令。
        let command_running = if is_remote && tab.remote_target.is_none() {
            false
        } else {
            tab.blocks.last().is_some_and(|b| b.running())
        };
        let is_active_agent_pane = self.pane_agent_snapshot(tab.id).is_some_and(|snap| {
            (snap.agent_kind.is_some() || snap.agent_name.is_some())
                && snap.visual_state != super::agent_panel::AgentVisualState::Ended
        });
        (tab_alive, alt_screen, command_running, is_active_agent_pane)
    }

    /// 判断用户是否为「呼出行内 Agent 快捷指令」绑定了自定义快捷键。
    #[inline]
    pub(crate) fn has_custom_inline_agent_shortcut(&self) -> bool {
        self.prefs_state.shortcuts
            .chord(super::shortcuts::ShortcutAction::OpenInlineAgent)
            .is_some()
    }

    /// 若当前光标处于未运行、无输出的 OSC 133 空提示符行上，记录/刷新其空闲光标列。
    pub(super) fn sync_prompt_idle_col(&mut self, pane_id: u16) {
        let found = self.pane_by_id(pane_id).and_then(|tab| {
            if tab.modes.has(Modes::ALT_SCREEN) {
                return None;
            }
            let abs_line = tab.history.1 + u64::from(tab.cursor.row);
            let block = current_osc133_idle_block(tab, abs_line)?;
            Some((block.id, abs_line, tab.cursor.col))
        });
        if let Some((block_id, abs_line, col)) = found {
            self.tabs_state
                .agent_panel
                .inline_agent
                .record_prompt_idle_col(pane_id, block_id, abs_line, col);
        }
    }

    /// 判断当前终端状态是否满足呼出行内 `?` / `？` Agent 快捷指令的全部守卫条件。
    pub(crate) fn can_trigger_inline_agent(&self) -> bool {
        let Some(tab) = self.tabs_state.tabs.get(self.tabs_state.active) else {
            return false;
        };
        let (tab_alive, alt_screen, command_running, is_active_agent_pane) =
            self.active_pane_inline_agent_flags(tab);
        let cursor_abs_line = tab.history.1 + u64::from(tab.cursor.row);
        let osc133_block = current_osc133_idle_block(tab, cursor_abs_line);
        let has_osc133_prompt = osc133_block.is_some();
        let line_text = tab
            .rows
            .get(usize::from(tab.cursor.row))
            .map(|l| winc_pty::strip_ansi(l.trimmed()))
            .unwrap_or_default();
        let cursor_col = usize::from(tab.cursor.col);
        let at_osc133_idle_col = osc133_block.is_some_and(|b| {
            self.tabs_state
                .agent_panel
                .inline_agent
                .is_at_osc133_idle_col(tab.id, b.id, cursor_abs_line, tab.cursor.col)
        }) && !after_has_adjacent_command(split_line_at_col(&line_text, cursor_col).1);
        let on_empty_prompt =
            at_osc133_idle_col || is_empty_prompt_line(&line_text, cursor_col, has_osc133_prompt);
        let has_custom_shortcut = self.has_custom_inline_agent_shortcut();
        let vi_esc_suppressed = self.tabs_state.agent_panel.inline_agent.is_vi_esc_suppressed(tab.id);
        should_trigger_inline_agent(
            self.prefs_state.prefs.inline_agent_enabled,
            has_custom_shortcut,
            self.focus,
            self.settings.open,
            self.window_host.confirm.is_some(),
            tab_alive,
            alt_screen,
            command_running,
            is_active_agent_pane,
            on_empty_prompt,
            vi_esc_suppressed,
        )
    }

    /// 判断当前终端状态是否允许通过自定义快捷键直接唤起行内 Agent 快捷指令。
    pub(crate) fn can_open_inline_agent_via_shortcut(&self) -> bool {
        let Some(tab) = self.tabs_state.tabs.get(self.tabs_state.active) else {
            return false;
        };
        let (tab_alive, alt_screen, command_running, is_active_agent_pane) =
            self.active_pane_inline_agent_flags(tab);
        should_open_inline_agent_via_shortcut(
            self.prefs_state.prefs.inline_agent_enabled,
            self.focus,
            self.settings.open,
            self.window_host.confirm.is_some(),
            tab_alive,
            alt_screen,
            command_running,
            is_active_agent_pane,
        )
    }

    /// 判断指定目标 Agent 当前是否允许展示并切换「续接 / 新对话」按钮（支持无交互续接且 `extra_args` 无冲突参数）。
    pub(super) fn can_toggle_continue(&self, target: Option<&InlineAgentTarget>) -> bool {
        if extra_args_has_session_flag(&self.prefs_state.prefs.inline_agent_extra_args) {
            return false;
        }
        match target {
            Some(InlineAgentTarget::Builtin(kind)) => kind.supports_headless_continue(),
            Some(InlineAgentTarget::Custom(name)) => self
                .prefs_state
                .prefs
                .custom_agents
                .iter()
                .any(|a| a.name.eq_ignore_ascii_case(name) && a.supports_continue()),
            None => false,
        }
    }

    /// 判断指定窗格在当前偏好、附加参数与 `(target, cwd)` 下是否应默认开启续接对话。
    pub(super) fn default_continue_session(
        &self,
        pane_id: u16,
        target: Option<&InlineAgentTarget>,
        cwd: &[u8],
    ) -> bool {
        self.prefs_state.prefs.inline_agent_continue
            && self.can_toggle_continue(target)
            && target.is_some_and(|t| {
                self.tabs_state
                    .agent_panel
                    .inline_agent
                    .can_continue_pane(pane_id, t, cwd)
            })
    }

    /// 清理残余组合输入状态并将焦点切换至行内 Agent 输入框。
    fn focus_inline_agent(&mut self) {
        self.ime.preedit.clear();
        self.ime.preedit_cursor = None;
        self.ime.field_preedit.clear();
        self.set_focus(Focus::InlineAgent);
        self.reset_blink();
        self.request_redraw();
    }

    /// 返回指定窗格在行内 `?` 中可用的用户自定义 Agent 下标列表：
    /// 远端 SSH 窗格已完成探测时严格限定为 `remote_custom_agents` 中实际命中的条目。
    pub(crate) fn available_inline_custom_agent_indices(
        &self,
        _pane_id: u16,
        _is_remote: bool,
    ) -> Vec<usize> {
        self.prefs_state
            .prefs
            .custom_agents
            .iter()
            .enumerate()
            .filter(|(_, agent)| agent.supports_inline())
            .map(|(idx, _)| idx)
            .collect()
    }

    /// 统一解析指定窗格的行内快捷指令目标 Agent（本地按已安装掩码，远端按已探测远端掩码与远端自定义 Agent 优先）。
    pub(super) fn resolve_inline_agent_target(
        &self,
        pane_id: u16,
        is_remote: bool,
        override_preferred: Option<&InlineAgentTarget>,
    ) -> Option<InlineAgentTarget> {
        let available_custom = self.available_inline_custom_agent_indices(pane_id, is_remote);
        let preferred = override_preferred
            .cloned()
            .or_else(|| self.tabs_state.agent_panel.inline_agent.pane_agent(pane_id))
            .or_else(|| {
                self.tabs_state
                    .search_state
                    .shared_history
                    .last_inline_agent
                    .clone()
            });
        if let Some(InlineAgentTarget::Custom(name)) = &preferred
            && let Some(&idx) = available_custom.iter().find(|&&i| {
                self.prefs_state.prefs.custom_agents[i]
                    .name
                    .eq_ignore_ascii_case(name)
            })
        {
            return Some(InlineAgentTarget::Custom(
                self.prefs_state.prefs.custom_agents[idx].name.clone(),
            ));
        }
        let preferred_builtin = preferred.as_ref().and_then(InlineAgentTarget::builtin);
        let builtin = if is_remote {
            resolve_remote_target_agent_with_probe(
                preferred_builtin,
                self.remote_probed_agents_mask_for_pane(pane_id),
                self.effective_installed_agents_mask(),
            )
        } else {
            resolve_initial_target_agent(preferred_builtin, self.effective_installed_agents_mask())
        };
        if let Some(kind) = builtin {
            return Some(InlineAgentTarget::Builtin(kind));
        }
        available_custom.first().map(|&idx| {
            InlineAgentTarget::Custom(self.prefs_state.prefs.custom_agents[idx].name.clone())
        })
    }

    /// 检查远端窗格当前草稿的 `target_agent` 是否与最新远端探测结果冲突（例如探测完成前误选了本机兜底 Agent）。
    pub(super) fn target_agent_needs_remote_resync(
        &self,
        pane_id: u16,
        is_remote: bool,
        current: Option<&InlineAgentTarget>,
    ) -> bool {
        if !is_remote {
            return false;
        }
        let Some(probed_mask) = self.remote_probed_agents_mask_for_pane(pane_id) else {
            return false;
        };
        let allowed_builtin = probed_mask & REMOTE_AGENTS_MASK;
        let allowed_custom = self.available_inline_custom_agent_indices(pane_id, true);
        match current {
            Some(InlineAgentTarget::Builtin(kind)) => (allowed_builtin & kind.bit()) == 0,
            Some(InlineAgentTarget::Custom(name)) => !allowed_custom.iter().any(|&i| {
                self.prefs_state.prefs.custom_agents[i]
                    .name
                    .eq_ignore_ascii_case(name)
            }),
            None => allowed_builtin != 0 || !allowed_custom.is_empty(),
        }
    }

    /// 检查行内草稿当前选中的自定义 Agent 是否仍有效（未在设置页被删除且仍支持行内执行）。
    pub(super) fn custom_target_agent_stale(
        &self,
        pane_id: u16,
        is_remote: bool,
        current: Option<&InlineAgentTarget>,
    ) -> bool {
        let Some(InlineAgentTarget::Custom(name)) = current else {
            return false;
        };
        let available = self.available_inline_custom_agent_indices(pane_id, is_remote);
        !available.iter().any(|&i| {
            self.prefs_state.prefs.custom_agents[i]
                .name
                .eq_ignore_ascii_case(name)
        })
    }

    /// 当自定义 Agent 列表发生变更（如删除某项）时，即时刷新活动/暂存行内草稿中失效的自定义目标。
    pub(super) fn resync_stale_custom_inline_targets(&mut self) {
        let updates: Vec<(u16, Option<InlineAgentTarget>, bool, bool)> = self
            .tabs_state
            .agent_panel
            .inline_agent
            .active
            .iter()
            .chain(self.tabs_state.agent_panel.inline_agent.stashed.iter())
            .filter(|p| {
                self.custom_target_agent_stale(p.pane_id, p.is_remote, p.target_agent.as_ref())
            })
            .map(|p| {
                let resolved = self.resolve_inline_agent_target(p.pane_id, p.is_remote, None);
                let cwd = self
                    .pane_by_id(p.pane_id)
                    .map(|t| t.cwd.clone())
                    .unwrap_or_default();
                let avail = self.can_toggle_continue(resolved.as_ref());
                let default_on = self.default_continue_session(p.pane_id, resolved.as_ref(), &cwd);
                (p.pane_id, resolved, avail, default_on)
            })
            .collect();
        for (pane_id, resolved, avail, default_on) in updates {
            for prompt in self
                .tabs_state
                .agent_panel
                .inline_agent
                .active
                .iter_mut()
                .chain(self.tabs_state.agent_panel.inline_agent.stashed.iter_mut())
                .filter(|p| p.pane_id == pane_id)
            {
                prompt.target_agent = resolved.clone();
                prompt.sync_continue_state(avail, default_on);
            }
        }
    }

    /// 通过 `?` / `？` 按键直接唤起行内 Agent 快捷指令，并记录唤起时间以抑制随后的重复 IME 提交。
    pub(crate) fn open_inline_agent_from_key(&mut self) {
        self.open_inline_agent();
        if self.tabs_state.agent_panel.inline_agent.active.is_some() {
            self.tabs_state
                .agent_panel
                .inline_agent
                .note_question_key_handled();
        }
    }

    /// 在当前活动窗格的光标处打开行内 `?` / `？` Agent 快捷指令输入框；
    /// 若该窗格此前有未提交的非空草稿，则直接恢复该草稿。
    pub(crate) fn open_inline_agent(&mut self) {
        if let Some(tab) = self.tabs_state.tabs.get_mut(self.tabs_state.active)
            && tab.scroll > 0
        {
            tab.set_scroll_position(0.0);
        }
        let Some(tab) = self.tabs_state.tabs.get(self.tabs_state.active) else {
            return;
        };
        let pane_id = tab.id;
        let cwd = tab.cwd.clone();
        let is_remote = super::ipc_ops::is_remote_or_container_pane(tab);
        let has_recent_failed_block = self.prefs_state.prefs.inline_agent_attach_error_context
            && tab
                .blocks
                .iter()
                .rev()
                .find(|b| b.exit.is_some())
                .is_some_and(|b| b.exit.is_some_and(|code| code != 0));
        if is_remote {
            self.maybe_probe_remote_capabilities(pane_id);
        } else {
            self.ensure_installed_agents_probed();
        }
        // 只取绑定当前窗格的活动草稿；若活动草稿仍属于其他窗格（例如 IPC 新建标签/分屏
        // 切换了活动窗格但尚未归档），先按 pane_id 暂存而非静默丢弃。
        let mut prompt = if let Some(mut active) = self
            .tabs_state.agent_panel.inline_agent
            .take_active_for_pane(pane_id)
        {
            let avail = self.can_toggle_continue(active.target_agent.as_ref());
            let default_on = self.default_continue_session(pane_id, active.target_agent.as_ref(), &cwd);
            active.is_remote = is_remote;
            active.attach_error_ctx = has_recent_failed_block;
            active.sync_continue_state(avail, default_on);
            active
        } else if let Some(idx) = self
            .tabs_state.agent_panel.inline_agent
            .stashed
            .iter()
            .position(|p| p.pane_id == pane_id)
        {
            let mut restored = self.tabs_state.agent_panel.inline_agent.stashed.remove(idx);
            let avail = self.can_toggle_continue(restored.target_agent.as_ref());
            let default_on = self.default_continue_session(pane_id, restored.target_agent.as_ref(), &cwd);
            restored.is_remote = is_remote;
            restored.attach_error_ctx = has_recent_failed_block;
            restored.sync_continue_state(avail, default_on);
            restored
        } else {
            let target_agent = self.resolve_inline_agent_target(pane_id, is_remote, None);
            let continue_available = self.can_toggle_continue(target_agent.as_ref());
            let continue_session = self.default_continue_session(pane_id, target_agent.as_ref(), &cwd);
            let mut field = TextField::default();
            field.set_history(self.tabs_state.agent_panel.inline_agent.history.iter().cloned());
            InlineAgentPrompt {
                pane_id,
                field,
                target_agent,
                attach_error_ctx: has_recent_failed_block,
                continue_available,
                continue_session,
                is_remote,
            }
        };
        // 若草稿是在探测完成前打开/暂存的，恢复时用最新本机/远端安装位掩码补解析或修正目标，
        // 避免把“探测中”误当成“无可用 Agent”，也避免远端探测完成后继续保留远端未安装的旧目标。
        if prompt.target_agent.is_none()
            || self.target_agent_needs_remote_resync(pane_id, is_remote, prompt.target_agent.as_ref())
            || self.custom_target_agent_stale(pane_id, is_remote, prompt.target_agent.as_ref())
        {
            prompt.target_agent =
                self.resolve_inline_agent_target(pane_id, is_remote, prompt.target_agent.as_ref());
            let avail = self.can_toggle_continue(prompt.target_agent.as_ref());
            let default_on = self.default_continue_session(pane_id, prompt.target_agent.as_ref(), &cwd);
            prompt.sync_continue_state(avail, default_on);
        }
        self.tabs_state.agent_panel.inline_agent.clear_vi_esc(pane_id);
        self.tabs_state.agent_panel.inline_agent.active = Some(prompt);
        self.focus_inline_agent();
    }

    /// 显式取消并清空当前活动窗格的行内 Agent 快捷指令输入框，恢复终端焦点。
    pub(crate) fn cancel_inline_agent(&mut self) {
        self.tabs_state.agent_panel.inline_agent.clear_question_key_guard();
        let active_pane = self.tabs_state.tabs.get(self.tabs_state.active).map(|t| t.id);
        let removed_active = self.tabs_state.agent_panel.inline_agent.active.take();
        if let Some(pane_id) = removed_active.as_ref().map(|p| p.pane_id).or(active_pane) {
            self.tabs_state.agent_panel.inline_agent.stashed.retain(|p| p.pane_id != pane_id);
        }
        if removed_active.is_none() && self.focus != Focus::InlineAgent {
            return;
        }
        self.ime.field_preedit.clear();
        if self.focus == Focus::InlineAgent {
            self.set_focus(Focus::Terminal);
        }
        self.request_redraw();
    }

    /// 焦点离开行内输入区但未切换窗格时：空草稿直接收起，非空草稿继续保留在屏幕上（仅移出键盘焦点）。
    pub(crate) fn blur_inline_agent_keep_draft(&mut self) {
        let is_empty = self
            .tabs_state.agent_panel.inline_agent
            .active
            .as_ref()
            .is_some_and(|p| p.field.text().trim().is_empty());
        if is_empty {
            self.tabs_state.agent_panel.inline_agent.active = None;
        }
        if self.focus == Focus::InlineAgent {
            self.ime.field_preedit.clear();
            self.set_focus(Focus::Terminal);
        }
        self.request_redraw();
    }

    /// 仅在当前行内指令为空时收起（用于点击标题栏等不切窗格的操作，避免打断已输入的草稿）。
    pub(crate) fn dismiss_empty_inline_agent(&mut self) {
        if self
            .tabs_state.agent_panel.inline_agent
            .active
            .as_ref()
            .is_some_and(|p| p.field.text().trim().is_empty())
        {
            self.cancel_inline_agent();
        }
    }

    /// 切换标签、分屏或焦点离开时暂存当前行内指令：非空草稿按 `pane_id` 保留，空草稿直接丢弃。
    pub(crate) fn stash_inline_agent_for_switch(&mut self) {
        let Some(prompt) = self.tabs_state.agent_panel.inline_agent.active.take() else {
            if self.focus == Focus::InlineAgent {
                self.ime.field_preedit.clear();
                self.set_focus(Focus::Terminal);
            }
            return;
        };
        self.tabs_state.agent_panel.inline_agent.stash_prompt(prompt);
        self.ime.field_preedit.clear();
        if self.focus == Focus::InlineAgent {
            self.set_focus(Focus::Terminal);
        }
        self.request_redraw();
    }

    /// 切回某标签或分屏后，若当前活动窗格存在暂存草稿且无弹窗/查找/重命名遮挡，则自动恢复行内编辑态。
    pub(crate) fn restore_inline_agent_for_active_pane(&mut self) {
        if self.settings.open
            || self.window_host.confirm.is_some()
            || self.tabs_state.search_state.find.is_some()
            || self.tabs_state.search_state.command_palette.is_some()
            || self.tabs_state.search_state.rename.is_some()
        {
            return;
        }
        let Some(tab) = self.tabs_state.tabs.get(self.tabs_state.active) else {
            return;
        };
        if tab.ended.is_some() || self.window_host.flags.crashed {
            return;
        }
        let pane_id = tab.id;
        let cwd = tab.cwd.clone();
        if let Some(target) = self
            .tabs_state.agent_panel.inline_agent
            .active
            .as_ref()
            .filter(|p| p.pane_id == pane_id)
            .map(|p| p.target_agent.clone())
        {
            let avail = self.can_toggle_continue(target.as_ref());
            let default_on = self.default_continue_session(pane_id, target.as_ref(), &cwd);
            if let Some(active) = self.tabs_state.agent_panel.inline_agent.active.as_mut() {
                active.sync_continue_state(avail, default_on);
            }
            if self.focus != Focus::InlineAgent {
                self.focus_inline_agent();
            }
            return;
        }
        let Some(idx) = self
            .tabs_state.agent_panel.inline_agent
            .stashed
            .iter()
            .position(|p| p.pane_id == pane_id)
        else {
            return;
        };
        let mut prompt = self.tabs_state.agent_panel.inline_agent.stashed.remove(idx);
        let avail = self.can_toggle_continue(prompt.target_agent.as_ref());
        let default_on = self.default_continue_session(pane_id, prompt.target_agent.as_ref(), &cwd);
        prompt.sync_continue_state(avail, default_on);
        self.tabs_state.agent_panel.inline_agent.active = Some(prompt);
        self.focus_inline_agent();
    }

    /// 窗格关闭或进程退出时彻底清理该窗格挂载/暂存的行内指令、续接记录与 Vi `Esc` 抑制态。
    pub(crate) fn discard_inline_agent_for_pane(&mut self, pane_id: u16) {
        self.tabs_state.agent_panel.inline_agent.clear_pane(pane_id);
        if self
            .tabs_state.agent_panel.inline_agent
            .active
            .as_ref()
            .is_some_and(|p| p.pane_id == pane_id)
        {
            self.tabs_state.agent_panel.inline_agent.active = None;
            self.ime.field_preedit.clear();
            if self.focus == Focus::InlineAgent {
                self.set_focus(Focus::Terminal);
            }
            self.request_redraw();
        }
    }

    /// 后端崩溃时清空全部窗格的活动与暂存行内指令、续接记录及 Vi `Esc` 抑制态。
    pub(crate) fn clear_all_inline_agents(&mut self) {
        self.tabs_state.agent_panel.inline_agent.vi_esc_panes.clear();
        self.tabs_state.agent_panel.inline_agent.pane_agents.clear();
        self.tabs_state.agent_panel.inline_agent.pane_sessions.clear();
        self.tabs_state.agent_panel.inline_agent.prompt_idle_cols.clear();
        self.tabs_state.agent_panel.inline_agent.running_panes.clear();
        self.tabs_state.agent_panel.inline_agent.clear_question_key_guard();
        self.tabs_state.agent_panel.inline_agent.stashed.clear();
        if self.tabs_state.agent_panel.inline_agent.active.take().is_some() {
            self.ime.field_preedit.clear();
            if self.focus == Focus::InlineAgent {
                self.set_focus(Focus::Terminal);
            }
            self.request_redraw();
        }
    }

    /// 空内容态连按第 2 个 `?` / `？`：取消行内模式并向当前窗格 PTY 透传原样 `?`。
    pub(crate) fn escape_inline_agent_with_question(&mut self) {
        self.cancel_inline_agent();
        self.send_input(b"?".to_vec());
    }

    /// 返回当前活动行内快捷指令可选的目标 Agent 位掩码：
    /// 远端窗格若已探测到远端安装集合则严格限定为远端已安装集合，未探测时允许全部标准 CLI Agent；本地为本机已安装集合。
    pub(crate) fn inline_agent_target_mask(&self) -> u32 {
        if let Some(prompt) = self.tabs_state.agent_panel.inline_agent.active.as_ref()
            && prompt.is_remote
        {
            return match self.remote_probed_agents_mask_for_pane(prompt.pane_id) {
                Some(probed) => probed & REMOTE_AGENTS_MASK,
                None => REMOTE_AGENTS_MASK,
            };
        }
        self.effective_installed_agents_mask()
    }

    /// 记录全局最近使用或选择的快捷指令目标 Agent 并同步至其他窗口与 `state.json`。
    fn record_last_inline_agent(&mut self, target: InlineAgentTarget) {
        let changed = self
            .tabs_state
            .search_state
            .shared_history
            .last_inline_agent
            .as_ref()
            .is_none_or(|cur| !cur.matches(&target));
        if changed {
            self.tabs_state
                .search_state
                .shared_history
                .last_inline_agent = Some(target);
            self.notify_settings_changed();
        }
    }

    /// 自定义 Agent 重命名或删除后，同步更新 `shared_history.last_inline_agent`。
    pub(super) fn sync_last_inline_agent_on_custom_change(
        &mut self,
        old_name: &str,
        new_name: Option<&str>,
    ) {
        let matches_old = matches!(
            &self.tabs_state.search_state.shared_history.last_inline_agent,
            Some(InlineAgentTarget::Custom(cur)) if cur.eq_ignore_ascii_case(old_name)
        );
        if matches_old {
            self.tabs_state
                .search_state
                .shared_history
                .last_inline_agent = new_name.map(|n| InlineAgentTarget::Custom(n.to_owned()));
        }
    }

    /// 将当前活动行内快捷指令的目标 Agent 切换为 `next`，并按新 Agent 重算续接切换状态。
    pub(crate) fn set_inline_agent_target(&mut self, next: InlineAgentTarget) {
        let Some(pane_id) = self.tabs_state.agent_panel.inline_agent.active.as_ref().map(|p| p.pane_id) else {
            return;
        };
        let cwd = self
            .pane_by_id(pane_id)
            .map(|t| t.cwd.clone())
            .unwrap_or_default();
        let avail = self.can_toggle_continue(Some(&next));
        let default_on = self.default_continue_session(pane_id, Some(&next), &cwd);
        self.tabs_state
            .agent_panel
            .inline_agent
            .record_pane_agent(pane_id, next.clone());
        self.record_last_inline_agent(next.clone());
        if let Some(prompt) = self.tabs_state.agent_panel.inline_agent.active.as_mut() {
            prompt.target_agent = Some(next);
            prompt.continue_available = avail;
            prompt.continue_session = default_on;
            if self.focus != Focus::InlineAgent {
                self.focus_inline_agent();
            } else {
                self.request_redraw();
            }
        }
    }

    /// 在目标 Agent 列表中循环切换本次行内指令的 Agent（`Tab`），包含内置与可用自定义 Agent。
    pub(crate) fn cycle_inline_agent_target(&mut self) {
        let Some((pane_id, is_remote, current_target)) = self
            .tabs_state
            .agent_panel
            .inline_agent
            .active
            .as_ref()
            .map(|p| (p.pane_id, p.is_remote, p.target_agent.clone()))
        else {
            return;
        };
        let mask = self.inline_agent_target_mask();
        let mut candidates: Vec<InlineAgentTarget> = AgentKind::ALL
            .into_iter()
            .filter(|k| (mask & k.bit()) != 0)
            .map(InlineAgentTarget::Builtin)
            .collect();
        for idx in self.available_inline_custom_agent_indices(pane_id, is_remote) {
            if let Some(agent) = self.prefs_state.prefs.custom_agents.get(idx) {
                candidates.push(InlineAgentTarget::Custom(agent.name.clone()));
            }
        }
        if candidates.is_empty() {
            return;
        }
        let next = match current_target {
            Some(ref cur) => {
                if let Some(pos) = candidates.iter().position(|c| c.matches(cur)) {
                    candidates[(pos + 1) % candidates.len()].clone()
                } else {
                    candidates[0].clone()
                }
            }
            None => candidates[0].clone(),
        };
        self.set_inline_agent_target(next);
    }

    /// 在行内快捷指令中一键切换本次提交是「续接上次对话」还是「新对话」。
    pub(crate) fn toggle_inline_agent_continue(&mut self) {
        if let Some(prompt) = self.tabs_state.agent_panel.inline_agent.active.as_mut()
            && prompt.continue_available
        {
            prompt.continue_session = !prompt.continue_session;
            if self.focus != Focus::InlineAgent {
                self.focus_inline_agent();
            } else {
                self.request_redraw();
            }
        }
    }

    /// 将非空指令记入历史，按需附带上一条 OSC 133 失败命令上下文，解析 Agent 可执行文件并定向发送至绑定窗格执行。
    pub(crate) fn submit_inline_agent(&mut self) {
        let Some(prompt) = self.tabs_state.agent_panel.inline_agent.active.as_ref() else {
            return;
        };
        let text = prompt.field.text().trim().to_owned();
        if text.is_empty() {
            return;
        }
        let pane_id = prompt.pane_id;
        let target = prompt.target_agent.clone();
        let attach_error_ctx = prompt.attach_error_ctx;
        let continue_session = prompt.continue_session;
        let is_remote = prompt.is_remote;
        if target.is_none() && !is_remote && !self.runtime_caches.probes.agents_probed {
            self.ensure_installed_agents_probed();
            return;
        }
        // 提交时用最新安装位掩码兜底/校验，覆盖“目标为空”或“远端探测后目标不在远端安装集合”窗口。
        let resolved_target = if target.is_none()
            || self.target_agent_needs_remote_resync(pane_id, is_remote, target.as_ref())
        {
            self.resolve_inline_agent_target(pane_id, is_remote, target.as_ref())
        } else {
            target
        };
        let Some(resolved_target) = resolved_target else {
            self.cancel_inline_agent();
            if is_remote {
                self.show_notice_level(
                    super::NoticeLevel::Info,
                    crate::i18n::tr(
                        "远端主机未检测到已安装的 CLI Agent",
                        "No installed CLI Agent detected on the remote host",
                    )
                    .to_owned(),
                );
            } else {
                self.notify_no_installed_agent();
            }
            return;
        };
        let failed_ctx = if attach_error_ctx && self.prefs_state.prefs.inline_agent_attach_error_context {
            self.pane_by_id(pane_id)
                .and_then(extract_last_failed_block_context)
        } else {
            None
        };
        let final_prompt = compose_inline_prompt(&text, failed_ctx.as_deref());
        push_inline_agent_history(&mut self.tabs_state.agent_panel.inline_agent.history, &text);
        let pane_ctx = self
            .pane_by_id(pane_id)
            .map(|t| (t.cwd.clone(), t.modes.has(Modes::BRACKETED_PASTE)));
        let (cmd, record_session) = match &resolved_target {
            InlineAgentTarget::Builtin(kind) => {
                let remote_bin = is_remote
                    .then(|| self.remote_probed_agent_bin_for_pane(pane_id, *kind))
                    .flatten();
                let base_cmd = resolve_headless_command(
                    *kind,
                    is_remote,
                    remote_bin,
                    &final_prompt,
                    self.prefs_state.prefs.inline_agent_permission,
                    &self.prefs_state.prefs.inline_agent_extra_args,
                    continue_session,
                );
                let (wrapped, _) = wrap_inline_md_render(
                    &base_cmd,
                    is_remote,
                    &self.prefs_state.prefs.inline_agent_extra_args,
                    crate::app::helper::helper_path().as_deref(),
                );
                (wrapped, kind.supports_headless_continue())
            }
            InlineAgentTarget::Custom(name) => {
                let Some(custom) = self
                    .prefs_state
                    .prefs
                    .custom_agents
                    .iter()
                    .find(|a| a.name.eq_ignore_ascii_case(name) && a.supports_inline())
                else {
                    self.cancel_inline_agent();
                    return;
                };
                let custom_continue = continue_session
                    && custom.supports_continue()
                    && !extra_args_has_session_flag(&self.prefs_state.prefs.inline_agent_extra_args);
                let base_cmd = custom.render_inline_command(&final_prompt, custom_continue);
                let final_cmd = wrap_inline_md_render(
                    &base_cmd,
                    is_remote,
                    &self.prefs_state.prefs.inline_agent_extra_args,
                    crate::app::helper::helper_path().as_deref(),
                )
                .0;
                (final_cmd, custom.supports_continue())
            }
        };
        self.cancel_inline_agent();
        // 始终定向发送到绑定窗格，避免广播模式下将单窗格 `?` 指令误群发到其他分屏。
        if let Some((cwd, bracketed_paste)) = pane_ctx {
            let bytes = encode_inline_submit_bytes(&cmd, bracketed_paste);
            self.tabs_state
                .agent_panel
                .inline_agent
                .record_pane_agent(pane_id, resolved_target.clone());
            self.record_last_inline_agent(resolved_target.clone());
            if record_session {
                self.tabs_state
                    .agent_panel
                    .inline_agent
                    .record_pane_session(pane_id, resolved_target, cwd);
            }
            self.tabs_state
                .agent_panel
                .inline_agent
                .mark_running(pane_id, std::time::Instant::now());
            self.invalidate_agent_panel_cache();
            self.send_bytes_to_pane(pane_id, bytes);
        }
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod draft_stash_tests {
    use super::*;

    fn prompt(pane_id: u16, text: &str) -> InlineAgentPrompt {
        let mut field = TextField::default();
        field.set_text(text);
        InlineAgentPrompt {
            pane_id,
            field,
            target_agent: None,
            attach_error_ctx: false,
            continue_available: false,
            continue_session: false,
            is_remote: false,
        }
    }

    #[test]
    fn take_active_for_pane_stashes_mismatched_nonempty_draft_instead_of_dropping_it() {
        let mut state = InlineAgentState {
            active: Some(prompt(7, "keep this draft")),
            ..Default::default()
        };
        assert!(state.take_active_for_pane(9).is_none());
        assert!(state.active.is_none());
        assert_eq!(state.stashed.len(), 1);
        assert_eq!(state.stashed[0].pane_id, 7);
        assert_eq!(state.stashed[0].field.text(), "keep this draft");

        // 同一窗格新的非空草稿替换旧暂存，保持每个 pane 只有一份。
        state.active = Some(prompt(7, "newer"));
        assert!(state.take_active_for_pane(9).is_none());
        assert_eq!(state.stashed.len(), 1);
        assert_eq!(state.stashed[0].field.text(), "newer");

        // 空/纯空白草稿直接丢弃，不进入 stashed。
        state.active = Some(prompt(8, "   "));
        assert!(state.take_active_for_pane(9).is_none());
        assert!(state.stashed.iter().all(|p| p.pane_id != 8));

        // 匹配当前窗格的草稿原样取出，不额外归档。
        state.active = Some(prompt(9, "mine"));
        let taken = state.take_active_for_pane(9).expect("matching draft");
        assert_eq!(taken.pane_id, 9);
        assert_eq!(taken.field.text(), "mine");
        assert!(state.stashed.iter().all(|p| p.pane_id != 9));
    }

    #[test]
    fn sync_running_pane_tracks_grace_window_busy_and_prompt_return() {
        let mut state = InlineAgentState::default();
        let t0 = std::time::Instant::now();
        state.mark_running(3, t0);

        // 启动宽限期内尚未切到前台子进程时仍视为运行中。
        assert!(state.sync_running_pane(3, false, true, t0 + std::time::Duration::from_millis(200)));
        // 变为忙碌后记录 seen_busy。
        assert!(state.sync_running_pane(3, false, false, t0 + std::time::Duration::from_millis(300)));
        assert!(state.running_panes[0].seen_busy);
        // 回到空闲提示符后立即清除。
        assert!(!state.sync_running_pane(3, false, true, t0 + std::time::Duration::from_millis(400)));
        assert!(state.running_panes.is_empty());

        // 若始终未进入忙碌态，超过 2s 宽限期自动过期清除。
        state.mark_running(4, t0);
        assert!(state.sync_running_pane(4, false, true, t0 + std::time::Duration::from_millis(1900)));
        assert!(!state.sync_running_pane(4, false, true, t0 + std::time::Duration::from_secs(2)));
        assert!(state.running_panes.is_empty());

        // 已退出立即清除。
        state.mark_running(5, t0);
        assert!(!state.sync_running_pane(5, true, false, t0 + std::time::Duration::from_millis(10)));
        assert!(state.running_panes.is_empty());
    }
}
