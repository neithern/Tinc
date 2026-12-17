//! 设置页「Agent」页面：终端 `?` / `？` 快捷指令、上下文与通知、以及 AI Agent 集成列表。

use super::*;
use crate::agent_setup::{AgentKind, AgentStatus};
use super::integration::{ActionRowTail, draw_action_row_tail};

/// 「快捷指令」分组底部紧凑命令模板预览行高度（逻辑像素）。
const PREVIEW_ROW_H: f32 = 34.0;

/// 绘制左侧栏「Agent」图标（14×14 四角星芒，对齐 `icons::*` 1.35px 线宽）。
pub(super) fn draw_agent_page_icon(
    frame: &mut Frame<'_>,
    (cx, cy): (f32, f32),
    color: Color,
    clip: Rect,
) {
    let r = 6.2;
    let inner = 1.9;
    let pts = [
        (cx, cy - r),
        (cx + inner, cy - inner),
        (cx + r, cy),
        (cx + inner, cy + inner),
        (cx, cy + r),
        (cx - inner, cy + inner),
        (cx - r, cy),
        (cx - inner, cy - inner),
        (cx, cy - r),
    ];
    let shapes = [
        Stroke::Line(pts[0].0, pts[0].1, pts[1].0, pts[1].1),
        Stroke::Line(pts[1].0, pts[1].1, pts[2].0, pts[2].1),
        Stroke::Line(pts[2].0, pts[2].1, pts[3].0, pts[3].1),
        Stroke::Line(pts[3].0, pts[3].1, pts[4].0, pts[4].1),
        Stroke::Line(pts[4].0, pts[4].1, pts[5].0, pts[5].1),
        Stroke::Line(pts[5].0, pts[5].1, pts[6].0, pts[6].1),
        Stroke::Line(pts[6].0, pts[6].1, pts[7].0, pts[7].1),
        Stroke::Line(pts[7].0, pts[7].1, pts[8].0, pts[8].1),
    ];
    frame.stroke(&shapes, 1.35, color, clip);
}

/// 绘制独立「Agent」设置页：
/// 1. 快捷指令（`?` / `？`）+ 命令模板预览；
/// 2. 上下文与通知；
/// 3. Agent 集成（MCP Server、远程 Hooks 与已安装 Agent 列表，支持设为默认）。
pub(super) fn draw_agent_page(
    app: &mut App,
    frame: &mut Frame<'_>,
    clip: Rect,
    x: f32,
    w: f32,
    y: f32,
) -> f32 {
    let palette = std::sync::Arc::clone(&app.palette);
    let p = &*palette;

    // 1. 快捷指令分组 + 底部紧凑命令模板预览行。
    let y = draw_heading(
        app,
        frame,
        x,
        y,
        w,
        tr("快捷指令", "Inline Commands"),
        clip,
    );
    let keys = [
        SettingKey::InlineAgentEnabled,
        SettingKey::DefaultAgent,
        SettingKey::InlineAgentPermissionMode,
        SettingKey::InlineAgentExtraArgs,
    ];
    let rows_h: f32 = keys.iter().map(|&k| setting_row_height_for(app, k)).sum();
    let group1 = Rect::new(x, y, w, rows_h + PREVIEW_ROW_H);
    frame.rect_clipped(group1, RADIUS_CARD, p.group_bg, clip);
    let mut ry = y;
    for (i, &key) in keys.iter().enumerate() {
        let h = setting_row_height_for(app, key);
        let row = Rect::new(x, ry, w, h);
        if i > 0 {
            draw_separator(frame, p, x, row.y, w, clip);
        }
        draw_setting_row(app, frame, row, key, clip);
        ry += h;
    }
    draw_separator(frame, p, x, ry, w, clip);
    let preview_row = Rect::new(x, ry, w, PREVIEW_ROW_H);
    draw_command_preview_row(app, frame, preview_row, clip);
    let y = group1.bottom();

    // 2. 上下文与通知分组。
    let y = y + SETTINGS_GROUP_GAP;
    let y = draw_setting_group(
        app,
        frame,
        clip,
        x,
        w,
        y,
        tr("上下文与通知", "Context & Notifications"),
        &[SettingKey::InlineAgentAttachErrorContext, SettingKey::AgentNotify],
    );

    // 3. Agent 集成（MCP Server、远程 Hooks 与本机已检测到的 Agent，支持刷新与设为默认）。
    let y = y + SETTINGS_GROUP_GAP;
    let heading_rect = Rect::new(
        x + SETTINGS_INSET,
        y,
        w - SETTINGS_INSET * 2.0,
        SETTINGS_TITLE,
    );
    ui_text_small(
        frame,
        app,
        heading_rect.x,
        heading_rect,
        tr("Agent 集成", "Agent Integrations"),
        p.text_dim,
        clip,
    );
    let btn_size = (SETTINGS_TITLE - 2.0).min(BUTTON);
    let refresh_btn = Rect::new(
        (heading_rect.right() - btn_size).round(),
        (heading_rect.y + (heading_rect.h - btn_size) / 2.0).round(),
        btn_size,
        btn_size,
    );
    let refreshing = app.settings.probe_in_flight;
    let refresh_hovered = !refreshing && app.settings.hover == Some(Hit::RefreshAgents);
    draw_button(frame, p, refresh_btn, clip, refresh_hovered, false);
    let refresh_color = if refresh_hovered { p.text } else { p.text_dim };
    if refreshing {
        icons::refresh_turned(
            frame,
            center(refresh_btn),
            icons::spin_turn(),
            refresh_color,
            clip,
        );
    } else {
        icons::refresh(frame, center(refresh_btn), refresh_color, clip);
    }
    let refresh_hit = refresh_btn.intersect(clip);
    if !refreshing && refresh_hit.h > 0.0 && refresh_hit.w > 0.0 {
        app.settings.hits.push((refresh_hit, Hit::RefreshAgents));
    }
    let y = heading_rect.bottom();

    let installed = std::mem::take(&mut app.settings.installed_agents);
    let total_rows = installed.len().max(1) + 2;
    let ag = Rect::new(x, y, w, SETTINGS_ROW * total_rows as f32);
    frame.rect_clipped(ag, RADIUS_CARD, p.group_bg, clip);
    let mut ry = y;
    let mcp_row = Rect::new(x, ry, w, SETTINGS_ROW);
    draw_mcp_server_row(app, frame, mcp_row, clip);
    ry += SETTINGS_ROW;
    draw_separator(frame, p, x, ry, w, clip);
    let remote_row = Rect::new(x, ry, w, SETTINGS_ROW);
    draw_remote_hooks_row(app, frame, remote_row, clip);
    ry += SETTINGS_ROW;
    draw_separator(frame, p, x, ry, w, clip);
    if installed.is_empty() {
        let empty_row = Rect::new(x, ry, w, SETTINGS_ROW);
        let empty_text = if app.settings.probe_in_flight {
            tr("正在检测已安装的 AI Agent…", "Detecting installed AI Agents…")
        } else {
            tr("未检测到已安装的 AI Agent", "No installed AI Agents detected")
        };
        ui_text(
            frame,
            app,
            empty_row.x + SETTINGS_INSET,
            empty_row,
            empty_text,
            p.text_muted,
            clip,
        );
    } else {
        for (idx, &(kind, status)) in installed.iter().enumerate() {
            if idx > 0 {
                draw_separator(frame, p, x, ry, w, clip);
            }
            let row = Rect::new(x, ry, w, SETTINGS_ROW);
            draw_agent_integration_row(app, frame, row, kind, status, clip);
            ry += SETTINGS_ROW;
        }
    }
    app.settings.installed_agents = installed;
    ag.bottom()
}

/// 绘制「默认 Agent」原生下拉选择行（选中具体 Agent 时在名称前同步展示官方徽标）。
pub(super) fn draw_default_agent_row(
    app: &mut App,
    frame: &mut Frame<'_>,
    row: Rect,
    clip: Rect,
) {
    let palette = std::sync::Arc::clone(&app.palette);
    let p = &*palette;
    let size = app.fonts.ui;
    let (selected_kind, main, more): (Option<AgentKind>, &str, &str) = match app.prefs.default_agent {
        None => (None, tr("自动选择（首个已安装）", "Auto (First Installed)"), ""),
        Some(kind) => {
            let probing_initial = app.settings.probe_in_flight
                && app.settings.installed_agents.is_empty()
                && app.installed_agents_mask == 0;
            let installed = probing_initial || app.is_agent_locally_installed(kind);
            if installed {
                (Some(kind), kind.display_name(), "")
            } else {
                (Some(kind), kind.display_name(), tr("（未检测到）", " (Not Detected)"))
            }
        }
    };
    let icon_size = 14.0;
    let icon_gap = if selected_kind.is_some() { icon_size + 6.0 } else { 0.0 };
    let arrow_w = 16.0;
    let chrome_w = 10.0 + SETTINGS_GLYPH_PAD + arrow_w;
    let main_w = frame.measure(Font::ui(size), main);
    let more_w = frame.measure(Font::ui(size), more);
    let max_ctrl_w = 220.0_f32.min((row.w * 0.44).max(110.0));
    let ctrl_w = (icon_gap + main_w + more_w + chrome_w).ceil().clamp(64.0, max_ctrl_w);
    let rect = Rect::new(
        row.right() - SETTINGS_INSET + SETTINGS_GLYPH_PAD - ctrl_w,
        row.y + (row.h - SETTINGS_CONTROL_H) / 2.0,
        ctrl_w,
        SETTINGS_CONTROL_H,
    );
    draw_label_with_reset(
        app,
        frame,
        row,
        SettingKey::DefaultAgent.spec().title,
        Some(SettingKey::DefaultAgent),
        rect.x,
        clip,
    );
    if app.settings.hover == Some(Hit::DefaultAgentMenu) {
        frame.rect_clipped(rect, RADIUS_ROW, p.hover, clip);
    }

    let area = Rect::new(
        rect.x + 10.0,
        rect.y,
        (rect.w - chrome_w).max(0.0),
        rect.h,
    );
    let room = (area.w - more_w - icon_gap).max(0.0);
    let shown = truncate_end(frame, main, size, room);
    let text_w = frame.measure(Font::ui(size), &shown) + more_w;
    let content_x = area.right() - text_w - icon_gap;
    let text_clip = area.intersect(clip);
    if let Some(kind) = selected_kind {
        let icon_rect = Rect::new(
            content_x.round(),
            (area.y + (area.h - icon_size) * 0.5).round(),
            icon_size,
            icon_size,
        );
        agent_icons::draw(frame, kind, icon_rect, p.text, text_clip);
    }
    let tx = content_x + icon_gap;
    let end = ui_text(frame, app, tx, area, &shown, p.text_muted, text_clip);
    if !more.is_empty() {
        ui_text(frame, app, end, area, more, p.text_dim, text_clip);
    }

    let arrows = (
        rect.right() - SETTINGS_GLYPH_PAD - 3.0,
        rect.y + rect.h / 2.0,
    );
    icons::up_down(frame, arrows, p.text_dim, clip);

    let hit_rect = rect.intersect(clip);
    if hit_rect.h > 0.0 && hit_rect.w > 0.0 {
        app.settings.hits.push((hit_rect, Hit::DefaultAgentMenu));
    }
}

/// 绘制「附加 CLI 参数」单行输入框（位于 `Box<SettingsUi>` 内，Enter 或失焦自动保存）。
pub(super) fn draw_agent_extra_args_row(
    app: &mut App,
    frame: &mut Frame<'_>,
    row: Rect,
    clip: Rect,
) {
    let palette = std::sync::Arc::clone(&app.palette);
    let p = &*palette;
    let ctrl_w = 240.0_f32.min((row.w * 0.48).max(120.0));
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
        SettingKey::InlineAgentExtraArgs.spec().title,
        Some(SettingKey::InlineAgentExtraArgs),
        rect.x,
        clip,
    );
    let focused = app.focused && app.focus == Focus::SettingsAgentArgs;
    field_box(app, frame, rect, p.editor_bg, focused, false);
    let area = Rect::new(
        rect.x + 8.0,
        rect.y,
        (rect.w - 16.0).max(0.0),
        rect.h,
    );
    let placeholder = tr("例如 --model sonnet", "e.g. --model sonnet");
    let mut field = std::mem::take(&mut app.settings.agent_extra_args);
    let caret = draw_bar_field(app, frame, area, &mut field, placeholder, focused);
    app.settings.agent_extra_args = field;
    if caret.is_some() {
        app.ime_cursor = caret;
    }
    let visible = rect.intersect(clip);
    if visible.h > 0.0 && visible.w > 0.0 {
        app.settings.hits.push((visible, Hit::AgentExtraArgsInput));
    }
}

/// 绘制紧凑无交互命令模板预览行（随默认 Agent、权限模式与附加参数实时联动，右侧提供一键复制按钮）。
fn draw_command_preview_row(app: &mut App, frame: &mut Frame<'_>, row: Rect, clip: Rect) {
    let palette = std::sync::Arc::clone(&app.palette);
    let p = &*palette;
    let label = tr("命令预览", "Preview");
    let label_end = ui_text_small(
        frame,
        app,
        row.x + SETTINGS_INSET,
        row,
        label,
        p.text_dim,
        clip,
    );
    let btn_label = if app.settings.command_preview_copied {
        tr("已复制", "Copied")
    } else {
        tr("复制", "Copy")
    };
    let bw = pill_button_width(frame, app, btn_label, 16.0, 0.0);
    let bh = 22.0;
    let btn = Rect::new(
        (row.right() - SETTINGS_INSET - bw).round(),
        (row.y + (row.h - bh) * 0.5).round(),
        bw,
        bh,
    );
    let preview = app.current_inline_agent_preview();
    let px = label_end + 12.0;
    let max_w = (btn.x - 10.0 - px).max(0.0);
    if max_w > 16.0 {
        let shown = truncate_end(frame, &preview, app.fonts.ui_small, max_w);
        ui_text_small(frame, app, px, row, &shown, p.text_muted, clip);
    }
    let hovered = app.settings.hover == Some(Hit::CopyCommandPreview);
    draw_pill_button(
        app,
        frame,
        btn,
        btn_label,
        PillButtonRole::Secondary,
        hovered,
        true,
        clip,
    );
    let hit_rect = btn.intersect(clip);
    if hit_rect.h > 0.0 && hit_rect.w > 0.0 {
        app.settings.hits.push((hit_rect, Hit::CopyCommandPreview));
    }
}

/// 绘制单个 AI Agent 集成行（含「默认 / 设为默认」标记按钮与「一键配置 / 更新配置」按钮）。
fn draw_agent_integration_row(
    app: &mut App,
    frame: &mut Frame<'_>,
    row: Rect,
    kind: AgentKind,
    status: AgentStatus,
    clip: Rect,
) {
    let palette = std::sync::Arc::clone(&app.palette);
    let p = &*palette;
    let icon_size = 15.0;
    let icon_rect = Rect::new(
        row.x + SETTINGS_INSET,
        row.y + (row.h - icon_size) / 2.0,
        icon_size,
        icon_size,
    );
    agent_icons::draw(frame, kind, icon_rect, p.text, clip);
    let title_end = ui_text(
        frame,
        app,
        row.x + SETTINGS_INSET + 22.0,
        row,
        kind.display_name(),
        p.text,
        clip,
    );
    let (hint, hint_color): (String, Color) = if let Some((k, msg, is_err)) =
        &app.settings.agent_notice
        && *k == kind
    {
        (msg.clone(), if *is_err { p.error } else { p.accent })
    } else {
        (status.summary().to_owned(), p.text_dim)
    };
    let installing = app.settings.installing_agents.contains(&kind);
    let complete = status.is_complete();
    let install_label = if installing {
        tr("配置中…", "Configuring…")
    } else if complete {
        tr("更新配置", "Update")
    } else if status.supports_hooks {
        tr("一键配置", "Configure")
    } else {
        tr("安装 Skill", "Install Skill")
    };
    let install_w = pill_button_width(frame, app, install_label, 20.0, 0.0);
    let install_btn = Rect::new(
        row.right() - SETTINGS_INSET - install_w,
        row.y + (row.h - SETTINGS_CONTROL_H) / 2.0,
        install_w,
        SETTINGS_CONTROL_H,
    );

    // 「设为默认」切换/标记按钮（位于配置按钮左侧）。
    let is_default = app.prefs.default_agent == Some(kind);
    let default_label = if is_default {
        tr("默认", "Default")
    } else {
        tr("设为默认", "Set Default")
    };
    let default_w = pill_button_width(frame, app, default_label, 16.0, 0.0);
    let default_btn = Rect::new(
        install_btn.x - 8.0 - default_w,
        row.y + (row.h - SETTINGS_CONTROL_H) / 2.0,
        default_w,
        SETTINGS_CONTROL_H,
    );

    let hint_x = title_end + 10.0;
    let hint_max_w = (default_btn.x - 10.0 - hint_x).max(0.0);
    if hint_max_w > 12.0 {
        let shown = truncate_end(frame, &hint, app.fonts.ui_small, hint_max_w);
        ui_text_small(frame, app, hint_x, row, &shown, hint_color, clip);
    }

    if is_default {
        frame.rect_clipped(default_btn, RADIUS_ROW, p.accent.alpha(0.16), clip);
        let tw = frame.measure(Font::ui(app.fonts.ui_small), default_label);
        let tx = (default_btn.x + (default_btn.w - tw) / 2.0).round();
        ui_text_small(frame, app, tx, default_btn, default_label, p.accent, clip);
    } else {
        let def_hit = Hit::SetDefaultAgent(kind);
        let def_hovered = app.settings.hover == Some(def_hit);
        draw_pill_button(
            app,
            frame,
            default_btn,
            default_label,
            PillButtonRole::Secondary,
            def_hovered,
            true,
            clip,
        );
        let hit_rect = default_btn.intersect(clip);
        if hit_rect.h > 0.0 && hit_rect.w > 0.0 {
            app.settings.hits.push((hit_rect, def_hit));
        }
    }

    let install_hit = Hit::InstallAgent(kind);
    let install_hovered = app.settings.hover == Some(install_hit);
    let install_role = if !installing && !complete {
        PillButtonRole::Primary
    } else {
        PillButtonRole::Secondary
    };
    draw_pill_button(
        app,
        frame,
        install_btn,
        install_label,
        install_role,
        install_hovered,
        !installing,
        clip,
    );
    if !installing {
        let hit_rect = install_btn.intersect(clip);
        if hit_rect.h > 0.0 && hit_rect.w > 0.0 {
            app.settings.hits.push((hit_rect, install_hit));
        }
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
            tr(
                "内置 tinc mcp（stdio JSON-RPC 2.0）",
                "Built-in tinc mcp (stdio JSON-RPC 2.0)",
            ),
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

/// 绘制远程 Agent Hooks 行（一键复制可在 SSH / tmux 主机执行的 OSC 7501 安装脚本）。
fn draw_remote_hooks_row(app: &mut App, frame: &mut Frame<'_>, row: Rect, clip: Rect) {
    let palette = std::sync::Arc::clone(&app.palette);
    let p = &*palette;
    let end = ui_text(
        frame,
        app,
        row.x + SETTINGS_INSET,
        row,
        tr("远程 Agent Hooks", "Remote Agent Hooks"),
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
            tr(
                "无需远端安装 Tinc，粘贴到 SSH 主机执行（支持 tmux）",
                "No remote Tinc needed; run on SSH host (tmux supported)",
            ),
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
