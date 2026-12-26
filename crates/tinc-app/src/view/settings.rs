//! 设置浮层（`⌘,`）绘制（几乎原样对齐 `winc-app/src/view/settings.rs` 样式，只保留终端相关项）：
//! 两栏圆角卡片（左侧 `group_bg` / 毛玻璃外框含顶部搜索框与 `current_file` 选中行，右侧 `editor_bg`
//! 无硬分隔线、`draw_card_frame` 外阴影、「设置 › 分类」面包屑标题、圆角分组卡片与细分隔线、
//! 分段控件、透明悬停步进器、圆钮开关、4 列 16:10 `mini_window` 主题缩略图与双环选中框、
//! 「恢复默认」链接、Winc 风格按键帽、以及居中图标与点击复制版本号的关于页）。

use cpui_render::{Color, Frame, Rect, Stroke};
use winc_config::{Config, CursorStyle, TerminalRightClick, ThemeChoice};
use winc_i18n::t;

use crate::i18n::{is_en, tr};

pub(crate) use about::clear_logo_caches as clear_about_logo_caches;
#[cfg(not(target_os = "macos"))]
pub(crate) use about::window_icon_rgba;

use super::*;
use crate::app::settings::{
    ALL_SETTINGS, DEFAULT_FONT_WEIGHT, Hit, Page, SettingKey, SettingsTextField, ZOOM_STEPS,
    is_changed,
};
use crate::app::terminal::command_words;
use crate::app::hc::{LocalKeepAlive, TerminalBackend};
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

/// 在栈缓冲上格式化设置步进值（最多 23 字节），避免每帧 `format!()` 的堆分配。
/// 返回值只在本次调用内有效；当前数值/字号/百分比均远短于缓冲容量。
fn format_value_stack<'a>(buf: &'a mut [u8; 24], args: std::fmt::Arguments<'_>) -> &'a str {
    use std::io::Write as _;
    let mut cursor = std::io::Cursor::new(&mut buf[..]);
    if cursor.write_fmt(args).is_err() {
        return "";
    }
    let len = cursor.position() as usize;
    std::str::from_utf8(&buf[..len]).unwrap_or("")
}

/// 绘制设置界面（支持独立全窗口模式与弹窗卡片模式）并更新命中列表与最大滚动量。
pub(super) fn draw(app: &mut App, frame: &mut Frame<'_>, draw_scrim: bool) {
    app.settings.hits.clear();
    let palette = std::sync::Arc::clone(&app.theme_state.palette);
    let p = &*palette;
    let standalone = app.window_host.flags.is_settings_window;
    let full = Rect::new(0.0, 0.0, app.window_host.window_geometry.window_size.0, app.window_host.window_geometry.window_size.1);
    if !standalone && draw_scrim {
        frame.rect(full, p.scrim_strong);
    }

    let card = if standalone {
        full
    } else {
        let card_w = SETTINGS_W.min((app.window_host.window_geometry.window_size.0 - SETTINGS_MARGIN * 2.0).max(500.0));
        let card_h = SETTINGS_H.min((app.window_host.window_geometry.window_size.1 - SETTINGS_MARGIN * 2.0).max(360.0));
        Rect::new(
            ((app.window_host.window_geometry.window_size.0 - card_w) / 2.0).round(),
            ((app.window_host.window_geometry.window_size.1 - card_h) / 2.0).round(),
            card_w,
            card_h,
        )
    };
    let nav_w = SETTINGS_NAV_W.min(card.w * 0.30);
    let nav = Rect::new(card.x, card.y, nav_w, card.h);
    let right = Rect::new(
        nav.right(),
        card.y,
        (card.right() - nav.right()).max(0.0),
        card.h,
    );

    if standalone {
        let right_bg = app.pane_surface_bg(p.editor_bg);
        let nav_bg = if app.per_pixel_transparent() {
            app.chrome_frame_bg()
        } else {
            p.group_bg
        };
        frame.surface(right, right_bg);
        frame.surface(nav, nav_bg);
        frame.rect(
            Rect::new(nav.right() - 1.0, nav.y, 1.0, nav.h),
            p.separator,
        );
    } else {
        draw_card_surface(frame, p, card, RADIUS_CARD, p.editor_bg);
        let r = RADIUS_CARD;
        frame.rect_clipped(nav, [r, 0.0, 0.0, r], p.group_bg, card);
    }

    // 左侧顶部搜索框（独立窗口在 macOS 非全屏或非 macOS 左置窗口按钮时下移至顶栏下方，对齐 Winc `46fedcf85`）。
    let is_fullscreen = app
        .window_host.window
        .as_ref()
        .is_some_and(|w| w.fullscreen().is_some());
    #[cfg(not(target_os = "macos"))]
    let is_maximized = app
        .window_host
        .window
        .as_ref()
        .is_some_and(|w| w.is_maximized());
    #[cfg(not(target_os = "macos"))]
    let has_left_win_controls = standalone
        && !is_fullscreen
        && crate::linux_chrome::WindowControls::iter_without_menu(
            &app.window_host.platform_state.window_controls.left,
        )
        .next()
        .is_some();
    #[cfg(target_os = "macos")]
    let has_left_win_controls = false;
    let (search_inset, search_top) = if standalone {
        let top = if (cfg!(target_os = "macos") && !is_fullscreen) || has_left_win_controls {
            SETTINGS_HEADER
        } else {
            12.0
        };
        (10.0, top)
    } else {
        (12.0, 12.0)
    };
    #[cfg(not(target_os = "macos"))]
    if has_left_win_controls {
        let mut lx = nav.x + 12.0;
        let ly = nav.y + (SETTINGS_HEADER - BUTTON) / 2.0;
        for ctrl in crate::linux_chrome::WindowControls::iter_without_menu(
            &app.window_host.platform_state.window_controls.left,
        ) {
            let rect = Rect::new(lx, ly, BUTTON, BUTTON);
            let hovered = app.settings.hover == Some(Hit::WinControl(ctrl));
            draw_window_control_button(frame, p, rect, nav, ctrl, hovered, is_maximized);
            app.settings.hits.push((rect, Hit::WinControl(ctrl)));
            lx += BUTTON + TAB_GAP;
        }
    }
    let search = Rect::new(
        nav.x + search_inset,
        nav.y + search_top,
        nav.w - search_inset * 2.0,
        SETTINGS_CONTROL_H,
    );
    let search_caret = draw_search(app, frame, search);
    if search_caret.is_some() {
        app.ime.cursor = search_caret;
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
            frame.rect_clipped(row, RADIUS_TAB, p.current_file, nav);
        } else if hovered {
            frame.rect_clipped(row, RADIUS_TAB, p.hover, nav);
        }
        let icon = (row.x + 16.0, row.y + row.h / 2.0);
        match page {
            Page::Appearance => icons::appearance(frame, icon, p.text, nav),
            Page::Terminal => icons::console(frame, icon, p.text, nav),
            Page::Interaction => icons::sliders(frame, icon, p.text, nav),
            Page::Agent => icons::sparkle(frame, icon, p.text, nav),
            Page::Integration => icons::stroke(frame, icons::Icon::Plug, icon, p.text, nav),
            Page::Shortcuts => icons::keyboard(frame, icon, p.text, nav),
            Page::About => icons::about(frame, icon, p.text, nav),
        }
        ui_text(frame, app, row.x + 32.0, row, page.title(), p.text, nav);
        app.settings.hits.push((row, Hit::Page(page)));
        ny += SETTINGS_NAV_ROW + SETTINGS_NAV_GAP;
    }

    // 右侧标题栏：「设置 › 分类名」；独立窗口在 macOS 使用 52px 顶栏高度以与红绿灯垂直居中对齐，无内置关闭按钮，滚动后显露 1px 底线。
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
        #[cfg(not(target_os = "macos"))]
        {
            let right_count = if !is_fullscreen {
                crate::linux_chrome::WindowControls::iter_without_menu(
                    &app.window_host.platform_state.window_controls.right,
                )
                .count()
            } else {
                0
            };
            if right_count > 0 {
                let group_w = crate::linux_chrome::WindowControls::group_width(right_count);
                let start_x = header.right() - SETTINGS_PAD - group_w;
                let ry = header.y + (header.h - BUTTON) / 2.0;
                let mut rx = start_x;
                for ctrl in crate::linux_chrome::WindowControls::iter_without_menu(
                    &app.window_host.platform_state.window_controls.right,
                ) {
                    let rect = Rect::new(rx, ry, BUTTON, BUTTON);
                    let hovered = app.settings.hover == Some(Hit::WinControl(ctrl));
                    draw_window_control_button(frame, p, rect, header, ctrl, hovered, is_maximized);
                    app.settings.hits.push((rect, Hit::WinControl(ctrl)));
                    rx += BUTTON + TAB_GAP;
                }
                start_x - 8.0
            } else {
                header.right() - SETTINGS_PAD
            }
        }
        #[cfg(target_os = "macos")]
        {
            header.right() - SETTINGS_PAD
        }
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
    let open_tw = measure_cached(app, frame, app.theme_state.fonts.ui_small, open_label);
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
        let fg = if hovered { p.text } else { p.text_muted };
        if let Some(hit) = draw_text_button(
            app,
            frame,
            TextButton {
                rect: open_btn,
                text: open_label,
                radius: RADIUS_ROW,
                bg: hovered.then_some(p.hover),
                fg,
            },
            header,
        ) {
            app.settings.hits.push((hit, Hit::OpenConfig));
        }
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
                Page::Terminal | Page::Interaction => {
                    draw_page_sections(app, frame, body, x, w, start_y, app.settings.page)
                }
                Page::Agent => draw_agent_page(app, frame, body, x, w, start_y),
                Page::Integration => draw_integration_page(app, frame, body, x, w, start_y),
                Page::Shortcuts => draw_shortcuts_page(app, frame, body, x, w, start_y),
                Page::About => draw_about_page(app, frame, body, x, w, start_y),
            }
        }
    });
    add_setting_row_hover_targets(app, body, x, w);

    let content_h = (end_y + app.settings.scroll) - body.y + SETTINGS_BOTTOM;
    app.settings.max_scroll = (content_h - body.h).max(0.0);
    if app.settings.scroll > app.settings.max_scroll {
        app.settings.scroll = app.settings.max_scroll;
    }

    // 右侧滚动条（对齐 Winc：平时宽 SCROLLBAR_THUMB，悬停/按住拖动时平滑加粗至 SCROLLBAR_THUMB_ACTIVE）。
    let sb_w = winc_theme::SCROLLBAR_THUMB;
    draw_thin_scrollbar(
        app,
        frame,
        content_h,
        24.0,
        ScrollbarSpec {
            target: crate::app::geometry::ScrollbarTarget::Settings,
            track: Rect::new(
                body.right() - sb_w - winc_theme::SCROLLBAR_INSET,
                body.y,
                sb_w,
                body.h,
            ),
            hit_right: body.right(),
            scroll: app.settings.scroll,
            max_scroll: app.settings.max_scroll,
            clip: card,
        },
    );

    // 设置页键盘焦点的可见指示环；焦点位于文本输入框时由输入框自身描边承担。
    let keyboard_focus_active = app.settings.keyboard_hit.is_some()
        && !matches!(app.focus, Focus::SettingsField(_) | Focus::ShortcutRecord);
    if keyboard_focus_active
        && let Some(focused) = app.settings.keyboard_hit
        && let Some(&(rect, _)) = app.settings.hits.iter().find(|(_, hit)| *hit == focused)
    {
        let ring = Stroke::rounded_rect(rect.inset(-1.5, -1.5), RADIUS_ROW + 1.5);
        frame.stroke(&ring, 2.0, p.accent, card);
    }

    // 卡片本体与（浮层模式下的）遮罩兜底命中。
    app.settings.hits.push((card, Hit::Card));
    if !standalone {
        app.settings.hits.push((full, Hit::Backdrop));
    }
}

/// 为带说明的设置行补一个行级 hover 目标：覆盖整行的标题与说明文字（含步进 / 分段 /
/// 主题网格等多控件行），使用只读的 `Hit::Row(SettingKey)`，悬停时触发同一说明 Tooltip。
/// 行级目标不参与键盘导航且点击无副作用；控件原有命中早于行级命中登记，鼠标仍优先操作控件。
fn add_setting_row_hover_targets(app: &mut App, body: Rect, x: f32, w: f32) {
    let content_left = x + SETTINGS_INSET;
    let content_right = x + w - SETTINGS_INSET;
    let mut aliases: Vec<(Rect, Hit)> = Vec::new();
    for key in ALL_SETTINGS {
        if setting_desc(key).is_none() {
            continue;
        }
        // 同一行可能有多枚控件命中（分段/步进等），用它们共同的纵向中心还原行带。
        let mut center_sum = 0.0_f32;
        let mut center_count = 0_usize;
        for &(rect, hit) in &app.settings.hits {
            if matches!(hit, Hit::Row(_) | Hit::Reset(_)) {
                continue;
            }
            if crate::app::settings::setting_key_for_hit(hit) != Some(key) {
                continue;
            }
            center_sum += rect.y + rect.h * 0.5;
            center_count += 1;
        }
        if center_count == 0 {
            continue;
        }
        let center_y = center_sum / center_count as f32;
        let row_h = setting_row_height(key);
        let row = Rect::new(
            content_left,
            center_y - row_h * 0.5,
            (content_right - content_left).max(0.0),
            row_h,
        );
        if row.w >= 16.0 {
            aliases.push((row, Hit::Row(key)));
        }
    }
    for (rect, hit) in aliases {
        push_clipped_hit(&mut app.settings.hits, rect, body, hit);
    }
}

/// 左侧搜索框（对齐 Winc `46fedcf85` `draw_search_box`，复用 `field_box`）。
fn draw_search(app: &mut App, frame: &mut Frame<'_>, search: Rect) -> Option<Rect> {
    let p = &*app.theme_state.palette;
    let focused = app.window_host.flags.focused
        && app.focus == Focus::SettingsField(crate::app::settings::SettingsTextField::Search);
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
    ui_text_small(frame, app, rect.x, rect, title, app.theme_state.palette.text_dim, clip);
    rect.bottom()
}

/// 返回设置项名称下方的说明文字（来自 `SettingKey::spec()`），无说明时返回 `None`。
pub(crate) fn setting_desc(key: SettingKey) -> Option<&'static str> {
    key.spec().desc
}

/// 返回设置项当前应显示的说明文字（部分项会随当前选项或自定义快捷键动态切换）。
fn setting_desc_for(app: &App, key: SettingKey) -> Option<std::borrow::Cow<'static, str>> {
    use std::borrow::Cow;
    match key {
        SettingKey::RightClick => match app
            .config
            .terminal_right_click
            .unwrap_or(TerminalRightClick::Menu)
        {
            TerminalRightClick::Menu => Some(Cow::Borrowed(tr(
                "右键单击时打开终端上下文菜单",
                "Open the terminal context menu",
            ))),
            TerminalRightClick::CopyOrPaste => Some(Cow::Borrowed(tr(
                "有选中内容时复制，否则粘贴；按住 ⌥ 显示菜单",
                "Copy selection, or paste if none; hold ⌥ for menu",
            ))),
        },
        SettingKey::InlineAgentEnabled => {
            if let Some(chord) = app
                .prefs_state.shortcuts
                .chord(crate::app::shortcuts::ShortcutAction::OpenInlineAgent)
            {
                let key_str = chord.format_display(cfg!(target_os = "macos"));
                let prefix = tr("按 ", "Press ");
                let suffix = tr(
                    " 呼出无交互 Agent 执行单次任务",
                    " to run a one-shot headless Agent",
                );
                Some(Cow::Owned(format!("{prefix}{key_str}{suffix}")))
            } else {
                setting_desc(key).map(Cow::Borrowed)
            }
        }
        SettingKey::LocalKeepAlive => match app.transport_state.hc_runtime.config.local_keep_alive {
            LocalKeepAlive::Off => Some(Cow::Borrowed(tr(
                "终端随窗口或应用退出",
                "Terminals exit with the window",
            ))),
            LocalKeepAlive::BusyOnly => Some(Cow::Borrowed(tr(
                "仅保活运行中的任务或 Agent，空闲自动结束",
                "Keep running tasks or Agents; exit idle shells",
            ))),
            LocalKeepAlive::All => Some(Cow::Borrowed(tr(
                "保活全部本地终端，重启后无损恢复",
                "Keep all local terminals alive across restarts",
            ))),
        },
        SettingKey::RemoteIpcPolicy => match app.prefs_state.prefs.remote_ipc_policy {
            crate::app::settings::prefs::RemoteIpcPolicy::Off => Some(Cow::Borrowed(tr(
                "不为 SSH 会话建立反向 $TINC_SOCKET 协作通道",
                "Do not expose reverse $TINC_SOCKET proxy to SSH hosts",
            ))),
            crate::app::settings::prefs::RemoteIpcPolicy::ReadAndNotify => Some(Cow::Borrowed(tr(
                "仅允许远端只读查询与桌面通知，拦截本地写入与分屏操作",
                "Allow remote read-only queries & notifications; block local writes",
            ))),
            crate::app::settings::prefs::RemoteIpcPolicy::Full => Some(Cow::Borrowed(tr(
                "允许远端 Agent 完整调用本地 Tinc（仅建议在可信主机环境开启）",
                "Allow full remote Agent IPC access (trusted hosts only)",
            ))),
        },
        _ => setting_desc(key).map(Cow::Borrowed),
    }
}

/// 返回设置项一行的默认高度（有说明文字时使用两行高）。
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

/// 设置页分组绘制的几何布局（合并 `(x, y, w, clip)`）。
#[derive(Clone, Copy)]
pub(super) struct GroupLayout {
    pub(super) x: f32,
    pub(super) y: f32,
    pub(super) w: f32,
    pub(super) clip: Rect,
}

impl GroupLayout {
    pub(super) const fn new(clip: Rect, x: f32, w: f32, y: f32) -> Self {
        Self { x, y, w, clip }
    }
}

/// 单个设置行控件的公共元数据（合并 `row`、`clip`、`label`、`key`）。
#[derive(Clone, Copy)]
pub(super) struct RowMeta<'a> {
    pub(super) row: Rect,
    pub(super) clip: Rect,
    pub(super) label: &'a str,
    pub(super) key: Option<SettingKey>,
}

impl<'a> RowMeta<'a> {
    pub(super) const fn new(row: Rect, clip: Rect, label: &'a str, key: Option<SettingKey>) -> Self {
        Self { row, clip, label, key }
    }
}

/// 左侧标题与说明渲染参数。
#[derive(Clone, Copy)]
pub(super) struct RowLabel<'a> {
    pub(super) title: &'a str,
    pub(super) desc: Option<&'a str>,
    pub(super) reset_hit: Option<Hit>,
    pub(super) enabled: bool,
}

/// 步进控件行的数值与边界描述。
#[derive(Clone, Copy)]
pub(super) struct StepperSpec<'a> {
    pub(super) value: &'a str,
    pub(super) at_min: bool,
    pub(super) at_max: bool,
    pub(super) dec: Hit,
    pub(super) inc: Hit,
}

/// 绘制设置项左侧标题、可选「恢复默认」链接与可选副标题说明（常规设置行与快捷键行共用）。
fn draw_row_label(
    app: &mut App,
    frame: &mut Frame<'_>,
    row: Rect,
    clip: Rect,
    control_x: f32,
    label: RowLabel<'_>,
) {
    let p = &*app.theme_state.palette;
    let (title_rect, desc_rect) = if label.desc.is_some() {
        let (top, bottom) = two_lines(row);
        (top, Some(bottom))
    } else {
        (row, None)
    };
    let x = row.x + SETTINGS_INSET;
    let reset_label = tr("恢复默认", "Reset");
    let reset_reserve = if label.reset_hit.is_some() {
        measure_cached(app, frame, app.theme_state.fonts.ui, reset_label) + 18.0
    } else {
        8.0
    };
    let label_max_w = (control_x - reset_reserve - x).max(24.0);
    let title_color = if label.enabled { p.text } else { p.text_dim };
    let end = {
        let mut cache = app.runtime_caches.render_cache.text_cache.borrow_mut();
        let shown_label = cache.fit_cached(
            frame,
            app.theme_state.fonts.ui,
            label_max_w,
            false,
            label.title,
        );
        ui_text(frame, app, x, title_rect, shown_label, title_color, clip)
    };
    if let Some(hit_kind) = label.reset_hit {
        let hovered = app.settings.hover == Some(hit_kind);
        let color = if hovered { p.accent } else { p.text_dim };
        let rx = end + 10.0;
        if rx + 16.0 < control_x {
            let last = ui_text(frame, app, rx, title_rect, reset_label, color, clip);
            push_clipped_hit(
                &mut app.settings.hits,
                Rect::new(rx - 4.0, title_rect.y, last - rx + 8.0, title_rect.h),
                clip,
                hit_kind,
            );
        }
    }
    if let (Some(desc), Some(bottom)) = (label.desc, desc_rect) {
        let room = (control_x - 12.0 - x).max(0.0);
        if room > 8.0 {
            let mut cache = app.runtime_caches.render_cache.text_cache.borrow_mut();
            let shown = cache.fit_cached(
                frame,
                app.theme_state.fonts.ui_small,
                room,
                false,
                desc,
            );
            ui_text_small(frame, app, x, bottom, shown, p.text_muted, clip);
        }
    }
}

/// 绘制一行左侧标题、偏离默认时的「恢复默认」链接，以及可选的下方说明文字。
fn draw_label_with_reset(
    app: &mut App,
    frame: &mut Frame<'_>,
    meta: RowMeta<'_>,
    control_x: f32,
) {
    let desc = meta.key.and_then(|k| setting_desc_for(app, k));
    let enabled = meta.key.is_none_or(|k| crate::app::settings::is_setting_enabled(k, &app.prefs_state.prefs));
    let reset_hit = meta
        .key
        .filter(|&k| enabled && is_changed(&app.config, &app.transport_state.hc_runtime.config, &app.prefs_state.prefs, k))
        .map(Hit::Reset);
    draw_row_label(
        app,
        frame,
        meta.row,
        meta.clip,
        control_x,
        RowLabel {
            title: meta.label,
            desc: desc.as_deref(),
            reset_hit,
            enabled,
        },
    );
}

/// 判断设置项在当前偏好状态下是否应显示（关闭背景透明时隐藏「背景不透明度」）。
pub(super) fn setting_is_visible(app: &App, key: SettingKey) -> bool {
    !(key == SettingKey::WindowOpacity
        && app.prefs_state.prefs.window_vibrancy == crate::app::settings::WindowVibrancyMode::Off)
}

/// 绘制一组设置项：组标题 + 圆角卡片 + 行间分隔线。
fn draw_setting_group(
    app: &mut App,
    frame: &mut Frame<'_>,
    layout: GroupLayout,
    title: &str,
    keys: &[SettingKey],
) -> f32 {
    let visible: Vec<SettingKey> = keys
        .iter()
        .copied()
        .filter(|&k| setting_is_visible(app, k))
        .collect();
    if visible.is_empty() {
        return layout.y;
    }
    let palette = std::sync::Arc::clone(&app.theme_state.palette);
    let p = &*palette;
    let GroupLayout { x, mut y, w, clip } = layout;
    y = draw_heading(app, frame, x, y, w, title, clip);
    let total_h: f32 = visible.iter().map(|&k| setting_row_height(k)).sum();
    let group = Rect::new(x, y, w, total_h);
    frame.rect_clipped(group, RADIUS_CARD, p.group_bg, clip);
    let mut ry = y;
    for (i, &key) in visible.iter().enumerate() {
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
    let meta = RowMeta::new(row, clip, label, Some(key));
    let weight_min = *Config::FONT_WEIGHT_RANGE.start() as u16;
    let weight_max = *Config::FONT_WEIGHT_RANGE.end() as u16;
    match key {
        SettingKey::Language
        | SettingKey::OptionAsMeta
        | SettingKey::QuickTerminalPosition
        | SettingKey::BellMode
        | SettingKey::BellSound
        | SettingKey::AgentNotifySound => {
            let current = crate::app::settings::setting_choice_label(key, &app.config, &app.prefs_state.prefs);
            draw_popup_row(app, frame, meta, &current, "", Hit::SettingMenu(key));
        }
        SettingKey::ThemeMode => {
            let choices = [
                (ThemeChoice::Auto, tr("跟随系统", "Auto")),
                (ThemeChoice::Light, tr("浅色", "Light")),
                (ThemeChoice::Dark, tr("深色", "Dark")),
            ];
            draw_segmented_row(
                app,
                frame,
                meta,
                app.config.theme.unwrap_or(ThemeChoice::Auto),
                &choices,
                Hit::ThemeMode,
            );
        }
        SettingKey::CursorStyle => {
            let choices = [
                (CursorStyle::Block, t!("settings-cursor-style-block")),
                (CursorStyle::Line, t!("settings-cursor-style-line")),
                (CursorStyle::Underline, t!("settings-cursor-style-underline")),
            ];
            draw_segmented_row(
                app,
                frame,
                meta,
                app.config.terminal_cursor_style.unwrap_or(CursorStyle::Block),
                &choices,
                Hit::CursorStyle,
            );
        }
        SettingKey::Osc52Write => {
            use crate::app::settings::Osc52Policy;
            let choices = [
                (Osc52Policy::Allow, tr("允许", "Allow")),
                (Osc52Policy::Ask, tr("询问", "Ask")),
                (Osc52Policy::Deny, tr("禁止", "Deny")),
            ];
            draw_segmented_row(
                app,
                frame,
                meta,
                app.prefs_state.prefs.osc52_write,
                &choices,
                Hit::Osc52Write,
            );
        }
        SettingKey::InlineAgentPermissionMode => {
            use crate::agent::AgentPermissionMode as M;
            let choices = [
                (M::Safe, tr("安全", "Safe")),
                (M::WorkspaceWrite, tr("工作区", "Workspace")),
                (M::AllowAll, tr("全部", "All")),
            ];
            draw_segmented_row(
                app,
                frame,
                meta,
                app.prefs_state.prefs.inline_agent_permission,
                &choices,
                Hit::InlineAgentPermissionMode,
            );
        }
        SettingKey::SessionHistory => {
            let choices = [
                (false, tr("关闭", "Off")),
                (true, tr("可跳转时", "When Jumpable")),
            ];
            draw_segmented_row(
                app,
                frame,
                meta,
                app.prefs_state.prefs.session_history,
                &choices,
                Hit::SessionHistory,
            );
        }
        SettingKey::AgentNotify => {
            use crate::app::settings::AgentNotifyMode;
            let choices = [
                (AgentNotifyMode::Off, tr("不通知", "Off")),
                (AgentNotifyMode::System, tr("系统通知", "System")),
                (AgentNotifyMode::Sound, tr("提示音", "Sound")),
            ];
            draw_segmented_row(
                app,
                frame,
                meta,
                app.prefs_state.prefs.agent_notify,
                &choices,
                Hit::AgentNotify,
            );
        }
        SettingKey::Zoom => {
            let cur = app.config.ui_zoom.unwrap_or(100);
            let mut value_buf = [0u8; 24];
            let value = format_value_stack(&mut value_buf, format_args!("{cur}%"));
            draw_stepper_row(
                app,
                frame,
                meta,
                StepperSpec {
                    value,
                    at_min: cur <= ZOOM_STEPS[0],
                    at_max: cur >= *ZOOM_STEPS.last().unwrap_or(&200),
                    dec: Hit::Zoom(false),
                    inc: Hit::Zoom(true),
                },
            );
        }
        SettingKey::WindowOpacity => {
            let cur = app.prefs_state.prefs.window_opacity;
            let mut value_buf = [0u8; 24];
            let value = format_value_stack(&mut value_buf, format_args!("{cur}%"));
            draw_stepper_row(
                app,
                frame,
                meta,
                StepperSpec {
                    value,
                    at_min: cur <= 40,
                    at_max: cur >= 100,
                    dec: Hit::WindowOpacity(false),
                    inc: Hit::WindowOpacity(true),
                },
            );
        }
        SettingKey::WindowVibrancy => {
            use crate::app::settings::WindowVibrancyMode;
            let choices = [
                (WindowVibrancyMode::Off, WindowVibrancyMode::Off.label()),
                (WindowVibrancyMode::Chrome, WindowVibrancyMode::Chrome.label()),
                (WindowVibrancyMode::Whole, WindowVibrancyMode::Whole.label()),
            ];
            draw_segmented_row(
                app,
                frame,
                meta,
                app.prefs_state.prefs.window_vibrancy,
                &choices,
                Hit::WindowVibrancy,
            );
        }
        SettingKey::UiFont => {
            let configured = app.config.ui_font.clone();
            draw_font_row(app, frame, meta, configured.as_deref(), Hit::UiFontMenu);
        }
        SettingKey::UiSize => {
            let size = app.config.ui_size.unwrap_or(UI_FONT);
            let range = Config::UI_SIZE_RANGE;
            let mut value_buf = [0u8; 24];
            let value = format_value_stack(&mut value_buf, format_args!("{size:.0}"));
            draw_stepper_row(
                app,
                frame,
                meta,
                StepperSpec {
                    value,
                    at_min: size <= *range.start(),
                    at_max: size >= *range.end(),
                    dec: Hit::UiSize(false),
                    inc: Hit::UiSize(true),
                },
            );
        }
        SettingKey::UiFontWeight => {
            let weight = app.config.ui_font_weight.unwrap_or(DEFAULT_FONT_WEIGHT);
            let mut value_buf = [0u8; 24];
            let value = format_value_stack(&mut value_buf, format_args!("{weight}"));
            draw_stepper_row(
                app,
                frame,
                meta,
                StepperSpec {
                    value,
                    at_min: weight <= weight_min,
                    at_max: weight >= weight_max,
                    dec: Hit::UiFontWeight(false),
                    inc: Hit::UiFontWeight(true),
                },
            );
        }
        SettingKey::TermFont => {
            let configured = app.config.terminal_font.clone();
            draw_font_row(app, frame, meta, configured.as_deref(), Hit::TermFontMenu);
        }
        SettingKey::TermSize => {
            let size = app.config.terminal_size.unwrap_or(CODE_FONT);
            let mut value_buf = [0u8; 24];
            let value = format_value_stack(&mut value_buf, format_args!("{size:.0}"));
            draw_stepper_row(
                app,
                frame,
                meta,
                StepperSpec {
                    value,
                    at_min: size <= 8.0,
                    at_max: size >= 32.0,
                    dec: Hit::TermSize(false),
                    inc: Hit::TermSize(true),
                },
            );
        }
        SettingKey::TermFontWeight => {
            let weight = app.config.terminal_font_weight.unwrap_or(DEFAULT_FONT_WEIGHT);
            let mut value_buf = [0u8; 24];
            let value = format_value_stack(&mut value_buf, format_args!("{weight}"));
            draw_stepper_row(
                app,
                frame,
                meta,
                StepperSpec {
                    value,
                    at_min: weight <= weight_min,
                    at_max: weight >= weight_max,
                    dec: Hit::TermFontWeight(false),
                    inc: Hit::TermFontWeight(true),
                },
            );
        }
        SettingKey::CursorBlinking => draw_switch_row(
            app,
            frame,
            meta,
            app.config.terminal_cursor_blinking != Some(false),
            Hit::CursorBlinking,
        ),
        SettingKey::TermLineHeight => {
            let cur = app.prefs_state.prefs.terminal_line_height;
            let mut value_buf = [0u8; 24];
            let value = format_value_stack(&mut value_buf, format_args!("{cur}%"));
            draw_stepper_row(
                app,
                frame,
                meta,
                StepperSpec {
                    value,
                    at_min: cur <= 90,
                    at_max: cur >= 160,
                    dec: Hit::TermLineHeight(false),
                    inc: Hit::TermLineHeight(true),
                },
            );
        }
        SettingKey::TermPadding => {
            let cur = app.prefs_state.prefs.terminal_padding;
            let mut value_buf = [0u8; 24];
            let value = format_value_stack(&mut value_buf, format_args!("{cur} px"));
            draw_stepper_row(
                app,
                frame,
                meta,
                StepperSpec {
                    value,
                    at_min: cur == 0,
                    at_max: cur >= 32,
                    dec: Hit::TermPadding(false),
                    inc: Hit::TermPadding(true),
                },
            );
        }
        SettingKey::Scrollback => {
            let lines = app.config.terminal_scrollback.unwrap_or(10_000);
            let mut value_buf = [0u8; 24];
            let value = format_value_stack(&mut value_buf, format_args!("{lines}"));
            draw_stepper_row(
                app,
                frame,
                meta,
                StepperSpec {
                    value,
                    at_min: lines <= 1_000,
                    at_max: lines >= 100_000,
                    dec: Hit::Scrollback(false),
                    inc: Hit::Scrollback(true),
                },
            );
        }
        SettingKey::Contrast => {
            let contrast = app.config.terminal_minimum_contrast.unwrap_or(3.0);
            let mut value_buf = [0u8; 24];
            let value = format_value_stack(&mut value_buf, format_args!("{contrast:.1}"));
            draw_stepper_row(
                app,
                frame,
                meta,
                StepperSpec {
                    value,
                    at_min: contrast <= 0.0,
                    at_max: contrast >= 7.0,
                    dec: Hit::Contrast(false),
                    inc: Hit::Contrast(true),
                },
            );
        }
        SettingKey::BoldBright => draw_switch_row(
            app,
            frame,
            meta,
            app.config.terminal_bold_is_bright == Some(true),
            Hit::BoldBright,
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
                meta,
                app.config
                    .terminal_right_click
                    .unwrap_or(TerminalRightClick::Menu),
                &choices,
                Hit::RightClick,
            );
        }
        SettingKey::CopyOnSelect => draw_switch_row(
            app,
            frame,
            meta,
            app.config.terminal_copy_on_select == Some(true),
            Hit::CopyOnSelect,
        ),
        SettingKey::ClickToMoveCursor => draw_switch_row(
            app,
            frame,
            meta,
            app.prefs_state.prefs.click_to_move_cursor,
            Hit::ClickToMoveCursor,
        ),
        SettingKey::ShiftEnterNewline => draw_switch_row(
            app,
            frame,
            meta,
            app.prefs_state.prefs.shift_enter_newline,
            Hit::ShiftEnterNewline,
        ),
        SettingKey::WheelZoom => draw_switch_row(
            app,
            frame,
            meta,
            app.config.wheel_zoom != Some(false),
            Hit::WheelZoom,
        ),
        SettingKey::ShellIntegration => draw_switch_row(
            app,
            frame,
            meta,
            app.config.terminal_shell_integration != Some(false),
            Hit::ShellIntegration,
        ),
        SettingKey::Prompt => draw_switch_row(
            app,
            frame,
            meta,
            app.config.terminal_prompt != Some(false),
            Hit::Prompt,
        ),
        SettingKey::RestoreSession => draw_switch_row(
            app,
            frame,
            meta,
            app.config.terminal_restore_session != Some(false),
            Hit::RestoreSession,
        ),
        SettingKey::RestoreOutput => draw_switch_row(
            app,
            frame,
            meta,
            app.config.terminal_restore_output != Some(false),
            Hit::RestoreOutput,
        ),
        SettingKey::ConfirmClose => draw_switch_row(
            app,
            frame,
            meta,
            app.config.terminal_confirm_close != Some(false),
            Hit::ConfirmClose,
        ),
        SettingKey::CloseOnCleanExit => draw_switch_row(
            app,
            frame,
            meta,
            app.prefs_state.prefs.close_on_clean_exit,
            Hit::CloseOnCleanExit,
        ),
        SettingKey::QuickTerminalWidth => {
            let cur = app.prefs_state.prefs.quick_terminal_width;
            let mut value_buf = [0u8; 24];
            let value = format_value_stack(&mut value_buf, format_args!("{cur}%"));
            draw_stepper_row(
                app,
                frame,
                meta,
                StepperSpec {
                    value,
                    at_min: cur <= 30,
                    at_max: cur >= 100,
                    dec: Hit::QuickTerminalWidth(false),
                    inc: Hit::QuickTerminalWidth(true),
                },
            );
        }
        SettingKey::QuickTerminalHeight => {
            let cur = app.prefs_state.prefs.quick_terminal_height;
            let mut value_buf = [0u8; 24];
            let value = format_value_stack(&mut value_buf, format_args!("{cur}%"));
            draw_stepper_row(
                app,
                frame,
                meta,
                StepperSpec {
                    value,
                    at_min: cur <= 30,
                    at_max: cur >= 80,
                    dec: Hit::QuickTerminalHeight(false),
                    inc: Hit::QuickTerminalHeight(true),
                },
            );
        }
        SettingKey::QuickTerminalAnimate => draw_switch_row(
            app,
            frame,
            meta,
            app.prefs_state.prefs.quick_terminal_animate,
            Hit::QuickTerminalAnimate,
        ),
        SettingKey::QuickTerminalHideOnBlur => draw_switch_row(
            app,
            frame,
            meta,
            app.prefs_state.prefs.quick_terminal_hide_on_blur,
            Hit::QuickTerminalHideOnBlur,
        ),
        SettingKey::LocalKeepAlive => {
            integration::draw_local_keep_alive_row(app, frame, row, label, clip);
        }
        SettingKey::TerminalBackend => draw_switch_row(
            app,
            frame,
            meta,
            app.transport_state.hc_runtime.config.backend == TerminalBackend::HerdrCore,
            Hit::TerminalBackend,
        ),
        SettingKey::HcPath => draw_hc_path_row(app, frame, row, clip),
        SettingKey::InlineAgentEnabled => draw_switch_row(
            app,
            frame,
            meta,
            app.prefs_state.prefs.inline_agent_enabled,
            Hit::InlineAgentEnabled,
        ),
        SettingKey::RemoteMdRender => draw_switch_row(
            app,
            frame,
            meta,
            app.prefs_state.prefs.remote_md_render,
            Hit::RemoteMdRender,
        ),
        SettingKey::RemoteIpcPolicy => {
            integration::draw_remote_ipc_policy_row(app, frame, row, label, clip);
        }
        SettingKey::DefaultAgent => draw_default_agent_row(app, frame, row, clip),
        SettingKey::InlineAgentExtraArgs => draw_agent_extra_args_row(app, frame, row, clip),
        SettingKey::InlineAgentContinue => draw_switch_row(
            app,
            frame,
            meta,
            app.prefs_state.prefs.inline_agent_continue,
            Hit::InlineAgentContinue,
        ),
        SettingKey::InlineAgentAttachErrorContext => draw_switch_row(
            app,
            frame,
            meta,
            app.prefs_state.prefs.inline_agent_attach_error_context,
            Hit::InlineAgentAttachErrorContext,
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
        y = draw_setting_group(
            app,
            frame,
            GroupLayout::new(clip, x, w, y),
            section.title.get(),
            section.items,
        );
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
        y = draw_setting_group(
            app,
            frame,
            GroupLayout::new(clip, x, w, y),
            section.title.get(),
            section.items,
        );
        if section.items == [SettingKey::ThemeMode] {
            y += SETTINGS_GROUP_GAP;
            y = draw_theme_section(
                app,
                frame,
                GroupLayout::new(clip, x, w, y),
                tr("深色主题", "Dark Themes"),
                true,
            );
            y += SETTINGS_GROUP_GAP;
            y = draw_theme_section(
                app,
                frame,
                GroupLayout::new(clip, x, w, y),
                tr("浅色主题", "Light Themes"),
                false,
            );
        }
    }
    y
}


mod about;
mod agent;
mod integration;
mod shortcuts;
mod widgets;

#[cfg(test)]
pub(crate) use about::quantize_about_logo_frame;
use about::draw_about_page;
use agent::{draw_agent_extra_args_row, draw_agent_page, draw_default_agent_row};
use integration::{
    draw_default_shell_row, draw_hc_path_row, draw_integration_page, draw_start_folder_row,
};
use shortcuts::{draw_shortcut_search_group, draw_shortcuts_page};
use widgets::{
    ActionRowTail, TextInputRow, draw_action_row_tail, draw_font_row, draw_popup_row,
    draw_search_results, draw_segment_track, draw_segmented_row, draw_separator, draw_stepper_row,
    draw_switch_control, draw_switch_row, draw_text_input_row, draw_theme_section,
};

#[cfg(test)]
mod tests {
    use super::quantize_about_logo_frame;
    use crate::app::settings::{
        ABOUT_LOGO_CYCLE_MS, ABOUT_LOGO_INTRO_MS, ALL_SETTINGS, Hit, is_keyboard_navigable,
        is_keyboard_result_hit, setting_key_for_hit,
    };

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

    #[test]
    fn row_hover_hits_map_to_settings_but_stay_out_of_keyboard_navigation() {
        for key in ALL_SETTINGS {
            let hit = Hit::Row(key);
            assert_eq!(setting_key_for_hit(hit), Some(key));
            assert!(!is_keyboard_navigable(hit));
            assert!(!is_keyboard_result_hit(hit));
        }
        // 多控件行（分段）也有描述，行级命中可映射回说明所属设置项。
        let local_keep_alive = Hit::Row(crate::app::settings::SettingKey::LocalKeepAlive);
        assert!(super::setting_desc(crate::app::settings::SettingKey::LocalKeepAlive).is_some());
        assert_eq!(
            setting_key_for_hit(local_keep_alive),
            Some(crate::app::settings::SettingKey::LocalKeepAlive)
        );
    }

    #[test]
    fn row_hover_hit_has_no_click_side_effect() {
        use crate::app::hc::HcConfig;
        use crate::app::settings::{HitEffect, SettingsUi, TincPrefs, apply_hit};
        use crate::app::settings::SettingKey;

        let mut ui = SettingsUi::default();
        let mut cfg = winc_config::Config::default();
        let mut hc = HcConfig::default();
        let mut prefs = TincPrefs::default();
        let themes = crate::theme::Themes::built_in();
        assert_eq!(
            apply_hit(
                &mut ui,
                Hit::Row(SettingKey::LocalKeepAlive),
                &mut cfg,
                &mut hc,
                &mut prefs,
                &themes,
            ),
            HitEffect::None
        );
    }

    #[test]
    fn stepper_values_format_on_stack_without_allocating() {
        let mut buf = [0u8; 24];
        assert_eq!(
            super::format_value_stack(&mut buf, format_args!("{}%", 100u16)),
            "100%"
        );
        let mut buf = [0u8; 24];
        assert_eq!(
            super::format_value_stack(&mut buf, format_args!("{:.1}", 3.0f32)),
            "3.0"
        );
        let mut buf = [0u8; 24];
        assert_eq!(
            super::format_value_stack(&mut buf, format_args!("{} px", 32u16)),
            "32 px"
        );
        let mut buf = [0u8; 24];
        assert_eq!(
            super::format_value_stack(&mut buf, format_args!("{}", 100_000u32)),
            "100000"
        );
    }
}
