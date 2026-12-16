//! 设置浮层（`⌘,`）绘制（几乎原样对齐 `winc-app/src/view/settings.rs` 样式，只保留终端相关项）：
//! 两栏圆角卡片（左侧 `group_bg` 含顶部搜索框与 `selected_inactive` 选中行，右侧 `editor_bg`
//! 无硬分隔线、`draw_card_frame` 外阴影、「设置 › 分类」面包屑标题、圆角分组卡片与细分隔线、
//! 分段控件、透明悬停步进器、圆钮开关、4 列 16:10 `mini_window` 主题缩略图与双环选中框、
//! 「恢复默认」链接、Winc 风格按键帽、以及居中图标与点击复制版本号的关于页）。

use cpui_render::{Color, Font, Frame, Rect, Stroke};
use winc_config::{Config, TerminalRightClick};
use winc_i18n::t;

use crate::i18n::{is_en, is_zh_hant, tr};

use super::*;
use crate::app::settings::{
    ALL_SETTINGS, DEFAULT_FONT_WEIGHT, Hit, Page, SettingKey, ZOOM_STEPS, is_changed,
};
use crate::app::terminal::command_words;
use crate::app::hc::TerminalBackend;
use crate::app::{App, Focus};
use crate::icons::{self, Direction};
use crate::theme::{
    BUTTON, CODE_FONT, Palette, RADIUS_CARD, RADIUS_ROW, RADIUS_TAB, SETTINGS_BOTTOM,
    SETTINGS_CONTROL_H, SETTINGS_GLYPH_PAD, SETTINGS_GROUP_GAP, SETTINGS_H, SETTINGS_HEADER,
    SETTINGS_INSET, SETTINGS_LOGO, SETTINGS_MARGIN, SETTINGS_NAV_GAP, SETTINGS_NAV_ROW,
    SETTINGS_NAV_W, SETTINGS_PAD, SETTINGS_ROW, SETTINGS_STEP_W, SETTINGS_SWITCH_H,
    SETTINGS_SWITCH_W, SETTINGS_TITLE, SETTINGS_VALUE_W, SETTINGS_W, UI_FONT,
};

/// 分段控件内滑块与底槽之间的间距（逻辑像素，与 Winc `layout/workspace/sidebar.rs` 一致）。
const SEGMENT_SPACING: f32 = 2.0;
/// 独立设置窗口右侧正文区的最大阅读宽度（逻辑像素，对齐 Winc `46fedcf85`）。
const STANDALONE_CONTENT_MAX_W: f32 = 680.0;
/// 主题网格列数与间距（与 Winc `layout/settings` 一致）。
const THEME_COLUMNS: usize = 4;
const THEME_GRID_GAP: f32 = 14.0;
const THEME_GRID_PAD: f32 = 14.0;
const THEME_NAME_H: f32 = 24.0;
const THUMB_RADIUS: f32 = 6.0;
/// 快捷键按键帽高度（逻辑像素，与 Winc `view/settings/keys.rs::CHIP_H` 一致）。
const CHIP_H: f32 = 20.0;
/// 名称下方还有一行说明文字时的行高（逻辑像素，与 Winc `SETTINGS_ROW_TALL` 一致）。
const SETTINGS_ROW_TALL: f32 = 54.0;

/// 绘制设置界面（支持独立全窗口模式与弹窗卡片模式）并更新命中列表与最大滚动量。
pub(super) fn draw(app: &mut App, frame: &mut Frame<'_>, draw_scrim: bool) {
    app.settings.hits.clear();
    let palette = std::sync::Arc::clone(&app.palette);
    let p = &*palette;
    let standalone = app.is_settings_window;
    let full = Rect::new(0.0, 0.0, app.window_size.0, app.window_size.1);
    if !standalone && draw_scrim {
        frame.rect(full, p.scrim_strong);
    }

    let card = if standalone {
        full
    } else {
        let card_w = SETTINGS_W.min((app.window_size.0 - SETTINGS_MARGIN * 2.0).max(500.0));
        let card_h = SETTINGS_H.min((app.window_size.1 - SETTINGS_MARGIN * 2.0).max(360.0));
        Rect::new(
            ((app.window_size.0 - card_w) / 2.0).round(),
            ((app.window_size.1 - card_h) / 2.0).round(),
            card_w,
            card_h,
        )
    };
    let nav_w = SETTINGS_NAV_W.min(card.w * 0.30);
    let nav = Rect::new(card.x, card.y, nav_w, card.h);

    if standalone {
        frame.rect(card, p.editor_bg);
        frame.rect(nav, p.group_bg);
        frame.rect(
            Rect::new(nav.right() - 1.0, nav.y, 1.0, nav.h),
            p.separator,
        );
    } else {
        draw_card_frame(frame, p, card, RADIUS_CARD);
        frame.rounded(card, RADIUS_CARD, p.editor_bg);
        let r = RADIUS_CARD;
        frame.rect_clipped(nav, [r, 0.0, 0.0, r], p.group_bg, card);
    }

    // 左侧顶部搜索框（独立窗口在 macOS 非全屏时下移至红绿灯下方，对齐 Winc `46fedcf85`）。
    let is_fullscreen = app
        .window
        .as_ref()
        .is_some_and(|w| w.fullscreen().is_some());
    let (search_inset, search_top) = if standalone {
        let top = if cfg!(target_os = "macos") && !is_fullscreen {
            SETTINGS_HEADER
        } else {
            12.0
        };
        (10.0, top)
    } else {
        (12.0, 12.0)
    };
    let search = Rect::new(
        nav.x + search_inset,
        nav.y + search_top,
        nav.w - search_inset * 2.0,
        SETTINGS_CONTROL_H,
    );
    let search_caret = draw_search(app, frame, search);
    if search_caret.is_some() {
        app.ime_cursor = search_caret;
    }
    app.settings.hits.push((search, Hit::Search));

    // 左侧分类导航。
    let searching = app.settings.searching();
    let mut ny = search.bottom() + 12.0;
    for &page in Page::ALL {
        let row = Rect::new(nav.x + 10.0, ny, nav.w - 20.0, SETTINGS_NAV_ROW);
        let current = page == app.settings.page && !searching;
        let hovered = app.settings.hover == Some(Hit::Page(page));
        if current {
            frame.rect_clipped(row, RADIUS_TAB, p.selected_inactive, nav);
        } else if hovered {
            frame.rect_clipped(row, RADIUS_TAB, p.hover, nav);
        }
        let icon = (row.x + 16.0, row.y + row.h / 2.0);
        match page {
            Page::Appearance => icons::appearance(frame, icon, p.text, nav),
            Page::Terminal => icons::console(frame, icon, p.text, nav),
            Page::Interaction => icons::sliders(frame, icon, p.text, nav),
            Page::QuickTerminal => draw_quick_terminal_icon(frame, icon, p.text, nav),
            Page::Integration => icons::modules(frame, icon, p.text, nav),
            Page::Shortcuts => icons::keyboard(frame, icon, p.text, nav),
            Page::About => icons::about(frame, icon, p.text, nav),
        }
        ui_text(frame, app, row.x + 32.0, row, page.title(), p.text, nav);
        app.settings.hits.push((row, Hit::Page(page)));
        ny += SETTINGS_NAV_ROW + SETTINGS_NAV_GAP;
    }

    // 右侧标题栏：「设置 › 分类名」；独立窗口在 macOS 使用 52px 顶栏高度以与红绿灯垂直居中对齐，无内置关闭按钮，滚动后显露 1px 底线。
    let right = Rect::new(nav.right(), card.y, card.right() - nav.right(), card.h);
    let header_h = SETTINGS_HEADER;
    let header = Rect::new(right.x, right.y, right.w, header_h);
    let hx = ui_text(
        frame,
        app,
        header.x + SETTINGS_PAD,
        header,
        tr("设置", "Settings"),
        p.text_muted,
        header,
    );
    let arrow = (hx + 10.0, header.y + header.h / 2.0);
    icons::chevron(frame, arrow, 6.5, Direction::Right, p.text_dim, header);
    let page_title = if searching {
        tr("搜索结果", "Search Results")
    } else {
        app.settings.page.title()
    };
    let page_title_end = ui_text(frame, app, hx + 20.0, header, page_title, p.text, header);

    let open_right = if standalone {
        header.right() - SETTINGS_PAD
    } else {
        let close = Rect::new(
            header.right() - SETTINGS_PAD - BUTTON,
            header.y + (header.h - BUTTON) / 2.0,
            BUTTON,
            BUTTON,
        );
        draw_button(frame, p, close, card, app.settings.hover == Some(Hit::Close), false);
        icons::close(frame, center(close), 7.0, p.text_muted, close);
        app.settings.hits.push((close, Hit::Close));
        close.x - 8.0
    };

    // 右上角「打开设置文件…」按钮：直接打开 config.json。
    let open_label = tr("打开设置文件…", "Open Settings File…");
    let open_tw = frame.measure(Font::ui(app.fonts.ui_small), open_label);
    let open_w = (open_tw + 16.0).ceil();
    let open_x = (open_right - open_w).round();
    if open_x > page_title_end + 12.0 {
        let open_btn = Rect::new(
            open_x,
            header.y + (header.h - BUTTON) / 2.0,
            open_w,
            BUTTON,
        );
        let hovered = app.settings.hover == Some(Hit::OpenConfig);
        if hovered {
            frame.rect_clipped(open_btn, RADIUS_TAB, p.hover, header);
        }
        let fg = if hovered { p.text } else { p.text_muted };
        let tx = (open_btn.x + (open_btn.w - open_tw) / 2.0).round();
        ui_text_small(frame, app, tx, open_btn, open_label, fg, header);
        app.settings.hits.push((open_btn, Hit::OpenConfig));
    }

    if standalone && app.settings.scroll > 0.5 {
        frame.rect(
            Rect::new(header.x, header.bottom() - 1.0, header.w, 1.0),
            p.separator,
        );
    }

    // 右侧正文区（裁剪到标题下方；独立窗口在宽屏下居中限制内容最大宽度）。
    let body = Rect::new(
        right.x,
        header.bottom(),
        right.w,
        (right.bottom() - header.bottom()).max(0.0),
    );
    let avail_w = (body.w - SETTINGS_PAD * 2.0).max(200.0);
    let (x, w) = if standalone {
        let w = avail_w.min(STANDALONE_CONTENT_MAX_W);
        (body.x + ((body.w - w) / 2.0).round(), w)
    } else {
        (body.x + SETTINGS_PAD, avail_w)
    };
    let start_y = body.y - app.settings.scroll;

    let end_y = frame.within(body, |frame| {
        if searching {
            draw_search_results(app, frame, body, x, w, start_y)
        } else {
            match app.settings.page {
                Page::Appearance => draw_appearance(app, frame, body, x, w, start_y),
                Page::Terminal | Page::Interaction | Page::QuickTerminal => {
                    draw_page_sections(app, frame, body, x, w, start_y, app.settings.page)
                }
                Page::Integration => draw_integration_page(app, frame, body, x, w, start_y),
                Page::Shortcuts => draw_shortcuts_page(app, frame, body, x, w, start_y),
                Page::About => draw_about_page(app, frame, body, x, w, start_y),
            }
        }
    });

    let content_h = (end_y + app.settings.scroll) - body.y + SETTINGS_BOTTOM;
    app.settings.max_scroll = (content_h - body.h).max(0.0);
    if app.settings.scroll > app.settings.max_scroll {
        app.settings.scroll = app.settings.max_scroll;
    }

    // 右侧细滚动条。
    if app.settings.max_scroll > 0.5 && content_h > 0.0 {
        let thumb_h = ((body.h / content_h) * body.h).clamp(24.0, body.h);
        let frac = (app.settings.scroll / app.settings.max_scroll).clamp(0.0, 1.0);
        let thumb_y = body.y + frac * (body.h - thumb_h);
        let thumb = Rect::new(body.right() - 6.0, thumb_y, 4.0, thumb_h);
        frame.rounded(thumb, 2.0, p.scrollbar);
    }

    // 卡片本体与（浮层模式下的）遮罩兜底命中。
    app.settings.hits.push((card, Hit::Card));
    if !standalone {
        app.settings.hits.push((full, Hit::Backdrop));
    }
}

/// 左侧搜索框（对齐 Winc `46fedcf85` `draw_search_box`，复用 `field_box`）。
fn draw_search(app: &mut App, frame: &mut Frame<'_>, search: Rect) -> Option<Rect> {
    let p = &*app.palette;
    let focused = app.focused && app.focus == Focus::SettingsSearch;
    field_box(app, frame, search, p.group_bg, focused, false);
    let cy = search.y + search.h / 2.0;
    icons::magnifier(frame, (search.x + 14.0, cy), p.text_dim, search);
    let x = search.x + 26.0;
    let area = Rect::new(x, search.y, (search.right() - 8.0 - x).max(0.0), search.h);
    let mut field = std::mem::take(&mut app.settings.search);
    let caret = draw_bar_field(app, frame, area, &mut field, tr("搜索设置", "Search settings"), focused);
    app.settings.search = field;
    caret
}

/// 绘制分组小标题。
fn draw_heading(app: &App, frame: &mut Frame<'_>, x: f32, y: f32, w: f32, title: &str, clip: Rect) -> f32 {
    let rect = Rect::new(x + SETTINGS_INSET, y, w - SETTINGS_INSET, SETTINGS_TITLE);
    ui_text_small(frame, app, rect.x, rect, title, app.palette.text_dim, clip);
    rect.bottom()
}

/// 返回设置项名称下方的说明文字（来自 `SettingKey::spec()`），无说明时返回 `None`。
fn setting_desc(key: SettingKey) -> Option<&'static str> {
    key.spec().desc
}

/// 返回设置项当前应显示的说明文字（部分项会随当前选项动态切换）。
fn setting_desc_for(app: &App, key: SettingKey) -> Option<&'static str> {
    match key {
        SettingKey::RightClick => match app
            .config
            .terminal_right_click
            .unwrap_or(TerminalRightClick::Menu)
        {
            TerminalRightClick::Menu => Some(tr(
                "右键单击时打开终端上下文菜单",
                "Open the terminal context menu",
            )),
            TerminalRightClick::CopyOrPaste => Some(tr(
                "有选中内容时复制，否则粘贴；按住 ⌥ 显示菜单",
                "Copy selection, or paste if none; hold ⌥ for menu",
            )),
        },
        _ => setting_desc(key),
    }
}

/// 返回设置项一行的高度（有说明文字时使用两行高）。
fn setting_row_height(key: SettingKey) -> f32 {
    if setting_desc(key).is_some() {
        SETTINGS_ROW_TALL
    } else {
        SETTINGS_ROW
    }
}

/// 返回两行高的设置行中，名称所在的行和下方说明所在的行（对齐 Winc `two_lines`）。
fn two_lines(row: Rect) -> (Rect, Rect) {
    let top = Rect::new(row.x, row.y + 5.0, row.w, 26.0);
    let bottom = Rect::new(row.x, top.bottom() - 2.0, row.w, 20.0);
    (top, bottom)
}

/// 绘制一行左侧标题、偏离默认时的「恢复默认」链接，以及可选的下方说明文字。
fn draw_label_with_reset(
    app: &mut App,
    frame: &mut Frame<'_>,
    row: Rect,
    label: &str,
    key: Option<SettingKey>,
    control_x: f32,
    clip: Rect,
) {
    let desc = key.and_then(|k| setting_desc_for(app, k));
    let p = &*app.palette;
    let (title_rect, desc_rect) = if desc.is_some() {
        let (top, bottom) = two_lines(row);
        (top, Some(bottom))
    } else {
        (row, None)
    };
    let x = row.x + SETTINGS_INSET;
    let has_reset = key.is_some_and(|k| is_changed(&app.config, &app.hc_config, &app.prefs, k));
    let reset_label = tr("恢复默认", "Reset");
    let reset_reserve = if has_reset {
        frame.measure(Font::ui(app.fonts.ui), reset_label) + 18.0
    } else {
        8.0
    };
    let label_max_w = (control_x - reset_reserve - x).max(24.0);
    let shown_label = truncate_end(frame, label, app.fonts.ui, label_max_w);
    let end = ui_text(frame, app, x, title_rect, &shown_label, p.text, clip);
    if let Some(key) = key
        && has_reset
    {
        let hovered = app.settings.hover == Some(Hit::Reset(key));
        let color = if hovered { p.accent } else { p.text_dim };
        let rx = end + 10.0;
        if rx + 16.0 < control_x {
            let last = ui_text(frame, app, rx, title_rect, reset_label, color, clip);
            let hit = Rect::new(rx - 4.0, title_rect.y, last - rx + 8.0, title_rect.h).intersect(clip);
            if hit.h > 0.0 && hit.w > 0.0 {
                app.settings.hits.push((hit, Hit::Reset(key)));
            }
        }
    }
    if let (Some(desc), Some(bottom)) = (desc, desc_rect) {
        let room = (control_x - 12.0 - x).max(0.0);
        if room > 8.0 {
            let shown = truncate_end(frame, desc, app.fonts.ui_small, room);
            ui_text_small(frame, app, x, bottom, &shown, p.text_muted, clip);
        }
    }
}

/// 绘制一组设置项：组标题 + 圆角卡片 + 行间分隔线。
#[allow(clippy::too_many_arguments)]
fn draw_setting_group(
    app: &mut App,
    frame: &mut Frame<'_>,
    clip: Rect,
    x: f32,
    w: f32,
    mut y: f32,
    title: &str,
    keys: &[SettingKey],
) -> f32 {
    let palette = std::sync::Arc::clone(&app.palette);
    let p = &*palette;
    y = draw_heading(app, frame, x, y, w, title, clip);
    let total_h: f32 = keys.iter().map(|&k| setting_row_height(k)).sum();
    let group = Rect::new(x, y, w, total_h);
    frame.rect_clipped(group, RADIUS_CARD, p.group_bg, clip);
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
    group.bottom()
}

/// 绘制单个设置项对应的行（由 `SettingKey::spec()` 提供标题与说明，收敛至通用控件渲染器）。
fn draw_setting_row(
    app: &mut App,
    frame: &mut Frame<'_>,
    row: Rect,
    key: SettingKey,
    clip: Rect,
) {
    let label = key.spec().title;
    let weight_min = *Config::FONT_WEIGHT_RANGE.start() as u16;
    let weight_max = *Config::FONT_WEIGHT_RANGE.end() as u16;
    match key {
        SettingKey::Language
        | SettingKey::ThemeMode
        | SettingKey::CursorStyle
        | SettingKey::OptionAsMeta
        | SettingKey::QuickTerminalHotkey
        | SettingKey::QuickTerminalPosition
        | SettingKey::AgentNotify
        | SettingKey::Osc52Write
        | SettingKey::BellMode => {
            let current = crate::app::settings::setting_choice_label(key, &app.config, &app.prefs);
            draw_popup_row(app, frame, row, label, key, current, "", Hit::SettingMenu(key), clip);
        }
        SettingKey::Zoom => {
            let cur = app.config.ui_zoom.unwrap_or(100);
            draw_stepper_row(
                app,
                frame,
                row,
                label,
                Some(key),
                &format!("{cur}%"),
                cur <= ZOOM_STEPS[0],
                cur >= *ZOOM_STEPS.last().unwrap_or(&200),
                Hit::Zoom(false),
                Hit::Zoom(true),
                clip,
            );
        }
        SettingKey::WindowOpacity => {
            let cur = app.prefs.window_opacity;
            draw_stepper_row(
                app,
                frame,
                row,
                label,
                Some(key),
                &format!("{cur}%"),
                cur <= 40,
                cur >= 100,
                Hit::WindowOpacity(false),
                Hit::WindowOpacity(true),
                clip,
            );
        }
        SettingKey::WindowVibrancy => draw_switch_row(
            app,
            frame,
            row,
            label,
            Some(key),
            app.prefs.window_vibrancy,
            Hit::WindowVibrancy,
            clip,
        ),
        SettingKey::UiFont => {
            let configured = app.config.ui_font.clone();
            draw_font_row(
                app,
                frame,
                row,
                label,
                key,
                configured.as_deref(),
                Hit::UiFontMenu,
                clip,
            );
        }
        SettingKey::UiSize => {
            let size = app.config.ui_size.unwrap_or(UI_FONT);
            let range = Config::UI_SIZE_RANGE;
            draw_stepper_row(
                app,
                frame,
                row,
                label,
                Some(key),
                &format!("{size:.0}"),
                size <= *range.start(),
                size >= *range.end(),
                Hit::UiSize(false),
                Hit::UiSize(true),
                clip,
            );
        }
        SettingKey::UiFontWeight => {
            let weight = app.config.ui_font_weight.unwrap_or(DEFAULT_FONT_WEIGHT);
            draw_stepper_row(
                app,
                frame,
                row,
                label,
                Some(key),
                &format!("{weight}"),
                weight <= weight_min,
                weight >= weight_max,
                Hit::UiFontWeight(false),
                Hit::UiFontWeight(true),
                clip,
            );
        }
        SettingKey::TermFont => {
            let configured = app.config.terminal_font.clone();
            draw_font_row(
                app,
                frame,
                row,
                label,
                key,
                configured.as_deref(),
                Hit::TermFontMenu,
                clip,
            );
        }
        SettingKey::TermSize => {
            let size = app.config.terminal_size.unwrap_or(CODE_FONT);
            draw_stepper_row(
                app,
                frame,
                row,
                label,
                Some(key),
                &format!("{size:.0}"),
                size <= 8.0,
                size >= 32.0,
                Hit::TermSize(false),
                Hit::TermSize(true),
                clip,
            );
        }
        SettingKey::TermFontWeight => {
            let weight = app.config.terminal_font_weight.unwrap_or(DEFAULT_FONT_WEIGHT);
            draw_stepper_row(
                app,
                frame,
                row,
                label,
                Some(key),
                &format!("{weight}"),
                weight <= weight_min,
                weight >= weight_max,
                Hit::TermFontWeight(false),
                Hit::TermFontWeight(true),
                clip,
            );
        }
        SettingKey::CursorBlinking => draw_switch_row(
            app,
            frame,
            row,
            label,
            Some(key),
            app.config.terminal_cursor_blinking != Some(false),
            Hit::CursorBlinking,
            clip,
        ),
        SettingKey::TermLineHeight => {
            let cur = app.prefs.terminal_line_height;
            draw_stepper_row(
                app,
                frame,
                row,
                label,
                Some(key),
                &format!("{cur}%"),
                cur <= 90,
                cur >= 160,
                Hit::TermLineHeight(false),
                Hit::TermLineHeight(true),
                clip,
            );
        }
        SettingKey::TermPadding => {
            let cur = app.prefs.terminal_padding;
            draw_stepper_row(
                app,
                frame,
                row,
                label,
                Some(key),
                &format!("{cur} px"),
                cur == 0,
                cur >= 32,
                Hit::TermPadding(false),
                Hit::TermPadding(true),
                clip,
            );
        }
        SettingKey::Scrollback => {
            let lines = app.config.terminal_scrollback.unwrap_or(10_000);
            draw_stepper_row(
                app,
                frame,
                row,
                label,
                Some(key),
                &format!("{lines}"),
                lines <= 1_000,
                lines >= 100_000,
                Hit::Scrollback(false),
                Hit::Scrollback(true),
                clip,
            );
        }
        SettingKey::Contrast => {
            let contrast = app.config.terminal_minimum_contrast.unwrap_or(3.0);
            draw_stepper_row(
                app,
                frame,
                row,
                label,
                Some(key),
                &format!("{contrast:.1}"),
                contrast <= 0.0,
                contrast >= 7.0,
                Hit::Contrast(false),
                Hit::Contrast(true),
                clip,
            );
        }
        SettingKey::BoldBright => draw_switch_row(
            app,
            frame,
            row,
            label,
            Some(key),
            app.config.terminal_bold_is_bright == Some(true),
            Hit::BoldBright,
            clip,
        ),
        SettingKey::DefaultShell => draw_default_shell_row(app, frame, row, clip),
        SettingKey::StartFolder => draw_start_folder_row(app, frame, row, clip),
        SettingKey::RightClick => {
            let choices = [
                (TerminalRightClick::Menu, t!("settings-terminal-right-click-menu")),
                (
                    TerminalRightClick::CopyOrPaste,
                    t!("settings-terminal-right-click-copy-or-paste"),
                ),
            ];
            draw_segmented_row(
                app,
                frame,
                row,
                label,
                key,
                app.config
                    .terminal_right_click
                    .unwrap_or(TerminalRightClick::Menu),
                &choices,
                Hit::RightClick,
                clip,
            );
        }
        SettingKey::CopyOnSelect => draw_switch_row(
            app,
            frame,
            row,
            label,
            Some(key),
            app.config.terminal_copy_on_select == Some(true),
            Hit::CopyOnSelect,
            clip,
        ),
        SettingKey::ClickToMoveCursor => draw_switch_row(
            app,
            frame,
            row,
            label,
            Some(key),
            app.prefs.click_to_move_cursor,
            Hit::ClickToMoveCursor,
            clip,
        ),
        SettingKey::ShiftEnterNewline => draw_switch_row(
            app,
            frame,
            row,
            label,
            Some(key),
            app.prefs.shift_enter_newline,
            Hit::ShiftEnterNewline,
            clip,
        ),
        SettingKey::WheelZoom => draw_switch_row(
            app,
            frame,
            row,
            label,
            Some(key),
            app.config.wheel_zoom != Some(false),
            Hit::WheelZoom,
            clip,
        ),
        SettingKey::ShellIntegration => draw_switch_row(
            app,
            frame,
            row,
            label,
            Some(key),
            app.config.terminal_shell_integration != Some(false),
            Hit::ShellIntegration,
            clip,
        ),
        SettingKey::Prompt => draw_switch_row(
            app,
            frame,
            row,
            label,
            Some(key),
            app.config.terminal_prompt != Some(false),
            Hit::Prompt,
            clip,
        ),
        SettingKey::RestoreSession => draw_switch_row(
            app,
            frame,
            row,
            label,
            Some(key),
            app.config.terminal_restore_session != Some(false),
            Hit::RestoreSession,
            clip,
        ),
        SettingKey::RestoreOutput => draw_switch_row(
            app,
            frame,
            row,
            label,
            Some(key),
            app.config.terminal_restore_output != Some(false),
            Hit::RestoreOutput,
            clip,
        ),
        SettingKey::ConfirmClose => draw_switch_row(
            app,
            frame,
            row,
            label,
            Some(key),
            app.config.terminal_confirm_close != Some(false),
            Hit::ConfirmClose,
            clip,
        ),
        SettingKey::CloseOnCleanExit => draw_switch_row(
            app,
            frame,
            row,
            label,
            Some(key),
            app.prefs.close_on_clean_exit,
            Hit::CloseOnCleanExit,
            clip,
        ),
        SettingKey::QuickTerminalWidth => {
            let cur = app.prefs.quick_terminal_width;
            draw_stepper_row(
                app,
                frame,
                row,
                label,
                Some(key),
                &format!("{cur}%"),
                cur <= 30,
                cur >= 100,
                Hit::QuickTerminalWidth(false),
                Hit::QuickTerminalWidth(true),
                clip,
            );
        }
        SettingKey::QuickTerminalHeight => {
            let cur = app.prefs.quick_terminal_height;
            draw_stepper_row(
                app,
                frame,
                row,
                label,
                Some(key),
                &format!("{cur}%"),
                cur <= 30,
                cur >= 80,
                Hit::QuickTerminalHeight(false),
                Hit::QuickTerminalHeight(true),
                clip,
            );
        }
        SettingKey::QuickTerminalAnimate => draw_switch_row(
            app,
            frame,
            row,
            label,
            Some(key),
            app.prefs.quick_terminal_animate,
            Hit::QuickTerminalAnimate,
            clip,
        ),
        SettingKey::QuickTerminalHideOnBlur => draw_switch_row(
            app,
            frame,
            row,
            label,
            Some(key),
            app.prefs.quick_terminal_hide_on_blur,
            Hit::QuickTerminalHideOnBlur,
            clip,
        ),
        SettingKey::TerminalBackend => {
            let choices = [
                (TerminalBackend::Local, tr("内置 PTY", "Built-in PTY")),
                (TerminalBackend::HerdrCore, "herdr-core"),
            ];
            draw_segmented_row(
                app,
                frame,
                row,
                label,
                key,
                app.hc_config.backend,
                &choices,
                Hit::TerminalBackend,
                clip,
            );
        }
        SettingKey::HcShowInHerdr => draw_switch_row(
            app,
            frame,
            row,
            label,
            Some(key),
            app.hc_config.show_in_herdr,
            Hit::HcShowInHerdr,
            clip,
        ),
    }
}

/// 按 `Page::sections()` 依次绘制某一设置页的全部声明式分组。
fn draw_page_sections(
    app: &mut App,
    frame: &mut Frame<'_>,
    clip: Rect,
    x: f32,
    w: f32,
    mut y: f32,
    page: Page,
) -> f32 {
    let sections = page.sections();
    for (i, section) in sections.iter().enumerate() {
        if i > 0 {
            y += SETTINGS_GROUP_GAP;
        }
        y = draw_setting_group(app, frame, clip, x, w, y, section.title.get(), section.items);
    }
    y
}

/// 绘制外观页：界面组、主题区（颜色模式 + 深浅色主题网格）、字体排版与光标色彩组。
fn draw_appearance(
    app: &mut App,
    frame: &mut Frame<'_>,
    clip: Rect,
    x: f32,
    w: f32,
    mut y: f32,
) -> f32 {
    for (i, section) in Page::Appearance.sections().iter().enumerate() {
        if i > 0 {
            y += SETTINGS_GROUP_GAP;
        }
        y = draw_setting_group(app, frame, clip, x, w, y, section.title.get(), section.items);
        if section.items == [SettingKey::ThemeMode] {
            y += SETTINGS_GROUP_GAP;
            y = draw_theme_section(app, frame, clip, x, w, y, tr("深色主题", "Dark Themes"), true);
            y += SETTINGS_GROUP_GAP;
            y = draw_theme_section(app, frame, clip, x, w, y, tr("浅色主题", "Light Themes"), false);
        }
    }
    y
}

/// 绘制带右侧下拉箭头的原生菜单行（供字体、默认 Shell 与启动目录共用）。
#[allow(clippy::too_many_arguments)]
fn draw_popup_row(
    app: &mut App,
    frame: &mut Frame<'_>,
    row: Rect,
    label: &str,
    key: SettingKey,
    main: &str,
    more: &str,
    hit: Hit,
    clip: Rect,
) {
    let palette = std::sync::Arc::clone(&app.palette);
    let p = &*palette;
    let size = app.fonts.ui;
    let arrow_w = 16.0;
    let chrome_w = 10.0 + SETTINGS_GLYPH_PAD + arrow_w;
    let main_w = frame.measure(Font::ui(size), main);
    let more_w = frame.measure(Font::ui(size), more);
    let max_ctrl_w = 180.0_f32.min((row.w * 0.36).max(96.0));
    let ctrl_w = (main_w + more_w + chrome_w).ceil().clamp(56.0, max_ctrl_w);
    let rect = Rect::new(
        row.right() - SETTINGS_INSET + SETTINGS_GLYPH_PAD - ctrl_w,
        row.y + (row.h - SETTINGS_CONTROL_H) / 2.0,
        ctrl_w,
        SETTINGS_CONTROL_H,
    );
    draw_label_with_reset(app, frame, row, label, Some(key), rect.x, clip);
    if app.settings.hover == Some(hit) {
        frame.rect_clipped(rect, RADIUS_ROW, p.hover, clip);
    }

    let area = Rect::new(
        rect.x + 10.0,
        rect.y,
        (rect.w - chrome_w).max(0.0),
        rect.h,
    );
    let room = (area.w - more_w).max(0.0);
    let shown = if main.contains(['/', '\\']) {
        ellipsize(frame, main, size, room)
    } else {
        truncate_end(frame, main, size, room)
    };
    let text_w = frame.measure(Font::ui(size), &shown) + more_w;
    let tx = area.right() - text_w;
    let end = ui_text(frame, app, tx, area, &shown, p.text_muted, area.intersect(clip));
    if !more.is_empty() {
        ui_text(frame, app, end, area, more, p.text_dim, area.intersect(clip));
    }

    let arrows = (
        rect.right() - SETTINGS_GLYPH_PAD - 3.0,
        rect.y + rect.h / 2.0,
    );
    icons::up_down(frame, arrows, p.text_dim, clip);

    let hit_rect = rect.intersect(clip);
    if hit_rect.h > 0.0 && hit_rect.w > 0.0 {
        app.settings.hits.push((hit_rect, hit));
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_font_row(
    app: &mut App,
    frame: &mut Frame<'_>,
    row: Rect,
    label: &str,
    key: SettingKey,
    configured: Option<&str>,
    hit: Hit,
    clip: Rect,
) {
    let list = winc_config::font_list(configured);
    let (main, more) = match list.split_first() {
        Some((first, rest)) if !rest.is_empty() => (*first, format!(" +{}", rest.len())),
        Some((first, _)) => (*first, String::new()),
        None => (t!("settings-font-default"), String::new()),
    };
    draw_popup_row(app, frame, row, label, key, main, &more, hit, clip);
}

/// 绘制深色或浅色主题分组：4 列 16:10 `mini_window` 缩略图 + 双环选中边框 + 居中名称（与 Winc 一致）。
#[allow(clippy::too_many_arguments)]
fn draw_theme_section(
    app: &mut App,
    frame: &mut Frame<'_>,
    clip: Rect,
    x: f32,
    w: f32,
    mut y: f32,
    title: &str,
    dark: bool,
) -> f32 {
    let palette = std::sync::Arc::clone(&app.palette);
    let p = &*palette;
    y = draw_heading(app, frame, x, y, w, title, clip);

    let selected_id = if dark {
        app.config.dark_theme.as_deref()
    } else {
        app.config.light_theme.as_deref()
    };
    let chosen = app.themes.index(dark, selected_id);
    let count = app.themes.list(dark).len();
    let rows = count.div_ceil(THEME_COLUMNS).max(1);

    let inner_w = (w - THEME_GRID_PAD * 2.0).max(120.0);
    let tile_w =
        ((inner_w - THEME_GRID_GAP * (THEME_COLUMNS - 1) as f32) / THEME_COLUMNS as f32).floor();
    let thumb_h = (tile_w * 10.0 / 16.0).round();
    let tile_h = thumb_h + THEME_NAME_H;
    let group_h =
        THEME_GRID_PAD * 2.0 + rows as f32 * tile_h + (rows - 1) as f32 * THEME_GRID_GAP;
    let group = Rect::new(x, y, w, group_h);
    frame.rect_clipped(group, RADIUS_CARD, p.group_bg, clip);

    let themes = std::sync::Arc::clone(&app.themes);
    for (i, theme) in themes.list(dark).iter().enumerate() {
        let col = i % THEME_COLUMNS;
        let row = i / THEME_COLUMNS;
        let tx = x + THEME_GRID_PAD + col as f32 * (tile_w + THEME_GRID_GAP);
        let ty = y + THEME_GRID_PAD + row as f32 * (tile_h + THEME_GRID_GAP);
        let tile = Rect::new(tx, ty, tile_w, tile_h);
        if tile.inset(-2.5, -2.5).intersect(clip).h <= 0.0 {
            continue;
        }
        let thumb = Rect::new(tile.x, tile.y, tile.w, thumb_h);
        let selected = i == chosen;
        let hit = Hit::NamedTheme(dark, i);
        let hovered = app.settings.hover == Some(hit);
        let ring = if selected {
            Some(p.accent)
        } else if hovered {
            Some(p.text_dim)
        } else {
            None
        };
        if let Some(ring) = ring {
            frame.rect_clipped(thumb.inset(-2.5, -2.5), THUMB_RADIUS + 2.5, ring, clip);
            frame.rect_clipped(
                thumb.inset(-1.0, -1.0),
                THUMB_RADIUS + 1.0,
                p.group_bg,
                clip,
            );
        }
        mini_window(frame, &theme.palette, thumb, clip);
        outline(frame, p.popup_border, thumb, THUMB_RADIUS, clip);

        let name = Rect::new(tile.x, thumb.bottom() + 4.0, tile.w, THEME_NAME_H - 4.0);
        let color = if selected { p.text } else { p.text_muted };
        let label = truncate_end(frame, theme.name(), app.fonts.ui_small, name.w);
        let lw = frame.measure(Font::ui(app.fonts.ui_small), &label);
        let lx = (name.x + (name.w - lw) / 2.0).round();
        ui_text_small(frame, app, lx, name, &label, color, name.intersect(clip));

        let hit_rect = tile.intersect(clip);
        if hit_rect.h > 0.0 && hit_rect.w > 0.0 {
            app.settings.hits.push((hit_rect, hit));
        }
    }
    group.bottom()
}

/// 终端设置页：字体与光标、显示与缓冲、行为与集成三组。
/// 绘制左侧栏「下拉终端」图标（14×11 圆角屏框 + 顶部滑出抽屉与拉手，对齐 `icons::console` 线宽）。
fn draw_quick_terminal_icon(frame: &mut Frame<'_>, (cx, cy): (f32, f32), color: Color, clip: Rect) {
    let w = 14.0;
    let h = 11.0;
    let x = (cx - w / 2.0).round();
    let y = (cy - h / 2.0).round();
    let outer = Rect::new(x, y, w, h);
    let drawer = Rect::new(x + 1.0, y + 1.0, w - 2.0, 4.5);
    frame.rect_clipped(drawer, [1.8, 1.8, 0.0, 0.0], color.alpha(0.28), clip);
    let shapes = Stroke::rounded_rect(outer, 2.5);
    frame.stroke(&shapes, 1.35, color, clip);
    frame.rect_clipped(Rect::new(x + 1.0, y + 5.0, w - 2.0, 1.15), 0.0, color, clip);
    frame.rect_clipped(Rect::new(cx - 2.0, y + 7.5, 4.0, 1.25), 0.6, color, clip);
}

/// 绘制集成设置页：Shell 集成、后端配置（选择 `herdr-core` 时自动展示检测状态与安装按钮），以及 macOS 下的系统集成。
fn draw_integration_page(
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

    // 2. 后端分组：选中 herdr-core 时联动展示安装状态行与「在 Herdr 中显示」开关。
    let y = y + SETTINGS_GROUP_GAP;
    let y = draw_heading(app, frame, x, y, w, tr("后端", "Backend"), clip);
    let use_hc = app.hc_config.backend == TerminalBackend::HerdrCore;
    let backend_h = setting_row_height(SettingKey::TerminalBackend);
    let show_in_herdr_h = setting_row_height(SettingKey::HcShowInHerdr);
    let extra_h = if use_hc {
        SETTINGS_ROW + show_in_herdr_h
    } else {
        0.0
    };
    let backend_group = Rect::new(x, y, w, backend_h + extra_h);
    frame.rect_clipped(backend_group, RADIUS_CARD, p.group_bg, clip);

    let mut ry = y;
    let r_backend = Rect::new(x, ry, w, backend_h);
    draw_setting_row(app, frame, r_backend, SettingKey::TerminalBackend, clip);
    ry += backend_h;

    if use_hc {
        draw_separator(frame, p, x, ry, w, clip);
        let r_status = Rect::new(x, ry, w, SETTINGS_ROW);
        draw_hc_status_row(app, frame, r_status, clip);
        ry += SETTINGS_ROW;

        draw_separator(frame, p, x, ry, w, clip);
        let r_show = Rect::new(x, ry, w, show_in_herdr_h);
        draw_setting_row(app, frame, r_show, SettingKey::HcShowInHerdr, clip);
    }
    let y = backend_group.bottom();

    // 3. 系统分组（macOS：默认终端与 tinc 命令）。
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

    // 4. Agent 集成（Agent 通知、内置 MCP Server 与本机已检测到的 Agent，并提供刷新图标按钮）。
    let y = y + SETTINGS_GROUP_GAP;
    let heading_rect = Rect::new(x + SETTINGS_INSET, y, w - SETTINGS_INSET * 2.0, SETTINGS_TITLE);
    ui_text_small(frame, app, heading_rect.x, heading_rect, tr("Agent 集成", "Agent Integrations"), p.text_dim, clip);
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
        icons::refresh_turned(frame, center(refresh_btn), icons::spin_turn(), refresh_color, clip);
    } else {
        icons::refresh(frame, center(refresh_btn), refresh_color, clip);
    }
    let refresh_hit = refresh_btn.intersect(clip);
    if !refreshing && refresh_hit.h > 0.0 && refresh_hit.w > 0.0 {
        app.settings.hits.push((refresh_hit, Hit::RefreshAgents));
    }
    let y = heading_rect.bottom();

    let installed = std::mem::take(&mut app.settings.installed_agents);
    let notify_h = setting_row_height(SettingKey::AgentNotify);
    let total_rows = installed.len().max(1) + 2;
    let ag = Rect::new(x, y, w, notify_h + SETTINGS_ROW * total_rows as f32);
    frame.rect_clipped(ag, RADIUS_CARD, p.group_bg, clip);
    let mut ry = y;
    let notify_row = Rect::new(x, ry, w, notify_h);
    draw_setting_row(app, frame, notify_row, SettingKey::AgentNotify, clip);
    ry += notify_h;
    draw_separator(frame, p, x, ry, w, clip);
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

struct ActionRowTail<'a> {
    hint: &'a str,
    hint_color: Color,
    btn_label: &'a str,
    hit: Hit,
    primary: bool,
    clickable: bool,
}

/// 绘制设置行的状态副标题（自动截断）与右侧胶囊操作按钮。
fn draw_action_row_tail(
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

/// 绘制单个 AI Agent（Claude / Codex / Antigravity / OpenCode）的状态与一键配置按钮。
fn draw_agent_integration_row(
    app: &mut App,
    frame: &mut Frame<'_>,
    row: Rect,
    kind: crate::agent_setup::AgentKind,
    status: crate::agent_setup::AgentStatus,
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
    let end = ui_text(
        frame,
        app,
        row.x + SETTINGS_INSET + 22.0,
        row,
        kind.display_name(),
        p.text,
        clip,
    );
    let (hint, hint_color): (String, Color) = if let Some((k, msg, is_err)) = &app.settings.agent_notice
        && *k == kind
    {
        (msg.clone(), if *is_err { p.error } else { p.accent })
    } else {
        (status.summary().to_owned(), p.text_dim)
    };
    let installing = app.settings.installing_agents.contains(&kind);
    let complete = status.is_complete();
    let btn_label = if installing {
        tr("配置中…", "Configuring…")
    } else if complete {
        tr("更新配置", "Update")
    } else if status.supports_hooks {
        tr("一键配置", "Configure")
    } else {
        tr("安装 Skill", "Install Skill")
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
            hit: Hit::InstallAgent(kind),
            primary: !installing && !complete,
            clickable: !installing,
        },
        clip,
    );
}

/// 绘制内置 MCP Server 行（提供一键复制 JSON 配置片段）。
fn draw_mcp_server_row(app: &mut App, frame: &mut Frame<'_>, row: Rect, clip: Rect) {
    let palette = std::sync::Arc::clone(&app.palette);
    let p = &*palette;
    let end = ui_text(frame, app, row.x + SETTINGS_INSET, row, "MCP Server", p.text, clip);
    let (hint, hint_color) = if app.settings.mcp_copied {
        (tr("已复制 mcpServers JSON 配置到剪贴板", "Copied mcpServers JSON config to clipboard"), p.accent)
    } else {
        (tr("内置 tinc mcp（stdio JSON-RPC 2.0）", "Built-in tinc mcp (stdio JSON-RPC 2.0)"), p.text_dim)
    };
    let btn_label = if app.settings.mcp_copied { tr("已复制", "Copied") } else { tr("复制配置", "Copy Config") };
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
            tr("已复制远端 Hooks 安装脚本到剪贴板", "Copied remote Hooks setup script to clipboard"),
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

/// 绘制 `herdr-core` 安装状态与一键安装/更新按钮。
fn draw_hc_status_row(app: &mut App, frame: &mut Frame<'_>, row: Rect, clip: Rect) {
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
    } else if let Some(path) = installed_path {
        let short = crate::paths::shorten_home(path);
        (if is_en() { format!("Installed ({short})") } else if is_zh_hant() { format!("已安裝（{short}）") } else { format!("已安装（{short}）") }, p.text_dim)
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
fn draw_default_terminal_row(app: &mut App, frame: &mut Frame<'_>, row: Rect, clip: Rect) {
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
fn draw_shell_command_row(app: &mut App, frame: &mut Frame<'_>, row: Rect, clip: Rect) {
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

fn draw_default_shell_row(app: &mut App, frame: &mut Frame<'_>, row: Rect, clip: Rect) {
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

fn draw_start_folder_row(app: &mut App, frame: &mut Frame<'_>, row: Rect, clip: Rect) {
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

/// 绘制动态宽度的分段控件行（供 Meta 键与右键单击共用）。
#[allow(clippy::too_many_arguments)]
fn draw_segmented_row<T: Copy + PartialEq>(
    app: &mut App,
    frame: &mut Frame<'_>,
    row: Rect,
    label: &str,
    key: SettingKey,
    current: T,
    choices: &[(T, &str)],
    make_hit: fn(T) -> Hit,
    clip: Rect,
) {
    let palette = std::sync::Arc::clone(&app.palette);
    let p = &*palette;
    let font = Font::ui(app.fonts.ui_small);
    let widths: Vec<f32> = choices
        .iter()
        .map(|(_, text)| (frame.measure(font, text) + 16.0).ceil().max(34.0))
        .collect();
    let track_w = widths.iter().sum::<f32>() + SEGMENT_SPACING * 2.0;
    let track = Rect::new(
        row.right() - SETTINGS_INSET - track_w,
        row.y + (row.h - SETTINGS_CONTROL_H) / 2.0,
        track_w,
        SETTINGS_CONTROL_H,
    );
    draw_label_with_reset(app, frame, row, label, Some(key), track.x, clip);
    let seg_at = |i: usize| {
        let offset: f32 = widths[..i].iter().sum();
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
        let hit = make_hit(choice);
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
}

/// 快捷键页（采用 Winc 分组 + 圆角按键帽 `CHIP_H` 样式）。
fn draw_shortcuts_page(
    app: &App,
    frame: &mut Frame<'_>,
    clip: Rect,
    x: f32,
    w: f32,
    mut y: f32,
) -> f32 {
    let p = &*app.palette;
    let m = if cfg!(target_os = "macos") {
        "⌘"
    } else {
        "Ctrl+Shift+"
    };
    let prev_tab_keys = if cfg!(target_os = "macos") {
        vec![m, "⇧", "[", " / ", "]"]
    } else {
        vec![m, "[", " / ", "]"]
    };
    let quick_hotkey = match app.prefs.quick_terminal_hotkey {
        crate::app::settings::QuickTerminalHotkey::Off => vec![tr("关闭", "Off")],
        crate::app::settings::QuickTerminalHotkey::CtrlGrave => vec!["⌃", "`"],
        crate::app::settings::QuickTerminalHotkey::OptionSpace => vec!["⌥", "Space"],
        crate::app::settings::QuickTerminalHotkey::CtrlSpace => vec!["⌃", "Space"],
    };
    let drag_key = tr("拖动", "Drag");
    type ShortcutRow<'a> = (&'a str, Vec<&'a str>);
    type ShortcutGroup<'a> = (&'a str, Vec<ShortcutRow<'a>>);
    let groups: [ShortcutGroup<'_>; 3] = [
        (
            tr("标签与窗格", "Tabs & Panes"),
            vec![
                (tr("新建终端标签", "New Terminal Tab"), vec![m, "T"]),
                (tr("恢复标签", "Reopen Closed Tab"), vec![m, "⇧", "T"]),
                (tr("关闭当前窗格 / 标签", "Close Current Pane / Tab"), vec![m, "W"]),
                (tr("向右拆分终端", "Split Right"), vec![m, "D"]),
                (tr("向下拆分终端", "Split Down"), vec![m, "⇧", "D"]),
                (tr("放大 / 还原当前窗格", "Zoom / Restore Current Pane"), vec![m, "⇧", "↩"]),
                (tr("均分窗格", "Equalize Panes"), vec![m, "⌥", "="]),
                (tr("调整窗格比例", "Resize Pane"), vec![m, "⌃", "⌥", "←", " / ", "→", " / ", "↑", " / ", "↓"]),
                (tr("与下一窗格互换位置", "Swap with Next Pane"), vec![m, "⌥", "O"]),
                (tr("拆出为独立标签", "Detach Pane to New Tab"), vec![m, "⌃", "⇧", "D"]),
                (tr("广播输入到所有窗格", "Broadcast Input to All Panes"), vec![m, "⌥", "I"]),
                (tr("显示 / 隐藏下拉终端（全局）", "Toggle Quick Terminal (Global)"), quick_hotkey),
                (tr("新建独立窗口", "New Window"), vec![m, "N"]),
                (tr("切换上一个 / 下一个标签", "Previous / Next Tab"), prev_tab_keys),
                (tr("切换上一个 / 下一个窗格", "Previous / Next Pane"), vec![m, "[", " / ", "]"]),
                (tr("按方向切换窗格", "Focus Pane by Direction"), vec![m, "⌥", "←", " / ", "→", " / ", "↑", " / ", "↓"]),
                (tr("跳到需要关注的终端", "Jump to Terminal Needing Attention"), vec![m, "⇧", "."]),
                (tr("切换 Agent 面板", "Toggle Agent Panel"), vec![m, "⇧", "A"]),
                (tr("发送选区 / 命令给 Agent", "Send Selection / Command to Agent"), vec![m, "⇧", "E"]),
                (tr("锁定 / 解锁当前窗格（防止外部写入）", "Lock / Unlock Pane (Block External Writes)"), vec![m, "⇧", "L"]),
            ],
        ),
        (
            tr("查找与导航", "Find & Navigation"),
            vec![
                (tr("在回滚缓冲中查找", "Find in Scrollback"), vec![m, "F"]),
                (tr("全局查找（跨标签 / 窗格）", "Global Find (Across Tabs & Panes)"), vec![m, "⇧", "F"]),
                (tr("用选中文本查找", "Use Selection for Find"), vec![m, "E"]),
                (tr("键盘选择链接 / 路径", "Link / Path Hint Mode"), vec![m, "⇧", "U"]),
                (tr("滚回历史顶部 / 底部", "Scroll to Top / Bottom"), vec![m, "Home", " / ", "End"]),
                (tr("按半页滚回历史", "Scroll Half Page Up / Down"), vec!["⌥", "PgUp", " / ", "PgDn"]),
                (tr("清空屏幕与回滚", "Clear Screen & Scrollback"), vec![m, "K"]),
                (tr("矩形 / 列选择", "Rectangular / Column Selection"), vec!["⌥", drag_key]),
                (tr("跳转到上一条命令", "Jump to Previous Command"), vec![m, "↑"]),
                (tr("跳转到下一条命令", "Jump to Next Command"), vec![m, "↓"]),
            ],
        ),
        (
            tr("显示与设置", "Display & Settings"),
            vec![
                (tr("放大", "Zoom In"), vec![m, "+"]),
                (tr("缩小", "Zoom Out"), vec![m, "-"]),
                (tr("实际大小", "Actual Size"), vec![m, "0"]),
                (tr("打开设置", "Open Settings"), vec![m, ","]),
            ],
        ),
    ];

    for (gi, (title, items)) in groups.into_iter().enumerate() {
        if gi > 0 {
            y += SETTINGS_GROUP_GAP;
        }
        y = draw_heading(app, frame, x, y, w, title, clip);
        let group = Rect::new(x, y, w, SETTINGS_ROW * items.len() as f32);
        frame.rect_clipped(group, RADIUS_CARD, p.group_bg, clip);
        for (i, (label, keys)) in items.iter().enumerate() {
            let row = Rect::new(x, y + i as f32 * SETTINGS_ROW, w, SETTINGS_ROW);
            if i > 0 {
                draw_separator(frame, p, x, row.y, w, clip);
            }
            let keycaps_left = draw_keycaps(app, frame, row, keys, clip);
            let label_max_w = (keycaps_left - (row.x + SETTINGS_INSET) - 10.0).max(24.0);
            let shown = truncate_end(frame, label, app.fonts.ui, label_max_w);
            ui_text(frame, app, row.x + SETTINGS_INSET, row, &shown, p.text, clip);
        }
        y = group.bottom();
    }
    y
}

/// 在行右侧绘制 Winc 风格按键帽组（`CHIP_H = 20.0`，`selected_inactive` 底色），并返回最左侧边界。
fn draw_keycaps(app: &App, frame: &mut Frame<'_>, row: Rect, keys: &[&str], clip: Rect) -> f32 {
    let p = &*app.palette;
    let font = Font::ui(app.fonts.ui_small);
    let mut right = row.right() - SETTINGS_INSET;
    let cy = row.y + (row.h - CHIP_H) / 2.0;
    for &part in keys.iter().rev() {
        if part == " / " {
            let w = frame.measure(font, "/");
            right -= w + 6.0;
            ui_text_small(frame, app, right + 3.0, row, "/", p.text_dim, clip);
            continue;
        }
        let tw = frame.measure(font, part);
        let cw = (tw + 12.0).max(CHIP_H);
        right -= cw;
        let chip = Rect::new(right, cy, cw, CHIP_H);
        frame.rect_clipped(chip, RADIUS_ROW, p.selected_inactive, clip);
        let tx = (chip.x + (chip.w - tw) / 2.0).round();
        caps_label(frame, app, app.fonts.ui_small, (tx, chip), part, p.text, clip);
        right -= 4.0;
    }
    right
}

/// 关于页（对齐 Winc `draw_product` 居中图标 + 名称 + 点击复制版本号 + 信息卡片）。
fn draw_about_page(
    app: &mut App,
    frame: &mut Frame<'_>,
    clip: Rect,
    x: f32,
    w: f32,
    y: f32,
) -> f32 {
    let palette = std::sync::Arc::clone(&app.palette);
    let p = &*palette;

    // 居中产品头部。
    let logo_x = (x + (w - SETTINGS_LOGO) / 2.0).round();
    let logo = Rect::new(logo_x, y + 12.0, SETTINGS_LOGO, SETTINGS_LOGO);
    let logo_ms = (app.focused && app.animations_enabled())
        .then(|| app.settings.about_logo_build())
        .flatten();
    draw_tinc_logo(frame, logo, clip, logo_ms);

    let name_size = app.fonts.ui + 7.0;
    let name = "Tinc";
    let name_row = Rect::new(x, logo.bottom() + 10.0, w, 28.0);
    let nw = frame.measure(Font::ui(name_size), name);
    label(
        frame,
        app,
        name_size,
        ((x + (w - nw) / 2.0).round(), name_row),
        name,
        p.text,
        clip,
    );

    let ver_text = if is_en() {
        format!("Version {}", winc_version::VERSION)
    } else {
        format!("版本 {}", winc_version::VERSION)
    };
    let vw = frame.measure(Font::ui(app.fonts.ui), &ver_text);
    let ver_area = Rect::new(
        (x + (w - vw - 16.0) / 2.0).round(),
        name_row.bottom() + 2.0,
        vw + 16.0,
        24.0,
    );
    if app.settings.hover == Some(Hit::CheckUpdates) {
        frame.rect_clipped(ver_area, RADIUS_ROW, p.hover, clip);
    }
    ui_text(
        frame,
        app,
        ver_area.x + 8.0,
        ver_area,
        &ver_text,
        p.text_muted,
        clip,
    );
    let hit = ver_area.intersect(clip);
    if hit.h > 0.0 && hit.w > 0.0 {
        app.settings.hits.push((hit, Hit::CheckUpdates));
    }

    let draw_about_row = |app: &mut App, frame: &mut Frame<'_>, row: Rect, title: &str, desc: &str| {
        let title_end = ui_text(frame, app, row.x + SETTINGS_INSET, row, title, p.text, clip);
        let room = (row.right() - SETTINGS_INSET - (title_end + 14.0)).max(0.0);
        if room > 8.0 {
            let shown = truncate_end(frame, desc, app.fonts.ui_small, room);
            let dw = frame.measure(Font::ui(app.fonts.ui_small), &shown);
            ui_text_small(
                frame,
                app,
                row.right() - SETTINGS_INSET - dw,
                row,
                &shown,
                p.text_muted,
                clip,
            );
        }
    };

    // 简介、软件更新与自动检查开关卡片。
    let card_y = ver_area.bottom() + 20.0;
    let info = Rect::new(x, card_y, w, SETTINGS_ROW * 3.0);
    frame.rect_clipped(info, RADIUS_CARD, p.group_bg, clip);
    let r0 = Rect::new(x, card_y, w, SETTINGS_ROW);
    draw_about_row(
        app,
        frame,
        r0,
        tr("架构", "Architecture"),
        tr(
            "本地 PTY / herdr-core 双后端，基于 Winc 引擎",
            "Local PTY / herdr-core dual backend on Winc engine",
        ),
    );
    let r1 = Rect::new(x, card_y + SETTINGS_ROW, w, SETTINGS_ROW);
    draw_separator(frame, p, x, r1.y, w, clip);
    draw_update_status_row(app, frame, r1, clip);
    let r2 = Rect::new(x, card_y + SETTINGS_ROW * 2.0, w, SETTINGS_ROW);
    draw_separator(frame, p, x, r2.y, w, clip);
    draw_switch_row(
        app,
        frame,
        r2,
        tr("每日自动检查更新", "Check for Updates Daily"),
        None,
        app.prefs.auto_check_updates,
        Hit::AutoCheckUpdates,
        clip,
    );
    let ai_y = info.bottom() + SETTINGS_GROUP_GAP;
    let ai_y = draw_heading(app, frame, x, ai_y, w, tr("Agent 支持", "Agent Support"), clip);
    let ai_rows = [
        (tr("Agent 面板", "Agent Panel"), tr("⇧⌘A 左侧栏：活跃 Agent 监控、一键批准与锁定", "⇧⌘A sidebar: active Agents, approve & lock")),
        (tr("一键发给 Agent", "Send to Agent"), tr("⇧⌘E / 右键发送选区或失败命令块", "⇧⌘E / right-click to send selection or block")),
        (tr("窗格锁定", "Pane Lock"), tr("⇧⌘L 阻止外部写入，边框角标高亮", "⇧⌘L blocks external writes with highlight")),
        (tr("状态与通知", "Status & Alerts"), tr("OSC 7501 状态条、通知与 ⇧⌘. 跳转", "OSC 7501 status, alerts & ⇧⌘. jump")),
        (tr("多 Agent 集成", "Multi-Agent Setup"), tr("19 种 Agent Skill、本地与远程 Hooks", "19 Agent Skills; local & remote Hooks")),
        (tr("内置 MCP", "Built-in MCP"), tr("tinc mcp（stdio），暴露 9 个终端工具", "tinc mcp (stdio) with 9 terminal tools")),
        (tr("CLI 控制", "CLI Control"), "tinc ls / new / split / send / focus / close / clear / zoom"),
        (tr("结构化捕获", "Structured Capture"), tr("tinc capture --last-command（OSC 133）", "tinc capture --last-command (OSC 133)")),
        (tr("事件等待", "Event Wait"), tr("tinc wait（any|all）与 send --wait", "tinc wait (any|all) & send --wait")),
    ];
    let ai_group = Rect::new(x, ai_y, w, SETTINGS_ROW * ai_rows.len() as f32);
    frame.rect_clipped(ai_group, RADIUS_CARD, p.group_bg, clip);
    for (i, (title, desc)) in ai_rows.into_iter().enumerate() {
        let row = Rect::new(x, ai_y + i as f32 * SETTINGS_ROW, w, SETTINGS_ROW);
        if i > 0 {
            draw_separator(frame, p, x, row.y, w, clip);
        }
        draw_about_row(app, frame, row, title, desc);
    }

    let feat_y = ai_group.bottom() + SETTINGS_GROUP_GAP;
    let feat_y = draw_heading(app, frame, x, feat_y, w, tr("终端特性", "Terminal Features"), clip);
    let feat_rows = [
        (tr("Herdr 集成", "Herdr Integration"), tr("关窗保活、跨端同步与远程 SSH", "Persistence, cross-device sync & remote SSH")),
        (tr("标签与会话", "Tabs & Sessions"), tr("固定标签、拖拽排序与多窗口恢复", "Pinned tabs, drag reorder & session restore")),
        (tr("图像与文件粘贴", "Image & File Paste"), tr("⌘V 截图落盘，SSH 下自动上传", "⌘V saves screenshots; auto-uploads over SSH")),
        (tr("文件与预览", "Files & Preview"), tr("⌘+点击跳行，tinc cat 语法高亮，tinc preview 速览", "⌘+Click jump; tinc cat highlight; Quick Look preview")),
        (tr("交互体验", "Ergonomics"), tr("单击移光标、滚轮/捏合缩放、下拉终端", "Click cursor, zoom & global Quick Terminal")),
    ];
    let feat_group = Rect::new(x, feat_y, w, SETTINGS_ROW * feat_rows.len() as f32);
    frame.rect_clipped(feat_group, RADIUS_CARD, p.group_bg, clip);
    for (i, (title, desc)) in feat_rows.into_iter().enumerate() {
        let row = Rect::new(x, feat_y + i as f32 * SETTINGS_ROW, w, SETTINGS_ROW);
        if i > 0 {
            draw_separator(frame, p, x, row.y, w, clip);
        }
        draw_about_row(app, frame, row, title, desc);
    }

    feat_group.bottom()
}

/// 在「关于」页卡片内绘制「软件更新」实时状态与操作按钮。
fn draw_update_status_row(app: &mut App, frame: &mut Frame<'_>, row: Rect, clip: Rect) {
    use crate::app::update::UpdateUiState;
    use crate::i18n::{is_en, is_zh_hant};

    let palette = std::sync::Arc::clone(&app.palette);
    let p = &*palette;
    let end = ui_text(
        frame,
        app,
        row.x + SETTINGS_INSET,
        row,
        tr("软件更新", "Software Update"),
        p.text,
        clip,
    );
    let state = app.settings.update_state.clone();
    let (hint, hint_color, btn_label, primary, clickable) = match state {
        UpdateUiState::Idle => (
            tr("点击右侧检查是否有新版本", "Click to check for updates").to_owned(),
            p.text_dim,
            tr("检查更新", "Check"),
            false,
            true,
        ),
        UpdateUiState::Checking => (
            tr("正在检查更新…", "Checking for updates…").to_owned(),
            p.accent,
            tr("检查中…", "Checking…"),
            false,
            false,
        ),
        UpdateUiState::UpToDate { current } => (
            if is_en() {
                format!("You're up to date (v{current})")
            } else {
                format!("已是最新版本 v{current}")
            },
            p.accent,
            tr("重新检查", "Recheck"),
            false,
            true,
        ),
        UpdateUiState::Available { latest, .. } => (
            if is_en() {
                format!("New version v{latest}")
            } else if is_zh_hant() {
                format!("發現新版本 v{latest}")
            } else {
                format!("发现新版本 v{latest}")
            },
            p.accent,
            if cfg!(target_os = "macos") {
                tr("下载更新", "Download Update")
            } else {
                tr("前往更新", "Update")
            },
            true,
            true,
        ),
        UpdateUiState::Downloading { version } => (
            if is_en() {
                format!("Downloading Tinc v{version}…")
            } else if is_zh_hant() {
                format!("正在下載 Tinc v{version}…")
            } else {
                format!("正在下载 Tinc v{version}…")
            },
            p.accent,
            tr("下载中…", "Downloading…"),
            false,
            false,
        ),
        UpdateUiState::ReadyToRelaunch { version, .. } => (
            if is_en() {
                format!("Updated to v{version} — relaunch to finish")
            } else if is_zh_hant() {
                format!("已更新至 v{version}，重新啟動即可生效")
            } else {
                format!("已更新至 v{version}，重启即可生效")
            },
            p.accent,
            tr("立即重启", "Relaunch"),
            true,
            true,
        ),
        UpdateUiState::OpenedDmg { version, .. } => (
            if is_en() {
                format!("Downloaded v{version}: drag Tinc.app to Applications")
            } else if is_zh_hant() {
                format!("已下載 v{version}，請在映像檔視窗拖入應用程式")
            } else {
                format!("已下载 v{version}，请在镜像窗口拖入应用程序")
            },
            p.accent,
            tr("重新检查", "Recheck"),
            false,
            true,
        ),
        UpdateUiState::Failed {
            reason,
            release_url,
        } => (
            reason,
            p.error,
            if release_url.is_some() {
                tr("前往发布页", "Open Release")
            } else {
                tr("重试", "Retry")
            },
            false,
            true,
        ),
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
            hit: Hit::UpdateAction,
            primary,
            clickable,
        },
        clip,
    );
}

/// 按 Tinc 自身图标 `assets/icon.svg`（90° `>` + 光标横条 + 圆点，各前景元素独立 85% 透明度）绘制，
/// 支持「主图标 → Ti → 停顿 0.5 秒 → 主图标 → 停顿 0.5 秒」循环变形动效。
fn draw_tinc_logo(frame: &mut Frame<'_>, rect: Rect, clip: Rect, elapsed_ms: Option<f32>) {
    use std::sync::{Mutex, OnceLock};
    use crate::app::settings::{ABOUT_LOGO_CYCLE_MS, ABOUT_LOGO_INTRO_MS};

    let size = (rect.w * frame.scale()).round().max(1.0) as u32;
    let plateau = match elapsed_ms {
        None => Some(1.0_f32),
        Some(ms) if ms > ABOUT_LOGO_INTRO_MS => {
            let cycle = (ms - ABOUT_LOGO_INTRO_MS) % ABOUT_LOGO_CYCLE_MS;
            if (900.0..1400.0).contains(&cycle) {
                Some(0.0)
            } else if cycle >= 2300.0 {
                Some(1.0)
            } else {
                None
            }
        }
        Some(_) => None,
    };

    if let Some(static_morph) = plateau {
        type LogoCache = Mutex<Option<(u32, Vec<u8>)>>;
        static CACHE_MAIN: OnceLock<LogoCache> = OnceLock::new();
        static CACHE_TI: OnceLock<LogoCache> = OnceLock::new();
        let cache = if static_morph > 0.5 {
            &CACHE_MAIN
        } else {
            &CACHE_TI
        };
        let cache = cache.get_or_init(|| Mutex::new(None));
        let mut guard = cache.lock().unwrap_or_else(|e| e.into_inner());
        if guard.as_ref().is_none_or(|(s, _)| *s != size) {
            let mut buf = Vec::new();
            rasterize_tinc_icon_into(size, None, static_morph, &mut buf);
            *guard = Some((size, buf));
        }
        if let Some((_, pixels)) = guard.as_ref() {
            frame.pixels((rect.x, rect.y), size, size, pixels, clip);
        }
        return;
    }

    let Some(ms) = elapsed_ms else {
        return;
    };
    let (bucket, quantized_ms) = quantize_about_logo_frame(ms);

    struct MorphLogoCache {
        size: u32,
        bucket: u32,
        pixels: Vec<u8>,
    }
    static CACHE_MORPH: OnceLock<Mutex<MorphLogoCache>> = OnceLock::new();
    let cache = CACHE_MORPH.get_or_init(|| {
        Mutex::new(MorphLogoCache {
            size: 0,
            bucket: u32::MAX,
            pixels: Vec::new(),
        })
    });
    let mut guard = cache.lock().unwrap_or_else(|e| e.into_inner());
    if guard.size != size || guard.bucket != bucket || guard.pixels.is_empty() {
        rasterize_tinc_icon_into(size, Some(quantized_ms), 1.0, &mut guard.pixels);
        guard.size = size;
        guard.bucket = bucket;
    }
    frame.pixels((rect.x, rect.y), size, size, &guard.pixels, clip);
}

/// 将「关于」页 Logo 变形进度按 ~30fps（`ABOUT_LOGO_FRAME_MS`）量化为 `(缓存档位键, 量化毫秒)`，
/// 使同一 33ms 窗口内的相邻重绘直接复用已光栅化的位图。
pub(crate) fn quantize_about_logo_frame(elapsed_ms: f32) -> (u32, f32) {
    use crate::app::settings::{ABOUT_LOGO_CYCLE_MS, ABOUT_LOGO_FRAME_MS, ABOUT_LOGO_INTRO_MS};
    let step_ms = ABOUT_LOGO_FRAME_MS as f32;
    if elapsed_ms <= ABOUT_LOGO_INTRO_MS {
        let step = (elapsed_ms.max(0.0) / step_ms).floor() as u32;
        let q = (step as f32 * step_ms).min(ABOUT_LOGO_INTRO_MS);
        (step, q)
    } else {
        let cycle = (elapsed_ms - ABOUT_LOGO_INTRO_MS) % ABOUT_LOGO_CYCLE_MS;
        let step = (cycle / step_ms).floor() as u32;
        (0x8000_0000 | step, ABOUT_LOGO_INTRO_MS + step as f32 * step_ms)
    }
}

/// 按 `crates/tinc-app/assets/icon.svg`（1024×1024）光栅化为直通 RGBA8。
///
/// `elapsed_ms` 为 `Some(ms)` 时循环播放「主图标 ↔ Ti」变形动效：
/// 1. 首次入场 `0..550ms`：底板与前景淡入回弹缩放，展示斜放主图标；
/// 2. 随后每 `2800ms` 循环一轮：
///    - `0..900ms`：主图标变形为直立「Ti」；
///    - `900..1400ms`：「Ti」停顿 0.5 秒；
///    - `1400..2300ms`：「Ti」变回主图标；
///    - `2300..2800ms`：主图标停顿 0.5 秒后进入下一轮。
fn rasterize_tinc_icon_into(size: u32, elapsed_ms: Option<f32>, static_morph: f32, out: &mut Vec<u8>) {
    fn lerp(a: f32, b: f32, t: f32) -> f32 {
        a + (b - a) * t
    }
    fn span(t: f32, start: f32, end: f32) -> f32 {
        ((t - start) / (end - start)).clamp(0.0, 1.0)
    }
    fn ease_out_cubic(t: f32, start: f32, end: f32) -> f32 {
        let x = span(t, start, end);
        1.0 - (1.0 - x).powi(3)
    }
    fn overshoot(x: f32, back: f32) -> f32 {
        let x = x.clamp(0.0, 1.0) - 1.0;
        1.0 + (back + 1.0) * x * x * x + back * x * x
    }
    fn ease_in_out_back(t: f32, start: f32, end: f32) -> f32 {
        let x = span(t, start, end);
        // 前半段柔和加速、后半段带轻微弹性落位（back = 1.15 避免过度回弹）
        let smooth = x * x * (3.0 - 2.0 * x);
        lerp(smooth, overshoot(x, 1.15), x)
    }
    fn hex(rgb: u32) -> [f32; 3] {
        [
            ((rgb >> 16) & 0xFF) as f32,
            ((rgb >> 8) & 0xFF) as f32,
            (rgb & 0xFF) as f32,
        ]
    }
    fn stops(t: f32, list: &[(f32, u32)]) -> [f32; 3] {
        let t = t.clamp(0.0, 1.0);
        for w in list.windows(2) {
            if t <= w[1].0 {
                let f = ((t - w[0].0) / (w[1].0 - w[0].0).max(1e-6)).clamp(0.0, 1.0);
                let (a, b) = (hex(w[0].1), hex(w[1].1));
                return [lerp(a[0], b[0], f), lerp(a[1], b[1], f), lerp(a[2], b[2], f)];
            }
        }
        hex(list.last().map_or(0, |s| s.1))
    }
    fn lin_t(x: f32, y: f32, x1: f32, y1: f32, x2: f32, y2: f32) -> f32 {
        let (dx, dy) = (x2 - x1, y2 - y1);
        let len2 = dx * dx + dy * dy;
        if len2 <= 1e-6 {
            0.0
        } else {
            ((x - x1) * dx + (y - y1) * dy) / len2
        }
    }
    fn sd_round_rect(px: f32, py: f32, x: f32, y: f32, w: f32, h: f32, r: f32) -> f32 {
        let cx = x + w * 0.5;
        let cy = y + h * 0.5;
        let qx = (px - cx).abs() - (w * 0.5 - r);
        let qy = (py - cy).abs() - (h * 0.5 - r);
        qx.max(0.0).hypot(qy.max(0.0)) + qx.max(qy).min(0.0) - r
    }
    fn over_rgb(dst: [f32; 3], src: [f32; 3], alpha: f32) -> [f32; 3] {
        [
            src[0] * alpha + dst[0] * (1.0 - alpha),
            src[1] * alpha + dst[1] * (1.0 - alpha),
            src[2] * alpha + dst[2] * (1.0 - alpha),
        ]
    }
    fn over_premul(dst: &mut [f32; 4], src: [f32; 3], a: f32) {
        if a <= 0.0 {
            return;
        }
        let inv = 1.0 - a;
        dst[0] = src[0] * a + dst[0] * inv;
        dst[1] = src[1] * a + dst[1] * inv;
        dst[2] = src[2] * a + dst[2] * inv;
        dst[3] = a + dst[3] * inv;
    }

    const BG_STOPS: [(f32, u32); 4] = [
        (0.0, 0x222E42),
        (0.38, 0x141C2B),
        (0.72, 0x0C121D),
        (1.0, 0x070B12),
    ];
    const BAR_STOPS: [(f32, u32); 3] = [(0.0, 0x5EEAD4), (0.5, 0x2DD4BF), (1.0, 0x0D9488)];
    const DOT_STOPS: [(f32, u32); 3] = [(0.0, 0x5EEAD4), (0.5, 0x2DD4BF), (1.0, 0x14B8A6)];
    const FG_ALPHA: f32 = 0.85;
    let white = [255.0_f32, 255.0, 255.0];
    let teal = hex(0x14B8A6);

    let (tile_opacity, tile_scale, fg_opacity, fg_scale, morph) = match elapsed_ms {
        Some(ms) => {
            let tile_op = ease_out_cubic(ms, 0.0, 320.0);
            let tile_sc = 0.84 + 0.16 * overshoot(span(ms, 0.0, 490.0), 1.45);
            let fg_op = ease_out_cubic(ms, 115.0, 380.0) * FG_ALPHA;
            let fg_sc = 0.90 + 0.10 * overshoot(span(ms, 115.0, 490.0), 1.2);
            let m = if ms <= 550.0 {
                1.0
            } else {
                let cycle = (ms - 550.0) % 2800.0;
                if cycle <= 900.0 {
                    1.0 - ease_in_out_back(cycle, 0.0, 900.0)
                } else if cycle < 1400.0 {
                    0.0
                } else if cycle <= 2300.0 {
                    ease_in_out_back(cycle, 1400.0, 2300.0)
                } else {
                    1.0
                }
            };
            (tile_op, tile_sc, fg_op, fg_sc, m)
        }
        None => (1.0, 1.0, FG_ALPHA, 1.0, static_morph),
    };
    let inv_tile_scale = if tile_scale.abs() > 1e-4 { 1.0 / tile_scale } else { 1.0 };
    let inv_fg_scale = if fg_scale.abs() > 1e-4 { 1.0 / fg_scale } else { 1.0 };

    // 1. 白色双杠：`morph` 由 1（90° `>`，旋转 45°）过渡到 0（直立「T」，0°）。
    let t_cx = lerp(412.0, 446.0, morph);
    let t_cy = lerp(348.0, 500.0, morph);
    let t_angle = lerp(0.0, std::f32::consts::FRAC_PI_4, morph);
    let (t_sin, t_cos) = t_angle.sin_cos();
    let t_bar_left = lerp(-198.0, -274.0, morph);
    let t_bar_w = lerp(396.0, 328.0, morph);
    let t_thick = 108.0_f32;
    let t_r = 54.0_f32;
    let t_stem_h = lerp(448.0, 328.0, morph);

    // 2. 青绿横条 / `i` 竖杠：`morph` 由 1（水平光标横条 `_` 0°）逆时针立起 90° 到 0（竖直 `i` -90°）。
    let bar_cx = lerp(734.0, 654.0, morph);
    let bar_cy = lerp(604.0, 666.0, morph);
    let bar_angle = lerp(-std::f32::consts::FRAC_PI_2, 0.0, morph);
    let (bar_sin, bar_cos) = bar_angle.sin_cos();
    let bar_len = lerp(280.0, 236.0, morph);
    let bar_thick = lerp(108.0, 84.0, morph);
    let bar_half_len = bar_len * 0.5;
    let bar_half_thick = bar_thick * 0.5;

    // 3. 青绿圆点：`morph` 由 1（右上角）轻盈落回 0（「i」上方）。
    let dot_cx = lerp(734.0, 774.0, morph);
    let dot_cy = lerp(348.0, 296.0, morph);
    let dot_r = lerp(54.0, 50.0, morph);

    let n = size as usize;
    out.clear();
    out.resize(n * n * 4, 0);
    let step = 1024.0 / size as f32;
    let offsets: &[f32] = if elapsed_ms.is_some() {
        &[0.25, 0.75]
    } else {
        &[0.125, 0.375, 0.625, 0.875]
    };
    let sample_count = (offsets.len() * offsets.len()) as f32;

    for py in 0..n {
        for px in 0..n {
            let mut acc = [0.0_f32; 4];
            for &oy in offsets {
                let y = (py as f32 + oy) * step;
                for &ox in offsets {
                    let x = (px as f32 + ox) * step;
                    let mut px_col = [0.0_f32; 4];

                    // 底板 + 青绿径向光晕
                    if tile_opacity > 0.0 {
                        let tx = 512.0 + (x - 512.0) * inv_tile_scale;
                        let ty = 512.0 + (y - 512.0) * inv_tile_scale;
                        if sd_round_rect(tx, ty, 52.0, 52.0, 920.0, 918.0, 222.0) <= 0.0 {
                            let mut col = stops(lin_t(tx, ty, 190.0, 52.0, 805.0, 970.0), &BG_STOPS);
                            let gr = ((tx - 560.0) / 600.0).hypot((ty - 460.0) / 520.0);
                            if gr < 1.0 {
                                col = over_rgb(col, teal, 0.22 * (1.0 - gr));
                            }
                            over_premul(&mut px_col, col, tile_opacity);
                        }
                    }

                    // 前景元素（「Ti」→ 方案 D 变形）
                    if fg_opacity > 0.0 {
                        let fx = 512.0 + (x - 512.0) * inv_fg_scale;
                        let fy = 512.0 + (y - 512.0) * inv_fg_scale;

                        // 纯白双杠（90° `>` ↔ 直立 `T`）：两条杠各自独立 85% 透明度，交汇处自然叠色
                        let tdx = fx - t_cx;
                        let tdy = fy - t_cy;
                        let tlx = tdx * t_cos + tdy * t_sin;
                        let tly = -tdx * t_sin + tdy * t_cos;
                        if sd_round_rect(tlx, tly, -t_r, -t_r, t_thick, t_stem_h, t_r) <= 0.0 {
                            over_premul(&mut px_col, white, fg_opacity);
                        }
                        if sd_round_rect(tlx, tly, t_bar_left, -t_r, t_bar_w, t_thick, t_r) <= 0.0 {
                            over_premul(&mut px_col, white, fg_opacity);
                        }

                        // 青绿 `i` 竖杠 / 终端光标横条 `_`
                        let bdx = fx - bar_cx;
                        let bdy = fy - bar_cy;
                        let blx = bdx * bar_cos + bdy * bar_sin;
                        let bly = -bdx * bar_sin + bdy * bar_cos;
                        if sd_round_rect(
                            blx,
                            bly,
                            -bar_half_len,
                            -bar_half_thick,
                            bar_len,
                            bar_thick,
                            bar_half_thick,
                        ) <= 0.0
                        {
                            let col = stops(
                                lin_t(
                                    blx,
                                    bly,
                                    -bar_half_len,
                                    -bar_half_thick,
                                    bar_half_len,
                                    bar_half_thick,
                                ),
                                &BAR_STOPS,
                            );
                            over_premul(&mut px_col, col, fg_opacity);
                        }

                        // 青绿圆点
                        if (fx - dot_cx).hypot(fy - dot_cy) <= dot_r {
                            let col = stops(
                                lin_t(
                                    fx,
                                    fy,
                                    dot_cx - dot_r * 0.7,
                                    dot_cy - dot_r * 1.1,
                                    dot_cx + dot_r * 0.7,
                                    dot_cy + dot_r * 0.8,
                                ),
                                &DOT_STOPS,
                            );
                            over_premul(&mut px_col, col, fg_opacity);
                        }
                    }

                    acc[0] += px_col[0];
                    acc[1] += px_col[1];
                    acc[2] += px_col[2];
                    acc[3] += px_col[3];
                }
            }
            let idx = (py * n + px) * 4;
            if acc[3] > 0.0 {
                out[idx] = (acc[0] / acc[3]).round().clamp(0.0, 255.0) as u8;
                out[idx + 1] = (acc[1] / acc[3]).round().clamp(0.0, 255.0) as u8;
                out[idx + 2] = (acc[2] / acc[3]).round().clamp(0.0, 255.0) as u8;
                out[idx + 3] = (acc[3] / sample_count * 255.0).round().clamp(0.0, 255.0) as u8;
            }
        }
    }
}

/// 左侧搜索框有文字时，跨页面过滤并按所属页面分组展示匹配的设置项（由 `ALL_SETTINGS` 统一驱动）。
fn draw_search_results(
    app: &mut App,
    frame: &mut Frame<'_>,
    clip: Rect,
    x: f32,
    w: f32,
    mut y: f32,
) -> f32 {
    let palette = std::sync::Arc::clone(&app.palette);
    let p = &*palette;
    let q = app.settings.search.text().trim().to_lowercase();
    let matches = |key: SettingKey| -> bool {
        let spec = key.spec();
        spec.title.to_lowercase().contains(&q)
            || spec.keywords.to_lowercase().contains(&q)
            || spec.desc.is_some_and(|d| d.to_lowercase().contains(&q))
    };

    let mut drew_any = false;
    for &page in Page::ALL {
        if matches!(page, Page::Shortcuts | Page::About) {
            continue;
        }
        let keys: Vec<SettingKey> = ALL_SETTINGS
            .into_iter()
            .filter(|&key| key.is_available() && key.spec().page == page && matches(key))
            .collect();
        if keys.is_empty() {
            continue;
        }
        if drew_any {
            y += SETTINGS_GROUP_GAP;
        }
        y = draw_setting_group(app, frame, clip, x, w, y, page.title(), &keys);
        drew_any = true;
    }

    if !drew_any {
        let row = Rect::new(x + SETTINGS_INSET, y, w - SETTINGS_INSET, SETTINGS_ROW);
        ui_text(frame, app, row.x, row, tr("未找到匹配的设置", "No matching settings found"), p.text_muted, clip);
        return row.bottom();
    }
    y
}

fn draw_separator(frame: &mut Frame<'_>, p: &Palette, x: f32, y: f32, w: f32, clip: Rect) {
    frame.rect_clipped(
        Rect::new(x + SETTINGS_INSET, y, (w - SETTINGS_INSET * 2.0).max(0.0), 1.0),
        0.0,
        p.separator,
        clip,
    );
}

/// 数值步进控件（对齐 Winc `draw_stepper`：按钮平时透明，悬停现底色，到上下限时变淡不可点）。
#[allow(clippy::too_many_arguments)]
fn draw_stepper_row(
    app: &mut App,
    frame: &mut Frame<'_>,
    row: Rect,
    label: &str,
    key: Option<SettingKey>,
    value: &str,
    at_min: bool,
    at_max: bool,
    dec: Hit,
    inc: Hit,
    clip: Rect,
) {
    let palette = std::sync::Arc::clone(&app.palette);
    let p = &*palette;
    let val_w = frame
        .measure(Font::ui(app.fonts.ui), value)
        .max(SETTINGS_VALUE_W)
        + 12.0;
    let inc_rect = Rect::new(
        row.right() - SETTINGS_INSET - SETTINGS_STEP_W,
        row.y + (row.h - SETTINGS_CONTROL_H) / 2.0,
        SETTINGS_STEP_W,
        SETTINGS_CONTROL_H,
    );
    let val_rect = Rect::new(inc_rect.x - val_w, row.y, val_w, row.h);
    let dec_rect = Rect::new(
        val_rect.x - SETTINGS_STEP_W,
        inc_rect.y,
        SETTINGS_STEP_W,
        SETTINGS_CONTROL_H,
    );
    draw_label_with_reset(app, frame, row, label, key, dec_rect.x, clip);

    for (rect, hit, enabled, is_plus) in [
        (dec_rect, dec, !at_min, false),
        (inc_rect, inc, !at_max, true),
    ] {
        let hovered = enabled && app.settings.hover == Some(hit);
        draw_button(frame, p, rect, clip, hovered, false);
        let color = if enabled {
            p.text_muted
        } else {
            p.text_dim.alpha(p.text_dim.a * 0.5)
        };
        if is_plus {
            icons::plus(frame, center(rect), 8.0, color, clip);
        } else {
            icons::minus(frame, center(rect), 8.0, color, clip);
        }
        if enabled {
            let hit_rect = rect.intersect(clip);
            if hit_rect.h > 0.0 && hit_rect.w > 0.0 {
                app.settings.hits.push((hit_rect, hit));
            }
        }
    }

    let tw = frame.measure(Font::ui(app.fonts.ui), value);
    let tx = (val_rect.x + (val_rect.w - tw) / 2.0).round();
    caps_label(frame, app, app.fonts.ui, (tx, val_rect), value, p.text, clip);
}

/// 开关控件行（复用 `controls::switch`）。
#[allow(clippy::too_many_arguments)]
fn draw_switch_row(
    app: &mut App,
    frame: &mut Frame<'_>,
    row: Rect,
    label: &str,
    key: Option<SettingKey>,
    on: bool,
    hit: Hit,
    clip: Rect,
) {
    let palette = std::sync::Arc::clone(&app.palette);
    let p = &*palette;
    let track = Rect::new(
        row.right() - SETTINGS_INSET - SETTINGS_SWITCH_W,
        row.y + (row.h - SETTINGS_SWITCH_H) / 2.0,
        SETTINGS_SWITCH_W,
        SETTINGS_SWITCH_H,
    );
    draw_label_with_reset(app, frame, row, label, key, track.x, clip);
    controls::switch(frame, p, track, if on { 1.0 } else { 0.0 }, clip);
    let hit_rect = track.inset(-4.0, -4.0).intersect(clip);
    if hit_rect.h > 0.0 && hit_rect.w > 0.0 {
        app.settings.hits.push((hit_rect, hit));
    }
}

/// 示意小窗口主题缩略图（原样移植自 `winc-app/src/view/settings.rs::mini_window`）。
fn mini_window(frame: &mut Frame<'_>, p: &Palette, rect: Rect, clip: Rect) {
    let unit = rect.h / 66.0;
    let bar = (2.0 * unit).max(1.5);
    let pitch = 6.5 * unit;
    let pad = (4.0 * unit).round();
    let radius = 3.0 * unit;
    let line = |frame: &mut Frame<'_>, x: f32, y: f32, w: f32, color: Color| {
        frame.rect_clipped(Rect::new(x, y, w, bar), bar / 2.0, color, clip);
    };

    frame.rect_clipped(rect, THUMB_RADIUS, p.frame_bg, clip);
    let top = (8.0 * unit).round();
    let inner = Rect::new(
        rect.x + pad,
        rect.y + top,
        rect.w - pad * 2.0,
        rect.h - top - pad,
    );
    let side_w = (inner.w * 0.3).round();
    let side = Rect::new(inner.x, inner.y, side_w, inner.h);
    let editor = Rect::new(
        side.right() + pad,
        inner.y,
        inner.right() - side.right() - pad,
        inner.h,
    );
    frame.rect_clipped(side, radius, p.sidebar_bg, clip);
    frame.rect_clipped(editor, radius, p.editor_bg, clip);

    for i in 0..3 {
        let d = 2.5 * unit;
        let dot = Rect::new(
            rect.x + pad + 1.0 + i as f32 * 4.5 * unit,
            rect.y + 3.0 * unit,
            d,
            d,
        );
        frame.rect_clipped(dot, d / 2.0, p.text_dim.alpha(0.6), clip);
    }

    let rows: [(f32, Color); 6] = [
        (0.55, p.text_muted),
        (0.7, p.text_muted),
        (0.6, p.text),
        (0.75, p.git_modified),
        (0.5, p.text_muted),
        (0.65, p.git_added),
    ];
    for (i, (w, color)) in rows.into_iter().enumerate() {
        let y = side.y + 5.0 * unit + i as f32 * pitch;
        if i == 2 {
            let back = Rect::new(side.x + 2.0, y - 2.0 * unit, side.w - 4.0, bar + 4.0 * unit);
            frame.rect_clipped(back, 1.5 * unit, p.selected, clip);
        }
        let indent = if i == 0 { 0.0 } else { 3.0 * unit };
        line(
            frame,
            side.x + 4.0 * unit + indent,
            y,
            (side.w - 10.0 * unit) * w,
            color,
        );
    }

    let tab = Rect::new(
        editor.x + 3.0 * unit,
        editor.y + 3.0 * unit,
        (editor.w * 0.34).round(),
        7.0 * unit,
    );
    frame.rect_clipped(tab, 2.0 * unit, p.tab_edge, clip);
    frame.rect_clipped(tab.inset(0.5, 0.5), 2.0 * unit, p.tab_fill, clip);
    line(
        frame,
        tab.x + 3.0 * unit,
        tab.y + (tab.h - bar) / 2.0,
        tab.w - 6.0 * unit,
        p.text,
    );

    let gutter = editor.x + 4.0 * unit;
    let x0 = editor.x + 12.0 * unit;
    let room = editor.right() - 4.0 * unit - x0;
    let code: [(f32, &[(Color, f32)]); 6] = [
        (0.0, &[(p.syntax_comment, 0.55)]),
        (
            0.0,
            &[
                (p.syntax_keyword, 0.14),
                (p.syntax_function, 0.28),
                (p.syntax_text, 0.08),
            ],
        ),
        (
            0.1,
            &[
                (p.syntax_keyword, 0.1),
                (p.syntax_text, 0.12),
                (p.syntax_string, 0.32),
            ],
        ),
        (0.1, &[(p.syntax_property, 0.16), (p.syntax_builtin, 0.2)]),
        (0.1, &[(p.syntax_function, 0.2), (p.syntax_number, 0.08)]),
        (0.0, &[(p.syntax_text, 0.06)]),
    ];
    for (i, (indent, parts)) in code.into_iter().enumerate() {
        let y = tab.bottom() + 5.0 * unit + i as f32 * pitch;
        let band = Rect::new(editor.x, y - 2.0 * unit, editor.w, bar + 4.0 * unit);
        let number = if i == 2 {
            frame.rect_clipped(band, 0.0, p.current_line, clip);
            p.gutter_text_current
        } else if i == 4 {
            frame.rect_clipped(band, 0.0, p.diff_added.line, clip);
            let mark = Rect::new(gutter + 4.0 * unit, band.y, 1.0 * unit, band.h);
            frame.rect_clipped(mark, 0.0, p.diff_added.mark, clip);
            p.gutter_text
        } else {
            p.gutter_text
        };
        line(frame, gutter, y, 3.0 * unit, number);
        let mut x = x0 + indent * room;
        for &(color, w) in parts {
            let w = (w * room).round();
            line(frame, x, y, w, color);
            x += w + 2.0 * unit;
        }
    }
}

/// 绘制圆角矩形外沿 1 逻辑像素的细边（与 Winc 一致）。
fn outline(frame: &mut Frame<'_>, color: Color, rect: Rect, radius: f32, clip: Rect) {
    let inner = rect.inset(0.5, 0.5);
    let shapes = Stroke::rounded_rect(Rect::new(inner.x, inner.y, inner.w, inner.h), radius - 0.5);
    frame.stroke(&shapes, 1.0, color, clip);
}

#[cfg(test)]
mod tests {
    use super::quantize_about_logo_frame;
    use crate::app::settings::{ABOUT_LOGO_CYCLE_MS, ABOUT_LOGO_INTRO_MS};

    #[test]
    fn quantize_about_logo_frame_buckets_at_30fps_and_wraps_cycle() {
        // 入场期同一 33ms 档位命中同一键，跨档位递增
        let (k0, ms0) = quantize_about_logo_frame(10.0);
        let (k1, ms1) = quantize_about_logo_frame(32.5);
        let (k2, ms2) = quantize_about_logo_frame(33.5);
        assert_eq!(k0, k1);
        assert_eq!(ms0, ms1);
        assert_ne!(k1, k2);
        assert_eq!(ms2, 33.0);

        // 循环变形期与入场期键不冲突，同一 33ms 档位共享缓存，且跨整周期回绕一致
        let (ck0, cms0) = quantize_about_logo_frame(ABOUT_LOGO_INTRO_MS + 100.0);
        let (ck1, cms1) = quantize_about_logo_frame(ABOUT_LOGO_INTRO_MS + 120.0);
        let (ck_wrap, cms_wrap) =
            quantize_about_logo_frame(ABOUT_LOGO_INTRO_MS + ABOUT_LOGO_CYCLE_MS + 105.0);
        assert_ne!(ck0, k0);
        assert_eq!(ck0, ck1);
        assert_eq!(cms0, cms1);
        assert_eq!(ck0, ck_wrap);
        assert_eq!(cms0, cms_wrap);
    }
}
