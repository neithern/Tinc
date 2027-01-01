//! GUI 侧 IPC 辅助：将单实例唤醒的 URI 解码为 `OpenTarget` 并转发给已运行实例。

use std::path::PathBuf;

/// 返回从此模块可用的单实例转发接口（内部复用 `tinc-ipc` 的 Socket 发现与请求实现）。
pub(crate) fn decode_open_target_uri(raw: &str) -> Option<crate::app::OpenTarget> {
    let raw = raw.trim();
    if raw.is_empty() {
        return None;
    }
    if tinc_ipc::is_ssh_uri(raw) {
        return Some(crate::app::OpenTarget::SshUrl(raw.to_owned()));
    }
    #[cfg(unix)]
    if let Some(path) = crate::paths::decode_file_uri(raw) {
        return Some(crate::app::OpenTarget::Path(path));
    }
    let path = PathBuf::from(raw);
    path.exists().then_some(crate::app::OpenTarget::Path(path))
}

/// 将 `OpenTarget` 编码为 URI 字符串（`SshUrl` 原样保留，本地路径转为百分号编码的 `file://` URI）。
#[allow(dead_code)]
pub(crate) fn encode_open_target_uri(target: &crate::app::OpenTarget) -> String {
    match target {
        crate::app::OpenTarget::SshUrl(url) => url.clone(),
        crate::app::OpenTarget::Path(path) => tinc_ipc::encode_file_uri(path),
    }
}

/// 构造 `activate` 单实例唤醒 IPC JSON 请求负载。
#[allow(dead_code)]
pub(crate) fn build_activate_request_json(
    targets: &[crate::app::OpenTarget],
    activation_token: Option<&str>,
) -> String {
    let uris: Vec<String> = targets.iter().map(encode_open_target_uri).collect();
    tinc_ipc::build_activate_request_json(&uris, activation_token)
}

/// 尝试通过本地 Unix Socket 唤醒已运行的 Tinc 实例并转发打开目标与 `XDG_ACTIVATION_TOKEN`。
#[allow(dead_code)]
pub(crate) fn try_forward_activate(
    targets: &[crate::app::OpenTarget],
    activation_token: Option<&str>,
) -> bool {
    let uris: Vec<String> = targets.iter().map(encode_open_target_uri).collect();
    tinc_ipc::try_forward_activate_uris(&uris, activation_token)
}
