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
    let palette = std::sync::Arc::clone(&app.theme_state.palette);
    let p = &*palette;

    // 1. Shell 分组。
    let y = draw_setting_group(
        app,
        frame,
        GroupLayout::new(clip, x, w, y),
        "Shell",
        &[SettingKey::Prompt, SettingKey::ShellIntegration],
    );

    // 2. 会话保活分组：本地后台保活 3 段式选择（关闭 / 仅活跃 / 全部）+ 内置守护进程实时状态与清理按钮。
    let y = y + SETTINGS_GROUP_GAP;
    let y = draw_heading(app, frame, x, y, w, tr("会话保活", "Session Keep-Alive"), clip);
    let keep_alive_h = setting_row_height(SettingKey::LocalKeepAlive);
    let keep_alive_group = Rect::new(x, y, w, keep_alive_h + SETTINGS_ROW);
    frame.rect_clipped(keep_alive_group, RADIUS_CARD, p.group_bg, clip);

    let mut ry = y;
    let r_keep_alive = Rect::new(x, ry, w, keep_alive_h);
    draw_setting_row(app, frame, r_keep_alive, SettingKey::LocalKeepAlive, clip);
    ry += keep_alive_h;

    draw_separator(frame, p, x, ry, w, clip);
    let r_daemon = Rect::new(x, ry, w, SETTINGS_ROW);
    draw_pty_daemon_status_row(app, frame, r_daemon, clip);
    let y = keep_alive_group.bottom();

    // 3. 跨端与远程分组：默认使用 herdr-core 开关、安装状态与 hc 路径（始终同步打标至 Herdr）。
    let y = y + SETTINGS_GROUP_GAP;
    let y = draw_heading(
        app,
        frame,
        x,
        y,
        w,
        tr("跨端与远程", "Cross-Device & Remote"),
        clip,
    );
    let backend_h = setting_row_height(SettingKey::TerminalBackend);
    let hc_path_h = setting_row_height(SettingKey::HcPath);
    let herdr_group = Rect::new(x, y, w, backend_h + SETTINGS_ROW + hc_path_h);
    frame.rect_clipped(herdr_group, RADIUS_CARD, p.group_bg, clip);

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
    let y = herdr_group.bottom();

    // 3. MCP 与远程分组（内置 MCP Server、远程 SSH/tmux Hooks、远程 Markdown 渲染与远端协作权限）。
    let y = y + SETTINGS_GROUP_GAP;
    let y = draw_heading(app, frame, x, y, w, tr("MCP 与 Hooks", "MCP & Hooks"), clip);
    let remote_md_h = setting_row_height(SettingKey::RemoteMdRender);
    let remote_ipc_h = setting_row_height(SettingKey::RemoteIpcPolicy);
    let has_trusted_hosts = !app.prefs_state.prefs.trusted_remote_hosts.is_empty();
    let trusted_h = if has_trusted_hosts { SETTINGS_ROW } else { 0.0 };
    let mcp_group = Rect::new(
        x,
        y,
        w,
        SETTINGS_ROW * 2.0 + remote_md_h + remote_ipc_h + trusted_h,
    );
    frame.rect_clipped(mcp_group, RADIUS_CARD, p.group_bg, clip);
    let r_mcp = Rect::new(x, y, w, SETTINGS_ROW);
    draw_mcp_server_row(app, frame, r_mcp, clip);
    draw_separator(frame, p, x, r_mcp.bottom(), w, clip);
    let r_remote = Rect::new(x, r_mcp.bottom(), w, SETTINGS_ROW);
    draw_remote_hooks_row(app, frame, r_remote, clip);
    draw_separator(frame, p, x, r_remote.bottom(), w, clip);
    let r_remote_md = Rect::new(x, r_remote.bottom(), w, remote_md_h);
    draw_setting_row(app, frame, r_remote_md, SettingKey::RemoteMdRender, clip);
    draw_separator(frame, p, x, r_remote_md.bottom(), w, clip);
    let r_remote_ipc = Rect::new(x, r_remote_md.bottom(), w, remote_ipc_h);
    draw_setting_row(app, frame, r_remote_ipc, SettingKey::RemoteIpcPolicy, clip);
    if has_trusted_hosts {
        draw_separator(frame, p, x, r_remote_ipc.bottom(), w, clip);
        let r_trusted = Rect::new(x, r_remote_ipc.bottom(), w, SETTINGS_ROW);
        draw_trusted_remote_hosts_row(app, frame, r_trusted, clip);
    }
    let y = mcp_group.bottom();

    // 4. macOS 系统分组（设为默认终端与 `/usr/local/bin/tinc` 命令行入口）。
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
        let shown = truncate_end(frame, tail.hint, app.theme_state.fonts.ui_small, hint_max_w);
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
        PillButton {
            rect: btn,
            label: tail.btn_label,
            role,
            hovered,
            enabled: tail.clickable,
        },
        clip,
    );
    if tail.clickable {
        push_clipped_hit(&mut app.settings.hits, btn, clip, tail.hit);
    }
}

/// 复用三档单行分段设置行渲染（标题与三档控件同行，下方全宽动态说明文案；零堆分配）。
#[allow(clippy::too_many_arguments)]
fn draw_three_segment_row<T: Copy + PartialEq>(
    app: &mut App,
    frame: &mut Frame<'_>,
    row: Rect,
    label: &str,
    key: SettingKey,
    current: T,
    choices: [(T, &str); 3],
    hit_for: impl Fn(T) -> Hit,
    clip: Rect,
) {
    let palette = std::sync::Arc::clone(&app.theme_state.palette);
    let p = &*palette;
    let x = row.x + SETTINGS_INSET;
    let content_w = (row.w - SETTINGS_INSET * 2.0).max(0.0);

    let font = Font::ui(app.theme_state.fonts.ui_small);
    let mut widths = [0.0f32; 3];
    let mut total_w = 0.0f32;
    for (i, (_, text)) in choices.iter().enumerate() {
        let w = (frame.measure(font, text) + 16.0).ceil().max(34.0);
        widths[i] = w;
        total_w += w;
    }
    let track_w = total_w + SEGMENT_SPACING * 2.0;
    let top_rect = Rect::new(row.x, row.y + 4.0, row.w, SETTINGS_CONTROL_H);
    let track = Rect::new(
        row.right() - SETTINGS_INSET - track_w,
        top_rect.y,
        track_w,
        SETTINGS_CONTROL_H,
    );

    let reset_hit = is_changed(
        &app.config,
        &app.transport_state.hc_runtime.config,
        &app.prefs_state.prefs,
        key,
    )
    .then_some(Hit::Reset(key));
    draw_row_label(
        app,
        frame,
        top_rect,
        clip,
        track.x,
        RowLabel {
            title: label,
            desc: None,
            reset_hit,
            enabled: true,
        },
    );

    let seg_at = |i: usize| {
        let mut offset = 0.0f32;
        for w in &widths[..i] {
            offset += *w;
        }
        Rect::new(
            track.x + SEGMENT_SPACING + offset,
            track.y + SEGMENT_SPACING,
            widths[i],
            track.h - SEGMENT_SPACING * 2.0,
        )
    };
    let active_idx = choices.iter().position(|(c, _)| *c == current);
    controls::segment_track(
        frame,
        p,
        track,
        p.group_bg,
        active_idx.map(seg_at),
        clip,
    );
    for (i, &(choice, text)) in choices.iter().enumerate() {
        let seg = seg_at(i);
        let selected = current == choice;
        let hit = hit_for(choice);
        let hovered = app.settings.hover == Some(hit);
        if hovered && !selected {
            frame.rect_clipped(seg, RADIUS_ROW, p.hover, clip);
        }
        let color = if selected || hovered {
            p.text
        } else {
            p.text_muted
        };
        let tw = frame.measure(font, text);
        let tx = (seg.x + (seg.w - tw) / 2.0).round();
        ui_text_small(frame, app, tx, seg, text, color, clip);
        let hit_rect = seg.intersect(clip);
        if hit_rect.h > 0.0 && hit_rect.w > 0.0 {
            app.settings.hits.push((hit_rect, hit));
        }
    }

    if let Some(desc) = setting_desc_for(app, key) {
        let desc_rect = Rect::new(row.x, top_rect.bottom() + 1.0, row.w, 18.0);
        if content_w > 8.0 {
            let shown = truncate_end(frame, &desc, app.theme_state.fonts.ui_small, content_w);
            ui_text_small(frame, app, x, desc_rect, &shown, p.text_muted, clip);
        }
    }
}

/// 绘制「本地后台保活」三档单行分段设置行。
pub(super) fn draw_local_keep_alive_row(
    app: &mut App,
    frame: &mut Frame<'_>,
    row: Rect,
    label: &str,
    clip: Rect,
) {
    let current = app.transport_state.hc_runtime.config.local_keep_alive;
    draw_three_segment_row(
        app,
        frame,
        row,
        label,
        SettingKey::LocalKeepAlive,
        current,
        [
            (LocalKeepAlive::Off, tr("关闭", "Off")),
            (LocalKeepAlive::BusyOnly, tr("仅活跃", "Active Only")),
            (LocalKeepAlive::All, tr("全部", "All")),
        ],
        Hit::LocalKeepAlive,
        clip,
    );
}

/// 绘制「远端协作权限」三档单行分段设置行（关闭 / 只读与通知 / 完全）。
pub(super) fn draw_remote_ipc_policy_row(
    app: &mut App,
    frame: &mut Frame<'_>,
    row: Rect,
    label: &str,
    clip: Rect,
) {
    use crate::app::settings::prefs::RemoteIpcPolicy;
    let current = app.prefs_state.prefs.remote_ipc_policy;
    draw_three_segment_row(
        app,
        frame,
        row,
        label,
        SettingKey::RemoteIpcPolicy,
        current,
        [
            (RemoteIpcPolicy::Off, tr("关闭", "Off")),
            (RemoteIpcPolicy::ReadAndNotify, tr("只读与通知", "Read & Notify")),
            (RemoteIpcPolicy::Full, tr("完全", "Full")),
        ],
        Hit::RemoteIpcPolicy,
        clip,
    );
}

/// 存在已显式信任的远端主机时，展示主机数量与一键「清空」按钮（复用 `scratch_text` 零堆分配）。
fn draw_trusted_remote_hosts_row(
    app: &mut App,
    frame: &mut Frame<'_>,
    row: Rect,
    clip: Rect,
) {
    use std::fmt::Write as _;

    let palette = std::sync::Arc::clone(&app.theme_state.palette);
    let p = &*palette;
    let end = ui_text(
        frame,
        app,
        row.x + SETTINGS_INSET,
        row,
        tr("已信任远端主机", "Trusted Remote Hosts"),
        p.text,
        clip,
    );
    let count = app.prefs_state.prefs.trusted_remote_hosts.len();
    let mut hint_buf = std::mem::take(&mut *app.runtime_caches.render_cache.scratch.text.borrow_mut());
    hint_buf.clear();
    if crate::i18n::is_en() {
        let noun = if count == 1 { "host" } else { "hosts" };
        let _ = write!(hint_buf, "{count} trusted {noun}");
    } else {
        let _ = write!(hint_buf, "已信任 {count} 台主机");
    }
    draw_action_row_tail(
        app,
        frame,
        row,
        end,
        ActionRowTail {
            hint: &hint_buf,
            hint_color: p.text_muted,
            btn_label: tr("清空", "Clear"),
            hit: Hit::ClearTrustedRemoteHosts,
            primary: false,
            clickable: true,
        },
        clip,
    );
    *app.runtime_caches.render_cache.scratch.text.borrow_mut() = hint_buf;
}

/// 绘制内置本地保活守护进程（`tinc pty-daemon`）实时状态与「清理后台会话」按钮（复用 `scratch_text` 零堆分配）。
pub(super) fn draw_pty_daemon_status_row(
    app: &mut App,
    frame: &mut Frame<'_>,
    row: Rect,
    clip: Rect,
) {
    use std::fmt::Write as _;

    let palette = std::sync::Arc::clone(&app.theme_state.palette);
    let p = &*palette;
    let busy = app.settings.pty_daemon_pruning;
    let status = app.settings.pty_daemon_status;

    let end = ui_text(
        frame,
        app,
        row.x + SETTINGS_INSET,
        row,
        tr("本地保活守护进程", "Local Keep-Alive Daemon"),
        p.text,
        clip,
    );

    let mut hint_buf = std::mem::take(&mut *app.runtime_caches.render_cache.scratch.text.borrow_mut());
    hint_buf.clear();
    let hint_color = if busy {
        hint_buf.push_str(tr("正在清理后台会话…", "Pruning detached sessions…"));
        p.accent
    } else if let Some((msg, is_err)) = &app.settings.pty_daemon_notice {
        hint_buf.push_str(msg);
        if *is_err { p.error } else { p.accent }
    } else if let Some(info) = status {
        if crate::i18n::is_en() {
            let noun = if info.total_sessions == 1 {
                "session"
            } else {
                "sessions"
            };
            if info.detached_sessions > 0 {
                let _ = write!(
                    hint_buf,
                    "Running · {} {noun} ({} detached)",
                    info.total_sessions, info.detached_sessions
                );
            } else {
                let _ = write!(hint_buf, "Running · {} {noun}", info.total_sessions);
            }
        } else if info.detached_sessions > 0 {
            let _ = write!(
                hint_buf,
                "运行中 · {} 个会话（{} 个后台）",
                info.total_sessions, info.detached_sessions
            );
        } else {
            let _ = write!(hint_buf, "运行中 · {} 个会话", info.total_sessions);
        }
        p.text_dim
    } else {
        hint_buf.push_str(tr("未运行", "Not running"));
        p.text_dim
    };

    let btn_label = if busy {
        tr("清理中…", "Pruning…")
    } else {
        tr("清理后台会话", "Prune Detached")
    };
    let clickable = !busy && status.is_some();
    draw_action_row_tail(
        app,
        frame,
        row,
        end,
        ActionRowTail {
            hint: &hint_buf,
            hint_color,
            btn_label,
            hit: Hit::PrunePtyDaemon,
            primary: false,
            clickable,
        },
        clip,
    );
    *app.runtime_caches.render_cache.scratch.text.borrow_mut() = hint_buf;
}

/// 绘制 `herdr-core` 安装状态与一键安装/更新按钮。
pub(super) fn draw_hc_status_row(app: &mut App, frame: &mut Frame<'_>, row: Rect, clip: Rect) {
    use crate::app::hc;

    let palette = std::sync::Arc::clone(&app.theme_state.palette);
    let p = &*palette;
    let busy = app.settings.hc_installing;
    let installed_path = app.settings.hc_bin_path.as_deref();
    let installed = installed_path.is_some();
    let can_install = hc::can_install();

    let end = ui_text(frame, app, row.x + SETTINGS_INSET, row, "Herdr", p.text, clip);
    let (hint, hint_color): (String, Color) = if busy {
        (tr("正在下载并安装 Herdr…", "Downloading and installing Herdr…").to_owned(), p.accent)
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
        tr("更新 Herdr", "Update Herdr")
    } else {
        tr("安装 Herdr", "Install Herdr")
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
    let palette = std::sync::Arc::clone(&app.theme_state.palette);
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

    let palette = std::sync::Arc::clone(&app.theme_state.palette);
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
                app.runtime_caches.probes.shells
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
        RowMeta::new(
            row,
            clip,
            t!("settings-terminal-shell"),
            Some(SettingKey::DefaultShell),
        ),
        &display,
        "",
        Hit::DefaultShellMenu,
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
        RowMeta::new(
            row,
            clip,
            t!("settings-terminal-start-folder"),
            Some(SettingKey::StartFolder),
        ),
        &display,
        "",
        Hit::StartFolderMenu,
    );
}

/// 绘制「hc 路径」文本输入行（留空时显示「自动检测」占位符，Enter 或失焦自动保存）。
pub(super) fn draw_hc_path_row(app: &mut App, frame: &mut Frame<'_>, row: Rect, clip: Rect) {
    let palette = std::sync::Arc::clone(&app.theme_state.palette);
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
        RowMeta::new(
            row,
            clip,
            SettingKey::HcPath.spec().title,
            Some(SettingKey::HcPath),
        ),
        rect.x,
    );
    let focused = app.window_host.flags.focused && app.focus == Focus::SettingsHcPath;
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
        app.ime.cursor = caret;
    }
    let visible = rect.intersect(clip);
    if visible.h > 0.0 && visible.w > 0.0 {
        app.settings.hits.push((visible, Hit::HcPathInput));
    }
}

/// 绘制内置 MCP Server 行（提供一键复制 JSON 配置片段）。
fn draw_mcp_server_row(app: &mut App, frame: &mut Frame<'_>, row: Rect, clip: Rect) {
    let palette = std::sync::Arc::clone(&app.theme_state.palette);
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
    let palette = std::sync::Arc::clone(&app.theme_state.palette);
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
                "已复制远程 Hooks 安装脚本到剪贴板",
                "Copied remote Hooks setup script to clipboard",
            ),
            p.accent,
        )
    } else {
        (
            tr("用于 SSH / tmux 远程主机", "For remote SSH / tmux hosts"),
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

