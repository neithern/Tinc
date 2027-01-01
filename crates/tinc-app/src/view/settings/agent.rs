//! 设置页「Agent」页面：终端 `?` / `？` 快捷指令、上下文与通知、以及自定义 Agent 列表。

use super::*;

/// 绘制独立「Agent」设置页：
/// 1. 快捷指令（`?` / `？`）；
/// 2. 上下文与通知；
/// 3. 自定义 Agent（自动发现一键添加的轻量开源/自研 CLI Agent）。
pub(super) fn draw_agent_page(
    app: &mut App,
    frame: &mut Frame<'_>,
    clip: Rect,
    x: f32,
    w: f32,
    y: f32,
) -> f32 {
    // 1. 快捷指令分组（直接复用 `Page::Agent.sections()`）。
    let y = if let Some(inline) = Page::Agent.section_containing(SettingKey::InlineAgentEnabled) {
        draw_setting_group(
            app,
            frame,
            GroupLayout::new(clip, x, w, y),
            inline.title.get(),
            inline.items,
        )
    } else {
        y
    };

    // 2. 状态与提醒分组（直接复用 `Page::Agent.sections()`，避免双处维护平台条件列表）。
    let y = if let Some(status_alert) = Page::Agent.section_containing(SettingKey::AgentNotify) {
        draw_setting_group(
            app,
            frame,
            GroupLayout::new(clip, x, w, y + SETTINGS_GROUP_GAP),
            status_alert.title.get(),
            status_alert.items,
        )
    } else {
        y
    };

    // 3. 自定义 Agent（自动发现一键添加的轻量开源/自研 CLI Agent，联动新建终端、边栏、`?` 与远端 SSH 探测）。
    draw_custom_agents_section(app, frame, clip, x, w, y + SETTINGS_GROUP_GAP)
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
    let title = Page::Agent
        .section_containing(SettingKey::AgentAutoDetect)
        .map_or("", |section| section.title.get());
    let y = draw_heading(app, frame, x, y, w, title, clip);
    let detect_h = setting_row_height(SettingKey::AgentAutoDetect);
    let count = app.prefs_state.prefs.custom_agents.len();
    let total_rows = count.max(1);
    let card = Rect::new(x, y, w, detect_h + SETTINGS_ROW * total_rows as f32);
    if rect_visible_in(card, clip) {
        frame.rect_clipped(card, RADIUS_CARD, p.group_bg, clip);
    }

    let detect_row = Rect::new(x, y, w, detect_h);
    draw_setting_row(app, frame, detect_row, SettingKey::AgentAutoDetect, clip);

    let mut ry = y + detect_h;
    draw_separator(frame, p, x, ry, w, clip);
    if count == 0 {
        let empty_row = Rect::new(x, ry, w, SETTINGS_ROW);
        if rect_visible_in(empty_row, clip) {
            ui_text(
                frame,
                app,
                empty_row.x + SETTINGS_INSET,
                empty_row,
                tr("暂无自定义 Agent", "No custom Agents"),
                p.text_muted,
                clip,
            );
        }
        return card.bottom();
    }
    for idx in 0..count {
        let row = Rect::new(x, ry, w, SETTINGS_ROW);
        if rect_visible_in(row, clip) {
            if idx > 0 {
                draw_separator(frame, p, x, ry, w, clip);
            }
            draw_custom_agent_item_row(app, frame, row, idx, clip);
        }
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
    if !rect_visible_in(row, clip) {
        return;
    }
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
        1.0,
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
            true,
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
