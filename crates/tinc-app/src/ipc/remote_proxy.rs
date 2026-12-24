//! 面向 SSH 反向转发的权限隔离本地 `$TINC_SOCKET` 代理（Scoped Remote IPC Proxy）。
//!
//! 远端主机通过 `ssh -R <remote_sock>:<local_proxy_sock>` 连回本机时，所有 IPC 请求均先经
//! [`authorize_remote_ipc_line`] 按该主机生效的 [`RemoteIpcPolicy`] 鉴权，仅放行被允许的命令，
//! 防止受限远端向本机终端注入按键、新建/关闭窗格或篡改配置。

#![allow(unsafe_code)]

#[cfg(unix)]
use std::io::{BufRead, BufReader, Read as _, Write};
#[cfg(unix)]
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
#[cfg(unix)]
use std::sync::Arc;
#[cfg(unix)]
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering};
#[cfg(unix)]
use std::time::Duration;

use crate::app::settings::prefs::RemoteIpcPolicy;

use super::{MAX_IPC_LINE_BYTES, current_socket_path, json_error};

#[cfg(unix)]
static NEXT_PROXY_SEQ: AtomicU64 = AtomicU64::new(1);

/// `ReadAndNotify` 策略下允许远端执行的只读查询与通知/状态类 IPC 命令白名单。
const READ_AND_NOTIFY_ALLOWED_OPS: &[&str] = &[
    "ls",
    "capture",
    "read",
    "wait",
    "notify",
    "status",
    "ping",
];

/// 按 [`RemoteIpcPolicy`] 对单行 IPC JSON 请求进行纯函数鉴权。
///
/// - `Off`：一律拒绝；
/// - `ReadAndNotify`：仅放行 `ls` / `capture` / `read` / `wait` / `notify` / `status` / `ping`；
/// - `Full`：放行全部合法带非空 `op` 字段的 JSON 请求。
pub(crate) fn authorize_remote_ipc_line(
    line: &str,
    policy: RemoteIpcPolicy,
) -> Result<(), &'static str> {
    if policy == RemoteIpcPolicy::Off {
        return Err("remote IPC is disabled");
    }
    let trimmed = line.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_IPC_LINE_BYTES {
        return Err("invalid IPC request");
    }
    let Some(winc_config::Json::Object(map)) = winc_config::Json::parse(trimmed) else {
        return Err("invalid IPC JSON request");
    };
    let Some(op) = map
        .get("op")
        .and_then(winc_config::Json::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return Err("missing IPC 'op' field");
    };
    match policy {
        RemoteIpcPolicy::Off => Err("remote IPC is disabled"),
        RemoteIpcPolicy::ReadAndNotify => {
            if READ_AND_NOTIFY_ALLOWED_OPS.contains(&op) {
                Ok(())
            } else {
                Err("operation denied by remote IPC policy (ReadAndNotify)")
            }
        }
        RemoteIpcPolicy::Full => Ok(()),
    }
}

#[cfg(unix)]
fn encode_policy(policy: RemoteIpcPolicy) -> u8 {
    match policy {
        RemoteIpcPolicy::Off => 0,
        RemoteIpcPolicy::ReadAndNotify => 1,
        RemoteIpcPolicy::Full => 2,
    }
}

#[cfg(unix)]
fn decode_policy(raw: u8) -> RemoteIpcPolicy {
    match raw {
        0 => RemoteIpcPolicy::Off,
        2 => RemoteIpcPolicy::Full,
        _ => RemoteIpcPolicy::ReadAndNotify,
    }
}

/// 单个 SSH 远端窗格对应的本地受限 IPC 代理守卫；`Drop` 时停止监听并删除本地代理 Socket 文件。
pub(crate) struct RemoteIpcProxyGuard {
    local_socket_path: PathBuf,
    remote_socket_path: String,
    #[cfg(unix)]
    stop: Arc<AtomicBool>,
    #[cfg(unix)]
    policy: Arc<AtomicU8>,
}

impl RemoteIpcProxyGuard {
    /// 启动本地受限 IPC 代理监听线程，返回守卫（`Off` 或本机主 IPC 未就绪时返回 `None`）。
    pub(crate) fn start(policy: RemoteIpcPolicy) -> Option<Self> {
        if policy == RemoteIpcPolicy::Off {
            return None;
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;

            let main_sock = current_socket_path()?.clone();
            let dir = tinc_pty::secure_private_temp_dir("tinc-remote-ipc")?;
            let pid = std::process::id();
            let seq = NEXT_PROXY_SEQ.fetch_add(1, Ordering::Relaxed);
            let local_socket_path = dir.join(format!("proxy-{pid}-{seq}.sock"));
            let remote_socket_path = format!("/tmp/tinc-remote-{pid}-{seq}.sock");
            let _ = std::fs::remove_file(&local_socket_path);
            let listener = UnixListener::bind(&local_socket_path).ok()?;
            let _ = std::fs::set_permissions(
                &local_socket_path,
                std::fs::Permissions::from_mode(0o600),
            );
            let stop = Arc::new(AtomicBool::new(false));
            let stop_bg = Arc::clone(&stop);
            let policy_cell = Arc::new(AtomicU8::new(encode_policy(policy)));
            let policy_bg = Arc::clone(&policy_cell);
            let local_bg = local_socket_path.clone();

            let spawned = std::thread::Builder::new()
                .name(format!("tinc-remote-ipc-{seq}"))
                .spawn(move || {
                    for stream in listener.incoming().flatten() {
                        if stop_bg.load(Ordering::Acquire) {
                            break;
                        }
                        let target = main_sock.clone();
                        let cur_policy = decode_policy(policy_bg.load(Ordering::Acquire));
                        let _ = crate::worker::run_blocking(move || {
                            handle_proxy_connection(stream, &target, cur_policy);
                        });
                    }
                    let _ = std::fs::remove_file(&local_bg);
                });
            if spawned.is_err() {
                let _ = std::fs::remove_file(&local_socket_path);
                return None;
            }
            Some(Self {
                local_socket_path,
                remote_socket_path,
                stop,
                policy: policy_cell,
            })
        }
        #[cfg(not(unix))]
        {
            let _ = policy;
            None
        }
    }

    /// 运行期实时更新当前代理的权限策略（切换主机信任状态后立即生效，无需重开 SSH 标签）。
    pub(crate) fn set_policy(&self, policy: RemoteIpcPolicy) {
        #[cfg(unix)]
        self.policy.store(encode_policy(policy), Ordering::Release);
        #[cfg(not(unix))]
        let _ = policy;
    }

    /// 本地代理 Unix Socket 路径（供 `ssh -R <remote>:<local>` 使用）。
    pub(crate) fn local_socket_path(&self) -> &Path {
        &self.local_socket_path
    }

    /// 远端监听 Unix Socket 路径（供 `ssh -R <remote>:<local>` 使用）。
    pub(crate) fn remote_socket_path(&self) -> &str {
        &self.remote_socket_path
    }
}

impl Drop for RemoteIpcProxyGuard {
    fn drop(&mut self) {
        #[cfg(unix)]
        {
            self.stop.store(true, Ordering::Release);
            // 主动触发一次本地连接唤醒阻塞在 `accept()` 的监听线程以便立即退出。
            let _ = UnixStream::connect(&self.local_socket_path);
            let _ = std::fs::remove_file(&self.local_socket_path);
        }
    }
}

#[cfg(unix)]
fn handle_proxy_connection(mut client: UnixStream, main_sock: &Path, policy: RemoteIpcPolicy) {
    let _ = client.set_read_timeout(Some(Duration::from_secs(5)));
    let _ = client.set_write_timeout(Some(Duration::from_secs(5)));
    let mut line = String::new();
    {
        let mut reader = BufReader::new((&client).take((MAX_IPC_LINE_BYTES + 1) as u64));
        if reader.read_line(&mut line).is_err() {
            return;
        }
    }
    if line.len() > MAX_IPC_LINE_BYTES {
        let _ = writeln!(client, "{}", json_error("request line exceeds 1 MiB limit"));
        return;
    }
    if let Err(reason) = authorize_remote_ipc_line(&line, policy) {
        let _ = writeln!(client, "{}", json_error(reason));
        return;
    }
    let Ok(mut upstream) = UnixStream::connect(main_sock) else {
        let _ = writeln!(client, "{}", json_error("local Tinc IPC socket unavailable"));
        return;
    };
    let _ = upstream.set_read_timeout(Some(Duration::from_secs(30)));
    let _ = upstream.set_write_timeout(Some(Duration::from_secs(5)));
    if upstream.write_all(line.as_bytes()).is_err() {
        let _ = writeln!(client, "{}", json_error("failed to forward IPC request"));
        return;
    }
    let mut resp = Vec::new();
    if (&upstream)
        .take((MAX_IPC_LINE_BYTES + 1) as u64)
        .read_to_end(&mut resp)
        .is_ok()
        && !resp.is_empty()
    {
        let _ = client.write_all(&resp);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn authorize_remote_ipc_line_enforces_policy_matrix() {
        let read_ops = [
            r#"{"op":"ls"}"#,
            r#"{"op":"capture","lines":50}"#,
            r#"{"op":"read","pane":1}"#,
            r#"{"op":"wait","until":"done"}"#,
            r#"{"op":"notify","title":"done"}"#,
            r#"{"op":"status"}"#,
            r#"{"op":"ping"}"#,
        ];
        let mutating_ops = [
            r#"{"op":"send","text":"rm -rf /"}"#,
            r#"{"op":"new"}"#,
            r#"{"op":"split","direction":"h"}"#,
            r#"{"op":"close","pane":1}"#,
            r#"{"op":"clear","pane":1}"#,
            r#"{"op":"rename","name":"x"}"#,
            r#"{"op":"focus","pane":1}"#,
            r#"{"op":"zoom","pane":1}"#,
            r#"{"op":"tag","tag":"x"}"#,
            r#"{"op":"preview","paths":["/etc/passwd"]}"#,
        ];

        for req in read_ops.iter().chain(mutating_ops.iter()) {
            assert!(
                authorize_remote_ipc_line(req, RemoteIpcPolicy::Off).is_err(),
                "Off must reject {req}"
            );
            assert!(
                authorize_remote_ipc_line(req, RemoteIpcPolicy::Full).is_ok(),
                "Full must allow {req}"
            );
        }
        for req in read_ops {
            assert!(
                authorize_remote_ipc_line(req, RemoteIpcPolicy::ReadAndNotify).is_ok(),
                "ReadAndNotify must allow {req}"
            );
        }
        for req in mutating_ops {
            assert!(
                authorize_remote_ipc_line(req, RemoteIpcPolicy::ReadAndNotify).is_err(),
                "ReadAndNotify must deny {req}"
            );
        }
        // 非法 JSON / 缺 op 字段在所有策略下均拒绝。
        for bad in ["", "not json", "{}", r#"{"op":""}"#, r#"{"op":123}"#] {
            assert!(authorize_remote_ipc_line(bad, RemoteIpcPolicy::Full).is_err());
            assert!(authorize_remote_ipc_line(bad, RemoteIpcPolicy::ReadAndNotify).is_err());
        }
    }
}
