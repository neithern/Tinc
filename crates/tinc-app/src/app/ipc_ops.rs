//! 本地 IPC 窗格查询、控制、等待器及状态序列化辅助函数。

use crate::i18n::tr;
use super::*;

fn pane_not_found_err(id: u16) -> String {
    crate::i18n::tr_fmt!("未找到窗格 {id}", "Pane {id} not found")
}

fn pane_locked_err(id: u16) -> String {
    crate::i18n::tr_fmt!("pane_locked: 窗格 {id} 已锁定，拒绝外部写入", "pane_locked: pane {id} is locked; external write rejected")
}

impl TincApp {
    fn resolve_target_pane_id(&self, pane: Option<u16>) -> Result<u16, String> {
        if let Some(id) = pane {
            if !self.ipc_has_pane(id) {
                return Err(pane_not_found_err(id));
            }
            Ok(id)
        } else if let Some(tab) = self.tabs_state.tabs.get(self.tabs_state.active) {
            Ok(tab.id)
        } else {
            Err(tr("当前窗口没有可用窗格", "No available pane in current window").to_owned())
        }
    }

    fn resolve_target_pane(&self, pane: Option<u16>) -> Result<&TermTab, String> {
        let id = self.resolve_target_pane_id(pane)?;
        self.pane_by_id(id).ok_or_else(|| pane_not_found_err(id))
    }
    /// 检查本窗口是否包含指定窗格编号（供本地 IPC 路由使用）。
    pub(crate) fn ipc_has_pane(&self, pane: u16) -> bool {
        self.tab_index_for_pane(pane).is_some()
    }

    /// 按语义标签在本窗口内查找窗格编号。
    pub(crate) fn ipc_find_pane_by_tag(&self, tag: &str) -> Option<u16> {
        let needle = tag.trim();
        if needle.is_empty() {
            return None;
        }
        self.tabs_state.tabs
            .iter()
            .flat_map(|t| t.panes())
            .find(|p| self.tabs_state.pane_ui.pane_tags.get(&p.id).is_some_and(|t| t == needle))
            .map(|p| p.id)
    }

    /// 为指定窗格（或活动窗格）设置或清除语义标签。
    pub(crate) fn ipc_set_tag(&mut self, pane: Option<u16>, tag: &str) -> Result<u16, String> {
        let target_id = self.resolve_target_pane_id(pane)?;
        let cleaned = tag.trim();
        if cleaned.is_empty() {
            self.tabs_state.pane_ui.pane_tags.remove(&target_id);
        } else {
            self.tabs_state.pane_ui.pane_tags.insert(target_id, cleaned.to_owned());
        }
        self.invalidate_agent_panel_cache();
        self.request_redraw();
        Ok(target_id)
    }

    /// 通过 IPC 重命名指定窗格所在标签页（空字符串清除自定义名称，恢复自动标题）。
    pub(crate) fn ipc_rename_tab(&mut self, pane: Option<u16>, name: &str) -> Result<u16, String> {
        let target_id = self.resolve_target_pane_id(pane)?;
        let Some(tab_idx) = self.tab_index_for_pane(target_id) else {
            return Err(pane_not_found_err(target_id));
        };
        let cleaned = name.trim().to_owned();
        let (mut all, at) = take_group(&mut self.tabs_state.tabs, tab_idx);
        for p in &mut all {
            p.name = cleaned.clone();
        }
        put_group(&mut self.tabs_state.tabs, tab_idx, all, at);
        self.invalidate_agent_panel_cache();
        self.mark_state_dirty();
        self.request_redraw();
        Ok(target_id)
    }

    /// 通过 IPC 关闭指定窗格（或活动窗格），不弹出交互确认框。
    pub(crate) fn ipc_close_pane(&mut self, pane: Option<u16>) -> Result<u16, String> {
        let target_id = self.resolve_target_pane_id(pane)?;
        self.close_pane_by_id(target_id);
        Ok(target_id)
    }

    /// 通过 IPC 清空指定窗格（或活动窗格）屏幕与回滚历史。
    pub(crate) fn ipc_clear_pane(&mut self, pane: Option<u16>) -> Result<u16, String> {
        let target_id = self.resolve_target_pane_id(pane)?;
        self.spawn_deferred_tab_for_pane(target_id);
        if !self.has_any_transport() {
            return Err(tr("终端辅助进程未连接", "Terminal helper not connected").to_owned());
        }
        self.send_to_pane_transport(target_id, &ToHelper::Clear { tab: target_id });
        self.request_redraw();
        Ok(target_id)
    }

    /// 通过 IPC 切换指定窗格（或活动窗格）的分屏最大化状态，返回 `(pane_id, zoomed)`。
    pub(crate) fn ipc_zoom_pane(&mut self, pane: Option<u16>) -> Result<(u16, bool), String> {
        let target_id = self.resolve_target_pane_id(pane)?;
        if let Some(tab_idx) = self.tab_index_for_pane(target_id)
            && tab_idx != self.tabs_state.active
        {
            self.activate_tab(tab_idx);
        }
        self.toggle_zoom_pane_by_id(target_id);
        Ok((target_id, self.active_tab_zoomed()))
    }

    /// 将本窗口内所有标签与窗格直接写入流式 `JsonWriter` 数组（零中间 `Vec<String>` 分配）。
    pub(crate) fn write_ipc_panes_json(
        &self,
        w: &mut crate::ipc::JsonWriter,
        window_key: u32,
        window_focused: bool,
    ) {
        for (tab_idx, tab) in self.tabs_state.tabs.iter().enumerate() {
            let tab_active = tab_idx == self.tabs_state.active;
            let active_pane_id = tab.id;
            for pane in tab.split_order() {
                let is_active = tab_active && pane.id == active_pane_id;
                let cwd = String::from_utf8_lossy(&pane.cwd);
                w.object(|w| {
                    w.field_display("window", window_key);
                    w.field_display("tab", tab_idx);
                    w.field_display("pane", pane.id);
                    w.field_bool("active", is_active);
                    w.field_bool("focused", window_focused && is_active);
                    w.field_str("title", &pane.title);
                    w.field_str("label", pane.label());
                    w.field_str("cwd", &cwd);
                    w.field_str("process", &pane.process);
                    w.field_display("cols", pane.size.cols);
                    w.field_display("rows", pane.size.rows);
                    w.field_bool("ended", pane.ended.is_some());
                    w.field_bool("locked", self.tabs_state.pane_ui.locked_panes.contains(&pane.id));
                    w.field_opt_str("tag", self.tabs_state.pane_ui.pane_tags.get(&pane.id).map(String::as_str));
                    w.field_opt_str(
                        "agent",
                        pane_agent_name_with_custom(pane, &self.prefs_state.prefs.custom_agents),
                    );
                    if let Some((status, inferred)) = effective_status(pane) {
                        w.field_object("status", |w| write_status_json(w, &status, inferred));
                    }
                });
            }
        }
    }

    /// 通过 IPC 新建一个终端标签，返回新分配的窗格编号。
    pub(crate) fn ipc_new_tab(
        &mut self,
        cwd: Option<&str>,
        cmd: Option<&str>,
        tag: Option<&str>,
        env: Vec<(String, String)>,
    ) -> u16 {
        let cwd_bytes = cwd
            .filter(|s| !s.is_empty())
            .map(|s| s.as_bytes().to_vec())
            .unwrap_or_default();
        let shell = cmd.filter(|s| !s.is_empty()).map(ipc_cmd_shell);
        let cleaned_tag = tag.map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned);
        let id = self.alloc_pane_id();
        self.finish_rename(true);
        self.tabs_state.session_lifecycle.pending_spawns.push(PendingSpawn {
            id: Some(id),
            cwd: cwd_bytes,
            split_into: None,
            shell,
            tag: cleaned_tag,
            env,
            ssh_session: None,
        });
        self.start_helper();
        self.flush_spawns();
        self.request_redraw();
        id
    }

    /// 通过 IPC 拆分指定窗格（或当前活动窗格），支持左右/上下方向与语义标签，返回新分配的窗格编号。
    pub(crate) fn ipc_split_pane(
        &mut self,
        pane: Option<u16>,
        direction: crate::ipc::SplitDirection,
        cwd: Option<&str>,
        cmd: Option<&str>,
        tag: Option<&str>,
    ) -> Result<u16, String> {
        let (target_id, fallback_cwd) = if let Some(id) = pane {
            let Some(p) = self.pane_by_id_mut(id) else {
                return Err(pane_not_found_err(id));
            };
            (id, p.cwd.clone())
        } else if let Some(tab) = self.tabs_state.tabs.get(self.tabs_state.active) {
            (tab.id, tab.cwd.clone())
        } else {
            return Ok(self.ipc_new_tab(cwd, cmd, tag, Vec::new()));
        };
        let axis = match direction {
            crate::ipc::SplitDirection::Horizontal => SplitAxis::Horizontal,
            crate::ipc::SplitDirection::Vertical => SplitAxis::Vertical,
        };
        let cwd_bytes = cwd
            .filter(|s| !s.is_empty())
            .map(|s| s.as_bytes().to_vec())
            .unwrap_or(fallback_cwd);
        let shell = cmd.filter(|s| !s.is_empty()).map(ipc_cmd_shell);
        let cleaned_tag = tag.map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned);
        let id = self
            .enqueue_pane_split(target_id, axis, true, cwd_bytes, shell, cleaned_tag)
            .map_err(|limit| limit.notice().to_owned())?
            .expect("prealloc_id=true always allocates pane id");
        Ok(id)
    }

    /// 通过 IPC 向指定窗格（或当前活动窗格）发送文本输入。
    pub(crate) fn ipc_send_input(
        &mut self,
        pane: Option<u16>,
        text: &str,
        paste: bool,
        enter: bool,
    ) -> Result<u16, String> {
        let target_id = self.resolve_target_pane_id(pane)?;
        if self.tabs_state.pane_ui.locked_panes.contains(&target_id) {
            self.show_notice_level(
                NoticeLevel::Warning,
                crate::i18n::tr_fmt!("已拦截外部写入：窗格 {target_id} 已锁定（按 ⇧⌘L 解锁）", "Blocked external write: Pane {target_id} is locked (⇧⌘L to unlock)"),
            );
            return Err(pane_locked_err(target_id));
        }
        let (modes, ended) = {
            let tab = self
                .pane_by_id_mut(target_id)
                .ok_or_else(|| pane_not_found_err(target_id))?;
            (tab.modes, tab.ended.is_some())
        };
        if ended {
            return Err(crate::i18n::tr_fmt!("窗格 {target_id} 进程已退出", "Pane {target_id} process has exited"));
        }
        let mut bytes = if paste {
            let mut buf = Vec::with_capacity(text.len() + 16);
            winc_pty::input::paste(text, modes, &mut buf);
            buf
        } else {
            text.as_bytes().to_vec()
        };
        if enter {
            bytes.push(b'\r');
        }
        self.spawn_deferred_tab_for_pane(target_id);
        if !self.has_any_transport() {
            return Err(tr("终端辅助进程未连接", "Terminal helper not connected").to_owned());
        }
        if !bytes.is_empty() {
            let mut rest = bytes.len() as u64;
            for chunk in bytes.chunks(INPUT_CHUNK) {
                rest -= chunk.len() as u64;
                self.send_to_pane_transport(
                    target_id,
                    &ToHelper::Input {
                        tab: target_id,
                        bytes: chunk.to_vec(),
                        rest,
                    },
                );
            }
            self.tabs_state.pane_ui.external_writes.insert(target_id, Instant::now());
        }
        self.request_redraw();
        Ok(target_id)
    }

    /// 通过 IPC 抓取指定窗格（或当前活动窗格）最近的已缓存回滚与屏幕文本（可选保留 SGR ANSI 转义）。
    pub(crate) fn ipc_capture(
        &self,
        pane: Option<u16>,
        max_lines: usize,
        ansi: bool,
    ) -> Result<(u16, String), String> {
        let target = self.resolve_target_pane(pane)?;
        let limit = max_lines.clamp(1, 5000) as u64;
        let end = target.history.1 + target.rows.len() as u64;
        let start = end.saturating_sub(limit).max(target.history.0);
        let mut lines: Vec<String> = Vec::new();
        for l in start..end {
            if let Some(line) = target.line(l) {
                lines.push(if ansi {
                    line_to_ansi(line)
                } else {
                    line.trimmed().to_owned()
                });
            }
        }
        while lines.last().is_some_and(|s| s.is_empty()) {
            lines.pop();
        }
        Ok((target.id, lines.join("\n")))
    }

    /// 按 OSC 133 命令块结构化抓取指定窗格最近一条命令的文本、退出码、耗时与输出（可选保留 ANSI SGR 样式）。
    pub(crate) fn ipc_capture_last_command(
        &self,
        pane: Option<u16>,
        max_lines: usize,
        ansi: bool,
    ) -> Result<String, String> {
        use crate::ipc::JsonWriter;
        let target = self.resolve_target_pane(pane)?;
        let block = target
            .blocks
            .iter()
            .rev()
            .find(|b| b.exit.is_some())
            .or_else(|| target.blocks.iter().rev().find(|b| b.output.is_some()));
        let Some(block) = block else {
            let (id, fallback) = self.ipc_capture(Some(target.id), max_lines, ansi)?;
            let mut w = JsonWriter::with_capacity(fallback.len() + 64);
            w.object(|w| {
                w.field_bool("ok", true);
                w.field_display("pane", id);
                w.field_bool("has_block", false);
                w.field_str("text", &fallback);
            });
            return Ok(w.into_string());
        };
        let limit = max_lines.clamp(1, 5000) as u64;
        let screen_end = target.history.1 + target.rows.len() as u64;
        let out_start = block.output.unwrap_or(block.command);
        let out_end = block.end.unwrap_or(screen_end).min(screen_end);
        let start = out_end
            .saturating_sub(limit)
            .max(out_start)
            .max(target.history.0);
        let mut lines: Vec<String> = Vec::new();
        for l in start..out_end {
            if let Some(line) = target.line(l) {
                lines.push(if ansi {
                    line_to_ansi(line)
                } else {
                    winc_pty::strip_ansi(line.trimmed()).into_owned()
                });
            }
        }
        while lines.last().is_some_and(|s| s.is_empty()) {
            lines.pop();
        }
        let command = if !block.text.is_empty() {
            block.text.clone()
        } else {
            target
                .line(block.command)
                .map(|l| winc_pty::strip_ansi(l.trimmed()).into_owned())
                .unwrap_or_default()
        };
        let cwd = if !block.cwd.is_empty() {
            String::from_utf8_lossy(&block.cwd).into_owned()
        } else {
            String::from_utf8_lossy(&target.cwd).into_owned()
        };
        let text = lines.join("\n");
        let mut w = JsonWriter::with_capacity(command.len() + cwd.len() + text.len() + 128);
        w.object(|w| {
            w.field_bool("ok", true);
            w.field_display("pane", target.id);
            w.field_bool("has_block", true);
            w.field_display("block_id", block.id);
            w.field_str("command", &command);
            w.field_str("cwd", &cwd);
            w.field_opt_display_or_null("exit_code", block.exit);
            w.field_opt_display_or_null("duration_ms", block.duration);
            w.field_bool("running", block.running());
            w.field_str("text", &text);
        });
        Ok(w.into_string())
    }

    /// 通过 IPC 切换到并聚焦指定窗格。
    pub(crate) fn ipc_focus_pane(&mut self, pane: u16) -> Result<(), String> {
        let Some(tab_idx) = self.tab_index_for_pane(pane) else {
            return Err(pane_not_found_err(pane));
        };
        self.activate_tab(tab_idx);
        if let Some(at) = self.tabs_state.tabs[tab_idx].pane_index(pane) {
            self.focus_pane(at);
        }
        if let Some(window) = &self.window_host.window {
            window.focus_window();
        }
        self.request_redraw();
        Ok(())
    }

    /// 通过 IPC 事件驱动等待指定窗格达到目标状态。
    pub(crate) fn ipc_wait_pane(
        &mut self,
        pane: Option<u16>,
        until: crate::ipc::WaitCondition,
        timeout_ms: Option<u64>,
        reply: std::sync::mpsc::Sender<String>,
    ) {
        let target_id = match self.resolve_target_pane_id(pane) {
            Ok(id) => id,
            Err(err) => {
                let _ = reply.send(crate::ipc::json_error(&err));
                return;
            }
        };
        self.spawn_deferred_tab_for_pane(target_id);
        let Some(target) = self.pane_by_id(target_id) else {
            let _ = reply.send(crate::ipc::json_error(&pane_not_found_err(target_id)));
            return;
        };
        if let Some(reason) = wait_condition_satisfied_now(target, until) {
            let _ = reply.send(wait_response_json(target, reason));
            return;
        }
        let baseline_block_id = last_finished_block_id(target);
        let ms = timeout_ms
            .unwrap_or(crate::ipc::DEFAULT_WAIT_TIMEOUT_MS)
            .clamp(100, crate::ipc::MAX_WAIT_TIMEOUT_MS);
        self.runtime_caches.request_state.ipc_waiters.push(IpcWaiter {
            pane: target_id,
            until,
            baseline_block_id,
            deadline: Instant::now() + Duration::from_millis(ms),
            reply,
        });
    }

    /// 原子化发送输入并等待窗格完成/阻塞/出错（若目标已处于 `blocked` 则拒绝发送）。
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn ipc_send_and_wait(
        &mut self,
        pane: Option<u16>,
        text: &str,
        paste: bool,
        enter: bool,
        until: crate::ipc::WaitCondition,
        timeout_ms: Option<u64>,
        reply: std::sync::mpsc::Sender<String>,
    ) {
        let target_id = match self.resolve_target_pane_id(pane) {
            Ok(id) => id,
            Err(err) => {
                let _ = reply.send(crate::ipc::json_error(&err));
                return;
            }
        };
        self.spawn_deferred_tab_for_pane(target_id);
        if self.tabs_state.pane_ui.locked_panes.contains(&target_id) {
            self.show_notice_level(
                NoticeLevel::Warning,
                crate::i18n::tr_fmt!("已拦截外部写入：窗格 {target_id} 已锁定（按 ⇧⌘L 解锁）", "Blocked external write: Pane {target_id} is locked (⇧⌘L to unlock)"),
            );
            let _ = reply.send(crate::ipc::json_error(&pane_locked_err(target_id)));
            return;
        }
        let Some(target) = self.pane_by_id(target_id) else {
            let _ = reply.send(crate::ipc::json_error(&pane_not_found_err(target_id)));
            return;
        };
        if effective_status(target).is_some_and(|(s, _)| s.state == StatusState::Blocked) {
            let _ = reply.send(crate::ipc::json_error(
                tr("agent_blocked: 目标窗格当前处于等待处理状态，已取消发送", "agent_blocked: target pane is currently blocked; send cancelled"),
            ));
            return;
        }
        let baseline_block_id = last_finished_block_id(target);
        if let Err(err) = self.ipc_send_input(Some(target_id), text, paste, enter) {
            let _ = reply.send(crate::ipc::json_error(&err));
            return;
        }
        let ms = timeout_ms
            .unwrap_or(crate::ipc::DEFAULT_WAIT_TIMEOUT_MS)
            .clamp(100, crate::ipc::MAX_WAIT_TIMEOUT_MS);
        self.runtime_caches.request_state.ipc_waiters.push(IpcWaiter {
            pane: target_id,
            until,
            baseline_block_id,
            deadline: Instant::now() + Duration::from_millis(ms),
            reply,
        });
    }

    /// 当指定窗格发生状态、命令块或退出变化时，唤醒所有满足条件的等待者并广播给 `tinc watch` 订阅者。
    pub(super) fn notify_ipc_waiters(&mut self, pane_id: u16, event: WaitEvent) {
        if crate::ipc::has_watchers() && !matches!(event, WaitEvent::Frame) {
            self.publish_pane_watch_event(pane_id, event);
        }
        if self.runtime_caches.request_state.ipc_waiters.is_empty() {
            return;
        }
        // 原地就地移除已完成的 waiter，避免每个 PTY Frame 都重建一份 Vec。
        let mut i = 0;
        while i < self.runtime_caches.request_state.ipc_waiters.len() {
            if self.runtime_caches.request_state.ipc_waiters[i].pane != pane_id {
                i += 1;
                continue;
            }
            if matches!(event, WaitEvent::Closed) {
                let waiter = self.runtime_caches.request_state.ipc_waiters.swap_remove(i);
                let _ = waiter.reply.send(crate::ipc::json_error("pane_closed"));
                continue;
            }
            let Some(target) = self.pane_by_id(pane_id) else {
                let waiter = self.runtime_caches.request_state.ipc_waiters.swap_remove(i);
                let _ = waiter.reply.send(crate::ipc::json_error("pane_closed"));
                continue;
            };
            let (until, baseline_block_id) = {
                let waiter = &self.runtime_caches.request_state.ipc_waiters[i];
                (waiter.until, waiter.baseline_block_id)
            };
            let matched = wait_condition_matched_event(
                target,
                until,
                baseline_block_id,
                event,
            )
            .map(|reason| wait_response_json(target, reason));
            if let Some(response) = matched {
                let waiter = self.runtime_caches.request_state.ipc_waiters.swap_remove(i);
                let _ = waiter.reply.send(response);
            } else {
                i += 1;
            }
        }
    }
}

/// 将终端行的 `runs` 样式段重建为携带 ANSI SGR 转义序列的文本。
pub(super) fn line_to_ansi(line: &winc_pty::protocol::Line) -> String {
    use std::fmt::Write;
    use winc_pty::protocol::{Attrs, Color, Style, Underline};

    let text = line.trimmed();
    if text.is_empty()
        || line.runs.is_empty()
        || line.runs.iter().all(|r| r.style == Style::default())
    {
        return text.to_owned();
    }

    let push_color = |params: &mut Vec<String>, c: Color, is_fg: bool| match c {
        Color::Default => {}
        Color::Indexed(n) if n < 8 => {
            params.push(((if is_fg { 30 } else { 40 }) + n).to_string());
        }
        Color::Indexed(n) if n < 16 => {
            params.push(((if is_fg { 90 } else { 100 }) + (n - 8)).to_string());
        }
        Color::Indexed(n) => {
            params.push(if is_fg {
                format!("38;5;{n}")
            } else {
                format!("48;5;{n}")
            });
        }
        Color::Rgb(r, g, b) => {
            params.push(if is_fg {
                format!("38;2;{r};{g};{b}")
            } else {
                format!("48;2;{r};{g};{b}")
            });
        }
    };

    let push_sgr = |out: &mut String, style: Style| {
        if style == Style::default() {
            out.push_str("\x1b[0m");
            return;
        }
        let mut params: Vec<String> = vec!["0".to_owned()];
        if style.attrs.has(Attrs::BOLD) {
            params.push("1".to_owned());
        }
        if style.attrs.has(Attrs::DIM) {
            params.push("2".to_owned());
        }
        if style.attrs.has(Attrs::ITALIC) {
            params.push("3".to_owned());
        }
        match style.attrs.underline() {
            Underline::None => {}
            Underline::Single => params.push("4".to_owned()),
            Underline::Double => params.push("4:2".to_owned()),
            Underline::Curly => params.push("4:3".to_owned()),
            Underline::Dotted => params.push("4:4".to_owned()),
            Underline::Dashed => params.push("4:5".to_owned()),
        }
        if style.attrs.has(Attrs::BLINK) {
            params.push("5".to_owned());
        }
        if style.attrs.has(Attrs::INVERSE) {
            params.push("7".to_owned());
        }
        if style.attrs.has(Attrs::HIDDEN) {
            params.push("8".to_owned());
        }
        if style.attrs.has(Attrs::STRIKE) {
            params.push("9".to_owned());
        }
        push_color(&mut params, style.fg, true);
        push_color(&mut params, style.bg, false);
        let _ = write!(out, "\x1b[{}m", params.join(";"));
    };

    let mut out = String::with_capacity(text.len() + 32);
    let mut col = 0usize;
    let mut run_idx = 0usize;
    let mut active = Style::default();
    for (ch, w) in winc_pty::width::cells(text) {
        while run_idx + 1 < line.runs.len() && usize::from(line.runs[run_idx + 1].start) <= col {
            run_idx += 1;
        }
        let desired = if usize::from(line.runs[run_idx].start) <= col {
            line.runs[run_idx].style
        } else {
            Style::default()
        };
        if desired != active {
            push_sgr(&mut out, desired);
            active = desired;
        }
        out.push(ch);
        col += w;
    }
    if active != Style::default() {
        out.push_str("\x1b[0m");
    }
    out
}

fn ipc_cmd_shell(cmd: &str) -> (String, Vec<String>) {
    let prog = std::env::var("SHELL").unwrap_or_else(|_| "/bin/sh".to_owned());
    (prog, vec!["-lc".to_owned(), cmd.to_owned()])
}

/// 判断窗格是否已退出或已回到空闲 Shell 提示符（此时残留的窗口标题或 OSC 7501 `app` 不再代表运行中的 Agent）。
pub(super) fn is_idle_shell_prompt(tab: &TermTab) -> bool {
    if tab.ended.is_some() {
        return true;
    }
    if tab.remote_target.is_some() {
        return tab.status.is_none() && tab.blocks.last().is_some_and(|b| !b.running());
    }
    tab.busy().is_none()
}

/// 零分配 ASCII 大小写无关子串匹配，避免在高频终端刷新时反复分配小写 `String`。
fn contains_ci(haystack: &str, needle: &str) -> bool {
    let h = haystack.as_bytes();
    let n = needle.as_bytes();
    if n.is_empty() {
        return true;
    }
    h.windows(n.len()).any(|w| w.eq_ignore_ascii_case(n))
}

/// 返回进程名所属的外部会话环境规范名（如 `"SSH"`、`"Docker"`、`"Herdr"` 等）；
/// 既作为 `is_remote_or_container_process` 的单一来源，也用于标签背景哈希着色与工具提示。
pub(crate) fn remote_or_container_env_name(process: &str) -> Option<&'static str> {
    const TABLE: &[(&[&str], &str)] = &[
        (&["ssh", "mosh", "mosh-client", "ssm-session-manager-plugin"], "SSH"),
        (&["docker", "docker-cli", "com.docker.cli"], "Docker"),
        (&["hc", "herdr", "herdr-core"], "Herdr"),
        (&["podman"], "Podman"),
        (&["nerdctl"], "nerdctl"),
        (&["kubectl"], "kubectl"),
        (&["tmux"], "tmux"),
        (&["screen"], "screen"),
        (&["vagrant"], "Vagrant"),
        (&["limactl"], "Lima"),
        (&["orb", "orbctl", "orbstack"], "OrbStack"),
    ];
    let base = process.trim().rsplit('/').next().unwrap_or("");
    TABLE
        .iter()
        .find(|(bins, _)| bins.iter().any(|b| base.eq_ignore_ascii_case(b)))
        .map(|(_, env)| *env)
}

/// 判断进程名是否属于远程连接、容器或终端复用器（用于启用远端屏幕指纹兜底识别）。
pub(super) fn is_remote_or_container_process(process: &str) -> bool {
    remote_or_container_env_name(process).is_some()
}

/// 返回窗格所属的外部会话环境名（优先前台进程，回退 `remote_target` 归类为 `"SSH"`）。
pub(crate) fn pane_session_env_name(tab: &TermTab) -> Option<&'static str> {
    remote_or_container_env_name(&tab.process)
        .or_else(|| tab.remote_target.as_ref().map(|_| "SSH"))
}

/// 判断窗格是否运行在 SSH / 容器 / `herdr-core` 等远程或套壳环境中。
pub(super) fn is_remote_or_container_pane(tab: &TermTab) -> bool {
    pane_session_env_name(tab).is_some()
}

/// 根据可见终端首尾行文本中的 TUI 特征组合识别主流 Agent（要求界面横幅/底栏共现，避免普通文本误判）。
pub(super) fn detect_agent_from_screen_lines(lines: &[&str]) -> Option<&'static str> {
    if lines.is_empty() {
        return None;
    }
    let has_any = |needles: &[&str]| {
        lines
            .iter()
            .any(|line| needles.iter().any(|needle| contains_ci(line, needle)))
    };

    if (has_any(&["claude code"])
        && has_any(&[
            "bypass permissions",
            "shift+tab",
            "auto-accept",
            "? for shortcuts",
            "welcome to claude code",
            "claude code v",
            "esc to interrupt",
            "ctrl+o to expand",
            "accept edits on",
            "plan mode on",
        ]))
        || (has_any(&["? for shortcuts"])
            && has_any(&[
                "claude",
                "sonnet",
                "opus",
                "haiku",
                "permissions",
                "shift+tab",
            ]))
        || has_any(&[
            "bypass permissions on",
            "accept edits on (shift+tab",
            "plan mode on (shift+tab",
        ])
    {
        return Some("claude");
    }

    if has_any(&[">_ openai codex", "openai codex (v"])
        || (has_any(&["codex"])
            && has_any(&[
                "/model",
                "for shortcuts",
                "context left",
                "gpt-",
                "o3",
                "o4",
                "approval",
            ]))
        || (has_any(&["? for shortcuts"]) && has_any(&["context left"]))
    {
        return Some("codex");
    }

    if has_any(&["opencode v"])
        || (has_any(&["opencode"])
            && has_any(&[
                "ctrl+p",
                "ctrl+x",
                "tab to switch",
                "commands",
                "agents",
                "model",
            ]))
    {
        return Some("opencode");
    }

    if has_any(&["type your message or @path/to/file"])
        || (has_any(&["gemini cli", "antigravity"])
            && has_any(&[
                "shift+tab",
                "ctrl+",
                "sandbox",
                "gemini-2",
                "gemini-3",
                "type your message",
            ]))
    {
        return Some("agy");
    }

    if has_any(&["aider v"])
        || (has_any(&["aider>", "architect>", "ask>"])
            && has_any(&["tokens:", "repo-map:", "model:"]))
    {
        return Some("aider");
    }

    if has_any(&["github copilot"]) && has_any(&["shift+tab", "/help", "esc to", "ctrl+"]) {
        return Some("copilot");
    }

    if has_any(&["grok build", "cursor agent"])
        && has_any(&["ctrl+", "shift+tab", "/help", "model"])
    {
        return Some("grok");
    }

    if has_any(&["qwen code"])
        && has_any(&["type your message", "shift+tab", "ctrl+", "sandbox"])
    {
        return Some("qwen");
    }

    if has_any(&["kimi cli"])
        || (has_any(&["kimi"]) && has_any(&["ctrl+x"]) && has_any(&["shell"]))
    {
        return Some("kimi");
    }

    if has_any(&["starting session | provider:"])
        || (has_any(&["goose"])
            && has_any(&["working directory:"])
            && has_any(&["provider:"]))
    {
        return Some("goose");
    }

    if has_any(&["factory droid"]) && has_any(&["shift+tab", "ctrl+", "/help"]) {
        return Some("droid");
    }

    if has_any(&["cline cli"]) && has_any(&["ctrl+", "/help", "plan", "act"]) {
        return Some("cline");
    }

    if has_any(&["kiro cli"]) && has_any(&["ctrl+", "/help", "trust"]) {
        return Some("kiro");
    }

    None
}

/// 从正在运行的 OSC 133 命令块（`block.running()`）中提取实际执行命令的 basename（跳过前置 `KEY=VAL` 环境变量赋值）。
fn active_block_command_name(tab: &TermTab) -> Option<&str> {
    let block = tab.blocks.last()?;
    if !block.running() || block.text.is_empty() {
        return None;
    }
    extract_command_basename(&block.text)
}

/// 从单条命令行文本中提取跳过前置 `KEY=VAL` 后的首个命令 basename。
fn extract_command_basename(cmdline: &str) -> Option<&str> {
    for raw in cmdline.split_whitespace() {
        let tok = raw.trim_matches(|c| matches!(c, '\'' | '"'));
        if tok.is_empty() {
            continue;
        }
        // 跳过形如 `FOO=bar` 的前置环境变量赋值（路径本身不含 `=`）。
        if let Some((k, _)) = tok.split_once('=')
            && !k.is_empty()
            && k.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_')
        {
            continue;
        }
        let base = tok.rsplit(['/', '\\']).next().unwrap_or(tok);
        return (!base.is_empty()).then_some(base);
    }
    None
}

/// 抽取终端屏幕首 8 行 + 尾 10 行非空逻辑文本。
fn collect_screen_edge_lines(tab: &TermTab) -> Vec<&str> {
    let mut lines: Vec<&str> = Vec::with_capacity(18);
    let mut last_head_idx = None;
    for (idx, text) in tab
        .rows
        .iter()
        .enumerate()
        .map(|(idx, row)| (idx, logical_text(row).trim()))
        .filter(|(_, s)| !s.is_empty())
        .take(8)
    {
        last_head_idx = Some(idx);
        lines.push(text);
    }
    let mut tail_count = 0usize;
    for (idx, text) in tab
        .rows
        .iter()
        .enumerate()
        .rev()
        .map(|(idx, row)| (idx, logical_text(row).trim()))
        .filter(|(_, s)| !s.is_empty())
    {
        if last_head_idx.is_some_and(|head_end| idx <= head_end) {
            break;
        }
        lines.push(text);
        tail_count += 1;
        if tail_count >= 10 {
            break;
        }
    }
    lines
}

/// 当窗格处于 SSH / 容器 / `hc` 等远程或套壳环境时，抽取屏幕首尾非空行进行零分配特征识别兜底。
fn detect_agent_from_screen(tab: &TermTab) -> Option<&'static str> {
    if !is_remote_or_container_pane(tab) {
        return None;
    }
    let lines = collect_screen_edge_lines(tab);
    detect_agent_from_screen_lines(&lines)
}

/// 提取本机窗格当前正在运行的具体非通用/非远程命令名（优先 OSC 133 命令行首词，
/// 若首词为 `env`/`npx`/`sudo`/`acp-tty` 等通用包装器则回退前台进程名）。
fn concrete_local_command_name(tab: &TermTab) -> Option<&str> {
    let is_concrete = |cmd: &str| {
        let lower = cmd.to_ascii_lowercase();
        lower != "acp-tty"
            && !super::settings::prefs::is_generic_runner_bin(&lower)
            && !is_remote_or_container_process(&lower)
    };
    active_block_command_name(tab)
        .filter(|cmd| is_concrete(cmd))
        .or_else(|| {
            let p = tab.process.trim();
            (!p.is_empty() && is_concrete(p)).then_some(p)
        })
}

/// 是否允许用窗口标题关键字兜底识别 Agent：
/// 仅在远程/容器窗格，或本机无法获知具体非通用二进制名（如 `node`/`python3` 运行脚本）时允许；
/// 否则当本机已明确运行 `killi`/`vim`/`git` 等具体程序时，避免标题里的模型名或目录名造成误判。
fn allow_title_fallback(tab: &TermTab) -> bool {
    is_remote_or_container_pane(tab) || concrete_local_command_name(tab).is_none()
}

/// 当本机窗格运行了一个不在内置与已配置清单中的未知交互命令时，返回 `(命令名, 是否立即探测)`：
/// - 进入 alt-screen、开启鼠标上报或主动发出 `OSC 7501` 时 `immediate = true`；
/// - 普通行内 REPL 则 `immediate = false`（由调用方等待持续运行 ≥2 秒后再静默跑 `--help`，避免短命命令误触）。
pub(crate) fn unknown_interactive_command_candidate(
    tab: &TermTab,
    custom_agents: &[super::settings::prefs::CustomAgentConfig],
) -> Option<(String, bool)> {
    if is_idle_shell_prompt(tab) {
        return None;
    }
    let osc_app = tab
        .status
        .as_ref()
        .and_then(|s| s.app.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty());
    // 优先使用真实可执行命令名（避免 OSC 7501 `app` 携带含空格或大小写不同的展示名时导致 `--help` 探测失败）。
    let raw = concrete_local_command_name(tab).or(osc_app)?;
    let lower = raw.to_ascii_lowercase();
    if raw.len() < 2
        || raw.len() > 32
        || !raw.bytes().next().is_some_and(|b| b.is_ascii_alphanumeric())
        || !raw
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
        || crate::agent::AgentKind::from_name(&lower).is_some()
        || has_custom_agent(custom_agents, raw, raw)
        || is_common_non_agent_command(&lower)
    {
        return None;
    }
    let immediate = osc_app.is_some()
        || tab.modes.has(winc_pty::protocol::Modes::ALT_SCREEN)
        || winc_pty::input::wants_mouse(tab.modes);
    Some((raw.to_owned(), immediate))
}

/// 常见 Shell、运行时、容器/远程复用器与系统/开发工具黑名单
/// （复用 `prefs::is_generic_runner_bin` 与 `is_remote_or_container_process`，避免重复维护清单）。
fn is_common_non_agent_command(cmd: &str) -> bool {
    super::settings::prefs::is_generic_runner_bin(cmd)
        || is_remote_or_container_process(cmd)
        || matches!(
            cmd,
            "login"
                | "go"
                | "rustc"
                | "brew"
                | "apt"
                | "dnf"
                | "pacman"
                | "git"
                | "lazygit"
                | "gh"
                | "scp"
                | "sftp"
                | "rsync"
                | "vim"
                | "nvim"
                | "vi"
                | "nano"
                | "emacs"
                | "less"
                | "more"
                | "man"
                | "top"
                | "htop"
                | "btop"
                | "ls"
                | "ll"
                | "cat"
                | "bat"
                | "rg"
                | "grep"
                | "fd"
                | "find"
                | "fzf"
                | "sed"
                | "awk"
                | "jq"
                | "curl"
                | "wget"
                | "make"
                | "cmake"
                | "ninja"
                | "k9s"
                | "tail"
                | "watch"
                | "sleep"
                | "ping"
                | "tinc"
                | "tinc-pty"
                | "acp-tty"
        )
}

/// 根据前台进程名、OSC 133 运行中命令、窗口标题或远程屏幕特征轻量识别当前运行中的常见 AI Agent CLI
/// （按词边界匹配，避免 `pi`/`amp` 等短名误判）。
pub(super) fn detect_agent_name(tab: &TermTab) -> Option<&'static str> {
    if is_idle_shell_prompt(tab) {
        return None;
    }
    const AGENTS: &[&str] = &[
        "claude",
        "codex",
        "agy",
        "gemini",
        "opencode",
        "copilot",
        "grok",
        "cursor-agent",
        "qodercli",
        "qoder",
        "qwen",
        "kimi",
        "aider",
        "goose",
        "amp",
        "crush",
        "droid",
        "cline",
        "kiro-cli",
        "kiro",
        "openhands",
        "antigravity",
        "deepseek",
        "dsh",
        "pig",
        "pi",
    ];
    let match_text = |text: &str| -> Option<&'static str> {
        for &agent in AGENTS {
            if agent.contains('-') {
                if contains_ci(text, agent) {
                    return Some(agent);
                }
            } else if text
                .split(|c: char| !c.is_ascii_alphanumeric())
                .any(|tok| tok.eq_ignore_ascii_case(agent))
            {
                return Some(agent);
            }
        }
        None
    };
    if let Some(hit) = match_text(&tab.process)
        .or_else(|| active_block_command_name(tab).and_then(match_text))
    {
        return Some(hit);
    }
    if !allow_title_fallback(tab) {
        return None;
    }
    match_text(&tab.title)
        .or_else(|| {
            let trimmed = tab.title.trim_start();
            trimmed
                .strip_prefix('π')
                .filter(|rest| {
                    rest.is_empty()
                        || rest.starts_with(|c: char| c.is_whitespace() || matches!(c, '-' | '·' | ':' | '/'))
                })
                .map(|_| "pi")
        })
        .or_else(|| detect_agent_from_screen(tab))
}

/// 按用户自定义 Agent 的 `probe_binary_name()` 匹配前台进程名、OSC 133 运行中命令或窗口标题（词边界匹配，避免子串误判），
/// 命中时返回对应自定义 Agent 的展示名称（本地与 SSH 远端均生效）。
pub(super) fn detect_custom_agent_name<'a>(
    tab: &TermTab,
    custom_agents: &'a [super::settings::prefs::CustomAgentConfig],
) -> Option<&'a str> {
    if custom_agents.is_empty() || is_idle_shell_prompt(tab) {
        return None;
    }
    let active_cmd = active_block_command_name(tab);
    let match_bin = |text: &str, bin: &str| -> bool {
        if bin.contains('-') || bin.contains('.') {
            contains_ci(text, bin)
        } else {
            text.split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
                .any(|tok| tok.eq_ignore_ascii_case(bin))
        }
    };
    let allow_title = allow_title_fallback(tab);
    for custom in custom_agents {
        let Some(bin) = custom.probe_binary_name() else {
            continue;
        };
        if match_bin(&tab.process, bin)
            || active_cmd.is_some_and(|cmd| match_bin(cmd, bin))
            || (allow_title && match_bin(&tab.title, bin))
        {
            return Some(custom.name.as_str());
        }
    }
    None
}

/// 返回窗格当前运行中的 Agent 名称（优先 OSC 7501 `app`，其次进程名与窗口标题；
/// 已退出或已回到空闲 Shell 提示符时返回 `None`，避免退出 Agent 后残留旧类型）。
pub(crate) fn pane_agent_name(pane: &TermTab) -> Option<&str> {
    if is_idle_shell_prompt(pane) {
        return None;
    }
    pane.status
        .as_ref()
        .and_then(|s| s.app.as_deref())
        .filter(|s| !s.is_empty())
        .or_else(|| detect_agent_name(pane))
}

/// 返回窗格当前运行中的 Agent 名称（包含用户自定义 Agent 前台进程/标题匹配）。
pub(crate) fn pane_agent_name_with_custom<'a>(
    pane: &'a TermTab,
    custom_agents: &'a [super::settings::prefs::CustomAgentConfig],
) -> Option<&'a str> {
    pane_agent_name(pane).or_else(|| detect_custom_agent_name(pane, custom_agents))
}

/// 解析单个窗格对应的 `(Option<AgentKind>, 展示名称)`，供 Agent 面板列表与发送目标选择共用。
pub(crate) fn pane_agent_info_with_custom<'a>(
    pane: &'a TermTab,
    custom_agents: &'a [super::settings::prefs::CustomAgentConfig],
) -> Option<(Option<crate::agent::AgentKind>, &'a str)> {
    let raw = pane_agent_name_with_custom(pane, custom_agents)?;
    let kind = crate::agent::AgentKind::from_name(raw);
    let display = kind.map_or(raw, |k| k.display_name());
    Some((kind, display))
}

/// 判断 `custom_agents` 中是否已存在同名或同可执行命令的自定义 Agent（忽略大小写）。
pub(crate) fn has_custom_agent(
    custom_agents: &[super::settings::prefs::CustomAgentConfig],
    name: &str,
    command: &str,
) -> bool {
    custom_agents.iter().any(|agent| {
        agent.name.eq_ignore_ascii_case(name)
            || agent
                .probe_binary_name()
                .is_some_and(|bin| bin.eq_ignore_ascii_case(command))
    })
}

/// 返回窗格当前有效状态 `(status, inferred)`：优先原生 OSC 7501，缺失时对已识别 Agent 做轻量屏幕启发式回退。
/// 若窗格已回到空闲 Shell 提示符，则过滤残留的 `Working`/`Blocked` 状态。
pub(crate) fn effective_status(tab: &TermTab) -> Option<(ProgramStatus, bool)> {
    if let Some(status) = &tab.status {
        if is_idle_shell_prompt(tab)
            && matches!(status.state, StatusState::Working | StatusState::Blocked)
        {
            return None;
        }
        return Some((status.clone(), false));
    }
    let agent = detect_agent_name(tab)?;
    let mut is_blocked = false;
    let mut is_working = false;
    for line in tab
        .rows
        .iter()
        .rev()
        .map(|row| logical_text(row).trim())
        .filter(|s| !s.is_empty())
        .take(8)
    {
        if [
            "[y/n]",
            "(y/n)",
            "allow once",
            "allow always",
            "do you want to",
            "approve",
            "permission",
            "press enter",
            "confirm",
            "yes / no",
        ]
        .iter()
        .any(|pat| contains_ci(line, pat))
        {
            is_blocked = true;
            break;
        }
        if !is_working
            && (line.chars().any(|c| {
                matches!(
                    c,
                    '⠋' | '⠙' | '⠹' | '⠸' | '⠼' | '⠴' | '⠦' | '⠧' | '⠇' | '⠏'
                )
            }) || [
                "esc to interrupt",
                "thinking",
                "working",
                "running",
                "searching",
                "reading",
                "writing",
                "editing",
                "generating",
            ]
            .iter()
            .any(|pat| contains_ci(line, pat)))
        {
            is_working = true;
        }
    }
    let (state, kind) = if is_blocked {
        (StatusState::Blocked, Some(StatusKind::Permission))
    } else if is_working {
        (StatusState::Working, None)
    } else {
        (StatusState::Idle, None)
    };
    Some((
        ProgramStatus {
            state,
            kind,
            progress: None,
            app: Some(agent.to_owned()),
            title: None,
            msg: None,
        },
        true,
    ))
}

/// 当启发式状态为 `Blocked` 时，判断是否仅命中 `"press enter"` 而未出现 `[y/n]` 等字符选项。
pub(super) fn heuristic_press_enter_only(tab: &TermTab) -> bool {
    if tab.status.is_some() || detect_agent_name(tab).is_none() {
        return false;
    }
    let mut saw_press_enter = false;
    for line in tab
        .rows
        .iter()
        .rev()
        .map(|row| logical_text(row).trim())
        .filter(|s| !s.is_empty())
        .take(8)
    {
        if [
            "[y/n]",
            "(y/n)",
            "allow once",
            "allow always",
            "do you want to",
            "approve",
            "permission",
            "confirm",
            "yes / no",
        ]
        .iter()
        .any(|pat| contains_ci(line, pat))
        {
            return false;
        }
        if contains_ci(line, "press enter") {
            saw_press_enter = true;
        }
    }
    saw_press_enter
}

fn write_status_json(w: &mut crate::ipc::JsonWriter, status: &ProgramStatus, inferred: bool) {
    let state_str = match status.state {
        StatusState::Idle => "idle",
        StatusState::Done => "done",
        StatusState::Working => "working",
        StatusState::Error => "error",
        StatusState::Blocked => "blocked",
    };
    w.field_str("state", state_str);
    if let Some(kind) = status.kind {
        let kind_str = match kind {
            StatusKind::Permission => "permission",
            StatusKind::Question => "question",
            StatusKind::Auth => "auth",
        };
        w.field_str("kind", kind_str);
    }
    w.field_opt_display("progress", status.progress);
    w.field_opt_str("app", status.app.as_deref().filter(|s| !s.is_empty()));
    w.field_opt_str("title", status.title.as_deref().filter(|s| !s.is_empty()));
    w.field_opt_str("msg", status.msg.as_deref().filter(|s| !s.is_empty()));
    if inferred {
        w.field_bool("inferred", true);
    }
}

fn last_finished_block_id(tab: &TermTab) -> Option<u32> {
    tab.blocks
        .iter()
        .rev()
        .find(|b| b.exit.is_some())
        .map(|b| b.id)
}

fn match_status_condition(
    until: crate::ipc::WaitCondition,
    state: StatusState,
) -> Option<&'static str> {
    use crate::ipc::WaitCondition;
    match (until, state) {
        (WaitCondition::Done, StatusState::Done) => Some("done"),
        (WaitCondition::Done, StatusState::Idle) => Some("idle"),
        (WaitCondition::Done, StatusState::Blocked) => Some("blocked"),
        (WaitCondition::Done, StatusState::Error) => Some("error"),
        (WaitCondition::Blocked, StatusState::Blocked) => Some("blocked"),
        (WaitCondition::Error, StatusState::Error) => Some("error"),
        (WaitCondition::Idle, StatusState::Idle) => Some("idle"),
        (WaitCondition::Idle, StatusState::Done) => Some("done"),
        (WaitCondition::Any, StatusState::Blocked) => Some("blocked"),
        (WaitCondition::Any, StatusState::Error) => Some("error"),
        (WaitCondition::Any, StatusState::Done) => Some("done"),
        (WaitCondition::Any, StatusState::Idle) => Some("idle"),
        _ => None,
    }
}

fn wait_condition_satisfied_now(
    tab: &TermTab,
    until: crate::ipc::WaitCondition,
) -> Option<&'static str> {
    if tab.ended.is_some() {
        return Some("exited");
    }
    let (status, _) = effective_status(tab)?;
    match_status_condition(until, status.state)
}

fn wait_condition_matched_event(
    tab: &TermTab,
    until: crate::ipc::WaitCondition,
    baseline_block_id: Option<u32>,
    event: WaitEvent,
) -> Option<&'static str> {
    use crate::ipc::WaitCondition;
    match event {
        WaitEvent::Exited => Some("exited"),
        WaitEvent::Disconnected => Some("disconnected"),
        WaitEvent::Closed => None,
        WaitEvent::Blocks => {
            let block = tab.blocks.iter().rev().find(|b| b.exit.is_some())?;
            if Some(block.id) == baseline_block_id {
                return None;
            }
            let failed = block.exit != Some(0);
            match until {
                WaitCondition::Done | WaitCondition::Idle | WaitCondition::Any => {
                    Some(if failed { "command_error" } else { "command_done" })
                }
                WaitCondition::Error if failed => Some("command_error"),
                _ => None,
            }
        }
        WaitEvent::Status | WaitEvent::Frame => {
            let (status, inferred) = effective_status(tab)?;
            if matches!(event, WaitEvent::Frame) && !inferred {
                return None;
            }
            match_status_condition(until, status.state)
        }
    }
}

fn wait_response_json(tab: &TermTab, event: &str) -> String {
    let mut w = crate::ipc::JsonWriter::with_capacity(128);
    w.object(|w| {
        w.field_bool("ok", true);
        w.field_display("pane", tab.id);
        w.field_str("event", event);
        w.field_bool("ended", tab.ended.is_some());
        w.field_opt_str("agent", pane_agent_name(tab));
        if let Some((status, inferred)) = effective_status(tab) {
            w.field_object("status", |w| write_status_json(w, &status, inferred));
        }
    });
    w.into_string()
}

impl TincApp {
    fn publish_pane_watch_event(&self, pane_id: u16, event: WaitEvent) {
        let tag = self
            .tabs_state
            .pane_ui
            .pane_tags
            .get(&pane_id)
            .map(String::as_str);
        if matches!(event, WaitEvent::Closed) {
            let mut w = crate::ipc::JsonWriter::with_capacity(64);
            w.object(|w| {
                w.field_bool("ok", true);
                w.field_display("pane", pane_id);
                w.field_str("event", "closed");
                w.field_opt_str("tag", tag);
            });
            crate::ipc::publish_watch_event(pane_id, tag, &w.into_string());
            return;
        }
        let Some(tab) = self.pane_by_id(pane_id) else {
            return;
        };
        let (event_name, exit_code) = match event {
            WaitEvent::Exited => ("exited", None),
            WaitEvent::Disconnected => ("disconnected", None),
            WaitEvent::Status => ("status", None),
            WaitEvent::Blocks => match tab.blocks.last() {
                Some(b) => match b.exit {
                    Some(0) => ("command_done", Some(0)),
                    Some(code) => ("command_error", Some(code)),
                    None => ("command_start", None),
                },
                None => return,
            },
            WaitEvent::Frame | WaitEvent::Closed => return,
        };
        let mut w = crate::ipc::JsonWriter::with_capacity(160);
        w.object(|w| {
            w.field_bool("ok", true);
            w.field_display("pane", tab.id);
            w.field_str("event", event_name);
            w.field_opt_str("tag", tag);
            w.field_opt_display("exit", exit_code);
            w.field_bool("ended", tab.ended.is_some());
            w.field_opt_str("agent", pane_agent_name(tab));
            if let Some((status, inferred)) = effective_status(tab) {
                w.field_object("status", |w| write_status_json(w, &status, inferred));
            }
        });
        crate::ipc::publish_watch_event(pane_id, tag, &w.into_string());
    }

    /// 返回标签所属的外部会话环境名（如 `"SSH"`、`"Docker"`、`"Herdr"` 等，供标签背景哈希染色与工具提示共用）。
    pub(crate) fn tab_session_env_name(&self, tab: &TermTab) -> Option<&'static str> {
        pane_session_env_name(tab).or_else(|| {
            self.transport_state
                .paste_state
                .pane_ssh
                .contains_key(&tab.id)
                .then_some("SSH")
        })
    }
}

#[cfg(test)]
mod tests {
    use super::{detect_agent_from_screen_lines, is_remote_or_container_process, line_to_ansi};

    #[test]
    fn line_to_ansi_reconstructs_styles_and_wide_cells() {
        use winc_pty::protocol::{Attrs, Color, Line, Marks, Run, Style};

        let mut bold_red = Style {
            fg: Color::Indexed(1),
            bg: Color::Default,
            underline_color: Color::Default,
            attrs: Attrs::default(),
            link: 0,
        };
        bold_red.attrs.set(Attrs::BOLD, true);
        let rgb_bg = Style {
            fg: Color::Default,
            bg: Color::Rgb(10, 20, 30),
            underline_color: Color::Default,
            attrs: Attrs::default(),
            link: 0,
        };
        let line = Line {
            text: "中hi".to_owned(),
            runs: vec![
                Run { start: 0, style: bold_red },
                Run { start: 2, style: rgb_bg },
            ],
            wrapped: false,
            marks: Marks::default(),
        };
        let ansi = line_to_ansi(&line);
        assert_eq!(ansi, "\x1b[0;1;31m中\x1b[0;48;2;10;20;30mhi\x1b[0m");
    }

    #[test]
    fn detects_remote_or_container_processes() {
        for proc_name in [
            "ssh",
            "/usr/bin/ssh",
            "docker",
            "com.docker.cli",
            "podman",
            "nerdctl",
            "hc",
            "herdr-core",
            "orbstack",
            "tmux",
            "MOSH-CLIENT",
        ] {
            assert!(
                is_remote_or_container_process(proc_name),
                "expected `{proc_name}` to be treated as remote/container process"
            );
        }
        for local_proc in ["zsh", "/bin/bash", "vim", "cargo", "fish", ""] {
            assert!(
                !is_remote_or_container_process(local_proc),
                "expected `{local_proc}` not to be treated as remote/container process"
            );
        }
    }

    #[test]
    fn detects_agents_from_screen_fingerprints() {
        assert_eq!(
            detect_agent_from_screen_lines(&[
                "Claude Code v2.1.0",
                "Working on crates/tinc-app",
                "? for shortcuts",
            ]),
            Some("claude")
        );
        assert_eq!(
            detect_agent_from_screen_lines(&[
                ">_ OpenAI Codex (v0.42.0)",
                "/model to change · gpt-5",
            ]),
            Some("codex")
        );
        assert_eq!(
            detect_agent_from_screen_lines(&[
                "OpenCode v0.5.3",
                "tab to switch · ctrl+p commands",
            ]),
            Some("opencode")
        );
        assert_eq!(
            detect_agent_from_screen_lines(&[
                "Gemini CLI",
                "Type your message or @path/to/file",
            ]),
            Some("agy")
        );
        assert_eq!(
            detect_agent_from_screen_lines(&[
                "Aider v0.82.0",
                "Model: claude-3-7-sonnet",
            ]),
            Some("aider")
        );
    }

    #[test]
    fn ignores_plain_prose_mentioning_agent_names() {
        assert_eq!(
            detect_agent_from_screen_lines(&[
                "$ cat README.md",
                "Tinc supports Claude Code, OpenAI Codex? Wait no, plain docs about claude and codex.",
                "Just reading logs without any interactive chrome.",
            ]),
            None
        );
        assert_eq!(
            detect_agent_from_screen_lines(&[
                "git log -n 3",
                "feat: improve claude and codex docs",
                "fix: opencode parser",
            ]),
            None
        );
    }

    #[test]
    fn help_introspection_and_command_extraction_discover_arbitrary_agents() {
        use super::super::settings::prefs::looks_like_agent_cli_help;
        assert_eq!(
            super::extract_command_basename("DEBUG=1 /usr/local/bin/zerostack --model auto"),
            Some("zerostack")
        );
        // 任意未知 AI Agent 的 --help 输出（不依赖白名单）
        assert!(looks_like_agent_cli_help(
            "ZeroStack - AI Coding Agent\nUsage: zerostack [OPTIONS]\n  -p, --prompt <TEXT>  Run once\n  --model <NAME>  Select model\n"
        ));
        assert!(looks_like_agent_cli_help(
            "killi CLI\n  --continue  Continue last session\n  --mcp <CFG>  Attach MCP server\n"
        ));
        // 普通系统/开发工具 --help 不应误判
        assert!(!looks_like_agent_cli_help(
            "usage: git [-v | --version] [-h | --help] <command> [<args>]"
        ));
        assert!(!looks_like_agent_cli_help(
            "VIM - Vi IMproved 9.1\n  -p[N]  Open N tab pages\n  --clean  Skip vimrc"
        ));

        // 本机运行未知 Agent（如 `killi`）且标题带模型名（如 `deepseek`）时，不应被误判为 DeepSeek
        let mut tab = crate::app::terminal::TermTab::new(
            1,
            winc_pty::protocol::Size {
                cols: 80,
                rows: 24,
                width: 0,
                height: 0,
            },
        );
        tab.process = "killi".to_owned();
        tab.title = "killi · deepseek/deepseek-chat".to_owned();
        assert_eq!(super::detect_agent_name(&tab), None);
        assert_eq!(
            super::unknown_interactive_command_candidate(&tab, &[]),
            Some(("killi".to_owned(), false))
        );

        // OSC 7501 `app` 携带含空格展示名时，仍优先取真实命令名 `killi` 且标记立即探测
        tab.status = Some(winc_pty::protocol::ProgramStatus {
            state: winc_pty::protocol::StatusState::Working,
            kind: None,
            progress: None,
            app: Some("Killi Agent".to_owned()),
            title: None,
            msg: None,
        });
        assert_eq!(
            super::unknown_interactive_command_candidate(&tab, &[]),
            Some(("killi".to_owned(), true))
        );

        // 已注册自定义 Agent `killi` 后，本机运行 `vim` 编辑 `killi` 目录文件不应因标题含 `killi` 误判
        let custom = [super::super::settings::prefs::CustomAgentConfig {
            name: "Killi".to_owned(),
            command: "killi".to_owned(),
            inline_args: "-p".to_owned(),
            continue_args: "--continue".to_owned(),
        }];
        tab.status = None;
        tab.process = "vim".to_owned();
        tab.title = "vim ~/code/killi/README.md".to_owned();
        assert_eq!(super::detect_custom_agent_name(&tab, &custom), None);

        // `acp-tty` 作为桥接包装进程时，允许通过窗口标题识别底层 Agent（如 `dsh`），确保会话历史正常采集
        tab.process = "acp-tty".to_owned();
        tab.title = "dsh · Tinc".to_owned();
        assert_eq!(super::detect_agent_name(&tab), Some("dsh"));
    }
}
