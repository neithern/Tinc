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

/// 终端命令行内浮动的 `?` / `？` 无交互 Agent 指令编辑态。
pub(crate) struct InlineAgentPrompt {
    /// 绑定的终端窗格 ID。
    pub pane_id: u16,
    /// 行内指令输入框（支持单行/多行文本、选区、IME 与 `↑`/`↓` 历史翻阅）。
    pub field: TextField,
    /// 当前选中的目标 Agent（`None` 表示本机未检测到任何已安装 Agent）。
    pub target_agent: Option<AgentKind>,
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
    fn sync_continue_state(&mut self, available: bool, default_on: bool) {
        if !available {
            self.continue_available = false;
            self.continue_session = false;
        } else if !self.continue_available {
            self.continue_available = true;
            self.continue_session = default_on;
        }
    }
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
    /// 每个窗格最近一次显式选择或提交的 `(pane_id, agent_kind)`，后续在同一窗格呼出快捷指令时优先沿用。
    pub pane_agents: Vec<(u16, AgentKind)>,
    /// 每个窗格最近一次通过快捷指令提交的 `(pane_id, agent_kind, cwd)`，用于同窗格同目录自动续接对话。
    pub pane_sessions: Vec<(u16, AgentKind, Vec<u8>)>,
    /// 当前处于 Shell Vi 模式 `Esc` 后抑制态的 `pane_id` 集合（空提示符按 `Esc` 后屏蔽单字符 `?`，
    /// 避免截获 `Esc -> ?` Vi 反向搜索历史；回到插入态或提交/中止命令时自动清除）。
    pub vi_esc_panes: Vec<u16>,
    /// 窗口最近一次获得系统焦点的时间戳，用于识别「点击终端激活窗口」时不误收起/失焦行内输入框。
    pub last_window_focus_at: Option<std::time::Instant>,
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

    /// 返回指定窗格上一次选择过的目标 Agent（若有）。
    pub(crate) fn pane_agent(&self, pane_id: u16) -> Option<AgentKind> {
        self.pane_agents
            .iter()
            .find_map(|&(id, kind)| (id == pane_id).then_some(kind))
    }

    /// 记录指定窗格最近一次选择的目标 Agent（同一窗格仅保留最新一条）。
    pub(crate) fn record_pane_agent(&mut self, pane_id: u16, kind: AgentKind) {
        if let Some(entry) = self.pane_agents.iter_mut().find(|(id, _)| *id == pane_id) {
            entry.1 = kind;
        } else {
            self.pane_agents.push((pane_id, kind));
        }
    }

    /// 清除指定窗格记录的目标 Agent。
    pub(crate) fn clear_pane_agent(&mut self, pane_id: u16) {
        self.pane_agents.retain(|(id, _)| *id != pane_id);
    }

    /// 判断指定窗格在当前 `(agent_kind, cwd)` 下是否存在可续接的上一轮快捷指令会话。
    pub(crate) fn can_continue_pane(&self, pane_id: u16, kind: AgentKind, cwd: &[u8]) -> bool {
        kind.supports_headless_continue()
            && self
                .pane_sessions
                .iter()
                .any(|(id, k, c)| *id == pane_id && *k == kind && c.as_slice() == cwd)
    }

    /// 记录指定窗格最近一次通过快捷指令提交的 `(agent_kind, cwd)`（同一窗格仅保留最新一条）。
    pub(crate) fn record_pane_session(&mut self, pane_id: u16, kind: AgentKind, cwd: Vec<u8>) {
        if let Some(entry) = self.pane_sessions.iter_mut().find(|(id, _, _)| *id == pane_id) {
            entry.1 = kind;
            entry.2 = cwd;
        } else {
            self.pane_sessions.push((pane_id, kind, cwd));
        }
    }

    /// 清除指定窗格记录的快捷指令续接上下文。
    pub(crate) fn clear_pane_session(&mut self, pane_id: u16) {
        self.pane_sessions.retain(|(id, _, _)| *id != pane_id);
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

/// 远端 SSH/容器窗格允许切换的 CLI Agent 全量位掩码（排除仅本机可用的独立 `acp-tty`）。
const REMOTE_AGENTS_MASK: u32 = ((1u32 << AgentKind::ALL.len()) - 1) & !AgentKind::DshTty.bit();

/// 根据用户配置的默认 Agent 与本机已安装位掩码解析本地窗格初始目标 Agent。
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

/// 解析远端 SSH/容器窗格的初始目标 Agent：
/// 优先尊重用户配置的默认 Agent（若设为仅本机的 `DshTty` 则自动映射为远端标准 `Dsh`），
/// 其次回退本机首个已安装 CLI Agent，最后兜底 `Claude`。
pub(crate) fn resolve_remote_target_agent(
    preferred: Option<AgentKind>,
    installed_mask: u32,
) -> AgentKind {
    preferred
        .map(|k| if k == AgentKind::DshTty { AgentKind::Dsh } else { k })
        .or_else(|| first_agent_in_mask(installed_mask & REMOTE_AGENTS_MASK))
        .unwrap_or(AgentKind::Claude)
}

/// 按 [`AgentKind::ALL`] 顺序在已安装 Agent 集合中循环切换至下一项。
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
    if !after.trim().is_empty() && !after.starts_with("  ") {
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
        // 常见现代 Shell 提示符专属符号（Starship / Oh-My-Zsh / Pure / Powerlevel10k / Fish 等）
        '❯' | '➜' | 'λ' | '›' | '»' | '▸' | '▶' | '→' => has_trailing_space || has_osc133_prompt,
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

/// 判断用户自定义 `extra_args` 是否请求了机器可读格式（JSON / stream-json 等），此时跳过 `md-render` 管道。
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

/// 为行内 `?` Agent 无交互命令按需接入 `acp-tty md-render`（返回 `(最终命令, 是否已接入)`）。
///
/// - 本地窗格：拼接 `| <acp-tty> md-render` 管道；
/// - 远端 SSH/容器窗格：当启用 `remote_md_render` 且本机存在 `acp-tty` 时，使用私有 OSC 7502
///   起止定界符包裹命令，由本地 `tinc-pty` 旁路拉起 `acp-tty md-render --tty` 流式渲染；
/// - 已经走独立 `acp-tty` 或用户 `extra_args` 指定 JSON 等机器格式时跳过。
pub(crate) fn wrap_inline_md_render(
    cmd: &str,
    is_remote: bool,
    remote_md_render: bool,
    extra_args: &str,
    acp_tty_exe: Option<&std::path::Path>,
) -> (String, bool) {
    if cmd.contains("acp-tty ")
        || cmd.contains("acp-tty' ")
        || extra_args_requests_machine_output(extra_args)
    {
        return (cmd.to_owned(), false);
    }
    let Some(exe) = acp_tty_exe else {
        return (cmd.to_owned(), false);
    };
    if is_remote {
        if !remote_md_render {
            return (cmd.to_owned(), false);
        }
        return (
            format!(
                "printf '\\033]7502;md=start\\007'; {cmd}; printf '\\033]7502;md=end\\007'"
            ),
            true,
        );
    }
    let exe_token = crate::paths::shell_quote_path(exe);
    (format!("{cmd} | {exe_token} md-render"), true)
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
    /// 判断指定 Agent 在本机是否已安装（合并位掩码缓存与设置页探测列表）。
    pub(crate) fn is_agent_locally_installed(&self, kind: AgentKind) -> bool {
        (self.installed_agents_mask & kind.bit()) != 0
            || self.settings.installed_agents.iter().any(|(k, _)| *k == kind)
    }

    /// 返回当前已知的本机已安装 Agent 位掩码（兼顾设置页最新探测列表）。
    pub(crate) fn effective_installed_agents_mask(&self) -> u32 {
        self.installed_agents_mask
            | crate::agent::installed_agents_mask(&self.settings.installed_agents)
    }

    /// 提取当前活动窗格的前台状态（存活、替代屏幕、前台命令运行、活跃 Agent 窗格）。
    fn active_pane_inline_agent_flags(&self, tab: &TermTab) -> (bool, bool, bool, bool) {
        let tab_alive = tab.ended.is_none() && !self.crashed;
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
        self.shortcuts
            .chord(super::shortcuts::ShortcutAction::OpenInlineAgent)
            .is_some()
    }

    /// 判断当前终端状态是否满足呼出行内 `?` / `？` Agent 快捷指令的全部守卫条件。
    pub(crate) fn can_trigger_inline_agent(&self) -> bool {
        let Some(tab) = self.tabs.get(self.active) else {
            return false;
        };
        let (tab_alive, alt_screen, command_running, is_active_agent_pane) =
            self.active_pane_inline_agent_flags(tab);
        let cursor_abs_line = tab.history.1 + u64::from(tab.cursor.row);
        let has_osc133_prompt = tab.blocks.last().is_some_and(|b| {
            (b.prompt == cursor_abs_line || b.command == cursor_abs_line)
                && b.output.is_none()
                && !b.running()
        });
        let line_text = tab
            .rows
            .get(usize::from(tab.cursor.row))
            .map(|l| winc_pty::strip_ansi(l.trimmed()))
            .unwrap_or_default();
        let on_empty_prompt = is_empty_prompt_line(
            &line_text,
            usize::from(tab.cursor.col),
            has_osc133_prompt,
        );
        let has_custom_shortcut = self.has_custom_inline_agent_shortcut();
        let vi_esc_suppressed = self.inline_agent.is_vi_esc_suppressed(tab.id);
        should_trigger_inline_agent(
            self.prefs.inline_agent_enabled,
            has_custom_shortcut,
            self.focus,
            self.settings.open,
            self.confirm.is_some(),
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
        let Some(tab) = self.tabs.get(self.active) else {
            return false;
        };
        let (tab_alive, alt_screen, command_running, is_active_agent_pane) =
            self.active_pane_inline_agent_flags(tab);
        should_open_inline_agent_via_shortcut(
            self.prefs.inline_agent_enabled,
            self.focus,
            self.settings.open,
            self.confirm.is_some(),
            tab_alive,
            alt_screen,
            command_running,
            is_active_agent_pane,
        )
    }

    /// 判断指定目标 Agent 当前是否允许展示并切换「续接 / 新对话」按钮（支持无交互续接且 `extra_args` 无冲突参数）。
    pub(super) fn can_toggle_continue(&self, target: Option<AgentKind>) -> bool {
        !extra_args_has_session_flag(&self.prefs.inline_agent_extra_args)
            && target.is_some_and(AgentKind::supports_headless_continue)
    }

    /// 判断指定窗格在当前偏好、附加参数与 `(agent_kind, cwd)` 下是否应默认开启续接对话。
    pub(super) fn default_continue_session(
        &self,
        pane_id: u16,
        target: Option<AgentKind>,
        cwd: &[u8],
    ) -> bool {
        self.prefs.inline_agent_continue
            && self.can_toggle_continue(target)
            && target.is_some_and(|k| self.inline_agent.can_continue_pane(pane_id, k, cwd))
    }

    /// 清理残余组合输入状态并将焦点切换至行内 Agent 输入框。
    fn focus_inline_agent(&mut self) {
        self.preedit.clear();
        self.preedit_cursor = None;
        self.ime.field_preedit.clear();
        self.set_focus(Focus::InlineAgent);
        self.reset_blink();
        self.request_redraw();
    }

    /// 在当前活动窗格的光标处打开行内 `?` / `？` Agent 快捷指令输入框；
    /// 若该窗格此前有未提交的非空草稿，则直接恢复该草稿。
    pub(crate) fn open_inline_agent(&mut self) {
        if let Some(tab) = self.tabs.get_mut(self.active)
            && tab.scroll > 0
        {
            tab.set_scroll_position(0.0);
        }
        let Some(tab) = self.tabs.get(self.active) else {
            return;
        };
        let pane_id = tab.id;
        let cwd = tab.cwd.clone();
        let is_remote = super::ipc_ops::is_remote_or_container_pane(tab);
        let has_recent_failed_block = self.prefs.inline_agent_attach_error_context
            && tab
                .blocks
                .iter()
                .rev()
                .find(|b| b.exit.is_some())
                .is_some_and(|b| b.exit.is_some_and(|code| code != 0));
        if !is_remote {
            self.ensure_installed_agents_probed();
        }
        let mut prompt = if let Some(mut active) = self
            .inline_agent
            .active
            .take()
            .filter(|p| p.pane_id == pane_id)
        {
            let avail = self.can_toggle_continue(active.target_agent);
            let default_on = self.default_continue_session(pane_id, active.target_agent, &cwd);
            active.is_remote = is_remote;
            active.attach_error_ctx = has_recent_failed_block;
            active.sync_continue_state(avail, default_on);
            active
        } else if let Some(idx) = self
            .inline_agent
            .stashed
            .iter()
            .position(|p| p.pane_id == pane_id)
        {
            let mut restored = self.inline_agent.stashed.remove(idx);
            let avail = self.can_toggle_continue(restored.target_agent);
            let default_on = self.default_continue_session(pane_id, restored.target_agent, &cwd);
            restored.is_remote = is_remote;
            restored.attach_error_ctx = has_recent_failed_block;
            restored.sync_continue_state(avail, default_on);
            restored
        } else {
            let mask = self.effective_installed_agents_mask();
            let preferred = self
                .inline_agent
                .pane_agent(pane_id)
                .or(self.prefs.default_agent);
            let target_agent = if is_remote {
                Some(resolve_remote_target_agent(preferred, mask))
            } else {
                resolve_initial_target_agent(preferred, mask)
            };
            let continue_available = self.can_toggle_continue(target_agent);
            let continue_session = self.default_continue_session(pane_id, target_agent, &cwd);
            let mut field = TextField::default();
            field.set_history(self.inline_agent.history.iter().cloned());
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
        // 若草稿是在探测完成前打开/暂存的，恢复时用最新已安装位掩码补解析目标，
        // 避免把“探测中”误当成“没有安装任何 Agent”。
        if prompt.target_agent.is_none() {
            let preferred = self
                .inline_agent
                .pane_agent(pane_id)
                .or(self.prefs.default_agent);
            let mask = self.effective_installed_agents_mask();
            prompt.target_agent = if is_remote {
                Some(resolve_remote_target_agent(preferred, mask))
            } else {
                resolve_initial_target_agent(preferred, mask)
            };
            let avail = self.can_toggle_continue(prompt.target_agent);
            let default_on = self.default_continue_session(pane_id, prompt.target_agent, &cwd);
            prompt.sync_continue_state(avail, default_on);
        }
        self.inline_agent.clear_vi_esc(pane_id);
        self.inline_agent.active = Some(prompt);
        self.focus_inline_agent();
    }

    /// 显式取消并清空当前活动窗格的行内 Agent 快捷指令输入框，恢复终端焦点。
    pub(crate) fn cancel_inline_agent(&mut self) {
        let active_pane = self.tabs.get(self.active).map(|t| t.id);
        let removed_active = self.inline_agent.active.take();
        if let Some(pane_id) = removed_active.as_ref().map(|p| p.pane_id).or(active_pane) {
            self.inline_agent.stashed.retain(|p| p.pane_id != pane_id);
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
            .inline_agent
            .active
            .as_ref()
            .is_some_and(|p| p.field.text().trim().is_empty());
        if is_empty {
            self.inline_agent.active = None;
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
            .inline_agent
            .active
            .as_ref()
            .is_some_and(|p| p.field.text().trim().is_empty())
        {
            self.cancel_inline_agent();
        }
    }

    /// 切换标签、分屏或焦点离开时暂存当前行内指令：非空草稿按 `pane_id` 保留，空草稿直接丢弃。
    pub(crate) fn stash_inline_agent_for_switch(&mut self) {
        let Some(prompt) = self.inline_agent.active.take() else {
            if self.focus == Focus::InlineAgent {
                self.ime.field_preedit.clear();
                self.set_focus(Focus::Terminal);
            }
            return;
        };
        let pane_id = prompt.pane_id;
        self.inline_agent.stashed.retain(|p| p.pane_id != pane_id);
        if !prompt.field.text().trim().is_empty() {
            self.inline_agent.stashed.push(prompt);
        }
        self.ime.field_preedit.clear();
        if self.focus == Focus::InlineAgent {
            self.set_focus(Focus::Terminal);
        }
        self.request_redraw();
    }

    /// 切回某标签或分屏后，若当前活动窗格存在暂存草稿且无弹窗/查找/重命名遮挡，则自动恢复行内编辑态。
    pub(crate) fn restore_inline_agent_for_active_pane(&mut self) {
        if self.settings.open
            || self.confirm.is_some()
            || self.find.is_some()
            || self.global_find.is_some()
            || self.rename.is_some()
        {
            return;
        }
        let Some(tab) = self.tabs.get(self.active) else {
            return;
        };
        if tab.ended.is_some() || self.crashed {
            return;
        }
        let pane_id = tab.id;
        let cwd = tab.cwd.clone();
        if let Some(target) = self
            .inline_agent
            .active
            .as_ref()
            .filter(|p| p.pane_id == pane_id)
            .map(|p| p.target_agent)
        {
            let avail = self.can_toggle_continue(target);
            let default_on = self.default_continue_session(pane_id, target, &cwd);
            if let Some(active) = self.inline_agent.active.as_mut() {
                active.sync_continue_state(avail, default_on);
            }
            if self.focus != Focus::InlineAgent {
                self.focus_inline_agent();
            }
            return;
        }
        let Some(idx) = self
            .inline_agent
            .stashed
            .iter()
            .position(|p| p.pane_id == pane_id)
        else {
            return;
        };
        let mut prompt = self.inline_agent.stashed.remove(idx);
        let avail = self.can_toggle_continue(prompt.target_agent);
        let default_on = self.default_continue_session(pane_id, prompt.target_agent, &cwd);
        prompt.sync_continue_state(avail, default_on);
        self.inline_agent.active = Some(prompt);
        self.focus_inline_agent();
    }

    /// 窗格关闭或进程退出时彻底清理该窗格挂载/暂存的行内指令、续接记录与 Vi `Esc` 抑制态。
    pub(crate) fn discard_inline_agent_for_pane(&mut self, pane_id: u16) {
        self.inline_agent.clear_vi_esc(pane_id);
        self.inline_agent.clear_pane_agent(pane_id);
        self.inline_agent.clear_pane_session(pane_id);
        self.inline_agent.stashed.retain(|p| p.pane_id != pane_id);
        if self
            .inline_agent
            .active
            .as_ref()
            .is_some_and(|p| p.pane_id == pane_id)
        {
            self.inline_agent.active = None;
            self.ime.field_preedit.clear();
            if self.focus == Focus::InlineAgent {
                self.set_focus(Focus::Terminal);
            }
            self.request_redraw();
        }
    }

    /// 后端崩溃时清空全部窗格的活动与暂存行内指令、续接记录及 Vi `Esc` 抑制态。
    pub(crate) fn clear_all_inline_agents(&mut self) {
        self.inline_agent.vi_esc_panes.clear();
        self.inline_agent.pane_agents.clear();
        self.inline_agent.pane_sessions.clear();
        self.inline_agent.stashed.clear();
        if self.inline_agent.active.take().is_some() {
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

    /// 返回当前活动行内快捷指令可选的目标 Agent 位掩码（远端窗格为全部标准 CLI Agent，本地为已安装集合）。
    pub(crate) fn inline_agent_target_mask(&self) -> u32 {
        if self
            .inline_agent
            .active
            .as_ref()
            .is_some_and(|p| p.is_remote)
        {
            REMOTE_AGENTS_MASK
        } else {
            self.effective_installed_agents_mask()
        }
    }

    /// 将当前活动行内快捷指令的目标 Agent 切换为 `next`，并按新 Agent 重算续接切换状态。
    pub(crate) fn set_inline_agent_target(&mut self, next: AgentKind) {
        let Some(pane_id) = self.inline_agent.active.as_ref().map(|p| p.pane_id) else {
            return;
        };
        let cwd = self
            .pane_by_id(pane_id)
            .map(|t| t.cwd.clone())
            .unwrap_or_default();
        let avail = self.can_toggle_continue(Some(next));
        let default_on = self.default_continue_session(pane_id, Some(next), &cwd);
        self.inline_agent.record_pane_agent(pane_id, next);
        if let Some(prompt) = self.inline_agent.active.as_mut() {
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

    /// 在目标 Agent 列表中循环切换本次行内指令的 Agent（`Tab`）。
    /// 远端窗格允许在全部标准 CLI Agent 间自由切换；本地窗格仅在已安装 Agent 间切换。
    pub(crate) fn cycle_inline_agent_target(&mut self) {
        let mask = self.inline_agent_target_mask();
        let current_target = match self.inline_agent.active.as_ref() {
            Some(p) => p.target_agent,
            None => return,
        };
        let Some(next) = next_installed_agent(mask, current_target) else {
            return;
        };
        self.set_inline_agent_target(next);
    }

    /// 在行内快捷指令中一键切换本次提交是「续接上次对话」还是「新对话」。
    pub(crate) fn toggle_inline_agent_continue(&mut self) {
        if let Some(prompt) = self.inline_agent.active.as_mut()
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

    /// 生成当前「Agent」设置页实时展示的无交互命令模板预览（供视图绘制与一键复制共用）。
    pub(crate) fn current_inline_agent_preview(&self) -> String {
        let mask = self.effective_installed_agents_mask();
        let kind = resolve_initial_target_agent(self.prefs.default_agent, mask)
            .unwrap_or(AgentKind::Claude);
        let extra = if self.focus == Focus::SettingsAgentArgs {
            self.settings.agent_extra_args.text()
        } else {
            self.prefs.inline_agent_extra_args.as_str()
        };
        crate::agent::headless_command_preview(
            kind,
            self.prefs.inline_agent_permission,
            extra,
        )
    }

    /// 将非空指令记入历史，按需附带上一条 OSC 133 失败命令上下文，解析 Agent 可执行文件并定向发送至绑定窗格执行。
    pub(crate) fn submit_inline_agent(&mut self) {
        let Some(prompt) = self.inline_agent.active.as_ref() else {
            return;
        };
        let text = prompt.field.text().trim().to_owned();
        if text.is_empty() {
            return;
        }
        let pane_id = prompt.pane_id;
        let target = prompt.target_agent;
        let attach_error_ctx = prompt.attach_error_ctx;
        let continue_session = prompt.continue_session;
        let is_remote = prompt.is_remote;
        if target.is_none() && !is_remote && !self.agents_probed {
            self.ensure_installed_agents_probed();
            return;
        }
        // 提交时用最新安装位掩码兜底，覆盖“目标为空、但探测结果已经在本帧写入”的窗口。
        let kind = target.or_else(|| {
            let preferred = self
                .inline_agent
                .pane_agent(pane_id)
                .or(self.prefs.default_agent);
            let mask = self.effective_installed_agents_mask();
            if is_remote {
                Some(resolve_remote_target_agent(preferred, mask))
            } else {
                resolve_initial_target_agent(preferred, mask)
            }
        });
        let Some(kind) = kind else {
            self.cancel_inline_agent();
            self.notify_no_installed_agent();
            return;
        };
        let failed_ctx = if attach_error_ctx && self.prefs.inline_agent_attach_error_context {
            self.pane_by_id(pane_id)
                .and_then(extract_last_failed_block_context)
        } else {
            None
        };
        let final_prompt = compose_inline_prompt(&text, failed_ctx.as_deref());
        push_inline_agent_history(&mut self.inline_agent.history, &text);
        let pane_ctx = self
            .pane_by_id(pane_id)
            .map(|t| (t.cwd.clone(), t.modes.has(Modes::BRACKETED_PASTE)));
        let base_cmd = resolve_headless_command(
            kind,
            is_remote,
            &final_prompt,
            self.prefs.inline_agent_permission,
            &self.prefs.inline_agent_extra_args,
            continue_session,
        );
        let acp_tty_exe = crate::agent::resolve_acp_tty_binary();
        let (cmd, _piped_md_render) = wrap_inline_md_render(
            &base_cmd,
            is_remote,
            self.prefs.remote_md_render,
            &self.prefs.inline_agent_extra_args,
            acp_tty_exe.as_deref(),
        );
        self.cancel_inline_agent();
        // 始终定向发送到绑定窗格，避免广播模式下将单窗格 `?` 指令误群发到其他分屏。
        if let Some((cwd, bracketed_paste)) = pane_ctx {
            let bytes = encode_inline_submit_bytes(&cmd, bracketed_paste);
            self.inline_agent.record_pane_agent(pane_id, kind);
            if kind.supports_headless_continue() {
                self.inline_agent.record_pane_session(pane_id, kind, cwd);
            }
            self.send_bytes_to_pane(pane_id, bytes);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_trigger_guard_rejects_alt_screen_active_agent_and_non_empty_line() {
        // 全部条件满足：允许触发
        assert!(should_trigger_inline_agent(
            true,
            false,
            Focus::Terminal,
            false,
            false,
            true,
            false,
            false,
            false,
            true,
            false
        ));
        // 禁用快捷指令总开关
        assert!(!should_trigger_inline_agent(
            false,
            false,
            Focus::Terminal,
            false,
            false,
            true,
            false,
            false,
            false,
            true,
            false
        ));
        // 已绑定自定义快捷键时，行首 `?` 自动失效
        assert!(!should_trigger_inline_agent(
            true,
            true,
            Focus::Terminal,
            false,
            false,
            true,
            false,
            false,
            false,
            true,
            false
        ));
        // 焦点不在终端
        assert!(!should_trigger_inline_agent(
            true,
            false,
            Focus::Find,
            false,
            false,
            true,
            false,
            false,
            false,
            true,
            false
        ));
        // 替代屏幕（vim / less / htop / TUI）禁止触发
        assert!(!should_trigger_inline_agent(
            true,
            false,
            Focus::Terminal,
            false,
            false,
            true,
            true,
            false,
            false,
            true,
            false
        ));
        // 前台命令正在运行（如 python3 REPL / cat）禁止触发
        assert!(!should_trigger_inline_agent(
            true,
            false,
            Focus::Terminal,
            false,
            false,
            true,
            false,
            true,
            false,
            true,
            false
        ));
        // 活跃 Agent 窗格（如 Claude Code）禁止劫持内置 `!`
        assert!(!should_trigger_inline_agent(
            true,
            false,
            Focus::Terminal,
            false,
            false,
            true,
            false,
            false,
            true,
            true,
            false
        ));
        // 非空命令行中间禁止误触发
        assert!(!should_trigger_inline_agent(
            true,
            false,
            Focus::Terminal,
            false,
            false,
            true,
            false,
            false,
            false,
            false,
            false
        ));
        // Shell Vi 模式刚按过 Esc（抑制态）禁止单字符 `?` 触发，透传给 Shell 执行 `Esc -> ?` 反向搜索
        assert!(!should_trigger_inline_agent(
            true,
            false,
            Focus::Terminal,
            false,
            false,
            true,
            false,
            false,
            false,
            true,
            true
        ));
    }

    #[test]
    fn vi_esc_suppression_state_machine_handles_esc_reset_and_alt_screen() {
        use winit::keyboard::{Key, NamedKey};
        let mut state = InlineAgentState::default();
        let pane_id = 7u16;

        // 1. 替代屏幕下按 Esc 绝不置位抑制态
        let esc_action =
            classify_vi_esc_key(&Key::Named(NamedKey::Escape), None, false, false, false, false);
        assert_eq!(esc_action, ViEscAction::Suppress);
        state.apply_vi_esc_action(pane_id, true, esc_action);
        assert!(!state.is_vi_esc_suppressed(pane_id));

        // 2. 普通终端下按裸 Esc 置位，屏蔽 `?` 触发
        state.apply_vi_esc_action(pane_id, false, esc_action);
        assert!(state.is_vi_esc_suppressed(pane_id));
        assert!(!should_trigger_inline_agent(
            true,
            false,
            Focus::Terminal,
            false,
            false,
            true,
            false,
            false,
            false,
            true,
            state.is_vi_esc_suppressed(pane_id),
        ));

        // 3. 在 Vi Normal 下按 `?` 或 `j`/`k` 保持抑制态不误清
        let q_action = classify_vi_esc_key(
            &Key::Character("?".into()),
            Some('/'),
            false,
            false,
            false,
            true,
        );
        assert_eq!(q_action, ViEscAction::Keep);
        state.apply_vi_esc_action(pane_id, false, q_action);
        assert!(state.is_vi_esc_suppressed(pane_id));

        // 4. 按 `i` / `a` / `Enter` / `Ctrl+C` / `Ctrl+D` / `Ctrl+U` 均正确复位并恢复 `?`
        for (key, base, ctrl, shift) in [
            (Key::Character("i".into()), Some('i'), false, false),
            (Key::Character("a".into()), Some('a'), false, false),
            (Key::Character("I".into()), Some('i'), false, true),
            (Key::Named(NamedKey::Enter), None, false, false),
            (Key::Character("c".into()), Some('c'), true, false),
            (Key::Character("d".into()), Some('d'), true, false),
            (Key::Character("u".into()), Some('u'), true, false),
        ] {
            state.mark_vi_esc(pane_id);
            let act = classify_vi_esc_key(&key, base, ctrl, false, false, shift);
            assert_eq!(act, ViEscAction::Clear);
            state.apply_vi_esc_action(pane_id, false, act);
            assert!(!state.is_vi_esc_suppressed(pane_id));
            assert!(should_trigger_inline_agent(
                true,
                false,
                Focus::Terminal,
                false,
                false,
                true,
                false,
                false,
                false,
                true,
                state.is_vi_esc_suppressed(pane_id),
            ));
        }

        // 5. Ctrl+Shift+C 不应误判为裸 Ctrl+C 复位
        assert_eq!(
            classify_vi_esc_key(
                &Key::Character("C".into()),
                Some('c'),
                true,
                false,
                false,
                true
            ),
            ViEscAction::Keep
        );

        // 6. IME 单字符提交安全复位（`i`/`a`/`o`/`s`/`c` 及大写），多字符或不相关字符不误清
        assert!(is_vi_insert_trigger_text("i"));
        assert!(is_vi_insert_trigger_text("A"));
        assert!(!is_vi_insert_trigger_text("?"));
        assert!(!is_vi_insert_trigger_text("in"));
    }

    #[test]
    fn shortcut_open_guard_respects_master_switch_and_bypasses_empty_prompt_and_vi_esc() {
        // 总开关开启时，即使不在空行或处于 vi_esc 抑制态，自定义快捷键仍可唤起
        assert!(should_open_inline_agent_via_shortcut(
            true,
            Focus::Terminal,
            false,
            false,
            true,
            false,
            false,
            false
        ));
        // 总开关关闭时，自定义快捷键同步停用
        assert!(!should_open_inline_agent_via_shortcut(
            false,
            Focus::Terminal,
            false,
            false,
            true,
            false,
            false,
            false
        ));
        // 替代屏幕、前台命令运行中、活跃 Agent 窗格、设置页/确认弹窗打开时仍禁止唤起
        assert!(!should_open_inline_agent_via_shortcut(
            true,
            Focus::Terminal,
            false,
            false,
            true,
            true,
            false,
            false
        ));
        assert!(!should_open_inline_agent_via_shortcut(
            true,
            Focus::Terminal,
            false,
            false,
            true,
            false,
            true,
            false
        ));
        assert!(!should_open_inline_agent_via_shortcut(
            true,
            Focus::Terminal,
            false,
            false,
            true,
            false,
            false,
            true
        ));
        assert!(!should_open_inline_agent_via_shortcut(
            true,
            Focus::Terminal,
            true,
            false,
            true,
            false,
            false,
            false
        ));
        assert!(!should_open_inline_agent_via_shortcut(
            true,
            Focus::Find,
            false,
            false,
            true,
            false,
            false,
            false
        ));
    }

    #[test]
    fn empty_prompt_line_detects_prompts_and_rejects_mid_command_bang() {
        assert!(is_empty_prompt_line("", 0, false));
        assert!(is_empty_prompt_line("user@mac ~/Tinc % ", 18, true));
        // `Line::trimmed()` 裁掉行尾空格后 `cursor_col > before_cols` 仍应识别为空提示符
        assert!(is_empty_prompt_line("user@mac ~/Tinc %", 18, false));
        assert!(is_empty_prompt_line("$", 2, false));
        assert!(is_empty_prompt_line("~/Tinc ❯ ", 9, false));
        // 带右侧 RPROMPT（如时间/Git 分支）时，光标与右侧提示符间隔 ≥2 空格仍应识别为空提示符
        assert!(is_empty_prompt_line(
            "nanling ~/Projects/git/Tinc ❯                    17:59:35",
            30,
            true
        ));
        assert!(is_empty_prompt_line("$ ", 2, false));
        assert!(is_empty_prompt_line("PS C:\\Users\\dev> ", 17, false));

        // 普通命令中间绝不误触发
        assert!(!is_empty_prompt_line("user@mac ~/Tinc % echo foo", 26, true));
        assert!(!is_empty_prompt_line("user@mac ~/Tinc % git commit -m ", 32, true));
        // 重定向 `echo > ` 不应被误判为提示符
        assert!(!is_empty_prompt_line("user@mac ~/Tinc % echo > ", 25, false));
        // `echo $` 末尾无空格不应被误判为提示符
        assert!(!is_empty_prompt_line("user@mac ~/Tinc % echo $", 24, false));
        // 光标退回提示符后但右侧已有命令文本，不触发
        assert!(!is_empty_prompt_line("user@mac ~/Tinc % ls -la", 18, true));
    }

    #[test]
    fn trigger_text_and_double_question_escape_match_only_question_marks() {
        assert!(is_inline_agent_trigger_text("?"));
        assert!(is_inline_agent_trigger_text("？"));
        // 未按 Shift 的 `/` 与旧触发符 `!` 绝不触发
        assert!(!is_inline_agent_trigger_text("/"));
        assert!(!is_inline_agent_trigger_text("!"));
        assert!(!is_inline_agent_trigger_text("！"));

        assert!(should_escape_with_question(true, true, "?"));
        assert!(should_escape_with_question(true, true, "？"));
        assert!(!should_escape_with_question(true, true, "/"));
        assert!(!should_escape_with_question(true, true, "!"));
        assert!(!should_escape_with_question(false, true, "?"));
        assert!(!should_escape_with_question(true, false, "?"));
        assert!(!should_escape_with_question(true, true, "a"));
    }

    #[test]
    fn next_installed_agent_cycles_and_wraps_around() {
        let mask = AgentKind::Claude.bit() | AgentKind::Codex.bit() | AgentKind::GrokBuild.bit();
        assert_eq!(next_installed_agent(0, None), None);
        assert_eq!(next_installed_agent(mask, None), Some(AgentKind::Claude));
        assert_eq!(
            next_installed_agent(mask, Some(AgentKind::Claude)),
            Some(AgentKind::Codex)
        );
        assert_eq!(
            next_installed_agent(mask, Some(AgentKind::Codex)),
            Some(AgentKind::GrokBuild)
        );
        assert_eq!(
            next_installed_agent(mask, Some(AgentKind::GrokBuild)),
            Some(AgentKind::Claude)
        );
    }

    #[test]
    fn resolve_initial_target_agent_falls_back_when_preferred_missing() {
        let mask = AgentKind::Codex.bit() | AgentKind::Agy.bit();
        assert_eq!(
            resolve_initial_target_agent(Some(AgentKind::Agy), mask),
            Some(AgentKind::Agy)
        );
        assert_eq!(
            resolve_initial_target_agent(Some(AgentKind::Claude), mask),
            Some(AgentKind::Codex)
        );
        assert_eq!(resolve_initial_target_agent(None, mask), Some(AgentKind::Codex));
        assert_eq!(resolve_initial_target_agent(Some(AgentKind::Claude), 0), None);
    }

    #[test]
    fn resolve_remote_target_agent_honors_preferred_even_when_local_differs() {
        let local_only_claude = AgentKind::Claude.bit();
        // 远端窗格优先尊重用户配置的默认 Agent，不受本机安装集合限制
        assert_eq!(
            resolve_remote_target_agent(Some(AgentKind::Codex), local_only_claude),
            AgentKind::Codex
        );
        // 未指定默认 Agent 时回退到本机首个已安装，再兜底 Claude
        assert_eq!(
            resolve_remote_target_agent(None, AgentKind::OpenCode.bit()),
            AgentKind::OpenCode
        );
        assert_eq!(resolve_remote_target_agent(None, 0), AgentKind::Claude);
        // 仅本机可用的 DshTty 在远端窗格自动映射为标准 Dsh，且不包含在远端循环掩码中
        assert_eq!(
            resolve_remote_target_agent(Some(AgentKind::DshTty), AgentKind::DshTty.bit()),
            AgentKind::Dsh
        );
        assert_eq!(
            resolve_remote_target_agent(None, AgentKind::DshTty.bit()),
            AgentKind::Claude
        );
        assert_eq!(REMOTE_AGENTS_MASK & AgentKind::DshTty.bit(), 0);
        // 远端 Tab 循环使用全量标准 CLI Agent 掩码
        assert_eq!(
            next_installed_agent(REMOTE_AGENTS_MASK, Some(AgentKind::Claude)),
            Some(AgentKind::Codex)
        );
    }

    #[test]
    fn wrap_inline_md_render_pipes_local_agents_and_skips_remote_acp_tty_and_json() {
        let exe = std::path::Path::new("/Applications/Tinc.app/Contents/MacOS/acp-tty");
        let (local, piped) = wrap_inline_md_render("claude -p 'hi'", false, false, "", Some(exe));
        assert!(piped);
        assert_eq!(
            local,
            "claude -p 'hi' | /Applications/Tinc.app/Contents/MacOS/acp-tty md-render"
        );

        let (remote_off, piped) =
            wrap_inline_md_render("claude -p 'hi'", true, false, "", Some(exe));
        assert!(!piped);
        assert_eq!(remote_off, "claude -p 'hi'");

        let (remote_on, piped) =
            wrap_inline_md_render("claude -p 'hi'", true, true, "", Some(exe));
        assert!(piped);
        assert_eq!(
            remote_on,
            "printf '\\033]7502;md=start\\007'; claude -p 'hi'; printf '\\033]7502;md=end\\007'"
        );
        assert_eq!(tinc_pty::md_filter::START_MARKER, b"\x1b]7502;md=start\x07");
        assert_eq!(tinc_pty::md_filter::END_MARKER, b"\x1b]7502;md=end\x07");

        let (dsh, piped) = wrap_inline_md_render(
            "/Applications/Tinc.app/Contents/MacOS/acp-tty --agent dsh --once --quiet -- 'hi'",
            false,
            false,
            "",
            Some(exe),
        );
        assert!(!piped);
        assert!(!dsh.contains("md-render"));

        let (quoted_dsh, piped) = wrap_inline_md_render(
            "'/Users/My User/Tinc.app/Contents/MacOS/acp-tty' --agent dsh --once --quiet -- 'hi'",
            false,
            false,
            "",
            Some(exe),
        );
        assert!(!piped);
        assert!(!quoted_dsh.contains("md-render"));

        let (json_out, piped) = wrap_inline_md_render(
            "claude --output-format json -p 'hi'",
            false,
            true,
            "--output-format json",
            Some(exe),
        );
        assert!(!piped);
        assert!(!json_out.contains("md-render"));
    }

    #[test]
    fn push_inline_agent_history_dedups_and_caps_at_20() {
        let mut hist = Vec::new();
        for i in 0..25 {
            push_inline_agent_history(&mut hist, &format!("cmd-{i}"));
        }
        assert_eq!(hist.len(), INLINE_AGENT_HISTORY_LIMIT);
        assert_eq!(hist.first().map(String::as_str), Some("cmd-5"));
        assert_eq!(hist.last().map(String::as_str), Some("cmd-24"));

        // 重复条目去重并移至最新
        push_inline_agent_history(&mut hist, "cmd-10");
        assert_eq!(hist.len(), INLINE_AGENT_HISTORY_LIMIT);
        assert_eq!(hist.last().map(String::as_str), Some("cmd-10"));
    }

    #[test]
    fn pane_session_continue_tracks_agent_and_cwd() {
        let mut state = InlineAgentState::default();
        assert!(!state.can_continue_pane(1, AgentKind::Claude, b"/tmp/a"));

        state.record_pane_session(1, AgentKind::Claude, b"/tmp/a".to_vec());
        assert!(state.can_continue_pane(1, AgentKind::Claude, b"/tmp/a"));
        // 切换目录、Agent 或窗格后不续接
        assert!(!state.can_continue_pane(1, AgentKind::Claude, b"/tmp/b"));
        assert!(!state.can_continue_pane(1, AgentKind::Codex, b"/tmp/a"));
        assert!(!state.can_continue_pane(2, AgentKind::Claude, b"/tmp/a"));

        // 不支持无交互续接的 Agent 即使记录也不返回可续接
        state.record_pane_session(1, AgentKind::Crush, b"/tmp/a".to_vec());
        assert!(!state.can_continue_pane(1, AgentKind::Crush, b"/tmp/a"));

        // 清除窗格后失效
        state.record_pane_session(1, AgentKind::Codex, b"/tmp/b".to_vec());
        assert!(state.can_continue_pane(1, AgentKind::Codex, b"/tmp/b"));
        state.clear_pane_session(1);
        assert!(!state.can_continue_pane(1, AgentKind::Codex, b"/tmp/b"));
    }

    #[test]
    fn pane_agent_remembered_per_pane_and_cleared_on_close() {
        let mut state = InlineAgentState::default();
        assert_eq!(state.pane_agent(1), None);
        state.record_pane_agent(1, AgentKind::OpenCode);
        state.record_pane_agent(2, AgentKind::Dsh);
        assert_eq!(state.pane_agent(1), Some(AgentKind::OpenCode));
        assert_eq!(state.pane_agent(2), Some(AgentKind::Dsh));

        // 同一窗格切换后覆盖为最新选择
        state.record_pane_agent(1, AgentKind::GrokBuild);
        assert_eq!(state.pane_agent(1), Some(AgentKind::GrokBuild));
        assert_eq!(state.pane_agent(2), Some(AgentKind::Dsh));

        // 关闭窗格后仅清除对应窗格记录
        state.clear_pane_agent(1);
        assert_eq!(state.pane_agent(1), None);
        assert_eq!(state.pane_agent(2), Some(AgentKind::Dsh));
    }

    #[test]
    fn sync_continue_state_preserves_manual_choice_and_clears_when_unavailable() {
        let mut prompt = InlineAgentPrompt {
            pane_id: 1,
            field: TextField::default(),
            target_agent: Some(AgentKind::Claude),
            attach_error_ctx: false,
            continue_available: true,
            continue_session: false,
            is_remote: false,
        };
        // 手动从 ✨ 切换到 🔗 后，在持续可用时同步不应覆盖用户的选择
        prompt.continue_session = true;
        prompt.sync_continue_state(true, false);
        assert!(prompt.continue_available);
        assert!(prompt.continue_session);

        // 不可用（例如 extra_args 出现冲突参数）时双清
        prompt.sync_continue_state(false, false);
        assert!(!prompt.continue_available);
        assert!(!prompt.continue_session);

        // 重新变为可用时采用 default_on
        prompt.sync_continue_state(true, true);
        assert!(prompt.continue_available);
        assert!(prompt.continue_session);
    }

    #[test]
    fn format_failed_command_context_truncates_long_output_and_strips_controls() {
        let mut lines = Vec::new();
        for i in 0..30 {
            lines.push(format!("line-{i:02}: {}", "x".repeat(90)));
        }
        lines.push("fatal:\x07 error\r\x1b[31m boom".to_owned());
        let ctx = format_failed_command_context("cargo\x07 test\r", 101, &lines);
        assert!(ctx.contains("Previous command failed (exit code 101):"));
        assert!(ctx.contains("$ cargo test"));
        assert!(ctx.contains("Output (tail, truncated):"));
        assert!(ctx.contains("fatal: error[31m boom"));
        // 控制字符已被清除
        assert!(!ctx.contains('\x07'));
        assert!(!ctx.contains('\r'));
        // 截断后总长度受控在 ~1.5 KiB 附近
        assert!(ctx.len() <= FAILED_CTX_MAX_BYTES + 160);
    }

    #[test]
    fn compose_inline_prompt_attaches_context_only_when_present() {
        assert_eq!(
            compose_inline_prompt("  explain this\r\x07 ", None),
            "explain this"
        );
        let with_ctx = compose_inline_prompt(
            "fix it",
            Some("Previous command failed (exit code 1):\n$ make"),
        );
        assert!(with_ctx.starts_with("Previous command failed (exit code 1):"));
        assert!(with_ctx.ends_with("\n\nUser request:\nfix it"));
        // Tab 应被替换为空格，防止触发交互式 Shell 补全
        assert_eq!(compose_inline_prompt("a\tb", None), "a b");
    }

    #[test]
    fn encode_inline_submit_bytes_protects_multiline_commands() {
        assert_eq!(
            encode_inline_submit_bytes("claude -p 'hi'", true),
            b"claude -p 'hi'\r"
        );
        assert_eq!(
            encode_inline_submit_bytes("claude -p 'a\nb'", true),
            b"\x1b[200~claude -p 'a\nb'\x1b[201~\r"
        );
        assert_eq!(
            encode_inline_submit_bytes("claude -p 'a\nb'", false),
            b"claude -p 'a b'\r"
        );
    }
}
