//! Agent 终端会话历史（L1 终端级采集与回滚行精准跳转）。
//!
//! - 当本机或 SSH 远端主屏（可跳转）窗格处于活跃 AI Agent 会话时，通过输入流草稿（兼容括号粘贴、
//!   Kitty 键盘协议、退格、`Ctrl-U`/`Ctrl-W`/`Ctrl-C`、`Shift+Enter` 换行）与屏幕提示符兜底采集每轮用户提问；
//! - 鼠标悬停右侧细竖条的某条刻度时，在其左侧复用工具提示样式浮动展示该轮提问摘要；
//! - 点击刻度直接调用 `TermTab::reveal` + `scroll_to` 将该轮提问对齐到视口顶部。

use std::collections::HashMap;
use std::time::Instant;

use cpui_render::Rect;
use winc_pty::protocol::Modes;

use super::*;

/// 单个窗格最多保留的历史提问轮次（超出后淘汰最早记录）。
pub(crate) const MAX_SESSION_TURNS: usize = 100;
/// 单轮草稿最大字节数（防止大段粘贴撑爆内存）。
const MAX_DRAFT_BYTES: usize = 2048;
/// 工具提示预览单轮最大字符数。
const MAX_SUMMARY_CHARS: usize = 160;

/// 单轮用户提问记录。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SessionTurn {
    /// 悬停提示展示用的单行摘要。
    pub summary: String,
    /// 提交时的终端回滚区绝对行号。
    pub abs_line: u64,
}

/// ESC 序列解析状态，用于过滤终端输入中的 CSI / SS3 / OSC 与括号粘贴包装。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum EscParseState {
    #[default]
    Normal,
    Esc,
    Csi,
    Ss3,
    Osc,
    OscEsc,
}

/// 单个 Agent 窗格的会话历史状态。
#[derive(Default)]
pub(crate) struct PaneSessionHistory {
    /// 当前会话对应的 Agent 标识（退出回到空闲 Shell 或切换 Agent 时重置）。
    pub agent_key: Option<String>,
    /// 正在编辑的用户输入草稿。
    draft: String,
    /// 是否正处于括号粘贴（`\x1b[200~` .. `\x1b[201~`）内部。
    in_bracketed_paste: bool,
    /// 当前 ESC 序列解析状态。
    esc_state: EscParseState,
    /// CSI 参数缓冲（识别 `200~` / `201~` / `13u` / `13;2u` / `127u` 等短序列）。
    csi_buf: String,
    /// 按时间顺序记录的用户提问列表。
    pub turns: Vec<SessionTurn>,
}

impl PaneSessionHistory {
    /// 重置草稿与解析状态（不清空已记录轮次）。
    fn clear_draft(&mut self) {
        self.draft.clear();
        self.in_bracketed_paste = false;
        self.esc_state = EscParseState::Normal;
        self.csi_buf.clear();
    }

    /// 喂入发往 PTY 的原始输入字节，返回本次触发提交的提问文本列表（通常为 0 或 1 条）。
    pub(crate) fn feed_input(&mut self, bytes: &[u8]) -> Vec<String> {
        let mut submitted = Vec::new();
        let text = String::from_utf8_lossy(bytes);
        for ch in text.chars() {
            match self.esc_state {
                EscParseState::Normal => match ch {
                    '\x1b' => {
                        self.esc_state = EscParseState::Esc;
                    }
                    '\r' | '\n' => {
                        if self.in_bracketed_paste {
                            self.push_draft_char(' ');
                        } else {
                            let taken = std::mem::take(&mut self.draft);
                            submitted.push(taken);
                        }
                    }
                    '\x7f' | '\x08' => {
                        self.draft.pop();
                    }
                    '\x15' | '\x03' => {
                        self.draft.clear();
                    }
                    '\x17' => {
                        self.pop_draft_word();
                    }
                    '\t' => self.push_draft_char(' '),
                    c if !c.is_control() => self.push_draft_char(c),
                    _ => {}
                },
                EscParseState::Esc => match ch {
                    '[' => {
                        self.esc_state = EscParseState::Csi;
                        self.csi_buf.clear();
                    }
                    'O' => {
                        self.esc_state = EscParseState::Ss3;
                    }
                    ']' => {
                        self.esc_state = EscParseState::Osc;
                    }
                    '\r' | '\n' => {
                        self.push_draft_char(' ');
                        self.esc_state = EscParseState::Normal;
                    }
                    _ => {
                        self.esc_state = EscParseState::Normal;
                    }
                },
                EscParseState::Csi => {
                    if self.csi_buf.len() < 32 {
                        self.csi_buf.push(ch);
                    }
                    if ('@'..='~').contains(&ch) {
                        match self.csi_buf.as_str() {
                            "200~" => self.in_bracketed_paste = true,
                            "201~" => self.in_bracketed_paste = false,
                            "13;2u" | "27;2;13~" => self.push_draft_char(' '),
                            "13u" | "13;1u" | "27;1;13~" => {
                                if self.in_bracketed_paste {
                                    self.push_draft_char(' ');
                                } else {
                                    let taken = std::mem::take(&mut self.draft);
                                    submitted.push(taken);
                                }
                            }
                            "127u" | "127;1u" => {
                                self.draft.pop();
                            }
                            "99;5u" | "117;5u" => self.draft.clear(),
                            "119;5u" => self.pop_draft_word(),
                            _ => {}
                        }
                        self.csi_buf.clear();
                        self.esc_state = EscParseState::Normal;
                    }
                }
                EscParseState::Ss3 => {
                    self.esc_state = EscParseState::Normal;
                }
                EscParseState::Osc => match ch {
                    '\x07' => self.esc_state = EscParseState::Normal,
                    '\x1b' => self.esc_state = EscParseState::OscEsc,
                    _ => {}
                },
                EscParseState::OscEsc => {
                    self.esc_state = if ch == '\\' {
                        EscParseState::Normal
                    } else {
                        EscParseState::Osc
                    };
                }
            }
        }
        submitted
    }

    fn push_draft_char(&mut self, ch: char) {
        if self.draft.len() + ch.len_utf8() <= MAX_DRAFT_BYTES {
            self.draft.push(ch);
        }
    }

    fn pop_draft_word(&mut self) {
        while self.draft.ends_with(char::is_whitespace) {
            self.draft.pop();
        }
        while self.draft.chars().last().is_some_and(|c| !c.is_whitespace()) {
            self.draft.pop();
        }
    }

    /// 记录一轮清洗后的提问（处理 `/clear`/`/new` 重置、过滤噪音与控制斜杠命令、邻近行去重并维持上限）。
    pub(crate) fn record_turn(&mut self, raw: &str, abs_line: u64) {
        let trimmed = raw.trim();
        if is_session_reset_slash_cmd(trimmed) {
            self.turns.clear();
            return;
        }
        if !is_meaningful_turn_prompt(trimmed) {
            return;
        }
        let summary = summarize_prompt(trimmed);
        if summary.is_empty() {
            return;
        }
        if let Some(last) = self.turns.last()
            && last.summary == summary
            && abs_line.saturating_sub(last.abs_line) <= 3
        {
            return;
        }
        if self.turns.len() >= MAX_SESSION_TURNS {
            self.turns.remove(0);
        }
        self.turns.push(SessionTurn { summary, abs_line });
    }
}

/// 本帧绘制的右侧细竖条热区 `(pane_id, 命中矩形, 刻度起止 y/h)`。
#[derive(Debug, Clone, Copy)]
pub(crate) struct RailHit {
    pub pane_id: u16,
    pub hit_rect: Rect,
    pub ticks_y: f32,
    pub ticks_h: f32,
}

/// 进程内共享的 Agent 会话历史与右侧跳转竖条 UI 状态（装箱于 `AgentPanelUi` 中）。
#[derive(Default)]
pub(crate) struct SessionHistoryUi {
    /// 按 `pane_id` 索引的会话历史。
    pub panes: HashMap<u16, PaneSessionHistory>,
    /// 当前悬停的 `(pane_id, turn_idx)`。
    pub hover: Option<(u16, usize)>,
    /// 悬停单条提示淡入动画起始时刻。
    pub entered_at: Option<Instant>,
    /// 本帧绘制的右侧细竖条热区列表。
    pub rail_hits: Vec<RailHit>,
    /// 本帧当前悬停刻度的精确锚点矩形（供工具提示贴靠其左侧绘制）。
    pub hovered_tick_rect: Option<Rect>,
}

impl SessionHistoryUi {
    /// 清空单帧绘制生成的命中矩形（每帧绘制终端前调用）。
    pub(crate) fn begin_frame(&mut self) {
        self.rail_hits.clear();
        self.hovered_tick_rect = None;
    }

    /// 清空悬停状态。
    pub(crate) fn clear_hover(&mut self) {
        self.hover = None;
        self.entered_at = None;
        self.hovered_tick_rect = None;
    }

    /// 返回指定窗格当前的会话历史轮次。
    pub(crate) fn turns_for(&self, pane_id: u16) -> &[SessionTurn] {
        self.panes
            .get(&pane_id)
            .map_or(&[], |h| h.turns.as_slice())
    }
}

/// 判断输入是否为重置会话的斜杠命令（`/clear`、`/new`、`/reset`）。
fn is_session_reset_slash_cmd(trimmed: &str) -> bool {
    let Some(cmd) = trimmed.strip_prefix('/').and_then(|s| s.split_whitespace().next()) else {
        return false;
    };
    cmd.eq_ignore_ascii_case("clear")
        || cmd.eq_ignore_ascii_case("new")
        || cmd.eq_ignore_ascii_case("reset")
}

/// 过滤明显不是用户提问的短确认按键（单字符 ASCII）以及无参数斜杠命令或常见内置控制命令。
fn is_meaningful_turn_prompt(text: &str) -> bool {
    if text.is_empty() {
        return false;
    }
    if text.chars().count() == 1 && text.is_ascii() {
        return false;
    }
    if let Some(rest) = text.strip_prefix('/') {
        // 无参数斜杠命令（如 `/model`、`/help`、`/compact`、`/status`）一律过滤。
        if !rest.contains(char::is_whitespace) {
            return false;
        }
        // 常见内置控制命令即便带参数（如 `/model sonnet`、`/theme dark`）也过滤；
        // 其余带参数的自定义斜杠 Skill（如 `/review src/app.rs`、`/fix 登录超时`）保留。
        let cmd = rest.split_whitespace().next().unwrap_or("");
        let lower = cmd.to_ascii_lowercase();
        if matches!(
            lower.as_str(),
            "clear"
                | "new"
                | "reset"
                | "model"
                | "theme"
                | "approve"
                | "thinking"
                | "config"
                | "login"
                | "logout"
                | "resume"
                | "compact"
                | "help"
                | "quit"
                | "exit"
                | "status"
                | "cost"
                | "mcp"
        ) {
            return false;
        }
    }
    true
}

/// 将多行/多空白输入压缩为单行摘要并截断至 `MAX_SUMMARY_CHARS`。
fn summarize_prompt(text: &str) -> String {
    let mut out = String::new();
    let mut prev_space = false;
    let mut count = 0usize;
    for ch in text.chars() {
        if ch.is_whitespace() {
            if !prev_space && !out.is_empty() {
                out.push(' ');
                count += 1;
                prev_space = true;
            }
        } else {
            if count >= MAX_SUMMARY_CHARS {
                out.push('…');
                break;
            }
            out.push(ch);
            count += 1;
            prev_space = false;
        }
    }
    out.trim_end().to_owned()
}

/// 当输入草稿为空（例如用户按 ↑ 调出 Agent 内置历史后直接回车）时，尝试从光标当前行
/// （或光标行为空时的上一行）提取提示符后的提问文本及其精确绝对行号。
fn extract_prompt_from_screen(tab: &TermTab) -> Option<(String, u64)> {
    let row_idx = usize::from(tab.cursor.row);
    let cursor_blank = tab
        .rows
        .get(row_idx)
        .is_none_or(|line| logical_text(line).trim().is_empty());
    let start = if cursor_blank {
        row_idx.saturating_sub(1)
    } else {
        row_idx
    };
    for idx in (start..=row_idx).rev() {
        let Some(line) = tab.rows.get(idx) else {
            continue;
        };
        let text = logical_text(line).trim();
        for prefix in ["❯ ", "› ", "» ", ">>> ", "> "] {
            if let Some(rest) = text.strip_prefix(prefix) {
                let cleaned = rest.trim();
                if is_meaningful_turn_prompt(cleaned) {
                    return Some((cleaned.to_owned(), tab.history.1.saturating_add(idx as u64)));
                }
            }
        }
    }
    None
}

/// 将右侧竖条内的纵坐标按实际刻度区间 `[ticks_y, ticks_y + ticks_h]` 映射为对应的历史轮次下标（悬停与点击共用）。
fn turn_index_at_rail_y(rail: RailHit, y: f32, count: usize) -> Option<usize> {
    if count == 0 {
        return None;
    }
    if count == 1 || rail.ticks_h <= 0.0 {
        return Some(0);
    }
    let frac = ((y - rail.ticks_y) / rail.ticks_h).clamp(0.0, 0.999);
    Some(((frac * count as f32) as usize).min(count - 1))
}

/// 计算窗格当前视口对应的活跃轮次下标（用于右侧竖条高亮）。
pub(crate) fn active_turn_index(tab: &TermTab, turns: &[SessionTurn]) -> Option<usize> {
    if turns.is_empty() {
        return None;
    }
    let anchor = tab.top().saturating_add((tab.grid_rows() as u64) / 3);
    let mut active = 0usize;
    for (idx, turn) in turns.iter().enumerate() {
        if turn.abs_line <= anchor {
            active = idx;
        }
    }
    Some(active)
}

impl TincApp {
    /// 在向终端窗格发送字节前采集可跳转 Agent 会话的用户提问与回滚行锚点。
    pub(in crate::app) fn record_agent_pane_input(&mut self, pane_id: u16, bytes: &[u8]) {
        if bytes.is_empty() || !self.prefs_state.prefs.session_history {
            return;
        }
        let (agent_key, cursor_abs_line) = {
            let Some(pane) = self.pane_by_id(pane_id) else {
                return;
            };
            if pane.ended.is_some() || pane.modes.has(Modes::ALT_SCREEN) {
                return;
            }
            let Some((_, name)) =
                ipc_ops::pane_agent_info_with_custom(pane, &self.prefs_state.prefs.custom_agents)
            else {
                return;
            };
            (
                name.to_owned(),
                pane.history.1.saturating_add(u64::from(pane.cursor.row)),
            )
        };

        let history = self
            .tabs_state
            .agent_panel
            .session_history
            .panes
            .entry(pane_id)
            .or_default();
        if history.agent_key.as_deref() != Some(agent_key.as_str()) {
            history.agent_key = Some(agent_key);
            history.clear_draft();
            history.turns.clear();
        }
        let submitted = history.feed_input(bytes);
        if submitted.is_empty() {
            return;
        }
        let screen_fallback = if submitted.iter().any(|s| s.trim().is_empty()) {
            self.pane_by_id(pane_id)
                .and_then(extract_prompt_from_screen)
        } else {
            None
        };
        let history = self
            .tabs_state
            .agent_panel
            .session_history
            .panes
            .entry(pane_id)
            .or_default();
        for raw in submitted {
            let (text, line) = if raw.trim().is_empty() {
                match screen_fallback.as_ref() {
                    Some((fallback, fallback_line)) => (fallback.as_str(), *fallback_line),
                    None => ("", cursor_abs_line),
                }
            } else {
                (raw.as_str(), cursor_abs_line)
            };
            history.record_turn(text, line);
        }
        let empty = history.turns.is_empty();
        if empty
            && self
                .tabs_state
                .agent_panel
                .session_history
                .hover
                .is_some_and(|(pid, _)| pid == pane_id)
        {
            self.tabs_state.agent_panel.session_history.clear_hover();
        }
    }

    /// 随 `sync_agent_snapshots` 同步清理已关闭窗格或已退出 Agent 回到空闲 Shell 的会话历史。
    pub(super) fn sync_session_history_live_panes(&mut self) {
        let ap = &mut self.tabs_state.agent_panel;
        let snaps = &ap.cached_snapshots;
        let ui = &mut ap.session_history;
        ui.panes.retain(|id, hist| {
            match snaps.get(id).and_then(|s| s.agent_name.as_deref()) {
                Some(name) => {
                    if hist.agent_key.as_deref() != Some(name) {
                        hist.agent_key = Some(name.to_owned());
                        hist.clear_draft();
                        hist.turns.clear();
                    }
                    true
                }
                None => false,
            }
        });
        if let Some((hover_pane, _)) = ui.hover
            && ui.turns_for(hover_pane).is_empty()
        {
            ui.clear_hover();
        }
    }

    /// 更新右侧会话历史竖条的鼠标悬停状态；返回 `(是否需要重绘, 是否命中竖条)`。
    pub(super) fn update_session_history_hover(&mut self, x: f32, y: f32) -> (bool, bool) {
        let ui = &mut self.tabs_state.agent_panel.session_history;
        if let Some(&rail) = ui.rail_hits.iter().find(|r| r.hit_rect.contains(x, y)) {
            let next = turn_index_at_rail_y(rail, y, ui.turns_for(rail.pane_id).len())
                .map(|idx| (rail.pane_id, idx));
            let entering = ui.hover.is_none() && next.is_some();
            let changed = ui.hover != next;
            if entering {
                ui.entered_at = Some(Instant::now());
            }
            ui.hover = next;
            return (changed, true);
        }
        if ui.hover.is_some() {
            ui.clear_hover();
            return (true, false);
        }
        (false, false)
    }

    /// 处理鼠标左键点击右侧竖条刻度；返回 `true` 表示事件已消费。
    pub(super) fn try_click_session_history(&mut self, x: f32, y: f32) -> bool {
        let ui = &self.tabs_state.agent_panel.session_history;
        if let Some(&rail) = ui.rail_hits.iter().find(|r| r.hit_rect.contains(x, y)) {
            if let Some(turn_idx) = turn_index_at_rail_y(rail, y, ui.turns_for(rail.pane_id).len())
            {
                self.activate_session_history_turn(rail.pane_id, turn_idx);
            }
            return true;
        }
        false
    }

    /// 跳转到指定轮次的提问行开头（展开折叠并对齐至视口顶部）。
    fn activate_session_history_turn(&mut self, pane_id: u16, turn_idx: usize) {
        let Some(line) = self
            .tabs_state
            .agent_panel
            .session_history
            .turns_for(pane_id)
            .get(turn_idx)
            .map(|t| t.abs_line)
        else {
            return;
        };
        self.tabs_state.agent_panel.session_history.clear_hover();
        if let Some(pane) = self.pane_by_id_mut(pane_id)
            && !pane.modes.has(Modes::ALT_SCREEN)
        {
            pane.reveal(line);
            let pad = u64::from(pane.sticky().is_some()) + 1;
            pane.scroll_to(line, pad);
            self.fetch_missing_history_for(pane_id);
            self.request_redraw();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn feed_input_handles_typing_backspace_paste_and_shift_enter() {
        let mut hist = PaneSessionHistory::default();
        assert!(hist.feed_input(b"hello worl").is_empty());
        assert!(hist.feed_input(b"\x7fd").is_empty());
        assert!(hist.feed_input(b"\x1b[13;2uagain").is_empty());
        let out = hist.feed_input(b"\r");
        assert_eq!(out, vec!["hello word again".to_owned()]);

        assert!(hist.feed_input(b"\x1b[200~line1\nline2\x1b[201~").is_empty());
        let pasted = hist.feed_input(b"\r");
        assert_eq!(pasted, vec!["line1 line2".to_owned()]);

        assert!(hist.feed_input(b"aborted\x03\r").len() == 1);
        assert!(hist.draft.is_empty());

        // Kitty keyboard protocol: Enter (13u), Backspace (127u), Ctrl-W (119;5u)
        assert!(hist.feed_input(b"fix foo bar\x1b[119;5ubaz\x1b[127ux").is_empty());
        assert_eq!(hist.feed_input(b"\x1b[13u"), vec!["fix foo bax".to_owned()]);
    }

    #[test]
    fn record_turn_filters_single_ascii_confirm_keys_and_keeps_cjk() {
        let mut hist = PaneSessionHistory::default();
        hist.record_turn("y", 10);
        hist.record_turn("1", 11);
        hist.record_turn("   ", 12);
        assert!(hist.turns.is_empty());

        hist.record_turn("好", 13);
        hist.record_turn("修复登录 bug\n顺便加测试", 20);
        // 邻近行号重复兜底提取应去重
        hist.record_turn("修复登录 bug\n顺便加测试", 21);
        // 无参数斜杠命令与常见控制命令过滤，带参数的自定义 Skill 保留
        hist.record_turn("/model", 25);
        hist.record_turn("/model sonnet", 26);
        hist.record_turn("/compact", 27);
        hist.record_turn("/review src/app.rs", 30);
        assert_eq!(hist.turns.len(), 3);
        assert_eq!(hist.turns[0].summary, "好");
        assert_eq!(hist.turns[1].summary, "修复登录 bug 顺便加测试");
        assert_eq!(hist.turns[1].abs_line, 20);
        assert_eq!(hist.turns[2].summary, "/review src/app.rs");

        // /clear 或 /new 清空当前会话历史
        hist.record_turn("/clear", 35);
        assert!(hist.turns.is_empty());
    }
}
