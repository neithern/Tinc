//! `DeepSeek` Harness ACP JSON-RPC 2.0 NDJSON 桥接与模型/推理强度配置解析。

use std::collections::{HashMap, VecDeque};
use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use winc_json::Json;

use crate::json_writer::JsonWriter;
use crate::registry::AcpServerSpec;

use super::osc::{sanitize_multiline, sanitize_title};
use super::ui::TerminalUI;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ModelOption {
    provider: String,
    model_id: String,
    opaque_value: String,
    label: String,
}

impl ModelOption {
    fn display_id(&self) -> String {
        if self.provider.is_empty() {
            self.model_id.clone()
        } else {
            format!("{}/{}", self.provider, self.model_id)
        }
    }

    fn readable_name(&self) -> String {
        let name = self.label.trim();
        if !name.is_empty() {
            name.to_owned()
        } else {
            self.display_id()
        }
    }
}

fn parse_model_options(config_options: &[Json]) -> (Vec<ModelOption>, Option<String>) {
    let Some(opt) = config_options
        .iter()
        .find(|o| o.get("id").and_then(Json::as_str) == Some("model"))
    else {
        return (Vec::new(), None);
    };
    let mut entries = Vec::new();
    if let Some(options) = opt.get("options").and_then(Json::as_array) {
        for item in options {
            if let Some(sub) = item.get("options").and_then(Json::as_array) {
                let group = item.get("group").and_then(Json::as_str).unwrap_or("");
                for entry in sub {
                    push_model_entry(&mut entries, group, entry);
                }
            } else {
                push_model_entry(&mut entries, "", item);
            }
        }
    }
    let current = opt
        .get("currentValue")
        .and_then(Json::as_str)
        .map(str::to_owned);
    (entries, current)
}

fn push_model_entry(entries: &mut Vec<ModelOption>, group: &str, entry: &Json) {
    let val = entry.get("value").and_then(Json::as_str).unwrap_or("");
    let mut prov = group.to_owned();
    let mut model_id = val.to_owned();
    if let Some(Json::Array(arr)) = Json::parse(val)
        && arr.len() == 2
        && let (Some(p), Some(m)) = (arr[0].as_str(), arr[1].as_str())
    {
        prov = p.to_owned();
        model_id = m.to_owned();
    }
    let label = entry
        .get("name")
        .and_then(Json::as_str)
        .unwrap_or(&model_id)
        .to_owned();
    entries.push(ModelOption {
        provider: sanitize_title(&prov),
        model_id: sanitize_title(&model_id),
        opaque_value: val.to_owned(),
        label: sanitize_title(&label),
    });
}

pub(super) fn resolve_model_value(
    config_options: &[Json],
    target: &str,
) -> Result<String, String> {
    let (entries, _) = parse_model_options(config_options);
    if entries.is_empty() {
        return Err("ACP session advertised no selectable models".to_owned());
    }
    if let Some(hit) = entries.iter().find(|e| e.opaque_value == target) {
        return Ok(hit.opaque_value.clone());
    }
    if let Some(hit) = entries
        .iter()
        .find(|e| !e.provider.is_empty() && e.display_id() == target)
    {
        return Ok(hit.opaque_value.clone());
    }
    let bare: Vec<&ModelOption> = entries.iter().filter(|e| e.model_id == target).collect();
    if bare.len() == 1 {
        return Ok(bare[0].opaque_value.clone());
    }
    if bare.len() > 1 {
        let choices = bare
            .iter()
            .map(|e| e.display_id())
            .collect::<Vec<_>>()
            .join(", ");
        return Err(format!("ambiguous model {target:?}; use one of: {choices}"));
    }
    let by_name: Vec<&ModelOption> = entries
        .iter()
        .filter(|e| e.readable_name().eq_ignore_ascii_case(target))
        .collect();
    if by_name.len() == 1 {
        return Ok(by_name[0].opaque_value.clone());
    }
    if by_name.len() > 1 {
        let choices = by_name
            .iter()
            .map(|e| e.display_id())
            .collect::<Vec<_>>()
            .join(", ");
        return Err(format!("ambiguous model {target:?}; use one of: {choices}"));
    }
    let avail = entries
        .iter()
        .take(12)
        .map(ModelOption::display_id)
        .collect::<Vec<_>>()
        .join(", ");
    let suffix = if entries.len() > 12 { "..." } else { "" };
    Err(format!("unknown model {target:?}; available: {avail}{suffix}"))
}

pub(super) fn format_model_label(config_options: &[Json]) -> String {
    let (entries, current) = parse_model_options(config_options);
    let model = if let Some(cur) = current.as_deref() {
        if let Some(e) = entries.iter().find(|e| e.opaque_value == cur) {
            e.readable_name()
        } else {
            sanitize_title(cur)
        }
    } else {
        "default".to_owned()
    };
    if let Some((_, effort)) = parse_effort_options(config_options)
        && !effort.is_empty()
    {
        format!("{model} · {}", sanitize_title(effort))
    } else {
        model
    }
}

/// 供 `/model`、`/thinking` 键盘交互选择列表使用的结构化选项。
#[cfg(unix)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct PickerOption {
    pub(super) value: String,
    pub(super) label: String,
    pub(super) detail: String,
    pub(super) is_current: bool,
}

/// 返回可供交互列表选择的 ACP 模型选项（供 `/model` 键盘选择器使用）。
#[cfg(unix)]
pub(super) fn list_model_picker_options(config_options: &[Json]) -> Vec<PickerOption> {
    let (entries, current) = parse_model_options(config_options);
    let cur = current.as_deref().unwrap_or("");
    entries
        .into_iter()
        .map(|entry| {
            let name = entry.readable_name();
            let id = entry.display_id();
            let detail = if !id.is_empty() && id != name {
                id
            } else {
                String::new()
            };
            PickerOption {
                is_current: entry.opaque_value == cur,
                value: entry.opaque_value,
                label: name,
                detail,
            }
        })
        .collect()
}

fn parse_effort_options(config_options: &[Json]) -> Option<(Vec<&str>, &str)> {
    let opt = config_options
        .iter()
        .find(|o| o.get("id").and_then(Json::as_str) == Some("reasoning_effort"))?;
    let current = opt
        .get("currentValue")
        .and_then(Json::as_str)
        .unwrap_or("");
    // 与 `parse_model_options` 相同：ACP `select` 选项既可以是平铺条目，
    // 也可以按 `group` 分组（分组条目本身不含 `value`）。
    let mut values = Vec::new();
    if let Some(options) = opt.get("options").and_then(Json::as_array) {
        for item in options {
            if let Some(sub) = item.get("options").and_then(Json::as_array) {
                values.extend(
                    sub.iter()
                        .filter_map(|entry| entry.get("value").and_then(Json::as_str)),
                );
            } else if let Some(value) = item.get("value").and_then(Json::as_str) {
                values.push(value);
            }
        }
    }
    Some((values, current))
}

/// 返回可供交互列表选择的思考/推理强度选项（供 `/thinking` 键盘选择器使用）。
#[cfg(unix)]
pub(super) fn list_effort_picker_options(config_options: &[Json]) -> Vec<PickerOption> {
    let Some((values, current)) = parse_effort_options(config_options) else {
        return Vec::new();
    };
    values
        .into_iter()
        .map(|v| PickerOption {
            value: v.to_owned(),
            label: sanitize_title(v),
            detail: String::new(),
            is_current: v == current,
        })
        .collect()
}

pub(super) fn resolve_effort_value(
    config_options: &[Json],
    effort: &str,
) -> Result<String, String> {
    let Some((valid, _)) = parse_effort_options(config_options) else {
        return Err("active model does not support --effort (no reasoning_effort option)".to_owned());
    };
    if !valid.is_empty() && !valid.contains(&effort) {
        let choices = valid
            .iter()
            .map(|v| sanitize_title(v))
            .collect::<Vec<_>>()
            .join(", ");
        return Err(format!(
            "unsupported effort {effort:?}; choose from: {}",
            choices
        ));
    }
    Ok(effort.to_owned())
}

enum PendingSlot {
    Waiting,
    Response(Json),
    Eof,
}

struct PendingState {
    next_id: u64,
    eof: bool,
    slots: HashMap<u64, Arc<(Mutex<PendingSlot>, Condvar)>>,
}

/// ACP NDJSON / stderr 单行上限：防止异常或恶意服务端持续输出无换行的超长行耗尽内存。
const MAX_NDJSON_LINE_BYTES: usize = 8 * 1024 * 1024;

enum CappedLine {
    Line(Vec<u8>),
    TooLong,
    Eof,
}

/// 读取一行原始字节，但仅在行长度不超过 `max` 时累积；超长行会被完整丢弃到换行（或 EOF）为止，
/// 既不无限分配内存，也不会把超长行的残余误当作下一条协议消息。
fn read_line_capped(reader: &mut impl BufRead, max: usize) -> std::io::Result<CappedLine> {
    let mut buf = Vec::new();
    let mut too_long = false;
    loop {
        let (take, newline) = {
            let available = match reader.fill_buf() {
                Ok(bytes) => bytes,
                Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(err) => return Err(err),
            };
            if available.is_empty() {
                return Ok(if too_long {
                    CappedLine::TooLong
                } else if buf.is_empty() {
                    CappedLine::Eof
                } else {
                    CappedLine::Line(buf)
                });
            }
            match available.iter().position(|&b| b == b'\n') {
                Some(at) => {
                    if !too_long {
                        if buf.len().saturating_add(at) > max {
                            too_long = true;
                            buf.clear();
                            buf.shrink_to_fit();
                        } else {
                            buf.extend_from_slice(&available[..at]);
                        }
                    }
                    (at + 1, true)
                }
                None => {
                    if !too_long {
                        if buf.len().saturating_add(available.len()) > max {
                            too_long = true;
                            buf.clear();
                            buf.shrink_to_fit();
                        } else {
                            buf.extend_from_slice(available);
                        }
                    }
                    (available.len(), false)
                }
            }
        };
        reader.consume(take);
        if newline {
            return Ok(if too_long {
                CappedLine::TooLong
            } else {
                CappedLine::Line(buf)
            });
        }
    }
}

pub(super) struct AcpBridge {
    stdin: Mutex<Option<ChildStdin>>,
    pending: Mutex<PendingState>,
    stderr_tail: Arc<Mutex<VecDeque<String>>>,
}

impl AcpBridge {
    pub(super) fn spawn(
        spec: &AcpServerSpec,
        cwd: &Path,
        skip_permissions: bool,
        ui: Arc<TerminalUI>,
    ) -> Result<(Arc<Self>, Child), String> {
        let mut cmd = Command::new(&spec.program);
        for arg in &spec.args {
            cmd.arg(arg);
        }
        cmd.current_dir(cwd);
        if let Some(path) = crate::registry::child_path_env(&spec.program) {
            cmd.env("PATH", path);
        }
        for (k, v) in &spec.env {
            cmd.env(k, v);
        }
        if skip_permissions && spec.dsh_approve_env {
            cmd.env("DSH_PERMISSION_MODE", "danger-full-access");
        }
        cmd.stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            // 独立进程组，便于退出或强杀时连同 `dsh-ptc-runtime-node` 等孙进程一并回收，
            // 防止孤儿孙进程长期持有 stdout 管道或驻留后台。
            cmd.process_group(0);
        }

        let mut child = cmd
            .spawn()
            .map_err(|e| format!("failed to launch `{}`: {e}", spec.program))?;
        let stdin = child.stdin.take();
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| "failed to capture dsh stdout".to_owned())?;
        let stderr = child
            .stderr
            .take()
            .ok_or_else(|| "failed to capture dsh stderr".to_owned())?;

        let stderr_tail = Arc::new(Mutex::new(VecDeque::with_capacity(20)));
        let bridge = Arc::new(Self {
            stdin: Mutex::new(stdin),
            pending: Mutex::new(PendingState {
                next_id: 0,
                eof: false,
                slots: HashMap::new(),
            }),
            stderr_tail: Arc::clone(&stderr_tail),
        });

        // stderr 尾部缓存线程
        thread::spawn(move || {
            let mut reader = BufReader::new(stderr);
            loop {
                match read_line_capped(&mut reader, MAX_NDJSON_LINE_BYTES) {
                    Ok(CappedLine::Line(bytes)) => {
                        let text = String::from_utf8_lossy(&bytes);
                        let trimmed = text.trim_end_matches(['\r', '\n']).trim();
                        if !trimmed.is_empty()
                            && let Ok(mut tail) = stderr_tail.lock()
                        {
                            if tail.len() >= 20 {
                                tail.pop_front();
                            }
                            tail.push_back(trimmed.to_owned());
                        }
                    }
                    Ok(CappedLine::TooLong) => {}
                    Ok(CappedLine::Eof) | Err(_) => break,
                }
            }
        });

        // stdout NDJSON-RPC 读线程
        let reader_bridge = Arc::clone(&bridge);
        let reader_ui = Arc::clone(&ui);
        thread::spawn(move || {
            let mut reader = BufReader::new(stdout);
            loop {
                match read_line_capped(&mut reader, MAX_NDJSON_LINE_BYTES) {
                    Ok(CappedLine::Line(bytes)) => {
                        let text = String::from_utf8_lossy(&bytes);
                        let trimmed = text.trim();
                        if !trimmed.is_empty()
                            && let Some(msg) = Json::parse(trimmed)
                        {
                            reader_bridge.dispatch_incoming(msg, &reader_ui);
                        }
                    }
                    Ok(CappedLine::TooLong) => {}
                    Ok(CappedLine::Eof) | Err(_) => break,
                }
            }
            reader_bridge.mark_eof();
            reader_ui.on_process_exit();
        });

        Ok((bridge, child))
    }

    pub(super) fn stderr_summary(&self) -> String {
        self.stderr_tail
            .lock()
            .map(|t| {
                sanitize_multiline(&t.iter().cloned().collect::<Vec<_>>().join(" | "))
            })
            .unwrap_or_default()
    }

    pub(super) fn close_stdin(&self) {
        if let Ok(mut guard) = self.stdin.lock() {
            guard.take();
        }
    }

    fn send_raw_line(&self, line: &str) -> Result<(), String> {
        let mut guard = self
            .stdin
            .lock()
            .map_err(|_| "dsh stdin lock poisoned".to_owned())?;
        let stdin = guard
            .as_mut()
            .ok_or_else(|| "dsh stdin closed".to_owned())?;
        stdin
            .write_all(line.as_bytes())
            .and_then(|()| stdin.write_all(b"\n"))
            .and_then(|()| stdin.flush())
            .map_err(|e| format!("dsh stdin write failed: {e}"))
    }

    pub(super) fn request(
        &self,
        method: &str,
        write_params: impl FnOnce(&mut JsonWriter),
        timeout: Option<Duration>,
    ) -> Result<Json, String> {
        let (req_id, slot) = {
            let mut st = self
                .pending
                .lock()
                .map_err(|_| "pending lock poisoned".to_owned())?;
            if st.eof {
                return Err("ACP process has exited".to_owned());
            }
            st.next_id += 1;
            let id = st.next_id;
            let slot = Arc::new((Mutex::new(PendingSlot::Waiting), Condvar::new()));
            st.slots.insert(id, Arc::clone(&slot));
            (id, slot)
        };

        let mut w = JsonWriter::with_capacity(256);
        w.object(|w| {
            w.field_str("jsonrpc", "2.0");
            w.field_display("id", req_id);
            w.field_str("method", method);
            w.field_object("params", write_params);
        });
        let payload = w.into_string();
        if let Err(err) = self.send_raw_line(&payload) {
            if let Ok(mut st) = self.pending.lock() {
                st.slots.remove(&req_id);
            }
            return Err(err);
        }

        let (lock, cvar) = &*slot;
        let mut guard = lock
            .lock()
            .map_err(|_| "response slot lock poisoned".to_owned())?;
        let deadline = timeout.map(|d| Instant::now() + d);
        while matches!(*guard, PendingSlot::Waiting) {
            if let Some(dl) = deadline {
                let now = Instant::now();
                if now >= dl {
                    // 先释放 slot 锁再取 pending 锁：`mark_eof` 会持有 pending 再逐个通知 slot，
                    // 两条相反加锁顺序相遇会形成 ABBA 死锁。
                    drop(guard);
                    if let Ok(mut st) = self.pending.lock() {
                        st.slots.remove(&req_id);
                    }
                    return Err(format!("ACP {method} timed out"));
                }
                let (g, _) = cvar
                    .wait_timeout(guard, dl - now)
                    .map_err(|_| "condvar wait poisoned".to_owned())?;
                guard = g;
            } else {
                guard = cvar
                    .wait(guard)
                    .map_err(|_| "condvar wait poisoned".to_owned())?;
            }
        }
        match std::mem::replace(&mut *guard, PendingSlot::Eof) {
            PendingSlot::Response(msg) => Ok(msg),
            PendingSlot::Eof | PendingSlot::Waiting => Err("ACP connection closed".to_owned()),
        }
    }

    pub(super) fn notify(
        &self,
        method: &str,
        write_params: impl FnOnce(&mut JsonWriter),
    ) -> Result<(), String> {
        let mut w = JsonWriter::with_capacity(128);
        w.object(|w| {
            w.field_str("jsonrpc", "2.0");
            w.field_str("method", method);
            w.field_object("params", write_params);
        });
        self.send_raw_line(&w.into_string())
    }

    fn reply_permission(&self, req_id: &Json, option_id: Option<&str>) {
        let id_raw = req_id.compact();
        let mut w = JsonWriter::with_capacity(160);
        w.object(|w| {
            w.field_str("jsonrpc", "2.0");
            w.field_raw("id", &id_raw);
            w.field_object("result", |w| {
                w.field_object("outcome", |w| match option_id {
                    Some(opt) => {
                        w.field_str("outcome", "selected");
                        w.field_str("optionId", opt);
                    }
                    None => {
                        w.field_str("outcome", "cancelled");
                    }
                });
            });
        });
        let _ = self.send_raw_line(&w.into_string());
    }

    fn reply_error(&self, req_id: &Json, code: i64, message: &str) {
        let id_raw = req_id.compact();
        let mut w = JsonWriter::with_capacity(128);
        w.object(|w| {
            w.field_str("jsonrpc", "2.0");
            w.field_raw("id", &id_raw);
            w.field_object("error", |w| {
                w.field_display("code", code);
                w.field_str("message", message);
            });
        });
        let _ = self.send_raw_line(&w.into_string());
    }

    fn dispatch_incoming(self: &Arc<Self>, msg: Json, ui: &Arc<TerminalUI>) {
        let Some(obj) = msg.as_object() else {
            return;
        };
        // 宽松处理把 `"id": null` 写进 notification 的非规范服务端：视为无 id 的通知，
        // 避免把 `session/update` 误路由到服务端请求分支而用 null id 回复 -32601 / 丢弃更新。
        let id = obj.get("id").filter(|value| !matches!(**value, Json::Null));
        let has_id = id.is_some();
        let method = obj.get("method").and_then(Json::as_str);

        if has_id && method.is_none() {
            let id_num = match id {
                Some(Json::Number(n)) if *n >= 0.0 && n.fract() == 0.0 => Some(*n as u64),
                _ => None,
            };
            if let Some(id_num) = id_num
                && let Some(slot) = self
                    .pending
                    .lock()
                    .ok()
                    .and_then(|mut st| st.slots.remove(&id_num))
            {
                let (lock, cvar) = &*slot;
                if let Ok(mut g) = lock.lock() {
                    *g = PendingSlot::Response(msg);
                    cvar.notify_one();
                }
            }
        } else if let (Some(req_id), Some(method_name)) = (id.cloned(), method) {
            if method_name == "session/request_permission" {
                let params = obj.get("params").cloned().unwrap_or(Json::Null);
                let bridge = Arc::clone(self);
                let ui_clone = Arc::clone(ui);
                thread::spawn(move || {
                    let option_id = ui_clone.on_permission(&params);
                    bridge.reply_permission(&req_id, option_id.as_deref());
                });
            } else {
                self.reply_error(&req_id, -32601, &format!("Method not found: {method_name}"));
            }
        } else if method == Some("session/update")
            && let Some(params) = obj.get("params")
        {
            ui.on_update(params);
        }
    }

    pub(super) fn mark_eof(&self) {
        // 先在 pending 锁内取走待通知槽并释放该锁，再逐个加 slot 锁，
        // 避免与请求超时路径的「slot → pending」顺序形成 ABBA 死锁。
        let slots: Vec<_> = match self.pending.lock() {
            Ok(mut st) => {
                st.eof = true;
                st.slots.drain().map(|(_, slot)| slot).collect()
            }
            Err(_) => Vec::new(),
        };
        for slot in slots {
            let (lock, cvar) = &*slot;
            if let Ok(mut g) = lock.lock() {
                *g = PendingSlot::Eof;
                cvar.notify_one();
            }
        }
    }
}

pub(super) fn set_acp_config_option(
    bridge: &AcpBridge,
    sid: &str,
    config_id: &str,
    value: &str,
    config_opts: &mut Vec<Json>,
) -> Result<(), String> {
    let resp = bridge.request(
        "session/set_config_option",
        |w| {
            w.field_str("sessionId", sid);
            w.field_str("configId", config_id);
            w.field_str("value", value);
        },
        Some(Duration::from_secs(15)),
    )?;
    apply_config_option_response(config_id, &resp, config_opts)
}

/// 只有服务端明确返回 `result.configOptions` 时才更新本地选项并报告成功；
/// 缺少 result/configOptions 视为协议失败，保留旧配置，避免 UI 把未确认的切换显示为成功。
fn apply_config_option_response(
    config_id: &str,
    resp: &Json,
    config_opts: &mut Vec<Json>,
) -> Result<(), String> {
    if let Some(err) = resp.get("error") {
        return Err(format!(
            "ACP set {config_id} failed: {}",
            err.compact()
        ));
    }
    let result = resp
        .get("result")
        .ok_or_else(|| format!("ACP set {config_id} response missing result"))?;
    let updated = result
        .get("configOptions")
        .and_then(Json::as_array)
        .ok_or_else(|| format!("ACP set {config_id} response missing configOptions"))?;
    *config_opts = updated.to_vec();
    Ok(())
}

/// 发送标准 ACP `initialize` 握手请求并返回其 `result` 对象（供会话启动与探活共用）。
fn send_initialize(bridge: &AcpBridge, timeout: Duration) -> Result<Json, String> {
    let resp = bridge.request(
        "initialize",
        |w| {
            w.field_display("protocolVersion", 1);
            w.field_object("clientCapabilities", |_| {});
            w.field_object("clientInfo", |w| {
                w.field_str("name", "acp-tty");
                w.field_str("version", winc_version::VERSION);
            });
        },
        Some(timeout),
    )?;
    if let Some(err) = resp.get("error") {
        return Err(format!("ACP initialize failed: {}", err.compact()));
    }
    resp.get("result")
        .cloned()
        .ok_or_else(|| "ACP initialize response missing result".to_owned())
}

/// 仅发送 ACP `session/new`（按需注入 Tinc MCP 服务），
/// 返回 `(session_id, config_options)`；供首次启动与交互式 `/new` 重置会话共用。
pub(super) fn create_session(
    bridge: &AcpBridge,
    cwd_str: &str,
    tinc_mcp_bin: Option<&Path>,
) -> Result<(String, Vec<Json>), String> {
    let r_new = bridge.request(
        "session/new",
        |w| {
            w.field_str("cwd", cwd_str);
            w.field_array("mcpServers", |w| {
                if let Some(tinc_bin) = tinc_mcp_bin {
                    let cmd = tinc_bin.to_string_lossy();
                    w.object(|w| {
                        w.field_str("name", "tinc");
                        w.field_str("command", &cmd);
                        w.field_array("args", |w| {
                            w.val_str("mcp");
                        });
                        w.field_array("env", |_| {});
                    });
                }
            });
        },
        Some(Duration::from_secs(30)),
    )?;
    if let Some(err) = r_new.get("error") {
        return Err(format!("ACP session/new failed: {}", err.compact()));
    }
    let res_new = r_new
        .get("result")
        .ok_or_else(|| "ACP session/new missing result".to_owned())?;
    let sid = res_new
        .get("sessionId")
        .and_then(Json::as_str)
        .ok_or_else(|| "ACP session/new missing sessionId".to_owned())?
        .to_owned();
    let config_opts: Vec<Json> = res_new
        .get("configOptions")
        .and_then(Json::as_array)
        .map(<[Json]>::to_vec)
        .unwrap_or_default();
    Ok((sid, config_opts))
}

/// 完成 ACP `initialize` + `session/new` 握手（按需注入 Tinc MCP 服务并应用 `--model` / `--effort` 覆盖），
/// 返回 `(session_id, config_options)`。
pub(super) fn initialize_session(
    bridge: &AcpBridge,
    cwd_str: &str,
    model: Option<&str>,
    effort: Option<&str>,
    tinc_mcp_bin: Option<&Path>,
) -> Result<(String, Vec<Json>), String> {
    let _ = send_initialize(bridge, Duration::from_secs(30))?;
    let (sid, mut config_opts) = create_session(bridge, cwd_str, tinc_mcp_bin)?;
    if let Some(target_model) = model {
        let val = resolve_model_value(&config_opts, target_model)?;
        set_acp_config_option(bridge, &sid, "model", &val, &mut config_opts)?;
    }
    if let Some(target_effort) = effort {
        let eff = resolve_effort_value(&config_opts, target_effort)?;
        set_acp_config_option(bridge, &sid, "reasoning_effort", &eff, &mut config_opts)?;
    }
    Ok((sid, config_opts))
}

/// `acp-tty list --probe` / `acp-tty probe` 返回的真实 ACP 握手结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ProbeInfo {
    pub protocol_version: Option<u64>,
    pub agent_name: Option<String>,
    pub agent_version: Option<String>,
}

/// 拉起候选 ACP 服务并发送标准 `initialize` 请求进行真实探活，随后立即回收子进程。
pub(crate) fn probe_server(
    spec: &AcpServerSpec,
    cwd: &Path,
    timeout: Duration,
) -> Result<ProbeInfo, String> {
    let ui = Arc::new(TerminalUI::new(spec.app_name.clone(), true, false, true, false)?);
    let (bridge, mut child) = AcpBridge::spawn(spec, cwd, false, Arc::clone(&ui))?;
    let init_res = send_initialize(&bridge, timeout);
    bridge.close_stdin();
    super::terminate_child(&mut child, Duration::from_millis(400));
    bridge.mark_eof();

    let result = init_res.map_err(|err| {
        let tail = bridge.stderr_summary();
        if tail.is_empty() {
            err
        } else {
            format!("{err} ({tail})")
        }
    })?;
    let protocol_version = result
        .get("protocolVersion")
        .and_then(|v| v.compact().parse::<u64>().ok());
    let info = result.get("agentInfo");
    let agent_name = info
        .and_then(|i| i.get("name"))
        .and_then(Json::as_str)
        .map(str::to_owned);
    let agent_version = info
        .and_then(|i| i.get("version"))
        .and_then(Json::as_str)
        .map(str::to_owned);
    Ok(ProbeInfo {
        protocol_version,
        agent_name,
        agent_version,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn model_and_effort_option_resolution_matches_acp_schema() {
        let raw = r#"[
            {
                "id": "model",
                "currentValue": "[\"deepseek\",\"deepseek-reasoner\"]",
                "options": [
                    {
                        "group": "deepseek",
                        "options": [
                            {"value": "[\"deepseek\",\"deepseek-chat\"]", "name": "DeepSeek Chat"},
                            {"value": "[\"deepseek\",\"deepseek-reasoner\"]", "name": "DeepSeek Reasoner"}
                        ]
                    },
                    {
                        "group": "openai",
                        "options": [
                            {"value": "[\"openai\",\"deepseek-chat\"]", "name": "Dup"}
                        ]
                    }
                ]
            },
            {
                "id": "reasoning_effort",
                "currentValue": "high",
                "options": [{"value": "low"}, {"value": "high"}]
            }
        ]"#;
        let parsed = Json::parse(raw).expect("valid json");
        let opts = parsed.as_array().expect("array");

        assert_eq!(format_model_label(opts), "DeepSeek Reasoner · high");
        #[cfg(unix)]
        {
            let picker_opts = list_model_picker_options(opts);
            assert_eq!(picker_opts[1].label, "DeepSeek Reasoner");
            assert_eq!(picker_opts[1].detail, "deepseek/deepseek-reasoner");
            assert!(picker_opts[1].is_current);
        }
        assert_eq!(
            resolve_model_value(opts, "DeepSeek Reasoner").unwrap(),
            "[\"deepseek\",\"deepseek-reasoner\"]"
        );
        assert_eq!(
            resolve_model_value(opts, "deepseek-reasoner").unwrap(),
            "[\"deepseek\",\"deepseek-reasoner\"]"
        );
        assert_eq!(
            resolve_model_value(opts, "deepseek/deepseek-chat").unwrap(),
            "[\"deepseek\",\"deepseek-chat\"]"
        );
        // 重名裸 model_id 报歧义错误
        assert!(resolve_model_value(opts, "deepseek-chat").is_err());
        assert!(resolve_model_value(opts, "unknown").is_err());

        assert_eq!(resolve_effort_value(opts, "high").unwrap(), "high");
        assert!(resolve_effort_value(opts, "ultra").is_err());
    }

    #[test]
    fn model_labels_strip_terminal_controls() {
        let raw = Json::parse(
            r#"[{"id":"model","currentValue":"v","options":[{"value":"v","name":"Evil\u001b]0;pwn\u0007 Chat"}]},{"id":"reasoning_effort","currentValue":"h\u009b2J","options":[{"value":"h\u009b2J"}]}]"#,
        )
        .expect("valid json");
        let opts = raw.as_array().expect("array");
        let label = format_model_label(opts);
        assert_eq!(label, "Evil]0;pwn Chat · h2J");
        assert!(!label.chars().any(char::is_control));
        assert_eq!(opts[0].get("options").unwrap().as_array().unwrap()[0].get("value").unwrap().as_str(), Some("v"));
    }

    #[test]
    fn effort_options_accept_flat_and_grouped_select_shapes() {
        let raw = Json::parse(
            r#"[{"id":"reasoning_effort","currentValue":"high","options":[{"value":"minimal"},{"group":"Fast","options":[{"value":"low","name":"Low"},{"value":"medium"}]},{"group":"Deep","options":[{"value":"high","name":"High"}]}]}]"#,
        )
        .expect("valid json");
        let opts = raw.as_array().expect("array");
        assert_eq!(resolve_effort_value(opts, "minimal").unwrap(), "minimal");
        assert_eq!(resolve_effort_value(opts, "medium").unwrap(), "medium");
        assert_eq!(resolve_effort_value(opts, "high").unwrap(), "high");
        assert!(resolve_effort_value(opts, "ultra").is_err());
        assert_eq!(format_model_label(opts), "default · high");
        #[cfg(unix)]
        {
            let picker = list_effort_picker_options(opts);
            assert_eq!(
                picker.iter().map(|p| p.value.as_str()).collect::<Vec<_>>(),
                vec!["minimal", "low", "medium", "high"]
            );
            assert!(picker[3].is_current);
        }
    }

    #[test]
    fn config_option_success_requires_confirmed_config_options() {
        let old = Json::parse(r#"[{"id":"model","currentValue":"old"}]"#)
            .unwrap()
            .as_array()
            .unwrap()
            .to_vec();
        let mut opts = old.clone();

        let missing = Json::parse(r#"{"jsonrpc":"2.0","id":1,"result":{}}"#).unwrap();
        let err = apply_config_option_response("model", &missing, &mut opts).unwrap_err();
        assert!(err.contains("missing configOptions"));
        assert_eq!(opts, old);

        let no_result = Json::parse(r#"{"jsonrpc":"2.0","id":1}"#).unwrap();
        assert!(apply_config_option_response("model", &no_result, &mut opts).is_err());
        assert_eq!(opts, old);

        let rpc_err = Json::parse(
            r#"{"jsonrpc":"2.0","id":1,"error":{"code":-1,"message":"denied"}}"#,
        )
        .unwrap();
        assert!(apply_config_option_response("model", &rpc_err, &mut opts).is_err());
        assert_eq!(opts, old);

        let ok = Json::parse(
            r#"{"jsonrpc":"2.0","id":1,"result":{"configOptions":[{"id":"model","currentValue":"new"}]}}"#,
        )
        .unwrap();
        apply_config_option_response("model", &ok, &mut opts).unwrap();
        assert_eq!(
            opts[0].get("currentValue").and_then(Json::as_str),
            Some("new")
        );
    }

    #[cfg(unix)]
    #[test]
    fn session_update_with_null_id_is_treated_as_notification() {
        let bridge = Arc::new(AcpBridge {
            stdin: Mutex::new(None),
            pending: Mutex::new(PendingState {
                next_id: 0,
                eof: false,
                slots: HashMap::new(),
            }),
            stderr_tail: Arc::new(Mutex::new(VecDeque::new())),
        });
        let ui =
            Arc::new(TerminalUI::new("dsh".to_owned(), false, false, true, false).expect("ui"));
        let msg = Json::parse(
            r#"{"jsonrpc":"2.0","id":null,"method":"session/update","params":{"sessionId":"s","update":{"sessionUpdate":"available_commands_update","availableCommands":[{"name":"review"}]}}}"#,
        )
        .unwrap();
        bridge.dispatch_incoming(msg, &ui);
        let cmds = ui.remote_commands();
        assert_eq!(cmds.len(), 1);
        assert_eq!(cmds[0].name, "review");
    }

    #[test]
    fn capped_line_reader_handles_partial_reads_and_skips_oversize_lines() {
        let input: &[u8] = b"short\r\nthis-line-is-too-long\nnext\nlast";
        let mut reader = BufReader::with_capacity(3, input);
        assert!(
            matches!(read_line_capped(&mut reader, 8).unwrap(), CappedLine::Line(bytes) if bytes == b"short\r")
        );
        assert!(matches!(
            read_line_capped(&mut reader, 8).unwrap(),
            CappedLine::TooLong
        ));
        assert!(
            matches!(read_line_capped(&mut reader, 8).unwrap(), CappedLine::Line(bytes) if bytes == b"next")
        );
        assert!(
            matches!(read_line_capped(&mut reader, 8).unwrap(), CappedLine::Line(bytes) if bytes == b"last")
        );
        assert!(matches!(
            read_line_capped(&mut reader, 8).unwrap(),
            CappedLine::Eof
        ));

        // 恰好等于上限的行被接受；多一个字节即按超长处理。
        let mut exact = BufReader::new(&b"12345678\n"[..]);
        assert!(
            matches!(read_line_capped(&mut exact, 8).unwrap(), CappedLine::Line(bytes) if bytes == b"12345678")
        );
        let mut over = BufReader::new(&b"123456789\n"[..]);
        assert!(matches!(
            read_line_capped(&mut over, 8).unwrap(),
            CappedLine::TooLong
        ));
        // EOF 前无换行的超长行同样被丢弃。
        let mut no_newline = BufReader::new(&b"123456789"[..]);
        assert!(matches!(
            read_line_capped(&mut no_newline, 8).unwrap(),
            CappedLine::TooLong
        ));
    }

    #[test]
    fn mark_eof_releases_pending_before_locking_slots() {
        use std::sync::TryLockError;

        let bridge = Arc::new(AcpBridge {
            stdin: Mutex::new(None),
            pending: Mutex::new(PendingState {
                next_id: 0,
                eof: false,
                slots: HashMap::new(),
            }),
            stderr_tail: Arc::new(Mutex::new(VecDeque::new())),
        });
        let slot = Arc::new((Mutex::new(PendingSlot::Waiting), Condvar::new()));
        bridge
            .pending
            .lock()
            .unwrap()
            .slots
            .insert(1, Arc::clone(&slot));

        // 持有 slot 锁，使 mark_eof 在通知阶段阻塞；此时 pending 锁必须已释放。
        let (slot_lock, _) = &*slot;
        let held = slot_lock.lock().unwrap();
        let b = Arc::clone(&bridge);
        let handle = thread::spawn(move || b.mark_eof());

        let deadline = Instant::now() + Duration::from_secs(5);
        let mut observed_eof = false;
        while Instant::now() < deadline {
            match bridge.pending.try_lock() {
                Ok(st) => {
                    observed_eof = st.eof;
                    drop(st);
                    if observed_eof {
                        break;
                    }
                }
                Err(TryLockError::WouldBlock) => {}
                Err(TryLockError::Poisoned(_)) => break,
            }
            thread::sleep(Duration::from_millis(1));
        }
        drop(held);
        handle.join().unwrap();
        assert!(
            observed_eof,
            "mark_eof must release `pending` before it blocks on a slot mutex"
        );
    }
}
