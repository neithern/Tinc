//! 标签页会话快照、持久化保存、跨窗口移动与延迟恢复/创建。

use super::*;

/// 跨窗口移动标签时等待守护进程处理 Detach 的 ACK 上限。
/// 必须同步等待 ACK 后才能返回 `saved_tab`：目标窗口同一 tick 会立刻发 Attach，
/// 若 daemon 先处理 Attach，会因为会话仍归属旧客户端而拒绝（ownership 检查），导致回退新 Shell。
const DAEMON_DETACH_ACK_TIMEOUT: Duration = Duration::from_secs(2);

/// 向守护进程发出 `Detach` 并同步等待匹配 `request_id` 的 `Ack`（best-effort：错误由调用方忽略）。
fn detach_daemon_for_move(
    dc: &tinc_pty::client::DaemonClient,
    session_id: &str,
) -> Result<(), String> {
    dc.detach(session_id, DAEMON_DETACH_ACK_TIMEOUT)
}

/// 会话恢复时 daemon 窗格 Attach 的共享总预算（启动恢复与延迟标签页整批恢复各用一份）。
/// 预算耗尽后尚未附加的窗格直接回退新 Spawn，避免 N 个保活窗格 × 2s 逐次阻塞；
/// 跨窗口移入（`append_saved_tab`）等正常后续 Attach 仍沿用单次 2s 上限。
const RESTORE_ATTACH_TOTAL_BUDGET: Duration = Duration::from_secs(2);

impl TincApp {
    /// 标记会话状态已变更，延迟防抖后自动写回 `state.json`（防强杀/断电丢失工作区）。
    pub(crate) fn mark_state_dirty(&mut self) {
        if self.window_host.flags.is_settings_window || self.tabs_state.tabs.is_empty() {
            return;
        }
        self.runtime_caches.timers.state_save_due = Some(Instant::now() + STATE_SAVE_DELAY);
    }

    /// 采集当前窗口的会话快照（运行期防抖保存，保留存活 daemon 会话以防崩溃丢恢复）。
    pub(crate) fn snapshot_state(&mut self) -> Option<state::SavedWindow> {
        self.snapshot_window(SnapshotMode::Runtime)
    }

    /// 查找尚未完成错峰附加的后台标签窗格所记录的 `(daemon_session, daemon_socket)`。
    fn deferred_daemon_session(&self, pane_id: u16) -> Option<(&str, Option<&str>)> {
        for batch in &self.tabs_state.session_lifecycle.deferred_tab_spawns {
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
        let hp = self.transport_state.hc_runtime.panes.get(&pane.id);
        let hc_addr = hp.filter(|h| !h.addr.is_empty()).map(|h| h.addr.clone());
        let hc_attached = hp.is_some_and(|h| h.mode == hc::HcMode::Attached);
        // 跨窗口移动与重启恢复共用同一快照：保留 SSH 复用会话与显式启动命令，
        // 否则移动后的 SSH 标签会退化为本地路径粘贴/默认 Shell。
        let ssh = if hc_addr.is_some() {
            None
        } else {
            self.transport_state.paste_state.pane_ssh.get(&pane.id).map(|session| state::SavedSshSession {
                ssh_args: session.ssh_args.clone(),
                display_host: session.display_host.clone(),
                control_path: session.control_path.clone(),
            })
        };
        let (daemon_session, daemon_socket) = if hc_addr.is_some() {
            (None, None)
        } else if let Some((sid, sock)) = self.transport_state.daemon_pool.pane_sessions.get(&pane.id) {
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
                    self.transport_state.hc_runtime.config.local_keep_alive != hc::LocalKeepAlive::Off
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
            share: 1.0,
            hc: hc_addr,
            hc_attached,
            daemon_session,
            daemon_socket,
            output: pane.output.clone(),
            locked: self.tabs_state.pane_ui.locked_panes.contains(&pane.id),
            tag: self.tabs_state.pane_ui.pane_tags.get(&pane.id).cloned(),
            shell: pane.shell.clone(),
            remote_target: pane.remote_target.as_ref().map(|t| t.as_str().to_owned()),
            ssh,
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
            .tabs_state.split_layouts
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
        self.runtime_caches.timers.state_save_due = None;
        if self.window_host.flags.is_settings_window {
            return None;
        }
        // 先排空待处理的 `SessionCreated`，确保刚启动的保活窗格在快照与清理阶段一致可见。
        self.drain_daemon_ctrl_events();
        // 下拉终端位置由屏幕与停靠设置决定，不记录窗口框架。
        let window = if self.window_host.flags.is_quick_terminal {
            None
        } else {
            self.window_frame_now()
        };
        // 窗口尚在等待首轮 `Hello` 恢复标签时，沿用未消费的 `restore_state`，避免中途退出清空标签。
        if self.tabs_state.tabs.is_empty()
            && let Some(mut pending) = self.tabs_state.session_lifecycle.restore_state.as_deref().cloned()
            && !pending.tabs.is_empty()
        {
            if window.is_some() {
                pending.window = window;
            }
            return Some(pending);
        }
        let saved_tabs: Vec<state::SavedTab> = self
            .tabs_state.tabs
            .iter()
            .enumerate()
            .map(|(ti, tab)| self.snapshot_tab(ti, tab, mode))
            .collect();
        let agent_sidebar_width = ((self.tabs_state.agent_panel.width - agent_panel::DEFAULT_SIDEBAR_WIDTH).abs() > 0.5)
            .then_some(self.tabs_state.agent_panel.width);
        Some(state::SavedWindow {
            window,
            active: self.tabs_state.active.min(saved_tabs.len().saturating_sub(1)),
            agent_sidebar_open: self.tabs_state.agent_panel.open,
            agent_sidebar_width,
            tabs: saved_tabs,
        })
    }

    /// 通知外壳汇总所有窗口状态并写回 `state.json`。
    pub fn save_state(&mut self) {
        self.runtime_caches.timers.state_save_due = None;
        if self.window_host.flags.is_settings_window {
            return;
        }
        self.window_host.shell.save_state();
    }


    pub(in crate::app) fn restore_session_tabs(&mut self) {
        if !self.window_host.flags.ready || self.transport_state.client.is_none() {
            return;
        }
        let Some(saved) = self.tabs_state.session_lifecycle.restore_state.take() else {
            return;
        };
        if saved.tabs.is_empty() {
            return;
        }
        if !self.window_host.flags.is_quick_terminal {
            self.tabs_state.agent_panel
                .restore_layout(saved.agent_sidebar_open, saved.agent_sidebar_width);
        }
        let scrollback = self.config.terminal_scrollback.unwrap_or(SCROLLBACK);
        let integration = integration_dir(&self.config);
        let fallback_cwd = self.terminal_start_dir();
        let (program, args) = self.spawn_shell(None);
        let body = self.body_rect();
        let default_size = self.default_grid_size();
        let needs_hc = self.transport_state.hc_runtime.config.backend == hc::TerminalBackend::HerdrCore
            || saved
                .tabs
                .iter()
                .flat_map(|t| t.panes.iter())
                .any(|p| p.hc.is_some());
        let hc_ready = if needs_hc {
            let ready = hc::is_available(&self.transport_state.hc_runtime.config);
            self.transport_state.hc_runtime.available = ready;
            ready
        } else {
            self.transport_state.hc_runtime.available
        };
        let active_tab_idx = saved.active.min(saved.tabs.len().saturating_sub(1));
        // 本次恢复的全部 daemon Attach 共享同一截止时刻（含活动标签内多个分屏窗格）。
        let attach_deadline = Some(Instant::now() + RESTORE_ATTACH_TOTAL_BUDGET);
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
                attach_deadline,
            );
        }
        if !self.tabs_state.session_lifecycle.deferred_tab_spawns.is_empty() {
            self.runtime_caches.timers.deferred_tab_spawn_at = Some(Instant::now() + DEFERRED_TAB_SPAWN_INTERVAL);
        }
        if !self.tabs_state.tabs.is_empty() {
            self.tabs_state.active = saved.active.min(self.tabs_state.tabs.len() - 1);
            self.invalidate_agent_panel_cache();
            self.sync_terminal_sizes();
            if self.tabs_state.session_lifecycle.deferred_tab_spawns.is_empty() {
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
        attach_deadline: Option<Instant>,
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
                self.tabs_state.pane_ui.locked_panes.insert(id);
            }
            if let Some(tag) = saved_pane
                .tag
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                self.tabs_state.pane_ui.pane_tags.insert(id, tag.to_owned());
            }
            let is_active_pane = is_active_tab && pane_idx == active_pane_idx;
            let cwd = resolve_local_cwd(saved_pane.cwd.as_bytes(), fallback_cwd);
            let cwd_str = String::from_utf8_lossy(&cwd).into_owned();
            let (pane_program, pane_args) = match saved_pane.shell.as_deref() {
                Some(label) => self.spawn_shell(terminal::command_words(label)),
                None => (program.clone(), args.to_vec()),
            };
            let pane_shell = saved_pane.shell.clone();
            let pane_remote_target = saved_pane.remote_target.clone();
            let saved_ssh = saved_pane.ssh.clone();
            let has_saved_hc = saved_pane.hc.is_some();
            let mut pane = TermTab::new(id, size);
            pane.cwd = cwd.clone();
            pane.name = saved_tab.name.clone();
            pane.shell = pane_shell;
            pane.remote_target = pane_remote_target.as_deref().map(winc_backend::Target::new);
            if let Some(addr) = saved_pane.hc.as_deref()
                && hc_ready
            {
                if allow_defer
                    && is_active_pane
                    && let Some((target, _)) = &mut self.tabs_state.session_lifecycle.welcome_replay
                {
                    *target = Some(id);
                }
                let mode = if saved_pane.hc_attached {
                    hc::HcMode::Attached
                } else {
                    hc::HcMode::Owned
                };
                let generation = self.next_hc_generation();
                self.transport_state.hc_runtime.panes
                    .insert(id, hc::HcPane::restoring(addr.to_owned(), mode, generation));
                if immediate {
                    hc::spawn_restore_check(
                        self.transport_state.hc_runtime.config.clone(),
                        id,
                        generation,
                        addr.to_owned(),
                        cwd_str,
                        self.transport_state.hc_runtime.tx.clone(),
                        Arc::clone(&self.window_host.wake),
                    );
                } else {
                    tab_deferred.push(DeferredPaneSpawn::Hc {
                        pane_id: id,
                        generation,
                        addr: addr.to_owned(),
                        cwd_str,
                    });
                }
            } else if immediate {
                let output_name = self.restore_or_spawn_local_pane(
                    id,
                    size,
                    saved_pane.daemon_session.as_deref(),
                    saved_pane.daemon_socket.as_deref(),
                    saved_pane.output.as_deref(),
                    pane_program,
                    pane_args,
                    cwd,
                    scrollback,
                    integration.clone(),
                    is_active_pane,
                    attach_deadline,
                );
                pane.output = output_name;
            } else {
                tab_deferred.push(DeferredPaneSpawn::Local {
                    pane_id: id,
                    program: pane_program,
                    args: pane_args,
                    cwd,
                    scrollback,
                    integration: integration.clone(),
                    output_saved: saved_pane.output.clone(),
                    daemon_session: saved_pane.daemon_session.clone(),
                    daemon_socket: saved_pane.daemon_socket.clone(),
                    is_active_pane,
                });
                pane.output = saved_pane.output.clone();
            }
            // 仅对非 hc 窗格恢复 SSH 复用会话；旧版 `state.json` 无该字段时为 `None`。
            if !has_saved_hc && let Some(ssh) = saved_ssh {
                self.transport_state.paste_state.pane_ssh.insert(
                    id,
                    paste::SshSession {
                        ssh_args: ssh.ssh_args,
                        display_host: ssh.display_host,
                        control_path: ssh.control_path,
                    },
                );
            }
            panes.push(pane);
        }
        let index = if respect_pin_order && layout.pinned {
            self.tabs_state.split_layouts.iter().take_while(|l| l.pinned).count()
        } else {
            self.tabs_state.tabs.len()
        };
        put_group(&mut self.tabs_state.tabs, index, panes, saved_tab.pane_at);
        self.tabs_state.split_layouts.insert(index, layout);
        if !tab_deferred.is_empty() {
            self.tabs_state.session_lifecycle.deferred_tab_spawns.push_back(DeferredTabSpawn {
                pane_ids,
                panes: tab_deferred,
            });
        }
        Some(index)
    }

    /// 判断当前窗口是否已就绪，可安全接收跨窗口移入的标签页。
    pub(crate) fn can_accept_moved_tab(&self) -> bool {
        self.window_host.flags.ready && self.transport_state.client.is_some()
    }

    /// 将单个标签页（含分屏树与保活会话指针）从当前窗口剥离以便移动到另一窗口：
    /// - 对 `pty-daemon` 与 `herdr-core` 窗格仅剥离句柄而不终止后台进程，使目标窗口可无缝重新附加；
    /// - 若剥离后当前窗口无剩余标签，则自动关闭当前普通窗口（或隐藏下拉终端并补建新标签）。
    pub(crate) fn detach_tab_for_move(&mut self, tab_idx: usize) -> Option<state::SavedTab> {
        let saved = {
            let tab = self.tabs_state.tabs.get(tab_idx)?;
            self.snapshot_tab(tab_idx, tab, SnapshotMode::Runtime)
        };
        let pane_ids: Vec<u16> = self.tabs_state.tabs[tab_idx].panes().map(|p| p.id).collect();
        if self
            .tabs_state.search_state.rename
            .as_deref()
            .is_some_and(|(id, _)| pane_ids.contains(id))
        {
            self.tabs_state.search_state.rename = None;
            if self.focus == Focus::Rename {
                self.set_focus(Focus::Terminal);
            }
        }
        if self
            .tabs_state.search_state.find
            .as_ref()
            .is_some_and(|f| pane_ids.contains(&f.tab))
        {
            self.close_find();
        }
        for &id in &pane_ids {
            self.transport_state.paste_state.pane_ssh.remove(&id);
            self.tabs_state.pane_ui.dsh_seen_tool_blocks.retain(|&(pane, _)| pane != id);
            self.discard_inline_agent_for_pane(id);
            let had_daemon = if let Some((session_id, sock_str)) =
                self.transport_state.daemon_pool.pane_sessions.remove(&id)
            {
                let sock = PathBuf::from(&sock_str);
                if let Some(dc) = self.daemon_client_for_socket(&sock) {
                    // 阻塞至 Detach ACK（最长 [`DAEMON_DETACH_ACK_TIMEOUT`]），确保目标窗口随后发出的
                    // Attach 不会抢在 Detach 之前到达而被 daemon 拒绝；失败/超时仍按原样继续移动。
                    let _ = detach_daemon_for_move(dc, &session_id);
                }
                true
            } else {
                false
            };
            let had_hc = self.transport_state.hc_runtime.panes.remove(&id).is_some();
            if !had_daemon && !had_hc {
                self.send_to_pane_transport(id, &ToHelper::Close { tab: id });
            }
            self.transport_state.daemon_pool.pane_routes.remove(&id);
            self.cleanup_pane_metadata(id);
        }
        let _ = take_group(&mut self.tabs_state.tabs, tab_idx);
        if tab_idx < self.tabs_state.split_layouts.len() {
            self.tabs_state.split_layouts.remove(tab_idx);
        }
        self.tabs_state.active = adjust_active_after_tab_removed(self.tabs_state.active, tab_idx, self.tabs_state.tabs.len());
        self.tabs_state.session_lifecycle.deferred_tab_spawns
            .retain(|batch| !batch.pane_ids.iter().any(|id| pane_ids.contains(id)));
        self.release_idle_daemon_transports();
        if let Some(active_pane_id) = self.tabs_state.tabs.get(self.tabs_state.active).map(|t| t.id) {
            self.spawn_deferred_tab_for_pane(active_pane_id);
        }
        self.invalidate_agent_panel_cache();
        if !self.handle_empty_tabs_after_removal() {
            self.sync_terminal_sizes();
            self.restore_inline_agent_for_active_pane();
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
            let ready = hc::is_available(&self.transport_state.hc_runtime.config);
            self.transport_state.hc_runtime.available = ready;
            ready
        } else {
            self.transport_state.hc_runtime.available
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
            None,
        ) {
            if activate {
                self.tabs_state.active = index;
            } else if index <= self.tabs_state.active {
                self.tabs_state.active += 1;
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
        attach_deadline: Option<Instant>,
    ) -> Option<String> {
        let attached_daemon = daemon_session.is_some_and(|sid| {
            self.try_attach_daemon_pane(pane_id, sid, daemon_socket, size, attach_deadline)
        });
        if attached_daemon {
            return None;
        }
        let (output_name, replay_path, record) = match self.start_pane_output_deferred(output_saved) {
            Some((out, path)) => (Some(out.name), path, Some(out.record)),
            None => (None, None, None),
        };
        let welcome = if is_active_pane {
            self.take_welcome_replay_for(pane_id)
        } else {
            Vec::new()
        };
        let env = local_env(&self.config, self.window_host.window_key, pane_id);
        let mut spawn_msg = ToHelper::Spawn {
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
            replay: Vec::new(),
            record,
        };
        if let Some(path) = replay_path {
            // 有崩溃回放：先规划好 Spawn，后台读完再经 ReplayReady 发出，避免首帧前阻塞主线程读盘。
            self.defer_replay_spawn(pane_id, spawn_msg, welcome, path);
            return output_name;
        }
        if let ToHelper::Spawn { replay, .. } = &mut spawn_msg {
            replay.extend_from_slice(&welcome);
        }
        self.spawn_local_on_routed_transport(pane_id, &spawn_msg);
        output_name
    }

    /// 执行单个延迟后台标签页内全部窗格的 PTY/`hc` 拉起（已关闭的窗格自动跳过）。
    fn execute_deferred_tab_spawn(&mut self, batch: DeferredTabSpawn) {
        // 延迟标签页恢复时同样按整批共享预算，避免多窗格逐个 2s 阻塞。
        let attach_deadline = Some(Instant::now() + RESTORE_ATTACH_TOTAL_BUDGET);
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
                        attach_deadline,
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
                        self.transport_state.hc_runtime.config.clone(),
                        pane_id,
                        generation,
                        addr,
                        cwd_str,
                        self.transport_state.hc_runtime.tx.clone(),
                        Arc::clone(&self.window_host.wake),
                    );
                    spawned_any = true;
                }
            }
        }
        if spawned_any {
            self.sync_terminal_sizes();
        }
        if self.tabs_state.session_lifecycle.deferred_tab_spawns.is_empty() {
            self.release_idle_daemon_transports();
        }
    }

    /// 当用户或 IPC 切换/访问尚未拉起的后台标签页时，立即优先拉起该标签页的全部窗格。
    pub(in crate::app) fn spawn_deferred_tab_for_pane(&mut self, pane_id: u16) -> bool {
        let Some(batch) = pop_deferred_tab_for_pane(&mut self.tabs_state.session_lifecycle.deferred_tab_spawns, pane_id) else {
            return false;
        };
        if self.tabs_state.session_lifecycle.deferred_tab_spawns.is_empty() {
            self.runtime_caches.timers.deferred_tab_spawn_at = None;
        }
        self.execute_deferred_tab_spawn(batch);
        true
    }

    /// 轮询后台标签页错峰拉起队列：每隔 [`DEFERRED_TAB_SPAWN_INTERVAL`] 拉起 1 个后台标签页。
    pub(in crate::app) fn poll_deferred_tab_spawns(&mut self, now: Instant) -> Option<Instant> {
        if self.tabs_state.session_lifecycle.deferred_tab_spawns.is_empty() {
            self.runtime_caches.timers.deferred_tab_spawn_at = None;
            return None;
        }
        self.transport_state.client.as_ref()?;
        let at = self
            .runtime_caches.timers
            .deferred_tab_spawn_at
            .unwrap_or_else(|| now + DEFERRED_TAB_SPAWN_INTERVAL);
        if now >= at {
            if let Some(batch) = self.tabs_state.session_lifecycle.deferred_tab_spawns.pop_front() {
                self.execute_deferred_tab_spawn(batch);
            }
            if self.tabs_state.session_lifecycle.deferred_tab_spawns.is_empty() {
                self.runtime_caches.timers.deferred_tab_spawn_at = None;
                None
            } else {
                let next = now + DEFERRED_TAB_SPAWN_INTERVAL;
                self.runtime_caches.timers.deferred_tab_spawn_at = Some(next);
                Some(next)
            }
        } else {
            self.runtime_caches.timers.deferred_tab_spawn_at = Some(at);
            Some(at)
        }
    }

    /// 解析 `terminal.start_folder` 配置的默认启动目录（无效或不存在时返回空，回退为主目录）。
    pub(in crate::app) fn terminal_start_dir(&self) -> Vec<u8> {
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

    pub(in crate::app) fn flush_spawns(&mut self) {
        if !self.window_host.flags.ready || self.transport_state.client.is_none() || self.tabs_state.session_lifecycle.pending_spawns.is_empty() {
            return;
        }
        // IPC 新建标签/分屏等路径也会经此切换活动标签或窗格：先暂存活动行内草稿，
        // 全部拉起后按新的活动窗格恢复，避免草稿随活动窗格变化被隐藏或丢弃。
        self.stash_inline_agent_for_switch();
        let scrollback = self.config.terminal_scrollback.unwrap_or(SCROLLBACK);
        let integration = integration_dir(&self.config);
        let pending = std::mem::take(&mut self.tabs_state.session_lifecycle.pending_spawns);
        let body = self.body_rect();
        for req in pending {
            let id = req.id.unwrap_or_else(|| self.alloc_pane_id());
            let size = req
                .split_into
                .and_then(|(parent_id, axis)| {
                    let index = self.tab_index_for_pane(parent_id)?;
                    let rect = self
                        .tabs_state.split_layouts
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
                if let Some((target @ None, _)) = &mut self.tabs_state.session_lifecycle.welcome_replay {
                    *target = Some(id);
                }
                let generation = self.next_hc_generation();
                self.transport_state.hc_runtime.panes
                    .insert(id, hc::HcPane::starting(hc::HcMode::Owned, generation));
                hc::spawn_start(
                    self.transport_state.hc_runtime.config.clone(),
                    id,
                    generation,
                    String::from_utf8_lossy(&cwd).into_owned(),
                    None,
                    self.config.terminal_shell_integration != Some(false),
                    self.window_host.window_key,
                    self.transport_state.hc_runtime.tx.clone(),
                    Arc::clone(&self.window_host.wake),
                );
                (None, None)
            } else {
                let output = self.start_pane_output(None);
                let (output_name, mut replay, record) = match output {
                    Some(out) => (Some(out.name), out.replay, Some(out.record)),
                    None => (None, Vec::new(), None),
                };
                replay.extend_from_slice(&self.take_welcome_replay_for(id));
                let mut env = local_env(&self.config, self.window_host.window_key, id);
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
                self.transport_state.paste_state.pane_ssh.insert(id, session);
            }
            if let Some(tag) = req.tag.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                self.tabs_state.pane_ui.pane_tags.insert(id, tag.to_owned());
            }
            let mut tab = TermTab::new(id, size);
            tab.cwd = cwd;
            tab.shell = explicit_label;
            tab.output = output_name;
            tab.remote_target = remote_target;
            if let Some((parent_id, axis)) = req.split_into
                && let Some(index) = self.tab_index_for_pane(parent_id)
                && self.tabs_state.tabs[index].pane_count() < MAX_PANES_PER_TAB
                && self
                    .tabs_state.split_layouts
                    .get(index)
                    .is_none_or(|l| l.check_split_axis_in(body, parent_id, axis).is_ok())
            {
                insert_pane(&mut self.tabs_state.tabs, index, tab);
                if let Some(layout) = self.tabs_state.split_layouts.get_mut(index) {
                    layout.split_pane(parent_id, id, axis);
                } else {
                    self.tabs_state.split_layouts.push(TabLayout::single(id));
                }
                self.tabs_state.active = index;
            } else {
                self.tabs_state.tabs.push(tab);
                self.tabs_state.split_layouts.push(TabLayout::single(id));
                self.tabs_state.active = self.tabs_state.tabs.len() - 1;
            }
        }
        self.invalidate_agent_panel_cache();
        self.sync_terminal_sizes();
        if self.focus == Focus::Find && self.find_bar_rect().is_none() {
            self.set_focus(Focus::Terminal);
        }
        self.restore_inline_agent_for_active_pane();
        self.mark_state_dirty();
    }
}

#[cfg(test)]
mod move_metadata_tests {
    use super::*;

    #[test]
    fn saved_shell_label_roundtrips_ssh_launch_command() {
        let args: Vec<String> = [
            "-o",
            "ControlMaster=auto",
            "-o",
            "ControlPath=/tmp/tinc-ssh-501/%C",
            "-o",
            "ControlPersist=no",
            "-p",
            "2222",
            "-i",
            "/Users/me/My Keys/id_ed25519",
            "--",
            "deploy@prod.example.com",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect();
        let label = terminal::format_command_words("ssh", &args);
        let (program, parsed) = terminal::command_words(&label).expect("label must parse back");
        assert_eq!(program, "ssh");
        assert_eq!(parsed, args, "SSH command survives SavedPane.shell roundtrip");
    }

    #[test]
    fn saved_shell_label_roundtrips_quoted_agent_command() {
        let args: Vec<String> = ["--model", "claude-4 sonnet"]
            .into_iter()
            .map(str::to_owned)
            .collect();
        let label = terminal::format_command_words("/opt/bin/codex", &args);
        let (program, parsed) = terminal::command_words(&label).expect("label must parse back");
        assert_eq!(program, "/opt/bin/codex");
        assert_eq!(parsed, args);
    }

    #[cfg(unix)]
    #[test]
    fn daemon_detach_ack_is_awaited_before_move_returns() {
        use std::io::{Read, Write};
        use std::net::Shutdown;
        use std::os::unix::net::UnixListener;
        use std::sync::mpsc;
        use tinc_pty::protocol::{
            CtrlRequest, CtrlResponse, FrameDecoder, RawFrame, decode_ctrl_request,
            encode_ctrl_response,
        };

        let dir = std::env::temp_dir().join(format!("tinc-detach-ack-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let sock = dir.join("daemon.sock");
        let listener = UnixListener::bind(&sock).unwrap();
        let (seen_tx, seen_rx) = mpsc::channel::<String>();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept test client");
            stream
                .set_read_timeout(Some(Duration::from_secs(3)))
                .unwrap();
            let mut decoder = FrameDecoder::default();
            let mut buf = [0u8; 4096];
            let mut acked = false;
            while !acked {
                let n = match stream.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => n,
                };
                decoder.push(&buf[..n]);
                while let Ok(Some(frame)) = decoder.next_frame() {
                    let RawFrame::Ctrl(payload) = frame else {
                        continue;
                    };
                    let Ok(CtrlRequest::Detach {
                        session_id,
                        request_id,
                    }) = decode_ctrl_request(&payload)
                    else {
                        continue;
                    };
                    seen_tx.send(session_id).unwrap();
                    // 模拟 daemon 处理 Detach 的延迟：ACK 只能在延迟之后到达客户端。
                    std::thread::sleep(Duration::from_millis(80));
                    let mut out = Vec::new();
                    encode_ctrl_response(
                        &CtrlResponse::Ack {
                            request_id,
                            ok: true,
                            reason: None,
                        },
                        &mut out,
                    )
                    .unwrap();
                    stream.write_all(&out).unwrap();
                    stream.flush().unwrap();
                    acked = true;
                    break;
                }
            }
            let _ = stream.shutdown(Shutdown::Both);
        });

        let dc = tinc_pty::client::DaemonClient::connect_socket(&sock).expect("connect fake daemon");
        let started = Instant::now();
        detach_daemon_for_move(&dc, "sess-move-1").expect("detach must be acknowledged");
        let elapsed = started.elapsed();
        assert!(
            elapsed >= Duration::from_millis(60),
            "detach returned before delayed Ack: {elapsed:?}"
        );
        assert_eq!(
            seen_rx.recv_timeout(Duration::from_secs(1)).expect("detach request seen"),
            "sess-move-1"
        );
        drop(dc);
        server.join().expect("fake daemon thread");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
