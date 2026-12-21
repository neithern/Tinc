//! 标签与分屏窗格生命周期、会话恢复/保存、焦点与需关注窗格跳转。

use std::collections::VecDeque;
use super::*;

/// 后台标签页错峰拉起间隔（每 80ms 拉起 1 个后台标签页的全部窗格，避免 Login Shell 惊群）。
pub(super) const DEFERRED_TAB_SPAWN_INTERVAL: Duration = Duration::from_millis(80);

/// 后台标签页延迟拉起的单窗格描述（保留 UI 结构、CWD、layout、tag、lock 完整，仅推迟 PTY/`hc` 进程启动）。
pub(crate) enum DeferredPaneSpawn {
    Local {
        pane_id: u16,
        program: Option<Vec<u8>>,
        args: Vec<Vec<u8>>,
        cwd: Vec<u8>,
        scrollback: u32,
        integration: Option<Vec<u8>>,
        output_saved: Option<String>,
        daemon_session: Option<String>,
        daemon_socket: Option<String>,
        is_active_pane: bool,
    },
    Hc {
        pane_id: u16,
        generation: u64,
        addr: String,
        cwd_str: String,
    },
}

/// 待错峰或按需拉起的单个后台标签页。
pub(crate) struct DeferredTabSpawn {
    /// 该标签页内包含的窗格 ID 列表（用于切换标签时按需精准匹配并优先拉起）。
    pub pane_ids: Vec<u16>,
    /// 该标签页需要发送给 `tinc-pty` / `hc` 的窗格启动任务。
    pub panes: Vec<DeferredPaneSpawn>,
}

/// 从延迟队列中按窗格 ID 弹出对应的后台标签页任务（供切换标签时立即优先拉起）。
pub(crate) fn pop_deferred_tab_for_pane(
    queue: &mut VecDeque<DeferredTabSpawn>,
    pane_id: u16,
) -> Option<DeferredTabSpawn> {
    let idx = queue.iter().position(|b| b.pane_ids.contains(&pane_id))?;
    queue.remove(idx)
}

/// 采集会话快照的时机与保活过滤策略。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SnapshotMode {
    /// 运行期防抖保存：保留所有存活的本地保活会话，以防崩溃/强杀丢恢复。
    Runtime,
    /// 优雅关窗或退出前保存：按 `LocalKeepAlive` 仅保留将 Detach 的保活会话，与随后 `Kill` 严格一致。
    Closing,
}

impl TincApp {
    /// 标记会话状态已变更，延迟防抖后自动写回 `state.json`（防强杀/断电丢失工作区）。
    pub(crate) fn mark_state_dirty(&mut self) {
        if self.is_settings_window || self.tabs.is_empty() {
            return;
        }
        self.state_save_due = Some(Instant::now() + STATE_SAVE_DELAY);
    }

    /// 采集当前窗口的会话快照（运行期防抖保存，保留存活 daemon 会话以防崩溃丢恢复）。
    pub(crate) fn snapshot_state(&mut self) -> Option<state::SavedWindow> {
        self.snapshot_window(SnapshotMode::Runtime)
    }

    /// 查找尚未完成错峰附加的后台标签窗格所记录的 `(daemon_session, daemon_socket)`。
    fn deferred_daemon_session(&self, pane_id: u16) -> Option<(&str, Option<&str>)> {
        for batch in &self.deferred_tab_spawns {
            for item in &batch.panes {
                if let DeferredPaneSpawn::Local {
                    pane_id: id,
                    daemon_session: Some(sid),
                    daemon_socket,
                    ..
                } = item
                    && *id == pane_id
                {
                    return Some((sid.as_str(), daemon_socket.as_deref()));
                }
            }
        }
        None
    }

    /// 采集单个窗格的持久化快照。
    fn snapshot_pane(&self, pane: &TermTab, mode: SnapshotMode) -> state::SavedPane {
        let hp = self.hc_panes.get(&pane.id);
        let hc_addr = hp.filter(|h| !h.addr.is_empty()).map(|h| h.addr.clone());
        let hc_attached = hp.is_some_and(|h| h.mode == hc::HcMode::Attached);
        let (daemon_session, daemon_socket) = if hc_addr.is_some() {
            (None, None)
        } else if let Some((sid, sock)) = self.daemon_pool.pane_sessions.get(&pane.id) {
            let keep = match mode {
                SnapshotMode::Runtime => pane.ended.is_none(),
                SnapshotMode::Closing => self.should_keep_daemon_pane_on_close(pane),
            };
            if keep {
                (Some(sid.clone()), Some(sock.clone()))
            } else {
                (None, None)
            }
        } else if let Some((sid, sock)) = self.deferred_daemon_session(pane.id) {
            // 后台延迟标签页尚未附加回本窗口，退出时若未关闭保活则原样保留其会话指针避免丢失。
            let keep = match mode {
                SnapshotMode::Runtime => true,
                SnapshotMode::Closing => {
                    self.hc_config.local_keep_alive != hc::LocalKeepAlive::Off
                }
            };
            if keep {
                (Some(sid.to_owned()), sock.map(str::to_owned))
            } else {
                (None, None)
            }
        } else {
            (None, None)
        };
        state::SavedPane {
            cwd: String::from_utf8_lossy(&pane.cwd).into_owned(),
            share: pane.share,
            hc: hc_addr,
            hc_attached,
            daemon_session,
            daemon_socket,
            output: pane.output.clone(),
            locked: self.locked_panes.contains(&pane.id),
            tag: self.pane_tags.get(&pane.id).cloned(),
        }
    }

    /// 采集单个标签页（含分屏树与全部窗格）的持久化快照。
    fn snapshot_tab(&self, tab_idx: usize, tab: &TermTab, mode: SnapshotMode) -> state::SavedTab {
        let ordered = tab.split_order();
        let pane_ids: Vec<u16> = ordered.iter().map(|p| p.id).collect();
        let panes = ordered
            .into_iter()
            .map(|p| self.snapshot_pane(p, mode))
            .collect();
        let (layout, pinned, broadcast, zoomed) = self
            .split_layouts
            .get(tab_idx)
            .map(|l| {
                let zoomed = l
                    .zoomed
                    .and_then(|zid| pane_ids.iter().position(|&id| id == zid));
                (l.root.to_saved(&pane_ids), l.pinned, l.broadcast, zoomed)
            })
            .unwrap_or((None, false, false, None));
        state::SavedTab {
            name: tab.name.clone(),
            panes,
            pane_at: tab.pane_at(),
            layout,
            pinned,
            broadcast,
            zoomed,
        }
    }

    /// 采集当前窗口（含全部标签页与窗格）的持久化快照。
    pub(crate) fn snapshot_window(&mut self, mode: SnapshotMode) -> Option<state::SavedWindow> {
        self.state_save_due = None;
        if self.is_settings_window {
            return None;
        }
        // 先排空待处理的 `SessionCreated`，确保刚启动的保活窗格在快照与清理阶段一致可见。
        self.drain_daemon_ctrl_events();
        // 下拉终端位置由屏幕与停靠设置决定，不记录窗口框架。
        let window = if self.is_quick_terminal {
            None
        } else {
            self.window_frame_now()
        };
        // 窗口尚在等待首轮 `Hello` 恢复标签时，沿用未消费的 `restore_state`，避免中途退出清空标签。
        if self.tabs.is_empty()
            && let Some(mut pending) = self.restore_state.as_deref().cloned()
            && !pending.tabs.is_empty()
        {
            if window.is_some() {
                pending.window = window;
            }
            return Some(pending);
        }
        let saved_tabs: Vec<state::SavedTab> = self
            .tabs
            .iter()
            .enumerate()
            .map(|(ti, tab)| self.snapshot_tab(ti, tab, mode))
            .collect();
        let agent_sidebar_width = ((self.agent_panel.width - agent_panel::DEFAULT_SIDEBAR_WIDTH).abs() > 0.5)
            .then_some(self.agent_panel.width);
        Some(state::SavedWindow {
            window,
            active: self.active.min(saved_tabs.len().saturating_sub(1)),
            agent_sidebar_open: self.agent_panel.open,
            agent_sidebar_width,
            tabs: saved_tabs,
        })
    }

    /// 通知外壳汇总所有窗口状态并写回 `state.json`。
    pub fn save_state(&mut self) {
        self.state_save_due = None;
        if self.is_settings_window {
            return;
        }
        (self.save_state_cb)();
    }

    /// 判断第 `index` 个标签是否已固定。
    pub(crate) fn is_tab_pinned(&self, index: usize) -> bool {
        self.split_layouts.get(index).is_some_and(|l| l.pinned)
    }

    /// 返回当前窗口已固定的标签数量（均位于标签栏最左侧）。
    pub(crate) fn pinned_tab_count(&self) -> usize {
        self.split_layouts.iter().filter(|l| l.pinned).count()
    }

    /// 固定或取消固定第 `index` 个标签，并自动归位到固定区/普通区边界（对齐 Winc `03f03ec2`）。
    pub(crate) fn toggle_pin_tab(&mut self, index: usize) {
        if index >= self.tabs.len() || index >= self.split_layouts.len() {
            return;
        }
        let was_pinned = self.split_layouts[index].pinned;
        if !was_pinned {
            let dest = self.pinned_tab_count();
            self.split_layouts[index].pinned = true;
            if dest < index {
                let tab = self.tabs.remove(index);
                self.tabs.insert(dest, tab);
                let layout = self.split_layouts.remove(index);
                self.split_layouts.insert(dest, layout);
                if self.active == index {
                    self.active = dest;
                } else if self.active >= dest && self.active < index {
                    self.active += 1;
                }
            }
        } else {
            let dest = self.pinned_tab_count().saturating_sub(1);
            self.split_layouts[index].pinned = false;
            if index < dest {
                let tab = self.tabs.remove(index);
                self.tabs.insert(dest, tab);
                let layout = self.split_layouts.remove(index);
                self.split_layouts.insert(dest, layout);
                if self.active == index {
                    self.active = dest;
                } else if self.active > index && self.active <= dest {
                    self.active -= 1;
                }
            }
        }
        self.invalidate_agent_panel_cache();
        self.mark_state_dirty();
        self.request_redraw();
    }

    /// 关闭除 `keep_index` 与已固定标签外的所有其他标签。
    pub(crate) fn close_other_tabs(&mut self, keep_index: usize) {
        let busy: Vec<String> = if self.crashed {
            Vec::new()
        } else {
            self.tabs
                .iter()
                .enumerate()
                .filter(|&(i, _)| i != keep_index && !self.is_tab_pinned(i))
                .flat_map(|(_, tab)| tab.panes())
                .filter(|p| {
                    !self
                        .hc_panes
                        .get(&p.id)
                        .is_some_and(|hp| hp.mode == hc::HcMode::Attached)
                })
                .filter_map(|p| self.busy_pane_confirm_title(p))
                .collect()
        };
        let mut ids = Vec::new();
        for (i, tab) in self.tabs.iter().enumerate() {
            if i == keep_index || self.is_tab_pinned(i) {
                continue;
            }
            ids.extend(tab.panes().map(|p| p.id));
        }
        if ids.is_empty() {
            return;
        }
        if !busy.is_empty() && self.config.terminal_confirm_close != Some(false) {
            let title = t!("terminal-close-confirm", name = busy.join(", "));
            self.open_confirm(
                title,
                t!("terminal-close-confirm-detail").to_owned(),
                t!("common-close").to_owned(),
                true,
                ConfirmAction::ClosePanes(ids),
            );
            return;
        }
        for id in ids {
            self.close_pane_by_id(id);
        }
    }


    pub(super) fn is_pane_in_active_tab(&self, id: u16) -> bool {
        self.tabs
            .get(self.active)
            .is_some_and(|t| t.panes().any(|p| p.id == id))
    }


    /// 分配一个不与 `0`（布局哨兵）、现存窗格或待启动窗格碰撞的新窗格 ID。
    pub(super) fn alloc_pane_id(&mut self) -> u16 {
        for _ in 0..u16::MAX {
            self.next_id = self.next_id.wrapping_add(1);
            let cand = self.next_id;
            if cand != 0
                && self.pane_by_id(cand).is_none()
                && !self.pending_spawns.iter().any(|p| p.id == Some(cand))
            {
                return cand;
            }
        }
        self.next_id = self.next_id.wrapping_add(1).max(1);
        self.next_id
    }

    fn cleanup_pane_metadata(&mut self, id: u16) {
        if self.rect_select == Some(id) {
            self.rect_select = None;
        }
        self.pane_ssh.remove(&id);
        self.pane_tags.remove(&id);
        self.pane_shell_titles.remove(&id);
        self.pane_command_titles.remove(&id);
        self.locked_panes.remove(&id);
        self.external_writes.remove(&id);
        self.bell_flashes.remove(&id);
        self.requests.retain(|_, &mut (tab_id, _)| tab_id != id);
        self.notify_ipc_waiters(id, WaitEvent::Closed);
        if self.find.as_ref().is_some_and(|f| f.tab == id) {
            self.close_find();
        }
        if self.rename.as_deref().is_some_and(|(tid, _)| *tid == id) {
            self.rename = None;
            self.settle_focus();
        }
    }

    /// 重新启动当前已退出或断开的终端窗格（或重启已退出的辅助进程）。
    pub fn restart_active_tab(&mut self) {
        if self.crashed {
            let cwd = self
                .tabs
                .get(self.active)
                .map(|t| t.cwd.clone())
                .unwrap_or_default();
            if !self.is_quick_terminal
                && let Some(snapshot) = self.snapshot_state()
                && !snapshot.tabs.is_empty()
            {
                self.restore_state = Some(Box::new(snapshot));
            }
            let old_ids: Vec<u16> = self.tabs.iter().flat_map(|t| t.panes()).map(|p| p.id).collect();
            for old_id in old_ids {
                self.cleanup_pane_metadata(old_id);
            }
            self.clear_all_inline_agents();
            self.hc_panes.clear();
            self.tabs.clear();
            self.split_layouts.clear();
            self.deferred_tab_spawns.clear();
            self.deferred_tab_spawn_at = None;
            self.active = 0;
            if self.restore_state.is_none() {
                self.pending_spawns.push(PendingSpawn {
                    id: None,
                    cwd,
                    split_into: None,
                    shell: None,
                    tag: None,
                    env: Vec::new(),
                    ssh_session: None,
                });
            }
            self.invalidate_agent_panel_cache();
            self.start_helper();
            self.flush_spawns();
            self.request_redraw();
            return;
        }
        let Some(tab) = self.tabs.get(self.active) else {
            return;
        };
        if tab.ended.is_none() {
            return;
        }
        let old_id = tab.id;
        let had_output = tab.output.is_some();
        let cwd = tab.cwd.clone();
        let name = tab.name.clone();
        let saved_shell = tab.shell.clone();
        let size = tab.size;
        let scrollback = self.config.terminal_scrollback.unwrap_or(SCROLLBACK);
        let integration = integration_dir(&self.config);
        let explicit = saved_shell.as_deref().and_then(terminal::command_words);
        let (program, args) = self.spawn_shell(explicit);
        let new_id = self.alloc_pane_id();
        let env = local_env(&self.config, self.window_key, new_id);
        let output = self.start_pane_output(None);
        let (output_name, record) = match output {
            Some(out) => (Some(out.name), Some(out.record)),
            None => (None, None),
        };
        let mut fresh = TermTab::new(new_id, size);
        fresh.cwd = cwd.clone();
        fresh.name = name;
        fresh.shell = saved_shell;
        fresh.output = output_name;
        let (mut all, at) = take_group(&mut self.tabs, self.active);
        if let Some(slot) = all.get_mut(at) {
            fresh.share = slot.share;
            *slot = fresh;
        }
        put_group(&mut self.tabs, self.active, all, at);
        if let Some(layout) = self.split_layouts.get_mut(self.active) {
            layout.replace_pane(old_id, new_id);
        }
        // 先在目标传输通道拉起新窗格（传输已释放时自动重建，并避免把存活 daemon 先断开再冷拉），
        // 再回收旧窗格传输，确保 `old_id` 已离开 `self.tabs` 不会与迟到的 `SessionCreated` 竞态。
        let spawn_msg = ToHelper::Spawn {
            tab: new_id,
            program,
            args,
            login: !cfg!(windows),
            cwd,
            env,
            scrollback,
            size,
            integration,
            banner: Vec::new(),
            replay: Vec::new(),
            record,
        };
        self.spawn_local_on_routed_transport(new_id, &spawn_msg);
        self.kill_or_close_pane_transport(old_id, had_output);
        if let Some(tag) = self.pane_tags.remove(&old_id) {
            self.pane_tags.insert(new_id, tag);
        }
        if self.locked_panes.remove(&old_id) {
            self.locked_panes.insert(new_id);
        }
        self.hc_panes.remove(&old_id);
        self.discard_inline_agent_for_pane(old_id);
        self.cleanup_pane_metadata(old_id);
        self.invalidate_agent_panel_cache();
        self.sync_terminal_sizes();
        self.mark_state_dirty();
        self.request_redraw();
    }

    /// 返回当前活动标签（当前焦点窗格）的工作目录；无活动标签或未上报时返回空（由启动逻辑回退默认目录）。
    pub(crate) fn active_cwd(&self) -> Vec<u8> {
        self.tabs
            .get(self.active)
            .map(|t| t.cwd.clone())
            .unwrap_or_default()
    }

    /// 新建一个终端标签。
    pub fn new_tab(&mut self, cwd: Vec<u8>) {
        self.new_tab_with_shell(cwd, None);
    }

    /// 重新打开最近关闭的标签页（`⇧⌘T`，沿用原工作目录）。
    pub(crate) fn reopen_closed_tab(&mut self) {
        if let Some(cwd) = self.closed_tabs.pop() {
            self.new_tab(cwd);
        }
    }

    /// 复制第 `index` 个标签页的工作目录并在其右侧新建标签页。
    pub(crate) fn duplicate_tab(&mut self, index: usize) {
        let Some(cwd) = self.tabs.get(index).map(|t| t.cwd.clone()) else {
            return;
        };
        let pinned_count = self.pinned_tab_count();
        let before = self.tabs.len();
        self.new_tab(cwd);
        if self.tabs.len() <= before {
            return;
        }
        let created = self.tabs.len() - 1;
        let dest = (index + 1).max(pinned_count).min(created);
        if created > dest {
            let tab = self.tabs.remove(created);
            let layout = self.split_layouts.remove(created);
            self.tabs.insert(dest, tab);
            self.split_layouts.insert(dest, layout);
            self.active = dest;
            self.invalidate_agent_panel_cache();
            self.mark_state_dirty();
            self.request_redraw();
        }
    }

    /// 将第 `tab_idx` 个标签内的指定分屏窗格拆出为独立标签页（`⌃⇧⌘D`）。
    pub(crate) fn detach_pane_to_tab(&mut self, tab_idx: usize, pane_id: u16) {
        let Some(tab) = self.tabs.get(tab_idx) else {
            return;
        };
        if tab.pane_count() <= 1 || !tab.panes().any(|p| p.id == pane_id) {
            return;
        }
        let (mut all, at) = take_group(&mut self.tabs, tab_idx);
        let Some(pos) = all.iter().position(|p| p.id == pane_id) else {
            put_group(&mut self.tabs, tab_idx, all, at);
            return;
        };
        let mut detached = all.remove(pos);
        detached.share = 1.0;
        let new_at = if at == pos {
            pos.min(all.len().saturating_sub(1))
        } else if pos < at {
            at - 1
        } else {
            at
        };
        put_group(&mut self.tabs, tab_idx, all, new_at);
        if let Some(layout) = self.split_layouts.get_mut(tab_idx) {
            layout.remove_pane(pane_id);
        }
        let insert_idx = (tab_idx + 1).max(self.pinned_tab_count()).min(self.tabs.len());
        self.tabs.insert(insert_idx, detached);
        self.split_layouts
            .insert(insert_idx, TabLayout::single(pane_id));
        self.active = insert_idx;
        if self.focus == Focus::Find && self.find_bar_rect().is_none() {
            self.set_focus(Focus::Terminal);
        }
        self.invalidate_agent_panel_cache();
        self.sync_terminal_sizes();
        self.mark_state_dirty();
        self.request_redraw();
    }

    /// 使用指定 Shell 新建一个终端标签。
    pub fn new_tab_with_shell(&mut self, cwd: Vec<u8>, shell: Option<(String, Vec<String>)>) {
        self.finish_rename(true);
        self.stash_inline_agent_for_switch();
        if self.agent_panel.pending_payload.is_some() {
            self.cancel_agent_pick();
        } else if self.focus == Focus::AgentPanel {
            self.set_focus(Focus::Terminal);
        }
        self.pending_spawns.push(PendingSpawn {
            id: None,
            cwd,
            split_into: None,
            shell,
            tag: None,
            env: Vec::new(),
            ssh_session: None,
        });
        self.start_helper();
        self.flush_spawns();
        self.request_redraw();
    }

    /// 在新标签中启动 SSH 会话并注入 `OpenSSH` `ControlMaster` 复用参数，供后续拖入/粘贴文件免密上传。
    pub(super) fn new_tab_with_ssh(&mut self, base_args: Vec<String>, display_host: String) {
        let (launch_args, control_path) = paste::ssh_args_with_control(&base_args);
        let session = paste::SshSession {
            ssh_args: base_args,
            display_host,
            control_path,
        };
        self.finish_rename(true);
        if self.agent_panel.pending_payload.is_some() {
            self.cancel_agent_pick();
        } else if self.focus == Focus::AgentPanel {
            self.set_focus(Focus::Terminal);
        }
        self.pending_spawns.push(PendingSpawn {
            id: None,
            cwd: Vec::new(),
            split_into: None,
            shell: Some(("ssh".to_owned(), launch_args)),
            tag: None,
            env: Vec::new(),
            ssh_session: Some(session),
        });
        self.start_helper();
        self.flush_spawns();
        self.request_redraw();
    }

    /// 打开系统转交的目录、脚本或 `ssh://` 链接（访达「打开方式」、拖到程序坞或「在 Tinc 中打开」服务）。
    ///
    /// - 目录：在该目录打开新终端标签；
    /// - 可执行文件或脚本：在其所在目录直接运行（不可执行文件则在其所在目录打开默认 Shell）；
    /// - `ssh://` 链接：解析主机、用户名与端口后在新标签启动 `ssh` 会话。
    pub fn open_targets(&mut self, targets: &[OpenTarget]) {
        for target in targets {
            match target {
                OpenTarget::Path(path) => {
                    if path.is_dir() {
                        self.new_tab(os_bytes(path.as_os_str()));
                        continue;
                    }
                    if path.is_file() {
                        let cwd = path
                            .parent()
                            .map(|dir| os_bytes(dir.as_os_str()))
                            .unwrap_or_default();
                        let is_exec = {
                            #[cfg(unix)]
                            {
                                use std::os::unix::fs::PermissionsExt;
                                path.metadata()
                                    .is_ok_and(|m| m.permissions().mode() & 0o111 != 0)
                            }
                            #[cfg(not(unix))]
                            {
                                false
                            }
                        };
                        if is_exec {
                            self.new_tab_with_shell(
                                cwd,
                                Some((path.to_string_lossy().into_owned(), Vec::new())),
                            );
                        } else {
                            self.new_tab(cwd);
                        }
                    }
                }
                OpenTarget::SshUrl(url) => {
                    if let Some(spec) = parse_ssh_url_spec(url) {
                        if self.use_hc_backend() {
                            self.open_hc_ssh_url(spec);
                        } else {
                            self.new_tab_with_ssh(spec.ssh_args, spec.host_name);
                        }
                    }
                }
            }
        }
        if let Some(window) = &self.window {
            window.focus_window();
        }
    }

    /// 拆分当前标签（左右分屏，`⌘D`）。
    pub fn split_active_tab(&mut self) {
        self.split_active_tab_axis(SplitAxis::Horizontal);
    }

    /// 拆分当前标签（上下分屏，`⇧⌘D`）。
    pub fn split_active_tab_down(&mut self) {
        self.split_active_tab_axis(SplitAxis::Vertical);
    }

    fn split_active_tab_axis(&mut self, axis: SplitAxis) {
        self.finish_rename(true);
        self.stash_inline_agent_for_switch();
        let Some(id) = self.tabs.get(self.active).map(|t| t.id) else {
            self.new_tab(Vec::new());
            return;
        };
        self.split_pane_axis(id, axis);
    }

    /// 查找包含指定窗格 ID 的标签下标。
    fn tab_index_for_pane(&self, pane_id: u16) -> Option<usize> {
        self.tabs
            .iter()
            .position(|t| t.panes().any(|pane| pane.id == pane_id))
    }

    /// 返回指定窗格当前能否向右 / 向下拆分 `(can_split_right, can_split_down)`（供浮动工具栏与右键菜单共用）。
    pub(crate) fn split_pane_availability(&self, pane_id: u16) -> (bool, bool) {
        (
            self.check_split_pane_axis(pane_id, SplitAxis::Horizontal).is_ok(),
            self.check_split_pane_axis(pane_id, SplitAxis::Vertical).is_ok(),
        )
    }

    /// 校验包含 `pane_id` 的标签能否沿 `axis` 继续拆分（总数上限 25 且拆后满足最小可用宽高）。
    pub(crate) fn check_split_pane_axis(
        &self,
        pane_id: u16,
        axis: SplitAxis,
    ) -> Result<(), SplitLimit> {
        let Some(tab_idx) = self.tab_index_for_pane(pane_id) else {
            return Err(SplitLimit::Panes);
        };
        let tab = &self.tabs[tab_idx];
        let body = self.body_rect();
        if self.pending_spawns.is_empty() {
            if tab.pane_count() >= MAX_PANES_PER_TAB {
                return Err(SplitLimit::Panes);
            }
            return self
                .split_layouts
                .get(tab_idx)
                .map_or(Ok(()), |layout| layout.check_split_axis_in(body, pane_id, axis));
        }
        let pending_splits: Vec<(u16, SplitAxis, Option<u16>)> = self
            .pending_spawns
            .iter()
            .filter_map(|req| req.split_into.map(|(p, a)| (p, a, req.id)))
            .filter(|&(parent_id, _, _)| tab.panes().any(|pane| pane.id == parent_id))
            .collect();
        if tab.pane_count() + pending_splits.len() >= MAX_PANES_PER_TAB {
            return Err(SplitLimit::Panes);
        }
        let Some(layout) = self.split_layouts.get(tab_idx) else {
            return Ok(());
        };
        if pending_splits.is_empty() {
            layout.check_split_axis_in(body, pane_id, axis)
        } else {
            let mut root = layout.root.clone();
            for (idx, &(parent_id, pending_axis, req_id)) in pending_splits.iter().enumerate() {
                let new_id = req_id.unwrap_or_else(|| u16::MAX.saturating_sub(idx as u16));
                let _ = root.split_pane_balanced(parent_id, new_id, pending_axis);
            }
            root.check_split_axis_in(body, pane_id, axis)
        }
    }

    /// 统一校验并入队一次窗格拆分请求（供快捷键、浮动工具栏与 IPC/MCP 共用），返回分配或预留的窗格 ID。
    pub(super) fn enqueue_pane_split(
        &mut self,
        pane_id: u16,
        axis: SplitAxis,
        prealloc_id: bool,
        cwd: Vec<u8>,
        shell: Option<(String, Vec<String>)>,
        tag: Option<String>,
    ) -> Result<Option<u16>, SplitLimit> {
        self.check_split_pane_axis(pane_id, axis)?;
        let id = prealloc_id.then(|| self.alloc_pane_id());
        self.finish_rename(true);
        self.pending_spawns.push(PendingSpawn {
            id,
            cwd,
            split_into: Some((pane_id, axis)),
            shell,
            tag,
            env: Vec::new(),
            ssh_session: None,
        });
        self.start_helper();
        self.flush_spawns();
        self.request_redraw();
        Ok(id)
    }

    /// 沿指定方向拆分指定窗格（供窗格右上角浮动工具栏与快捷键共用）。
    pub(super) fn split_pane_axis(&mut self, pane_id: u16, axis: SplitAxis) {
        if self.agent_panel.pending_payload.is_some() {
            self.cancel_agent_pick();
        } else if self.focus == Focus::AgentPanel {
            self.set_focus(Focus::Terminal);
        }
        let Some(cwd) = self.pane_by_id(pane_id).map(|p| p.cwd.clone()) else {
            return;
        };
        if let Err(limit) = self.enqueue_pane_split(pane_id, axis, false, cwd, None, None) {
            self.show_notice_level(NoticeLevel::Info, limit.notice().to_owned());
        }
    }

    /// 临时最大化当前活动窗格，或从最大化状态还原分屏布局（`⇧⌘↩`）。
    pub fn toggle_zoom_pane(&mut self) {
        let Some(active_id) = self.tabs.get(self.active).map(|t| t.id) else {
            return;
        };
        self.toggle_zoom_pane_by_id(active_id);
    }

    /// 临时最大化指定窗格，或从最大化状态还原分屏布局。
    pub(super) fn toggle_zoom_pane_by_id(&mut self, pane_id: u16) {
        let Some(tab) = self.tabs.get(self.active) else {
            return;
        };
        if tab.pane_count() < 2 {
            return;
        }
        if let Some(pos) = tab.split_order().iter().position(|p| p.id == pane_id)
            && pos != tab.pane_at()
        {
            self.focus_pane(pos);
        }
        let Some(layout) = self.split_layouts.get_mut(self.active) else {
            return;
        };
        if layout.zoomed == Some(pane_id) {
            layout.zoomed = None;
        } else {
            layout.zoomed = Some(pane_id);
        }
        if self.focus == Focus::Find && self.find_bar_rect().is_none() {
            self.set_focus(Focus::Terminal);
        }
        self.sync_terminal_sizes();
        self.request_redraw();
    }

    /// 均分当前标签内的所有分屏比例（`⌥⌘=`）。
    pub fn equalize_splits(&mut self) {
        let Some(tab) = self.tabs.get(self.active) else {
            return;
        };
        if tab.pane_count() < 2 {
            return;
        }
        let Some(layout) = self.split_layouts.get_mut(self.active) else {
            return;
        };
        layout.equalize();
        self.sync_terminal_sizes();
        self.mark_state_dirty();
        self.request_redraw();
    }

    /// 将当前聚焦窗格与分屏序列中的下一个窗格互换位置（`⌥⌘O`）。
    pub fn swap_pane_next(&mut self) {
        let Some(tab) = self.tabs.get(self.active) else {
            return;
        };
        let order: Vec<u16> = tab.split_order().into_iter().map(|p| p.id).collect();
        if order.len() < 2 {
            return;
        }
        let active_id = tab.id;
        let Some(pos) = order.iter().position(|&id| id == active_id) else {
            return;
        };
        let next_id = order[(pos + 1) % order.len()];
        let Some(layout) = self.split_layouts.get_mut(self.active) else {
            return;
        };
        if layout.swap_panes(active_id, next_id) {
            self.sync_terminal_sizes();
            self.mark_state_dirty();
            self.request_redraw();
        }
    }

    /// 键盘微调当前聚焦窗格沿指定轴的分屏比例（`⌃⌥⌘←/→/↑/↓`）。
    pub(crate) fn resize_active_pane(&mut self, axis: layout::SplitAxis, delta: f32) {
        let Some(tab) = self.tabs.get(self.active) else {
            return;
        };
        if tab.pane_count() < 2 {
            return;
        }
        let active_id = tab.id;
        let Some(layout) = self.split_layouts.get_mut(self.active) else {
            return;
        };
        if layout.resize_pane(active_id, axis, delta) {
            self.sync_terminal_sizes();
            self.mark_state_dirty();
            self.request_redraw();
        }
    }

    /// 按屏幕几何方向（`⌥⌘←/→/↑/↓`）在当前标签的拆分窗格间移动焦点。
    pub(crate) fn focus_pane_dir(&mut self, dir: PaneDir) {
        let Some(tab) = self.tabs.get(self.active) else {
            return;
        };
        if tab.pane_count() < 2 {
            return;
        }
        let pane_order: Vec<u16> = tab.split_order().into_iter().map(|p| p.id).collect();
        let current_id = tab.id;
        let body = self.body_rect();
        let next = self
            .split_layouts
            .get(self.active)
            .and_then(|l| l.neighbor_in_dir(body, &pane_order, current_id, dir));
        if let Some(at) = next {
            self.focus_pane(at);
        }
    }

    /// 判断当前活动标签是否正处于单窗格放大状态。
    pub(crate) fn active_tab_zoomed(&self) -> bool {
        let Some(tab) = self.tabs.get(self.active) else {
            return false;
        };
        self.split_layouts
            .get(self.active)
            .is_some_and(|layout| layout.is_zoomed(tab.pane_count()))
    }

    /// 切换当前活动标签的广播输入状态（`⌥⌘I`，至少 2 个窗格时可用）。
    pub fn toggle_broadcast_input(&mut self) {
        let Some(tab) = self.tabs.get(self.active) else {
            return;
        };
        if tab.pane_count() < 2 {
            return;
        }
        if let Some(layout) = self.split_layouts.get_mut(self.active) {
            layout.broadcast = !layout.broadcast;
            self.request_redraw();
        }
    }

    /// 若当前活动标签正开启广播输入，返回参与广播的窗格总数。
    pub(crate) fn active_tab_broadcast(&self) -> Option<usize> {
        let tab = self.tabs.get(self.active)?;
        let total = tab.pane_count();
        let layout = self.split_layouts.get(self.active)?;
        (total > 1 && layout.broadcast).then_some(total)
    }

    /// 判断指定窗格是否处于锁定保护状态（拒绝外部 IPC 写入）。
    pub(crate) fn is_pane_locked(&self, id: u16) -> bool {
        self.locked_panes.contains(&id)
    }

    /// 判断当前活动窗格是否已锁定。
    pub(crate) fn active_pane_locked(&self) -> bool {
        self.tabs
            .get(self.active)
            .is_some_and(|t| self.locked_panes.contains(&t.id))
    }

    /// 切换指定窗格的锁定保护状态。
    pub(crate) fn toggle_lock_pane(&mut self, id: u16) {
        if !self.locked_panes.remove(&id) {
            self.locked_panes.insert(id);
        }
        self.invalidate_agent_panel_cache();
        self.request_redraw();
    }

    /// 切换当前活动窗格的锁定保护状态（`⇧⌘L`）。
    pub(crate) fn toggle_lock_active_pane(&mut self) {
        if let Some(id) = self.tabs.get(self.active).map(|t| t.id) {
            self.toggle_lock_pane(id);
        }
    }

    /// 计算指定窗格临时高亮的线性淡出透明度（0.0–1.0）。
    fn flash_alpha(map: &std::collections::HashMap<u16, Instant>, id: u16, duration: std::time::Duration) -> f32 {
        let Some(at) = map.get(&id) else {
            return 0.0;
        };
        let elapsed = at.elapsed();
        if elapsed >= duration {
            return 0.0;
        }
        (1.0 - elapsed.as_secs_f32() / duration.as_secs_f32()).clamp(0.0, 1.0)
    }

    /// 返回指定窗格外部写入高亮的当前不透明度（0.0–1.0）。
    pub(crate) fn external_write_alpha(&self, id: u16) -> f32 {
        Self::flash_alpha(&self.external_writes, id, EXTERNAL_WRITE_FLASH)
    }

    /// 返回指定窗格终端响铃视觉闪烁的当前不透明度（0.0–1.0）。
    pub(crate) fn bell_flash_alpha(&self, id: u16) -> f32 {
        Self::flash_alpha(&self.bell_flashes, id, BELL_FLASH)
    }


    /// 返回正在运行的窗格用于关闭确认提示的统一标题（复用 `resolve_agent_pane_heading`）。
    pub(super) fn busy_pane_confirm_title(&self, pane: &TermTab) -> Option<String> {
        let proc_name = pane.busy()?;
        let agent = self
            .pane_agent_snapshot(pane.id)
            .and_then(|s| s.agent_name.as_deref())
            .or_else(|| ipc_ops::pane_agent_info(pane).map(|(_, name)| name));
        Some(agent_panel::resolve_agent_pane_heading(agent, &pane.title, proc_name).to_owned())
    }

    /// 请求关闭当前窗口；若仍有程序在运行且启用了关闭前确认，则弹出窗口内确认浮层。
    pub fn request_close_window(&mut self) {
        if self.is_settings_window {
            self.flush_pending_config_saves();
            self.should_close = true;
            return;
        }
        if self.is_quick_terminal {
            #[cfg(target_os = "macos")]
            if let Some(window) = &self.window {
                crate::macos::hide_quick_window(
                    window,
                    false,
                    self.prefs.quick_terminal_position,
                    self.prefs.quick_terminal_animate,
                );
            }
            return;
        }
        // `herdr-core` 与内置 `pty-daemon` 托管的窗格在关闭窗口时仅断开附加，进程会在后台继续保活，
        // 因此仅非保活的本地前台进程会因关窗被终止并需要确认。
        let (local_busy, kept_busy) = if self.crashed {
            (Vec::new(), 0)
        } else {
            split_busy_panes(self.tabs.iter().flat_map(|t| t.panes()).map(|p| {
                let kept_by_daemon = self.daemon_pool.pane_sessions.contains_key(&p.id)
                    && self.should_keep_daemon_pane_on_close(p);
                (
                    self.hc_panes.contains_key(&p.id) || kept_by_daemon,
                    self.busy_pane_confirm_title(p),
                )
            }))
        };
        if !local_busy.is_empty() && self.config.terminal_confirm_close != Some(false) {
            let title = if local_busy.len() == 1 {
                t!("terminal-close-window-confirm-one", name = local_busy[0])
            } else {
                t!("terminal-close-window-confirm-many", count = local_busy.len())
            };
            let mut detail = t!("terminal-close-window-confirm-detail").to_owned();
            if kept_busy > 0 {
                detail.push(' ');
                detail.push_str(&crate::i18n::tr_fmt!(
                    "另有 {kept_busy} 个保活终端将在后台继续运行。",
                    "{kept_busy} persistent terminal(s) will keep running in the background."
                ));
            } else if self.hc_config.backend == hc::TerminalBackend::Local
                && self.hc_config.local_keep_alive == hc::LocalKeepAlive::Off
            {
                detail.push(' ');
                detail.push_str(crate::i18n::tr(
                    "可在「设置 → 集成」开启「本地后台保活」，关窗或重启后无损恢复。",
                    "Enable Local Keep-Alive in Settings → Integration to keep terminals alive across restarts.",
                ));
            }
            self.open_confirm(
                title,
                detail,
                t!("cmd-close-window").to_owned(),
                true,
                ConfirmAction::CloseWindow,
            );
            return;
        }
        self.should_close = true;
    }

    /// 关闭当前活动终端窗格；若为标签内最后一个窗格则关闭整个标签。
    pub fn close_active_pane(&mut self) {
        let Some(id) = self.tabs.get(self.active).map(|t| t.id) else {
            if self.is_quick_terminal {
                #[cfg(target_os = "macos")]
                if let Some(window) = &self.window {
                    crate::macos::hide_quick_window(
                        window,
                        false,
                        self.prefs.quick_terminal_position,
                        self.prefs.quick_terminal_animate,
                    );
                }
            } else {
                self.should_close = true;
            }
            return;
        };
        self.close_pane_with_confirm(id);
    }

    /// 关闭指定终端窗格（有前台进程且未关闭二次确认时先弹出确认框）。
    pub(super) fn close_pane_with_confirm(&mut self, id: u16) {
        let is_attached_hc = self
            .hc_panes
            .get(&id)
            .is_some_and(|hp| hp.mode == hc::HcMode::Attached);
        if !self.crashed
            && !is_attached_hc
            && self.config.terminal_confirm_close != Some(false)
            && let Some(name) = self
                .pane_by_id(id)
                .and_then(|p| self.busy_pane_confirm_title(p))
        {
            let title = t!("terminal-close-confirm", name = name);
            self.open_confirm(
                title,
                t!("terminal-close-confirm-detail").to_owned(),
                t!("common-close").to_owned(),
                true,
                ConfirmAction::ClosePane(id),
            );
            return;
        }
        self.close_pane_by_id(id);
    }

    /// 关闭第 `index` 个标签及其所有拆分窗格。
    pub fn close_tab(&mut self, index: usize) {
        let Some(tab) = self.tabs.get(index) else {
            return;
        };
        let ids: Vec<u16> = tab.panes().map(|p| p.id).collect();
        let busy: Vec<String> = if self.crashed {
            Vec::new()
        } else {
            tab.panes()
                .filter(|p| {
                    !self
                        .hc_panes
                        .get(&p.id)
                        .is_some_and(|hp| hp.mode == hc::HcMode::Attached)
                })
                .filter_map(|p| self.busy_pane_confirm_title(p))
                .collect()
        };
        if !busy.is_empty() && self.config.terminal_confirm_close != Some(false) {
            let title = t!("terminal-close-confirm", name = busy.join(", "));
            self.open_confirm(
                title,
                t!("terminal-close-confirm-detail").to_owned(),
                t!("common-close").to_owned(),
                true,
                ConfirmAction::ClosePanes(ids),
            );
            return;
        }
        for id in ids {
            self.close_pane_by_id(id);
        }
    }

    pub(super) fn close_pane_by_id(&mut self, id: u16) {
        let Some(index) = self
            .tabs
            .iter()
            .position(|t| t.panes().any(|pane| pane.id == id))
        else {
            // `!self.ready` 期间通过 IPC 预分配但尚未落地的窗格：直接取消待启动项。
            self.pending_spawns.retain(|req| req.id != Some(id));
            return;
        };
        let had_output = self.pane_by_id(id).is_some_and(|p| p.output.is_some());
        self.pane_ssh.remove(&id);
        self.dsh_seen_tool_blocks.retain(|&(pane, _)| pane != id);
        self.discard_inline_agent_for_pane(id);
        if let Some(hp) = self.hc_panes.remove(&id)
            && hp.mode == hc::HcMode::Owned
            && !hp.addr.is_empty()
        {
            hc::spawn_kill(self.hc_config.clone(), hp.addr);
        }
        // 先将窗格从 `self.tabs` 移除，再发关闭/清理并释放空闲传输，
        // 防止期间排空的 `SessionCreated` 看到窗格仍在 `self.tabs` 中而误写回 `pane_sessions`。
        let (mut all, at) = take_group(&mut self.tabs, index);
        if let Some(pos) = all.iter().position(|t| t.id == id) {
            let removed = all.remove(pos);
            if all.is_empty() {
                if self.closed_tabs.len() >= 10 {
                    self.closed_tabs.remove(0);
                }
                self.closed_tabs.push(removed.cwd);
                if index < self.split_layouts.len() {
                    self.split_layouts.remove(index);
                }
                if self.active >= self.tabs.len() {
                    self.active = self.tabs.len().saturating_sub(1);
                }
            } else {
                let next_at = if pos < at {
                    at - 1
                } else {
                    at.min(all.len() - 1)
                };
                put_group(&mut self.tabs, index, all, next_at);
                if let Some(layout) = self.split_layouts.get_mut(index) {
                    layout.remove_pane(id);
                }
            }
        }
        self.kill_or_close_pane_transport(id, had_output);
        self.cleanup_pane_metadata(id);
        if let Some(active_pane_id) = self.tabs.get(self.active).map(|t| t.id) {
            self.spawn_deferred_tab_for_pane(active_pane_id);
        }
        self.invalidate_agent_panel_cache();
        if self.tabs.is_empty() && self.pending_spawns.is_empty() {
            if self.is_quick_terminal {
                #[cfg(target_os = "macos")]
                if let Some(window) = &self.window {
                    crate::macos::hide_quick_window(
                        window,
                        false,
                        self.prefs.quick_terminal_position,
                        self.prefs.quick_terminal_animate,
                    );
                }
                self.new_tab(Vec::new());
            } else {
                self.client = None;
                self.ready = false;
                self.should_close = true;
            }
        } else {
            self.sync_terminal_sizes();
            self.restore_inline_agent_for_active_pane();
            self.mark_state_dirty();
        }
        self.request_redraw();
    }

    /// 切换活动标签。
    pub fn activate_tab(&mut self, index: usize) {
        if index < self.tabs.len() {
            self.finish_rename(true);
            self.stash_inline_agent_for_switch();
            if self.agent_panel.pending_payload.is_some() {
                self.cancel_agent_pick();
            } else if self.focus == Focus::AgentPanel {
                self.set_focus(Focus::Terminal);
            }
            self.preedit.clear();
            self.preedit_cursor = None;
            self.ime.field_preedit.clear();
            self.clear_main_hover();
            self.hover_link_key = None;
            self.dismiss_tooltip();
            self.active = index;
            let pane_id = self.tabs[index].id;
            self.spawn_deferred_tab_for_pane(pane_id);
            self.mark_pane_seen(pane_id);
            if self
                .find
                .as_ref()
                .is_some_and(|f| f.tab != self.tabs[index].id)
            {
                self.close_find();
            }
            self.sync_terminal_sizes();
            self.send_visible_credits();
            self.restore_inline_agent_for_active_pane();
            self.mark_state_dirty();
            self.request_redraw();
        }
    }

    /// 循环切换标签。
    pub fn cycle_tab(&mut self, forward: bool) {
        let n = self.tabs.len();
        if n > 1 {
            let next = if forward {
                (self.active + 1) % n
            } else {
                (self.active + n - 1) % n
            };
            self.activate_tab(next);
        }
    }

    /// 在当前标签的拆分窗格间切换焦点。
    pub fn cycle_pane(&mut self, forward: bool) {
        let Some(tab) = self.tabs.get(self.active) else {
            return;
        };
        let n = tab.pane_count();
        if n < 2 {
            return;
        }
        let at = tab.pane_at();
        let next = if forward {
            (at + 1) % n
        } else {
            (at + n - 1) % n
        };
        self.focus_pane(next);
    }

    /// 将当前标签的第 `at` 个窗格切为前台。
    pub fn focus_pane(&mut self, at: usize) {
        let Some(tab) = self.tabs.get(self.active) else {
            return;
        };
        if at >= tab.pane_count() || at == tab.pane_at() {
            return;
        }
        self.stash_inline_agent_for_switch();
        let was_zoomed = self
            .split_layouts
            .get_mut(self.active)
            .and_then(|l| l.zoomed.take())
            .is_some();
        let (all, _) = take_group(&mut self.tabs, self.active);
        put_group(&mut self.tabs, self.active, all, at);
        if let Some(pane_id) = self.tabs.get(self.active).map(|t| t.id) {
            self.mark_pane_seen(pane_id);
        }
        self.invalidate_agent_panel_cache();
        self.preedit.clear();
        self.preedit_cursor = None;
        self.ime.field_preedit.clear();
        if self.focus == Focus::Find
            && (self
                .find
                .as_ref()
                .is_some_and(|f| self.tabs.get(self.active).is_some_and(|t| t.id != f.tab))
                || self.find_bar_rect().is_none())
        {
            self.set_focus(Focus::Terminal);
        }
        if was_zoomed {
            self.sync_terminal_sizes();
        }
        self.restore_inline_agent_for_active_pane();
        self.mark_state_dirty();
        self.request_redraw();
    }

    /// 开始重命名第 `index` 个标签。
    pub(super) fn start_rename(&mut self, index: usize) {
        let Some(tab) = self.tabs.get(index) else {
            return;
        };
        let mut field = TextField::default();
        field.set_text(tab.label());
        field.select_all();
        self.rename = Some(Box::new((tab.id, field)));
        self.preedit.clear();
        self.preedit_cursor = None;
        self.ime.field_preedit.clear();
        self.set_focus(Focus::Rename);
        self.reset_blink();
        self.request_redraw();
    }

    /// 结束标签重命名（`commit` 为真时应用新名字）。
    pub(super) fn finish_rename(&mut self, commit: bool) {
        let Some(boxed) = self.rename.take() else {
            return;
        };
        let (id, field) = *boxed;
        let mut renamed = false;
        if commit && let Some(tab) = self.pane_by_id_mut(id) {
            let name = field.text().trim();
            if !tab.name.is_empty() || name != tab.label() {
                tab.name = name.to_owned();
                renamed = true;
            }
        }
        if renamed {
            self.invalidate_agent_panel_cache();
            self.mark_state_dirty();
        }
        self.ime.field_preedit.clear();
        if self.focus == Focus::Rename {
            self.focus = Focus::Terminal;
        }
        self.request_redraw();
    }

    /// 在命令块之间跳转（`⌘↑` / `⌘↓`）。
    pub(super) fn jump_block(&mut self, older: bool) {
        let Some(tab) = self.tabs.get_mut(self.active) else {
            return;
        };
        if tab.blocks.is_empty() {
            return;
        }
        let target = if let Some(cur) = tab.jump
            && let Some(pos) = tab.blocks.iter().position(|b| b.id == cur)
        {
            if older {
                pos.checked_sub(1)
            } else if pos + 1 < tab.blocks.len() {
                Some(pos + 1)
            } else {
                None
            }
        } else if older {
            tab.blocks.len().checked_sub(1)
        } else {
            Some(0)
        };
        if let Some(idx) = target {
            let block = &tab.blocks[idx];
            tab.jump = Some(block.id);
            tab.reveal(block.command);
            self.fetch_missing_history();
            self.request_redraw();
        }
    }

    pub(super) fn restore_session_tabs(&mut self) {
        if !self.ready || self.client.is_none() {
            return;
        }
        let Some(saved) = self.restore_state.take() else {
            return;
        };
        if saved.tabs.is_empty() {
            return;
        }
        if !self.is_quick_terminal {
            self.agent_panel
                .restore_layout(saved.agent_sidebar_open, saved.agent_sidebar_width);
        }
        let scrollback = self.config.terminal_scrollback.unwrap_or(SCROLLBACK);
        let integration = integration_dir(&self.config);
        let fallback_cwd = self.terminal_start_dir();
        let (program, args) = self.spawn_shell(None);
        let body = self.body_rect();
        let default_size = self.default_grid_size();
        let needs_hc = self.hc_config.backend == hc::TerminalBackend::HerdrCore
            || saved
                .tabs
                .iter()
                .flat_map(|t| t.panes.iter())
                .any(|p| p.hc.is_some());
        let hc_ready = if needs_hc {
            let ready = hc::is_available(&self.hc_config);
            self.hc_available = ready;
            ready
        } else {
            self.hc_available
        };
        let active_tab_idx = saved.active.min(saved.tabs.len().saturating_sub(1));
        for (tab_idx, saved_tab) in saved.tabs.into_iter().enumerate() {
            let is_active_tab = tab_idx == active_tab_idx;
            self.restore_tab_from_saved(
                saved_tab,
                is_active_tab,
                true,
                false,
                hc_ready,
                scrollback,
                &integration,
                &fallback_cwd,
                &program,
                &args,
                body,
                default_size,
            );
        }
        if !self.deferred_tab_spawns.is_empty() {
            self.deferred_tab_spawn_at = Some(Instant::now() + DEFERRED_TAB_SPAWN_INTERVAL);
        }
        if !self.tabs.is_empty() {
            self.active = saved.active.min(self.tabs.len() - 1);
            self.invalidate_agent_panel_cache();
            self.sync_terminal_sizes();
            if self.deferred_tab_spawns.is_empty() {
                self.release_idle_daemon_transports();
            }
            self.mark_state_dirty();
        }
    }

    /// 将一个 `SavedTab` 恢复并插入当前窗口（供会话启动恢复与跨窗口移入标签页共用）。
    /// 返回插入后的标签下标；`respect_pin_order` 为 true 时，固定标签会插到已有固定标签末尾以保持分区有序。
    #[allow(clippy::too_many_arguments)]
    fn restore_tab_from_saved(
        &mut self,
        saved_tab: state::SavedTab,
        is_active_tab: bool,
        allow_defer: bool,
        respect_pin_order: bool,
        hc_ready: bool,
        scrollback: u32,
        integration: &Option<Vec<u8>>,
        fallback_cwd: &[u8],
        program: &Option<Vec<u8>>,
        args: &[Vec<u8>],
        body: Rect,
        default_size: Size,
    ) -> Option<usize> {
        if saved_tab.panes.is_empty() {
            return None;
        }
        let immediate = is_active_tab || !allow_defer;
        // 先预分配窗格 ID 并构建分屏布局树，算出各窗格真实目标尺寸，
        // 避免多窗格恢复时先以整窗尺寸 `Attach`/`Spawn` 再触发二次 `SIGWINCH`。
        let pane_ids: Vec<u16> = (0..saved_tab.panes.len())
            .map(|_| self.alloc_pane_id())
            .collect();
        let shares: Vec<(u16, f32)> = pane_ids
            .iter()
            .copied()
            .zip(saved_tab.panes.iter().map(|p| p.share))
            .collect();
        let mut layout = saved_tab
            .layout
            .as_ref()
            .and_then(|saved| layout::SplitNode::from_saved(saved, &pane_ids))
            .map(|root| TabLayout {
                root,
                zoomed: None,
                broadcast: false,
                pinned: false,
            })
            .unwrap_or_else(|| TabLayout::from_horizontal_panes(&shares));
        layout.pinned = saved_tab.pinned;
        layout.broadcast = saved_tab.broadcast && pane_ids.len() > 1;
        layout.zoomed = saved_tab
            .zoomed
            .and_then(|idx| pane_ids.get(idx).copied())
            .filter(|_| pane_ids.len() > 1);
        let (pane_rects, _) = layout.compute(body, &pane_ids);
        let mut panes = Vec::with_capacity(saved_tab.panes.len());
        let mut tab_deferred = Vec::new();
        let active_pane_idx = saved_tab.pane_at.min(saved_tab.panes.len().saturating_sub(1));
        for (pane_idx, (id, saved_pane)) in pane_ids
            .iter()
            .copied()
            .zip(saved_tab.panes)
            .enumerate()
        {
            let size = pane_rects
                .get(pane_idx)
                .and_then(|r| *r)
                .map_or(default_size, |r| self.grid_size_for(r));
            if saved_pane.locked {
                self.locked_panes.insert(id);
            }
            if let Some(tag) = saved_pane
                .tag
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                self.pane_tags.insert(id, tag.to_owned());
            }
            let is_active_pane = is_active_tab && pane_idx == active_pane_idx;
            let cwd = resolve_local_cwd(saved_pane.cwd.as_bytes(), fallback_cwd);
            let cwd_str = String::from_utf8_lossy(&cwd).into_owned();
            if let Some(addr) = saved_pane.hc
                && hc_ready
            {
                if allow_defer
                    && is_active_pane
                    && let Some((target, _)) = &mut self.welcome_replay
                {
                    *target = Some(id);
                }
                let mode = if saved_pane.hc_attached {
                    hc::HcMode::Attached
                } else {
                    hc::HcMode::Owned
                };
                let generation = self.next_hc_generation();
                self.hc_panes
                    .insert(id, hc::HcPane::restoring(addr.clone(), mode, generation));
                if immediate {
                    hc::spawn_restore_check(
                        self.hc_config.clone(),
                        id,
                        generation,
                        addr,
                        cwd_str,
                        self.hc_tx.clone(),
                        Arc::clone(&self.wake),
                    );
                } else {
                    tab_deferred.push(DeferredPaneSpawn::Hc {
                        pane_id: id,
                        generation,
                        addr,
                        cwd_str,
                    });
                }
                let mut pane = TermTab::new(id, size);
                pane.cwd = cwd;
                pane.share = saved_pane.share;
                pane.name = saved_tab.name.clone();
                panes.push(pane);
            } else if immediate {
                let output_name = self.restore_or_spawn_local_pane(
                    id,
                    size,
                    saved_pane.daemon_session.as_deref(),
                    saved_pane.daemon_socket.as_deref(),
                    saved_pane.output.as_deref(),
                    program.clone(),
                    args.to_vec(),
                    cwd.clone(),
                    scrollback,
                    integration.clone(),
                    is_active_pane,
                );
                let mut pane = TermTab::new(id, size);
                pane.cwd = cwd;
                pane.share = saved_pane.share;
                pane.name = saved_tab.name.clone();
                pane.output = output_name;
                panes.push(pane);
            } else {
                tab_deferred.push(DeferredPaneSpawn::Local {
                    pane_id: id,
                    program: program.clone(),
                    args: args.to_vec(),
                    cwd: cwd.clone(),
                    scrollback,
                    integration: integration.clone(),
                    output_saved: saved_pane.output.clone(),
                    daemon_session: saved_pane.daemon_session.clone(),
                    daemon_socket: saved_pane.daemon_socket.clone(),
                    is_active_pane,
                });
                let mut pane = TermTab::new(id, size);
                pane.cwd = cwd;
                pane.share = saved_pane.share;
                pane.name = saved_tab.name.clone();
                pane.output = saved_pane.output;
                panes.push(pane);
            }
        }
        let index = if respect_pin_order && layout.pinned {
            self.split_layouts.iter().take_while(|l| l.pinned).count()
        } else {
            self.tabs.len()
        };
        put_group(&mut self.tabs, index, panes, saved_tab.pane_at);
        self.split_layouts.insert(index, layout);
        if !tab_deferred.is_empty() {
            self.deferred_tab_spawns.push_back(DeferredTabSpawn {
                pane_ids,
                panes: tab_deferred,
            });
        }
        Some(index)
    }

    /// 判断当前窗口是否已就绪，可安全接收跨窗口移入的标签页。
    pub(crate) fn can_accept_moved_tab(&self) -> bool {
        self.ready && self.client.is_some()
    }

    /// 将单个标签页（含分屏树与保活会话指针）从当前窗口剥离以便移动到另一窗口：
    /// - 对 `pty-daemon` 与 `herdr-core` 窗格仅剥离句柄而不终止后台进程，使目标窗口可无缝重新附加；
    /// - 若剥离后当前窗口无剩余标签，则自动关闭当前普通窗口（或隐藏下拉终端并补建新标签）。
    pub(crate) fn detach_tab_for_move(&mut self, tab_idx: usize) -> Option<state::SavedTab> {
        let saved = {
            let tab = self.tabs.get(tab_idx)?;
            self.snapshot_tab(tab_idx, tab, SnapshotMode::Runtime)
        };
        let pane_ids: Vec<u16> = self.tabs[tab_idx].panes().map(|p| p.id).collect();
        if self
            .rename
            .as_deref()
            .is_some_and(|(id, _)| pane_ids.contains(id))
        {
            self.rename = None;
            if self.focus == Focus::Rename {
                self.set_focus(Focus::Terminal);
            }
        }
        if self
            .find
            .as_ref()
            .is_some_and(|f| pane_ids.contains(&f.tab))
        {
            self.close_find();
        }
        for &id in &pane_ids {
            self.pane_ssh.remove(&id);
            self.dsh_seen_tool_blocks.retain(|&(pane, _)| pane != id);
            self.discard_inline_agent_for_pane(id);
            let had_daemon = if let Some((session_id, sock_str)) =
                self.daemon_pool.pane_sessions.remove(&id)
            {
                let sock = PathBuf::from(&sock_str);
                if let Some(dc) = self.daemon_client_for_socket(&sock) {
                    let _ = dc.send_ctrl(&tinc_pty::protocol::CtrlRequest::Detach { session_id });
                }
                true
            } else {
                false
            };
            let had_hc = self.hc_panes.remove(&id).is_some();
            if !had_daemon && !had_hc {
                self.send_to_pane_transport(id, &ToHelper::Close { tab: id });
            }
            self.daemon_pool.pane_routes.remove(&id);
            self.cleanup_pane_metadata(id);
        }
        let _ = take_group(&mut self.tabs, tab_idx);
        if tab_idx < self.split_layouts.len() {
            self.split_layouts.remove(tab_idx);
        }
        if self.active >= self.tabs.len() {
            self.active = self.tabs.len().saturating_sub(1);
        }
        self.deferred_tab_spawns
            .retain(|batch| !batch.pane_ids.iter().any(|id| pane_ids.contains(id)));
        self.release_idle_daemon_transports();
        if let Some(active_pane_id) = self.tabs.get(self.active).map(|t| t.id) {
            self.spawn_deferred_tab_for_pane(active_pane_id);
        }
        self.invalidate_agent_panel_cache();
        if self.tabs.is_empty() && self.pending_spawns.is_empty() {
            if self.is_quick_terminal {
                #[cfg(target_os = "macos")]
                if let Some(window) = &self.window {
                    crate::macos::hide_quick_window(
                        window,
                        false,
                        self.prefs.quick_terminal_position,
                        self.prefs.quick_terminal_animate,
                    );
                }
                self.new_tab(Vec::new());
            } else {
                self.client = None;
                self.ready = false;
                self.should_close = true;
            }
        } else {
            self.sync_terminal_sizes();
        }
        self.mark_state_dirty();
        self.request_redraw();
        Some(saved)
    }

    /// 向当前窗口追加一个从另一窗口移入的标签页快照（自动恢复分屏布局、固定分区与保活会话）并按需激活。
    pub(crate) fn append_saved_tab(&mut self, saved_tab: state::SavedTab, activate: bool) {
        if saved_tab.panes.is_empty() || !self.can_accept_moved_tab() {
            return;
        }
        let scrollback = self.config.terminal_scrollback.unwrap_or(SCROLLBACK);
        let integration = integration_dir(&self.config);
        let fallback_cwd = self.terminal_start_dir();
        let (program, args) = self.spawn_shell(None);
        let body = self.body_rect();
        let default_size = self.default_grid_size();
        let hc_ready = if saved_tab.panes.iter().any(|p| p.hc.is_some()) {
            let ready = hc::is_available(&self.hc_config);
            self.hc_available = ready;
            ready
        } else {
            self.hc_available
        };
        if let Some(index) = self.restore_tab_from_saved(
            saved_tab,
            activate,
            false,
            true,
            hc_ready,
            scrollback,
            &integration,
            &fallback_cwd,
            &program,
            &args,
            body,
            default_size,
        ) {
            if activate {
                self.active = index;
            } else if index <= self.active {
                self.active += 1;
            }
            self.invalidate_agent_panel_cache();
            self.sync_terminal_sizes();
            self.mark_state_dirty();
            self.request_redraw();
        }
    }

    /// 恢复单个本地窗格：优先附加已保存的保活 daemon 会话，失败时平滑回退为新起本地 Shell 并返回崩溃输出文件名。
    #[allow(clippy::too_many_arguments)]
    fn restore_or_spawn_local_pane(
        &mut self,
        pane_id: u16,
        size: Size,
        daemon_session: Option<&str>,
        daemon_socket: Option<&str>,
        output_saved: Option<&str>,
        program: Option<Vec<u8>>,
        args: Vec<Vec<u8>>,
        cwd: Vec<u8>,
        scrollback: u32,
        integration: Option<Vec<u8>>,
        is_active_pane: bool,
    ) -> Option<String> {
        let attached_daemon = daemon_session
            .is_some_and(|sid| self.try_attach_daemon_pane(pane_id, sid, daemon_socket, size));
        if attached_daemon {
            return None;
        }
        let output = self.start_pane_output(output_saved);
        let (output_name, mut replay, record) = match output {
            Some(out) => (Some(out.name), out.replay, Some(out.record)),
            None => (None, Vec::new(), None),
        };
        if is_active_pane {
            replay.extend_from_slice(&self.take_welcome_replay_for(pane_id));
        }
        let env = local_env(&self.config, self.window_key, pane_id);
        let spawn_msg = ToHelper::Spawn {
            tab: pane_id,
            program,
            args,
            login: !cfg!(windows),
            cwd,
            env,
            scrollback,
            size,
            integration,
            banner: Vec::new(),
            replay,
            record,
        };
        self.spawn_local_on_routed_transport(pane_id, &spawn_msg);
        output_name
    }

    /// 执行单个延迟后台标签页内全部窗格的 PTY/`hc` 拉起（已关闭的窗格自动跳过）。
    fn execute_deferred_tab_spawn(&mut self, batch: DeferredTabSpawn) {
        let mut spawned_any = false;
        for item in batch.panes {
            match item {
                DeferredPaneSpawn::Local {
                    pane_id,
                    program,
                    args,
                    cwd,
                    scrollback,
                    integration,
                    output_saved,
                    daemon_session,
                    daemon_socket,
                    is_active_pane,
                } => {
                    if self.pane_by_id(pane_id).is_none() {
                        continue;
                    }
                    let size = self.grid_size_for_pane(pane_id);
                    let output_name = self.restore_or_spawn_local_pane(
                        pane_id,
                        size,
                        daemon_session.as_deref(),
                        daemon_socket.as_deref(),
                        output_saved.as_deref(),
                        program,
                        args,
                        cwd,
                        scrollback,
                        integration,
                        is_active_pane,
                    );
                    if let Some(pane) = self.pane_by_id_mut(pane_id) {
                        pane.size = size;
                        pane.output = output_name;
                    }
                    spawned_any = true;
                }
                DeferredPaneSpawn::Hc {
                    pane_id,
                    generation,
                    addr,
                    cwd_str,
                } => {
                    if self.pane_by_id(pane_id).is_none() {
                        continue;
                    }
                    hc::spawn_restore_check(
                        self.hc_config.clone(),
                        pane_id,
                        generation,
                        addr,
                        cwd_str,
                        self.hc_tx.clone(),
                        Arc::clone(&self.wake),
                    );
                    spawned_any = true;
                }
            }
        }
        if spawned_any {
            self.sync_terminal_sizes();
        }
        if self.deferred_tab_spawns.is_empty() {
            self.release_idle_daemon_transports();
        }
    }

    /// 当用户或 IPC 切换/访问尚未拉起的后台标签页时，立即优先拉起该标签页的全部窗格。
    pub(super) fn spawn_deferred_tab_for_pane(&mut self, pane_id: u16) -> bool {
        let Some(batch) = pop_deferred_tab_for_pane(&mut self.deferred_tab_spawns, pane_id) else {
            return false;
        };
        if self.deferred_tab_spawns.is_empty() {
            self.deferred_tab_spawn_at = None;
        }
        self.execute_deferred_tab_spawn(batch);
        true
    }

    /// 轮询后台标签页错峰拉起队列：每隔 [`DEFERRED_TAB_SPAWN_INTERVAL`] 拉起 1 个后台标签页。
    pub(super) fn poll_deferred_tab_spawns(&mut self, now: Instant) -> Option<Instant> {
        if self.deferred_tab_spawns.is_empty() {
            self.deferred_tab_spawn_at = None;
            return None;
        }
        self.client.as_ref()?;
        let at = self
            .deferred_tab_spawn_at
            .unwrap_or_else(|| now + DEFERRED_TAB_SPAWN_INTERVAL);
        if now >= at {
            if let Some(batch) = self.deferred_tab_spawns.pop_front() {
                self.execute_deferred_tab_spawn(batch);
            }
            if self.deferred_tab_spawns.is_empty() {
                self.deferred_tab_spawn_at = None;
                None
            } else {
                let next = now + DEFERRED_TAB_SPAWN_INTERVAL;
                self.deferred_tab_spawn_at = Some(next);
                Some(next)
            }
        } else {
            self.deferred_tab_spawn_at = Some(at);
            Some(at)
        }
    }

    /// 解析 `terminal.start_folder` 配置的默认启动目录（无效或不存在时返回空，回退为主目录）。
    pub(super) fn terminal_start_dir(&self) -> Vec<u8> {
        let Some(raw) = self
            .config
            .terminal_start_folder
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            return Vec::new();
        };
        let expanded = crate::paths::expand_home(raw);
        let Some(path) = expanded.filter(|p| p.is_dir()) else {
            return Vec::new();
        };
        path.into_os_string().into_encoded_bytes()
    }

    pub(super) fn flush_spawns(&mut self) {
        if !self.ready || self.client.is_none() || self.pending_spawns.is_empty() {
            return;
        }
        let scrollback = self.config.terminal_scrollback.unwrap_or(SCROLLBACK);
        let integration = integration_dir(&self.config);
        let pending = std::mem::take(&mut self.pending_spawns);
        let body = self.body_rect();
        for req in pending {
            let id = req.id.unwrap_or_else(|| self.alloc_pane_id());
            let size = req
                .split_into
                .and_then(|(parent_id, axis)| {
                    let index = self.tab_index_for_pane(parent_id)?;
                    let rect = self
                        .split_layouts
                        .get(index)?
                        .estimated_split_rect(body, parent_id, axis);
                    Some(self.grid_size_for(rect))
                })
                .unwrap_or_else(|| self.default_grid_size());
            let fallback_cwd = self.terminal_start_dir();
            let cwd = if req.ssh_session.is_some() {
                if req.cwd.is_empty() {
                    fallback_cwd
                } else {
                    req.cwd
                }
            } else {
                resolve_local_cwd(&req.cwd, &fallback_cwd)
            };
            let use_hc = should_use_hc_for_spawn(
                self.use_hc_backend(),
                req.shell.is_some(),
                !req.env.is_empty(),
            );
            let explicit_label = req
                .shell
                .as_ref()
                .map(|(p, args)| terminal::format_command_words(p, args));
            let (output_name, remote_target) = if use_hc {
                if let Some((target @ None, _)) = &mut self.welcome_replay {
                    *target = Some(id);
                }
                let generation = self.next_hc_generation();
                self.hc_panes
                    .insert(id, hc::HcPane::starting(hc::HcMode::Owned, generation));
                hc::spawn_start(
                    self.hc_config.clone(),
                    id,
                    generation,
                    String::from_utf8_lossy(&cwd).into_owned(),
                    None,
                    self.config.terminal_shell_integration != Some(false),
                    self.window_key,
                    self.hc_tx.clone(),
                    Arc::clone(&self.wake),
                );
                (None, None)
            } else {
                let output = self.start_pane_output(None);
                let (output_name, mut replay, record) = match output {
                    Some(out) => (Some(out.name), out.replay, Some(out.record)),
                    None => (None, Vec::new(), None),
                };
                replay.extend_from_slice(&self.take_welcome_replay_for(id));
                let mut env = local_env(&self.config, self.window_key, id);
                for (k, v) in req.env {
                    let k_bytes = k.into_bytes();
                    env.retain(|(ek, _)| *ek != k_bytes);
                    env.push((k_bytes, v.into_bytes()));
                }
                let (program, args) = self.spawn_shell(req.shell);
                let spawn_msg = ToHelper::Spawn {
                    tab: id,
                    program,
                    args,
                    login: !cfg!(windows),
                    cwd: cwd.clone(),
                    env,
                    scrollback,
                    size,
                    integration: integration.clone(),
                    banner: Vec::new(),
                    replay,
                    record,
                };
                self.spawn_local_on_routed_transport(id, &spawn_msg);
                let remote_target = req
                    .ssh_session
                    .as_ref()
                    .map(|session| winc_backend::Target::new(session.display_host.clone()));
                (output_name, remote_target)
            };
            if let Some(session) = req.ssh_session {
                self.pane_ssh.insert(id, session);
            }
            if let Some(tag) = req.tag.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                self.pane_tags.insert(id, tag.to_owned());
            }
            let mut tab = TermTab::new(id, size);
            tab.cwd = cwd;
            tab.shell = explicit_label;
            tab.output = output_name;
            tab.remote_target = remote_target;
            if let Some((parent_id, axis)) = req.split_into
                && let Some(index) = self.tab_index_for_pane(parent_id)
                && self.tabs[index].pane_count() < MAX_PANES_PER_TAB
                && self
                    .split_layouts
                    .get(index)
                    .is_none_or(|l| l.check_split_axis_in(body, parent_id, axis).is_ok())
            {
                insert_pane(&mut self.tabs, index, tab);
                if let Some(layout) = self.split_layouts.get_mut(index) {
                    layout.split_pane(parent_id, id, axis);
                } else {
                    self.split_layouts.push(TabLayout::single(id));
                }
                self.active = index;
            } else {
                self.tabs.push(tab);
                self.split_layouts.push(TabLayout::single(id));
                self.active = self.tabs.len() - 1;
            }
        }
        self.invalidate_agent_panel_cache();
        self.sync_terminal_sizes();
        if self.focus == Focus::Find && self.find_bar_rect().is_none() {
            self.set_focus(Focus::Terminal);
        }
        self.mark_state_dirty();
    }

    pub(super) fn pane_by_id(&self, id: u16) -> Option<&TermTab> {
        self.tabs
            .iter()
            .flat_map(|t| t.panes())
            .find(|p| p.id == id)
    }

    /// 返回本窗口内需要关注的窗格候选 `(优先级, tab_idx, pane_id)`：
    /// 3 = Blocked，2 = Error / 失败命令未读，1 = 完成未读。
    fn attention_candidates(&self) -> Vec<(u8, usize, u16)> {
        let mut out = Vec::new();
        for (tab_idx, tab) in self.tabs.iter().enumerate() {
            for pane in tab.split_order() {
                let prio = match effective_status(pane).map(|(s, _)| s.state) {
                    Some(StatusState::Blocked) => 3,
                    Some(StatusState::Error) if !pane.status_seen => 2,
                    Some(StatusState::Done) if !pane.status_seen => 1,
                    _ => match pane.unseen {
                        Some(true) => 2,
                        Some(false) => 1,
                        None => 0,
                    },
                };
                if prio > 0 {
                    out.push((prio, tab_idx, pane.id));
                }
            }
        }
        out
    }

    /// 返回本窗口内最高需关注优先级（供多窗口外壳选择最紧急的窗口）。
    pub(crate) fn top_attention_priority(&self) -> Option<u8> {
        self.attention_candidates()
            .into_iter()
            .map(|(p, _, _)| p)
            .max()
    }

    /// 跳转到本窗口下一个需要关注的窗格（优先级：Blocked > Error > 未读 Done）。
    pub fn jump_next_attention(&mut self) -> bool {
        let mut candidates = self.attention_candidates();
        if candidates.is_empty() {
            return false;
        }
        let max_prio = candidates.iter().map(|(p, _, _)| *p).max().unwrap_or(0);
        candidates.retain(|(p, _, _)| *p == max_prio);
        let cur_pane = self.tabs.get(self.active).map(|t| t.id);
        let chosen = if let Some(cur) = cur_pane
            && let Some(pos) = candidates.iter().position(|&(_, _, id)| id == cur)
            && candidates.len() > 1
        {
            candidates[(pos + 1) % candidates.len()]
        } else {
            candidates[0]
        };
        let (_, tab_idx, pane_id) = chosen;
        self.activate_tab(tab_idx);
        if let Some(at) = self.tabs[tab_idx]
            .split_order()
            .iter()
            .position(|p| p.id == pane_id)
        {
            self.focus_pane(at);
        }
        self.mark_pane_seen(pane_id);
        if let Some(window) = &self.window {
            window.focus_window();
        }
        self.request_redraw();
        true
    }


    pub(super) fn pane_by_id_mut(&mut self, id: u16) -> Option<&mut TermTab> {
        for tab in &mut self.tabs {
            if tab.id == id {
                return Some(tab);
            }
            if let Some(split) = &mut tab.split
                && let Some(other) = split.others.iter_mut().find(|p| p.id == id)
            {
                return Some(other);
            }
        }
        None
    }
}

/// 校验本地工作目录：为空或目录已不存在时回退到 `fallback`（即 `terminal.start_folder` 或空切片由辅助进程回退至 `$HOME`）。
pub(crate) fn resolve_local_cwd(want: &[u8], fallback: &[u8]) -> Vec<u8> {
    if want.is_empty() {
        return fallback.to_vec();
    }
    #[cfg(unix)]
    let exists_dir = {
        use std::os::unix::ffi::OsStrExt;
        std::path::Path::new(std::ffi::OsStr::from_bytes(want)).is_dir()
    };
    #[cfg(not(unix))]
    let exists_dir = std::str::from_utf8(want).is_ok_and(|s| std::path::Path::new(s).is_dir());
    if exists_dir {
        want.to_vec()
    } else {
        fallback.to_vec()
    }
}

#[cfg(test)]
mod cwd_tests {
    use super::resolve_local_cwd;

    #[test]
    fn resolve_local_cwd_keeps_existing_dir_and_falls_back_when_missing() {
        let existing = std::env::temp_dir();
        let existing_bytes = existing.as_os_str().as_encoded_bytes();
        let fallback = b"/fallback/home";

        assert_eq!(resolve_local_cwd(b"", fallback), fallback);
        assert_eq!(resolve_local_cwd(existing_bytes, fallback), existing_bytes);

        let missing = existing.join("tinc-nonexistent-cwd-check-999999");
        assert!(!missing.exists());
        assert_eq!(
            resolve_local_cwd(missing.as_os_str().as_encoded_bytes(), fallback),
            fallback
        );
    }
}

/// 判断本次新建终端是否可交由 `herdr-core` 托管（指定自定义命令或附加环境变量时回退本地 PTY，避免参数被静默忽略）。
pub(crate) fn should_use_hc_for_spawn(use_hc_backend: bool, has_shell: bool, has_env: bool) -> bool {
    use_hc_backend && !has_shell && !has_env
}

/// 按窗格是否由 `herdr-core` 托管拆分忙碌窗格：返回（本地前台进程名列表, `hc` 忙碌窗格数）。
///
/// 仅本地窗格会在关窗时被终止；`hc` 窗格会在后台继续保活。
pub(crate) fn split_busy_panes<T>(
    panes: impl IntoIterator<Item = (bool, Option<T>)>,
) -> (Vec<T>, usize) {
    let mut local = Vec::new();
    let mut hc_busy = 0;
    for (is_hc, busy) in panes {
        match (is_hc, busy) {
            (false, Some(name)) => local.push(name),
            (true, Some(_)) => hc_busy += 1,
            (_, None) => {}
        }
    }
    (local, hc_busy)
}

#[cfg(test)]
mod close_window_tests {
    use super::split_busy_panes;

    #[test]
    fn splits_local_and_hc_busy() {
        let (local, hc) = split_busy_panes([
            (false, Some("vim")),
            (true, Some("claude")),
            (true, None),
            (false, None),
            (false, Some("ssh")),
        ]);
        assert_eq!(local, vec!["vim", "ssh"]);
        assert_eq!(hc, 1);
    }

    #[test]
    fn only_hc_busy_needs_no_confirm() {
        let (local, hc) = split_busy_panes([(true, Some("a")), (true, Some("b"))]);
        assert!(local.is_empty());
        assert_eq!(hc, 2);
    }

    #[test]
    fn spawn_with_custom_env_or_shell_bypasses_hc() {
        assert!(super::should_use_hc_for_spawn(true, false, false));
        assert!(!super::should_use_hc_for_spawn(false, false, false));
        assert!(!super::should_use_hc_for_spawn(true, true, false));
        assert!(!super::should_use_hc_for_spawn(true, false, true));
    }
}
