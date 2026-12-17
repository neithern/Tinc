//! 设置页「快捷键」与「关于」页面（含版本更新状态行与动态 Tinc Logo 光栅化）。

use super::*;
use super::integration::{ActionRowTail, draw_action_row_tail};

/// 快捷键页（采用 Winc 分组 + 圆角按键帽 `CHIP_H` 样式）。
pub(super) fn draw_shortcuts_page(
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
pub(super) fn draw_keycaps(app: &App, frame: &mut Frame<'_>, row: Rect, keys: &[&str], clip: Rect) -> f32 {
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
pub(super) fn draw_about_page(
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
pub(super) fn draw_update_status_row(app: &mut App, frame: &mut Frame<'_>, row: Rect, clip: Rect) {
    use crate::app::update::UpdateUiState;
    use crate::i18n::is_en;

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
            crate::i18n::tr_fmt!("发现新版本 v{latest}", "發現新版本 v{latest}", "New version v{latest}"),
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
            crate::i18n::tr_fmt!("正在下载 Tinc v{version}…", "正在下載 Tinc v{version}…", "Downloading Tinc v{version}…"),
            p.accent,
            tr("下载中…", "Downloading…"),
            false,
            false,
        ),
        UpdateUiState::ReadyToRelaunch { version, .. } => (
            crate::i18n::tr_fmt!("已更新至 v{version}，重启即可生效", "已更新至 v{version}，重新啟動即可生效", "Updated to v{version} — relaunch to finish"),
            p.accent,
            tr("立即重启", "Relaunch"),
            true,
            true,
        ),
        UpdateUiState::OpenedDmg { version, .. } => (
            crate::i18n::tr_fmt!("已下载 v{version}，请在镜像窗口拖入应用程序", "已下載 v{version}，請在映像檔視窗拖入應用程式", "Downloaded v{version}: drag Tinc.app to Applications"),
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
pub(super) fn draw_tinc_logo(frame: &mut Frame<'_>, rect: Rect, clip: Rect, elapsed_ms: Option<f32>) {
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
pub(super) fn rasterize_tinc_icon_into(size: u32, elapsed_ms: Option<f32>, static_morph: f32, out: &mut Vec<u8>) {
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

