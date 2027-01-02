//! 本地 Unix Socket IPC 控制请求分发（供 `tinc` CLI 与 AI Agent 使用）。

use std::sync::mpsc;

use winit::event_loop::ActiveEventLoop;

use super::TincShell;
use crate::app::TincApp;
use crate::ipc::IpcRequest;

/// IPC 路由可见的窗口：排除正在关闭的窗口与独立设置窗口。
fn ipc_window_is_routable(should_close: bool, is_settings: bool) -> bool {
    !should_close && !is_settings
}

impl TincShell {
    fn resolve_ipc_pane(
        &self,
        pane: Option<u16>,
        tag: Option<&str>,
    ) -> Result<Option<u16>, String> {
        if let Some(id) = pane {
            return Ok(Some(id));
        }
        if let Some(tag) = tag.map(str::trim).filter(|s| !s.is_empty()) {
            if let Some(id) = self
                .windows
                .iter()
                .filter(|s| {
                    ipc_window_is_routable(
                        s.app.window_host.flags.should_close,
                        s.app.window_host.flags.is_settings_window,
                    )
                })
                .find_map(|s| s.app.ipc_find_pane_by_tag(tag))
            {
                return Ok(Some(id));
            }
            return Err(crate::i18n::tr_fmt!(
                "未找到标签为 '{tag}' 的窗格",
                "No pane found with tag '{tag}'"
            ));
        }
        Ok(None)
    }

    fn pane_window(&self, id: u16) -> Option<&TincApp> {
        self.windows
            .iter()
            .filter(|s| {
                ipc_window_is_routable(
                    s.app.window_host.flags.should_close,
                    s.app.window_host.flags.is_settings_window,
                )
            })
            .find(|s| s.app.ipc_has_pane(id))
            .map(|s| &s.app)
    }

    fn pane_window_mut(&mut self, id: u16) -> Option<&mut TincApp> {
        self.windows
            .iter_mut()
            .filter(|s| {
                ipc_window_is_routable(
                    s.app.window_host.flags.should_close,
                    s.app.window_host.flags.is_settings_window,
                )
            })
            .find(|s| s.app.ipc_has_pane(id))
            .map(|s| &mut s.app)
    }

    fn resolve_ipc_target_mut(
        &mut self,
        pane: Option<u16>,
        tag: Option<&str>,
    ) -> Result<(Option<u16>, &mut TincApp), String> {
        let resolved = self.resolve_ipc_pane(pane, tag)?;
        let target = if let Some(id) = resolved {
            self.pane_window_mut(id)
        } else {
            self.terminal_window_mut()
        };
        target
            .map(|app| (resolved, app))
            .ok_or_else(|| crate::i18n::tr("未找到目标窗格", "Target pane not found").to_owned())
    }

    pub(super) fn handle_ipc(
        &mut self,
        req: IpcRequest,
        reply: mpsc::Sender<String>,
        event_loop: &ActiveEventLoop,
    ) {
        match req {
            IpcRequest::List => {
                let mut w = crate::ipc::JsonWriter::with_capacity(256);
                w.object(|w| {
                    w.field_bool("ok", true);
                    w.field_array("panes", |w| {
                        for slot in &self.windows {
                            if !ipc_window_is_routable(
                                slot.app.window_host.flags.should_close,
                                slot.app.window_host.flags.is_settings_window,
                            ) {
                                continue;
                            }
                            let focused = self.focused_key == Some(slot.key);
                            slot.app.write_ipc_panes_json(w, slot.key, focused);
                        }
                    });
                });
                let _ = reply.send(w.into_string());
            }
            IpcRequest::New { cwd, cmd, tag, env } => {
                if !self.windows.iter().any(super::WindowSlot::is_open_terminal) {
                    self.spawn_window(event_loop);
                }
                let Some(app) = self.terminal_window_mut() else {
                    let _ = reply.send(crate::ipc::json_error(crate::i18n::tr(
                        "无可用窗口",
                        "No window available",
                    )));
                    return;
                };
                let pane = app.ipc_new_tab(cwd.as_deref(), cmd.as_deref(), tag.as_deref(), env);
                let _ = reply.send(format!(r#"{{"ok":true,"pane":{pane}}}"#));
            }
            IpcRequest::Split {
                pane,
                target_tag,
                direction,
                cwd,
                cmd,
                tag,
            } => {
                let (resolved, app) = match self.resolve_ipc_target_mut(pane, target_tag.as_deref())
                {
                    Ok(v) => v,
                    Err(err) => {
                        let _ = reply.send(crate::ipc::json_error(&err));
                        return;
                    }
                };
                let resp = match app.ipc_split_pane(
                    resolved,
                    direction,
                    cwd.as_deref(),
                    cmd.as_deref(),
                    tag.as_deref(),
                ) {
                    Ok(new_id) => format!(r#"{{"ok":true,"pane":{new_id}}}"#),
                    Err(err) => crate::ipc::json_error(&err),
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
                        let _ = reply.send(crate::ipc::json_error(crate::i18n::tr(
                            "--tags 不能与 --wait 同时使用，请先 send 再 wait",
                            "--tags cannot be used with --wait; run send then wait",
                        )));
                        return;
                    }
                    let mut target_ids: Vec<u16> = Vec::new();
                    let mut errors: Vec<String> = Vec::new();
                    for t in &tags {
                        match self.resolve_ipc_pane(None, Some(t.as_str())) {
                            Ok(Some(id)) => {
                                if !target_ids.contains(&id) {
                                    target_ids.push(id);
                                }
                            }
                            Ok(None) => {}
                            Err(err) => errors.push(err),
                        }
                    }
                    let mut sent_ids: Vec<u16> = Vec::new();
                    for id in target_ids {
                        if let Some(app) = self.pane_window_mut(id) {
                            match app.ipc_send_input(Some(id), &text, paste, enter) {
                                Ok(pid) => sent_ids.push(pid),
                                Err(err) => errors.push(err),
                            }
                        }
                    }
                    let resp = if sent_ids.is_empty() {
                        let msg = errors.first().cloned().unwrap_or_else(|| {
                            crate::i18n::tr("未找到目标窗格", "Target pane not found").to_owned()
                        });
                        crate::ipc::json_error(&msg)
                    } else {
                        let sent_json: Vec<String> = sent_ids.iter().map(u16::to_string).collect();
                        let err_json: Vec<String> =
                            errors.iter().map(|e| crate::ipc::json_string(e)).collect();
                        format!(
                            r#"{{"ok":true,"sent":[{}],"errors":[{}]}}"#,
                            sent_json.join(","),
                            err_json.join(",")
                        )
                    };
                    let _ = reply.send(resp);
                    return;
                }
                let (resolved, app) = match self.resolve_ipc_target_mut(pane, tag.as_deref()) {
                    Ok(v) => v,
                    Err(err) => {
                        let _ = reply.send(crate::ipc::json_error(&err));
                        return;
                    }
                };
                if let Some(cond) = wait {
                    app.ipc_send_and_wait(resolved, &text, paste, enter, cond, timeout_ms, reply);
                } else {
                    let resp = match app.ipc_send_input(resolved, &text, paste, enter) {
                        Ok(id) => format!(r#"{{"ok":true,"pane":{id}}}"#),
                        Err(err) => crate::ipc::json_error(&err),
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
                let mut resolved_ids: Vec<u16> = Vec::new();
                for id in panes {
                    if !resolved_ids.contains(&id) {
                        resolved_ids.push(id);
                    }
                }
                for t in &tags {
                    match self.resolve_ipc_pane(None, Some(t.as_str())) {
                        Ok(Some(id)) => {
                            if !resolved_ids.contains(&id) {
                                resolved_ids.push(id);
                            }
                        }
                        Ok(None) => {}
                        Err(err) => {
                            let _ = reply.send(crate::ipc::json_error(&err));
                            return;
                        }
                    }
                }
                if resolved_ids.is_empty() {
                    let (resolved, app) = match self.resolve_ipc_target_mut(pane, tag.as_deref()) {
                        Ok(v) => v,
                        Err(err) => {
                            let _ = reply.send(crate::ipc::json_error(&err));
                            return;
                        }
                    };
                    app.ipc_wait_pane(resolved, until, timeout_ms, reply);
                    return;
                }
                if resolved_ids.len() == 1 {
                    let id = resolved_ids[0];
                    let Some(app) = self.pane_window_mut(id) else {
                        let _ = reply.send(crate::ipc::json_error(&crate::i18n::tr_fmt!(
                            "未找到窗格 {id}",
                            "Pane {id} not found"
                        )));
                        return;
                    };
                    app.ipc_wait_pane(Some(id), until, timeout_ms, reply);
                    return;
                }
                for &id in &resolved_ids {
                    if self.pane_window(id).is_none() {
                        let _ = reply.send(crate::ipc::json_error(&crate::i18n::tr_fmt!(
                            "未找到窗格 {id}",
                            "Pane {id} not found"
                        )));
                        return;
                    }
                }
                let count = resolved_ids.len();
                let (agg_tx, agg_rx) = mpsc::channel::<String>();
                for id in resolved_ids {
                    if let Some(app) = self.pane_window_mut(id) {
                        app.ipc_wait_pane(Some(id), until, timeout_ms, agg_tx.clone());
                    }
                }
                drop(agg_tx);
                let ms = timeout_ms
                    .unwrap_or(crate::ipc::DEFAULT_WAIT_TIMEOUT_MS)
                    .clamp(100, crate::ipc::MAX_WAIT_TIMEOUT_MS);
                let overall = std::time::Duration::from_millis(ms.saturating_add(1_200));
                let _ = crate::worker::run_blocking(move || match mode {
                    crate::ipc::WaitMode::Any => {
                        let resp = agg_rx
                            .recv_timeout(overall)
                            .unwrap_or_else(|_| crate::ipc::json_error("wait_timeout"));
                        let _ = reply.send(resp);
                    }
                    crate::ipc::WaitMode::All => {
                        let deadline = std::time::Instant::now() + overall;
                        let mut results = Vec::with_capacity(count);
                        while results.len() < count {
                            let rem =
                                deadline.saturating_duration_since(std::time::Instant::now());
                            if rem.is_zero() {
                                break;
                            }
                            match agg_rx.recv_timeout(rem) {
                                Ok(item) => results.push(item),
                                Err(_) => break,
                            }
                        }
                        let all_ok = results.len() == count
                            && results.iter().all(|r| crate::ipc::json_is_ok(r));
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
                let (resolved, app) = match self.resolve_ipc_target_mut(pane, tag.as_deref()) {
                    Ok(v) => v,
                    Err(err) => {
                        let _ = reply.send(crate::ipc::json_error(&err));
                        return;
                    }
                };
                let resp = if last_command {
                    match app.ipc_capture_last_command(resolved, lines, ansi) {
                        Ok(json) => json,
                        Err(err) => crate::ipc::json_error(&err),
                    }
                } else {
                    match app.ipc_capture(resolved, lines, ansi) {
                        Ok(cap) => {
                            let mut w = crate::ipc::JsonWriter::with_capacity(cap.text.len() + 96);
                            w.object(|w| {
                                w.field_bool("ok", true);
                                w.field_display("pane", cap.pane);
                                w.field_str("text", &cap.text);
                                w.field_opt_display("cursor_row", cap.cursor_row);
                                w.field_display("cursor_col", cap.cursor_col);
                                w.field_bool("cursor_visible", cap.cursor_visible);
                            });
                            w.into_string()
                        }
                        Err(err) => crate::ipc::json_error(&err),
                    }
                };
                let _ = reply.send(resp);
            }
            IpcRequest::Rename { pane, tag, name } => {
                let (resolved, app) = match self.resolve_ipc_target_mut(pane, tag.as_deref()) {
                    Ok(v) => v,
                    Err(err) => {
                        let _ = reply.send(crate::ipc::json_error(&err));
                        return;
                    }
                };
                let resp = match app.ipc_rename_tab(resolved, &name) {
                    Ok(id) => format!(
                        r#"{{"ok":true,"pane":{id},"name":{}}}"#,
                        crate::ipc::json_string(name.trim())
                    ),
                    Err(err) => crate::ipc::json_error(&err),
                };
                let _ = reply.send(resp);
            }
            IpcRequest::Focus { pane, tag } => {
                let resolved = match self.resolve_ipc_pane(pane, tag.as_deref()) {
                    Ok(Some(id)) => id,
                    Ok(None) => {
                        let _ = reply.send(crate::ipc::json_error(crate::i18n::tr(
                            "请指定目标窗格或标签",
                            "Please specify a target pane or tag",
                        )));
                        return;
                    }
                    Err(err) => {
                        let _ = reply.send(crate::ipc::json_error(&err));
                        return;
                    }
                };
                let Some(pos) = self.windows.iter().position(|s| {
                    ipc_window_is_routable(
                        s.app.window_host.flags.should_close,
                        s.app.window_host.flags.is_settings_window,
                    ) && s.app.ipc_has_pane(resolved)
                })
                else {
                    let _ = reply.send(crate::ipc::json_error(crate::i18n::tr(
                        "未找到目标窗格",
                        "Target pane not found",
                    )));
                    return;
                };
                let key = self.windows[pos].key;
                self.focused_key = Some(key);
                let resp = match self.windows[pos].app.ipc_focus_pane(resolved) {
                    Ok(()) => format!(r#"{{"ok":true,"pane":{resolved}}}"#),
                    Err(err) => crate::ipc::json_error(&err),
                };
                let _ = reply.send(resp);
            }
            req @ (IpcRequest::Close { .. }
            | IpcRequest::Clear { .. }
            | IpcRequest::Zoom { .. }) => {
                let (pane, tag) = match &req {
                    IpcRequest::Close { pane, tag }
                    | IpcRequest::Clear { pane, tag }
                    | IpcRequest::Zoom { pane, tag } => (*pane, tag.as_deref()),
                    _ => unreachable!(),
                };
                let (resolved, app) = match self.resolve_ipc_target_mut(pane, tag) {
                    Ok(v) => v,
                    Err(err) => {
                        let _ = reply.send(crate::ipc::json_error(&err));
                        return;
                    }
                };
                let resp = match req {
                    IpcRequest::Close { .. } => match app.ipc_close_pane(resolved) {
                        Ok(id) => format!(r#"{{"ok":true,"pane":{id},"closed":true}}"#),
                        Err(err) => crate::ipc::json_error(&err),
                    },
                    IpcRequest::Clear { .. } => match app.ipc_clear_pane(resolved) {
                        Ok(id) => format!(r#"{{"ok":true,"pane":{id},"cleared":true}}"#),
                        Err(err) => crate::ipc::json_error(&err),
                    },
                    IpcRequest::Zoom { .. } => match app.ipc_zoom_pane(resolved) {
                        Ok((id, zoomed)) => {
                            format!(r#"{{"ok":true,"pane":{id},"zoomed":{zoomed}}}"#)
                        }
                        Err(err) => crate::ipc::json_error(&err),
                    },
                    _ => unreachable!(),
                };
                let _ = reply.send(resp);
            }
            IpcRequest::Tag { pane, tag } => {
                let (_, app) = match self.resolve_ipc_target_mut(pane, None) {
                    Ok(v) => v,
                    Err(err) => {
                        let _ = reply.send(crate::ipc::json_error(&err));
                        return;
                    }
                };
                let resp = match app.ipc_set_tag(pane, &tag) {
                    Ok(id) => format!(
                        r#"{{"ok":true,"pane":{id},"tag":{}}}"#,
                        crate::ipc::json_string(tag.trim())
                    ),
                    Err(err) => crate::ipc::json_error(&err),
                };
                let _ = reply.send(resp);
            }
            IpcRequest::Preview { paths, close, .. } => {
                if close {
                    #[cfg(target_os = "macos")]
                    crate::macos::quick_look_close();
                    let _ = reply.send(r#"{"ok":true,"closed":true}"#.to_owned());
                } else {
                    let resolved: Vec<std::path::PathBuf> =
                        paths.into_iter().map(std::path::PathBuf::from).collect();
                    let count = resolved.len();
                    #[cfg(target_os = "macos")]
                    {
                        if !crate::macos::quick_look_preview(&resolved) {
                            crate::app::open_paths_with_system(&resolved);
                        }
                    }
                    #[cfg(not(target_os = "macos"))]
                    crate::app::open_paths_with_system(&resolved);
                    let _ = reply.send(format!(r#"{{"ok":true,"count":{count}}}"#));
                }
            }
            IpcRequest::Activate {
                uris,
                activation_token,
            } => {
                let targets: Vec<crate::app::OpenTarget> = uris
                    .iter()
                    .filter_map(|u| crate::ipc::decode_open_target_uri(u))
                    .collect();
                self.activate_instance(targets, activation_token, event_loop);
                let _ = reply.send(r#"{"ok":true}"#.to_owned());
            }
            IpcRequest::Watch { .. } => {}
        }
    }

    /// 唤醒已有普通窗口（必要时新建）、打开目标列表并提升焦点（由本地 Unix Socket 单实例唤醒调用）。
    pub(super) fn activate_instance(
        &mut self,
        targets: Vec<crate::app::OpenTarget>,
        activation_token: Option<String>,
        event_loop: &ActiveEventLoop,
    ) {
        if !self.windows.iter().any(super::WindowSlot::is_open_normal) {
            self.spawn_window(event_loop);
        }
        if let Some(key) = self.active_normal_window_key() {
            if !targets.is_empty()
                && let Some(slot) = self.slot_mut(key)
            {
                slot.app.open_targets(&targets);
            }
            #[cfg(target_os = "linux")]
            let activated = if let Some(token) = activation_token
                && let Some(slot) = self.slot(key)
                && let Some(win) = slot.app.window_host.window.as_ref()
            {
                win.set_minimized(false);
                if crate::wayland::is_wayland(win) {
                    crate::wayland::activate(
                        win,
                        winit::window::ActivationToken::from_raw(token),
                    )
                } else {
                    crate::x11::activate(win, &token)
                }
            } else {
                false
            };
            #[cfg(not(target_os = "linux"))]
            let activated = {
                let _ = activation_token;
                false
            };
            if activated {
                self.focused_key = Some(key);
            } else {
                self.raise_window(key);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::ipc_window_is_routable;

    #[test]
    fn ipc_routing_skips_closing_and_settings_windows() {
        assert!(ipc_window_is_routable(false, false));
        assert!(!ipc_window_is_routable(true, false));
        assert!(!ipc_window_is_routable(false, true));
        assert!(!ipc_window_is_routable(true, true));
    }
}
