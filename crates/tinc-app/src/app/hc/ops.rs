//! `herdr-core`（`hc`）后端接入、远端机器/会话选择器与 `ssh://` 打开逻辑。

use crate::i18n::tr;
use super::*;

impl TincApp {
    pub(super) fn next_hc_generation(&mut self) -> u64 {
        self.transport_state.hc_runtime.next_gen = self.transport_state.hc_runtime.next_gen.wrapping_add(1).max(1);
        self.transport_state.hc_runtime.next_gen
    }

    /// 判断新建终端是否应走 `herdr-core` 后端。
    pub(super) fn use_hc_backend(&mut self) -> bool {
        if self.transport_state.hc_runtime.config.backend != hc::TerminalBackend::HerdrCore {
            return false;
        }
        self.transport_state.hc_runtime.available = hc::is_available(&self.transport_state.hc_runtime.config);
        self.transport_state.hc_runtime.available
    }

    /// 在现有窗格内通过直连 `tinc-pty` 管道启动 `hc attach`（严禁嵌套进 `tinc-pty --daemon`）。
    pub(super) fn spawn_hc_attach(&mut self, pane_id: u16, addr: &str, with_history: bool) -> bool {
        let Some(hc_bin) = hc::resolve_hc_bin(&self.transport_state.hc_runtime.config) else {
            return false;
        };
        if !self.ensure_pipe_transport() {
            return false;
        }
        self.transport_state.daemon_pool.pane_sessions.remove(&pane_id);
        self.transport_state.daemon_pool.pane_routes.insert(pane_id, None);
        let scrollback = self.config.terminal_scrollback.unwrap_or(SCROLLBACK);
        let size = self
            .pane_by_id(pane_id)
            .map_or_else(|| self.default_grid_size(), |p| p.size);
        let mut env = local_env(&self.config, self.window_host.window_key, pane_id);
        for kv in &self.transport_state.hc_runtime.config.env {
            if let Some((k, v)) = kv.split_once('=') {
                env.push((k.as_bytes().to_vec(), v.as_bytes().to_vec()));
            }
        }
        let args: Vec<Vec<u8>> = hc::attach_args(addr, with_history)
            .into_iter()
            .map(String::into_bytes)
            .collect();
        let replay = self.take_welcome_replay_for(pane_id);
        self.send_to_pipe(&ToHelper::Spawn {
            tab: pane_id,
            program: Some(hc_bin.into_bytes()),
            args,
            login: false,
            cwd: Vec::new(),
            env,
            scrollback,
            size,
            integration: None,
            banner: Vec::new(),
            replay,
            record: None,
        });
        true
    }

    /// 当 `herdr-core` 启动或恢复失败时，在原窗格平滑回退为本地 Shell。
    pub(super) fn spawn_local_fallback(&mut self, pane_id: u16, cwd: Vec<u8>) {
        let scrollback = self.config.terminal_scrollback.unwrap_or(SCROLLBACK);
        let integration = integration_dir(&self.config);
        let (program, args) = self.spawn_shell(None);
        let env = local_env(&self.config, self.window_host.window_key, pane_id);
        let size = self
            .pane_by_id(pane_id)
            .map_or_else(|| self.default_grid_size(), |p| p.size);
        let replay = self.take_welcome_replay_for(pane_id);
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
            record: None,
        };
        self.spawn_local_on_routed_transport(pane_id, &spawn_msg);
    }

    /// 消费后台 `hc` 线程回传的事件，完成 attach、恢复、重连或回退。
    pub(super) fn poll_hc_events(&mut self) -> bool {
        let mut changed = false;
        while let Ok(ev) = self.transport_state.hc_runtime.rx.try_recv() {
            changed = true;
            match ev {
                hc::HcEvent::Started {
                    pane_id,
                    generation,
                    result,
                } => {
                    let valid = self.ipc_has_pane(pane_id)
                        && self
                            .transport_state.hc_runtime.panes
                            .get(&pane_id)
                            .is_some_and(|hp| hp.generation == generation);
                    if !valid {
                        if let Ok(addr) = result {
                            hc::spawn_kill(self.transport_state.hc_runtime.config.clone(), addr);
                        }
                        continue;
                    }
                    match result {
                        Ok(addr) => {
                            let pending = if let Some(hp) = self.transport_state.hc_runtime.panes.get_mut(&pane_id) {
                                hp.addr = addr.clone();
                                hp.starting = false;
                                hp.lost = false;
                                hp.retry_count = 0;
                                hp.attached_at = Instant::now();
                                std::mem::take(&mut hp.pending_input)
                            } else {
                                Vec::new()
                            };
                            if !self.spawn_hc_attach(pane_id, &addr, false) {
                                self.transport_state.hc_runtime.panes.remove(&pane_id);
                                let cwd = self
                                    .pane_by_id(pane_id)
                                    .map(|p| p.cwd.clone())
                                    .unwrap_or_default();
                                self.spawn_local_fallback(pane_id, cwd);
                            } else if !pending.is_empty() {
                                self.send_input_to_pane(pane_id, pending);
                            }
                            self.sync_terminal_sizes();
                        }
                        Err(msg) => {
                            let removed = self.transport_state.hc_runtime.panes.remove(&pane_id);
                            let pending = removed
                                .as_ref()
                                .map(|hp| hp.pending_input.clone())
                                .unwrap_or_default();
                            let fallback_ssh = removed.and_then(|hp| hp.fallback_ssh);
                            if let Some(ssh_args) = fallback_ssh {
                                self.show_notice_level(
                                    NoticeLevel::Warning,
                                    crate::i18n::tr_fmt!("Herdr 远程启动失败，已回退本地 ssh：{msg}", "Herdr remote launch failed; fell back to local ssh: {msg}"),
                                );
                                let (launch_args, control_path) =
                                    paste::ssh_args_with_control(&ssh_args);
                                let display_host = ssh_args
                                    .iter()
                                    .rev()
                                    .find(|a| !a.starts_with('-'))
                                    .cloned()
                                    .unwrap_or_else(|| "remote".to_owned());
                                self.transport_state.paste_state.pane_ssh.insert(
                                    pane_id,
                                    paste::SshSession {
                                        ssh_args,
                                        display_host: display_host.clone(),
                                        control_path,
                                    },
                                );
                                if let Some(pane) = self.pane_by_id_mut(pane_id) {
                                    pane.remote_target = Some(winc_backend::Target::new(display_host));
                                }
                                let scrollback =
                                    self.config.terminal_scrollback.unwrap_or(SCROLLBACK);
                                let size = self
                                    .pane_by_id(pane_id)
                                    .map_or_else(|| self.default_grid_size(), |p| p.size);
                                let env = local_env(&self.config, self.window_host.window_key, pane_id);
                                let args =
                                    launch_args.into_iter().map(String::into_bytes).collect();
                                if self.ensure_pipe_transport() {
                                    self.transport_state.daemon_pool.pane_sessions.remove(&pane_id);
                                    self.transport_state.daemon_pool.pane_routes.insert(pane_id, None);
                                    self.send_to_pipe(&ToHelper::Spawn {
                                        tab: pane_id,
                                        program: Some(b"ssh".to_vec()),
                                        args,
                                        login: false,
                                        cwd: Vec::new(),
                                        env,
                                        scrollback,
                                        size,
                                        integration: None,
                                        banner: Vec::new(),
                                        replay: Vec::new(),
                                        record: None,
                                    });
                                }
                            } else {
                                self.show_notice_level(
                                    NoticeLevel::Warning,
                                    crate::i18n::tr_fmt!("Herdr 启动失败，已回退本地终端：{msg}", "Herdr launch failed; fell back to local terminal: {msg}"),
                                );
                                let cwd = self
                                    .pane_by_id(pane_id)
                                    .map(|p| p.cwd.clone())
                                    .unwrap_or_default();
                                self.spawn_local_fallback(pane_id, cwd);
                            }
                            if !pending.is_empty() {
                                self.send_input_to_pane(pane_id, pending);
                            }
                        }
                    }
                }
                hc::HcEvent::Restored {
                    pane_id,
                    generation,
                    addr,
                    cwd,
                    alive,
                    missing_space,
                } => {
                    let valid = self.ipc_has_pane(pane_id)
                        && self
                            .transport_state.hc_runtime.panes
                            .get(&pane_id)
                            .is_some_and(|hp| hp.generation == generation);
                    if !valid {
                        continue;
                    }
                    if let Some(pane) = self.pane_by_id_mut(pane_id) {
                        pane.cwd = cwd.clone().into_bytes();
                    }
                    if alive {
                        if missing_space {
                            hc::spawn_ensure_space_label(
                                self.transport_state.hc_runtime.config.clone(),
                                addr.clone(),
                                cwd.clone(),
                            );
                        }
                        let pending = if let Some(hp) = self.transport_state.hc_runtime.panes.get_mut(&pane_id) {
                            hp.starting = false;
                            hp.lost = false;
                            hp.retry_count = 0;
                            hp.attached_at = Instant::now();
                            std::mem::take(&mut hp.pending_input)
                        } else {
                            Vec::new()
                        };
                        if !self.spawn_hc_attach(pane_id, &addr, true) {
                            self.transport_state.hc_runtime.panes.remove(&pane_id);
                            self.spawn_local_fallback(pane_id, cwd.into_bytes());
                        } else if !pending.is_empty() {
                            self.send_input_to_pane(pane_id, pending);
                        }
                        self.sync_terminal_sizes();
                    } else {
                        // 原终端已结束：若仍启用 hc 则新起一个，否则回退本地 shell。
                        let pending = self
                            .transport_state.hc_runtime.panes
                            .remove(&pane_id)
                            .map(|hp| hp.pending_input)
                            .unwrap_or_default();
                        if self.use_hc_backend() {
                            let new_gen = self.next_hc_generation();
                            let mut hp = hc::HcPane::starting(hc::HcMode::Owned, new_gen);
                            hp.pending_input = pending;
                            self.transport_state.hc_runtime.panes.insert(pane_id, hp);
                            hc::spawn_start(
                                self.transport_state.hc_runtime.config.clone(),
                                pane_id,
                                new_gen,
                                cwd,
                                None,
                                self.config.terminal_shell_integration != Some(false),
                                self.window_host.window_key,
                                self.transport_state.hc_runtime.tx.clone(),
                                Arc::clone(&self.window_host.wake),
                            );
                        } else {
                            self.spawn_local_fallback(pane_id, cwd.into_bytes());
                            if !pending.is_empty() {
                                self.send_input_to_pane(pane_id, pending);
                            }
                        }
                    }
                }
                hc::HcEvent::ExitChecked {
                    pane_id,
                    generation,
                    check,
                } => {
                    let Some((addr, quick)) = self
                        .transport_state.hc_runtime.panes
                        .get(&pane_id)
                        .filter(|hp| hp.generation == generation)
                        .map(|hp| (hp.addr.clone(), hp.attached_at.elapsed() < hc::QUICK_EXIT_GUARD))
                    else {
                        continue;
                    };
                    if !self.ipc_has_pane(pane_id) {
                        self.transport_state.hc_runtime.panes.remove(&pane_id);
                        continue;
                    }
                    match check {
                        hc::HcExitCheck::Live if quick => {
                            self.show_notice_level(
                                NoticeLevel::Error,
                                crate::i18n::tr_fmt!("重新附加 Herdr 终端 {addr} 失败", "Failed to reattach Herdr terminal {addr}"),
                            );
                            self.transport_state.hc_runtime.panes.remove(&pane_id);
                            self.close_pane_by_id(pane_id);
                        }
                        hc::HcExitCheck::Live => {
                            if let Some(hp) = self.transport_state.hc_runtime.panes.get_mut(&pane_id) {
                                hp.lost = false;
                                hp.retry_count = 0;
                                hp.attached_at = Instant::now();
                            }
                            if let Some(tab) = self.pane_by_id_mut(pane_id) {
                                tab.ended = None;
                            }
                            self.send_to_pipe(&ToHelper::Close { tab: pane_id });
                            let _ = self.spawn_hc_attach(pane_id, &addr, true);
                            if self.tabs_state.header_state.toast.level == NoticeLevel::Warning {
                                self.dismiss_notice();
                            }
                            self.sync_terminal_sizes();
                        }
                        hc::HcExitCheck::Unreachable(msg) => {
                            let (delay, cur_gen) = if let Some(hp) = self.transport_state.hc_runtime.panes.get_mut(&pane_id) {
                                hp.lost = true;
                                let d = hc::retry_delay(hp.retry_count);
                                hp.retry_count = hp.retry_count.saturating_add(1);
                                (d, hp.generation)
                            } else {
                                (hc::retry_delay(0), 0)
                            };
                            self.show_notice_level(
                                NoticeLevel::Warning,
                                crate::i18n::tr_fmt!("等待 Herdr 重连（{addr}）：{msg}", "Waiting for Herdr reconnect ({addr}): {msg}"),
                            );
                            hc::spawn_check_exit(
                                self.transport_state.hc_runtime.config.clone(),
                                pane_id,
                                cur_gen,
                                addr,
                                Some(delay),
                                self.transport_state.hc_runtime.tx.clone(),
                                Arc::clone(&self.window_host.wake),
                            );
                        }
                        hc::HcExitCheck::Gone => {
                            self.transport_state.hc_runtime.panes.remove(&pane_id);
                            self.close_pane_by_id(pane_id);
                        }
                    }
                }
                hc::HcEvent::LiveListed { result } => {
                    self.transport_state.hc_runtime.live_in_flight = false;
                    let palette_open = self.tabs_state.search_state.command_palette.is_some();
                    match result {
                        Ok(items) => {
                            self.transport_state.hc_runtime.live_cache = items;
                            if palette_open {
                                self.refresh_palette_after_connect_updated();
                            } else {
                                self.show_hc_attach_menu();
                            }
                        }
                        Err(msg) => {
                            if !palette_open {
                                self.show_notice_level(
                                    NoticeLevel::Error,
                                    crate::i18n::tr_fmt!("获取 Herdr 终端列表失败：{msg}", "Failed to list Herdr terminals: {msg}"),
                                );
                            }
                        }
                    }
                }
                hc::HcEvent::MachinesListed { result } => {
                    self.transport_state.hc_runtime.machines_in_flight = false;
                    let palette_open = self.tabs_state.search_state.command_palette.is_some();
                    match result {
                        Ok(machines) => {
                            self.transport_state.hc_runtime.machines_cache = machines;
                            if palette_open {
                                self.refresh_palette_after_connect_updated();
                            } else {
                                self.show_hc_machines_menu();
                            }
                        }
                        Err(msg) => {
                            if !palette_open {
                                self.show_notice_level(
                                    NoticeLevel::Error,
                                    crate::i18n::tr_fmt!("获取 Herdr 远程机器列表失败：{msg}", "Failed to list Herdr remote machines: {msg}"),
                                );
                            }
                        }
                    }
                }
                hc::HcEvent::Installed { result } => {
                    self.settings.hc_installing = false;
                    hc::invalidate_hc_bin_cache();
                    self.settings.refresh_hc_status(&self.transport_state.hc_runtime.config, false);
                    self.transport_state.hc_runtime.available = self.settings.hc_bin_path.is_some();
                    self.settings.hc_install_notice = Some(match result {
                        Ok(msg) => (msg, false),
                        Err(err) => (crate::i18n::tr_fmt!("安装失败：{err}", "Installation failed: {err}"), true),
                    });
                }
            }
        }
        changed
    }

    /// 处理 `hc attach` 子进程退出：后台复查目标终端存活状态决定重连或关闭。
    pub(super) fn on_hc_attach_exited(&mut self, pane_id: u16) {
        let Some((addr, generation)) = self
            .transport_state.hc_runtime.panes
            .get(&pane_id)
            .map(|hp| (hp.addr.clone(), hp.generation))
        else {
            return;
        };
        hc::spawn_check_exit(
            self.transport_state.hc_runtime.config.clone(),
            pane_id,
            generation,
            addr,
            None,
            self.transport_state.hc_runtime.tx.clone(),
            Arc::clone(&self.window_host.wake),
        );
    }

    /// 向指定窗格发送原始输入字节（用于重放 `hc` 启动期缓存的抢跑输入）。
    pub(super) fn send_input_to_pane(&mut self, pane_id: u16, bytes: Vec<u8>) {
        if !self.has_any_transport() || bytes.is_empty() {
            return;
        }
        let mut rest = bytes.len() as u64;
        for chunk in bytes.chunks(INPUT_CHUNK) {
            rest -= chunk.len() as u64;
            self.send_to_pane_transport(
                pane_id,
                &ToHelper::Input {
                    tab: pane_id,
                    bytes: chunk.to_vec(),
                    rest,
                },
            );
        }
    }

    /// 返回单个窗格的背景微染色语义级别（仅区分 Herdr 本机 / Herdr 远程 / 断线；普通本地与本地保活均返回 `None`）。
    pub(crate) fn pane_backend_tint(&self, pane: &TermTab) -> hc::BackendTint {
        if pane.ended == Some(TabEnd::Disconnected) {
            return hc::BackendTint::Lost;
        }
        let Some(hp) = self.transport_state.hc_runtime.panes.get(&pane.id) else {
            return hc::BackendTint::None;
        };
        if hp.lost {
            hc::BackendTint::Lost
        } else if hp.remote_machine().is_some() {
            hc::BackendTint::HerdrRemote
        } else {
            hc::BackendTint::HerdrLocal
        }
    }

    /// 返回标签页内所有窗格按优先级聚合后的背景微染色级别（`Lost > HerdrRemote > HerdrLocal > None`）。
    pub(crate) fn tab_backend_tint(&self, tab: &TermTab) -> hc::BackendTint {
        tab.panes()
            .map(|p| self.pane_backend_tint(p))
            .max()
            .unwrap_or(hc::BackendTint::None)
    }

    /// 返回单个窗格在标签悬停 Tooltip 右侧副行展示的极简后端归属文案。
    pub(crate) fn pane_backend_tooltip_label(&self, pane: &TermTab) -> std::borrow::Cow<'static, str> {
        if let Some(hp) = self.transport_state.hc_runtime.panes.get(&pane.id) {
            if hp.lost || pane.ended == Some(TabEnd::Disconnected) {
                return std::borrow::Cow::Borrowed(tr("Herdr · 已断开", "Herdr · Disconnected"));
            }
            if let Some(machine) = hp.remote_machine() {
                return std::borrow::Cow::Owned(format!("Herdr · {machine}"));
            }
            return std::borrow::Cow::Borrowed(tr("Herdr · 跨端会话", "Herdr · Cross-Device"));
        }
        if self.transport_state.daemon_pool.pane_sessions.contains_key(&pane.id) {
            return std::borrow::Cow::Borrowed(tr("本地保活", "Local Keep-Alive"));
        }
        std::borrow::Cow::Borrowed(tr("本地终端", "Local Terminal"))
    }

    /// 校验 `hc` 可执行文件是否就绪；缺失时弹出统一警告并附带「打开集成设置」快捷按钮。
    fn ensure_hc_available(&mut self) -> bool {
        self.transport_state.hc_runtime.available = hc::is_available(&self.transport_state.hc_runtime.config);
        if !self.transport_state.hc_runtime.available {
            self.show_notice_with_action(
                NoticeLevel::Warning,
                tr(
                    "未找到 Herdr（hc）可执行文件，请在设置 → 集成中安装或填写路径",
                    "Herdr (hc) binary not found; install or enter its path in Settings → Integration",
                )
                .to_owned(),
                ToastAction {
                    label: tr("打开集成设置", "Open Integration Settings").to_owned(),
                    kind: ToastActionKind::OpenIntegrationSettings,
                },
                Duration::from_secs(12),
            );
        }
        self.transport_state.hc_runtime.available
    }

    /// 返回指定标签当前窗格（或首个托管窗格）的非空 `herdr-core` 地址。
    pub(super) fn tab_hc_address(&self, tab: &TermTab) -> Option<&str> {
        if let Some(hp) = self.transport_state.hc_runtime.panes.get(&tab.id)
            && !hp.addr.is_empty()
        {
            return Some(hp.addr.as_str());
        }
        tab.panes().find_map(|p| {
            self.transport_state.hc_runtime.panes
                .get(&p.id)
                .map(|hp| hp.addr.as_str())
                .filter(|a| !a.is_empty())
        })
    }

    /// 复制指定标签的 `herdr-core` 终端地址到系统剪贴板。
    pub(super) fn copy_tab_hc_address(&mut self, tab_idx: usize) {
        let Some(addr) = self
            .tabs_state.tabs
            .get(tab_idx)
            .and_then(|tab| self.tab_hc_address(tab))
            .map(str::to_owned)
        else {
            return;
        };
        if let Some(cb) = self.clipboard_mut() {
            let _ = cb.set_text(addr);
        }
    }

    /// 异步查询 `hc ls --json` 并在完成后弹出可附加终端菜单。
    pub(super) fn open_hc_attach_picker(&mut self) {
        if self.transport_state.hc_runtime.live_in_flight || !self.ensure_hc_available() {
            return;
        }
        self.transport_state.hc_runtime.live_in_flight = true;
        hc::spawn_list_live(
            self.transport_state.hc_runtime.config.clone(),
            self.transport_state.hc_runtime.tx.clone(),
            Arc::clone(&self.window_host.wake),
        );
    }

    fn popup_hc_menu(&mut self, entries: &[crate::menu::PopupEntry]) {
        let (x, y) = self
            .tabs_state.header_state.header_hits
            .iter()
            .find(|(_, hit)| *hit == HeaderHit::ConnectMenu)
            .map_or_else(
                || {
                    (
                        (self.window_host.window_geometry.window_size.0 - 16.0).max(16.0),
                        HEADER_HEIGHT + menu_ops::MENU_BELOW_OFFSET,
                    )
                },
                |&(rect, _)| (rect.right(), rect.bottom() + menu_ops::MENU_BELOW_OFFSET),
            );
        self.popup_menu_right(x, y, entries);
    }

    pub(super) fn show_hc_attach_menu(&mut self) {
        use crate::menu::PopupEntry;
        if self.transport_state.hc_runtime.live_cache.is_empty() {
            self.show_notice_level(
                NoticeLevel::Info,
                tr("当前没有运行中的 Herdr 终端", "No running Herdr terminals").to_owned(),
            );
            return;
        }
        self.transport_state.hc_runtime.live_cache
            .sort_by(|a, b| state::cmp_ascii_ci(&a.address, &b.address));
        let mut entries: Vec<PopupEntry> = Vec::with_capacity(self.transport_state.hc_runtime.live_cache.len() + 1);
        let hc_panes = &self.transport_state.hc_runtime.panes;
        Self::append_ordered_entries(
            &mut entries,
            &mut self.transport_state.hc_runtime.live_cache,
            |item| item.address.split('/').next().unwrap_or(&item.address),
            &self.tabs_state.search_state.shared_history.recent_remotes,
            |i, item| {
                let attached = hc_panes.values().any(|hp| hp.addr == item.address);
                let label = match (item.name.is_empty(), item.cwd.is_empty()) {
                    (false, false) => format!(
                        "{} · {} ({})",
                        item.address,
                        item.name,
                        crate::paths::shorten_home(&item.cwd)
                    ),
                    (false, true) => format!("{} · {}", item.address, item.name),
                    (true, false) => format!(
                        "{} · {}",
                        item.address,
                        crate::paths::shorten_home(&item.cwd)
                    ),
                    (true, true) => item.address.clone(),
                };
                PopupEntry::checked(label, MenuCommand::AttachHcTerminal(i), true, attached)
            },
        );
        self.popup_hc_menu(&entries);
    }

    /// 附加到一个已存在的 `herdr-core` 终端（若本窗口已打开则直接切换焦点；关闭仅 detach 不 kill）。
    pub(super) fn attach_hc_terminal(&mut self, addr: String, cwd: String) {
        if let Some((machine, _)) = addr.split_once('/')
            && !machine.is_empty()
            && machine != "local"
        {
            self.record_recent_remote(machine);
        }
        for (tab_idx, tab) in self.tabs_state.tabs.iter().enumerate() {
            for (pane_at, pane) in tab.split_order().into_iter().enumerate() {
                if self
                    .transport_state.hc_runtime.panes
                    .get(&pane.id)
                    .is_some_and(|hp| hp.addr == addr)
                {
                    self.activate_tab(tab_idx);
                    self.focus_pane(pane_at);
                    self.request_redraw();
                    return;
                }
            }
        }
        self.finish_rename(true);
        // 新标签会切换活动窗格：先归档活动行内草稿，失败回滚后还要能恢复。
        self.stash_inline_agent_for_switch();
        self.start_helper();
        let prev_active = self.tabs_state.active;
        let id = self.alloc_pane_id();
        let size = self.default_grid_size();
        let mut tab = TermTab::new(id, size);
        tab.cwd = cwd.into_bytes();
        self.tabs_state.tabs.push(tab);
        self.tabs_state.split_layouts.push(TabLayout::single(id));
        self.tabs_state.active = self.tabs_state.tabs.len() - 1;
        self.set_focus(Focus::Terminal);
        let generation = self.next_hc_generation();
        self.transport_state.hc_runtime.panes.insert(
            id,
            hc::HcPane {
                generation,
                addr: addr.clone(),
                target_machine: None,
                mode: hc::HcMode::Attached,
                starting: false,
                lost: false,
                retry_count: 0,
                attached_at: Instant::now(),
                pending_input: Vec::new(),
                fallback_ssh: None,
            },
        );
        let mut emptied = false;
        if !self.spawn_hc_attach(id, &addr, true) {
            self.transport_state.hc_runtime.panes.remove(&id);
            self.tabs_state.tabs.pop();
            self.tabs_state.split_layouts.pop();
            // 失败回滚后回到尝试前的活动标签（而不是夹到末尾标签），以便恢复此前暂存的行内草稿。
            self.tabs_state.active = prev_active.min(self.tabs_state.tabs.len().saturating_sub(1));
            // 若这次尝试是窗口唯一标签，不能留下零标签的存活空窗：复用常规空标签收尾
            // （普通窗口关闭 / 下拉终端隐藏并补建新标签）。
            emptied = self.handle_empty_tabs_after_removal();
            self.show_notice_level(
                NoticeLevel::Error,
                crate::i18n::tr_fmt!("附加 Herdr 终端 {addr} 失败", "Failed to attach Herdr terminal {addr}"),
            );
        }
        self.invalidate_agent_panel_cache();
        if !emptied {
            self.sync_terminal_sizes();
            self.restore_inline_agent_for_active_pane();
            self.mark_state_dirty();
        }
        self.request_redraw();
    }

    /// 异步查询 `hc machine ls --json` 并在完成后弹出远程机器菜单。
    pub(super) fn open_hc_machines_picker(&mut self) {
        if self.transport_state.hc_runtime.machines_in_flight || !self.ensure_hc_available() {
            return;
        }
        self.transport_state.hc_runtime.machines_in_flight = true;
        hc::spawn_list_machines(
            self.transport_state.hc_runtime.config.clone(),
            self.transport_state.hc_runtime.tx.clone(),
            Arc::clone(&self.window_host.wake),
        );
    }

    /// 返回 `herdr-core` 窗格当前处于启动中或断线重连中的状态提示 `(文案, 是否断线警告)`。
    pub(crate) fn hc_pane_status_banner(&self, pane_id: u16) -> Option<(&'static str, bool)> {
        let hp = self.transport_state.hc_runtime.panes.get(&pane_id)?;
        if hp.lost {
            Some((
                tr(
                    "Herdr 连接已断开，正在自动重连…",
                    "Herdr disconnected; reconnecting…",
                ),
                true,
            ))
        } else if hp.starting {
            Some((
                tr("正在连接 Herdr…", "Connecting to Herdr…"),
                false,
            ))
        } else {
            None
        }
    }

    pub(super) fn show_hc_machines_menu(&mut self) {
        use crate::menu::PopupEntry;
        if self.transport_state.hc_runtime.machines_cache.is_empty() {
            self.show_notice_level(
                NoticeLevel::Info,
                tr(
                    "尚未添加远程机器（可在终端运行 hc machine add <host>）",
                    "No remote machines added (run hc machine add <host>)",
                )
                .to_owned(),
            );
            return;
        }
        let mut entries: Vec<PopupEntry> = Vec::with_capacity(self.transport_state.hc_runtime.machines_cache.len() + 1);
        Self::append_ordered_entries(
            &mut entries,
            &mut self.transport_state.hc_runtime.machines_cache,
            |m| m.name.as_str(),
            &self.tabs_state.search_state.shared_history.recent_remotes,
            |i, m| {
                let state_text = match m.state.as_str() {
                    "connected" => tr("已连接", "connected"),
                    "connecting" => tr("连接中", "connecting"),
                    "" => "",
                    other => other,
                };
                let mut label = m.name.clone();
                if !m.target.is_empty() && m.target != m.name {
                    label.push_str(&format!(" · {}", m.target));
                }
                if !state_text.is_empty() {
                    label.push_str(&format!(" ({state_text})"));
                }
                PopupEntry::checked(
                    label,
                    MenuCommand::NewHcTabOnMachine(i),
                    true,
                    m.state == "connected",
                )
            },
        );
        self.popup_hc_menu(&entries);
    }

    /// 创建并激活一个 `HcMode::Owned` 托管终端标签壳（供本地/远端/SSH `herdr-core` 入口共用）。
    fn create_hc_owned_tab(
        &mut self,
        cwd: Vec<u8>,
        target_machine: Option<String>,
        fallback_ssh: Option<Vec<String>>,
    ) -> (u16, u64) {
        self.finish_rename(true);
        self.stash_inline_agent_for_switch();
        if self.tabs_state.agent_panel.pending_payload.is_some() {
            self.cancel_agent_pick();
        }
        self.start_helper();
        let id = self.alloc_pane_id();
        let size = self.default_grid_size();
        let mut tab = TermTab::new(id, size);
        if !cwd.is_empty() {
            tab.cwd = cwd;
        }
        self.tabs_state.tabs.push(tab);
        self.tabs_state.split_layouts.push(TabLayout::single(id));
        self.tabs_state.active = self.tabs_state.tabs.len() - 1;
        self.set_focus(Focus::Terminal);
        let generation = self.next_hc_generation();
        let mut hp = hc::HcPane::starting(hc::HcMode::Owned, generation);
        hp.target_machine = target_machine;
        hp.fallback_ssh = fallback_ssh;
        self.transport_state.hc_runtime.panes.insert(id, hp);
        (id, generation)
    }

    fn finish_hc_tab_creation(&mut self) {
        self.invalidate_agent_panel_cache();
        self.sync_terminal_sizes();
        self.mark_state_dirty();
        self.request_redraw();
    }

    /// 临时新建一个本地 `herdr-core` 持久化托管终端标签（不修改默认终端后端设置）。
    pub(super) fn new_hc_tab(&mut self) {
        if !self.ensure_hc_available() {
            return;
        }
        let mut cwd_bytes = self.active_cwd();
        if cwd_bytes.is_empty() {
            cwd_bytes = self.terminal_start_dir();
        }
        let cwd = String::from_utf8_lossy(&cwd_bytes).into_owned();
        let (id, generation) = self.create_hc_owned_tab(cwd_bytes, None, None);
        hc::spawn_start(
            self.transport_state.hc_runtime.config.clone(),
            id,
            generation,
            cwd,
            None,
            self.config.terminal_shell_integration != Some(false),
            self.window_host.window_key,
            self.transport_state.hc_runtime.tx.clone(),
            Arc::clone(&self.window_host.wake),
        );
        self.finish_hc_tab_creation();
    }

    /// 在指定的远程 `herdr-core` 机器上新建一个持久化托管终端标签。
    pub(super) fn new_hc_tab_on_machine(&mut self, machine: String) {
        self.record_recent_remote(&machine);
        let (id, generation) = self.create_hc_owned_tab(Vec::new(), Some(machine.clone()), None);
        hc::spawn_start(
            self.transport_state.hc_runtime.config.clone(),
            id,
            generation,
            String::new(),
            Some(machine),
            false,
            self.window_host.window_key,
            self.transport_state.hc_runtime.tx.clone(),
            Arc::clone(&self.window_host.wake),
        );
        self.finish_hc_tab_creation();
    }

    /// 通过 `herdr-core` 打开 `ssh://` 链接：自动确保远端机器已注册并在其上创建持久化终端，失败时回退本地 `ssh`。
    pub(super) fn open_hc_ssh_url(&mut self, spec: SshUrlSpec) {
        let cwd_bytes = spec.cwd.as_bytes().to_vec();
        let (id, generation) = self.create_hc_owned_tab(
            cwd_bytes,
            Some(spec.host_name.clone()),
            Some(spec.ssh_args),
        );
        hc::spawn_start_ssh(
            self.transport_state.hc_runtime.config.clone(),
            id,
            generation,
            spec.target,
            spec.host_name,
            spec.cwd,
            self.window_host.window_key,
            self.transport_state.hc_runtime.tx.clone(),
            Arc::clone(&self.window_host.wake),
        );
        self.finish_hc_tab_creation();
    }
}
