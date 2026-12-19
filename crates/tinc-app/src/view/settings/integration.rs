//! 设置页「集成」页面与各项外部集成行（Agent、MCP、远程 Hooks、herdr-core、默认终端、Shell 与启动目录）。

use super::*;

/// 绘制集成设置页：Shell 集成、后端配置（含 `herdr-core` 状态、路径与同步开关），以及 macOS 下的系统集成。
pub(super) fn draw_integration_page(
    app: &mut App,
    frame: &mut Frame<'_>,
    clip: Rect,
    x: f32,
    w: f32,
    y: f32,
) -> f32 {
    let palette = std::sync::Arc::clone(&app.palette);
    let p = &*palette;

    // 1. Shell 分组。
    let y = draw_setting_group(
        app,
        frame,
        clip,
        x,
        w,
        y,
        "Shell",
        &[SettingKey::Prompt, SettingKey::ShellIntegration],
    );

    // 2. 后端分组：常驻展示默认终端后端与 herdr-core 安装状态、hc 路径、「同步显示到 Herdr」开关
    // （即使用户默认使用本地 PTY，仍可通过菜单临时新建 herdr-core 终端，需要独立配置这些选项）。
    let y = y + SETTINGS_GROUP_GAP;
    let y = draw_heading(app, frame, x, y, w, tr("后端", "Backend"), clip);
    let backend_h = setting_row_height(SettingKey::TerminalBackend);
    let hc_path_h = setting_row_height(SettingKey::HcPath);
    let show_in_herdr_h = setting_row_height(SettingKey::HcShowInHerdr);
    let backend_group = Rect::new(
        x,
        y,
        w,
        backend_h + SETTINGS_ROW + hc_path_h + show_in_herdr_h,
    );
    frame.rect_clipped(backend_group, RADIUS_CARD, p.group_bg, clip);

    let mut ry = y;
    let r_backend = Rect::new(x, ry, w, backend_h);
    draw_setting_row(app, frame, r_backend, SettingKey::TerminalBackend, clip);
    ry += backend_h;

    draw_separator(frame, p, x, ry, w, clip);
    let r_status = Rect::new(x, ry, w, SETTINGS_ROW);
    draw_hc_status_row(app, frame, r_status, clip);
    ry += SETTINGS_ROW;

    draw_separator(frame, p, x, ry, w, clip);
    let r_path = Rect::new(x, ry, w, hc_path_h);
    draw_setting_row(app, frame, r_path, SettingKey::HcPath, clip);
    ry += hc_path_h;

    draw_separator(frame, p, x, ry, w, clip);
    let r_show = Rect::new(x, ry, w, show_in_herdr_h);
    draw_setting_row(app, frame, r_show, SettingKey::HcShowInHerdr, clip);
    let y = backend_group.bottom();

    // 3. MCP 与远程分组（内置 MCP Server 与远程 SSH/tmux Hooks）。
    let y = y + SETTINGS_GROUP_GAP;
    let y = draw_heading(app, frame, x, y, w, tr("MCP 与远程", "MCP & Remote"), clip);
    let mcp_group = Rect::new(x, y, w, SETTINGS_ROW * 2.0);
    frame.rect_clipped(mcp_group, RADIUS_CARD, p.group_bg, clip);
    let r_mcp = Rect::new(x, y, w, SETTINGS_ROW);
    draw_mcp_server_row(app, frame, r_mcp, clip);
    draw_separator(frame, p, x, r_mcp.bottom(), w, clip);
    let r_remote = Rect::new(x, r_mcp.bottom(), w, SETTINGS_ROW);
    draw_remote_hooks_row(app, frame, r_remote, clip);
    let y = mcp_group.bottom();

    // 4. 系统分组（macOS：默认终端与 tinc 命令）。
    #[cfg(target_os = "macos")]
    let y = {
        let y = y + SETTINGS_GROUP_GAP;
        let y = draw_heading(app, frame, x, y, w, tr("系统", "System"), clip);
        let g = Rect::new(x, y, w, SETTINGS_ROW * 2.0);
        frame.rect_clipped(g, RADIUS_CARD, p.group_bg, clip);
        let r0 = Rect::new(x, y, w, SETTINGS_ROW);
        draw_default_terminal_row(app, frame, r0, clip);
        draw_separator(frame, p, x, r0.bottom(), w, clip);
        let r1 = Rect::new(x, r0.bottom(), w, SETTINGS_ROW);
        draw_shell_command_row(app, frame, r1, clip);
        g.bottom()
    };

    y
}

pub(super) struct ActionRowTail<'a> {
    pub(super) hint: &'a str,
    pub(super) hint_color: Color,
    pub(super) btn_label: &'a str,
    pub(super) hit: Hit,
    pub(super) primary: bool,
    pub(super) clickable: bool,
}

/// 绘制设置行的状态副标题（自动截断）与右侧胶囊操作按钮。
pub(super) fn draw_action_row_tail(
    app: &mut App,
    frame: &mut Frame<'_>,
    row: Rect,
    title_end: f32,
    tail: ActionRowTail<'_>,
    clip: Rect,
) {
    let bw = pill_button_width(frame, app, tail.btn_label, 20.0, 0.0);
    let btn = Rect::new(
        row.right() - SETTINGS_INSET - bw,
        row.y + (row.h - SETTINGS_CONTROL_H) / 2.0,
        bw,
        SETTINGS_CONTROL_H,
    );
    let hint_x = title_end + 10.0;
    let hint_max_w = (btn.x - 10.0 - hint_x).max(0.0);
    if hint_max_w > 12.0 {
        let shown = truncate_end(frame, tail.hint, app.fonts.ui_small, hint_max_w);
        ui_text_small(frame, app, hint_x, row, &shown, tail.hint_color, clip);
    }
    let hovered = app.settings.hover == Some(tail.hit);
    let role = if tail.primary {
        PillButtonRole::Primary
    } else {
        PillButtonRole::Secondary
    };
    draw_pill_button(
        app,
        frame,
        btn,
        tail.btn_label,
        role,
        hovered,
        tail.clickable,
        clip,
    );
    if tail.clickable {
        let hit = btn.intersect(clip);
        if hit.h > 0.0 && hit.w > 0.0 {
            app.settings.hits.push((hit, tail.hit));
        }
    }
}

/// 绘制 `herdr-core` 安装状态与一键安装/更新按钮。
pub(super) fn draw_hc_status_row(app: &mut App, frame: &mut Frame<'_>, row: Rect, clip: Rect) {
    use crate::app::hc;

    let palette = std::sync::Arc::clone(&app.palette);
    let p = &*palette;
    let busy = app.settings.hc_installing;
    let installed_path = app.settings.hc_bin_path.as_deref();
    let installed = installed_path.is_some();
    let can_install = hc::can_install();

    let end = ui_text(frame, app, row.x + SETTINGS_INSET, row, "herdr-core", p.text, clip);
    let (hint, hint_color): (String, Color) = if busy {
        (tr("正在下载并安装 herdr-core…", "Downloading and installing herdr-core…").to_owned(), p.accent)
    } else if let Some((msg, is_err)) = &app.settings.hc_install_notice {
        (msg.clone(), if *is_err { p.error } else { p.accent })
    } else if installed {
        (tr("已安装", "Installed").to_owned(), p.text_dim)
    } else if can_install {
        (tr("未安装，可一键安装至 ~/.local/bin", "Not installed; one-click install to ~/.local/bin").to_owned(), p.text_dim)
    } else {
        (tr("未安装（当前系统暂不支持一键安装）", "Not installed (one-click install unavailable on this OS)").to_owned(), p.text_dim)
    };

    let btn_label = if busy {
        tr("安装中…", "Installing…")
    } else if installed {
        tr("更新 herdr-core", "Update herdr-core")
    } else {
        tr("安装 herdr-core", "Install herdr-core")
    };
    let clickable = !busy && can_install;
    draw_action_row_tail(
        app,
        frame,
        row,
        end,
        ActionRowTail {
            hint: &hint,
            hint_color,
            btn_label,
            hit: Hit::InstallHerdrCore,
            primary: clickable && !installed,
            clickable,
        },
        clip,
    );
}

#[cfg(target_os = "macos")]
pub(super) fn draw_default_terminal_row(app: &mut App, frame: &mut Frame<'_>, row: Rect, clip: Rect) {
    let palette = std::sync::Arc::clone(&app.palette);
    let p = &*palette;
    let is_default = app.settings.default_terminal;
    let end = ui_text(frame, app, row.x + SETTINGS_INSET, row, tr("默认终端", "Default Terminal"), p.text, clip);
    let hint = if is_default {
        tr("当前为默认（.command / ssh://）", "Currently default (.command / ssh://)")
    } else {
        tr("接管 .command、可执行文件与 ssh://", "Handle .command, executables, and ssh://")
    };
    let toggling = app.settings.toggling_default_terminal;
    let btn_label = if is_default {
        tr("恢复系统终端", "Restore Terminal.app")
    } else {
        tr("设为默认终端", "Set as Default")
    };
    draw_action_row_tail(
        app,
        frame,
        row,
        end,
        ActionRowTail {
            hint,
            hint_color: p.text_dim,
            btn_label,
            hit: Hit::ToggleDefaultTerminal,
            primary: !toggling && !is_default,
            clickable: !toggling,
        },
        clip,
    );
}

#[cfg(target_os = "macos")]
pub(super) fn draw_shell_command_row(app: &mut App, frame: &mut Frame<'_>, row: Rect, clip: Rect) {
    use crate::shell_command::InstallStatus;

    let palette = std::sync::Arc::clone(&app.palette);
    let p = &*palette;
    let status = app.settings.shell_command_status;
    let busy = app.settings.shell_command_busy;

    let end = ui_text(frame, app, row.x + SETTINGS_INSET, row, tr("命令行工具", "CLI Command"), p.text, clip);
    let (hint, hint_color): (String, Color) = if busy {
        (tr("正在等待系统授权…", "Waiting for authorization…").to_owned(), p.accent)
    } else if let Some((msg, is_err)) = &app.settings.shell_command_notice {
        (msg.clone(), if *is_err { p.error } else { p.accent })
    } else {
        match status {
            InstallStatus::Installed => (tr("已安装至 /usr/local/bin/tinc", "Installed at /usr/local/bin/tinc").to_owned(), p.text_dim),
            InstallStatus::Outdated => (tr("已指向旧路径，可更新至当前版本", "Points to an older path; ready to update").to_owned(), p.text_dim),
            InstallStatus::Occupied => (tr("/usr/local/bin/tinc 已被其他程序占用", "/usr/local/bin/tinc is owned by another program").to_owned(), p.error),
            InstallStatus::NotInstalled => (tr("安装到 /usr/local/bin，供终端与 Agent 调用", "Install to /usr/local/bin for shell & Agent use").to_owned(), p.text_dim),
        }
    };

    let btn_label = if busy {
        tr("授权中…", "Authorizing…")
    } else {
        match status {
            InstallStatus::Installed => tr("卸载命令", "Uninstall"),
            InstallStatus::Outdated => tr("更新 tinc 命令", "Update tinc"),
            InstallStatus::Occupied => tr("已被占用", "Occupied"),
            InstallStatus::NotInstalled => tr("安装 tinc 命令", "Install tinc"),
        }
    };
    draw_action_row_tail(
        app,
        frame,
        row,
        end,
        ActionRowTail {
            hint: &hint,
            hint_color,
            btn_label,
            hit: Hit::ToggleShellCommand,
            primary: !busy && matches!(status, InstallStatus::NotInstalled | InstallStatus::Outdated),
            clickable: !busy && status != InstallStatus::Occupied,
        },
        clip,
    );
}

pub(super) fn draw_default_shell_row(app: &mut App, frame: &mut Frame<'_>, row: Rect, clip: Rect) {
    let display = match app
        .config
        .terminal_shell
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        None => t!("settings-terminal-shell-default").to_owned(),
        Some(raw) => {
            let matched = command_words(raw).and_then(|(prog, args)| {
                app.shells
                    .iter()
                    .find(|s| s.program == prog && s.args == args)
                    .map(|s| s.name.clone())
            });
            matched.unwrap_or_else(|| raw.to_owned())
        }
    };
    draw_popup_row(
        app,
        frame,
        row,
        t!("settings-terminal-shell"),
        SettingKey::DefaultShell,
        &display,
        "",
        Hit::DefaultShellMenu,
        clip,
    );
}

pub(super) fn draw_start_folder_row(app: &mut App, frame: &mut Frame<'_>, row: Rect, clip: Rect) {
    let display = match app
        .config
        .terminal_start_folder
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        None => t!("settings-terminal-start-folder-default").to_owned(),
        Some(raw) => crate::paths::shorten_home(raw),
    };
    draw_popup_row(
        app,
        frame,
        row,
        t!("settings-terminal-start-folder"),
        SettingKey::StartFolder,
        &display,
        "",
        Hit::StartFolderMenu,
        clip,
    );
}

/// 绘制「hc 路径」文本输入行（留空时显示「自动检测」占位符，Enter 或失焦自动保存）。
pub(super) fn draw_hc_path_row(app: &mut App, frame: &mut Frame<'_>, row: Rect, clip: Rect) {
    let palette = std::sync::Arc::clone(&app.palette);
    let p = &*palette;
    let ctrl_w = 220.0_f32.min((row.w * 0.44).max(120.0));
    let rect = Rect::new(
        (row.right() - SETTINGS_INSET - ctrl_w).round(),
        (row.y + (row.h - SETTINGS_CONTROL_H) / 2.0).round(),
        ctrl_w,
        SETTINGS_CONTROL_H,
    );
    draw_label_with_reset(
        app,
        frame,
        row,
        SettingKey::HcPath.spec().title,
        Some(SettingKey::HcPath),
        rect.x,
        clip,
    );
    let focused = app.focused && app.focus == Focus::SettingsHcPath;
    field_box(app, frame, rect, p.editor_bg, focused, false);
    let area = Rect::new(
        rect.x + 8.0,
        rect.y,
        (rect.w - 16.0).max(0.0),
        rect.h,
    );
    let placeholder = app
        .settings
        .hc_bin_path
        .as_deref()
        .map(crate::paths::shorten_home)
        .unwrap_or_else(|| tr("自动检测", "Auto-detect").to_owned());
    let mut field = std::mem::take(&mut app.settings.hc_path);
    let caret = draw_bar_field(
        app,
        frame,
        area,
        &mut field,
        &placeholder,
        focused,
    );
    app.settings.hc_path = field;
    if caret.is_some() {
        app.ime_cursor = caret;
    }
    let visible = rect.intersect(clip);
    if visible.h > 0.0 && visible.w > 0.0 {
        app.settings.hits.push((visible, Hit::HcPathInput));
    }
}

/// 绘制内置 MCP Server 行（提供一键复制 JSON 配置片段）。
fn draw_mcp_server_row(app: &mut App, frame: &mut Frame<'_>, row: Rect, clip: Rect) {
    let palette = std::sync::Arc::clone(&app.palette);
    let p = &*palette;
    let end = ui_text(
        frame,
        app,
        row.x + SETTINGS_INSET,
        row,
        "MCP Server",
        p.text,
        clip,
    );
    let (hint, hint_color) = if app.settings.mcp_copied {
        (
            tr(
                "已复制 mcpServers JSON 配置到剪贴板",
                "Copied mcpServers JSON config to clipboard",
            ),
            p.accent,
        )
    } else {
        (
            tr("stdio 模式（tinc mcp）", "stdio mode (tinc mcp)"),
            p.text_dim,
        )
    };
    let btn_label = if app.settings.mcp_copied {
        tr("已复制", "Copied")
    } else {
        tr("复制配置", "Copy Config")
    };
    draw_action_row_tail(
        app,
        frame,
        row,
        end,
        ActionRowTail {
            hint,
            hint_color,
            btn_label,
            hit: Hit::CopyMcpConfig,
            primary: false,
            clickable: true,
        },
        clip,
    );
}

/// 绘制远程 Hooks 行（一键复制可在 SSH / tmux 主机执行的 OSC 7501 安装脚本）。
fn draw_remote_hooks_row(app: &mut App, frame: &mut Frame<'_>, row: Rect, clip: Rect) {
    let palette = std::sync::Arc::clone(&app.palette);
    let p = &*palette;
    let end = ui_text(
        frame,
        app,
        row.x + SETTINGS_INSET,
        row,
        tr("远程 Hooks", "Remote Hooks"),
        p.text,
        clip,
    );
    let (hint, hint_color) = if app.settings.remote_hooks_copied {
        (
            tr(
                "已复制远端 Hooks 安装脚本到剪贴板",
                "Copied remote Hooks setup script to clipboard",
            ),
            p.accent,
        )
    } else {
        (
            tr("用于 SSH / tmux 远端主机", "For remote SSH / tmux hosts"),
            p.text_dim,
        )
    };
    let btn_label = if app.settings.remote_hooks_copied {
        tr("已复制", "Copied")
    } else {
        tr("复制脚本", "Copy Script")
    };
    draw_action_row_tail(
        app,
        frame,
        row,
        end,
        ActionRowTail {
            hint,
            hint_color,
            btn_label,
            hit: Hit::CopyRemoteHooks,
            primary: false,
            clickable: true,
        },
        clip,
    );
}

