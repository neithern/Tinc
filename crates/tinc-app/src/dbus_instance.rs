//! Linux D-Bus 单实例转发（`org.freedesktop.Application`）：
//!
//! - GUI 主实例在 Session Bus 抢占 `com.deeix.Tinc`，导出标准 `org.freedesktop.Application`
//!   的 `Activate` / `Open` 方法；
//! - 次实例（桌面图标、文件管理器「用 Tinc 打开」、`ssh://` 链接、命令行传参）若发现已有实例，
//!   自动把打开目标与 `XDG_ACTIVATION_TOKEN` 转发给已有窗口并直接退出；
//! - 若环境无 Session Bus（极简 WM / 容器），静默降级为普通独立启动。

#![cfg_attr(not(target_os = "linux"), allow(dead_code))]

use std::collections::HashMap;
use std::path::Path;
#[cfg(target_os = "linux")]
use std::sync::{Mutex, OnceLock};

use winit::event_loop::EventLoopProxy;
use zbus::zvariant::Value;

use crate::app::OpenTarget;
use crate::shell::TincEvent;

const BUS_NAME: &str = "com.deeix.Tinc";
const OBJECT_PATH: &str = "/com/deeix/Tinc";
const APP_IFACE: &str = "org.freedesktop.Application";

#[cfg(target_os = "linux")]
static SERVICE_SHUTDOWN: OnceLock<Mutex<Option<std::sync::mpsc::Sender<()>>>> = OnceLock::new();

/// 尝试将打开目标与 `XDG_ACTIVATION_TOKEN` 转发给当前会话中已运行的 Tinc 实例。
///
/// 返回 `true` 表示转发成功，调用方应直接退出；返回 `false` 表示当前无运行中实例或无 Session Bus，
/// 应继续正常启动主窗口。
#[cfg(target_os = "linux")]
pub(crate) fn try_forward_to_running(targets: &[OpenTarget]) -> bool {
    use zbus::blocking::{Connection, Proxy};

    let Ok(conn) = Connection::session() else {
        return false;
    };
    let Ok(dbus) = Proxy::new(
        &conn,
        "org.freedesktop.DBus",
        "/org/freedesktop/DBus",
        "org.freedesktop.DBus",
    ) else {
        return false;
    };
    let has_owner: bool = dbus.call("NameHasOwner", &(BUS_NAME,)).unwrap_or(false);
    if !has_owner {
        return false;
    }

    let Ok(app) = Proxy::new(&conn, BUS_NAME, OBJECT_PATH, APP_IFACE) else {
        return false;
    };

    let token = std::env::var("XDG_ACTIVATION_TOKEN")
        .ok()
        .filter(|s| !s.is_empty());
    let mut platform_data: HashMap<&str, Value<'_>> = HashMap::new();
    if let Some(tok) = token.as_deref() {
        platform_data.insert("activation-token", Value::from(tok));
    }

    if targets.is_empty() {
        app.call::<_, _, ()>("Activate", &(platform_data,)).is_ok()
    } else {
        let uris: Vec<String> = targets.iter().map(encode_open_target_uri).collect();
        let uri_refs: Vec<&str> = uris.iter().map(String::as_str).collect();
        app.call::<_, _, ()>("Open", &(uri_refs, platform_data))
            .is_ok()
    }
}

#[cfg(target_os = "linux")]
struct TincDbusApp {
    proxy: EventLoopProxy<TincEvent>,
}

#[cfg(target_os = "linux")]
#[zbus::interface(name = "org.freedesktop.Application")]
impl TincDbusApp {
    fn activate(&self, platform_data: HashMap<String, zbus::zvariant::OwnedValue>) {
        let activation_token = extract_activation_token(&platform_data);
        let _ = self.proxy.send_event(TincEvent::ActivateInstance {
            targets: Vec::new(),
            activation_token,
        });
    }

    fn open(
        &self,
        uris: Vec<String>,
        platform_data: HashMap<String, zbus::zvariant::OwnedValue>,
    ) {
        let targets: Vec<OpenTarget> = uris
            .iter()
            .filter_map(|u| decode_open_target_uri(u))
            .collect();
        let activation_token = extract_activation_token(&platform_data);
        let _ = self.proxy.send_event(TincEvent::ActivateInstance {
            targets,
            activation_token,
        });
    }
}

/// 在后台线程向 Session Bus 注册 `com.deeix.Tinc` 与 `org.freedesktop.Application` 接口。
///
/// 退出前调用 [`stop_service`] 主动断开连接并释放总线名，避免应用内更新重启（`RelaunchApp`）时
/// 新进程误将请求转发给正在退出的旧进程。
#[cfg(target_os = "linux")]
pub(crate) fn start_service(proxy: EventLoopProxy<TincEvent>) {
    let (tx, rx) = std::sync::mpsc::channel();
    if let Ok(mut guard) = SERVICE_SHUTDOWN.get_or_init(|| Mutex::new(None)).lock() {
        *guard = Some(tx);
    }
    std::thread::Builder::new()
        .name("tinc-dbus-app".to_owned())
        .spawn(move || {
            let Ok(conn) = zbus::blocking::connection::Builder::session()
                .and_then(|b| b.name(BUS_NAME))
                .and_then(|b| b.serve_at(OBJECT_PATH, TincDbusApp { proxy }))
                .and_then(|b| b.build())
            else {
                return;
            };
            // 保持连接存活直到收到退出信号，随后立即 drop `conn` 释放 `com.deeix.Tinc`。
            let _ = rx.recv();
            let _ = conn.release_name(BUS_NAME);
            drop(conn);
        })
        .ok();
}

/// 主动停止 D-Bus 单实例服务并释放 `com.deeix.Tinc` 总线名（应用退出/更新重启前调用）。
#[cfg(target_os = "linux")]
pub(crate) fn stop_service() {
    if let Some(lock) = SERVICE_SHUTDOWN.get()
        && let Ok(mut guard) = lock.lock()
        && let Some(tx) = guard.take()
    {
        let _ = tx.send(());
    }
}

#[cfg(target_os = "linux")]
fn extract_activation_token(
    platform_data: &HashMap<String, zbus::zvariant::OwnedValue>,
) -> Option<String> {
    let val = platform_data
        .get("activation-token")
        .or_else(|| platform_data.get("desktop-startup-id"))?;
    let s = <&str>::try_from(val).ok()?.trim();
    (!s.is_empty()).then(|| s.to_owned())
}

/// 将 `OpenTarget` 编码为 URI 字符串（`SshUrl` 原样保留，本地路径转为百分号编码的 `file://` URI）。
pub(super) fn encode_open_target_uri(target: &OpenTarget) -> String {
    match target {
        OpenTarget::SshUrl(url) => url.clone(),
        OpenTarget::Path(path) => encode_file_uri(path),
    }
}

/// 将本地绝对路径编码为 `file://` URI（复用 `app::links::percent_encode_url_path`）。
pub(super) fn encode_file_uri(path: &Path) -> String {
    format!("file://{}", crate::app::links::percent_encode_url_path(path))
}

/// 将 D-Bus `Open` 收到的 URI 字符串解码为 `OpenTarget`。
pub(super) fn decode_open_target_uri(raw: &str) -> Option<OpenTarget> {
    let raw = raw.trim();
    if raw.is_empty() {
        return None;
    }
    if raw
        .get(..6)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("ssh://"))
    {
        return Some(OpenTarget::SshUrl(raw.to_owned()));
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    if let Some(path) = crate::linux_chrome::decode_file_uri(raw) {
        return Some(OpenTarget::Path(path));
    }
    #[cfg(target_os = "macos")]
    if let Some(rest) = raw.strip_prefix("file://") {
        return Some(OpenTarget::Path(std::path::PathBuf::from(rest)));
    }
    let path = std::path::PathBuf::from(raw);
    path.exists().then_some(OpenTarget::Path(path))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encode_and_decode_open_target_uris() {
        let ssh = OpenTarget::SshUrl("ssh://alice@example.com:2222".to_owned());
        assert_eq!(encode_open_target_uri(&ssh), "ssh://alice@example.com:2222");
        assert_eq!(
            decode_open_target_uri("SSH://alice@example.com:2222"),
            Some(OpenTarget::SshUrl("SSH://alice@example.com:2222".to_owned()))
        );

        let path = Path::new("/tmp/my project/测试.sh");
        let uri = encode_file_uri(path);
        assert_eq!(uri, "file:///tmp/my%20project/%E6%B5%8B%E8%AF%95.sh");
        #[cfg(all(unix, not(target_os = "macos")))]
        assert_eq!(
            decode_open_target_uri(&uri),
            Some(OpenTarget::Path(path.to_path_buf()))
        );
    }
}
