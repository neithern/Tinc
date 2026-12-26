//! 悬停提示（Tooltip）文案解析、不透明度渐入渐出与主区悬停清理。

use crate::i18n::tr;
use super::*;

impl TincApp {
    /// 构造单窗格标签悬停提示文案（仅在无多窗格浮窗时由 `active_tooltip` 调用）。
    /// 直接复用统一 `PaneAgentSnapshot`，仅展示标签/Agent 名、Hook 摘要、进度百分比、退出/锁定与工作目录，不再拼接状态描述词。
    fn single_pane_tab_tooltip(&self, tab: &TermTab) -> Option<String> {
        let mut parts: Vec<String> = Vec::new();
        if let Some(tag) = self.tabs_state.pane_ui.pane_tags.get(&tab.id) {
            parts.push(format!("#{tag}"));
        }
        let snap = self.pane_agent_snapshot(tab.id);
        let agent_name = snap.and_then(|s| s.agent_name.as_deref());
        let ended_text = tab.ended.and_then(|end| match end {
            TabEnd::Exited(0) => Some(tr("已退出", "Exited").to_owned()),
            TabEnd::Exited(code) => Some(crate::i18n::tr_fmt!(
                "已退出（{code}）",
                "Exited ({code})"
            )),
            TabEnd::Disconnected => Some(tr("已断开", "Disconnected").to_owned()),
        });
        let cwd = if tab.cwd.is_empty() {
            String::new()
        } else {
            crate::paths::shorten_home(&String::from_utf8_lossy(&tab.cwd))
        };
        let label = tab.label();
        let label_redundant = label.is_empty()
            || (!cwd.is_empty() && (cwd == label || cwd.ends_with(&format!("/{label}"))))
            || agent_name.is_some_and(|name| name.eq_ignore_ascii_case(label));
        if let Some(name) = agent_name {
            parts.push(name.to_owned());
        }
        if !label_redundant {
            parts.push(label.to_owned());
        }
        if let Some(end) = ended_text {
            parts.push(end);
        } else if let Some(st) = snap {
            if let Some(pct) = st.progress {
                parts.push(format!("{pct}%"));
            }
            if !st.summary.is_empty() {
                parts.push(st.summary.clone());
            } else if agent_name.is_none()
                && let Some(proc_name) = tab.busy()
                && proc_name != label
            {
                parts.push(proc_name.to_owned());
            }
        } else if let Some(proc_name) = tab.busy()
            && proc_name != label
        {
            parts.push(proc_name.to_owned());
        }
        if self.tabs_state.pane_ui.locked_panes.contains(&tab.id) {
            parts.push(tr("已锁定", "Locked").to_owned());
        }
        if !cwd.is_empty() {
            parts.push(cwd);
        } else if parts.is_empty() && !label.is_empty() {
            parts.push(label.to_owned());
        }
        if let Some(remote_tip) = self
            .remote_capabilities_for_pane(tab.id)
            .and_then(remote_collab::RemoteCapabilities::tooltip_summary)
        {
            parts.push(remote_tip);
        }
        (!parts.is_empty()).then(|| parts.join(" · "))
    }
}

impl TincApp {
    #[inline]
    fn shortcut_tip(&self, action: shortcuts::ShortcutAction) -> Option<Cow<'static, str>> {
        let s = self.prefs_state.shortcuts.label(action);
        (!s.is_empty()).then(|| Cow::Owned(s.to_owned()))
    }

    /// 返回顶栏或查找条按钮对应的工具提示文案与快捷键（与 Winc 保持一致，动态读取 `ShortcutMap`）。
    pub(super) fn tooltip_spec(&self, hit: HeaderHit) -> Option<(&'static str, Option<Cow<'static, str>>)> {
        use shortcuts::ShortcutAction as A;
        Some(match hit {
            HeaderHit::New => (tr("新建终端", "New Terminal"), self.shortcut_tip(A::NewTab)),
            HeaderHit::NewAgentTab => (tr("新建 Agent 终端", "New Agent Terminal"), None),
            HeaderHit::ConnectMenu => (tr("新建远程终端", "New Remote Terminal"), None),
            HeaderHit::AgentPanel => (
                if self.tabs_state.agent_panel.open {
                    tr("隐藏 Agent 面板", "Hide Agent Panel")
                } else {
                    tr("显示 Agent 面板", "Show Agent Panel")
                },
                self.shortcut_tip(A::ToggleAgentPanel),
            ),
            HeaderHit::BroadcastInput => (
                tr("停止广播输入", "Stop Broadcasting Input"),
                self.shortcut_tip(A::ToggleBroadcastInput),
            ),
            HeaderHit::LockPane(id) => (
                if self.is_pane_locked(id) {
                    tr("已锁定，点击解锁", "Locked — click to unlock")
                } else {
                    tr("锁定窗格（防止外部写入）", "Lock pane (prevent external writes)")
                },
                self.shortcut_tip(A::ToggleLockPane),
            ),
            HeaderHit::PaneSplitRight(_) => (tr("向右拆分", "Split Right"), self.shortcut_tip(A::SplitRight)),
            HeaderHit::PaneSplitDown(_) => (tr("向下拆分", "Split Down"), self.shortcut_tip(A::SplitDown)),
            HeaderHit::PaneZoom(_) => (
                if self.active_tab_zoomed() {
                    tr("还原窗格", "Restore Pane")
                } else {
                    tr("放大窗格", "Zoom Pane")
                },
                self.shortcut_tip(A::ToggleZoomPane),
            ),
            HeaderHit::PaneClose(_) => (tr("关闭窗格", "Close Pane"), self.shortcut_tip(A::ClosePane)),
            HeaderHit::ShowCommands => (
                tr("显示命令面板", "Show Command Palette"),
                self.shortcut_tip(A::ShowCommands),
            ),
            HeaderHit::Close(_) => (tr("关闭标签", "Close Tab"), self.shortcut_tip(A::ClosePane)),
            HeaderHit::Unpin(_) => (tr("取消固定", "Unpin"), None),
            HeaderHit::FindHistory => (tr("搜索历史", "Search History"), None),
            HeaderHit::FindPrev => (tr("上一处", "Previous Match"), Some(Cow::Borrowed("↩"))),
            HeaderHit::FindNext => (tr("下一处", "Next Match"), Some(Cow::Borrowed("⇧↩"))),
            HeaderHit::FindClose => (tr("关闭", "Close"), Some(Cow::Borrowed("Esc"))),
            HeaderHit::FindCase => (tr("区分大小写", "Match Case"), None),
            HeaderHit::FindWord => (tr("全字匹配", "Whole Word"), None),
            HeaderHit::FindRegex => (tr("使用正则表达式", "Use Regular Expression"), None),
            HeaderHit::DismissError => (tr("关闭提示", "Dismiss"), None),
            HeaderHit::ErrorAction => (
                match self.tabs_state.header_state.toast.action.as_ref().map(|a| &a.kind) {
                    Some(ToastActionKind::ShowUpdateNotes { .. }) => {
                        tr("查看新版本更新内容", "View what's new in this update")
                    }
                    Some(ToastActionKind::RelaunchApp(_)) => {
                        tr("重启以应用新版本", "Relaunch to apply update")
                    }
                    Some(ToastActionKind::OpenIntegrationSettings) => {
                        tr("打开设置中的集成页", "Open Integration settings")
                    }
                    Some(ToastActionKind::WriteClipboard(_)) => {
                        tr("将文本写入系统剪贴板", "Copy text to system clipboard")
                    }
                    Some(ToastActionKind::AddDiscoveredAgent(_)) => tr(
                        "一键添加为自定义 Agent",
                        "Add as a custom Agent",
                    ),
                    Some(ToastActionKind::OpenUrl(_)) | None => {
                        tr("在浏览器中打开", "Open in Browser")
                    }
                },
                None,
            ),
            HeaderHit::CancelUpload => (tr("取消上传", "Cancel Upload"), None),
            HeaderHit::PaletteCase => (tr("区分大小写", "Match Case"), None),
            HeaderHit::PaletteWord => (tr("全字匹配", "Whole Word"), None),
            HeaderHit::PaletteRegex => (tr("使用正则表达式", "Use Regular Expression"), None),
            HeaderHit::InlineAgentCycle => (tr("切换 Agent", "Switch Agent"), Some(Cow::Borrowed("Tab"))),
            HeaderHit::InlineAgentContinue => {
                let continuing = self
                    .tabs_state.agent_panel.inline_agent
                    .active
                    .as_ref()
                    .is_some_and(|p| p.continue_session);
                (
                    if continuing {
                        tr("新建对话", "New Session")
                    } else {
                        tr("续接对话", "Continue Session")
                    },
                    None,
                )
            }
            #[cfg(not(target_os = "macos"))]
            HeaderHit::WinControl(ctrl) => (self.window_control_tooltip(ctrl), None),
            HeaderHit::Tab(_)
            | HeaderHit::Restart
            | HeaderHit::FindBar
            | HeaderHit::Toast
            | HeaderHit::PaletteField
            | HeaderHit::PaletteRow(_)
            | HeaderHit::PaletteCard
            | HeaderHit::PaletteBackdrop
            | HeaderHit::InlineAgentField
            | HeaderHit::InlineAgentCard => return None,
        })
    }

    #[cfg(not(target_os = "macos"))]
    fn window_control_tooltip(&self, control: crate::linux_chrome::WindowControl) -> &'static str {
        use crate::linux_chrome::WindowControl;
        let maximized = self
            .window_host
            .window
            .as_ref()
            .is_some_and(|w| w.is_maximized());
        match control {
            WindowControl::Menu => tr("菜单", "Menu"),
            WindowControl::Minimize => tr("最小化", "Minimize"),
            WindowControl::Maximize => {
                if maximized {
                    tr("还原", "Restore")
                } else {
                    tr("最大化", "Maximize")
                }
            }
            WindowControl::Close => tr("关闭窗口", "Close Window"),
        }
    }

    /// 返回设置页按钮对应的工具提示文案与快捷键（与 Winc 保持一致）。
    pub(super) fn settings_tooltip_spec(
        &self,
        hit: settings::Hit,
    ) -> Option<(&'static str, Option<Cow<'static, str>>)> {
        Some(match hit {
            settings::Hit::Close => (tr("关闭", "Close"), Some(Cow::Borrowed("Esc"))),
            settings::Hit::RefreshAgents => (tr("重新检测", "Refresh"), None),
            settings::Hit::RenameCustomAgent(idx) => (
                if self.settings.custom_agent_rename_idx == Some(idx) {
                    tr("保存", "Save")
                } else {
                    tr("重命名", "Rename")
                },
                None,
            ),
            settings::Hit::DeleteCustomAgent(_) => (tr("删除", "Delete"), None),
            #[cfg(not(target_os = "macos"))]
            settings::Hit::WinControl(ctrl) => (self.window_control_tooltip(ctrl), None),
            _ => return None,
        })
    }

    /// 返回 Agent 面板内按钮对应的工具提示文案与快捷键。
    pub(super) fn agent_panel_tooltip_spec(
        &self,
        hit: agent_panel::AgentPanelHit,
    ) -> Option<(&'static str, Option<Cow<'static, str>>)> {
        use agent_panel::AgentPanelHit as H;
        Some(match hit {
            H::Approve(_) | H::PaneCellApprove(_) => {
                (tr("一键允许（发送 y）", "Approve (send y)"), None)
            }
            H::LockPane(id) => (
                if self.is_pane_locked(id) {
                    tr("已锁定，点击解锁", "Locked — click to unlock")
                } else {
                    tr("锁定窗格（防止外部写入）", "Lock pane (prevent external writes)")
                },
                self.shortcut_tip(shortcuts::ShortcutAction::ToggleLockPane),
            ),
            H::SendTarget(_) => (tr("粘贴到此 Agent（不自动回车）", "Paste to this Agent (no Enter)"), None),
            H::Close => (tr("取消发送", "Cancel"), Some(Cow::Borrowed("Esc"))),
            H::Resize
            | H::Row(_)
            | H::PaneCell(_)
            | H::Popover(_)
            | H::Sidebar => return None,
        })
    }

    /// 统一查询当前活动层（设置页、Agent 面板、顶栏/查找条按钮或 OSC 7501 标签状态）对应的工具提示。
    pub(crate) fn active_tooltip(
        &self,
    ) -> Option<(Rect, Cow<'static, str>, Option<Cow<'static, str>>)> {
        if self.settings.open {
            let hit = self.settings.hover?;
            let rect = self.settings.rect_of(hit)?;
            if let Some((label, shortcut)) = self.settings_tooltip_spec(hit) {
                return Some((rect, Cow::Borrowed(label), shortcut));
            }
            if let Some(desc) = settings::setting_key_for_hit(hit)
                .and_then(crate::view::setting_description)
            {
                return Some((rect, Cow::Borrowed(desc), None));
            }
            return None;
        }
        if let Some(hit) = self.tabs_state.agent_panel.hover {
            let (label, shortcut) = self.agent_panel_tooltip_spec(hit)?;
            let rect = self.tabs_state.agent_panel.rect_of(hit)?;
            return Some((rect, Cow::Borrowed(label), shortcut));
        }
        let hit = self.tabs_state.header_state.hover_state.hover?;
        if let Some((label, shortcut)) = self.tooltip_spec(hit) {
            let rect = self
                .tabs_state.header_state.header_hits
                .iter()
                .find(|(_, h)| *h == hit)
                .map(|&(rect, _)| rect)?;
            return Some((rect, Cow::Borrowed(label), shortcut));
        }
        if let HeaderHit::Tab(i) = hit
            && !self.is_renaming_tab(i)
            && let Some(tab) = self.tabs_state.tabs.get(i)
            && tab.pane_count() == 1
            && let Some(&rect) = self.tabs_state.header_state.tab_rects.get(i)
        {
            let vis = rect.intersect(self.tabs_state.header_state.tab_area);
            if vis.w > 4.0 && vis.h > 4.0 {
                let backend = if self.transport_state.paste_state.pane_ssh.contains_key(&tab.id)
                    || tab.remote_target.is_some()
                {
                    Cow::Borrowed("SSH")
                } else if self.transport_state.daemon_pool.pane_sessions.contains_key(&tab.id) {
                    Cow::Borrowed(tr("后台保活", "Keep-Alive"))
                } else {
                    Cow::Borrowed(tr("本地", "Local"))
                };
                return match self.single_pane_tab_tooltip(tab) {
                    Some(tip) => Some((vis, Cow::Owned(tip), Some(backend))),
                    None => Some((vis, backend, None)),
                };
            }
        }
        None
    }

    /// 当前工具提示的淡入不透明度（0–1，与 Winc 一致）。
    pub(crate) fn tooltip_opacity(&self) -> f32 {
        let Some(since) = self.tabs_state.header_state.hover_state.tooltip.since else {
            return 0.0;
        };
        let elapsed = since.elapsed();
        if elapsed < TOOLTIP_DELAY {
            return 0.0;
        }
        if !self.animations_enabled() {
            return 1.0;
        }
        ((elapsed - TOOLTIP_DELAY).as_secs_f32() / TOOLTIP_FADE.as_secs_f32()).min(1.0)
    }

    /// 工具提示离开时的平滑淡出不透明度（smoothstep，与 Winc 一致）。
    pub(crate) fn tooltip_fade_out(&self, at: Instant) -> f32 {
        if !self.animations_enabled() {
            return 0.0;
        }
        let t = (at.elapsed().as_secs_f32() / TOOLTIP_FADE.as_secs_f32()).min(1.0);
        1.0 - t * t * (3.0 - 2.0 * t)
    }

    /// 悬停目标变化时统一刷新工具提示状态机（对齐 Winc `set_hover`：旧提示平滑淡出，新目标重新计时）。
    pub(super) fn refresh_tooltip_target(&mut self) {
        if self.tabs_state.header_state.hover_state.tooltip.shown
            && let Some((rect, label, shortcut)) = self.tabs_state.header_state.hover_state.tooltip.last.take()
            && self.animations_enabled()
        {
            self.tabs_state.header_state.hover_state.tooltip.leaving = Some((rect, label, shortcut, Instant::now()));
        }
        self.tabs_state.header_state.hover_state.tooltip.shown = false;
        self.tabs_state.header_state.hover_state.tooltip.since = self.active_tooltip().is_some().then(Instant::now);
    }

    pub(in crate::app) fn dismiss_tooltip(&mut self) {
        self.tabs_state.header_state.hover_state.tooltip.since = None;
        self.tabs_state.header_state.hover_state.tooltip.shown = false;
        self.tabs_state.header_state.hover_state.tooltip.last = None;
        self.tabs_state.header_state.hover_state.tooltip.leaving = None;
    }

    /// 清空主区域（顶栏/窗格/分隔线/色带/吸顶/链接/会话历史提示）的所有悬停状态，返回是否有字段被清空。
    pub(in crate::app) fn clear_main_hover(&mut self) -> bool {
        let had_session_history = self.tabs_state.agent_panel.session_history.hover.is_some();
        if had_session_history {
            self.tabs_state.agent_panel.session_history.clear_hover();
        }
        let had = had_session_history
            || self.tabs_state.header_state.hover_state.hover.is_some()
            || self.tabs_state.header_state.hover_state.hover_split.is_some()
            || self.tabs_state.header_state.hover_state.hover_pane.is_some()
            || self.tabs_state.header_state.hover_state.hover_band.is_some()
            || self.tabs_state.header_state.hover_state.hover_sticky
            || self.tabs_state.header_state.hover_state.hover_link.is_some();
        if had {
            self.tabs_state.header_state.hover_state.hover = None;
            self.tabs_state.header_state.hover_state.hover_split = None;
            self.tabs_state.header_state.hover_state.hover_pane = None;
            self.tabs_state.header_state.hover_state.hover_band = None;
            self.tabs_state.header_state.hover_state.hover_sticky = false;
            self.tabs_state.header_state.hover_state.hover_link = None;
        }
        had
    }
}
