//! `tinc dsh-tty` 终端输出状态机、流式 Markdown 渲染、权限审批与提示词执行队列。

#![allow(unsafe_code)]

use std::collections::VecDeque;
use std::io::{self, Write};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use winc_config::Json;

use super::acp::AcpBridge;
use super::osc::{format_json_compact, format_osc7_cwd, format_osc7501, preview_text, sanitize_title};

#[derive(Clone, Copy, PartialEq, Eq)]
enum StreamMode {
    None,
    Thought,
    Message,
}

struct OutputState {
    stream_mode: StreamMode,
    need_newline: bool,
    md: crate::markdown::StreamAnsiRenderer,
}

impl OutputState {
    fn flush_markdown(&mut self, stdout: &mut impl Write, reset_state: bool) {
        let tail = self.md.flush(reset_state);
        if !tail.is_empty() {
            let _ = stdout.write_all(tail.as_bytes());
            self.need_newline = !tail.ends_with('\n');
        }
    }

    /// 冲刷待输出的流式 Markdown 尾部并在需要时补齐换行，为新一行状态/工具/权限输出做准备。
    fn begin_block_line(&mut self, stdout: &mut impl Write, is_tty: bool) {
        if is_tty {
            self.flush_markdown(stdout, false);
        }
        if self.need_newline {
            let _ = stdout.write_all(b"\n");
            self.need_newline = false;
        }
    }
}

struct PermPending {
    slot: Arc<(Mutex<Option<Option<String>>>, Condvar)>,
}

pub(super) struct PromptQueue {
    items: Mutex<VecDeque<Option<String>>>,
    cvar: Condvar,
}

impl PromptQueue {
    fn new() -> Self {
        Self {
            items: Mutex::new(VecDeque::new()),
            cvar: Condvar::new(),
        }
    }

    pub(super) fn push(&self, item: Option<String>) {
        if let Ok(mut q) = self.items.lock() {
            q.push_back(item);
            self.cvar.notify_one();
        }
    }

    fn pop_timeout(&self, timeout: Duration) -> Option<Option<String>> {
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

pub(super) struct TerminalUI {
    skip_permissions: bool,
    is_tty: bool,
    quiet: bool,
    /// 是否为交互模式（非 `--once`）：控制是否由 `dsh-tty` 自身发出 `OSC 133` 命令块与交互提示符，
    /// 以及是否允许在 TTY 中阻塞等待权限审批输入（`--once` 模式下无 stdin 读循环，未放权时直接拒绝以防死锁）。
    interactive: bool,
    out: Mutex<OutputState>,
    pub(super) stop: AtomicBool,
    pub(super) busy: AtomicBool,
    /// 记录本会话中是否有 prompt 请求失败（供 `--once` 模式返回非零退出码）。
    pub(super) had_error: AtomicBool,
    pub(super) queue: PromptQueue,
    perm: Mutex<Option<PermPending>>,
    #[cfg(unix)]
    pub(super) wake_r: libc::c_int,
    #[cfg(unix)]
    pub(super) wake_w: libc::c_int,
}

/// 从 ACP `session/request_permission` 的 `params.options` 中按语义 `kind` 挑选服务端实际定义的 `optionId`，
/// 找不到时回退标准默认值 `"allow-once"` / `"reject-once"`，避免因 ID 命名差异导致审批回复被服务端忽略或卡死。
fn pick_permission_option(params: &Json, allow: bool) -> String {
    let preferred_kinds: &[&str] = if allow {
        &["allow_once", "allow_always"]
    } else {
        &["reject_once", "reject_always"]
    };
    if let Some(options) = params.get("options").and_then(Json::as_array) {
        for wanted in preferred_kinds {
            if let Some(id) = options.iter().find_map(|opt| {
                let kind = opt.get("kind").and_then(Json::as_str)?;
                (kind == *wanted)
                    .then(|| opt.get("optionId").and_then(Json::as_str))
                    .flatten()
            }) {
                return id.to_owned();
            }
        }
    }
    if allow {
        "allow-once".to_owned()
    } else {
        "reject-once".to_owned()
    }
}

impl TerminalUI {
    pub(super) fn new(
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
            skip_permissions,
            is_tty,
            quiet,
            interactive,
            out: Mutex::new(OutputState {
                stream_mode: StreamMode::None,
                need_newline: false,
                md: crate::markdown::StreamAnsiRenderer::default(),
            }),
            stop: AtomicBool::new(false),
            busy: AtomicBool::new(false),
            had_error: AtomicBool::new(false),
            queue: PromptQueue::new(),
            perm: Mutex::new(None),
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
        self.write_stdout(&format_osc7501(state, kind, title, msg));
    }

    pub(super) fn emit_title(&self, title: &str) {
        let clean = sanitize_title(title);
        self.write_stdout(&format!("\x1b]2;{clean}\x07"));
    }

    pub(super) fn emit_cwd(&self, path: &Path) {
        self.write_stdout(&format_osc7_cwd(path));
    }

    pub(super) fn emit_prompt(&self) {
        self.write_stdout("\x1b]133;A\x07> \x1b]133;B\x07");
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
                    let _ = writeln!(stdout, "\x1b[2m[thought] {snip}\x1b[0m");
                    let _ = stdout.flush();
                    st.stream_mode = StreamMode::Thought;
                }
            }
            "tool_call" => {
                let title = upd.get("title").and_then(Json::as_str).unwrap_or("tool");
                let raw_str = match upd.get("rawInput") {
                    Some(Json::String(s)) => preview_text(s, 140),
                    Some(other) => preview_text(&format_json_compact(other), 140),
                    None => String::new(),
                };
                let osc = format_osc7501(
                    "working",
                    None,
                    Some(title),
                    (!raw_str.is_empty()).then_some(raw_str.as_str()),
                );
                let _ = stdout.write_all(osc.as_bytes());
                if !self.quiet {
                    st.begin_block_line(&mut stdout, self.is_tty);
                    let _ = writeln!(stdout, "\x1b[36m[tool] {title}\x1b[0m {raw_str}");
                    st.stream_mode = StreamMode::None;
                } else if st.stream_mode == StreamMode::Message {
                    // 静默模式下仍需在工具调用前冲刷已有正文并换行，避免工具前后的回复粘在同一行。
                    st.begin_block_line(&mut stdout, self.is_tty);
                    st.stream_mode = StreamMode::None;
                }
                let _ = stdout.flush();
            }
            "tool_call_update" => {
                if self.quiet {
                    return;
                }
                let status = upd.get("status").and_then(Json::as_str).unwrap_or("");
                st.begin_block_line(&mut stdout, self.is_tty);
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
                let _ = writeln!(stdout, "\x1b[2m[tool {status}]{extra}\x1b[0m");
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
                    if st.stream_mode != StreamMode::Message && st.need_newline {
                        let _ = stdout.write_all(b"\n");
                        st.need_newline = false;
                    }
                    if self.is_tty {
                        let rendered = st.md.push(text);
                        if !rendered.is_empty() {
                            let _ = stdout.write_all(rendered.as_bytes());
                            let _ = stdout.flush();
                            st.need_newline = !rendered.ends_with('\n');
                        }
                    } else {
                        let _ = stdout.write_all(text.as_bytes());
                        let _ = stdout.flush();
                        st.need_newline = !text.ends_with('\n');
                    }
                    st.stream_mode = StreamMode::Message;
                }
            }
            _ => {}
        }
    }

    pub(super) fn on_permission(&self, params: &Json) -> Option<String> {
        if self.skip_permissions {
            return Some(pick_permission_option(params, true));
        }
        if !self.is_tty || !self.interactive {
            return Some(pick_permission_option(params, false));
        }
        let tc = params.get("toolCall");
        let summary = tc
            .and_then(|t| t.get("title").and_then(Json::as_str))
            .or_else(|| tc.and_then(|t| t.get("toolCallId").and_then(Json::as_str)))
            .unwrap_or("tool permission");
        let slot = Arc::new((Mutex::new(None), Condvar::new()));
        if let Ok(mut guard) = self.perm.lock() {
            *guard = Some(PermPending {
                slot: Arc::clone(&slot),
            });
        }
        if let Ok(mut st) = self.out.lock() {
            let mut stdout = io::stdout().lock();
            st.begin_block_line(&mut stdout, self.is_tty);
            let osc = format_osc7501("blocked", Some("permission"), Some(summary), None);
            let _ = stdout.write_all(osc.as_bytes());
            let _ = write!(stdout, "[permission] Allow {summary}? [y/N] ");
            let _ = stdout.flush();
            st.stream_mode = StreamMode::None;
        }
        self.wake();

        let (lock, cvar) = &*slot;
        let decision = if let Ok(mut g) = lock.lock() {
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
        }
        .map(|choice| pick_permission_option(params, choice == "allow-once"));
        let next_state = if self.busy.load(Ordering::SeqCst) {
            "working"
        } else {
            "idle"
        };
        self.emit_status(next_state, None, None, None);
        decision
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
        let choice = if matches!(ans.as_str(), "y" | "yes") {
            "allow-once"
        } else {
            "reject-once"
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
            self.queue.push(Some(cleaned.to_owned()));
        }
    }

    pub(super) fn worker_loop(self: Arc<Self>, bridge: Arc<AcpBridge>, session_id: String) {
        while !self.stop.load(Ordering::SeqCst) {
            let Some(item) = self.queue.pop_timeout(Duration::from_millis(200)) else {
                continue;
            };
            let Some(text) = item else {
                break;
            };
            self.busy.store(true, Ordering::SeqCst);
            let prompt_preview = preview_text(&text, 80);
            if self.interactive {
                self.write_stdout("\x1b]133;C\x07");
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
            match res {
                Ok(resp) => {
                    if let Some(err) = resp.get("error") {
                        let msg = err
                            .get("message")
                            .and_then(Json::as_str)
                            .map(str::to_owned)
                            .unwrap_or_else(|| format_json_compact(err));
                        self.had_error.store(true, Ordering::SeqCst);
                        self.print_line(&format!("\n[error] {msg}"));
                        if self.interactive {
                            self.write_stdout("\x1b]133;D;1\x07");
                        }
                        let err_preview = preview_text(&msg, 180);
                        self.emit_status("error", None, Some("Error"), Some(&err_preview));
                    } else {
                        let stop_reason = resp
                            .get("result")
                            .and_then(|r| r.get("stopReason"))
                            .and_then(Json::as_str);
                        if stop_reason == Some("cancelled") {
                            self.print_line("[cancelled]");
                            if self.interactive {
                                self.write_stdout("\x1b]133;D;130\x07");
                            }
                            self.emit_status("idle", None, None, None);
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
                            if self.interactive {
                                self.write_stdout("\x1b]133;D;0\x07");
                            }
                            self.emit_status("done", None, None, None);
                        }
                    }
                }
                Err(err) => {
                    self.had_error.store(true, Ordering::SeqCst);
                    self.print_line(&format!("\n[error] {err}"));
                    if self.interactive {
                        self.write_stdout("\x1b]133;D;1\x07");
                    }
                    let err_preview = preview_text(&err, 180);
                    self.emit_status("error", None, Some("Error"), Some(&err_preview));
                }
            }
            self.busy.store(false, Ordering::SeqCst);
            if let Ok(mut st) = self.out.lock() {
                if self.is_tty {
                    let mut stdout = io::stdout().lock();
                    st.flush_markdown(&mut stdout, true);
                    let _ = stdout.flush();
                }
                st.stream_mode = StreamMode::None;
            }
            if self.interactive && self.queue.is_empty() && !self.stop.load(Ordering::SeqCst) {
                self.emit_prompt();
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
        let ui = TerminalUI::new(false, true, true, false).expect("ui");
        assert_eq!(ui.on_permission(&Json::Null).as_deref(), Some("reject-once"));

        let approved_ui = TerminalUI::new(true, true, true, false).expect("approved ui");
        assert_eq!(
            approved_ui.on_permission(&Json::Null).as_deref(),
            Some("allow-once")
        );

        let custom = Json::parse(
            r#"{"options":[{"optionId":"opt_yes","kind":"allow_once"},{"optionId":"opt_no","kind":"reject_once"}]}"#,
        )
        .expect("valid json");
        assert_eq!(ui.on_permission(&custom).as_deref(), Some("opt_no"));
        assert_eq!(
            approved_ui.on_permission(&custom).as_deref(),
            Some("opt_yes")
        );
    }
}
