//! WebSocket 端点：`/ws/events`（全局桌面状态与 Agent 语义事件）与 `/ws/pane/{id}`（单窗格实时 ANSI 画面与交互输入）。

use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Path, Query, State};
use axum::http::HeaderMap;
use axum::response::{IntoResponse, Response};
use winc_json::{Json, JsonWriter};

use crate::bridge::extract_capture_text;
use crate::error::ApiError;
use crate::http::{AppState, check_ws_auth};
use crate::util::{json_bool, json_str};

/// 服务端心跳间隔。
const HEARTBEAT: Duration = Duration::from_secs(30);
/// 超过该时间无任何消息或 Pong 视为客户端失联。
const IDLE_TIMEOUT: Duration = Duration::from_secs(90);
/// 单帧上行最大输入字节数（512 KiB）。
const MAX_WS_MESSAGE: usize = 512 * 1024;
/// 窗格默认抓取的最大行数。
const DEFAULT_CAPTURE_LINES: usize = 400;

/// `GET /ws/events`：全局桌面状态、窗格快照与 Agent 语义事件流。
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
    let ticket = params
        .iter()
        .find(|(k, _)| k == "ticket")
        .map(|(_, v)| v.as_str());
    check_ws_auth(&state, &headers, ticket)?;
    let upgrade = ws
        .max_message_size(64 * 1024)
        .max_frame_size(64 * 1024)
        .on_upgrade(move |socket| handle_events(socket, state));
    Ok(upgrade.into_response())
}

/// `GET /ws/pane/{id}`：单窗格实时屏幕同步与远程键盘/快捷回复输入。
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
    let ticket = params
        .iter()
        .find(|(k, _)| k == "ticket")
        .map(|(_, v)| v.as_str());
    check_ws_auth(&state, &headers, ticket)?;
    let upgrade = ws
        .max_message_size(MAX_WS_MESSAGE)
        .max_frame_size(MAX_WS_MESSAGE)
        .on_upgrade(move |socket| handle_pane(socket, state, pane_id));
    Ok(upgrade.into_response())
}

async fn handle_events(mut socket: WebSocket, state: Arc<AppState>) {
    let mut rx = state.bridge.subscribe();
    let mut last_snapshot = String::new();

    // 首次建连立即推送桌面连接态与最新窗格快照。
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
                        // 收到 watch 事件后顺带做一次快照同步，确保列表与状态点严格一致。
                        if !push_snapshot(&mut socket, &state, &mut last_snapshot, false).await {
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
                if !push_snapshot(&mut socket, &state, &mut last_snapshot, false).await {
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
    let bridge = Arc::clone(&state.bridge);
    let res = tokio::task::spawn_blocking(move || bridge.list_panes()).await;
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

async fn handle_pane(mut socket: WebSocket, state: Arc<AppState>, pane_id: u16) {
    let mut rx = state.bridge.subscribe();
    let mut last_screen = String::new();
    let mut burst_until: Option<Instant> = None;

    if !push_pane_screen(&mut socket, &state, pane_id, &mut last_screen, true).await {
        return;
    }

    let mut tick = tokio::time::interval(Duration::from_millis(250));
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
                            send_to_desktop(&mut socket, &state, pane_id, text.to_owned(), false, false).await;
                            burst_until = Some(Instant::now() + Duration::from_secs(3));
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
                                    send_to_desktop(&mut socket, &state, pane_id, payload, paste, enter).await;
                                    burst_until = Some(Instant::now() + Duration::from_secs(3));
                                }
                                Some("approve") => {
                                    let reply = json_str(&json, "text").unwrap_or("y").to_owned();
                                    send_to_desktop(&mut socket, &state, pane_id, reply, false, true).await;
                                    burst_until = Some(Instant::now() + Duration::from_secs(3));
                                }
                                Some("refresh") => {
                                    if !push_pane_screen(&mut socket, &state, pane_id, &mut last_screen, true).await {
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
                if let Ok(msg) = event {
                    // 收到桌面事件时短暂开启高频刷新窗口，尽快呈现新输出。
                    if msg.contains(&format!(r#""pane":{pane_id}"#)) || msg.contains("desktop.state") {
                        burst_until = Some(Instant::now() + Duration::from_secs(2));
                        if !push_pane_screen(&mut socket, &state, pane_id, &mut last_screen, false).await {
                            break;
                        }
                        last_poll = Instant::now();
                    }
                }
            }
            _ = tick.tick() => {
                let now = Instant::now();
                let in_burst = burst_until.is_some_and(|until| now < until);
                let interval = if in_burst {
                    Duration::from_millis(250)
                } else {
                    Duration::from_secs(1)
                };
                if now.duration_since(last_poll) >= interval {
                    if !push_pane_screen(&mut socket, &state, pane_id, &mut last_screen, false).await {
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

async fn send_to_desktop(
    socket: &mut WebSocket,
    state: &Arc<AppState>,
    pane_id: u16,
    text: String,
    paste: bool,
    enter: bool,
) {
    let bridge = Arc::clone(&state.bridge);
    let res = tokio::task::spawn_blocking(move || bridge.send_input(pane_id, &text, paste, enter))
        .await;
    if let Ok(Err(err)) = res {
        let mut w = JsonWriter::with_capacity(err.message.len() + 64);
        w.object(|w| {
            w.field_str("type", "pane.error");
            w.field_display("pane", pane_id);
            w.field_str("code", err.code);
            w.field_str("error", &err.message);
        });
        let _ = socket.send(Message::Text(w.into_string().into())).await;
    }
}

async fn push_pane_screen(
    socket: &mut WebSocket,
    state: &Arc<AppState>,
    pane_id: u16,
    last_screen: &mut String,
    force: bool,
) -> bool {
    let bridge = Arc::clone(&state.bridge);
    let res = tokio::task::spawn_blocking(move || {
        bridge.capture_pane(pane_id, DEFAULT_CAPTURE_LINES, true, false)
    })
    .await;
    match res {
        Ok(Ok(raw)) => {
            let text = extract_capture_text(&raw).unwrap_or_default();
            if !force && *last_screen == text {
                return true;
            }
            *last_screen = text.clone();
            let mut w = JsonWriter::with_capacity(text.len() + 64);
            w.object(|w| {
                w.field_str("type", "pane.screen");
                w.field_display("pane", pane_id);
                w.field_str("text", &text);
            });
            socket.send(Message::Text(w.into_string().into())).await.is_ok()
        }
        Ok(Err(err)) => {
            let mut w = JsonWriter::with_capacity(err.message.len() + 64);
            w.object(|w| {
                w.field_str("type", "pane.error");
                w.field_display("pane", pane_id);
                w.field_str("code", err.code);
                w.field_str("error", &err.message);
            });
            socket.send(Message::Text(w.into_string().into())).await.is_ok()
        }
        Err(_) => false,
    }
}
