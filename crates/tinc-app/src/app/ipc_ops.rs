//! 本地 IPC 窗格查询、控制、等待器及状态序列化辅助函数。

use crate::i18n::{is_en, is_zh_hant, tr};
use super::*;

fn pane_not_found_err(id: u16) -> String {
    if is_en() {
        format!("Pane {id} not found")
    } else if is_zh_hant() {
        format!("找不到窗格 {id}")
    } else {
        format!("未找到窗格 {id}")
    }
}

fn pane_locked_err(id: u16) -> String {
    if is_en() {
        format!("pane_locked: pane {id} is locked; external write rejected")
    } else if is_zh_hant() {
        format!("pane_locked: 窗格 {id} 已鎖定，拒絕外部寫入")
    } else {
        format!("pane_locked: 窗格 {id} 已锁定，拒绝外部写入")
    }
}

impl TincApp {
    fn resolve_target_pane_id(&self, pane: Option<u16>) -> Result<u16, String> {
        if let Some(id) = pane {
            if !self.ipc_has_pane(id) {
                return Err(pane_not_found_err(id));
            }
            Ok(id)
        } else if let Some(tab) = self.tabs.get(self.active) {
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
        self.tabs
            .iter()
            .any(|tab| tab.panes().any(|p| p.id == pane))
    }

    /// 按语义标签在本窗口内查找窗格编号。
    pub(crate) fn ipc_find_pane_by_tag(&self, tag: &str) -> Option<u16> {
        let needle = tag.trim();
        if needle.is_empty() {
            return None;
        }
        self.tabs
            .iter()
            .flat_map(|t| t.panes())
            .find(|p| self.pane_tags.get(&p.id).is_some_and(|t| t == needle))
            .map(|p| p.id)
    }

    /// 为指定窗格（或活动窗格）设置或清除语义标签。
    pub(crate) fn ipc_set_tag(&mut self, pane: Option<u16>, tag: &str) -> Result<u16, String> {
        let target_id = self.resolve_target_pane_id(pane)?;
        let cleaned = tag.trim();
        if cleaned.is_empty() {
            self.pane_tags.remove(&target_id);
        } else {
            self.pane_tags.insert(target_id, cleaned.to_owned());
        }
        self.invalidate_agent_panel_cache();
        self.request_redraw();
        Ok(target_id)
    }

    /// 通过 IPC 重命名指定窗格所在标签页（空字符串清除自定义名称，恢复自动标题）。
    pub(crate) fn ipc_rename_tab(&mut self, pane: Option<u16>, name: &str) -> Result<u16, String> {
        let target_id = self.resolve_target_pane_id(pane)?;
        let Some(tab_idx) = self
            .tabs
            .iter()
            .position(|t| t.panes().any(|p| p.id == target_id))
        else {
            return Err(pane_not_found_err(target_id));
        };
        let cleaned = name.trim().to_owned();
        let (mut all, at) = take_group(&mut self.tabs, tab_idx);
        for p in &mut all {
            p.name = cleaned.clone();
        }
        put_group(&mut self.tabs, tab_idx, all, at);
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
        let Some(client) = &self.client else {
            return Err(tr("终端辅助进程未连接", "Terminal helper not connected").to_owned());
        };
        client.send(&ToHelper::Clear { tab: target_id });
        self.request_redraw();
        Ok(target_id)
    }

    /// 通过 IPC 切换指定窗格（或活动窗格）的分屏最大化状态，返回 `(pane_id, zoomed)`。
    pub(crate) fn ipc_zoom_pane(&mut self, pane: Option<u16>) -> Result<(u16, bool), String> {
        let target_id = self.resolve_target_pane_id(pane)?;
        if let Some(tab_idx) = self
            .tabs
            .iter()
            .position(|t| t.panes().any(|p| p.id == target_id))
            && tab_idx != self.active
        {
            self.activate_tab(tab_idx);
        }
        self.toggle_zoom_pane_by_id(target_id);
        Ok((target_id, self.active_tab_zoomed()))
    }

    /// 序列化本窗口内所有标签与窗格的 JSON 对象列表（含 OSC 7501 状态、语义标签与启发式 Agent 识别）。
    pub(crate) fn ipc_panes_json(&self, window_key: u32, window_focused: bool) -> Vec<String> {
        use crate::ipc::json_string;
        let mut out = Vec::new();
        for (tab_idx, tab) in self.tabs.iter().enumerate() {
            let tab_active = tab_idx == self.active;
            let active_pane_id = tab.id;
            for pane in tab.split_order() {
                let is_active = tab_active && pane.id == active_pane_id;
                let cwd = String::from_utf8_lossy(&pane.cwd);
                let mut obj = format!(
                    r#"{{"window":{window_key},"tab":{tab_idx},"pane":{},"active":{},"focused":{},"title":{},"label":{},"cwd":{},"process":{},"cols":{},"rows":{},"ended":{}"#,
                    pane.id,
                    if is_active { "true" } else { "false" },
                    if window_focused && is_active { "true" } else { "false" },
                    json_string(&pane.title),
                    json_string(pane.label()),
                    json_string(&cwd),
                    json_string(&pane.process),
                    pane.size.cols,
                    pane.size.rows,
                    if pane.ended.is_some() { "true" } else { "false" },
                );
                obj.push_str(if self.locked_panes.contains(&pane.id) {
                    r#","locked":true"#
                } else {
                    r#","locked":false"#
                });
                if let Some(tag) = self.pane_tags.get(&pane.id) {
                    obj.push_str(&format!(r#","tag":{}"#, json_string(tag)));
                }
                if let Some(agent) = pane_agent_name(pane) {
                    obj.push_str(&format!(r#","agent":{}"#, json_string(agent)));
                }
                if let Some((status, inferred)) = effective_status(pane) {
                    obj.push_str(&format!(r#","status":{}"#, status_to_json(&status, inferred)));
                }
                obj.push('}');
                out.push(obj);
            }
        }
        out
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
        self.pending_spawns.push(PendingSpawn {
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
        } else if let Some(tab) = self.tabs.get(self.active) {
            (tab.id, tab.cwd.clone())
        } else {
            return Ok(self.ipc_new_tab(cwd, cmd, tag, Vec::new()));
        };
        if !self.can_split_pane(target_id) {
            return Err(max_panes_notice().to_owned());
        }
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
        let id = self.alloc_pane_id();
        self.finish_rename(true);
        self.pending_spawns.push(PendingSpawn {
            id: Some(id),
            cwd: cwd_bytes,
            split_into: Some((target_id, axis)),
            shell,
            tag: cleaned_tag,
            env: Vec::new(),
            ssh_session: None,
        });
        self.start_helper();
        self.flush_spawns();
        self.request_redraw();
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
        if self.locked_panes.contains(&target_id) {
            self.show_notice_level(
                NoticeLevel::Warning,
                if is_en() {
                    format!("Blocked external write: Pane {target_id} is locked (⇧⌘L to unlock)")
                } else if is_zh_hant() {
                    format!("已攔截外部寫入：窗格 {target_id} 已鎖定（按 ⇧⌘L 解鎖）")
                } else {
                    format!("已拦截外部写入：窗格 {target_id} 已锁定（按 ⇧⌘L 解锁）")
                },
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
            return Err(if is_en() {
                format!("Pane {target_id} process has exited")
            } else if is_zh_hant() {
                format!("窗格 {target_id} 處理程序已結束")
            } else {
                format!("窗格 {target_id} 进程已退出")
            });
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
        let Some(client) = &self.client else {
            return Err(tr("终端辅助进程未连接", "Terminal helper not connected").to_owned());
        };
        if !bytes.is_empty() {
            let mut rest = bytes.len() as u64;
            for chunk in bytes.chunks(INPUT_CHUNK) {
                rest -= chunk.len() as u64;
                client.send(&ToHelper::Input {
                    tab: target_id,
                    bytes: chunk.to_vec(),
                    rest,
                });
            }
            self.external_writes.insert(target_id, Instant::now());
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

    /// 按 OSC 133 命令块结构化抓取指定窗格最近一条命令的文本、退出码、耗时与纯文本输出。
    pub(crate) fn ipc_capture_last_command(
        &self,
        pane: Option<u16>,
        max_lines: usize,
    ) -> Result<String, String> {
        use crate::ipc::json_string;
        let target = self.resolve_target_pane(pane)?;
        let block = target
            .blocks
            .iter()
            .rev()
            .find(|b| b.exit.is_some())
            .or_else(|| target.blocks.iter().rev().find(|b| b.output.is_some()));
        let Some(block) = block else {
            let (id, fallback) = self.ipc_capture(Some(target.id), max_lines, false)?;
            return Ok(format!(
                r#"{{"ok":true,"pane":{id},"has_block":false,"text":{}}}"#,
                json_string(&fallback)
            ));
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
                lines.push(winc_pty::strip_ansi(line.trimmed()).into_owned());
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
        let exit_json = match block.exit {
            Some(code) => code.to_string(),
            None => "null".to_owned(),
        };
        let dur_json = match block.duration {
            Some(ms) => ms.to_string(),
            None => "null".to_owned(),
        };
        Ok(format!(
            r#"{{"ok":true,"pane":{},"has_block":true,"block_id":{},"command":{},"cwd":{},"exit_code":{exit_json},"duration_ms":{dur_json},"running":{},"text":{}}}"#,
            target.id,
            block.id,
            json_string(&command),
            json_string(&cwd),
            if block.running() { "true" } else { "false" },
            json_string(&lines.join("\n")),
        ))
    }

    /// 通过 IPC 切换到并聚焦指定窗格。
    pub(crate) fn ipc_focus_pane(&mut self, pane: u16) -> Result<(), String> {
        let Some(tab_idx) = self
            .tabs
            .iter()
            .position(|t| t.panes().any(|p| p.id == pane))
        else {
            return Err(pane_not_found_err(pane));
        };
        self.activate_tab(tab_idx);
        if let Some(at) = self.tabs[tab_idx]
            .split_order()
            .iter()
            .position(|p| p.id == pane)
        {
            self.focus_pane(at);
        }
        if let Some(window) = &self.window {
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
        self.ipc_waiters.push(IpcWaiter {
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
        if self.locked_panes.contains(&target_id) {
            self.show_notice_level(
                NoticeLevel::Warning,
                if is_en() {
                    format!("Blocked external write: Pane {target_id} is locked (⇧⌘L to unlock)")
                } else if is_zh_hant() {
                    format!("已攔截外部寫入：窗格 {target_id} 已鎖定（按 ⇧⌘L 解鎖）")
                } else {
                    format!("已拦截外部写入：窗格 {target_id} 已锁定（按 ⇧⌘L 解锁）")
                },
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
        self.ipc_waiters.push(IpcWaiter {
            pane: target_id,
            until,
            baseline_block_id,
            deadline: Instant::now() + Duration::from_millis(ms),
            reply,
        });
    }

    /// 当指定窗格发生状态、命令块或退出变化时，唤醒所有满足条件的等待者。
    pub(super) fn notify_ipc_waiters(&mut self, pane_id: u16, event: WaitEvent) {
        if self.ipc_waiters.is_empty() {
            return;
        }
        let mut remaining = Vec::with_capacity(self.ipc_waiters.len());
        let waiters = std::mem::take(&mut self.ipc_waiters);
        for waiter in waiters {
            if waiter.pane != pane_id {
                remaining.push(waiter);
                continue;
            }
            if matches!(event, WaitEvent::Closed) {
                let _ = waiter.reply.send(crate::ipc::json_error("pane_closed"));
                continue;
            }
            let Some(target) = self.pane_by_id(pane_id) else {
                let _ = waiter.reply.send(crate::ipc::json_error("pane_closed"));
                continue;
            };
            if let Some(reason) =
                wait_condition_matched_event(target, waiter.until, waiter.baseline_block_id, event)
            {
                let _ = waiter.reply.send(wait_response_json(target, reason));
            } else {
                remaining.push(waiter);
            }
        }
        self.ipc_waiters = remaining;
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
        return tab.blocks.last().is_some_and(|b| !b.running());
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

/// 判断进程名是否属于远程连接、容器或终端复用器（用于启用远端屏幕指纹兜底识别）。
pub(super) fn is_remote_or_container_process(process: &str) -> bool {
    let base = process.trim().rsplit('/').next().unwrap_or("");
    [
        "ssh",
        "mosh",
        "mosh-client",
        "docker",
        "podman",
        "kubectl",
        "hc",
        "herdr",
        "tmux",
        "screen",
        "vagrant",
        "limactl",
        "orb",
        "orbctl",
        "ssm-session-manager-plugin",
    ]
    .iter()
    .any(|cand| base.eq_ignore_ascii_case(cand))
}

/// 判断窗格是否运行在 SSH / 容器 / `herdr-core` 等远程或套壳环境中。
pub(super) fn is_remote_or_container_pane(tab: &TermTab) -> bool {
    tab.remote_target.is_some() || is_remote_or_container_process(&tab.process)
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

    if has_any(&["cursor agent"]) && has_any(&["ctrl+", "shift+tab", "/help", "model"]) {
        return Some("cursor-agent");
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

/// 当窗格处于 SSH / 容器 / `hc` 等远程或套壳环境时，抽取屏幕首尾非空行进行零分配特征识别兜底。
fn detect_agent_from_screen(tab: &TermTab) -> Option<&'static str> {
    if !is_remote_or_container_pane(tab) {
        return None;
    }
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
    detect_agent_from_screen_lines(&lines)
}

/// 根据前台进程名、窗口标题或远程屏幕特征轻量识别当前运行中的常见 AI Agent CLI（按词边界匹配，避免 `pi`/`amp` 等短名误判）。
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
        "cursor-agent",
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
    match_text(&tab.process)
        .or_else(|| match_text(&tab.title))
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

/// 解析单个窗格对应的 `(Option<AgentKind>, 展示名称)`，供 Agent 面板列表与发送目标选择共用。
pub(crate) fn pane_agent_info(
    pane: &TermTab,
) -> Option<(Option<crate::agent_setup::AgentKind>, &str)> {
    let raw = pane_agent_name(pane)?;
    let kind = crate::agent_setup::AgentKind::from_name(raw);
    let display = kind.map_or(raw, |k| k.display_name());
    Some((kind, display))
}

/// 解析单个窗格对应的内置 `AgentKind`（优先 OSC 7501 `app`，其次进程名与窗口标题）。
pub(crate) fn pane_agent_kind(pane: &TermTab) -> Option<crate::agent_setup::AgentKind> {
    pane_agent_info(pane).and_then(|(kind, _)| kind)
}

/// 返回标签组主/副代表 Agent 图标：单窗格直接返回 `(kind, None)`；
/// 多窗格按 `Blocked > Error > Working > Done > 焦点窗格` 排序选取，并优先选出不同种类的副图标做错位叠放提示。
pub(crate) fn tab_agent_icons(
    tab: &TermTab,
) -> (
    Option<crate::agent_setup::AgentKind>,
    Option<crate::agent_setup::AgentKind>,
) {
    if tab.pane_count() <= 1 {
        return (pane_agent_kind(tab), None);
    }
    let mut ranked: Vec<((u8, bool, usize), crate::agent_setup::AgentKind)> = tab
        .split_order()
        .into_iter()
        .enumerate()
        .filter_map(|(idx, p)| {
            let kind = pane_agent_kind(p)?;
            let rank = match effective_status(p).map(|(s, _)| s.state) {
                Some(StatusState::Blocked) => 4u8,
                Some(StatusState::Error) => 3,
                Some(StatusState::Working) => 2,
                Some(StatusState::Done) => 1,
                Some(StatusState::Idle) | None => 0,
            };
            Some(((rank, p.id == tab.id, usize::MAX - idx), kind))
        })
        .collect();
    if ranked.is_empty() {
        return (None, None);
    }
    ranked.sort_by_key(|a| std::cmp::Reverse(a.0));
    let primary = ranked[0].1;
    let secondary = ranked
        .iter()
        .skip(1)
        .find(|&&(_, k)| k != primary)
        .or_else(|| ranked.get(1))
        .map(|&(_, k)| k);
    (Some(primary), secondary)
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

fn status_to_json(status: &ProgramStatus, inferred: bool) -> String {
    use crate::ipc::json_string;
    let state_str = match status.state {
        StatusState::Idle => "idle",
        StatusState::Done => "done",
        StatusState::Working => "working",
        StatusState::Error => "error",
        StatusState::Blocked => "blocked",
    };
    let mut out = format!("{{\"state\":\"{state_str}\"");
    if let Some(kind) = status.kind {
        let kind_str = match kind {
            StatusKind::Permission => "permission",
            StatusKind::Question => "question",
            StatusKind::Auth => "auth",
        };
        out.push_str(&format!(",\"kind\":\"{kind_str}\""));
    }
    if let Some(progress) = status.progress {
        out.push_str(&format!(",\"progress\":{progress}"));
    }
    if let Some(app) = status.app.as_deref().filter(|s| !s.is_empty()) {
        out.push_str(&format!(",\"app\":{}", json_string(app)));
    }
    if let Some(title) = status.title.as_deref().filter(|s| !s.is_empty()) {
        out.push_str(&format!(",\"title\":{}", json_string(title)));
    }
    if let Some(msg) = status.msg.as_deref().filter(|s| !s.is_empty()) {
        out.push_str(&format!(",\"msg\":{}", json_string(msg)));
    }
    if inferred {
        out.push_str(",\"inferred\":true");
    }
    out.push('}');
    out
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
    let mut out = format!(
        "{{\"ok\":true,\"pane\":{},\"event\":{},\"ended\":{}",
        tab.id,
        crate::ipc::json_string(event),
        if tab.ended.is_some() { "true" } else { "false" },
    );
    if let Some(agent) = pane_agent_name(tab) {
        out.push_str(&format!(",\"agent\":{}", crate::ipc::json_string(agent)));
    }
    if let Some((status, inferred)) = effective_status(tab) {
        out.push_str(&format!(
            ",\"status\":{}",
            status_to_json(&status, inferred)
        ));
    }
    out.push('}');
    out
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
        for proc_name in ["ssh", "/usr/bin/ssh", "docker", "podman", "hc", "tmux", "MOSH-CLIENT"] {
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
}
