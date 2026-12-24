//! 终端查找条、跨窗格全局查找浮层、滚动条命中标记与 Toast 提示浮层绘制。

use super::*;

/// 查找匹配刻度使用的单次折叠行映射快照（避免每条刻度重复调用 `tab.display_of` 重建折叠表）。
pub(super) struct FindMarkLayout {
    first: u64,
    pub(super) display_len: u64,
    folds: Vec<(u64, u64)>,
}

impl FindMarkLayout {
    fn of(tab: &TermTab) -> Self {
        let first = tab.history.0;
        let last = tab.history.1 + tab.rows.len() as u64;
        let mut folds = Vec::new();
        if !tab.folded.is_empty() && !tab.modes.has(Modes::ALT_SCREEN) {
            for b in &tab.blocks {
                if !tab.folded.contains(&b.id) {
                    continue;
                }
                let (Some(output), Some(end)) = (b.output, b.end) else {
                    continue;
                };
                let start = output.max(first);
                let end = end.min(last);
                if end > start {
                    folds.push((start, end));
                }
            }
        }
        Self::from_parts(first, last, folds)
    }

    pub(super) fn from_parts(first: u64, last: u64, folds: Vec<(u64, u64)>) -> Self {
        let hidden: u64 = folds.iter().map(|&(s, e)| e - s - 1).sum();
        let display_len = last.saturating_sub(first).saturating_sub(hidden);
        Self { first, display_len, folds }
    }

    pub(super) fn display_of(&self, line: u64) -> u64 {
        let line = line.max(self.first);
        let mut d = line - self.first;
        for &(start, end) in &self.folds {
            if start >= line {
                break;
            }
            if line < end {
                d -= line - start;
                break;
            }
            d -= end - start - 1;
        }
        d
    }
}

/// 滚动条轨道上的查找匹配刻度（与 Winc 一致，单次构建折叠映射并向上取整采样步长）。
pub(super) fn draw_find_marks(
    frame: &mut Frame<'_>,
    app: &App,
    tab: &TermTab,
    find: &TermFind,
    card: Rect,
    view: Rect,
) {
    const MAX_MARKS: usize = 2000;
    const MARK_SIZE: (f32, f32) = (4.0, 2.0);
    if find.matches.is_empty() {
        return;
    }
    let p = &*app.theme_state.palette;
    let lh = app.theme_state.fonts.terminal_line_height;
    let layout = FindMarkLayout::of(tab);
    let content = (layout.display_len as f32 * lh).max(view.h).max(1.0);
    let x = card.right() - 2.0 - MARK_SIZE.0;
    let clip = Rect::new(card.x, view.y, card.w, view.h);
    let mark = |frame: &mut Frame<'_>, at: usize, color: Color| {
        let display = layout.display_of(find.matches[at].0.line) as f32;
        let y = view.y + display * lh / content * view.h;
        frame.rect_clipped(Rect::new(x, y, MARK_SIZE.0, MARK_SIZE.1), 0.0, color, clip);
    };
    let step = find.matches.len().div_ceil(MAX_MARKS).max(1);
    for at in (0..find.matches.len()).step_by(step) {
        mark(frame, at, p.search_match);
    }
    if let Some(current) = find.current.filter(|&i| i < find.matches.len()) {
        mark(frame, current, p.accent);
    }
}

/// 查找条：浮在内容区右上角，与 Winc 查找条完全一致（`Aa`/`ab`/`.*` 开关、计数、真实光标）。
pub(super) fn draw_find(app: &mut App, frame: &mut Frame<'_>) {
    let palette = std::sync::Arc::clone(&app.theme_state.palette);
    let p = &*palette;
    let Some(bar) = app.find_bar_rect() else {
        return;
    };
    let Some(mut find) = app.tabs_state.search_state.find.take() else {
        return;
    };
    let focused = app.window_host.flags.focused && app.focus == Focus::Find;
    let covered = frame.covered(bar, RADIUS_TAB);
    draw_popup_border(frame, p, bar, RADIUS_TAB, covered);
    frame.rounded(bar, RADIUS_TAB, p.popup_bg.alpha(1.0));

    let inset = (bar.h - BUTTON_SMALL) / 2.0;
    let history = Rect::new(bar.x + inset, bar.y + inset, BUTTON_SMALL, BUTTON_SMALL);
    let button = |i: f32| {
        let x = bar.right() - inset - BUTTON_SMALL - i * (BUTTON_SMALL + BUTTON_GAP);
        Rect::new(x, bar.y + inset, BUTTON_SMALL, BUTTON_SMALL)
    };
    let (close, next, previous) = (button(0.0), button(1.0), button(2.0));
    let hovered = |hit: HeaderHit| app.tabs_state.header_state.hover_state.hover == Some(hit);
    let history_hovered = hovered(HeaderHit::FindHistory);
    draw_button(frame, p, history, bar, history_hovered, false);
    let history_color = if history_hovered {
        p.text
    } else if app.tabs_state.search_state.shared_history.search_history.is_empty() {
        p.text_dim
    } else {
        p.text_muted
    };
    icons::history(frame, center(history), history_color, bar);
    let can_step = !find.matches.is_empty();
    let step = if can_step { p.text_muted } else { p.text_dim };
    draw_button(
        frame,
        p,
        previous,
        bar,
        can_step && hovered(HeaderHit::FindPrev),
        false,
    );
    draw_button(
        frame,
        p,
        next,
        bar,
        can_step && hovered(HeaderHit::FindNext),
        false,
    );
    draw_button(frame, p, close, bar, hovered(HeaderHit::FindClose), false);
    icons::chevron(
        frame,
        center(previous),
        8.0,
        icons::Direction::Up,
        step,
        bar,
    );
    icons::chevron(
        frame,
        center(next),
        8.0,
        icons::Direction::Down,
        step,
        bar,
    );
    icons::close(frame, center(close), 7.0, p.text_muted, bar);

    let option = |i: f32| {
        let x = previous.x - 6.0 - (3.0 - i) * (TOGGLE_W + BUTTON_GAP) + BUTTON_GAP;
        Rect::new(x, previous.y, TOGGLE_W, BUTTON_SMALL)
    };
    let options = [
        (option(0.0), find.case_sensitive, HeaderHit::FindCase),
        (option(1.0), find.whole_word, HeaderHit::FindWord),
        (option(2.0), find.regex, HeaderHit::FindRegex),
    ];
    let show_options = bar.w >= FIND_OPTIONS_MIN;
    if show_options {
        draw_search_options(
            app,
            frame,
            options.map(|(rect, on, hit)| (rect, on, hovered(hit))),
            bar,
        );
    }

    let mut count_buf = app.runtime_caches.render_cache.scratch.text.borrow_mut();
    count_buf.clear();
    let count: &str = match (
        find.field.text().is_empty(),
        find.matches.len(),
        find.current,
    ) {
        (true, ..) => "",
        _ if find.invalid => tr("正则无效", "Invalid regex"),
        (false, 0, _) if !find.loaded => tr("查找中…", "Searching…"),
        (false, 0, _) => tr("无结果", "No results"),
        (false, n, Some(i)) => {
            use std::fmt::Write as _;
            let _ = write!(count_buf, "{}/{n}", i + 1);
            &count_buf
        }
        (false, n, None) => {
            use std::fmt::Write as _;
            let _ = write!(count_buf, "{n}");
            &count_buf
        }
    };
    let failed = find.invalid || (!count.is_empty() && find.loaded && !can_step);
    let count_color = if failed { p.error } else { p.text_dim };
    let right = if show_options {
        options[0].0.x - 6.0
    } else {
        previous.x - 6.0
    };
    let count_x = right - frame.measure(Font::ui(app.theme_state.fonts.ui_small), count);
    ui_text_small(frame, app, count_x, bar, count, count_color, bar);
    let text_right = if count.is_empty() {
        right
    } else {
        count_x - 10.0
    };
    drop(count_buf);
    let left = history.right() + 4.0;
    let field_rect = Rect::new(left, bar.y, (text_right - left).max(0.0), bar.h);
    let caret = draw_bar_field(app, frame, field_rect, &mut find.field, tr("查找", "Find"), focused);
    if focused && caret.is_some() {
        app.ime.cursor = caret;
    }
    app.tabs_state.search_state.find = Some(find);

    // 排在命中列表最前，覆盖下方内容。
    let mut hits: Vec<(Rect, HeaderHit)> = options
        .into_iter()
        .filter(|_| show_options)
        .map(|(rect, _, hit)| (rect, hit))
        .collect();
    hits.extend([
        (history, HeaderHit::FindHistory),
        (previous, HeaderHit::FindPrev),
        (next, HeaderHit::FindNext),
        (close, HeaderHit::FindClose),
        (bar, HeaderHit::FindBar),
    ]);
    app.tabs_state.header_state.header_hits.splice(0..0, hits);
}

/// 跨标签 / 跨窗格全局查找居中浮层卡片（`⇧⌘F`，与命令面板共用 Winc 整卡图层快照动效）。
pub(super) fn draw_global_find(app: &mut App, frame: &mut Frame<'_>) {
    let animations = app.animations_enabled();
    let palette = std::sync::Arc::clone(&app.theme_state.palette);
    let p = &*palette;
    if app.tabs_state.search_state.global_find.is_none() {
        draw_card_ghost(
            frame,
            p,
            RADIUS_CARD,
            animations,
            &mut app.tabs_state.search_state.global_find_leaving,
        );
        return;
    }
    let full = Rect::new(0.0, 0.0, app.window_host.window_geometry.window_size.0, app.window_host.window_geometry.window_size.1);

    let body = app.body_rect();
    let Some(mut gf) = app.tabs_state.search_state.global_find.take() else {
        return;
    };

    let max_w = (body.w - 32.0).max(240.0);
    let card_w = max_w.min(560.0).round();
    let pad = 10.0_f32;
    let top_h = 44.0_f32;
    let row_h = 30.0_f32;
    let visible_max = crate::app::find::GLOBAL_FIND_VISIBLE_ROWS;
    let total_hits = gf.hits.len();
    let show_rows = if gf.field.text().is_empty() || gf.invalid {
        0
    } else if total_hits == 0 {
        1
    } else {
        total_hits.min(visible_max)
    };
    let list_pad_v = if show_rows > 0 { 6.0 } else { 0.0 };
    let list_h = show_rows as f32 * row_h + list_pad_v * 2.0;
    let card_h = (top_h + if show_rows > 0 { 1.0 + list_h } else { 0.0 }).round();
    let card_x = (body.x + (body.w - card_w) * 0.5).round();
    let card_y = (body.y + 18.0)
        .min((full.bottom() - card_h - 16.0).max(body.y + 8.0))
        .round();
    let card = Rect::new(card_x, card_y, card_w, card_h);

    let focused = app.window_host.flags.focused && app.focus == Focus::GlobalFind;
    let cur_hover = app.tabs_state.header_state.hover_state.hover;
    let hovered = move |hit: HeaderHit| cur_hover == Some(hit);

    let btn_y = card.y + (top_h - BUTTON_SMALL) * 0.5;
    let close = Rect::new(
        card.right() - pad - BUTTON_SMALL,
        btn_y,
        BUTTON_SMALL,
        BUTTON_SMALL,
    );
    let opt = |i: f32| {
        let x = close.x - 6.0 - (3.0 - i) * (TOGGLE_W + BUTTON_GAP) + BUTTON_GAP;
        Rect::new(x, btn_y, TOGGLE_W, BUTTON_SMALL)
    };
    let options = [
        (opt(0.0), gf.case_sensitive, HeaderHit::GlobalFindCase),
        (opt(1.0), gf.whole_word, HeaderHit::GlobalFindWord),
        (opt(2.0), gf.regex, HeaderHit::GlobalFindRegex),
    ];

    let mut field_box_rect = Rect::new(0.0, 0.0, 0.0, 0.0);
    let mut row_hits = Vec::new();
    let mut motion = std::mem::replace(&mut gf.motion, crate::app::ui_state::CardMotion::new());
    draw_card_fx(
        frame,
        p,
        card,
        RADIUS_CARD,
        PopupAnchor::TopCenter,
        animations,
        &mut motion,
        |frame| {
        draw_popup_surface(frame, p, card, RADIUS_CARD);
        draw_button(
            frame,
            p,
            close,
            card,
            hovered(HeaderHit::GlobalFindClose),
            false,
        );
        icons::close(frame, center(close), 7.0, p.text_muted, card);

        draw_search_options(
            app,
            frame,
            options.map(|(rect, on, hit)| (rect, on, hovered(hit))),
            card,
        );

    let query_empty = gf.field.text().is_empty();
    let mut count_buf = app.runtime_caches.render_cache.scratch.text.borrow_mut();
    count_buf.clear();
    let count: &str = if query_empty {
        ""
    } else if gf.invalid {
        tr("正则无效", "Invalid regex")
    } else if total_hits == 0 {
        tr("无结果", "No results")
    } else {
        use std::fmt::Write as _;
        match crate::i18n::locale() {
            winc_i18n::Locale::EnUs if total_hits == 1 => "1 match",
            winc_i18n::Locale::EnUs => {
                let _ = write!(count_buf, "{total_hits} matches");
                &count_buf
            }
            winc_i18n::Locale::ZhCn => {
                let _ = write!(count_buf, "{total_hits} 处命中");
                &count_buf
            }
        }
    };
    let count_color = if gf.invalid || (!query_empty && total_hits == 0) {
        p.error
    } else {
        p.text_dim
    };
    let count_right = options[0].0.x - 8.0;
    let count_w = if count.is_empty() {
        0.0
    } else {
        frame.measure(Font::ui(app.theme_state.fonts.ui_small), count)
    };
    let count_x = count_right - count_w;
    let top_row = Rect::new(card.x, card.y, card.w, top_h);
    if !count.is_empty() {
        ui_text_small(frame, app, count_x, top_row, count, count_color, card);
    }
    let field_right = if count.is_empty() {
        count_right
    } else {
        count_x - 8.0
    };
    drop(count_buf);
    field_box_rect = Rect::new(
        card.x + pad,
        card.y + 8.0,
        (field_right - (card.x + pad)).max(80.0),
        top_h - 16.0,
    );
    field_box(app, frame, field_box_rect, p.popup_bg, focused, gf.invalid);
    let inner_field = field_box_rect.inset(8.0, 0.0);
    let caret = draw_bar_field(
        app,
        frame,
        inner_field,
        &mut gf.field,
        tr("全局查找（跨标签 / 窗格）", "Global find (all tabs & panes)"),
        focused,
    );
    if focused && caret.is_some() {
        app.ime.cursor = caret;
    }

    if show_rows > 0 {
        frame.rect_clipped(
            Rect::new(card.x + 1.0, card.y + top_h, (card.w - 2.0).max(0.0), 1.0),
            0.0,
            p.separator,
            card,
        );
        let list_top = card.y + top_h + 1.0 + list_pad_v;
        if total_hits == 0 {
            let empty_row = Rect::new(card.x + pad, list_top, card.w - pad * 2.0, row_h);
            let msg = tr(
                "未在任何标签或窗格中找到匹配",
                "No matches found across tabs or panes",
            );
            let shown = truncate_end(frame, msg, app.theme_state.fonts.ui_small, empty_row.w);
            ui_text_small(
                frame,
                app,
                empty_row.x + 4.0,
                empty_row,
                &shown,
                p.text_dim,
                card,
            );
        } else {
            let max_scroll = total_hits.saturating_sub(visible_max);
            gf.scroll = gf.scroll.min(max_scroll);
            gf.selected = gf.selected.min(total_hits - 1);
            let end = (gf.scroll + visible_max).min(total_hits);
            let scrollbar_reserve = if total_hits > visible_max { 8.0 } else { 0.0 };
            for (slot, idx) in (gf.scroll..end).enumerate() {
                let hit = &gf.hits[idx];
                let row = Rect::new(
                    card.x + 6.0,
                    list_top + slot as f32 * row_h,
                    (card.w - 12.0 - scrollbar_reserve).max(40.0),
                    row_h,
                );
                let is_sel = idx == gf.selected;
                let is_hov = hovered(HeaderHit::GlobalFindRow(idx));
                if is_sel {
                    frame.rect_clipped(row, RADIUS_ROW, p.selected_inactive, card);
                } else if is_hov {
                    frame.rect_clipped(row, RADIUS_ROW, p.hover, card);
                }
                let mut badge = app.runtime_caches.render_cache.scratch.text.borrow_mut();
                badge.clear();
                {
                    use std::fmt::Write as _;
                    let _ = write!(badge, "[{} · #{}]", hit.tab_label, hit.pane_id);
                }
                let max_badge_w = (row.w * 0.36).max(60.0);
                let badge_shown = truncate_end(frame, &badge, app.theme_state.fonts.ui_small, max_badge_w);
                let badge_w = frame.measure(Font::ui(app.theme_state.fonts.ui_small), &badge_shown);
                let badge_x = row.x + 8.0;
                let badge_color = if is_sel { p.accent } else { p.text_muted };
                ui_text_small(frame, app, badge_x, row, &badge_shown, badge_color, row);
                drop(badge);

                let text_x = badge_x + badge_w + 8.0;
                let text_w = (row.right() - 8.0 - text_x).max(0.0);
                if text_w > 4.0 {
                    let preview = truncate_end(frame, &hit.preview, app.theme_state.fonts.ui_small, text_w);
                    ui_text_small(frame, app, text_x, row, &preview, p.text, row);
                }
                row_hits.push((row, HeaderHit::GlobalFindRow(idx)));
            }
            if total_hits > visible_max {
                let track_h = (visible_max as f32 * row_h - 4.0).max(4.0);
                let track = Rect::new(card.right() - 6.0, list_top + 2.0, 4.0, track_h);
                draw_thin_scrollbar(
                    app,
                    frame,
                    total_hits as f32 / visible_max as f32 * track.h,
                    16.0,
                    ScrollbarSpec {
                        target: crate::app::geometry::ScrollbarTarget::GlobalFind,
                        track,
                        hit_right: card.right(),
                        scroll: gf.scroll as f32,
                        max_scroll: max_scroll as f32,
                        clip: card,
                    },
                );
            }
        }
    }
    });
    gf.motion = motion;

    app.tabs_state.search_state.global_find = Some(gf);

    let mut hits = Vec::with_capacity(7 + row_hits.len());
    hits.push((close, HeaderHit::GlobalFindClose));
    hits.extend(options.into_iter().map(|(rect, _, hit)| (rect, hit)));
    hits.push((field_box_rect, HeaderHit::GlobalFindField));
    hits.extend(row_hits);
    hits.push((card, HeaderHit::GlobalFindCard));
    hits.push((full, HeaderHit::GlobalFindBackdrop));
    app.tabs_state.header_state.header_hits.splice(0..0, hits);
}

const NOTICE_MARGIN: f32 = 8.0;
const NOTICE_ICON_X: f32 = 16.0;
const NOTICE_TEXT_X: f32 = 30.0;
const NOTICE_H: f32 = 36.0;
const NOTICE_LINE_HEIGHT_RATIO: f32 = 1.4;

/// 计算右上角 Toast 卡片的基准顶部 Y 坐标（若右上角打开了查找条则自动下移避让）。
pub(super) fn toast_base_top(app: &App, body: Rect) -> f32 {
    if app
        .find_bar_rect()
        .is_some_and(|bar| bar.right() > body.right() - 40.0 && bar.y < body.y + 60.0)
    {
        body.y + NOTICE_MARGIN + 44.0
    } else {
        body.y + NOTICE_MARGIN
    }
}

/// 正在进行 SSH 远端文件上传时，在右上角复用 Toast 卡片显示实时进度条、速率与取消按钮。
pub(super) fn draw_upload_toast(app: &mut App, frame: &mut Frame<'_>) -> Option<Rect> {
    if app.tabs_state.tabs.is_empty() {
        return None;
    }
    let up = app.transport_state.paste_state.upload_progress.clone()?;
    if !up.visible() {
        return None;
    }

    let palette = std::sync::Arc::clone(&app.theme_state.palette);
    let p = &*palette;
    let body = app.body_rect();
    let (size, small) = (app.theme_state.fonts.ui, app.theme_state.fonts.ui_small);

    let raw_title = if up.file_count > 1 {
        crate::i18n::tr_fmt!("正在上传到 {} ({}/{})", "Uploading to {} ({}/{})"; up.host, up.file_index + 1, up.file_count)
    } else {
        crate::i18n::tr_fmt!("正在上传到 {}", "Uploading to {}"; up.host)
    };
    let pct = if up.total > 0 {
        ((up.sent as f64 / up.total as f64) * 100.0).clamp(0.0, 100.0) as u32
    } else {
        0
    };
    let sent_s = crate::app::paste::format_size(up.sent);
    let total_s = crate::app::paste::format_size(up.total);
    let mut raw_detail = app.runtime_caches.render_cache.scratch.text.borrow_mut();
    raw_detail.clear();
    {
        use std::fmt::Write as _;
        let _ = write!(raw_detail, "{} · {sent_s} / {total_s} ({pct}%)", up.file_name);
        if up.bytes_per_sec >= 1.0 {
            let speed_s = crate::app::paste::format_size(up.bytes_per_sec as u64);
            let _ = write!(raw_detail, " · {speed_s}/s");
        }
    }

    let close_w = BUTTON_SMALL + 6.0;
    let pad = NOTICE_TEXT_X + 16.0;
    let max_room = (body.w - 2.0 * NOTICE_MARGIN - 20.0 - pad - close_w).clamp(120.0, 480.0);
    let title = truncate_end(frame, &raw_title, size, max_room);
    let detail = truncate_end(frame, &raw_detail, small, max_room);
    let text_w = frame
        .measure(Font::ui(size), &title)
        .max(frame.measure(Font::ui(small), &detail));
    let max_w = (body.w - 2.0 * NOTICE_MARGIN).max(160.0);
    let width = (text_w + pad + close_w).ceil().clamp(220.0_f32.min(max_w), max_w);
    let detail_h = (small * NOTICE_LINE_HEIGHT_RATIO).round();
    let progress_pad = 6.0;
    let height = NOTICE_H + detail_h + progress_pad;
    let top = toast_base_top(app, body);
    let vis_elapsed = up.visible_elapsed().unwrap_or_default();
    let (opacity, dy) = popup_enter_motion(vis_elapsed, app.animations_enabled(), true);
    let (_, scale) = popup_enter_scale(vis_elapsed, app.animations_enabled());
    let x = (body.right() - NOTICE_MARGIN - width)
        .max(body.x + NOTICE_MARGIN)
        .round();
    let rect = Rect::new(x, (top + dy).round(), width, height);
    let surface = popup_scale_rect(rect, PopupAnchor::TopRight, scale);
    let line_h = (size * NOTICE_LINE_HEIGHT_RATIO).round();
    let title_row = Rect::new(rect.x, rect.y + (NOTICE_H - line_h) / 2.0, rect.w, line_h);
    let detail_row = Rect::new(rect.x, title_row.bottom(), rect.w, detail_h);

    let close = Rect::new(
        rect.right() - 6.0 - BUTTON_SMALL,
        rect.y + (rect.h - 4.0 - BUTTON_SMALL) / 2.0,
        BUTTON_SMALL,
        BUTTON_SMALL,
    );
    frame.with_opacity(opacity, |frame| {
        draw_popup_surface(frame, p, surface, RADIUS_BAR);

        let icon_center = (rect.x + NOTICE_ICON_X, title_row.y + title_row.h / 2.0);
        icons::remote(frame, icon_center, p.accent, rect);

        let text_x = rect.x + NOTICE_TEXT_X;
        ui_text(frame, app, text_x, title_row, &title, p.text, rect);
        ui_text_small(frame, app, text_x, detail_row, &detail, p.text_muted, rect);

        let track = Rect::new(rect.x + 6.0, rect.bottom() - 4.0, (rect.w - 12.0).max(0.0), 2.5);
        let ratio = if up.total > 0 {
            (up.sent as f32 / up.total as f32).clamp(0.0, 1.0)
        } else {
            0.0
        };
        draw_progress_bar(frame, p, track, ratio, rect);

        let hovered = app.tabs_state.header_state.hover_state.hover == Some(HeaderHit::CancelUpload);
        draw_button(frame, p, close, rect, hovered, false);
        icons::close(
            frame,
            center(close),
            6.0,
            if hovered { p.text } else { p.text_muted },
            close,
        );
    });
    // 排在命中列表最前，覆盖底层窗格浮动工具栏与终端区域。
    app.tabs_state.header_state.header_hits.splice(
        0..0,
        [(close, HeaderHit::CancelUpload), (rect, HeaderHit::Toast)],
    );
    Some(Rect::new(x, top.round(), width, height))
}

/// 有活跃终端标签时，在右上角绘制对齐 Winc 标准样式的 Toast 提示卡（左侧状态图标、白/深底浮卡、
/// 正文+淡色说明双行布局、右侧关闭按钮，6 秒后自动消失）。
pub(super) fn draw_error_toast(app: &mut App, frame: &mut Frame<'_>, above: Option<Rect>) {
    if app.tabs_state.tabs.is_empty() {
        return;
    }
    let (err, level, action_label, leaving_at) = if let Some(err) = app.tabs_state.header_state.toast.error.clone() {
        (
            err,
            app.tabs_state.header_state.toast.level,
            app.tabs_state.header_state.toast.action.as_ref().map(|a| a.label.clone()),
            None,
        )
    } else if let Some((err, level, action, at)) = app.tabs_state.header_state.toast.leaving.clone() {
        (err, level, action.map(|a| a.label), Some(at))
    } else {
        return;
    };

    // 可执行动作显式带上键位提示，键盘可用性不再靠发现式探索。
    let action_label = action_label.map(|label| {
        let hint = if cfg!(target_os = "macos") {
            "⌘↩"
        } else {
            "⌃⇧↩"
        };
        format!("{label}  {hint}")
    });

    let palette = std::sync::Arc::clone(&app.theme_state.palette);
    let p = &*palette;
    let body = app.body_rect();
    let (size, small) = (app.theme_state.fonts.ui, app.theme_state.fonts.ui_small);
    let (raw_msg, raw_detail) = match err.split_once('：').or_else(|| err.split_once(": ")) {
        Some((head, tail)) if !head.trim().is_empty() && !tail.trim().is_empty() => {
            (head.trim(), Some(tail.trim()))
        }
        _ => (err.as_str(), None),
    };

    let action_btn_w = action_label
        .as_ref()
        .map_or(0.0, |label| pill_button_width(frame, app, label, 16.0, 56.0));
    let action_slot_w = if action_btn_w > 0.0 {
        action_btn_w + 6.0
    } else {
        0.0
    };

    let close_w = BUTTON_SMALL + 6.0;
    let pad = NOTICE_TEXT_X + 16.0;
    let max_toast_w = (body.w - 2.0 * NOTICE_MARGIN).max(120.0);
    let max_room = (max_toast_w - 20.0 - pad - close_w - action_slot_w).clamp(40.0, 480.0);
    let message = truncate_end(frame, raw_msg, size, max_room);
    let detail = raw_detail.map(|d| truncate_end(frame, d, small, max_room));
    let text_w = frame.measure(Font::ui(size), &message).max(
        detail
            .as_ref()
            .map_or(0.0, |d| frame.measure(Font::ui(small), d)),
    );
    let width = (text_w + pad + action_slot_w + close_w)
        .ceil()
        .min(max_toast_w);
    let detail_h = detail
        .as_ref()
        .map_or(0.0, |_| (small * NOTICE_LINE_HEIGHT_RATIO).round());
    let height = NOTICE_H + detail_h;
    let top = above.map_or_else(|| toast_base_top(app, body), |r| r.bottom() + NOTICE_MARGIN);
    let Some((opacity, dy)) = popup_frame_motion(
        app.tabs_state.header_state.toast.entered,
        leaving_at,
        app.animations_enabled(),
        true,
    ) else {
        return;
    };
    let x = (body.right() - NOTICE_MARGIN - width)
        .max(body.x + NOTICE_MARGIN)
        .round();
    let rect = Rect::new(x, (top + dy).round(), width, height);
    let (_, scale) = app
        .tabs_state.header_state.toast
        .entered
        .filter(|_| leaving_at.is_none())
        .map_or((1.0, 1.0), |at| {
            popup_enter_scale(at.elapsed(), app.animations_enabled())
        });
    let surface = popup_scale_rect(rect, PopupAnchor::TopRight, scale);
    let line_h = (size * NOTICE_LINE_HEIGHT_RATIO).round();
    let message_row = Rect::new(rect.x, rect.y + (NOTICE_H - line_h) / 2.0, rect.w, line_h);

    let close = Rect::new(
        rect.right() - 6.0 - BUTTON_SMALL,
        rect.y + (rect.h - BUTTON_SMALL) / 2.0,
        BUTTON_SMALL,
        BUTTON_SMALL,
    );
    let mut action_btn_rect = None;
    frame.with_opacity(opacity, |frame| {
        draw_popup_surface(frame, p, surface, RADIUS_BAR);

        let icon_center = (rect.x + NOTICE_ICON_X, message_row.y + message_row.h / 2.0);
        if action_label.is_some() {
            icons::check(frame, icon_center, 8.0, p.accent, rect);
        } else {
            match level {
                crate::app::NoticeLevel::Success => {
                    icons::check(frame, icon_center, 8.0, p.git_added, rect);
                }
                crate::app::NoticeLevel::Warning => {
                    icons::warning(frame, icon_center, p.warning, rect);
                }
                crate::app::NoticeLevel::Info => {
                    icons::info(frame, icon_center, p.accent, rect);
                }
                crate::app::NoticeLevel::Error => {
                    icons::error(frame, icon_center, p.error, rect);
                }
            }
        }

        let text_x = rect.x + NOTICE_TEXT_X;
        ui_text(frame, app, text_x, message_row, &message, p.text, rect);
        if let Some(detail) = &detail {
            let row = Rect::new(rect.x, message_row.bottom(), rect.w, detail_h);
            ui_text_small(frame, app, text_x, row, detail, p.text_muted, rect);
        }
        if app.tabs_state.header_state.toast.tag == crate::app::NoticeTag::UpdateDownload
            && action_label.is_none()
            && level == crate::app::NoticeLevel::Info
            && let Some(ratio) = app.settings.update_state.download_progress_ratio()
        {
            let track = Rect::new(rect.x + 10.0, rect.bottom() - 3.0, (rect.w - 20.0).max(0.0), 2.0);
            draw_progress_bar(frame, p, track, ratio, rect);
        }

        if let Some(label) = &action_label {
            let btn_h = 22.0;
            let btn = Rect::new(
                (close.x - 6.0 - action_btn_w).round(),
                (rect.y + (rect.h - btn_h) / 2.0).round(),
                action_btn_w,
                btn_h,
            );
            let btn_hovered = app.tabs_state.header_state.hover_state.hover == Some(HeaderHit::ErrorAction);
            draw_pill_button(
                app,
                frame,
                PillButton {
                    rect: btn,
                    label,
                    role: PillButtonRole::Primary,
                    hovered: btn_hovered,
                    enabled: true,
                },
                rect,
            );
            action_btn_rect = Some(btn);
        }
        let hovered = app.tabs_state.header_state.hover_state.hover == Some(HeaderHit::DismissError);
        draw_button(frame, p, close, rect, hovered, false);
        icons::close(
            frame,
            center(close),
            6.0,
            if hovered { p.text } else { p.text_muted },
            close,
        );
    });
    if leaving_at.is_none() {
        // 排在命中列表最前，覆盖底层窗格浮动工具栏与终端区域。
        let mut hits = Vec::with_capacity(3);
        if let Some(btn) = action_btn_rect {
            hits.push((btn, HeaderHit::ErrorAction));
        }
        hits.push((close, HeaderHit::DismissError));
        hits.push((rect, HeaderHit::Toast));
        app.tabs_state.header_state.header_hits.splice(0..0, hits);
    }
}

