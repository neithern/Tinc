//! 无头 `$TINC_SOCKET` IPC 服务端桥接：将 `DaemonHub` 直接暴露为与桌面端同构的控制通道。
//!
//! 指针策略遵循「桌面优先、无头兜底」：
//! - 显式指定 `--ipc-socket` 时使用 `PointerPolicy::Never`，不触碰全局 `active.sock-path`；
//! - 默认情况下使用 `PointerPolicy::ClaimIfVacant`，仅在本机无存活桌面/无头实例持有指针时写入。

use std::path::PathBuf;
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use tinc_ipc::server::{IpcGuard, PointerPolicy, ServerConfig};
use tinc_ipc::{
    DEFAULT_WAIT_TIMEOUT_MS, IpcRequest, MAX_WAIT_TIMEOUT_MS, WaitMode, json_error, json_is_ok,
    json_string,
};

use crate::daemon::DaemonHub;

/// 启动无头 IPC 服务端并等待绑定完成，返回 `(IpcGuard, 是否接管了全局指针)`。
pub fn start_headless_ipc(
    hub: Arc<DaemonHub>,
    explicit_socket: Option<PathBuf>,
) -> Result<(IpcGuard, bool), String> {
    if explicit_socket.is_none() {
        let _ = tinc_ipc::server::sweep_stale_ipc_sockets();
    }
    let pointer_policy = if explicit_socket.is_some() {
        PointerPolicy::Never
    } else {
        PointerPolicy::ClaimIfVacant
    };
    let cfg = ServerConfig {
        sock_prefix: "tinc-web-".to_owned(),
        socket_path: explicit_socket,
        pointer_policy,
        thread_prefix: "tinc-headless-ipc".to_owned(),
    };
    let dispatch_hub = Arc::clone(&hub);
    let guard = tinc_ipc::server::start_server(cfg, move |req, reply| {
        dispatch_request(&dispatch_hub, req, reply);
    })
    .ok_or_else(|| "启动无头 IPC 监听线程失败".to_owned())?;

    let claimed = guard.wait_ready(Duration::from_secs(2))?;
    hub.set_ipc_context(guard.socket_path().to_path_buf(), guard.watcher());
    Ok((guard, claimed))
}

/// 将单条 IPC 请求派发到 `DaemonHub` 执行。
pub fn dispatch_request(hub: &Arc<DaemonHub>, req: IpcRequest, reply: mpsc::Sender<String>) {
    match req {
        IpcRequest::List => {
            let _ = reply.send(hub.list_panes_json());
        }
        IpcRequest::New { cwd, cmd, tag, env } => {
            let resp = match hub.new_pane_with_env(
                cwd.as_deref(),
                cmd.as_deref(),
                tag.as_deref(),
                &env,
            ) {
                Ok(json) => json,
                Err(err) => json_error(&err.message),
            };
            let _ = reply.send(resp);
        }
        IpcRequest::Split {
            cwd,
            cmd,
            tag,
            ..
        } => {
            // 无头模式无物理分屏树，等价于新建受管保活窗格并返回兼容 JSON。
            let resp = match hub.new_pane_with_env(cwd.as_deref(), cmd.as_deref(), tag.as_deref(), &[]) {
                Ok(json) => json,
                Err(err) => json_error(&err.message),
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
                    let _ = reply.send(json_error(
                        "--tags 不能与 --wait 同时使用，请先 send 再 wait",
                    ));
                    return;
                }
                let mut target_ids = Vec::new();
                for t in &tags {
                    for id in hub.resolve_panes_by_tag(t) {
                        if !target_ids.contains(&id) {
                            target_ids.push(id);
                        }
                    }
                }
                let mut sent_ids = Vec::new();
                let mut errors = Vec::new();
                for id in target_ids {
                    match hub.send_input(id, &text, paste, enter) {
                        Ok(_) => sent_ids.push(id),
                        Err(err) => errors.push(err.message),
                    }
                }
                let resp = if sent_ids.is_empty() {
                    let msg = errors
                        .first()
                        .cloned()
                        .unwrap_or_else(|| "未找到目标窗格".to_owned());
                    json_error(&msg)
                } else {
                    let sent_json: Vec<String> = sent_ids.iter().map(u16::to_string).collect();
                    let err_json: Vec<String> = errors.iter().map(|e| json_string(e)).collect();
                    format!(
                        r#"{{"ok":true,"sent":[{}],"errors":[{}]}}"#,
                        sent_json.join(","),
                        err_json.join(",")
                    )
                };
                let _ = reply.send(resp);
                return;
            }
            let target = match hub.resolve_target_pane(pane, tag.as_deref()) {
                Ok(id) => id,
                Err(err) => {
                    let _ = reply.send(json_error(&err));
                    return;
                }
            };
            if let Some(until) = wait {
                hub.ipc_send_and_wait(target, &text, paste, enter, until, timeout_ms, reply);
            } else {
                let resp = match hub.send_input(target, &text, paste, enter) {
                    Ok(json) => json,
                    Err(err) => json_error(&err.message),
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
            let had_multi_selectors = !panes.is_empty() || !tags.is_empty();
            let mut resolved_ids = Vec::new();
            for id in panes {
                if !resolved_ids.contains(&id) {
                    resolved_ids.push(id);
                }
            }
            for t in &tags {
                let matched = hub.resolve_panes_by_tag(t);
                if matched.is_empty() {
                    let _ = reply.send(json_error(&format!("未找到标签为 `{t}` 的窗格")));
                    return;
                }
                for id in matched {
                    if !resolved_ids.contains(&id) {
                        resolved_ids.push(id);
                    }
                }
            }
            if !had_multi_selectors {
                let target = match hub.resolve_target_pane(pane, tag.as_deref()) {
                    Ok(id) => id,
                    Err(err) => {
                        let _ = reply.send(json_error(&err));
                        return;
                    }
                };
                hub.ipc_wait_pane(target, until, timeout_ms, reply);
                return;
            }
            if resolved_ids.len() == 1 {
                hub.ipc_wait_pane(resolved_ids[0], until, timeout_ms, reply);
                return;
            }
            for &id in &resolved_ids {
                if let Err(err) = hub.resolve_target_pane(Some(id), None) {
                    let _ = reply.send(json_error(&err));
                    return;
                }
            }
            let count = resolved_ids.len();
            let (agg_tx, agg_rx) = mpsc::channel::<String>();
            for id in resolved_ids {
                hub.ipc_wait_pane(id, until, timeout_ms, agg_tx.clone());
            }
            drop(agg_tx);
            let ms = timeout_ms
                .unwrap_or(DEFAULT_WAIT_TIMEOUT_MS)
                .clamp(100, MAX_WAIT_TIMEOUT_MS);
            let overall = Duration::from_millis(ms.saturating_add(1_200));
            let _ = std::thread::Builder::new()
                .name("tinc-headless-wait".to_owned())
                .spawn(move || match mode {
                    WaitMode::Any => {
                        let resp = agg_rx
                            .recv_timeout(overall)
                            .unwrap_or_else(|_| json_error("wait_timeout"));
                        let _ = reply.send(resp);
                    }
                    WaitMode::All => {
                        let deadline = Instant::now() + overall;
                        let mut results = Vec::with_capacity(count);
                        while results.len() < count {
                            let rem = deadline.saturating_duration_since(Instant::now());
                            if rem.is_zero() {
                                break;
                            }
                            match agg_rx.recv_timeout(rem) {
                                Ok(item) => results.push(item),
                                Err(_) => break,
                            }
                        }
                        let all_ok = results.len() == count && results.iter().all(|r| json_is_ok(r));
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
            let target = match hub.resolve_target_pane(pane, tag.as_deref()) {
                Ok(id) => id,
                Err(err) => {
                    let _ = reply.send(json_error(&err));
                    return;
                }
            };
            let res = if last_command {
                hub.capture_last_command(target, lines, ansi)
            } else {
                hub.capture_pane_ipc(target, lines, ansi)
            };
            let resp = match res {
                Ok(json) => json,
                Err(err) => json_error(&err.message),
            };
            let _ = reply.send(resp);
        }
        IpcRequest::Rename { pane, tag, name } => {
            let target = match hub.resolve_target_pane(pane, tag.as_deref()) {
                Ok(id) => id,
                Err(err) => {
                    let _ = reply.send(json_error(&err));
                    return;
                }
            };
            let resp = match hub.rename_pane(target, &name) {
                Ok(json) => json,
                Err(err) => json_error(&err.message),
            };
            let _ = reply.send(resp);
        }
        IpcRequest::Focus { pane, tag } => {
            let target = match hub.resolve_target_pane(pane, tag.as_deref()) {
                Ok(id) => id,
                Err(err) => {
                    let _ = reply.send(json_error(&err));
                    return;
                }
            };
            let resp = match hub.focus_pane(target) {
                Ok(json) => json,
                Err(err) => json_error(&err.message),
            };
            let _ = reply.send(resp);
        }
        IpcRequest::Close { pane, tag } => {
            let target = match hub.resolve_target_pane(pane, tag.as_deref()) {
                Ok(id) => id,
                Err(err) => {
                    let _ = reply.send(json_error(&err));
                    return;
                }
            };
            let resp = match hub.close_pane(target) {
                Ok(json) => json,
                Err(err) => json_error(&err.message),
            };
            let _ = reply.send(resp);
        }
        IpcRequest::Clear { pane, tag } => {
            let target = match hub.resolve_target_pane(pane, tag.as_deref()) {
                Ok(id) => id,
                Err(err) => {
                    let _ = reply.send(json_error(&err));
                    return;
                }
            };
            let resp = match hub.clear_pane(target) {
                Ok(json) => json,
                Err(err) => json_error(&err.message),
            };
            let _ = reply.send(resp);
        }
        IpcRequest::Zoom { pane, tag } => {
            let resp = match hub.resolve_target_pane(pane, tag.as_deref()) {
                Ok(id) => format!(r#"{{"ok":true,"pane":{id}}}"#),
                Err(err) => json_error(&err),
            };
            let _ = reply.send(resp);
        }
        IpcRequest::Tag { pane, tag } => {
            let target = match hub.resolve_target_pane(pane, None) {
                Ok(id) => id,
                Err(err) => {
                    let _ = reply.send(json_error(&err));
                    return;
                }
            };
            let resp = match hub.tag_pane(target, &tag) {
                Ok(json) => json,
                Err(err) => json_error(&err.message),
            };
            let _ = reply.send(resp);
        }
        IpcRequest::Preview { close, .. } => {
            let resp = if close {
                r#"{"ok":true}"#.to_owned()
            } else {
                json_error("preview_unavailable_headless")
            };
            let _ = reply.send(resp);
        }
        IpcRequest::Activate { .. } => {
            let _ = reply.send(r#"{"ok":true}"#.to_owned());
        }
        IpcRequest::Watch { .. } => {
            // `Watch` 由 `tinc-ipc::server` 直接移交 `WatchBroadcaster`。
        }
    }
}
