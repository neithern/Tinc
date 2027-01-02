//! WebSocket 端点：`/ws/events`（全局状态与 Agent 语义事件）与 `/ws/pane/{id}`
//! （`daemon` 模式为原生二进制增量 ANSI 流 + Resize 同步；`bridge` 模式为增量抓屏流）。

use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Path, Query, State};
use axum::http::HeaderMap;
use axum::response::{IntoResponse, Response};
use winc_json::{Json, JsonWriter};

use crate::backend::Backend;
use crate::bridge::{CapturedScreen, extract_capture_screen};
use crate::daemon::DaemonHub;
use crate::error::ApiError;
use crate::http::{AppState, check_ws_auth};
use crate::util::{json_bool, json_str};

/// 服务端心跳间隔。
const HEARTBEAT: Duration = Duration::from_secs(30);
/// 超过该时间无任何消息或 Pong 视为客户端失联。
const IDLE_TIMEOUT: Duration = Duration::from_secs(90);
/// 单帧上行最大输入字节数（512 KiB）。
const MAX_WS_MESSAGE: usize = 512 * 1024;
/// `bridge` 模式默认抓取的最大行数。
const DEFAULT_CAPTURE_LINES: usize = 400;

fn extract_ticket(params: &[(String, String)]) -> Option<&str> {
    params
        .iter()
        .find(|(k, _)| k == "ticket")
        .map(|(_, v)| v.as_str())
}

/// `GET /ws/events`：全局连接状态、窗格快照与 Agent 语义事件流。
///
/// # Errors
///
/// Origin、Cookie 或一次性票据校验失败时返回 401/403。
pub async fn events_ws(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(params): Query<Vec<(String, String)>>,
    ws: WebSocketUpgrade,
) -> Result<Response, ApiError> {
    check_ws_auth(&state, &headers, extract_ticket(&params))?;
    let upgrade = ws
        .max_message_size(64 * 1024)
        .max_frame_size(64 * 1024)
        .on_upgrade(move |socket| handle_events(socket, state));
    Ok(upgrade.into_response())
}

/// `GET /ws/pane/{id}`：单窗格实时屏幕同步与远程键盘/Resize/快捷回复输入。
///
/// # Errors
///
/// Origin、Cookie 或一次性票据校验失败时返回 401/403。
pub async fn pane_ws(
    State(state): State<Arc<AppState>>,
    Path(pane_id): Path<u16>,
    headers: HeaderMap,
    Query(params): Query<Vec<(String, String)>>,
    ws: WebSocketUpgrade,
) -> Result<Response, ApiError> {
    check_ws_auth(&state, &headers, extract_ticket(&params))?;
    let upgrade = ws
        .max_message_size(MAX_WS_MESSAGE)
        .max_frame_size(MAX_WS_MESSAGE)
        .on_upgrade(move |socket| handle_pane(socket, state, pane_id));
    Ok(upgrade.into_response())
}

async fn handle_events(mut socket: WebSocket, state: Arc<AppState>) {
    let mut rx = state.backend.subscribe_events();
    let mut last_snapshot = String::new();

    if !push_snapshot(&mut socket, &state, &mut last_snapshot, true).await {
        return;
    }

    let mut reconcile = tokio::time::interval(Duration::from_secs(3));
    reconcile.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    reconcile.tick().await;

    let mut ping = tokio::time::interval(HEARTBEAT);
    ping.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    ping.tick().await;

    let mut last_activity = Instant::now();

    loop {
        tokio::select! {
            incoming = socket.recv() => {
                match incoming {
                    Some(Ok(Message::Ping(_) | Message::Pong(_))) => {
                        last_activity = Instant::now();
                    }
                    Some(Ok(Message::Text(text))) => {
                        last_activity = Instant::now();
                        if text.contains("refresh")
                            && !push_snapshot(&mut socket, &state, &mut last_snapshot, true).await
                        {
                            break;
                        }
                    }
                    Some(Ok(Message::Binary(_))) => {
                        last_activity = Instant::now();
                    }
                    Some(Ok(Message::Close(_))) | None | Some(Err(_)) => break,
                }
            }
            event = rx.recv() => {
                match event {
                    Ok(msg) => {
                        if socket.send(Message::Text(msg.into())).await.is_err() {
                            break;
                        }
                        if !state.backend.is_daemon()
                            && !push_snapshot(&mut socket, &state, &mut last_snapshot, false).await
                        {
                            break;
                        }
                        last_activity = Instant::now();
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                        if !push_snapshot(&mut socket, &state, &mut last_snapshot, true).await {
                            break;
                        }
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                }
            }
            _ = reconcile.tick() => {
                // `daemon` 模式完全由 `DaemonHub` 事件驱动推送，无需定时重拉快照。
                if !state.backend.is_daemon()
                    && !push_snapshot(&mut socket, &state, &mut last_snapshot, false).await
                {
                    break;
                }
            }
            _ = ping.tick() => {
                if last_activity.elapsed() > IDLE_TIMEOUT {
                    break;
                }
                if socket.send(Message::Ping(Vec::new().into())).await.is_err() {
                    break;
                }
            }
        }
    }
    let _ = socket.send(Message::Close(None)).await;
}

async fn push_snapshot(
    socket: &mut WebSocket,
    state: &Arc<AppState>,
    last_snapshot: &mut String,
    force: bool,
) -> bool {
    let backend = state.backend.clone();
    let res = tokio::task::spawn_blocking(move || backend.list_panes()).await;
    match res {
        Ok(Ok(raw)) => {
            if !force && *last_snapshot == raw {
                return true;
            }
            *last_snapshot = raw.clone();
            let envelope = format!(r#"{{"type":"panes.snapshot","connected":true,"data":{raw}}}"#);
            socket.send(Message::Text(envelope.into())).await.is_ok()
        }
        _ => {
            if !force && last_snapshot.is_empty() {
                return true;
            }
            last_snapshot.clear();
            let envelope = r#"{"type":"desktop.state","connected":false}"#;
            socket.send(Message::Text(envelope.into())).await.is_ok()
        }
    }
}

async fn handle_pane(socket: WebSocket, state: Arc<AppState>, pane_id: u16) {
    match &state.backend {
        Backend::Daemon(hub) => handle_daemon_pane(socket, Arc::clone(hub), pane_id).await,
        Backend::Bridge(_) => handle_bridge_pane(socket, state, pane_id).await,
    }
}

/// `daemon` 模式单窗格处理：首发完整 ANSI 快照，随后实时推增量二进制 ANSI 帧，支持 Resize 与多端共享。
async fn handle_daemon_pane(mut socket: WebSocket, hub: Arc<DaemonHub>, pane_id: u16) {
    let (snapshot, mut rx) = match hub.subscribe_pane(pane_id) {
        Ok(pair) => pair,
        Err(err) => {
            send_pane_error(&mut socket, pane_id, &err).await;
            let _ = socket.send(Message::Close(None)).await;
            return;
        }
    };

    if socket
        .send(Message::Text(
            format!(r#"{{"type":"pane.ready","pane":{pane_id},"stream":"binary"}}"#).into(),
        ))
        .await
        .is_err()
    {
        return;
    }

    if !snapshot.is_empty() && socket.send(Message::Binary(snapshot.into())).await.is_err() {
        return;
    }

    let mut ping = tokio::time::interval(HEARTBEAT);
    ping.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    ping.tick().await;
    let mut last_activity = Instant::now();

    loop {
        tokio::select! {
            incoming = socket.recv() => {
                match incoming {
                    Some(Ok(Message::Binary(bytes))) => {
                        last_activity = Instant::now();
                        if bytes.len() > MAX_WS_MESSAGE {
                            break;
                        }
                        let hub_ref = Arc::clone(&hub);
                        let data = bytes.to_vec();
                        let res = tokio::task::spawn_blocking(move || hub_ref.write_raw_bytes(pane_id, &data)).await;
                        if let Ok(Err(err)) = res {
                            send_pane_error(&mut socket, pane_id, &err).await;
                        }
                    }
                    Some(Ok(Message::Text(text))) => {
                        last_activity = Instant::now();
                        if let Some(json) = Json::parse(&text) {
                            match json_str(&json, "type") {
                                Some("resize") => {
                                    let cols = json_u16_field(&json, "cols").unwrap_or(80);
                                    let rows = json_u16_field(&json, "rows").unwrap_or(24);
                                    let hub_ref = Arc::clone(&hub);
                                    let _ = tokio::task::spawn_blocking(move || hub_ref.resize_pane(pane_id, cols, rows)).await;
                                }
                                Some("input") => {
                                    let payload = json_str(&json, "text").unwrap_or("").to_owned();
                                    let paste = json_bool(&json, "paste").unwrap_or(false);
                                    let enter = json_bool(&json, "enter").unwrap_or(false);
                                    let hub_ref = Arc::clone(&hub);
                                    let res = tokio::task::spawn_blocking(move || hub_ref.send_input(pane_id, &payload, paste, enter)).await;
                                    if let Ok(Err(err)) = res {
                                        send_pane_error(&mut socket, pane_id, &err).await;
                                    }
                                }
                                Some("approve") => {
                                    let reply = json_str(&json, "text").unwrap_or("y").to_owned();
                                    let hub_ref = Arc::clone(&hub);
                                    let res = tokio::task::spawn_blocking(move || hub_ref.send_input(pane_id, &reply, false, true)).await;
                                    if let Ok(Err(err)) = res {
                                        send_pane_error(&mut socket, pane_id, &err).await;
                                    }
                                }
                                Some("refresh") => {
                                    if let Ok((snap, next_rx)) = hub.subscribe_pane(pane_id) {
                                        rx = next_rx;
                                        if !snap.is_empty() && socket.send(Message::Binary(snap.into())).await.is_err() {
                                            break;
                                        }
                                    }
                                }
                                _ => {}
                            }
                        }
                    }
                    Some(Ok(Message::Ping(_) | Message::Pong(_))) => {
                        last_activity = Instant::now();
                    }
                    Some(Ok(Message::Close(_))) | None | Some(Err(_)) => break,
                }
            }
            chunk = rx.recv() => {
                match chunk {
                    Ok(bytes) => {
                        if socket.send(Message::Binary(bytes.into())).await.is_err() {
                            break;
                        }
                        last_activity = Instant::now();
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                        // 慢客户端落后时直接重发一帧干净的全屏快照，零残影自愈。
                        if let Ok((snap, next_rx)) = hub.subscribe_pane(pane_id) {
                            rx = next_rx;
                            if !snap.is_empty() && socket.send(Message::Binary(snap.into())).await.is_err() {
                                break;
                            }
                        } else {
                            break;
                        }
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                }
            }
            _ = ping.tick() => {
                if last_activity.elapsed() > IDLE_TIMEOUT {
                    break;
                }
                if socket.send(Message::Ping(Vec::new().into())).await.is_err() {
                    break;
                }
            }
        }
    }
    let _ = socket.send(Message::Close(None)).await;
}

/// `bridge` 模式单窗格处理：事件加速 + 差量抓屏，不抢占桌面 GUI 的 PTY 独占附加权。
async fn handle_bridge_pane(mut socket: WebSocket, state: Arc<AppState>, pane_id: u16) {
    let mut rx = state.backend.subscribe_events();
    let mut last_screen: Option<CapturedScreen> = None;
    let mut burst_until: Option<Instant> = None;

    if !push_bridge_screen(&mut socket, &state, pane_id, &mut last_screen, true).await {
        return;
    }

    let mut tick = tokio::time::interval(Duration::from_millis(80));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    tick.tick().await;
    let mut last_poll = Instant::now();

    let mut ping = tokio::time::interval(HEARTBEAT);
    ping.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    ping.tick().await;
    let mut last_activity = Instant::now();

    loop {
        tokio::select! {
            incoming = socket.recv() => {
                match incoming {
                    Some(Ok(Message::Binary(bytes))) => {
                        last_activity = Instant::now();
                        if bytes.len() > MAX_WS_MESSAGE {
                            break;
                        }
                        if let Ok(text) = std::str::from_utf8(&bytes)
                            && !text.is_empty()
                        {
                            send_to_backend(&mut socket, &state, pane_id, text.to_owned(), false, false).await;
                            arm_bridge_burst(&mut burst_until, &mut last_poll);
                        }
                    }
                    Some(Ok(Message::Text(text))) => {
                        last_activity = Instant::now();
                        if let Some(json) = Json::parse(&text) {
                            match json_str(&json, "type") {
                                Some("input") => {
                                    let payload = json_str(&json, "text").unwrap_or("").to_owned();
                                    let paste = json_bool(&json, "paste").unwrap_or(false);
                                    let enter = json_bool(&json, "enter").unwrap_or(false);
                                    send_to_backend(&mut socket, &state, pane_id, payload, paste, enter).await;
                                    arm_bridge_burst(&mut burst_until, &mut last_poll);
                                }
                                Some("approve") => {
                                    let reply = json_str(&json, "text").unwrap_or("y").to_owned();
                                    send_to_backend(&mut socket, &state, pane_id, reply, false, true).await;
                                    arm_bridge_burst(&mut burst_until, &mut last_poll);
                                }
                                Some("refresh") => {
                                    if !push_bridge_screen(&mut socket, &state, pane_id, &mut last_screen, true).await {
                                        break;
                                    }
                                    last_poll = Instant::now();
                                }
                                _ => {}
                            }
                        }
                    }
                    Some(Ok(Message::Ping(_) | Message::Pong(_))) => {
                        last_activity = Instant::now();
                    }
                    Some(Ok(Message::Close(_))) | None | Some(Err(_)) => break,
                }
            }
            event = rx.recv() => {
                if let Ok(msg) = event
                    && (watch_event_matches_pane(&msg, pane_id) || msg.contains("desktop.state"))
                {
                    burst_until = Some(Instant::now() + Duration::from_secs(2));
                    if !push_bridge_screen(&mut socket, &state, pane_id, &mut last_screen, false).await {
                        break;
                    }
                    last_poll = Instant::now();
                }
            }
            _ = tick.tick() => {
                let now = Instant::now();
                let in_burst = burst_until.is_some_and(|until| now < until);
                let interval = if in_burst {
                    Duration::from_millis(80)
                } else {
                    Duration::from_secs(1)
                };
                if now.duration_since(last_poll) >= interval {
                    if !push_bridge_screen(&mut socket, &state, pane_id, &mut last_screen, false).await {
                        break;
                    }
                    last_poll = now;
                }
            }
            _ = ping.tick() => {
                if last_activity.elapsed() > IDLE_TIMEOUT {
                    break;
                }
                if socket.send(Message::Ping(Vec::new().into())).await.is_err() {
                    break;
                }
            }
        }
    }
    let _ = socket.send(Message::Close(None)).await;
}

fn arm_bridge_burst(burst_until: &mut Option<Instant>, last_poll: &mut Instant) {
    let now = Instant::now();
    *burst_until = Some(now + Duration::from_secs(3));
    *last_poll = now.checked_sub(Duration::from_millis(40)).unwrap_or(now);
}

/// 精确匹配事件 JSON 中的 `"pane":<pane_id>`（避免 `"pane":1` 误命中 `"pane":10`）。
fn watch_event_matches_pane(msg: &str, pane_id: u16) -> bool {
    let needle = format!(r#""pane":{pane_id}"#);
    let bytes = msg.as_bytes();
    let mut start = 0;
    while let Some(pos) = msg[start..].find(&needle) {
        let after = start + pos + needle.len();
        if !bytes.get(after).is_some_and(u8::is_ascii_digit) {
            return true;
        }
        start = after;
    }
    false
}

fn json_u16_field(json: &Json, key: &str) -> Option<u16> {
    json.get(key)
        .and_then(Json::as_number)
        .and_then(|n| (n.is_finite() && n >= 0.0 && n <= f64::from(u16::MAX)).then_some(n as u16))
}

async fn send_pane_error(socket: &mut WebSocket, pane_id: u16, err: &ApiError) {
    let mut w = JsonWriter::with_capacity(err.message.len() + 64);
    w.object(|w| {
        w.field_str("type", "pane.error");
        w.field_display("pane", pane_id);
        w.field_str("code", err.code);
        w.field_str("error", &err.message);
    });
    let _ = socket.send(Message::Text(w.into_string().into())).await;
}

async fn send_to_backend(
    socket: &mut WebSocket,
    state: &Arc<AppState>,
    pane_id: u16,
    text: String,
    paste: bool,
    enter: bool,
) {
    let backend = state.backend.clone();
    let res = tokio::task::spawn_blocking(move || backend.send_input(pane_id, &text, paste, enter))
        .await;
    if let Ok(Err(err)) = res {
        send_pane_error(socket, pane_id, &err).await;
    }
}

async fn push_bridge_screen(
    socket: &mut WebSocket,
    state: &Arc<AppState>,
    pane_id: u16,
    last_screen: &mut Option<CapturedScreen>,
    force: bool,
) -> bool {
    let backend = state.backend.clone();
    let res = tokio::task::spawn_blocking(move || {
        backend.capture_pane(pane_id, DEFAULT_CAPTURE_LINES, true, false)
    })
    .await;
    match res {
        Ok(Ok(raw)) => {
            let screen = extract_capture_screen(&raw).unwrap_or_default();
            if !force && last_screen.as_ref() == Some(&screen) {
                return true;
            }
            let mut w = JsonWriter::with_capacity(screen.text.len() + 112);
            w.object(|w| {
                w.field_str("type", "pane.screen");
                w.field_display("pane", pane_id);
                w.field_str("text", &screen.text);
                w.field_opt_display("cursor_row", screen.cursor_row);
                w.field_opt_display("cursor_col", screen.cursor_col);
                if let Some(vis) = screen.cursor_visible {
                    w.field_bool("cursor_visible", vis);
                }
            });
            *last_screen = Some(screen);
            socket.send(Message::Text(w.into_string().into())).await.is_ok()
        }
        Ok(Err(err)) => {
            send_pane_error(socket, pane_id, &err).await;
            true
        }
        Err(_) => false,
    }
}

#[cfg(test)]
mod tests {
    use super::watch_event_matches_pane;

    #[test]
    fn watch_event_pane_matching_avoids_prefix_collisions() {
        assert!(watch_event_matches_pane(r#"{"pane":1,"event":"done"}"#, 1));
        assert!(watch_event_matches_pane(r#"{"pane":1}"#, 1));
        assert!(!watch_event_matches_pane(r#"{"pane":10,"event":"done"}"#, 1));
        assert!(!watch_event_matches_pane(r#"{"pane":12,"event":"done"}"#, 1));
        assert!(watch_event_matches_pane(r#"{"pane":10,"event":"done"}"#, 10));
    }
}
