//! 设置页「Agent」页面：终端 `?` / `？` 快捷指令、上下文与通知、以及本机已安装的 AI Agent 列表。

use super::*;
use crate::agent::{AgentKind, AgentStatus};

/// 「快捷指令」分组底部紧凑命令模板预览行高度（逻辑像素）。
const PREVIEW_ROW_H: f32 = 34.0;

/// 绘制独立「Agent」设置页：
/// 1. 快捷指令（`?` / `？`）+ 命令模板预览；
/// 2. 上下文与通知；
/// 3. 已安装的 Agent（本机检测到的 CLI Agent 列表与一键配置）。
pub(super) fn draw_agent_page(
    app: &mut App,
    frame: &mut Frame<'_>,
    clip: Rect,
    x: f32,
    w: f32,
    y: f32,
) -> f32 {
    let palette = std::sync::Arc::clone(&app.theme_state.palette);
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
    let rows_h: f32 = keys.iter().map(|&k| setting_row_height(k)).sum();
    let group1 = Rect::new(x, y, w, rows_h + PREVIEW_ROW_H);
    frame.rect_clipped(group1, RADIUS_CARD, p.group_bg, clip);
    let mut ry = y;
    for (i, &key) in keys.iter().enumerate() {
        let h = setting_row_height(key);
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

    // 2. 上下文与通知分组（直接复用 `Page::Agent.sections()`，避免双处维护平台条件列表）。
    let y = y + SETTINGS_GROUP_GAP;
    let context_notify_items = crate::app::settings::Page::Agent.sections()[1].items;
    let y = draw_setting_group(
        app,
        frame,
        GroupLayout::new(clip, x, w, y),
        tr("上下文与通知", "Context & Notifications"),
        context_notify_items,
    );

    // 3. 已安装的 Agent（本机检测到的 CLI Agent 列表，支持刷新与一键配置）。
    let y = y + SETTINGS_GROUP_GAP;
    let (refresh_btn, y) = draw_heading_with_action(
        app,
        frame,
        x,
        y,
        w,
        tr("已安装的 Agent", "Installed Agents"),
        clip,
    );
    let refreshing = app.runtime_caches.probes.agents_probe_started_at.is_some();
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
    if !refreshing {
        push_clipped_hit(&mut app.settings.hits, refresh_btn, clip, Hit::RefreshAgents);
    }

    let installed = std::mem::take(&mut app.settings.installed_agents);
    let total_rows = installed.len().max(1);
    let ag = Rect::new(x, y, w, SETTINGS_ROW * total_rows as f32);
    frame.rect_clipped(ag, RADIUS_CARD, p.group_bg, clip);
    let mut ry = y;
    if installed.is_empty() {
        let empty_row = Rect::new(x, ry, w, SETTINGS_ROW);
        let empty_text = if app.runtime_caches.probes.agents_probe_started_at.is_some() {
            tr("正在检测 Agent…", "Detecting Agents…")
        } else {
            tr("未检测到 Agent", "No Agents detected")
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
    let y = ag.bottom() + SETTINGS_GROUP_GAP;

    // 4. 自定义 Agent（自动发现一键添加的轻量开源/自研 CLI Agent，联动新建终端、边栏、`?` 与远端 SSH 探测）。
    draw_custom_agents_section(app, frame, clip, x, w, y)
}

/// 绘制分组标题与右侧对齐的图标按钮矩形，返回 `(按钮矩形, 下一行 y)`。
fn draw_heading_with_action(
    app: &App,
    frame: &mut Frame<'_>,
    x: f32,
    y: f32,
    w: f32,
    title: &str,
    clip: Rect,
) -> (Rect, f32) {
    let palette = std::sync::Arc::clone(&app.theme_state.palette);
    let p = &*palette;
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
        title,
        p.text_dim,
        clip,
    );
    let btn_size = (SETTINGS_TITLE - 2.0).min(BUTTON);
    let btn = Rect::new(
        (heading_rect.right() - btn_size).round(),
        (heading_rect.y + (heading_rect.h - btn_size) / 2.0).round(),
        btn_size,
        btn_size,
    );
    (btn, heading_rect.bottom())
}

/// 绘制「自定义 Agent」分组卡片（列表 + 图标删除按钮，零逐帧堆分配）。
fn draw_custom_agents_section(
    app: &mut App,
    frame: &mut Frame<'_>,
    clip: Rect,
    x: f32,
    w: f32,
    y: f32,
) -> f32 {
    let palette = std::sync::Arc::clone(&app.theme_state.palette);
    let p = &*palette;
    let y = draw_heading(app, frame, x, y, w, tr("自定义 Agent", "Custom Agents"), clip);
    let count = app.prefs_state.prefs.custom_agents.len();
    let total_rows = count.max(1);
    let card = Rect::new(x, y, w, SETTINGS_ROW * total_rows as f32);
    frame.rect_clipped(card, RADIUS_CARD, p.group_bg, clip);

    let mut ry = y;
    if count == 0 {
        let empty_row = Rect::new(x, ry, w, SETTINGS_ROW);
        ui_text(
            frame,
            app,
            empty_row.x + SETTINGS_INSET,
            empty_row,
            tr("暂无自定义 Agent", "No custom Agents"),
            p.text_muted,
            clip,
        );
        return card.bottom();
    }
    for idx in 0..count {
        if idx > 0 {
            draw_separator(frame, p, x, ry, w, clip);
        }
        let row = Rect::new(x, ry, w, SETTINGS_ROW);
        draw_custom_agent_item_row(app, frame, row, idx, clip);
        ry += SETTINGS_ROW;
    }

    card.bottom()
}

/// 绘制单条已添加自定义 Agent 展示行（图标、名称/行内重命名输入框、命令与右侧重命名/删除图标按钮）。
fn draw_custom_agent_item_row(
    app: &mut App,
    frame: &mut Frame<'_>,
    row: Rect,
    idx: usize,
    clip: Rect,
) {
    let palette = std::sync::Arc::clone(&app.theme_state.palette);
    let p = &*palette;
    let icon_size = 16.0;
    let icon_rect = Rect::new(
        row.x + SETTINGS_INSET,
        row.y + (row.h - icon_size) / 2.0,
        icon_size,
        icon_size,
    );
    let renaming = app.settings.custom_agent_rename_idx == Some(idx);
    let saved_name = app
        .prefs_state
        .prefs
        .custom_agents
        .get(idx)
        .map_or("", |a| a.name.as_str());
    let badge_name = if renaming {
        let editing = app.settings.custom_agent_rename.text().trim();
        if editing.is_empty() {
            saved_name
        } else {
            editing
        }
    } else {
        saved_name
    };
    super::super::agent_icons::draw_custom_badge(
        frame,
        app,
        badge_name,
        icon_rect,
        p.accent,
        p.text,
        clip,
    );

    let btn_size = (SETTINGS_ROW - 12.0).min(BUTTON);
    let btn_y = (row.y + (row.h - btn_size) * 0.5).round();
    let del_btn = Rect::new(
        (row.right() - SETTINGS_INSET - btn_size).round(),
        btn_y,
        btn_size,
        btn_size,
    );
    let del_hovered = app.settings.hover == Some(Hit::DeleteCustomAgent(idx));
    draw_button(frame, p, del_btn, clip, del_hovered, false);
    let del_color = if del_hovered { p.error } else { p.text_dim };
    icons::trash(frame, center(del_btn), del_color, clip);
    push_clipped_hit(&mut app.settings.hits, del_btn, clip, Hit::DeleteCustomAgent(idx));

    let rename_btn = Rect::new((del_btn.x - 4.0 - btn_size).round(), btn_y, btn_size, btn_size);
    let rename_hovered = app.settings.hover == Some(Hit::RenameCustomAgent(idx));
    draw_button(frame, p, rename_btn, clip, rename_hovered, renaming);
    let rename_color = if renaming {
        p.accent
    } else if rename_hovered {
        p.text
    } else {
        p.text_dim
    };
    if renaming {
        icons::check(frame, center(rename_btn), 10.0, rename_color, clip);
    } else {
        icons::stroke(frame, icons::Icon::Edit, center(rename_btn), rename_color, clip);
    }
    push_clipped_hit(
        &mut app.settings.hits,
        rename_btn,
        clip,
        Hit::RenameCustomAgent(idx),
    );

    let text_x = icon_rect.right() + 8.0;
    let max_right = rename_btn.x - 10.0;
    if renaming {
        let input_w = (max_right - text_x).clamp(80.0, 220.0);
        let input_rect = Rect::new(
            text_x,
            (row.y + (row.h - SETTINGS_CONTROL_H) * 0.5).round(),
            input_w,
            SETTINGS_CONTROL_H,
        );
        widgets::draw_settings_text_box(
            app,
            frame,
            input_rect,
            clip,
            SettingsTextField::CustomAgentRename,
            tr("输入名称", "Enter name"),
        );
        return;
    }

    let mut name_buf =
        std::mem::take(&mut *app.runtime_caches.render_cache.scratch.text.borrow_mut());
    name_buf.clear();
    if let Some(agent) = app.prefs_state.prefs.custom_agents.get(idx) {
        name_buf.push_str(&agent.name);
    }
    let name_w = (max_right - text_x).max(0.0);
    let name_shown = truncate_end(frame, &name_buf, app.theme_state.fonts.ui, name_w);
    let name_end = ui_text(frame, app, text_x, row, &name_shown, p.text, clip);

    name_buf.clear();
    if let Some(agent) = app.prefs_state.prefs.custom_agents.get(idx) {
        name_buf.push_str(&agent.command);
    }
    let detail_x = name_end + 10.0;
    let detail_w = (max_right - detail_x).max(0.0);
    if detail_w > 24.0 {
        let shown = truncate_end(frame, &name_buf, app.theme_state.fonts.ui_small, detail_w);
        ui_text_small(frame, app, detail_x, row, &shown, p.text_dim, clip);
    }
    *app.runtime_caches.render_cache.scratch.text.borrow_mut() = name_buf;
}

/// 绘制「默认 Agent」原生下拉选择行（选中具体 Agent 时在名称前同步展示官方徽标）。
pub(super) fn draw_default_agent_row(
    app: &mut App,
    frame: &mut Frame<'_>,
    row: Rect,
    clip: Rect,
) {
    let palette = std::sync::Arc::clone(&app.theme_state.palette);
    let p = &*palette;
    let size = app.theme_state.fonts.ui;
    let (selected_kind, main, more): (Option<AgentKind>, &str, &str) = match app.prefs_state.prefs.default_agent {
        None => (None, tr("自动选择（首个已安装）", "Auto (First Installed)"), ""),
        Some(kind) => {
            let probing_initial = (!app.runtime_caches.probes.agents_probed || app.runtime_caches.probes.agents_probe_started_at.is_some())
                && app.settings.installed_agents.is_empty()
                && app.runtime_caches.probes.installed_agents_mask == 0;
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
        RowMeta::new(
            row,
            clip,
            SettingKey::DefaultAgent.spec().title,
            Some(SettingKey::DefaultAgent),
        ),
        rect.x,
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

    push_clipped_hit(&mut app.settings.hits, rect, clip, Hit::DefaultAgentMenu);
}

/// 绘制「附加 CLI 参数」单行输入框（位于 `Box<SettingsUi>` 内，Enter 或失焦自动保存）。
pub(super) fn draw_agent_extra_args_row(
    app: &mut App,
    frame: &mut Frame<'_>,
    row: Rect,
    clip: Rect,
) {
    draw_text_input_row(
        app,
        frame,
        row,
        clip,
        TextInputRow {
            field: SettingsTextField::AgentExtraArgs,
            label: SettingKey::InlineAgentExtraArgs.spec().title,
            key: Some(SettingKey::InlineAgentExtraArgs),
            placeholder: tr("例如 --model sonnet", "e.g. --model sonnet"),
            max_w: 240.0,
            width_ratio: 0.48,
            min_w: 120.0,
        },
    );
}

/// 绘制紧凑无交互命令模板预览行（随默认 Agent、权限模式与附加参数实时联动，右侧提供一键复制按钮）。
fn draw_command_preview_row(app: &mut App, frame: &mut Frame<'_>, row: Rect, clip: Rect) {
    let palette = std::sync::Arc::clone(&app.theme_state.palette);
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
    let preview = app.current_inline_agent_preview();
    draw_action_row_tail(
        app,
        frame,
        row,
        label_end,
        ActionRowTail {
            hint: &preview,
            hint_color: p.text_muted,
            btn_label,
            hit: Hit::CopyCommandPreview,
            primary: false,
            clickable: true,
        },
        clip,
    );
}

/// 绘制单个 AI Agent 集成行（含「一键配置 / 重新配置」按钮）。
fn draw_agent_integration_row(
    app: &mut App,
    frame: &mut Frame<'_>,
    row: Rect,
    kind: AgentKind,
    status: AgentStatus,
    clip: Rect,
) {
    let palette = std::sync::Arc::clone(&app.theme_state.palette);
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
        tr("重新配置", "Reconfigure")
    } else if status.supports_hooks {
        tr("一键配置", "Configure")
    } else {
        tr("安装 Skill", "Install Skill")
    };
    draw_action_row_tail(
        app,
        frame,
        row,
        title_end,
        ActionRowTail {
            hint: &hint,
            hint_color,
            btn_label: install_label,
            hit: Hit::InstallAgent(kind),
            primary: !installing && !complete,
            clickable: !installing,
        },
        clip,
    );
    if installing {
        widgets::draw_settings_row_progress(app, frame, p, row, None, clip);
    }
}
