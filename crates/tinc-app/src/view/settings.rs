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
    ALL_SETTINGS, DEFAULT_FONT_WEIGHT, Hit, Page, SettingControl, SettingKey, SettingsTextField,
    ZOOM_STEPS, is_changed,
};
use crate::app::terminal::command_words;
use crate::app::terminal::cursor::DEFAULT_TERMINAL_CURSOR_STYLE;
use crate::app::settings::prefs::LocalKeepAlive;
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

/// 计算主窗口中设置浮层卡片的矩形（独立设置窗口请直接使用窗口全区域）。
pub(crate) fn overlay_card_rect(app: &App) -> Rect {
    let (win_w, win_h) = app.window_host.window_geometry.window_size;
    let card_w = SETTINGS_W.min((win_w - SETTINGS_MARGIN * 2.0).max(500.0));
    let card_h = SETTINGS_H.min((win_h - SETTINGS_MARGIN * 2.0).max(360.0));
    Rect::new(
        ((win_w - card_w) / 2.0).round(),
        ((win_h - card_h) / 2.0).round(),
        card_w,
        card_h,
    )
}

/// 设置浮层卡片含阴影外扩的完整绘制矩形（局部 damage 与背景恢复共用）。
pub(crate) fn overlay_card_shadow_rect(app: &App) -> Rect {
    let halo = crate::view::CARD_SHADOW;
    overlay_card_rect(app).inset(-halo, -halo)
}

/// 设置界面主框架几何（卡片 / 左侧导航 / 右侧内容列），供整页绘制、滚动裁切与动画可见性共用。
#[derive(Clone, Copy)]
struct SettingsFrameGeom {
    standalone: bool,
    full: Rect,
    card: Rect,
    nav: Rect,
    right: Rect,
}

impl SettingsFrameGeom {
    /// 正文滚动视口与裁剪矩形：标题栏下方区域（独立窗口与浮层一致，对齐 Winc 设置页）。
    fn body(&self) -> Rect {
        Rect::new(
            self.right.x,
            self.right.y + SETTINGS_HEADER,
            self.right.w,
            (self.right.h - SETTINGS_HEADER).max(0.0),
        )
    }

    /// 正文内容列 `(x, w)`（独立窗口在宽屏下居中限制阅读宽度）。
    fn content_x_w(&self, body: Rect) -> (f32, f32) {
        let avail_w = (body.w - SETTINGS_PAD * 2.0).max(200.0);
        if self.standalone {
            let w = avail_w.min(STANDALONE_CONTENT_MAX_W);
            (body.x + ((body.w - w) / 2.0).round(), w)
        } else {
            (body.x + SETTINGS_PAD, avail_w)
        }
    }
}

fn settings_frame_geom(app: &App) -> SettingsFrameGeom {
    let (win_w, win_h) = app.window_host.window_geometry.window_size;
    let standalone = app.window_host.flags.is_settings_window;
    let full = Rect::new(0.0, 0.0, win_w, win_h);
    let card = if standalone {
        full
    } else {
        overlay_card_rect(app)
    };
    let nav_w = SETTINGS_NAV_W.min(card.w * 0.30);
    let nav = Rect::new(card.x, card.y, nav_w, card.h);
    let right = Rect::new(
        nav.right(),
        card.y,
        (card.right() - nav.right()).max(0.0),
        card.h,
    );
    SettingsFrameGeom {
        standalone,
        full,
        card,
        nav,
        right,
    }
}

/// 设置正文滚动时仅需刷新的单矩形光栅范围：
/// 主窗口浮层为卡片+阴影外扩；独立设置窗口为右侧正文/标题栏整列（排除左侧导航与搜索）。
pub(crate) fn settings_scroll_raster_rect(app: &App) -> Option<Rect> {
    if !app.settings.open {
        return None;
    }
    let geom = settings_frame_geom(app);
    let rect = if geom.standalone {
        geom.right
    } else {
        overlay_card_shadow_rect(app).intersect(geom.full)
    };
    (rect.w > 0.0 && rect.h > 0.0).then_some(rect)
}

/// 设置正文滚动时的可见纵向范围（与绘制正文裁剪区同步，供键盘焦点/翻页滚动复用）。
pub(crate) fn settings_body_y_bounds(app: &App) -> (f32, f32) {
    let body = settings_frame_geom(app).body();
    (body.y, body.bottom())
}

/// 「关于」页 Logo 当前落在正文视口内时的局部脏区矩形（含抗锯齿外扩；滚出视口时返回 `None`）。
pub(crate) fn about_logo_rect(app: &App) -> Option<Rect> {
    if !app.settings.open || app.settings.page != Page::About || app.settings.searching() {
        return None;
    }
    let geom = settings_frame_geom(app);
    let body = geom.body();
    let (x, w) = geom.content_x_w(body);
    let logo_x = (x + (w - SETTINGS_LOGO) / 2.0).round();
    let logo_y = body.y - app.settings.scroll + 12.0;
    let logo = Rect::new(logo_x, logo_y, SETTINGS_LOGO, SETTINGS_LOGO)
        .inset(-2.0, -2.0)
        .intersect(body);
    (logo.w > 0.0 && logo.h > 0.0).then_some(logo)
}

/// 设置行/卡片是否与本帧裁剪区有交集（用于长列表视口裁剪，跳过屏外行布局与绘制）。
pub(super) fn rect_visible_in(rect: Rect, clip: Rect) -> bool {
    let visible = rect.intersect(clip);
    visible.w > 0.0 && visible.h > 0.0
}

/// 设置页布局几何签名（页面/搜索/滚动/窗口/主题/字号/语言）；布局变化时行级视觉差分回退整帧。
pub(crate) fn settings_layout_geom(app: &App) -> u64 {
    use crate::app::visual_diff::VisualHasher;
    let geom = settings_frame_geom(app);
    let mut h = VisualHasher::new(0x5345_5454_494e_4753);
    h.str(app.settings.page.key())
        .bool(app.settings.searching())
        .str(app.settings.search.text())
        .f32(app.settings.scroll)
        .f32(geom.full.w)
        .f32(geom.full.h)
        .rect(geom.card)
        .bool(geom.standalone)
        .f32(app.theme_state.fonts.ui)
        .f32(app.theme_state.fonts.ui_small)
        .u64(std::sync::Arc::as_ptr(&app.theme_state.palette) as usize as u64)
        .bool(crate::i18n::is_en());
    h.finish()
}

/// 设置行级视觉差分只覆盖完全由通用 `SettingKey` 行构成的页面；其他含动态自定义行的页面回退整帧。
pub(crate) fn settings_visual_diff_supported(app: &App) -> bool {
    !app.settings.searching()
        && matches!(
            app.settings.page,
            Page::Terminal | Page::Interaction
        )
}

/// 单个设置行的视觉状态哈希（供设置页行级视觉差分复用；零堆分配）。
pub(crate) fn settings_row_state_hash(app: &App, key: SettingKey) -> u64 {
    use crate::app::visual_diff::VisualHasher;
    use crate::app::settings::prefs::LocalKeepAlive;
    let config = &app.config;
    let prefs = &app.prefs_state.prefs;
    let spec = key.spec();
    let mut h = VisualHasher::new(0x5345_5454_524f_5700);
    h.u32(key as u32)
        .str(spec.title)
        .bool(crate::app::settings::is_changed(config, prefs, key))
        .bool(crate::app::settings::is_setting_enabled(key, config, prefs))
        .u8(key.control() as u8);
    if let Some(desc) = setting_desc_for(app, key) {
        h.u8(1).str(desc.as_ref());
    } else {
        h.u8(0);
    }
    match key.control() {
        SettingControl::Switch => {
            h.bool(key.switch_on(config, prefs));
        }
        SettingControl::Segmented => {
            let idx: u8 = match key {
                SettingKey::ThemeMode => match config.theme.unwrap_or(ThemeChoice::Auto) {
                    ThemeChoice::Auto => 0,
                    ThemeChoice::Light => 1,
                    ThemeChoice::Dark => 2,
                },
                SettingKey::CursorStyle => match config
                    .terminal_cursor_style
                    .unwrap_or(DEFAULT_TERMINAL_CURSOR_STYLE)
                {
                    CursorStyle::Block => 0,
                    CursorStyle::Line => 1,
                    CursorStyle::Underline => 2,
                },
                SettingKey::Osc52Write => prefs.osc52_write as u8,
                SettingKey::InlineAgentPermissionMode => prefs.inline_agent_permission as u8,
                SettingKey::SessionHistory => u8::from(prefs.session_history),
                SettingKey::AgentNotify => prefs.agent_notify as u8,
                SettingKey::AgentAutoDetect => prefs.agent_auto_detect as u8,
                SettingKey::WindowVibrancy => prefs.window_vibrancy as u8,
                SettingKey::RightClick => match config.terminal_right_click.unwrap_or(TerminalRightClick::Menu) {
                    TerminalRightClick::Menu => 0,
                    TerminalRightClick::CopyOrPaste => 1,
                },
                SettingKey::LocalKeepAlive => match prefs.local_keep_alive {
                    LocalKeepAlive::Off => 0,
                    LocalKeepAlive::BusyOnly => 1,
                    LocalKeepAlive::All => 2,
                },
                _ => 0,
            };
            h.u8(idx);
        }
        SettingControl::Choice => {
            let label = crate::app::settings::setting_choice_label(key, config, prefs);
            h.str(label.as_ref());
        }
        SettingControl::Stepper => match key {
            SettingKey::Zoom => {
                h.u64(u64::from(config.ui_zoom.unwrap_or(100)));
            }
            SettingKey::WindowOpacity => {
                h.u64(u64::from(prefs.window_opacity));
            }
            SettingKey::UiSize => {
                h.f32(config.ui_size.unwrap_or(UI_FONT));
            }
            SettingKey::UiFontWeight => {
                h.u64(u64::from(config.ui_font_weight.unwrap_or(DEFAULT_FONT_WEIGHT)));
            }
            SettingKey::TermSize => {
                h.f32(config.terminal_size.unwrap_or(CODE_FONT));
            }
            SettingKey::TermFontWeight => {
                h.u64(u64::from(config.terminal_font_weight.unwrap_or(DEFAULT_FONT_WEIGHT)));
            }
            SettingKey::TermLineHeight => {
                h.u64(u64::from(prefs.terminal_line_height));
            }
            SettingKey::TermPadding => {
                h.u64(u64::from(prefs.terminal_padding));
            }
            SettingKey::Scrollback => {
                h.u64(u64::from(config.terminal_scrollback.unwrap_or(10_000)));
            }
            SettingKey::Contrast => {
                h.f32(config.terminal_minimum_contrast.unwrap_or(3.0));
            }
            SettingKey::QuickTerminalWidth => {
                h.u64(u64::from(prefs.quick_terminal_width));
            }
            SettingKey::QuickTerminalHeight => {
                h.u64(u64::from(prefs.quick_terminal_height));
            }
            _ => {}
        },
        SettingControl::Font => {
            let font = match key {
                SettingKey::UiFont => config.ui_font.as_deref(),
                SettingKey::TermFont => config.terminal_font.as_deref(),
                _ => None,
            };
            if let Some(font) = font {
                h.u8(1).str(font);
            } else {
                h.u8(0);
            }
        }
        SettingControl::Command => match key {
            SettingKey::DefaultShell => {
                if let Some(shell) = config.terminal_shell.as_deref() {
                    h.u8(1).str(shell);
                } else {
                    h.u8(0);
                }
                // 展示文案依赖按需探测的本地 Shell 列表，探测结果变化同样视为行状态变化。
                h.u64(app.runtime_caches.probes.shells.len() as u64);
                for shell in &app.runtime_caches.probes.shells {
                    h.str(&shell.name).str(&shell.program);
                }
            }
            SettingKey::StartFolder => {
                if let Some(folder) = config.terminal_start_folder.as_deref() {
                    h.u8(1).str(folder);
                } else {
                    h.u8(0);
                }
            }
            SettingKey::InlineAgentExtraArgs => {
                h.str(app.settings.agent_extra_args.text());
            }
            SettingKey::TerminalFontFeatures => {
                h.str(app.settings.terminal_font_features.text());
            }
            _ => {}
        },
    }
    h.finish()
}

/// 绘制设置界面（支持独立全窗口模式与弹窗卡片模式）并更新命中列表与最大滚动量。
pub(super) fn draw(app: &mut App, frame: &mut Frame<'_>, draw_scrim: bool) {
    let partial = app.is_partial_frame();
    // 局部帧保留上一帧 settings.hits，绘制期间的命中写入临时丢弃缓冲（与主窗口 header_hits_discard 同模式）。
    let saved_hits = if partial {
        let mut scratch = std::mem::take(&mut app.runtime_caches.render_cache.scratch.settings_hits_discard);
        scratch.clear();
        Some(std::mem::replace(&mut app.settings.hits, scratch))
    } else {
        app.settings.hits.clear();
        None
    };
    if !partial {
        app.runtime_caches.render_cache.settings_row_rects.clear();
        app.runtime_caches.render_cache.settings_row_layout_geom = Some(settings_layout_geom(app));
    }
    let geom = settings_frame_geom(app);
    let palette = std::sync::Arc::clone(&app.theme_state.palette);
    let p = &*palette;
    let SettingsFrameGeom {
        standalone,
        full,
        card,
        nav,
        right,
    } = geom;
    if !standalone && draw_scrim {
        frame.rect(full, p.scrim_strong);
    }

    if standalone {
        // Winc 设置窗口样式：右侧整栏铺 `editor_bg`，左侧分类栏保留半透明毛玻璃底色，
        // 两栏以 1px 细分隔线相接（不绘制圆角主列表或外边距）。
        let right_bg = app.pane_surface_bg(p.editor_bg);
        let nav_bg = if app.per_pixel_transparent() {
            app.chrome_frame_bg()
        } else {
            p.group_bg
        };
        if (!partial || frame.damaged(right))
            && (app.renderer_is_transparent() || right_bg != p.editor_bg)
        {
            frame.surface(right, right_bg);
        }
        if !partial || frame.damaged(nav) {
            frame.surface(nav, nav_bg);
        }
        let separator = Rect::new(nav.right() - 1.0, nav.y, 1.0, nav.h);
        if !partial || frame.damaged(separator) {
            frame.rect(separator, p.separator);
        }
    } else {
        let halo = crate::view::CARD_SHADOW;
        if !partial || frame.damaged(card.inset(-halo, -halo)) {
            draw_card_surface(frame, p, card, RADIUS_CARD, p.editor_bg);
        }
        if !partial || frame.damaged(nav) {
            let r = RADIUS_CARD;
            frame.rect_clipped(nav, [r, 0.0, 0.0, r], p.group_bg, card);
        }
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
    if has_left_win_controls
        && (!partial || frame.damaged(Rect::new(nav.x, nav.y, nav.w, SETTINGS_HEADER)))
    {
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
        (nav.w - search_inset * 2.0).max(0.0),
        SETTINGS_CONTROL_H,
    );
    if !partial || frame.damaged(search.inset(-3.0, -3.0)) {
        let search_caret = draw_search(app, frame, search);
        if search_caret.is_some() {
            app.ime.cursor = search_caret;
        }
        app.settings.hits.push((search, Hit::Search));
    }

    // 左侧分类导航。
    let searching = app.settings.searching();
    let mut ny = search.bottom() + 12.0;
    for &page in Page::ALL {
        let row = Rect::new(nav.x + 10.0, ny, (nav.w - 20.0).max(0.0), SETTINGS_NAV_ROW);
        if !partial || frame.damaged(row) {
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
        }
        ny += SETTINGS_NAV_ROW + SETTINGS_NAV_GAP;
    }

    // 右侧标题栏：「设置 › 分类名」；独立窗口在 macOS 使用 52px 顶栏高度以与红绿灯垂直居中对齐，无内置关闭按钮，滚动后显露 1px 底线。
    let header_h = SETTINGS_HEADER;
    let header = Rect::new(right.x, right.y, right.w, header_h);
    if !partial || frame.damaged(header) {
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
                        draw_window_control_button(
                            frame,
                            p,
                            rect,
                            header,
                            ctrl,
                            hovered,
                            is_maximized,
                        );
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
            draw_button(
                frame,
                p,
                close,
                card,
                app.settings.hover == Some(Hit::Close),
                false,
            );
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
    }

    // 右侧正文区（标题栏下方；独立窗口在宽屏下居中限制内容最大宽度）。
    let body = geom.body();
    let (x, w) = geom.content_x_w(body);
    let start_y = body.y - app.settings.scroll;

    let body_damaged = !partial || frame.damaged(body);
    let content_h = if body_damaged {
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
        let content_h = (end_y + app.settings.scroll) - body.y + SETTINGS_BOTTOM;
        app.settings.max_scroll = (content_h - body.h).max(0.0);
        if app.settings.scroll > app.settings.max_scroll {
            app.settings.scroll = app.settings.max_scroll;
        }
        content_h
    } else {
        // 局部帧未命中正文区：沿用上一帧滚动范围，不执行整页布局/绘制。
        app.settings.max_scroll + body.h
    };

    // 右侧滚动条（对齐 Winc：平时宽 SCROLLBAR_THUMB，悬停/按住拖动时平滑加粗至 SCROLLBAR_THUMB_ACTIVE）。
    let sb_w = winc_theme::SCROLLBAR_THUMB;
    let sb_track = Rect::new(
        body.right() - sb_w - winc_theme::SCROLLBAR_INSET,
        body.y,
        sb_w,
        body.h,
    );
    if !partial || frame.damaged(sb_track.inset(-4.0, 0.0)) {
        draw_thin_scrollbar(
            app,
            frame,
            content_h,
            24.0,
            ScrollbarSpec {
                target: crate::app::geometry::ScrollbarTarget::Settings,
                track: sb_track,
                hit_right: body.right(),
                scroll: app.settings.scroll,
                max_scroll: app.settings.max_scroll,
                clip: card,
            },
        );
    }

    // 设置页键盘焦点的可见指示环；焦点位于文本输入框时由输入框自身描边承担。
    let keyboard_focus_active = app.settings.keyboard_hit.is_some()
        && !matches!(app.focus, Focus::SettingsField(_) | Focus::ShortcutRecord);
    if keyboard_focus_active
        && let Some(focused) = app.settings.keyboard_hit
        && let Some(&(rect, _)) = app.settings.hits.iter().find(|(_, hit)| *hit == focused)
        && (!partial || frame.damaged(rect.inset(-4.0, -4.0)))
    {
        let ring = Stroke::rounded_rect(rect.inset(-1.5, -1.5), RADIUS_ROW + 1.5);
        frame.stroke(&ring, 2.0, p.accent, card);
    }

    // 卡片本体与（浮层模式下的）遮罩兜底命中。
    if !partial {
        app.settings.hits.push((card, Hit::Card));
        if !standalone {
            app.settings.hits.push((full, Hit::Backdrop));
        }
    }
    if let Some(old_hits) = saved_hits {
        let scratch = std::mem::replace(&mut app.settings.hits, old_hits);
        app.runtime_caches.render_cache.scratch.settings_hits_discard = scratch;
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
    if rect_visible_in(rect, clip) && (!app.is_partial_frame() || frame.damaged(rect)) {
        ui_text_small(frame, app, rect.x, rect, title, app.theme_state.palette.text_dim, clip);
    }
    rect.bottom()
}

/// 返回设置项名称下方的说明文字（来自 `SettingKey::spec()`），无说明时返回 `None`。
fn setting_desc(key: SettingKey) -> Option<&'static str> {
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
        SettingKey::LocalKeepAlive => match app.prefs_state.prefs.local_keep_alive {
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
        SettingKey::AgentAutoDetect => {
            use crate::app::settings::AgentAutoDetectMode;
            match app.prefs_state.prefs.agent_auto_detect {
                AgentAutoDetectMode::Off => Some(Cow::Borrowed(tr(
                    "不自动发现未知 Agent",
                    "Disable auto-discovery",
                ))),
                AgentAutoDetectMode::Osc7501 => Some(Cow::Borrowed(tr(
                    "仅检测上报 OSC 7501 的未知 Agent",
                    "Detect unknown Agents emitting OSC 7501",
                ))),
                AgentAutoDetectMode::AcpProxy => Some(Cow::Borrowed(tr(
                    "额外探测支持 ACP 协议的未知 Agent",
                    "Also probe unknown CLIs for ACP support",
                ))),
            }
        }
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
    let enabled = setting_enabled(app, meta.key);
    let reset_hit = meta
        .key
        .filter(|&k| enabled && is_changed(&app.config, &app.prefs_state.prefs, k))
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

/// 判断设置项在当前配置与偏好状态下是否可交互（不可用时统一置灰且不登记命中）。
pub(super) fn setting_enabled(app: &App, key: Option<SettingKey>) -> bool {
    key.is_none_or(|k| {
        crate::app::settings::is_setting_enabled(k, &app.config, &app.prefs_state.prefs)
    })
}

/// 绘制一组设置项：组标题 + 圆角卡片 + 行间分隔线。
fn draw_setting_group(
    app: &mut App,
    frame: &mut Frame<'_>,
    layout: GroupLayout,
    title: &str,
    keys: &[SettingKey],
) -> f32 {
    if keys.is_empty() {
        return layout.y;
    }
    let palette = std::sync::Arc::clone(&app.theme_state.palette);
    let p = &*palette;
    let GroupLayout { x, mut y, w, clip } = layout;
    y = draw_heading(app, frame, x, y, w, title, clip);
    let partial = app.is_partial_frame();
    let total_h: f32 = keys.iter().map(|&k| setting_row_height(k)).sum();
    let group = Rect::new(x, y, w, total_h);
    if rect_visible_in(group, clip) && (!partial || frame.damaged(group)) {
        frame.rect_clipped(group, RADIUS_CARD, p.group_bg, clip);
    }
    let mut ry = y;
    for (i, &key) in keys.iter().enumerate() {
        let h = setting_row_height(key);
        let row = Rect::new(x, ry, w, h);
        if rect_visible_in(row, clip)
            && (!partial || frame.damaged(row.inset(-1.0, -1.0)))
        {
            if i > 0 {
                draw_separator(frame, p, x, row.y, w, clip);
            }
            draw_setting_row(app, frame, row, key, clip);
        }
        ry += h;
    }
    group.bottom()
}

/// 按设置项控件种类分发行绘制（对齐 Winc `SettingControl` 分发）。
fn draw_setting_row(
    app: &mut App,
    frame: &mut Frame<'_>,
    row: Rect,
    key: SettingKey,
    clip: Rect,
) {
    let visible = row.intersect(clip);
    if visible.w <= 0.0 || visible.h <= 0.0 {
        return;
    }
    if app.is_partial_frame() && !frame.damaged(row.inset(-1.0, -1.0)) {
        return;
    }
    if !app.is_partial_frame() {
        app.runtime_caches.render_cache.settings_row_rects.push((key, visible));
    }
    let label = key.spec().title;
    let meta = RowMeta::new(row, clip, label, Some(key));
    match key.control() {
        SettingControl::Choice => draw_choice_setting_row(app, frame, meta, key),
        SettingControl::Font => draw_font_setting_row(app, frame, meta, key),
        SettingControl::Command => draw_command_setting_row(app, frame, row, clip, key),
        SettingControl::Segmented => draw_segmented_setting_row(app, frame, meta, key),
        SettingControl::Stepper => draw_stepper_setting_row(app, frame, meta, key),
        SettingControl::Switch => draw_switch_setting_row(app, frame, meta, key),
    }
}

/// 绘制弹出菜单选择行（当前值 + 上下箭头）。
fn draw_choice_setting_row(
    app: &mut App,
    frame: &mut Frame<'_>,
    meta: RowMeta<'_>,
    key: SettingKey,
) {
    let current =
        crate::app::settings::setting_choice_label(key, &app.config, &app.prefs_state.prefs);
    draw_popup_row(app, frame, meta, &current, "", Hit::SettingMenu(key));
}

/// 绘制字体选择行（界面/终端字体菜单）。
fn draw_font_setting_row(
    app: &mut App,
    frame: &mut Frame<'_>,
    meta: RowMeta<'_>,
    key: SettingKey,
) {
    let (configured, hit) = match key {
        SettingKey::UiFont => (app.config.ui_font.clone(), Hit::UiFontMenu),
        SettingKey::TermFont => (app.config.terminal_font.clone(), Hit::TermFontMenu),
        _ => unreachable!("non-font setting routed to font row"),
    };
    draw_font_row(app, frame, meta, configured.as_deref(), hit);
}

/// 绘制命令类行：单行文本输入框，或默认 Shell / 启动目录菜单。
fn draw_command_setting_row(
    app: &mut App,
    frame: &mut Frame<'_>,
    row: Rect,
    clip: Rect,
    key: SettingKey,
) {
    if key.is_text_field() {
        if key == SettingKey::TerminalFontFeatures {
            draw_terminal_font_features_row(app, frame, row, clip);
        } else {
            draw_agent_extra_args_row(app, frame, row, clip);
        }
        return;
    }
    match key {
        SettingKey::DefaultShell => draw_default_shell_row(app, frame, row, clip),
        SettingKey::StartFolder => draw_start_folder_row(app, frame, row, clip),
        _ => unreachable!("unsupported command setting"),
    }
}

/// 绘制「终端字体特性」单行输入框（位于独立设置窗口/浮层的 `SettingsUi` 内）。
fn draw_terminal_font_features_row(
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
            field: SettingsTextField::TerminalFontFeatures,
            label: SettingKey::TerminalFontFeatures.spec().title,
            key: Some(SettingKey::TerminalFontFeatures),
            placeholder: tr("例如 ss01, -calt, cv01=2", "e.g. ss01, -calt, cv01=2"),
            max_w: 240.0,
            width_ratio: 0.48,
            min_w: 120.0,
        },
    );
}

/// 绘制内联分段选择行（含本地后台保活的带说明三档行）。
fn draw_segmented_setting_row(
    app: &mut App,
    frame: &mut Frame<'_>,
    meta: RowMeta<'_>,
    key: SettingKey,
) {
    match key {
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
                app.config
                    .terminal_cursor_style
                    .unwrap_or(DEFAULT_TERMINAL_CURSOR_STYLE),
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
        SettingKey::AgentAutoDetect => {
            use crate::app::settings::AgentAutoDetectMode;
            let choices = [
                (AgentAutoDetectMode::Off, tr("关闭", "Off")),
                (AgentAutoDetectMode::Osc7501, "OSC 7501"),
                (AgentAutoDetectMode::AcpProxy, tr("可 ACP 代理", "ACP Proxy")),
            ];
            draw_segmented_row(
                app,
                frame,
                meta,
                app.prefs_state.prefs.agent_auto_detect,
                &choices,
                Hit::AgentAutoDetect,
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
        SettingKey::LocalKeepAlive => {
            let label = key.spec().title;
            integration::draw_local_keep_alive_row(app, frame, meta.row, label, meta.clip);
        }
        _ => unreachable!("non-segmented setting routed to segmented row"),
    }
}

/// 绘制加减数值步进行。
fn draw_stepper_setting_row(
    app: &mut App,
    frame: &mut Frame<'_>,
    meta: RowMeta<'_>,
    key: SettingKey,
) {
    let weight_min = *Config::FONT_WEIGHT_RANGE.start() as u16;
    let weight_max = *Config::FONT_WEIGHT_RANGE.end() as u16;
    let mut value_buf = [0u8; 24];
    let (value, at_min, at_max, dec, inc) = match key {
        SettingKey::Zoom => {
            let cur = app.config.ui_zoom.unwrap_or(100);
            (
                format_value_stack(&mut value_buf, format_args!("{cur}%")),
                cur <= ZOOM_STEPS[0],
                cur >= *ZOOM_STEPS.last().unwrap_or(&200),
                Hit::Zoom(false),
                Hit::Zoom(true),
            )
        }
        SettingKey::WindowOpacity => {
            let cur = app.prefs_state.prefs.window_opacity;
            (
                format_value_stack(&mut value_buf, format_args!("{cur}%")),
                cur <= 40,
                cur >= 100,
                Hit::WindowOpacity(false),
                Hit::WindowOpacity(true),
            )
        }
        SettingKey::UiSize => {
            let size = app.config.ui_size.unwrap_or(UI_FONT);
            let range = Config::UI_SIZE_RANGE;
            (
                format_value_stack(&mut value_buf, format_args!("{size:.0}")),
                size <= *range.start(),
                size >= *range.end(),
                Hit::UiSize(false),
                Hit::UiSize(true),
            )
        }
        SettingKey::UiFontWeight => {
            let weight = SettingKey::UiFontWeight
                .font_weight(&app.config)
                .unwrap_or(DEFAULT_FONT_WEIGHT);
            (
                format_value_stack(&mut value_buf, format_args!("{weight}")),
                weight <= weight_min,
                weight >= weight_max,
                Hit::UiFontWeight(false),
                Hit::UiFontWeight(true),
            )
        }
        SettingKey::TermSize => {
            let size = app.config.terminal_size.unwrap_or(CODE_FONT);
            (
                format_value_stack(&mut value_buf, format_args!("{size:.0}")),
                size <= 8.0,
                size >= 32.0,
                Hit::TermSize(false),
                Hit::TermSize(true),
            )
        }
        SettingKey::TermFontWeight => {
            let weight = SettingKey::TermFontWeight
                .font_weight(&app.config)
                .unwrap_or(DEFAULT_FONT_WEIGHT);
            (
                format_value_stack(&mut value_buf, format_args!("{weight}")),
                weight <= weight_min,
                weight >= weight_max,
                Hit::TermFontWeight(false),
                Hit::TermFontWeight(true),
            )
        }
        SettingKey::TermLineHeight => {
            let cur = app.prefs_state.prefs.terminal_line_height;
            (
                format_value_stack(&mut value_buf, format_args!("{cur}%")),
                cur <= 90,
                cur >= 160,
                Hit::TermLineHeight(false),
                Hit::TermLineHeight(true),
            )
        }
        SettingKey::TermPadding => {
            let cur = app.prefs_state.prefs.terminal_padding;
            (
                format_value_stack(&mut value_buf, format_args!("{cur} px")),
                cur == 0,
                cur >= 32,
                Hit::TermPadding(false),
                Hit::TermPadding(true),
            )
        }
        SettingKey::Scrollback => {
            let lines = app.config.terminal_scrollback.unwrap_or(10_000);
            (
                format_value_stack(&mut value_buf, format_args!("{lines}")),
                lines <= 1_000,
                lines >= 100_000,
                Hit::Scrollback(false),
                Hit::Scrollback(true),
            )
        }
        SettingKey::Contrast => {
            let contrast = app.config.terminal_minimum_contrast.unwrap_or(3.0);
            (
                format_value_stack(&mut value_buf, format_args!("{contrast:.1}")),
                contrast <= 0.0,
                contrast >= 7.0,
                Hit::Contrast(false),
                Hit::Contrast(true),
            )
        }
        SettingKey::QuickTerminalWidth => {
            let cur = app.prefs_state.prefs.quick_terminal_width;
            (
                format_value_stack(&mut value_buf, format_args!("{cur}%")),
                cur <= 30,
                cur >= 100,
                Hit::QuickTerminalWidth(false),
                Hit::QuickTerminalWidth(true),
            )
        }
        SettingKey::QuickTerminalHeight => {
            let cur = app.prefs_state.prefs.quick_terminal_height;
            (
                format_value_stack(&mut value_buf, format_args!("{cur}%")),
                cur <= 30,
                cur >= 80,
                Hit::QuickTerminalHeight(false),
                Hit::QuickTerminalHeight(true),
            )
        }
        _ => unreachable!("non-stepper setting routed to stepper row"),
    };
    draw_stepper_row(
        app,
        frame,
        meta,
        StepperSpec {
            value,
            at_min,
            at_max,
            dec,
            inc,
        },
    );
}

/// 绘制开关行。
fn draw_switch_setting_row(
    app: &mut App,
    frame: &mut Frame<'_>,
    meta: RowMeta<'_>,
    key: SettingKey,
) {
    let on = key.switch_on(&app.config, &app.prefs_state.prefs);
    let hit = match key {
        SettingKey::CursorBlinking => Hit::CursorBlinking,
        SettingKey::ShiftEnterNewline => Hit::ShiftEnterNewline,
        SettingKey::CopyOnSelect => Hit::CopyOnSelect,
        SettingKey::ClickToMoveCursor => Hit::ClickToMoveCursor,
        SettingKey::WheelZoom => Hit::WheelZoom,
        SettingKey::BoldBright => Hit::BoldBright,
        SettingKey::ShellIntegration => Hit::ShellIntegration,
        SettingKey::Prompt => Hit::Prompt,
        SettingKey::RestoreSession => Hit::RestoreSession,
        SettingKey::RestoreOutput => Hit::RestoreOutput,
        SettingKey::ConfirmClose => Hit::ConfirmClose,
        SettingKey::TerminalApplicationPriority => Hit::TerminalApplicationPriority,
        SettingKey::CloseOnCleanExit => Hit::CloseOnCleanExit,
        SettingKey::QuickTerminalAnimate => Hit::QuickTerminalAnimate,
        SettingKey::QuickTerminalHideOnBlur => Hit::QuickTerminalHideOnBlur,
        SettingKey::InlineAgentEnabled => Hit::InlineAgentEnabled,
        SettingKey::InlineAgentContinue => Hit::InlineAgentContinue,
        SettingKey::InlineAgentAttachErrorContext => Hit::InlineAgentAttachErrorContext,
        _ => unreachable!("non-switch setting routed to switch row"),
    };
    draw_switch_row(app, frame, meta, on, hit);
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
use agent::{draw_agent_extra_args_row, draw_agent_page};
use integration::{
    draw_default_shell_row, draw_integration_page, draw_start_folder_row,
};
use shortcuts::{draw_shortcut_search_group, draw_shortcuts_page};
use widgets::{
    ActionRowTail, IconActionRowTail, RowActionIcon, TextInputRow, draw_action_row_tail,
    draw_font_row, draw_icon_action_row_tail, draw_popup_row,
    draw_search_results, draw_segment_track, draw_segmented_row, draw_separator, draw_stepper_row,
    draw_switch_control, draw_switch_row, draw_text_input_row, draw_theme_section,
};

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
