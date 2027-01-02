//! 设置窗口打开/关闭、集成页异步探测与 macOS 命令行入口安装；从 `app/keyboard.rs` 迁回。

use crate::app::*;

impl TincApp {
    /// 打开设置界面：主窗口委托外壳聚焦单例设置窗口，独立设置窗口则直接激活并按需探测「集成」页。
    pub(in crate::app) fn open_settings(&mut self) {
        if !self.window_host.flags.is_settings_window {
            self.window_host.shell.open_settings(None);
            return;
        }
        self.dismiss_tooltip();
        self.stash_inline_agent_for_switch();
        self.settings.open();
        self.settings
            .agent_extra_args
            .set_text(&self.prefs_state.prefs.inline_agent_extra_args);
        self.settings
            .terminal_font_features
            .set_text(self.config.terminal_font_features.as_deref().unwrap_or(""));
        match self.settings.page {
            settings::Page::Agent => self.ensure_installed_agents_probed(),
            settings::Page::Integration => self.spawn_settings_probe(true, false),
            _ => {}
        }
    }

    /// 切换独立设置窗口的目标页面并刷新视图（用于快捷键/关于入口聚焦单例设置窗口）。
    pub(crate) fn open_settings_page(&mut self, page: Option<settings::Page>) {
        self.commit_active_settings_field();
        self.cancel_shortcut_recording();
        if let Some(page) = page {
            if page == settings::Page::About {
                self.settings.search.set_text("");
            }
            self.settings.page = page;
            self.settings.scroll = 0.0;
        }
        self.open_settings();
        self.set_focus(Focus::Terminal);
        self.request_redraw();
    }

    /// 在后台线程异步刷新设置「集成」页所需的守护进程与系统集成状态。
    pub(in crate::app) fn spawn_settings_probe(&mut self, clear_notices: bool, force: bool) {
        self.settings.spawn_integration_probe(
            Arc::clone(&self.window_host.wake),
            clear_notices,
            force,
        );
    }

    pub(crate) fn close_settings(&mut self) {
        self.commit_active_settings_field();
        self.cancel_shortcut_recording();
        self.flush_pending_config_saves();
        if self.window_host.flags.is_settings_window {
            self.window_host.flags.should_close = true;
            return;
        }
        self.settings.close();
        self.restore_inline_agent_for_active_pane();
        self.ime.field_preedit.clear();
        self.settle_focus();
    }

    /// 安装、更新或卸载 `/usr/local/bin/tinc` 命令行入口；权限不足时自动弹出 macOS 系统授权对话框。
    #[cfg(target_os = "macos")]
    pub(in crate::app) fn toggle_shell_command(&mut self) {
        use crate::shell_command::{self, Done, InstallStatus, Outcome};

        if self.settings.shell_command_busy {
            return;
        }
        let Some(placement) = shell_command::placement() else {
            return;
        };
        let installing = self.settings.shell_command_status != InstallStatus::Installed;
        let outcome = if installing {
            shell_command::install(&placement)
        } else {
            shell_command::uninstall(&placement)
        };
        if outcome == Outcome::Denied {
            self.settings.shell_command_busy = true;
            self.settings.shell_command_notice = None;
            let shell = self.window_host.shell.clone();
            let _ = crate::worker::run_blocking(move || {
                let outcome = shell_command::run_authorized(&placement, installing);
                shell.notify_shell_command(Done { outcome });
            });
            self.request_redraw();
            return;
        }
        self.on_shell_command_done(Done {
            outcome: Some(outcome),
        });
    }

    /// 处理命令行入口安装或卸载结果并刷新「集成」页状态与提示。
    #[cfg(target_os = "macos")]
    pub(crate) fn on_shell_command_done(&mut self, done: crate::shell_command::Done) {
        use crate::shell_command::{self, Outcome};

        self.settings.shell_command_busy = false;
        self.settings.shell_command_status = shell_command::current_status();
        self.settings.shell_command_notice = done.outcome.map(|outcome| match outcome {
            Outcome::Installed => (
                crate::i18n::tr("已安装至 /usr/local/bin/tinc", "Installed to /usr/local/bin/tinc")
                    .to_owned(),
                false,
            ),
            Outcome::Uninstalled => (
                crate::i18n::tr("已卸载 /usr/local/bin/tinc", "Uninstalled /usr/local/bin/tinc")
                    .to_owned(),
                false,
            ),
            Outcome::NotInstalled => (
                crate::i18n::tr("尚未安装 tinc 命令", "tinc command is not installed").to_owned(),
                false,
            ),
            Outcome::Occupied => (
                crate::i18n::tr(
                    "/usr/local/bin/tinc 已被其他程序占用",
                    "/usr/local/bin/tinc is already used by another program",
                )
                .to_owned(),
                true,
            ),
            Outcome::Denied => (
                crate::i18n::tr(
                    "权限不足，未能写入 /usr/local/bin",
                    "Permission denied writing to /usr/local/bin",
                )
                .to_owned(),
                true,
            ),
            Outcome::Failed(err) => (
                crate::i18n::tr_fmt!("操作失败：{err}", "Operation failed: {err}"),
                true,
            ),
        });
        self.request_redraw();
    }
}
