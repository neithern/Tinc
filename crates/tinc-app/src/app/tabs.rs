//! 标签与分屏窗格生命周期、会话恢复/保存、焦点与需关注窗格跳转。

use std::collections::VecDeque;
use super::*;
use crate::app::helper::DaemonAttachOutcome;


mod session;
mod split;
/// 后台标签页错峰拉起间隔（每 80ms 拉起 1 个后台标签页的全部窗格，避免 Login Shell 惊群）。
pub(super) const DEFERRED_TAB_SPAWN_INTERVAL: Duration = Duration::from_millis(80);

/// 后台标签页延迟拉起的单窗格描述（保留 UI 结构、CWD、layout、tag、lock 完整，仅推迟 PTY 进程启动）。
pub(crate) struct DeferredPaneSpawn {
    pub pane_id: u16,
    pub program: Option<Vec<u8>>,
    pub args: Vec<Vec<u8>>,
    pub cwd: Vec<u8>,
    pub scrollback: u32,
    pub integration: Option<Vec<u8>>,
    pub output_saved: Option<String>,
    pub daemon_session: Option<String>,
    pub daemon_socket: Option<String>,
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
    /// 判断第 `index` 个标签是否已固定。
    pub(crate) fn is_tab_pinned(&self, index: usize) -> bool {
        self.tabs_state.split_layouts.get(index).is_some_and(|l| l.pinned)
    }

    /// 返回当前窗口已固定的标签数量（均位于标签栏最左侧）。
    pub(crate) fn pinned_tab_count(&self) -> usize {
        self.tabs_state.split_layouts.iter().filter(|l| l.pinned).count()
    }

    /// 固定或取消固定第 `index` 个标签，并自动归位到固定区/普通区边界（对齐 Winc `03f03ec2`）。
    pub(crate) fn toggle_pin_tab(&mut self, index: usize) {
        if index >= self.tabs_state.tabs.len() || index >= self.tabs_state.split_layouts.len() {
            return;
        }
        let was_pinned = self.tabs_state.split_layouts[index].pinned;
        if !was_pinned {
            let dest = self.pinned_tab_count();
            self.tabs_state.split_layouts[index].pinned = true;
            if dest < index {
                let tab = self.tabs_state.tabs.remove(index);
                self.tabs_state.tabs.insert(dest, tab);
                let layout = self.tabs_state.split_layouts.remove(index);
                self.tabs_state.split_layouts.insert(dest, layout);
                if self.tabs_state.active == index {
                    self.tabs_state.active = dest;
                } else if self.tabs_state.active >= dest && self.tabs_state.active < index {
                    self.tabs_state.active += 1;
                }
            }
        } else {
            let dest = self.pinned_tab_count().saturating_sub(1);
            self.tabs_state.split_layouts[index].pinned = false;
            if index < dest {
                let tab = self.tabs_state.tabs.remove(index);
                self.tabs_state.tabs.insert(dest, tab);
                let layout = self.tabs_state.split_layouts.remove(index);
                self.tabs_state.split_layouts.insert(dest, layout);
                if self.tabs_state.active == index {
                    self.tabs_state.active = dest;
                } else if self.tabs_state.active > index && self.tabs_state.active <= dest {
                    self.tabs_state.active -= 1;
                }
            }
        }
        self.invalidate_agent_panel_cache();
        self.mark_state_dirty();
        self.request_redraw();
    }

    /// 关闭除 `keep_index` 与已固定标签外的所有其他标签。
    pub(crate) fn close_other_tabs(&mut self, keep_index: usize) {
        let busy: Vec<String> = if self.window_host.flags.crashed {
            Vec::new()
        } else {
            self.tabs_state.tabs
                .iter()
                .enumerate()
                .filter(|&(i, _)| i != keep_index && !self.is_tab_pinned(i))
                .flat_map(|(_, tab)| tab.panes())
                .filter_map(|p| self.busy_pane_confirm_title(p))
                .collect()
        };
        let mut ids = Vec::new();
        for (i, tab) in self.tabs_state.tabs.iter().enumerate() {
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
        self.tabs_state.tabs
            .get(self.tabs_state.active)
            .is_some_and(|t| t.panes().any(|p| p.id == id))
    }


    /// 分配一个不与 `0`（布局哨兵）、现存窗格或待启动窗格碰撞的新窗格 ID。
    pub(super) fn alloc_pane_id(&mut self) -> u16 {
        for _ in 0..u16::MAX {
            self.runtime_caches.request_state.next_id = self.runtime_caches.request_state.next_id.wrapping_add(1);
            let cand = self.runtime_caches.request_state.next_id;
            if cand != 0
                && self.pane_by_id(cand).is_none()
                && !self.tabs_state.session_lifecycle.pending_spawns.iter().any(|p| p.id == Some(cand))
            {
                return cand;
            }
        }
        self.runtime_caches.request_state.next_id = self.runtime_caches.request_state.next_id.wrapping_add(1).max(1);
        self.runtime_caches.request_state.next_id
    }

    fn cleanup_pane_metadata(&mut self, id: u16) {
        self.transport_state.paste_state.pane_ssh.remove(&id);
        self.tabs_state.pane_ui.pane_tags.remove(&id);
        self.tabs_state.pane_ui.pane_shell_titles.remove(&id);
        self.tabs_state.pane_ui.pane_command_titles.remove(&id);
        self.tabs_state.pane_ui.locked_panes.remove(&id);
        self.tabs_state.pane_ui.elevated_panes.remove(&id);
        self.tabs_state.pane_ui.external_writes.remove(&id);
        self.tabs_state.pane_ui.bell_flashes.remove(&id);
        self.runtime_caches.request_state.requests.retain(|_, &mut (tab_id, _)| tab_id != id);
        self.notify_ipc_waiters(id, WaitEvent::Closed);
        if self.tabs_state.search_state.find.as_ref().is_some_and(|f| f.tab == id) {
            self.close_find();
        }
        if self.tabs_state.search_state.rename.as_deref().is_some_and(|(tid, _)| *tid == id) {
            self.tabs_state.search_state.rename = None;
            self.settle_focus();
        }
    }

    /// 重新启动当前已退出或断开的终端窗格（或重启已退出的辅助进程）。
    pub fn restart_active_tab(&mut self) {
        if self.window_host.flags.crashed {
            let cwd = self
                .tabs_state.tabs
                .get(self.tabs_state.active)
                .map(|t| t.cwd.clone())
                .unwrap_or_default();
            if !self.window_host.flags.is_quick_terminal
                && let Some(snapshot) = self.snapshot_window(SnapshotMode::Runtime)
                && !snapshot.tabs.is_empty()
            {
                self.tabs_state.session_lifecycle.restore_state = Some(Box::new(snapshot));
            }
            let old_ids: Vec<u16> = self.tabs_state.tabs.iter().flat_map(|t| t.panes()).map(|p| p.id).collect();
            for old_id in old_ids {
                self.cleanup_pane_metadata(old_id);
            }
            self.clear_all_inline_agents();
            self.tabs_state.tabs.clear();
            self.tabs_state.split_layouts.clear();
            self.tabs_state.session_lifecycle.deferred_tab_spawns.clear();
            self.runtime_caches.timers.deferred_tab_spawn_at = None;
            self.tabs_state.active = 0;
            if self.tabs_state.session_lifecycle.restore_state.is_none() {
                self.tabs_state.session_lifecycle.pending_spawns.push(PendingSpawn {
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
        let Some(tab) = self.tabs_state.tabs.get(self.tabs_state.active) else {
            return;
        };
        if tab.ended.is_none() {
            return;
        }
        let old_id = tab.id;
        let size = tab.size;
        let saved_daemon = tab.saved_daemon.clone();
        if matches!(tab.ended, Some(TabEnd::Disconnected))
            && let Some(saved) = saved_daemon
        {
            match self.try_attach_daemon_pane(
                old_id,
                &saved.session_id,
                saved.socket.as_deref(),
                size,
                None,
            ) {
                DaemonAttachOutcome::Attached => {
                    if let Some(pane) = self.pane_by_id_mut(old_id) {
                        pane.ended = None;
                        pane.saved_daemon = None;
                        pane.output = None;
                        pane.end_program_status();
                        pane.unseen = None;
                        // daemon 会重新下发完整画面、命令块与状态，先清掉断线前的缓存避免旧数据残留。
                        pane.blocks.clear();
                        pane.early_blocks = None;
                        pane.folded.clear();
                        pane.status = None;
                        pane.status_seen = true;
                        pane.images = Default::default();
                    }
                    self.window_host.flags.crashed = false;
                    if self.has_any_transport() {
                        self.window_host.flags.ready = true;
                    }
                    self.invalidate_agent_panel_cache();
                    self.sync_terminal_sizes();
                    self.mark_state_dirty();
                    self.request_redraw();
                    return;
                }
                DaemonAttachOutcome::Retryable => {
                    self.mark_state_dirty();
                    self.show_notice_level(
                        NoticeLevel::Error,
                        crate::i18n::tr(
                            "无法重新连接保留的终端会话",
                            "Could not reconnect the retained terminal session",
                        )
                        .to_owned(),
                    );
                    self.request_redraw();
                    return;
                }
                DaemonAttachOutcome::SessionGone => {
                    if let Some(pane) = self.pane_by_id_mut(old_id) {
                        pane.saved_daemon = None;
                    }
                }
            }
        }
        let Some(tab) = self.tabs_state.tabs.get(self.tabs_state.active) else {
            return;
        };
        let old_saved_daemon = tab.saved_daemon.clone();
        let had_output = tab.output.is_some();
        let cwd = tab.cwd.clone();
        let name = tab.name.clone();
        let saved_shell = tab.shell.clone();
        let scrollback = self.config.terminal_scrollback.unwrap_or(SCROLLBACK);
        let integration = integration_dir(&self.config);
        let explicit = saved_shell.as_deref().and_then(terminal::command_words);
        let (program, args) = self.spawn_shell(explicit);
        let new_id = self.alloc_pane_id();
        let env = self.pane_local_env(new_id);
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
        let (mut all, at) = take_group(&mut self.tabs_state.tabs, self.tabs_state.active);
        if let Some(slot) = all.get_mut(at) {
            *slot = fresh;
        }
        put_group(&mut self.tabs_state.tabs, self.tabs_state.active, all, at);
        if let Some(layout) = self.tabs_state.split_layouts.get_mut(self.tabs_state.active) {
            layout.replace_pane(old_id, new_id);
        }
        // 先在目标传输通道拉起新窗格（传输已释放时自动重建，并避免把存活 daemon 先断开再冷拉），
        // 再回收旧窗格传输，确保 `old_id` 已离开 `self.tabs_state.tabs` 不会与迟到的 `SessionCreated` 竞态。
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
        self.kill_or_close_pane_transport(old_id, had_output, old_saved_daemon.as_ref());
        if let Some(tag) = self.tabs_state.pane_ui.pane_tags.remove(&old_id) {
            self.tabs_state.pane_ui.pane_tags.insert(new_id, tag);
        }
        if self.tabs_state.pane_ui.locked_panes.remove(&old_id) {
            self.tabs_state.pane_ui.locked_panes.insert(new_id);
        }
        self.tabs_state.pane_ui.elevated_panes.remove(&old_id);
        self.discard_inline_agent_for_pane(old_id);
        self.cleanup_pane_metadata(old_id);
        self.invalidate_agent_panel_cache();
        self.sync_terminal_sizes();
        self.mark_state_dirty();
        self.request_redraw();
    }

    /// 返回当前活动标签（当前焦点窗格）的工作目录；无活动标签或未上报时返回空（由启动逻辑回退默认目录）。
    pub(crate) fn active_cwd(&self) -> Vec<u8> {
        self.tabs_state.tabs
            .get(self.tabs_state.active)
            .map(|t| t.cwd.clone())
            .unwrap_or_default()
    }

    /// 新建一个终端标签。
    pub fn new_tab(&mut self, cwd: Vec<u8>) {
        self.new_tab_with_shell(cwd, None);
    }

    /// 重新打开最近关闭的标签页（`⇧⌘T`，沿用原工作目录）。
    pub(crate) fn reopen_closed_tab(&mut self) {
        if let Some(cwd) = self.tabs_state.session_lifecycle.closed_tabs.pop() {
            self.new_tab(cwd);
        }
    }

    /// 复制第 `index` 个标签页的工作目录并在其右侧新建标签页。
    pub(crate) fn duplicate_tab(&mut self, index: usize) {
        let Some(cwd) = self.tabs_state.tabs.get(index).map(|t| t.cwd.clone()) else {
            return;
        };
        let pinned_count = self.pinned_tab_count();
        let before = self.tabs_state.tabs.len();
        self.new_tab(cwd);
        if self.tabs_state.tabs.len() <= before {
            return;
        }
        let created = self.tabs_state.tabs.len() - 1;
        let dest = (index + 1).max(pinned_count).min(created);
        if created > dest {
            let tab = self.tabs_state.tabs.remove(created);
            let layout = self.tabs_state.split_layouts.remove(created);
            self.tabs_state.tabs.insert(dest, tab);
            self.tabs_state.split_layouts.insert(dest, layout);
        }
        // 副本已在末尾（`created == dest`，例如复制最后一个标签）时也必须显式激活它，
        // 不能只在发生位置移动的分支里设置 `active`。
        self.tabs_state.active = dest;
        self.invalidate_agent_panel_cache();
        self.mark_state_dirty();
        self.request_redraw();
    }

    /// 将第 `tab_idx` 个标签内的指定分屏窗格拆出为独立标签页（`⌃⇧⌘D`）。
    pub(crate) fn detach_pane_to_tab(&mut self, tab_idx: usize, pane_id: u16) {
        let Some(tab) = self.tabs_state.tabs.get(tab_idx) else {
            return;
        };
        if tab.pane_count() <= 1 || !tab.panes().any(|p| p.id == pane_id) {
            return;
        }
        let (mut all, at) = take_group(&mut self.tabs_state.tabs, tab_idx);
        let Some(pos) = all.iter().position(|p| p.id == pane_id) else {
            put_group(&mut self.tabs_state.tabs, tab_idx, all, at);
            return;
        };
        let detached = all.remove(pos);
        let new_at = if at == pos {
            pos.min(all.len().saturating_sub(1))
        } else if pos < at {
            at - 1
        } else {
            at
        };
        put_group(&mut self.tabs_state.tabs, tab_idx, all, new_at);
        if let Some(layout) = self.tabs_state.split_layouts.get_mut(tab_idx) {
            layout.remove_pane(pane_id);
        }
        let insert_idx = (tab_idx + 1).max(self.pinned_tab_count()).min(self.tabs_state.tabs.len());
        self.tabs_state.tabs.insert(insert_idx, detached);
        self.tabs_state.split_layouts
            .insert(insert_idx, TabLayout::single(pane_id));
        self.tabs_state.active = insert_idx;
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
        if self.tabs_state.agent_panel.pending_payload.is_some() {
            self.cancel_agent_pick();
        } else if self.focus == Focus::AgentPanel {
            self.set_focus(Focus::Terminal);
        }
        self.tabs_state.session_lifecycle.pending_spawns.push(PendingSpawn {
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

    /// 在新标签中启动 SSH 会话并注入 `OpenSSH` `ControlMaster` 复用参数，
    /// 供后续拖入/粘贴文件免密上传与远端能力探测。
    pub(super) fn new_tab_with_ssh(&mut self, base_args: Vec<String>, display_host: String) {
        let (launch_args, control_path) = paste::ssh_args_with_control(&base_args);
        let pane_id = self.alloc_pane_id();
        let session = paste::SshSession {
            ssh_args: base_args,
            display_host,
            control_path,
        };
        self.finish_rename(true);
        if self.tabs_state.agent_panel.pending_payload.is_some() {
            self.cancel_agent_pick();
        } else if self.focus == Focus::AgentPanel {
            self.set_focus(Focus::Terminal);
        }
        self.tabs_state.session_lifecycle.pending_spawns.push(PendingSpawn {
            id: Some(pane_id),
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
                        if let Some(norm) = ssh_config::normalize_ssh_url_target(url) {
                            self.record_recent_ssh(&norm);
                        }
                        self.new_tab_with_ssh(spec.ssh_args, spec.host_name);
                    }
                }
            }
        }
        if let Some(window) = &self.window_host.window {
            window.focus_window();
        }
    }


    /// 切换当前活动标签的广播输入状态（`⌥⌘I`，至少 2 个窗格时可用）。
    pub fn toggle_broadcast_input(&mut self) {
        let Some(tab) = self.tabs_state.tabs.get(self.tabs_state.active) else {
            return;
        };
        if tab.pane_count() < 2 {
            return;
        }
        if let Some(layout) = self.tabs_state.split_layouts.get_mut(self.tabs_state.active) {
            layout.broadcast = !layout.broadcast;
            self.request_redraw();
        }
    }

    /// 若当前活动标签正开启广播输入，返回参与广播的窗格总数。
    pub(crate) fn active_tab_broadcast(&self) -> Option<usize> {
        let tab = self.tabs_state.tabs.get(self.tabs_state.active)?;
        let total = tab.pane_count();
        let layout = self.tabs_state.split_layouts.get(self.tabs_state.active)?;
        (total > 1 && layout.broadcast).then_some(total)
    }

    /// 判断指定窗格是否处于锁定保护状态（拒绝外部 IPC 写入）。
    pub(crate) fn is_pane_locked(&self, id: u16) -> bool {
        self.tabs_state.pane_ui.locked_panes.contains(&id)
    }

    /// 判断当前活动窗格是否已锁定。
    pub(crate) fn active_pane_locked(&self) -> bool {
        self.tabs_state.tabs
            .get(self.tabs_state.active)
            .is_some_and(|t| self.tabs_state.pane_ui.locked_panes.contains(&t.id))
    }

    /// 切换指定窗格的锁定保护状态。
    pub(crate) fn toggle_lock_pane(&mut self, id: u16) {
        if !self.tabs_state.pane_ui.locked_panes.remove(&id) {
            self.tabs_state.pane_ui.locked_panes.insert(id);
        }
        self.invalidate_agent_panel_cache();
        self.request_redraw();
    }

    /// 切换当前活动窗格的锁定保护状态（`⇧⌘L`）。
    pub(crate) fn toggle_lock_active_pane(&mut self) {
        if let Some(id) = self.tabs_state.tabs.get(self.tabs_state.active).map(|t| t.id) {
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
        Self::flash_alpha(&self.tabs_state.pane_ui.external_writes, id, EXTERNAL_WRITE_FLASH)
    }

    /// 返回指定窗格终端响铃视觉闪烁的当前不透明度（0.0–1.0）。
    pub(crate) fn bell_flash_alpha(&self, id: u16) -> f32 {
        Self::flash_alpha(&self.tabs_state.pane_ui.bell_flashes, id, BELL_FLASH)
    }


    /// 返回正在运行的窗格用于关闭确认提示的统一标题（复用 `resolve_agent_pane_heading`）。
    pub(super) fn busy_pane_confirm_title(&self, pane: &TermTab) -> Option<String> {
        let proc_name = ipc_ops::pane_effective_busy(pane)?;
        let agent = self
            .pane_agent_snapshot(pane.id)
            .and_then(|s| s.agent_name.as_deref())
            .or_else(|| {
                ipc_ops::pane_agent_info_with_custom(pane, &self.prefs_state.prefs.custom_agents)
                    .map(|(_, name)| name)
            });
        Some(agent_panel::resolve_agent_pane_heading(agent, &pane.title, proc_name).to_owned())
    }

    /// 请求关闭当前窗口；若仍有程序在运行且启用了关闭前确认，则弹出窗口内确认浮层。
    pub fn request_close_window(&mut self) {
        if self.window_host.flags.is_settings_window {
            self.flush_pending_config_saves();
            self.window_host.flags.should_close = true;
            return;
        }
        if self.window_host.flags.is_quick_terminal {
            #[cfg(target_os = "macos")]
            if let Some(window) = &self.window_host.window {
                crate::macos::hide_quick_window(
                    window,
                    false,
                    self.prefs_state.prefs.quick_terminal_position,
                    self.prefs_state.prefs.quick_terminal_animate,
                );
            }
            #[cfg(target_os = "macos")]
            self.set_quick_hidden(true);
            return;
        }
        // `herdr-core` 与内置 `pty-daemon` 托管的窗格在关闭窗口时仅断开附加，进程会在后台继续保活，
        // 因此仅非保活的本地前台进程会因关窗被终止并需要确认。
        self.sync_agent_snapshots();
        let (local_busy, kept_busy) = if self.window_host.flags.crashed {
            (Vec::new(), 0)
        } else {
            split_busy_panes(self.tabs_state.tabs.iter().flat_map(|t| t.panes()).map(|p| {
                let kept_by_daemon = self.transport_state.daemon_pool.pane_sessions.contains_key(&p.id)
                    && self.should_keep_daemon_pane_on_close(p);
                (kept_by_daemon, self.busy_pane_confirm_title(p))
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
            } else if self.prefs_state.prefs.local_keep_alive
                == settings::prefs::LocalKeepAlive::Off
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
        self.window_host.flags.should_close = true;
    }

    /// 关闭当前活动终端窗格；若为标签内最后一个窗格则关闭整个标签。
    pub fn close_active_pane(&mut self) {
        let Some(id) = self.tabs_state.tabs.get(self.tabs_state.active).map(|t| t.id) else {
            if self.window_host.flags.is_quick_terminal {
                #[cfg(target_os = "macos")]
                if let Some(window) = &self.window_host.window {
                    crate::macos::hide_quick_window(
                        window,
                        false,
                        self.prefs_state.prefs.quick_terminal_position,
                        self.prefs_state.prefs.quick_terminal_animate,
                    );
                }
                #[cfg(target_os = "macos")]
                self.set_quick_hidden(true);
            } else {
                self.window_host.flags.should_close = true;
            }
            return;
        };
        self.close_pane_with_confirm(id);
    }

    /// 关闭指定终端窗格（有前台进程且未关闭二次确认时先弹出确认框）。
    pub(super) fn close_pane_with_confirm(&mut self, id: u16) {
        if !self.window_host.flags.crashed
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
        let Some(tab) = self.tabs_state.tabs.get(index) else {
            return;
        };
        let ids: Vec<u16> = tab.panes().map(|p| p.id).collect();
        let busy: Vec<String> = if self.window_host.flags.crashed {
            Vec::new()
        } else {
            tab.panes()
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
        let Some(index) = self.tab_index_for_pane(id) else {
            // `!self.window_host.flags.ready` 期间通过 IPC 预分配但尚未落地的窗格：直接取消待启动项并回收代理。
            self.tabs_state.session_lifecycle.pending_spawns.retain(|req| req.id != Some(id));
            return;
        };
        let had_output = self.pane_by_id(id).is_some_and(|p| p.output.is_some());
        let saved_daemon = self.pane_by_id(id).and_then(|p| p.saved_daemon.clone());
        self.transport_state.paste_state.pane_ssh.remove(&id);
        self.discard_inline_agent_for_pane(id);
        // 先将窗格从 `self.tabs_state.tabs` 移除，再发关闭/清理并释放空闲传输，
        // 防止期间排空的 `SessionCreated` 看到窗格仍在 `self.tabs_state.tabs` 中而误写回 `pane_sessions`。
        let (mut all, at) = take_group(&mut self.tabs_state.tabs, index);
        if let Some(pos) = all.iter().position(|t| t.id == id) {
            let removed = all.remove(pos);
            if all.is_empty() {
                if self.tabs_state.session_lifecycle.closed_tabs.len() >= 10 {
                    self.tabs_state.session_lifecycle.closed_tabs.remove(0);
                }
                self.tabs_state.session_lifecycle.closed_tabs.push(removed.cwd);
                if index < self.tabs_state.split_layouts.len() {
                    self.tabs_state.split_layouts.remove(index);
                }
                self.tabs_state.active = adjust_active_after_tab_removed(self.tabs_state.active, index, self.tabs_state.tabs.len());
            } else {
                let next_at = if pos < at {
                    at - 1
                } else {
                    at.min(all.len() - 1)
                };
                put_group(&mut self.tabs_state.tabs, index, all, next_at);
                if let Some(layout) = self.tabs_state.split_layouts.get_mut(index) {
                    layout.remove_pane(id);
                }
            }
        }
        self.kill_or_close_pane_transport(id, had_output, saved_daemon.as_ref());
        self.cleanup_pane_metadata(id);
        if let Some(active_pane_id) = self.tabs_state.tabs.get(self.tabs_state.active).map(|t| t.id) {
            self.spawn_deferred_tab_for_pane(active_pane_id);
        }
        self.invalidate_agent_panel_cache();
        if !self.handle_empty_tabs_after_removal() {
            self.sync_terminal_sizes();
            self.restore_inline_agent_for_active_pane();
            self.mark_state_dirty();
        }
        self.request_redraw();
    }

    /// 移除标签后若当前窗口已无剩余标签且无待启动任务，处理下拉终端隐藏补建或普通窗口关闭；
    /// 返回 `true` 表示已按空窗口收尾，无需再同步尺寸或恢复行内 Agent。
    pub(in crate::app) fn handle_empty_tabs_after_removal(&mut self) -> bool {
        if !self.tabs_state.tabs.is_empty() || !self.tabs_state.session_lifecycle.pending_spawns.is_empty() {
            return false;
        }
        if self.window_host.flags.is_quick_terminal {
            #[cfg(target_os = "macos")]
            if let Some(window) = &self.window_host.window {
                crate::macos::hide_quick_window(
                    window,
                    false,
                    self.prefs_state.prefs.quick_terminal_position,
                    self.prefs_state.prefs.quick_terminal_animate,
                );
            }
            #[cfg(target_os = "macos")]
            self.set_quick_hidden(true);
            self.new_tab(Vec::new());
        } else {
            self.transport_state.client = None;
            self.window_host.flags.ready = false;
            self.window_host.flags.should_close = true;
        }
        true
    }

    /// 切换活动标签。
    pub fn activate_tab(&mut self, index: usize) {
        if index < self.tabs_state.tabs.len() {
            self.finish_rename(true);
            self.stash_inline_agent_for_switch();
            if self.tabs_state.agent_panel.pending_payload.is_some() {
                self.cancel_agent_pick();
            } else if self.focus == Focus::AgentPanel {
                self.set_focus(Focus::Terminal);
            }
            self.ime.preedit.clear();
            self.ime.preedit_cursor = None;
            self.ime.field_preedit.clear();
            self.clear_main_hover();
            self.tabs_state.header_state.hover_state.hover_link_key = None;
            self.dismiss_tooltip();
            self.tabs_state.active = index;
            let pane_id = self.tabs_state.tabs[index].id;
            self.spawn_deferred_tab_for_pane(pane_id);
            self.mark_pane_seen(pane_id);
            if self
                .tabs_state.search_state.find
                .as_ref()
                .is_some_and(|f| f.tab != self.tabs_state.tabs[index].id)
            {
                self.close_find();
            }
            self.sync_terminal_sizes();
            self.send_visible_credits();
            // 传输恢复后回到此前未能拉取缺失历史的标签时，允许再次请求（`requested` 仅在真正发出请求后置位）。
            self.fetch_missing_history_for(pane_id);
            self.restore_inline_agent_for_active_pane();
            self.mark_state_dirty();
            self.request_redraw();
        }
    }

    /// 循环切换标签。
    pub fn cycle_tab(&mut self, forward: bool) {
        let n = self.tabs_state.tabs.len();
        if n > 1 {
            let next = if forward {
                (self.tabs_state.active + 1) % n
            } else {
                (self.tabs_state.active + n - 1) % n
            };
            self.activate_tab(next);
        }
    }

    /// 在当前标签的拆分窗格间切换焦点。
    pub fn cycle_pane(&mut self, forward: bool) {
        let Some(tab) = self.tabs_state.tabs.get(self.tabs_state.active) else {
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
        let Some(tab) = self.tabs_state.tabs.get(self.tabs_state.active) else {
            return;
        };
        if at >= tab.pane_count() || at == tab.pane_at() {
            return;
        }
        self.stash_inline_agent_for_switch();
        let was_zoomed = self
            .tabs_state.split_layouts
            .get_mut(self.tabs_state.active)
            .and_then(|l| l.zoomed.take())
            .is_some();
        let (all, _) = take_group(&mut self.tabs_state.tabs, self.tabs_state.active);
        put_group(&mut self.tabs_state.tabs, self.tabs_state.active, all, at);
        if let Some(pane_id) = self.tabs_state.tabs.get(self.tabs_state.active).map(|t| t.id) {
            self.mark_pane_seen(pane_id);
        }
        self.invalidate_agent_panel_cache();
        self.ime.preedit.clear();
        self.ime.preedit_cursor = None;
        self.ime.field_preedit.clear();
        if self.focus == Focus::Find
            && (self
                .tabs_state.search_state.find
                .as_ref()
                .is_some_and(|f| self.tabs_state.tabs.get(self.tabs_state.active).is_some_and(|t| t.id != f.tab))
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
        let Some(tab) = self.tabs_state.tabs.get(index) else {
            return;
        };
        let mut field = TextField::default();
        field.set_text(tab.label());
        field.select_all();
        self.tabs_state.search_state.rename = Some(Box::new((tab.id, field)));
        self.ime.preedit.clear();
        self.ime.preedit_cursor = None;
        self.ime.field_preedit.clear();
        self.set_focus(Focus::Rename);
        self.reset_blink();
        self.request_redraw();
    }

    /// 结束标签重命名（`commit` 为真时应用新名字）。
    pub(super) fn finish_rename(&mut self, commit: bool) {
        let Some(boxed) = self.tabs_state.search_state.rename.take() else {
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
        let Some(tab) = self.tabs_state.tabs.get_mut(self.tabs_state.active) else {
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


    pub(crate) fn pane_by_id(&self, id: u16) -> Option<&TermTab> {
        self.tabs_state.tabs
            .iter()
            .flat_map(|t| t.panes())
            .find(|p| p.id == id)
    }

    /// 返回本窗口内需要关注的窗格候选 `(优先级, tab_idx, pane_id)`：
    /// 3 = Blocked，2 = Error / 失败命令未读，1 = 完成未读。
    fn attention_candidates(&self) -> Vec<(u8, usize, u16)> {
        let mut out = Vec::new();
        for (tab_idx, tab) in self.tabs_state.tabs.iter().enumerate() {
            for pane in tab.split_order() {
                let prio = match ipc_ops::effective_status(pane).map(|s| s.state) {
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
        let cur_pane = self.tabs_state.tabs.get(self.tabs_state.active).map(|t| t.id);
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
        if let Some(at) = self.tabs_state.tabs[tab_idx]
            .split_order()
            .iter()
            .position(|p| p.id == pane_id)
        {
            self.focus_pane(at);
        }
        self.mark_pane_seen(pane_id);
        if let Some(window) = &self.window_host.window {
            window.focus_window();
        }
        self.request_redraw();
        true
    }


    pub(super) fn pane_by_id_mut(&mut self, id: u16) -> Option<&mut TermTab> {
        for tab in &mut self.tabs_state.tabs {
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

/// 按窗格是否由后台守护进程保活拆分忙碌窗格：返回（本地前台进程名列表, 保活忙碌窗格数）。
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

/// 计算移除位于 `removed_index` 的标签页后应保持的 `active` 下标：
/// 若被移除的是活动标签左侧的非活动标签，将 `active` 左移 1 位以保持原活动标签不变。
fn adjust_active_after_tab_removed(
    active: usize,
    removed_index: usize,
    new_len: usize,
) -> usize {
    if new_len == 0 {
        0
    } else if removed_index < active {
        active - 1
    } else {
        active.min(new_len - 1)
    }
}

#[cfg(test)]
mod close_window_tests {
    use super::{adjust_active_after_tab_removed, split_busy_panes};

    #[test]
    fn adjust_active_keeps_same_tab_when_removing_left_tab() {
        // [A, B*, C] -> remove A(0) -> [B*, C], active 应从 1 移到 0
        assert_eq!(adjust_active_after_tab_removed(1, 0, 2), 0);
        // [A, B, C*] -> remove A(0) -> [B, C*], active 应从 2 移到 1
        assert_eq!(adjust_active_after_tab_removed(2, 0, 2), 1);
        // [A, B*, C] -> remove C(2) -> [A, B*], active 保持 1
        assert_eq!(adjust_active_after_tab_removed(1, 2, 2), 1);
        // [A, B*] -> remove B(1) -> [A*], active 夹紧到 0
        assert_eq!(adjust_active_after_tab_removed(1, 1, 1), 0);
        // [A*] -> remove A(0) -> [], active 归 0
        assert_eq!(adjust_active_after_tab_removed(0, 0, 0), 0);
    }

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
    fn only_keep_alive_busy_needs_no_confirm() {
        let (local, kept) = split_busy_panes([(true, Some("a")), (true, Some("b"))]);
        assert!(local.is_empty());
        assert_eq!(kept, 2);
    }
}
