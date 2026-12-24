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
    let y = ag.bottom() + SETTINGS_GROUP_GAP;

    // 4. 自定义 Agent（手动添加轻量开源/自研 CLI 或 ACP Agent，联动新建终端、边栏、`?` 与远端 SSH 探测）。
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

/// 绘制「自定义 Agent」分组卡片（标题右侧 `+` 图标按钮 + 列表 + 图标删除按钮 + 可展开内联新增表单，零逐帧堆分配）。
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
    let (add_btn, y) = draw_heading_with_action(
        app,
        frame,
        x,
        y,
        w,
        tr("自定义 Agent", "Custom Agents"),
        clip,
    );
    let count = app.prefs_state.prefs.custom_agents.len();
    let form_open = app.settings.custom_agent_form.open;
    let can_add = count < crate::app::settings::prefs::MAX_CUSTOM_AGENTS;
    let interactive = can_add || form_open;
    let add_hovered = interactive && app.settings.hover == Some(Hit::AddCustomAgent);
    draw_button(frame, p, add_btn, clip, add_hovered, form_open);
    let add_color = if form_open || add_hovered {
        p.text
    } else if can_add {
        p.text_dim
    } else {
        p.text_dim.alpha(0.45)
    };
    icons::plus(frame, center(add_btn), 9.0, add_color, clip);
    push_clipped_hit(&mut app.settings.hits, add_btn, clip, Hit::AddCustomAgent);

    let total_rows = if form_open { count + 5 } else { count.max(1) };
    let card = Rect::new(x, y, w, SETTINGS_ROW * total_rows as f32);
    frame.rect_clipped(card, RADIUS_CARD, p.group_bg, clip);

    let mut ry = y;
    if count == 0 && !form_open {
        let empty_row = Rect::new(x, ry, w, SETTINGS_ROW);
        ui_text(
            frame,
            app,
            empty_row.x + SETTINGS_INSET,
            empty_row,
            tr("暂未添加自定义 Agent", "No custom Agents added"),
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

    if form_open {
        if count > 0 {
            draw_separator(frame, p, x, ry, w, clip);
        }
        // 1. 名称
        let r_name = Rect::new(x, ry, w, SETTINGS_ROW);
        draw_custom_agent_text_row(
            app,
            frame,
            r_name,
            tr("名称", "Name"),
            tr("例如 Forge", "e.g. Forge"),
            Focus::SettingsCustomAgentName,
            Hit::CustomAgentNameInput,
            clip,
        );
        ry += SETTINGS_ROW;
        draw_separator(frame, p, x, ry, w, clip);

        // 2. 启动命令
        let r_cmd = Rect::new(x, ry, w, SETTINGS_ROW);
        draw_custom_agent_text_row(
            app,
            frame,
            r_cmd,
            tr("启动命令", "Command"),
            tr("例如 forge 或 my-acp --stdio", "e.g. forge or my-acp --stdio"),
            Focus::SettingsCustomAgentCommand,
            Hit::CustomAgentCommandInput,
            clip,
        );
        ry += SETTINGS_ROW;
        draw_separator(frame, p, x, ry, w, clip);

        // 3. 可选快捷运行参数
        let r_tpl = Rect::new(x, ry, w, SETTINGS_ROW);
        draw_custom_agent_text_row(
            app,
            frame,
            r_tpl,
            tr("快捷运行参数", "Quick Run Args"),
            tr("可选，如 -p 或 run", "Optional, e.g. -p or run"),
            Focus::SettingsCustomAgentTemplate,
            Hit::CustomAgentTemplateInput,
            clip,
        );
        ry += SETTINGS_ROW;
        draw_separator(frame, p, x, ry, w, clip);

        // 4. ACP 协议开关
        let r_acp = Rect::new(x, ry, w, SETTINGS_ROW);
        let acp_on = app.settings.custom_agent_form.acp;
        draw_switch_row(
            app,
            frame,
            RowMeta::new(r_acp, clip, tr("ACP 协议", "ACP Protocol"), None),
            acp_on,
            Hit::CustomAgentAcpToggle,
        );
        ry += SETTINGS_ROW;
        draw_separator(frame, p, x, ry, w, clip);

        // 5. 错误/说明 + 取消/保存按钮
        let r_act = Rect::new(x, ry, w, SETTINGS_ROW);
        let save_label = tr("保存", "Save");
        let cancel_label = tr("取消", "Cancel");
        let save_w = pill_button_width(frame, app, save_label, 20.0, 0.0);
        let cancel_w = pill_button_width(frame, app, cancel_label, 20.0, 0.0);
        let bh = 24.0;
        let by = (r_act.y + (r_act.h - bh) * 0.5).round();
        let save_btn = Rect::new((r_act.right() - SETTINGS_INSET - save_w).round(), by, save_w, bh);
        let cancel_btn = Rect::new((save_btn.x - 8.0 - cancel_w).round(), by, cancel_w, bh);
        let msg_max_w = (cancel_btn.x - 10.0 - (r_act.x + SETTINGS_INSET)).max(0.0);
        if msg_max_w > 16.0 {
            let err_opt = app.settings.custom_agent_form.error.take();
            if let Some(ref err) = err_opt {
                let shown = truncate_end(frame, err, app.theme_state.fonts.ui_small, msg_max_w);
                ui_text_small(frame, app, r_act.x + SETTINGS_INSET, r_act, &shown, p.error, clip);
            } else if acp_on {
                let hint = tr(
                    "通过内置 acp-tty --cmd 桥接运行",
                    "Bridged via built-in acp-tty --cmd",
                );
                let shown = truncate_end(frame, hint, app.theme_state.fonts.ui_small, msg_max_w);
                ui_text_small(frame, app, r_act.x + SETTINGS_INSET, r_act, &shown, p.text_dim, clip);
            }
            app.settings.custom_agent_form.error = err_opt;
        }
        draw_pill_button(
            app,
            frame,
            PillButton {
                rect: cancel_btn,
                label: cancel_label,
                role: PillButtonRole::Secondary,
                hovered: app.settings.hover == Some(Hit::CustomAgentCancel),
                enabled: true,
            },
            clip,
        );
        push_clipped_hit(&mut app.settings.hits, cancel_btn, clip, Hit::CustomAgentCancel);
        draw_pill_button(
            app,
            frame,
            PillButton {
                rect: save_btn,
                label: save_label,
                role: PillButtonRole::Primary,
                hovered: app.settings.hover == Some(Hit::CustomAgentSave),
                enabled: true,
            },
            clip,
        );
        push_clipped_hit(&mut app.settings.hits, save_btn, clip, Hit::CustomAgentSave);
    }

    card.bottom()
}

/// 绘制单条已添加自定义 Agent 展示行（图标、名称、命令/ACP 标识与右侧图标删除按钮）。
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
    let badge_name = app
        .prefs_state
        .prefs
        .custom_agents
        .get(idx)
        .map_or("", |a| a.name.as_str());
    super::super::agent_icons::draw_custom_badge(
        frame,
        app,
        badge_name,
        icon_rect,
        p.accent,
        p.text,
        clip,
    );

    let del_size = (SETTINGS_ROW - 12.0).min(BUTTON);
    let del_btn = Rect::new(
        (row.right() - SETTINGS_INSET - del_size).round(),
        (row.y + (row.h - del_size) * 0.5).round(),
        del_size,
        del_size,
    );
    let del_hovered = app.settings.hover == Some(Hit::DeleteCustomAgent(idx));
    draw_button(frame, p, del_btn, clip, del_hovered, false);
    let del_color = if del_hovered { p.error } else { p.text_dim };
    icons::trash(frame, center(del_btn), del_color, clip);
    push_clipped_hit(&mut app.settings.hits, del_btn, clip, Hit::DeleteCustomAgent(idx));

    let text_x = icon_rect.right() + 8.0;
    let max_right = del_btn.x - 10.0;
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
        if agent.acp {
            name_buf.push_str("ACP · ");
        }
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

/// 绘制「自定义 Agent」表单的单行输入项。
#[allow(clippy::too_many_arguments)]
fn draw_custom_agent_text_row(
    app: &mut App,
    frame: &mut Frame<'_>,
    row: Rect,
    label: &str,
    placeholder: &str,
    focus_kind: Focus,
    hit: Hit,
    clip: Rect,
) {
    let palette = std::sync::Arc::clone(&app.theme_state.palette);
    let p = &*palette;
    let ctrl_w = 260.0_f32.min((row.w * 0.54).max(140.0));
    let rect = Rect::new(
        (row.right() - SETTINGS_INSET - ctrl_w).round(),
        (row.y + (row.h - SETTINGS_CONTROL_H) / 2.0).round(),
        ctrl_w,
        SETTINGS_CONTROL_H,
    );
    ui_text(frame, app, row.x + SETTINGS_INSET, row, label, p.text, clip);
    let focused = app.window_host.flags.focused && app.focus == focus_kind;
    field_box(app, frame, rect, p.editor_bg, focused, false);
    let area = Rect::new(
        rect.x + 8.0,
        rect.y,
        (rect.w - 16.0).max(0.0),
        rect.h,
    );
    let mut field = match focus_kind {
        Focus::SettingsCustomAgentName => {
            std::mem::take(&mut app.settings.custom_agent_form.name)
        }
        Focus::SettingsCustomAgentCommand => {
            std::mem::take(&mut app.settings.custom_agent_form.command)
        }
        _ => std::mem::take(&mut app.settings.custom_agent_form.inline_template),
    };
    let caret = draw_bar_field(app, frame, area, &mut field, placeholder, focused);
    match focus_kind {
        Focus::SettingsCustomAgentName => app.settings.custom_agent_form.name = field,
        Focus::SettingsCustomAgentCommand => app.settings.custom_agent_form.command = field,
        _ => app.settings.custom_agent_form.inline_template = field,
    }
    if caret.is_some() {
        app.ime.cursor = caret;
    }
    push_clipped_hit(&mut app.settings.hits, rect, clip, hit);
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
    let palette = std::sync::Arc::clone(&app.theme_state.palette);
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
        RowMeta::new(
            row,
            clip,
            SettingKey::InlineAgentExtraArgs.spec().title,
            Some(SettingKey::InlineAgentExtraArgs),
        ),
        rect.x,
    );
    let focused = app.window_host.flags.focused && app.focus == Focus::SettingsAgentArgs;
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
        app.ime.cursor = caret;
    }
    let visible = rect.intersect(clip);
    if visible.h > 0.0 && visible.w > 0.0 {
        app.settings.hits.push((visible, Hit::AgentExtraArgsInput));
    }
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
        let shown = truncate_end(frame, &preview, app.theme_state.fonts.ui_small, max_w);
        ui_text_small(frame, app, px, row, &shown, p.text_muted, clip);
    }
    let hovered = app.settings.hover == Some(Hit::CopyCommandPreview);
    draw_pill_button(
        app,
        frame,
        PillButton {
            rect: btn,
            label: btn_label,
            role: PillButtonRole::Secondary,
            hovered,
            enabled: true,
        },
        clip,
    );
    push_clipped_hit(&mut app.settings.hits, btn, clip, Hit::CopyCommandPreview);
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
    let install_w = pill_button_width(frame, app, install_label, 20.0, 0.0);
    let install_btn = Rect::new(
        row.right() - SETTINGS_INSET - install_w,
        row.y + (row.h - SETTINGS_CONTROL_H) / 2.0,
        install_w,
        SETTINGS_CONTROL_H,
    );

    let hint_x = title_end + 10.0;
    let hint_max_w = (install_btn.x - 10.0 - hint_x).max(0.0);
    if hint_max_w > 12.0 {
        let shown = truncate_end(frame, &hint, app.theme_state.fonts.ui_small, hint_max_w);
        ui_text_small(frame, app, hint_x, row, &shown, hint_color, clip);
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
        PillButton {
            rect: install_btn,
            label: install_label,
            role: install_role,
            hovered: install_hovered,
            enabled: !installing,
        },
        clip,
    );
    if !installing {
        push_clipped_hit(&mut app.settings.hits, install_btn, clip, install_hit);
    }
}
