//! `acp-tty` 终端输出状态机、流式 Markdown 渲染、权限审批与提示词执行队列。

#![allow(unsafe_code)]

use std::collections::VecDeque;
use std::io::{self, Write};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use winc_json::Json;

use super::acp::AcpBridge;
use super::format::{format_tool_input_block, summarize_tool_input_plain};
use super::i18n::{tr, tr_fmt};
use super::osc::{
    display_width, format_osc7_cwd, format_osc7501, hairline_rule, preview_text, sanitize_inline,
    sanitize_multiline, sanitize_title, terminal_cols, truncate_display_width,
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum StreamMode {
    None,
    Thought,
    Message,
}

struct OutputState {
    stream_mode: StreamMode,
    need_newline: bool,
    tool_started_at: Option<Instant>,
    /// 当前是否打开着整轮对话的 `OSC 133` 可折叠区块（`emit_prompt` 发出 `133;A/B`，提交后 `133;C`，整轮结束统一 `133;D`）。
    osc133_turn_open: bool,
    /// 运行中（`busy`）用户正在键入的排队追问草稿；流式输出前先擦除底部草稿行，输出后再重绘，避免文字交错。
    busy_draft: Option<String>,
    /// 当前终端最底行是否正显示着 `busy_draft`。
    busy_draft_shown: bool,
    md: crate::md_render::StreamAnsiRenderer,
}

impl OutputState {
    fn suspend_busy_draft(&mut self, stdout: &mut impl Write) {
        if self.busy_draft_shown {
            let _ = stdout.write_all(b"\r\x1b[2K");
            self.busy_draft_shown = false;
        }
    }

    fn resume_busy_draft(&mut self, stdout: &mut impl Write, is_tty: bool) {
        if !is_tty || self.busy_draft_shown || self.need_newline {
            return;
        }
        if let Some(ref draft) = self.busy_draft {
            let cols = terminal_cols().saturating_sub(4).max(10);
            let single = draft.replace('\n', " ");
            let shown = truncate_display_width(&single, cols);
            let _ = write!(stdout, "\r\x1b[2m↳ {shown}\x1b[0m");
            self.busy_draft_shown = true;
        }
    }

    fn flush_markdown(&mut self, stdout: &mut impl Write, reset_state: bool) {
        let tail = self.md.flush(reset_state);
        if !tail.is_empty() {
            let _ = stdout.write_all(tail.as_bytes());
            self.need_newline = !tail.ends_with('\n');
        }
    }

    /// 冲刷待输出的流式 Markdown 尾部并在需要时补齐换行，为新一行状态/工具/权限输出做准备。
    fn begin_block_line(&mut self, stdout: &mut impl Write, is_tty: bool) {
        self.suspend_busy_draft(stdout);
        if is_tty {
            self.flush_markdown(stdout, false);
        }
        if self.need_newline {
            let _ = stdout.write_all(b"\n");
            self.need_newline = false;
        }
    }

    /// 闭合当前整轮对话的 `OSC 133` 可折叠区块（保留尚未发送的 `busy_draft`，避免紧接着执行排队追问时丢失草稿显示）。
    fn close_osc133_turn(&mut self, stdout: &mut impl Write, exit_code: i32) {
        self.suspend_busy_draft(stdout);
        if self.osc133_turn_open {
            if self.need_newline {
                let _ = stdout.write_all(b"\n");
                self.need_newline = false;
            }
            let _ = write!(stdout, "\x1b]133;D;{exit_code}\x07");
            self.osc133_turn_open = false;
        }
    }
}

struct PermPending {
    slot: Arc<(Mutex<Option<Option<String>>>, Condvar)>,
}

/// 待执行的提示词入队项。
pub(super) struct QueuedPrompt {
    pub(super) text: String,
    /// 是否为运行中排队的追问：出队时由 `worker_loop` 补发 `❯ <text>` 与 `OSC 133;A/B`，
    /// 确保每轮追问各自独立成块且视觉清晰。
    pub(super) queued_followup: bool,
}

pub(super) struct PromptQueue {
    items: Mutex<VecDeque<Option<QueuedPrompt>>>,
    cvar: Condvar,
}

impl PromptQueue {
    fn new() -> Self {
        Self {
            items: Mutex::new(VecDeque::new()),
            cvar: Condvar::new(),
        }
    }

    pub(super) fn push(&self, item: Option<QueuedPrompt>) -> usize {
        if let Ok(mut q) = self.items.lock() {
            q.push_back(item);
            let len = q.iter().filter(|x| x.is_some()).count();
            self.cvar.notify_one();
            len
        } else {
            0
        }
    }

    /// 清空尚未执行的排队追问（保留 `None` 退出哨兵），返回丢弃条数。
    pub(super) fn clear_pending(&self) -> usize {
        if let Ok(mut q) = self.items.lock() {
            let before = q.len();
            q.retain(Option::is_none);
            before.saturating_sub(q.len())
        } else {
            0
        }
    }

    fn pop_timeout(&self, timeout: Duration) -> Option<Option<QueuedPrompt>> {
        let mut q = self.items.lock().ok()?;
        if let Some(item) = q.pop_front() {
            return Some(item);
        }
        let (mut q, _) = self.cvar.wait_timeout(q, timeout).ok()?;
        q.pop_front()
    }

    fn is_empty(&self) -> bool {
        self.items.lock().map(|q| q.is_empty()).unwrap_or(true)
    }
}

/// ACP 服务端通过 `available_commands_update` 声明的动态斜杠命令。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct RemoteSlashCommand {
    pub(super) name: String,
    pub(super) desc: String,
    pub(super) input_hint: Option<String>,
}

pub(super) struct TerminalUI {
    app_name: String,
    skip_permissions: AtomicBool,
    is_tty: bool,
    quiet: bool,
    /// 是否为交互模式（非 `--once`）：控制是否由 `acp-tty` 自身发出 `OSC 133` 命令块与交互提示符，
    /// 以及是否允许在 TTY 中阻塞等待权限审批输入（`--once` 模式下无 stdin 读循环，未放权时直接拒绝以防死锁）。
    interactive: bool,
    out: Mutex<OutputState>,
    pub(super) stop: AtomicBool,
    pub(super) busy: AtomicBool,
    /// 记录本会话中是否有 prompt 请求失败（供 `--once` 模式返回非零退出码）。
    pub(super) had_error: AtomicBool,
    pub(super) queue: PromptQueue,
    perm: Mutex<Option<PermPending>>,
    /// 串行化并发权限请求：同一时刻只展示并占用一个 `perm` 槽，后续请求排队等前一个结束。
    perm_gate: Mutex<()>,
    session_id: Mutex<String>,
    status_model: Mutex<String>,
    status_usage: Mutex<Option<String>>,
    remote_commands: Mutex<Vec<RemoteSlashCommand>>,
    #[cfg(unix)]
    pub(super) wake_r: libc::c_int,
    #[cfg(unix)]
    pub(super) wake_w: libc::c_int,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PermissionDecision {
    AllowOnce,
    AllowAlways,
    Reject,
}

/// 从 ACP `session/request_permission` 的 `params.options` 中按语义 `kind` 挑选服务端实际定义的 `optionId`。
/// 只接受与用户选择语义完全一致的 kind，不把“本次允许”替换为更持久的 `allow_always`，也不臆造未公布的 optionId。
fn pick_permission_option(params: &Json, decision: PermissionDecision) -> Option<String> {
    let wanted = match decision {
        PermissionDecision::AllowOnce => "allow_once",
        PermissionDecision::AllowAlways => "allow_always",
        PermissionDecision::Reject => "reject_once",
    };
    params
        .get("options")
        .and_then(Json::as_array)?
        .iter()
        .find_map(|opt| {
            (opt.get("kind").and_then(Json::as_str) == Some(wanted))
                .then(|| opt.get("optionId").and_then(Json::as_str))
                .flatten()
                .map(str::to_owned)
        })
}

/// 自动审批模式：优先 `allow_always`；服务端未提供时仅对当前请求回退 `allow_once`，不扩大授权范围。
fn pick_auto_approve_option(params: &Json) -> Option<String> {
    pick_permission_option(params, PermissionDecision::AllowAlways)
        .or_else(|| pick_permission_option(params, PermissionDecision::AllowOnce))
}

/// 将用户选择映射到服务端实际公布且语义一致的 optionId；
/// 只有确实选中 `allow_always` 时才允许开启会话级自动审批。
fn decide_permission(params: &Json, choice: Option<&str>) -> (Option<String>, bool) {
    let Some(choice) = choice else {
        return (None, false);
    };
    let decision = match choice {
        "allow-once" => PermissionDecision::AllowOnce,
        "allow-always" => PermissionDecision::AllowAlways,
        _ => PermissionDecision::Reject,
    };
    let option = pick_permission_option(params, decision);
    let enable_auto = decision == PermissionDecision::AllowAlways && option.is_some();
    (option, enable_auto)
}

fn json_u64(v: &Json) -> Option<u64> {
    v.as_number()
        .filter(|n| n.is_finite() && *n >= 0.0)
        .map(|n| n.round() as u64)
}

/// 从 ACP `usage_update` / `session_info_update` / `session/prompt` 结果中提取总 token 用量。
fn extract_usage_tokens(val: &Json) -> Option<u64> {
    let target = val.get("usage").unwrap_or(val);
    for key in ["totalTokens", "total_tokens", "used", "contextUsed", "tokens"] {
        if let Some(n) = target.get(key).and_then(json_u64) {
            return Some(n);
        }
    }
    let input = target
        .get("inputTokens")
        .or_else(|| target.get("input_tokens"))
        .and_then(json_u64);
    let output = target
        .get("outputTokens")
        .or_else(|| target.get("output_tokens"))
        .and_then(json_u64);
    match (input, output) {
        (Some(i), Some(o)) => Some(i.saturating_add(o)),
        (Some(i), None) => Some(i),
        (None, Some(o)) => Some(o),
        (None, None) => None,
    }
}

/// 统一格式化输出给终端的标题：`<Agent> - <会话名>`（避免重复拼接前缀）。
pub(super) fn format_session_title(app_name: &str, session_name: &str) -> String {
    let prefix = format!("{app_name} - ");
    if session_name.starts_with(&prefix) {
        session_name.to_owned()
    } else {
        format!("{prefix}{session_name}")
    }
}

/// 解析 ACP `available_commands_update` 中的 `availableCommands` 数组。
fn parse_available_commands(arr: &[Json]) -> Vec<RemoteSlashCommand> {
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        let Some(raw_name) = item.get("name").and_then(Json::as_str) else {
            continue;
        };
        let name = sanitize_inline(raw_name.trim().trim_start_matches('/'));
        if name.is_empty() || name.chars().any(char::is_whitespace) {
            continue;
        }
        let desc = item
            .get("description")
            .and_then(Json::as_str)
            .map(|s| sanitize_inline(s.trim()))
            .unwrap_or_default();
        let input_hint = item
            .get("input")
            .and_then(|v| v.get("hint"))
            .and_then(Json::as_str)
            .map(|s| sanitize_inline(s.trim()))
            .filter(|s| !s.is_empty());
        out.push(RemoteSlashCommand {
            name,
            desc,
            input_hint,
        });
    }
    out
}

/// 将 token 数量格式化为紧凑字符串（如 `850 tok`、`12.4k tok`、`1.2M tok`）。
fn format_tokens_compact(tokens: u64) -> String {
    if tokens >= 1_000_000 {
        format!("{:.1}M tok", tokens as f64 / 1_000_000.0)
    } else if tokens >= 1_000 {
        format!("{:.1}k tok", tokens as f64 / 1_000.0)
    } else {
        format!("{tokens} tok")
    }
}

impl TerminalUI {
    pub(super) fn new(
        app_name: String,
        skip_permissions: bool,
        is_tty: bool,
        quiet: bool,
        interactive: bool,
    ) -> Result<Self, String> {
        #[cfg(unix)]
        let (wake_r, wake_w) = {
            let mut fds = [0 as libc::c_int; 2];
            // SAFETY: `fds` 为有效的 2 元素栈数组，由 `libc::pipe` 写入读写端 fd。
            if unsafe { libc::pipe(fds.as_mut_ptr()) } != 0 {
                return Err("failed to create wake pipe".to_owned());
            }
            for &fd in &fds {
                // SAFETY: `fd` 为刚创建成功的合法管道描述符，设置非阻塞标志无内存别名风险。
                unsafe {
                    let flags = libc::fcntl(fd, libc::F_GETFL);
                    if flags >= 0 {
                        libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK);
                    }
                }
            }
            (fds[0], fds[1])
        };
        Ok(Self {
            app_name,
            skip_permissions: AtomicBool::new(skip_permissions),
            is_tty,
            quiet,
            interactive,
            out: Mutex::new(OutputState {
                stream_mode: StreamMode::None,
                need_newline: false,
                tool_started_at: None,
                osc133_turn_open: false,
                busy_draft: None,
                busy_draft_shown: false,
                md: crate::md_render::StreamAnsiRenderer::default(),
            }),
            stop: AtomicBool::new(false),
            busy: AtomicBool::new(false),
            had_error: AtomicBool::new(false),
            queue: PromptQueue::new(),
            perm: Mutex::new(None),
            perm_gate: Mutex::new(()),
            session_id: Mutex::new(String::new()),
            status_model: Mutex::new("default".to_owned()),
            status_usage: Mutex::new(None),
            remote_commands: Mutex::new(Vec::new()),
            #[cfg(unix)]
            wake_r,
            #[cfg(unix)]
            wake_w,
        })
    }

    pub(super) fn wake(&self) {
        #[cfg(unix)]
        // SAFETY: `wake_w` 在 `TerminalUI` 存活期间有效，写入单字节栈变量安全。
        unsafe {
            let b: u8 = b'x';
            let _ = libc::write(self.wake_w, (&raw const b).cast(), 1);
        }
    }

    #[cfg(unix)]
    pub(super) fn drain_wake(&self) {
        let mut buf = [0u8; 64];
        loop {
            // SAFETY: `wake_r` 为非阻塞有效 fd，`buf` 指向有效可写栈缓冲区。
            let n = unsafe { libc::read(self.wake_r, buf.as_mut_ptr().cast(), buf.len()) };
            if n <= 0 {
                break;
            }
        }
    }

    pub(super) fn write_stdout(&self, text: &str) {
        if let Ok(_guard) = self.out.lock() {
            let mut stdout = io::stdout().lock();
            let _ = stdout.write_all(text.as_bytes());
            let _ = stdout.flush();
        }
    }

    pub(super) fn emit_status(
        &self,
        state: &str,
        kind: Option<&str>,
        title: Option<&str>,
        msg: Option<&str>,
    ) {
        self.write_stdout(&format_osc7501(&self.app_name, state, kind, title, msg));
    }

    pub(super) fn emit_title(&self, title: &str) {
        let clean = sanitize_title(title);
        self.write_stdout(&format!("\x1b]2;{clean}\x07"));
    }

    pub(super) fn emit_cwd(&self, path: &Path) {
        self.write_stdout(&format_osc7_cwd(path));
    }

    pub(super) fn input_placeholder() -> &'static str {
        tr(
            "输入指令，或键入 / 打开命令面板…",
            "Enter a prompt, or type / for commands…",
        )
    }

    pub(super) fn skip_permissions(&self) -> bool {
        self.skip_permissions.load(Ordering::SeqCst)
    }

    pub(super) fn set_skip_permissions(&self, enabled: bool) {
        self.skip_permissions.store(enabled, Ordering::SeqCst);
    }

    pub(super) fn set_session_id(&self, sid: &str) {
        if let Ok(mut g) = self.session_id.lock() {
            *g = sid.to_owned();
        }
    }

    pub(super) fn current_session_id(&self) -> String {
        self.session_id
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default()
    }

    pub(super) fn update_usage_from_json(&self, val: &Json) {
        if let Some(tokens) = extract_usage_tokens(val)
            && let Ok(mut g) = self.status_usage.lock()
        {
            *g = Some(format_tokens_compact(tokens));
        }
    }

    pub(super) fn reset_usage(&self) {
        if let Ok(mut g) = self.status_usage.lock() {
            *g = None;
        }
    }

    pub(super) fn status_usage_label(&self) -> Option<String> {
        self.status_usage.lock().ok().and_then(|g| g.clone())
    }

    pub(super) fn set_remote_commands(&self, cmds: Vec<RemoteSlashCommand>) {
        if let Ok(mut g) = self.remote_commands.lock() {
            *g = cmds;
        }
    }

    #[cfg(unix)]
    pub(super) fn clear_remote_commands(&self) {
        if let Ok(mut g) = self.remote_commands.lock() {
            g.clear();
        }
    }

    #[cfg(unix)]
    pub(super) fn remote_commands(&self) -> Vec<RemoteSlashCommand> {
        self.remote_commands
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default()
    }

    pub(super) fn set_status_model(&self, label: &str) {
        if let Ok(mut g) = self.status_model.lock() {
            *g = label.to_owned();
        }
    }

    pub(super) fn status_model_label(&self) -> String {
        self.status_model
            .lock()
            .map(|g| g.clone())
            .unwrap_or_else(|_| "default".to_owned())
    }

    /// 格式化任意底部 1 行微状态栏（按终端视觉列宽截断，避免窄窗格或宽字符折行导致光标错位；供就绪/命令/选择底栏共用）。
    pub(super) fn format_status_footer(
        color: &str,
        badge: &str,
        rest: &str,
        cols: usize,
    ) -> String {
        let max_cols = cols.saturating_sub(1);
        let badge_cols = display_width(badge);
        if max_cols <= badge_cols {
            let short = truncate_display_width(badge, max_cols);
            return format!("{color}{short}\x1b[0m");
        }
        let rest_fit = truncate_display_width(rest, max_cols - badge_cols);
        format!("{color}{badge}\x1b[0m\x1b[2m{rest_fit}\x1b[0m")
    }

    /// 格式化底部 1 行就绪微状态栏。
    pub(super) fn format_ready_footer(&self, cols: usize) -> String {
        let model = self.status_model_label();
        let mut meta = format!(" · {model}");
        if let Some(usage) = self.status_usage_label() {
            meta.push_str(" · ");
            meta.push_str(&usage);
        }
        if self.skip_permissions() {
            meta.push_str(tr(" · 自动审批", " · auto"));
        }
        meta.push_str(tr(
            "   Enter 发送 · / 命令 · ! 本地 · @ 文件 · ^D 退出",
            "   Enter send · / commands · ! local · @ files · ^D quit",
        ));
        Self::format_status_footer("\x1b[32m", tr("● 就绪", "● Ready"), &meta, cols)
    }

    /// 输出极简 1 行会话头；`with_rule` 为 `true` 时附带细分隔线（避免与紧随其后的 `emit_prompt` 叠出双横线）。
    pub(super) fn emit_session_header(&self, cwd: &Path, with_rule: bool) {
        let cwd_short = crate::registry::shorten_home(&cwd.to_string_lossy());
        if self.is_tty {
            let head = format!(
                "\x1b[1;36m◆\x1b[0m \x1b[1m{}\x1b[0m \x1b[2m· {cwd_short}\x1b[0m",
                self.app_name
            );
            if with_rule {
                let rule = hairline_rule(terminal_cols(), true);
                self.print_line(&format!("{head}\n{rule}"));
            } else {
                self.print_line(&head);
            }
        } else {
            self.print_line(&format!("{} · {cwd_short}", self.app_name));
        }
    }

    /// 输出底部固定输入区（上细分隔线 + `❯ ` 提示符 + 下细分隔线 + 底部微状态栏，并将光标移回输入行）。
    pub(super) fn emit_prompt(&self) {
        if !self.is_tty {
            self.write_stdout("\x1b]133;A\x07❯ \x1b]133;B\x07");
            self.emit_status("idle", None, None, None);
            return;
        }
        let cols = terminal_cols();
        let rule = hairline_rule(cols, true);
        let placeholder =
            truncate_display_width(Self::input_placeholder(), cols.saturating_sub(3));
        let footer = self.format_ready_footer(cols);
        self.write_stdout(&format!(
            "{rule}\n\x1b]133;A\x07\x1b[1;36m❯\x1b[0m \x1b]133;B\x07\x1b[2m{placeholder}\x1b[0m\n{rule}\n{footer}\x1b[2A\r\x1b[2C"
        ));
        // `OSC 133;A` 会清空 `winc-pty` 的瞬态状态，提示符后补发 `idle` 保持 `app` 标识与远端存活识别。
        self.emit_status("idle", None, None, None);
    }

    pub(super) fn print_line(&self, line: &str) {
        if let Ok(mut st) = self.out.lock() {
            let mut stdout = io::stdout().lock();
            st.begin_block_line(&mut stdout, self.is_tty);
            let _ = writeln!(stdout, "{line}");
            let _ = stdout.flush();
            st.stream_mode = StreamMode::None;
        }
    }

    pub(super) fn on_update(&self, params: &Json) {
        let Some(upd) = params.get("update") else {
            return;
        };
        let Some(kind) = upd.get("sessionUpdate").and_then(Json::as_str) else {
            return;
        };
        let Ok(mut st) = self.out.lock() else {
            return;
        };
        let mut stdout = io::stdout().lock();
        match kind {
            "agent_thought_chunk" => {
                if self.quiet {
                    return;
                }
                let text = upd
                    .get("content")
                    .and_then(|c| c.get("text"))
                    .and_then(Json::as_str)
                    .unwrap_or("");
                let snip = preview_text(text, 160);
                if !snip.is_empty() {
                    st.begin_block_line(&mut stdout, self.is_tty);
                    if self.is_tty {
                        let _ = writeln!(stdout, "\x1b[2m◌ {snip}\x1b[0m");
                    } else {
                        let _ = writeln!(stdout, "[thought] {snip}");
                    }
                    st.resume_busy_draft(&mut stdout, self.is_tty);
                    let _ = stdout.flush();
                    st.stream_mode = StreamMode::Thought;
                }
            }
            "tool_call" => {
                let title = sanitize_title(
                    upd.get("title").and_then(Json::as_str).unwrap_or("tool"),
                );
                let raw_input = upd.get("rawInput");
                let osc_msg = raw_input
                    .map(|v| summarize_tool_input_plain(v, 140))
                    .unwrap_or_default();
                let osc = format_osc7501(
                    &self.app_name,
                    "working",
                    None,
                    Some(&title),
                    (!osc_msg.is_empty()).then_some(osc_msg.as_str()),
                );
                st.tool_started_at = Some(Instant::now());
                if !self.quiet {
                    st.begin_block_line(&mut stdout, self.is_tty);
                    let marker = super::TOOL_BLOCK_PREFIX;
                    let block = raw_input
                        .map(|v| format_tool_input_block(v, self.is_tty))
                        .unwrap_or_default();
                    if self.is_tty {
                        let _ = writeln!(stdout, "\x1b[36m{marker}\x1b[0m \x1b[1;36m{title}\x1b[0m{block}");
                    } else {
                        let _ = writeln!(stdout, "{marker} {title}{block}");
                    }
                    st.stream_mode = StreamMode::None;
                } else if st.stream_mode == StreamMode::Message {
                    // 静默模式下仍需在工具调用前冲刷已有正文并换行，避免工具前后的回复粘在同一行。
                    st.begin_block_line(&mut stdout, self.is_tty);
                    st.stream_mode = StreamMode::None;
                }
                let _ = stdout.write_all(osc.as_bytes());
                st.resume_busy_draft(&mut stdout, self.is_tty);
                let _ = stdout.flush();
            }
            "tool_call_update" => {
                if self.quiet {
                    return;
                }
                let status = sanitize_inline(
                    upd.get("status").and_then(Json::as_str).unwrap_or(""),
                );
                let is_terminal = matches!(status.as_str(), "completed" | "failed");
                let elapsed = if is_terminal {
                    st.tool_started_at
                        .take()
                        .map(|t| format!(" {:.1}s", t.elapsed().as_secs_f64()))
                        .unwrap_or_default()
                } else {
                    String::new()
                };
                let mut extra = String::new();
                if status == "failed"
                    && let Some(items) = upd.get("content").and_then(Json::as_array)
                {
                    let mut parts = Vec::new();
                    for item in items {
                        if let Some(c) = item.get("content")
                            && c.get("type").and_then(Json::as_str) == Some("text")
                            && let Some(t) = c.get("text").and_then(Json::as_str)
                            && !t.is_empty()
                        {
                            parts.push(t);
                        }
                    }
                    if !parts.is_empty() {
                        extra.push(' ');
                        extra.push_str(&preview_text(&parts.join(" "), 180));
                    }
                }
                if status.is_empty() && extra.is_empty() {
                    return;
                }
                st.begin_block_line(&mut stdout, self.is_tty);
                if self.is_tty {
                    match status.as_str() {
                        "completed" => {
                            let label = tr("完成", "completed");
                            let _ = writeln!(stdout, "\x1b[2;32m  ✓ {label}{elapsed}\x1b[0m");
                        }
                        "failed" => {
                            let label = tr("失败", "failed");
                            let _ = writeln!(stdout, "\x1b[31m  ✗ {label}{elapsed}{extra}\x1b[0m");
                        }
                        _ => {
                            let _ = writeln!(stdout, "\x1b[2m  · {status}{extra}\x1b[0m");
                        }
                    }
                } else {
                    let _ = writeln!(stdout, "[tool {status}]{elapsed}{extra}");
                }
                st.resume_busy_draft(&mut stdout, self.is_tty);
                let _ = stdout.flush();
                st.need_newline = false;
                st.stream_mode = StreamMode::None;
            }
            "agent_message_chunk" => {
                if let Some(content) = upd.get("content")
                    && content.get("type").and_then(Json::as_str) == Some("text")
                    && let Some(text) = content.get("text").and_then(Json::as_str)
                    && !text.is_empty()
                {
                    let text = sanitize_multiline(text);
                    st.suspend_busy_draft(&mut stdout);
                    if st.stream_mode != StreamMode::Message && st.need_newline {
                        let _ = stdout.write_all(b"\n");
                        st.need_newline = false;
                    }
                    if self.is_tty {
                        let rendered = st.md.push(&text);
                        if !rendered.is_empty() {
                            let _ = stdout.write_all(rendered.as_bytes());
                            st.need_newline = !rendered.ends_with('\n');
                        }
                        st.resume_busy_draft(&mut stdout, self.is_tty);
                        let _ = stdout.flush();
                    } else {
                        let _ = stdout.write_all(text.as_bytes());
                        let _ = stdout.flush();
                        st.need_newline = !text.ends_with('\n');
                    }
                    st.stream_mode = StreamMode::Message;
                }
            }
            "plan" => {
                if !self.quiet
                    && let Some(entries) = upd.get("entries").and_then(Json::as_array)
                    && !entries.is_empty()
                {
                    st.begin_block_line(&mut stdout, self.is_tty);
                    if self.is_tty {
                        let _ = writeln!(stdout, "\x1b[1;36m{}\x1b[0m", tr("◆ 计划", "◆ Plan"));
                    } else {
                        let _ = writeln!(stdout, "{}", tr("计划:", "Plan:"));
                    }
                    for entry in entries {
                        let content = sanitize_inline(
                            entry
                                .get("content")
                                .and_then(Json::as_str)
                                .unwrap_or("")
                                .trim(),
                        );
                        if content.is_empty() {
                            continue;
                        }
                        let status = entry
                            .get("status")
                            .and_then(Json::as_str)
                            .unwrap_or("pending");
                        if self.is_tty {
                            let (icon, style) = match status {
                                "completed" => ("\x1b[32m✓\x1b[0m", "\x1b[2m"),
                                "in_progress" => ("\x1b[36m◐\x1b[0m", ""),
                                _ => ("\x1b[2m○\x1b[0m", "\x1b[2m"),
                            };
                            let _ = writeln!(stdout, "  {icon} {style}{content}\x1b[0m");
                        } else {
                            let icon = match status {
                                "completed" => "[x]",
                                "in_progress" => "[~]",
                                _ => "[ ]",
                            };
                            let _ = writeln!(stdout, "  {icon} {content}");
                        }
                    }
                    st.need_newline = false;
                    st.stream_mode = StreamMode::None;
                    st.resume_busy_draft(&mut stdout, self.is_tty);
                    let _ = stdout.flush();
                }
            }
            "available_commands_update" => {
                if let Some(arr) = upd.get("availableCommands").and_then(Json::as_array) {
                    let cmds = parse_available_commands(arr);
                    self.set_remote_commands(cmds);
                    drop(stdout);
                    drop(st);
                    self.wake();
                }
            }
            "usage_update" | "usage" => {
                self.update_usage_from_json(upd);
            }
            "session_info_update" => {
                self.update_usage_from_json(upd);
                if let Some(title) = upd
                    .get("title")
                    .and_then(Json::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    let formatted = format_session_title(&self.app_name, title);
                    let clean = sanitize_title(&formatted);
                    let _ = write!(stdout, "\x1b]2;{clean}\x07");
                    let _ = stdout.flush();
                }
            }
            _ => {}
        }
    }

    pub(super) fn on_permission(&self, params: &Json) -> Option<String> {
        if self.skip_permissions() {
            return pick_auto_approve_option(params);
        }
        if !self.is_tty || !self.interactive {
            return pick_permission_option(params, PermissionDecision::Reject);
        }
        // ACP 服务端可以并发发起多个 `session/request_permission`；串行展示并依次占用
        // `perm` 槽，避免后到的请求覆盖前一个线程的等待槽使其永久悬挂。
        let _permission_gate = match self.perm_gate.lock() {
            Ok(gate) => gate,
            Err(poisoned) => poisoned.into_inner(),
        };
        if self.stop.load(Ordering::SeqCst)
            || !self.is_tty
            || !self.interactive
        {
            return pick_permission_option(params, PermissionDecision::Reject);
        }
        if self.skip_permissions() {
            return pick_auto_approve_option(params);
        }
        let tc = params.get("toolCall");
        let summary = sanitize_title(tc
            .and_then(|t| t.get("title").and_then(Json::as_str))
            .or_else(|| tc.and_then(|t| t.get("toolCallId").and_then(Json::as_str)))
            .unwrap_or_else(|| tr("工具权限", "tool permission")));
        let raw_block = tc
            .and_then(|t| t.get("rawInput"))
            .map(|v| format_tool_input_block(v, self.is_tty))
            .unwrap_or_default();
        let slot = Arc::new((Mutex::new(None), Condvar::new()));
        if let Ok(mut guard) = self.perm.lock() {
            *guard = Some(PermPending {
                slot: Arc::clone(&slot),
            });
        }
        if let Ok(mut st) = self.out.lock() {
            let mut stdout = io::stdout().lock();
            st.begin_block_line(&mut stdout, self.is_tty);
            let osc = format_osc7501(
                &self.app_name,
                "blocked",
                Some("permission"),
                Some(&summary),
                None,
            );
            let _ = stdout.write_all(osc.as_bytes());
            let perm_title = tr("▲ 权限确认", "▲ Permission");
            let _ = writeln!(stdout, "\x1b[J\x1b[1;33m{perm_title} · {summary}\x1b[0m{raw_block}");
            let _ = write!(
                stdout,
                "{}",
                tr(
                    "\x1b[33m│\x1b[0m \x1b[1;32m[y]\x1b[0m 允许一次   \x1b[1;36m[a]\x1b[0m 始终允许   \x1b[1;31m[n]\x1b[0m 拒绝   \x1b[2m(单键确认 · ^C 取消)\x1b[0m ",
                    "\x1b[33m│\x1b[0m \x1b[1;32m[y]\x1b[0m Allow once   \x1b[1;36m[a]\x1b[0m Always allow   \x1b[1;31m[n]\x1b[0m Reject   \x1b[2m(single key · ^C cancel)\x1b[0m ",
                )
            );
            let _ = stdout.flush();
            st.stream_mode = StreamMode::None;
        }
        self.wake();

        let (lock, cvar) = &*slot;
        let choice: Option<String> = if let Ok(mut g) = lock.lock() {
            loop {
                if let Some(v) = g.take() {
                    break v;
                }
                g = match cvar.wait(g) {
                    Ok(v) => v,
                    Err(_) => break None,
                };
            }
        } else {
            None
        };
        let (option_id, enable_auto) = decide_permission(params, choice.as_deref());
        if enable_auto {
            self.set_skip_permissions(true);
        }
        if let Some(choice) = choice.as_deref() {
            if option_id.is_some() {
                match choice {
                    "allow-once" => {
                        self.write_stdout(tr("\x1b[32m✓ 已允许\x1b[0m\n", "\x1b[32m✓ allowed\x1b[0m\n"))
                    }
                    "allow-always" => self.write_stdout(tr(
                        "\x1b[36m✓ 已始终允许\x1b[0m\n",
                        "\x1b[36m✓ always allowed\x1b[0m\n",
                    )),
                    _ => self.write_stdout(tr("\x1b[31m✗ 已拒绝\x1b[0m\n", "\x1b[31m✗ rejected\x1b[0m\n")),
                }
            } else {
                self.write_stdout(tr(
                    "\x1b[31m✗ 已拒绝（无可用选项）\x1b[0m\n",
                    "\x1b[31m✗ rejected (option unavailable)\x1b[0m\n",
                ));
            }
        }
        let next_state = if self.busy.load(Ordering::SeqCst) {
            "working"
        } else {
            "idle"
        };
        self.emit_status(next_state, None, None, None);
        option_id
    }

    pub(super) fn has_pending_permission(&self) -> bool {
        self.perm.lock().map(|g| g.is_some()).unwrap_or(false)
    }

    pub(super) fn resolve_permission_input(&self, answer: &str) -> bool {
        let pending = self.perm.lock().ok().and_then(|mut g| g.take());
        let Some(p) = pending else {
            return false;
        };
        let ans = answer.trim().to_ascii_lowercase();
        let choice = match ans.as_str() {
            "y" | "yes" => "allow-once",
            "a" | "always" => "allow-always",
            _ => "reject-once",
        };
        let (lock, cvar) = &*p.slot;
        if let Ok(mut g) = lock.lock() {
            *g = Some(Some(choice.to_owned()));
            cvar.notify_one();
        }
        true
    }

    pub(super) fn cancel_pending_permission(&self) {
        let pending = self.perm.lock().ok().and_then(|mut g| g.take());
        if let Some(p) = pending {
            let (lock, cvar) = &*p.slot;
            if let Ok(mut g) = lock.lock() {
                *g = Some(None);
                cvar.notify_one();
            }
        }
    }

    pub(super) fn on_process_exit(&self) {
        self.stop.store(true, Ordering::SeqCst);
        self.cancel_pending_permission();
        self.queue.push(None);
        self.wake();
    }

    pub(super) fn submit(&self, text: &str) {
        let cleaned = text.trim();
        if !cleaned.is_empty() {
            self.queue.push(Some(QueuedPrompt {
                text: cleaned.to_owned(),
                queued_followup: false,
            }));
        }
    }

    /// 更新运行中（`busy`）底部实时显示的追问草稿；传空字符串时擦除草稿行。
    pub(super) fn set_busy_draft(&self, text: &str) {
        if !self.is_tty {
            return;
        }
        if let Ok(mut st) = self.out.lock() {
            let mut stdout = io::stdout().lock();
            st.suspend_busy_draft(&mut stdout);
            if text.is_empty() {
                st.busy_draft = None;
            } else {
                st.busy_draft = Some(text.to_owned());
                st.resume_busy_draft(&mut stdout, self.is_tty);
            }
            let _ = stdout.flush();
        }
    }

    /// 运行中排队一条追问，返回当前队列中的位置（1-based）；空文本返回 0。
    pub(super) fn enqueue_followup(&self, text: &str) -> usize {
        self.set_busy_draft("");
        let cleaned = text.trim();
        if cleaned.is_empty() {
            return 0;
        }
        let pos = self.queue.push(Some(QueuedPrompt {
            text: cleaned.to_owned(),
            queued_followup: true,
        }));
        let preview = preview_text(cleaned, 80);
        if self.is_tty {
            self.print_line(&tr_fmt!(
                "\x1b[2m↳ [已排队 #{pos}] {preview}\x1b[0m",
                "\x1b[2m↳ [queued #{pos}] {preview}\x1b[0m"
            ));
        } else {
            self.print_line(&tr_fmt!(
                "[已排队 #{pos}] {preview}",
                "[queued #{pos}] {preview}"
            ));
        }
        pos
    }

    pub(super) fn finish_active_block(&self, exit_code: i32) {
        if !self.interactive {
            return;
        }
        if let Ok(mut st) = self.out.lock() {
            let mut stdout = io::stdout().lock();
            st.close_osc133_turn(&mut stdout, exit_code);
            let _ = stdout.flush();
        }
    }

    pub(super) fn worker_loop(self: Arc<Self>, bridge: Arc<AcpBridge>) {
        while !self.stop.load(Ordering::SeqCst) {
            let Some(item) = self.queue.pop_timeout(Duration::from_millis(200)) else {
                continue;
            };
            let Some(QueuedPrompt {
                text,
                queued_followup,
            }) = item
            else {
                break;
            };
            let session_id = self.current_session_id();
            self.busy.store(true, Ordering::SeqCst);
            let prompt_preview = preview_text(&text, 80);
            if self.interactive
                && let Ok(mut st) = self.out.lock()
            {
                let mut stdout = io::stdout().lock();
                if queued_followup {
                    st.begin_block_line(&mut stdout, self.is_tty);
                    let display = text.replace('\n', "\n  ");
                    if self.is_tty {
                        let _ = write!(
                            stdout,
                            "\x1b]133;A\x07\x1b[1;36m❯\x1b[0m {display}\x1b]133;B\x07\n\x1b]133;C\x07"
                        );
                    } else {
                        let _ = write!(
                            stdout,
                            "\x1b]133;A\x07❯ {display}\x1b]133;B\x07\n\x1b]133;C\x07"
                        );
                    }
                } else {
                    let _ = stdout.write_all(b"\x1b]133;C\x07");
                }
                let _ = stdout.flush();
                st.osc133_turn_open = true;
            }
            self.emit_status("working", None, Some(&prompt_preview), None);
            let res = bridge.request(
                "session/prompt",
                |w| {
                    w.field_str("sessionId", &session_id);
                    w.field_array("prompt", |w| {
                        w.object(|w| {
                            w.field_str("type", "text");
                            w.field_str("text", &text);
                        });
                    });
                },
                None,
            );
            let final_status: (&str, Option<&str>, Option<String>) = match res {
                Ok(resp) => {
                    if let Some(err) = resp.get("error") {
                        let msg = err
                            .get("message")
                            .and_then(Json::as_str)
                            .map(str::to_owned)
                            .unwrap_or_else(|| err.compact());
                        let msg = sanitize_multiline(&msg);
                        self.had_error.store(true, Ordering::SeqCst);
                        self.print_line(&tr_fmt!("\n[错误] {msg}", "\n[error] {msg}"));
                        self.finish_active_block(1);
                        let err_preview = preview_text(&msg, 180);
                        ("error", Some(tr("错误", "Error")), Some(err_preview))
                    } else {
                        if let Some(result) = resp.get("result") {
                            self.update_usage_from_json(result);
                        }
                        let stop_reason = resp
                            .get("result")
                            .and_then(|r| r.get("stopReason"))
                            .and_then(Json::as_str);
                        if stop_reason == Some("cancelled") {
                            self.print_line(tr("[已取消]", "[cancelled]"));
                            self.finish_active_block(130);
                            ("idle", None, None)
                        } else {
                            if let Ok(mut st) = self.out.lock() {
                                let mut stdout = io::stdout().lock();
                                if self.is_tty {
                                    st.flush_markdown(&mut stdout, true);
                                }
                                if st.need_newline {
                                    let _ = stdout.write_all(b"\n");
                                    st.need_newline = false;
                                }
                                let _ = stdout.flush();
                            }
                            self.finish_active_block(0);
                            ("done", None, None)
                        }
                    }
                }
                Err(err) => {
                    let err = sanitize_multiline(&err);
                    self.had_error.store(true, Ordering::SeqCst);
                    self.print_line(&tr_fmt!("\n[错误] {err}", "\n[error] {err}"));
                    self.finish_active_block(1);
                    let err_preview = preview_text(&err, 180);
                    ("error", Some(tr("错误", "Error")), Some(err_preview))
                }
            };
            self.busy.store(false, Ordering::SeqCst);
            if let Ok(mut st) = self.out.lock() {
                if self.is_tty {
                    let mut stdout = io::stdout().lock();
                    st.flush_markdown(&mut stdout, true);
                    let _ = stdout.flush();
                }
                st.tool_started_at = None;
                st.stream_mode = StreamMode::None;
            }
            let emitted_prompt =
                self.interactive && self.queue.is_empty() && !self.stop.load(Ordering::SeqCst);
            if emitted_prompt {
                if let Ok(mut st) = self.out.lock() {
                    st.busy_draft = None;
                    st.busy_draft_shown = false;
                }
                self.emit_prompt();
                // 唤醒 TTY 输入循环：若用户在运行中已输入半截草稿，可立即回显到新的 `❯ ` 输入框中。
                self.wake();
            }
            // 在 `emit_prompt`（含 `OSC 133;A`）之后发送最终状态，避免 `done`/`error` 被 `133;A` 清空；
            // 若刚在 `emit_prompt` 里发过 `idle` 则避免重复发送。
            if !(emitted_prompt && final_status.0 == "idle") {
                self.emit_status(
                    final_status.0,
                    None,
                    final_status.1,
                    final_status.2.as_deref(),
                );
            }
        }
    }
}

#[cfg(unix)]
impl Drop for TerminalUI {
    fn drop(&mut self) {
        // SAFETY: `wake_r` 与 `wake_w` 仅归本实例独占，析构时各关闭一次。
        unsafe {
            libc::close(self.wake_r);
            libc::close(self.wake_w);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn non_interactive_once_mode_never_blocks_on_permission_in_tty() {
        let ui = TerminalUI::new("dsh".to_owned(), false, true, true, false).expect("ui");
        // 服务端未公布任何选项时不臆造 optionId，也不会因等待确认而阻塞。
        assert_eq!(ui.on_permission(&Json::Null), None);

        let approved_ui =
            TerminalUI::new("dsh".to_owned(), true, true, true, false).expect("approved ui");
        assert_eq!(approved_ui.on_permission(&Json::Null), None);

        let custom = Json::parse(
            r#"{"options":[{"optionId":"opt_yes","kind":"allow_once"},{"optionId":"opt_no","kind":"reject_once"}]}"#,
        )
        .expect("valid json");
        assert_eq!(ui.on_permission(&custom).as_deref(), Some("opt_no"));
        assert_eq!(
            approved_ui.on_permission(&custom).as_deref(),
            Some("opt_yes")
        );

        let with_always = Json::parse(
            r#"{"options":[{"optionId":"opt_once","kind":"allow_once"},{"optionId":"opt_always","kind":"allow_always"}]}"#,
        )
        .expect("valid json");
        assert_eq!(
            pick_permission_option(&with_always, PermissionDecision::AllowOnce),
            Some("opt_once".to_owned())
        );
        assert_eq!(
            pick_permission_option(&with_always, PermissionDecision::AllowAlways),
            Some("opt_always".to_owned())
        );

        // 只公布 allow_always 时，"Allow once" 不得被静默升级为持久允许。
        let only_always = Json::parse(
            r#"{"options":[{"optionId":"opt_always","kind":"allow_always"},{"optionId":"opt_no","kind":"reject_once"}]}"#,
        )
        .expect("valid json");
        assert_eq!(
            pick_permission_option(&only_always, PermissionDecision::AllowOnce),
            None
        );
        assert_eq!(
            pick_auto_approve_option(&only_always),
            Some("opt_always".to_owned())
        );

        // 仅当语义一致的 allow_always 真正被选中时才开启会话级自动审批。
        assert_eq!(
            decide_permission(&only_always, Some("allow-once")),
            (None, false)
        );
        assert_eq!(
            decide_permission(&with_always, Some("allow-once")),
            (Some("opt_once".to_owned()), false)
        );
        assert_eq!(
            decide_permission(&with_always, Some("allow-always")),
            (Some("opt_always".to_owned()), true)
        );
        assert_eq!(
            decide_permission(&custom, Some("allow-always")),
            (None, false)
        );
        assert_eq!(pick_auto_approve_option(&custom), Some("opt_yes".to_owned()));
        assert_eq!(pick_auto_approve_option(&with_always), Some("opt_always".to_owned()));
    }

    #[test]
    fn remote_command_metadata_is_sanitized() {
        let raw = Json::parse(
            r#"[{"name":"/rev\u001b\u0007iew","description":"do\u001b]0;evil\u0007 it","input":{"hint":"t\u009b2J"}}]"#,
        )
        .expect("valid json");
        let cmds = parse_available_commands(raw.as_array().expect("array"));
        assert_eq!(cmds.len(), 1);
        assert_eq!(cmds[0].name, "review");
        assert_eq!(cmds[0].desc, "do]0;evil it");
        assert_eq!(cmds[0].input_hint.as_deref(), Some("t2J"));
        assert!(!cmds[0].desc.chars().any(char::is_control));
    }

    #[test]
    fn usage_extraction_formatting_and_footer_badges() {
        let j1 = Json::parse(r#"{"totalTokens":12450}"#).expect("json");
        assert_eq!(extract_usage_tokens(&j1), Some(12450));
        assert_eq!(format_tokens_compact(850), "850 tok");
        assert_eq!(format_tokens_compact(12450), "12.4k tok");
        assert_eq!(format_tokens_compact(1_250_000), "1.2M tok");

        let j2 = Json::parse(r#"{"usage":{"input_tokens":300,"output_tokens":700}}"#).expect("json");
        assert_eq!(extract_usage_tokens(&j2), Some(1000));

        let ui = TerminalUI::new("DeepSeek".to_owned(), false, true, false, true).expect("ui");
        ui.set_status_model("r1");
        ui.update_usage_from_json(&j1);
        ui.set_skip_permissions(true);
        let footer = ui.format_ready_footer(120);
        assert!(footer.contains("r1"));
        assert!(footer.contains("12.4k tok"));
        assert!(footer.contains(tr("自动审批", "auto")));
        assert!(footer.contains(tr("● 就绪", "● Ready")));

        let narrow = TerminalUI::format_status_footer("\x1b[32m", "● 就绪", " · model", 6);
        assert!(narrow.contains("● 就"));
    }

    #[test]
    fn prompt_queue_tracks_followups_and_clears_pending_without_dropping_shutdown() {
        let q = PromptQueue::new();
        assert_eq!(
            q.push(Some(QueuedPrompt {
                text: "first".to_owned(),
                queued_followup: true,
            })),
            1
        );
        assert_eq!(
            q.push(Some(QueuedPrompt {
                text: "second".to_owned(),
                queued_followup: true,
            })),
            2
        );
        assert_eq!(q.push(None), 2);
        assert_eq!(q.clear_pending(), 2);
        // Shutdown sentinel `None` is preserved
        assert!(matches!(q.pop_timeout(Duration::from_millis(10)), Some(None)));
        assert!(q.is_empty());
    }
}
