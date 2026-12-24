//! 终端内查找条状态、增量历史搜索与匹配跳转。

use super::*;

impl TincApp {
    /// 打开查找条（`⌘F`）。
    pub(super) fn open_find(&mut self) {
        self.stash_inline_agent_for_switch();
        self.tabs_state.search_state.command_palette = None;
        self.tabs_state.search_state.command_palette_leaving = None;
        if self.tabs_state.agent_panel.pending_payload.is_some() {
            self.cancel_agent_pick();
        }
        let Some(tab) = self.tabs_state.tabs.get(self.tabs_state.active) else {
            return;
        };
        let (id, history) = (tab.id, tab.history);
        if self.tabs_state.search_state.find.as_ref().is_none_or(|f| f.tab != id) {
            let loaded = history.0 >= history.1;
            let mut field = TextField::default();
            field.set_history(self.tabs_state.search_state.shared_history.search_history.iter().rev().cloned());
            self.tabs_state.search_state.find = Some(Box::new(TermFind {
                tab: id,
                field,
                chunks: Vec::new(),
                loaded,
                case_sensitive: false,
                whole_word: false,
                regex: false,
                invalid: false,
                matches: Vec::new(),
                current: None,
                matcher: None,
                scan: None,
                immutable_end: history.1,
                stale: false,
                refreshed: None,
                restore_match: None,
            }));
            if !loaded {
                self.request_history(id, history, ReqKind::Find);
            }
        }
        if self.find_bar_rect().is_none() {
            self.tabs_state.search_state.find = None;
            self.runtime_caches.request_state.requests.retain(|_, &mut (_, k)| k != ReqKind::Find);
            self.settle_focus();
            self.show_notice_level(
                NoticeLevel::Info,
                crate::i18n::tr("当前窗格过窄，无法显示查找条", "Pane too narrow to show find bar")
                    .to_owned(),
            );
            return;
        }
        if let Some(find) = &mut self.tabs_state.search_state.find {
            if !find.field.recalling() {
                find.field
                    .set_history(self.tabs_state.search_state.shared_history.search_history.iter().rev().cloned());
            }
            find.field.select_all();
        }
        self.ime.preedit.clear();
        self.ime.preedit_cursor = None;
        self.ime.field_preedit.clear();
        self.set_focus(Focus::Find);
        self.reset_blink();
        self.recompute_find();
        self.request_redraw();
    }

    /// 关闭查找条。
    pub(super) fn close_find(&mut self) {
        self.remember_current_find();
        self.tabs_state.search_state.find = None;
        self.ime.field_preedit.clear();
        self.runtime_caches.request_state.requests.retain(|_, &mut (_, k)| k != ReqKind::Find);
        self.settle_focus();
        self.restore_inline_agent_for_active_pane();
        self.request_redraw();
    }

    /// 把当前查找框中的非空搜索词记入历史并同步持久化。
    pub(super) fn remember_current_find(&mut self) {
        let Some(query) = self.tabs_state.search_state.find.as_mut().map(|f| {
            f.field.remember();
            f.field.text().to_owned()
        }) else {
            return;
        };
        self.record_search_history(&query);
    }

    /// 记录非空搜索词到共享历史，同步到查找框并通知外壳持久化。
    pub(super) fn record_search_history(&mut self, query: &str) {
        if !state::remember_search_in(&mut self.tabs_state.search_state.shared_history.search_history, query) {
            return;
        }
        self.sync_find_field_history();
        self.notify_settings_changed();
    }

    /// 以指定关键字打开或更新查找条并立即刷新匹配结果。
    fn apply_find_query(&mut self, query: &str, select_all: bool) {
        if self.tabs_state.search_state.find.is_none() {
            self.open_find();
        }
        if let Some(find) = &mut self.tabs_state.search_state.find {
            find.field.set_text(query);
            if select_all {
                find.field.select_all();
            } else {
                find.field.set_caret(query.len(), false);
            }
            find.field.remember();
        }
        self.record_search_history(query);
        self.ime.field_preedit.clear();
        self.set_focus(Focus::Find);
        self.reset_blink();
        self.recompute_find();
        self.request_redraw();
    }

    /// 以当前选区内容作为关键字打开查找条并搜索（`⌘E`）。
    pub(super) fn open_find_with_selection(&mut self) {
        let Some(tab) = self.tabs_state.tabs.get(self.tabs_state.active) else {
            return;
        };
        let Ok(Some(selected)) = self.selected_text_for(tab, false) else {
            return;
        };
        let query = selected.trim_matches(['\r', '\n']);
        if query.is_empty() {
            return;
        }
        self.apply_find_query(query, true);
    }

    /// 从搜索历史下拉菜单选择第 `index` 条历史词并立即执行查找。
    pub(super) fn pick_search_history(&mut self, index: usize) {
        let Some(query) = self.tabs_state.search_state.shared_history.search_history.get(index).cloned() else {
            return;
        };
        self.apply_find_query(&query, false);
    }

    /// 清空全部终端搜索历史并同步到所有窗口与 `state.json`。
    pub(super) fn clear_search_history(&mut self) {
        if self.tabs_state.search_state.shared_history.search_history.is_empty() {
            return;
        }
        self.tabs_state.search_state.shared_history.search_history.clear();
        if let Some(find) = &mut self.tabs_state.search_state.find {
            find.field.set_history(std::iter::empty());
        }
        self.notify_settings_changed();
        self.request_redraw();
    }

    /// 采用其他窗口广播过来的搜索历史。
    pub(crate) fn adopt_search_history(&mut self, history: Vec<String>) {
        self.tabs_state.search_state.shared_history.search_history = history;
        self.sync_find_field_history();
        self.request_redraw();
    }

    fn sync_find_field_history(&mut self) {
        if let Some(find) = &mut self.tabs_state.search_state.find
            && !find.field.recalling()
        {
            find.field
                .set_history(self.tabs_state.search_state.shared_history.search_history.iter().rev().cloned());
        }
    }

    /// 重新计算查找条的全部匹配，但尽量保留当前高亮命中的绝对坐标（用于异步历史回传完毕）。
    pub(super) fn recompute_find_preserve_current(&mut self) {
        let prev = self
            .tabs_state.search_state.find
            .as_ref()
            .and_then(|f| f.current.and_then(|i| f.matches.get(i)).copied());
        self.restart_find();
        if let Some(find) = &mut self.tabs_state.search_state.find {
            find.restore_match = prev;
        }
        let _ = self.continue_find(FIRST_FIND_SLICE);
        self.request_redraw();
    }

    /// 重新计算查找条的全部匹配（先跑 3ms 初始时间片，剩余部分在后续事件循环增量扫描）。
    pub(super) fn recompute_find(&mut self) {
        self.restart_find();
        let _ = self.continue_find(FIRST_FIND_SLICE);
        self.request_redraw();
    }

    pub(super) fn restart_find(&mut self) {
        let Some(find) = &mut self.tabs_state.search_state.find else {
            return;
        };
        let query = find.field.text();
        find.matches.clear();
        find.current = None;
        find.restore_match = None;
        find.invalid = false;
        find.matcher = None;
        find.scan = None;
        find.stale = false;
        find.refreshed = None;
        if query.is_empty() {
            return;
        }
        match TextSearch::new(
            query,
            find.case_sensitive,
            find.whole_word,
            find.regex,
        ) {
            Ok(m) => {
                find.matcher = Some(m);
                let bounds = self
                    .tabs_state.tabs
                    .iter()
                    .flat_map(|t| t.panes())
                    .find(|p| p.id == find.tab)
                    .map(|p| p.history);
                if let Some((hist_start, hist_end)) = bounds {
                    find.chunks.retain(|(s, c)| *s + c.len() as u64 > hist_start);
                    find.scan = Some(hist_start);
                    find.immutable_end = hist_end;
                }
            }
            Err(_) => {
                find.invalid = true;
            }
        }
    }

    /// 终端持续输出后的增量刷新：保留尚未滚出的历史匹配，仅重扫尾部可变化行。
    fn refresh_find_tail(&mut self) -> bool {
        let Some(find) = &mut self.tabs_state.search_state.find else {
            return false;
        };
        if find.matcher.is_none() {
            return false;
        }
        let Some((hist_start, hist_end)) = self
            .tabs_state.tabs
            .iter()
            .flat_map(|t| t.panes())
            .find(|p| p.id == find.tab)
            .map(|p| p.history)
        else {
            find.scan = None;
            return false;
        };
        find.chunks.retain(|(s, c)| *s + c.len() as u64 > hist_start);
        let cutoff = find.immutable_end.min(hist_end).max(hist_start);
        let before_len = find.matches.len();
        let prev_cur_line = find
            .current
            .and_then(|i| find.matches.get(i))
            .map(|(s, _)| s.line);

        let drop_head = find.matches.partition_point(|(s, _)| s.line < hist_start);
        if drop_head > 0 {
            find.matches.drain(..drop_head);
        }
        let keep_tail = find.matches.partition_point(|(s, _)| s.line < cutoff);
        find.matches.truncate(keep_tail);
        if let Some(cur) = find.current {
            if prev_cur_line.is_some_and(|l| l < hist_start || l >= cutoff)
                || cur < drop_head
                || cur - drop_head >= find.matches.len()
            {
                find.current = None;
            } else {
                find.current = Some(cur - drop_head);
            }
        }
        find.scan = Some(cutoff);
        find.immutable_end = hist_end;
        find.matches.len() != before_len
    }

    pub(super) fn continue_find(&mut self, budget: Duration) -> (bool, bool) {
        let Some(find) = self.tabs_state.search_state.find.as_mut() else {
            return (false, false);
        };
        if find.scan.is_none() || find.matcher.is_none() {
            return (false, false);
        }
        let tab_id = find.tab;
        let Some(tab) = self
            .tabs_state.tabs
            .iter()
            .flat_map(|t| t.panes())
            .find(|p| p.id == tab_id)
        else {
            find.scan = None;
            return (false, false);
        };
        let hist_start = tab.history.0;
        let hist_end = tab.history.1;
        let total_end = hist_end + tab.rows.len() as u64;
        let Some(matcher) = &find.matcher else {
            find.scan = None;
            return (false, false);
        };
        let mut cursor = find.scan.unwrap_or(hist_start).max(hist_start);
        let start_time = Instant::now();
        let prev_len = find.matches.len();

        while cursor < hist_end {
            let chunk_idx = find
                .chunks
                .partition_point(|(s, c)| *s + c.len() as u64 <= cursor);
            let Some(&(c_start, ref chunk)) = find.chunks.get(chunk_idx) else {
                cursor = hist_end;
                break;
            };
            if chunk.is_empty() {
                cursor = hist_end;
                break;
            }
            if cursor < c_start {
                cursor = c_start;
            }
            if cursor >= hist_end {
                cursor = hist_end;
                break;
            }
            let end_in_chunk = (hist_end - c_start).min(chunk.len() as u64) as usize;
            let mut idx = (cursor - c_start) as usize;
            while idx < end_in_chunk {
                let line = c_start + idx as u64;
                let text = &chunk[idx].0;
                for (a, b) in matcher.find_all(text) {
                    find.matches.push((
                        Point {
                            line,
                            col: col_at(text, a),
                        },
                        Point {
                            line,
                            col: col_at(text, b),
                        },
                    ));
                }
                idx += 1;
                cursor = line + 1;
                if idx & 63 == 0 && start_time.elapsed() >= budget {
                    find.scan = Some(cursor);
                    return (find.matches.len() != prev_len, true);
                }
            }
        }

        while cursor < total_end {
            let r = (cursor - hist_end) as usize;
            let Some(row) = tab.rows.get(r) else {
                break;
            };
            let text = logical_text(row);
            for (a, b) in matcher.find_all(text) {
                find.matches.push((
                    Point {
                        line: cursor,
                        col: col_at(text, a),
                    },
                    Point {
                        line: cursor,
                        col: col_at(text, b),
                    },
                ));
            }
            cursor += 1;
            if r & 63 == 63 && start_time.elapsed() >= budget {
                find.scan = Some(cursor);
                return (find.matches.len() != prev_len, true);
            }
        }

        find.scan = None;
        if let Some(target) = find.restore_match.take()
            && let Some(pos) = find.matches.iter().position(|&m| m == target)
        {
            find.current = Some(pos);
            return (find.matches.len() != prev_len, false);
        }
        let should_reveal = find.current.is_none() && !find.matches.is_empty();
        if should_reveal {
            find.current = Some(find.matches.len() - 1);
        }
        let changed = find.matches.len() != prev_len || should_reveal;
        if should_reveal {
            self.reveal_find_match();
        }
        (changed, false)
    }

    /// 推进一次增量查找切片；返回 `(界面是否需要重绘, 是否仍有待继续扫描的切片)`。
    pub(super) fn find_tick(&mut self) -> (bool, bool) {
        let Some(find) = &mut self.tabs_state.search_state.find else {
            return (false, false);
        };
        if find.scan.is_some() {
            return self.continue_find(FIND_SLICE);
        }
        if find.stale && find.refreshed.is_none_or(|t| t.elapsed() >= FIND_REFRESH) {
            find.stale = false;
            find.refreshed = Some(Instant::now());
            let trimmed = self.refresh_find_tail();
            let (scanned, more) = self.continue_find(FIND_SLICE);
            return (trimmed || scanned, more);
        }
        (false, false)
    }

    /// 切换上一处（`older`）或下一处匹配。
    pub(super) fn step_find(&mut self, older: bool) {
        self.remember_current_find();
        let Some(find) = &mut self.tabs_state.search_state.find else {
            return;
        };
        let n = find.matches.len();
        if n == 0 {
            return;
        }
        find.current = Some(match find.current {
            Some(i) if older => (i + n - 1) % n,
            Some(i) => (i + 1) % n,
            None => n - 1,
        });
        self.reveal_find_match();
    }

    pub(super) fn reveal_find_match(&mut self) {
        let Some((tab_id, start, end)) = self.tabs_state.search_state.find.as_ref().and_then(|f| {
            let (s, e) = f.current.and_then(|i| f.matches.get(i)).copied()?;
            Some((f.tab, s, e))
        }) else {
            return;
        };
        self.pointer.rect_select = None;
        if let Some(tab) = self.pane_by_id_mut(tab_id) {
            tab.selection = Some(Selection {
                anchor: start,
                head: end,
                unit: Unit::Char,
            });
            tab.reveal(start.line);
        }
        self.clear_find_bar(tab_id, start, end);
        self.fetch_missing_history_for(tab_id);
        self.request_redraw();
    }

    /// 若当前高亮命中被窗格右上角查找条遮挡，向下滚动留出空间。
    pub(super) fn clear_find_bar(&mut self, tab_id: u16, start: Point, end: Point) {
        let Some(bar) = self.find_bar_rect() else {
            return;
        };
        let Some(card) = self.pane_rect_by_id(tab_id) else {
            return;
        };
        let grid = self.grid_rect_for(card);
        let lh = self.theme_state.fonts.terminal_line_height;
        let cell = self.theme_state.metrics.terminal_cell;
        let delta = {
            let Some(tab) = self.pane_by_id(tab_id) else {
                return;
            };
            let (first, cut) = tab.viewport();
            let origin = grid.y - cut * lh;
            let display = tab.display_of(start.line);
            let y = origin + display.saturating_sub(first) as f32 * lh;
            let right_col = if end.line > start.line {
                usize::from(tab.size.cols)
            } else {
                end.col
            };
            let right = grid.x + right_col as f32 * cell;
            if display >= first && y < bar.bottom() && right > bar.x {
                Some(f64::from(((bar.bottom() - y) / lh.max(1.0)).ceil()))
            } else {
                None
            }
        };
        if let Some(delta) = delta
            && let Some(tab) = self.pane_by_id_mut(tab_id)
        {
            let (pos, _) = tab.scroll_position();
            tab.set_scroll_position(pos + delta);
        }
    }

    /// 打开跨标签 / 跨窗格全局查找浮层（`⇧⌘F`）。
    pub(super) fn open_global_find(&mut self) {
        self.stash_inline_agent_for_switch();
        self.tabs_state.search_state.command_palette = None;
        self.tabs_state.search_state.command_palette_leaving = None;
        if self.tabs_state.agent_panel.pending_payload.is_some() {
            self.cancel_agent_pick();
        }
        let selected_query = self
            .tabs_state.tabs
            .get(self.tabs_state.active)
            .and_then(|tab| self.selected_text_for(tab, false).ok().flatten())
            .map(|s| s.trim_matches(['\r', '\n']).to_owned())
            .filter(|s| !s.is_empty() && !s.contains('\n'));

        if self.tabs_state.search_state.global_find.is_none() {
            let mut field = TextField::default();
            field.set_history(self.tabs_state.search_state.shared_history.search_history.iter().rev().cloned());
            if let Some(q) = &selected_query {
                field.set_text(q);
                field.select_all();
                self.record_search_history(q);
            }
            let animations = self.animations_enabled();
            self.tabs_state.search_state.global_find_leaving = None;
            self.runtime_caches.render_cache.scrollbars
                .reset_target(geometry::ScrollbarTarget::GlobalFind, false, animations);
            self.tabs_state.search_state.global_find = Some(Box::new(GlobalFindState {
                field,
                case_sensitive: false,
                whole_word: false,
                regex: false,
                invalid: false,
                hits: Vec::new(),
                selected: 0,
                scroll: 0,
                scroll_acc: 0.0,
                motion: ui_state::CardMotion::new(),
            }));
        } else {
            if let Some(gf) = &mut self.tabs_state.search_state.global_find {
                if let Some(q) = &selected_query {
                    gf.field.set_text(q);
                }
                gf.field.select_all();
            }
            if let Some(q) = &selected_query {
                self.record_search_history(q);
            }
        }
        self.ime.preedit.clear();
        self.ime.preedit_cursor = None;
        self.ime.field_preedit.clear();
        self.set_focus(Focus::GlobalFind);
        self.reset_blink();
        self.recompute_global_find();
        self.request_redraw();
    }

    /// 关闭跨标签 / 跨窗格全局查找浮层并记忆非空搜索词。
    pub(super) fn close_global_find(&mut self) {
        if let Some(mut gf) = self.tabs_state.search_state.global_find.take() {
            gf.field.remember();
            let query = gf.field.text().to_owned();
            self.record_search_history(&query);
            self.tabs_state.search_state.global_find_leaving =
                gf.motion.into_ghost(self.animations_enabled());
        }
        self.ime.field_preedit.clear();
        self.settle_focus();
        self.restore_inline_agent_for_active_pane();
        self.request_redraw();
    }

    /// 重新扫描当前窗口全部标签页与全部窗格的已缓存行，刷新全局查找命中列表。
    pub(super) fn recompute_global_find(&mut self) {
        let Some((query, case_sensitive, whole_word, regex)) = self
            .tabs_state.search_state.global_find
            .as_ref()
            .map(|gf| (gf.field.text().to_owned(), gf.case_sensitive, gf.whole_word, gf.regex))
        else {
            return;
        };
        let result = collect_global_find_hits(
            &self.tabs_state.tabs,
            &query,
            case_sensitive,
            whole_word,
            regex,
            GLOBAL_FIND_MAX_PER_PANE,
            GLOBAL_FIND_MAX_TOTAL,
        );
        if let Some(gf) = &mut self.tabs_state.search_state.global_find {
            gf.selected = 0;
            gf.scroll = 0;
            gf.scroll_acc = 0.0;
            match result {
                Ok(hits) => {
                    gf.invalid = false;
                    gf.hits = hits;
                }
                Err(()) => {
                    gf.invalid = true;
                    gf.hits.clear();
                }
            }
        }
        self.request_redraw();
    }

    /// 跳转到第 `idx` 条全局查找命中结果：激活标签、聚焦窗格、定位行、同步单窗格查找条并关闭浮层。
    pub(super) fn jump_to_global_find_hit(&mut self, idx: usize) {
        let Some((hit, query, case_sensitive, whole_word, regex)) =
            self.tabs_state.search_state.global_find.as_ref().and_then(|gf| {
                let hit = gf.hits.get(idx)?.clone();
                Some((
                    hit,
                    gf.field.text().to_owned(),
                    gf.case_sensitive,
                    gf.whole_word,
                    gf.regex,
                ))
            })
        else {
            return;
        };
        self.close_global_find();
        let Some(tab_idx) = self.tab_index_for_pane(hit.pane_id) else {
            return;
        };
        self.activate_tab(tab_idx);
        if let Some(at) = self.tabs_state.tabs.get(tab_idx).and_then(|t| t.pane_index(hit.pane_id)) {
            self.focus_pane(at);
        }
        let start = Point {
            line: hit.line_no,
            col: hit.start_col,
        };
        let end = Point {
            line: hit.line_no,
            col: hit.end_col,
        };
        self.pointer.rect_select = None;
        self.mark_pane_seen(hit.pane_id);
        if let Some(pane) = self.pane_by_id_mut(hit.pane_id) {
            pane.reveal(hit.line_no);
            pane.selection = Some(Selection {
                anchor: start,
                head: end,
                unit: Unit::Char,
            });
        }
        if !query.is_empty() {
            self.open_find();
            if let Some(find) = &mut self.tabs_state.search_state.find {
                find.case_sensitive = case_sensitive;
                find.whole_word = whole_word;
                find.regex = regex;
                find.field.set_text(&query);
                find.field.set_caret(query.len(), false);
                find.field.remember();
            }
            self.restart_find();
            if let Some(find) = &mut self.tabs_state.search_state.find {
                find.restore_match = Some((start, end));
            }
            let _ = self.continue_find(FIRST_FIND_SLICE);
            if let Some(pane) = self.pane_by_id_mut(hit.pane_id) {
                pane.reveal(hit.line_no);
            }
            self.clear_find_bar(hit.pane_id, start, end);
            self.set_focus(Focus::Terminal);
        }
        self.fetch_missing_history_for(hit.pane_id);
        self.request_redraw();
    }
}

/// 单窗格在全局查找中保留的最大命中条数。
pub(crate) const GLOBAL_FIND_MAX_PER_PANE: usize = 50;
/// 全局查找汇总列表的最大命中条数。
pub(crate) const GLOBAL_FIND_MAX_TOTAL: usize = 300;
/// 全局查找浮层列表一次最多展示的结果行数。
pub(crate) const GLOBAL_FIND_VISIBLE_ROWS: usize = 8;

/// 扫描全部标签页与窗格的已缓存行（由新到旧），返回全局命中列表；正则非法时返回 `Err(())`。
pub(crate) fn collect_global_find_hits(
    tabs: &[TermTab],
    query: &str,
    case_sensitive: bool,
    whole_word: bool,
    regex: bool,
    max_per_pane: usize,
    max_total: usize,
) -> Result<Vec<GlobalFindHit>, ()> {
    if query.is_empty() || max_per_pane == 0 || max_total == 0 {
        return Ok(Vec::new());
    }
    let matcher = TextSearch::new(query, case_sensitive, whole_word, regex).map_err(|_| ())?;
    let mut hits = Vec::new();
    for (tab_idx, root_tab) in tabs.iter().enumerate() {
        let tab_label = root_tab.label().to_owned();
        for pane in root_tab.split_order() {
            let mut pane_hits = 0usize;
            let start_line = pane.history.0;
            let end_line = pane.history.1 + pane.rows.len() as u64;
            for line_no in (start_line..end_line).rev() {
                let Some(line) = pane.line(line_no) else {
                    continue;
                };
                let text = logical_text(line);
                if text.is_empty() {
                    continue;
                }
                let preview = text.trim().to_owned();
                for (a, b) in matcher.find_all(text) {
                    hits.push(GlobalFindHit {
                        tab_idx,
                        pane_id: pane.id,
                        tab_label: tab_label.clone(),
                        line_no,
                        start_col: col_at(text, a),
                        end_col: col_at(text, b),
                        preview: preview.clone(),
                    });
                    pane_hits += 1;
                    if pane_hits >= max_per_pane || hits.len() >= max_total {
                        break;
                    }
                }
                if pane_hits >= max_per_pane || hits.len() >= max_total {
                    break;
                }
            }
            if hits.len() >= max_total {
                return Ok(hits);
            }
        }
    }
    Ok(hits)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::terminal::put_group;
    use winc_pty::protocol::{Line, Size};

    fn make_pane(id: u16, name: &str, history_lines: &[&str], screen_lines: &[&str]) -> TermTab {
        let size = Size {
            cols: 80,
            rows: screen_lines.len().max(1) as u16,
            width: 640,
            height: 320,
        };
        let mut tab = TermTab::new(id, size);
        tab.name = name.to_owned();
        if !history_lines.is_empty() {
            tab.history = (0, history_lines.len() as u64);
            let hist: Vec<Line> = history_lines
                .iter()
                .map(|s| Line {
                    text: (*s).to_owned(),
                    ..Line::default()
                })
                .collect();
            tab.store_history(0, hist);
        }
        tab.rows = screen_lines
            .iter()
            .map(|s| Line {
                text: (*s).to_owned(),
                ..Line::default()
            })
            .collect();
        tab
    }

    #[test]
    fn global_find_across_tabs_and_panes() {
        let tab0 = make_pane(1, "api", &["booting server"], &["ERROR: bind failed", "ready"]);
        let pane2 = make_pane(2, "", &[], &["error: timeout in worker"]);
        let tab1 = make_pane(3, "web", &["compiled ok"], &["Warning: Error boundary missing"]);

        let mut tabs = vec![tab1];
        put_group(&mut tabs, 0, vec![tab0, pane2], 0);
        let hits = collect_global_find_hits(&tabs, "error", false, false, false, 50, 300)
            .expect("valid query");
        assert_eq!(hits.len(), 3);
        assert_eq!(hits[0].tab_idx, 0);
        assert_eq!(hits[0].pane_id, 1);
        assert_eq!(hits[0].tab_label, "api");
        assert_eq!(hits[0].line_no, 1);
        assert_eq!(hits[1].pane_id, 2);
        assert_eq!(hits[2].tab_idx, 1);
        assert_eq!(hits[2].pane_id, 3);
        assert_eq!(hits[2].tab_label, "web");

        // Case-sensitive search only hits exact lowercase match in pane 2.
        let exact = collect_global_find_hits(&tabs, "error", true, false, false, 50, 300)
            .expect("valid case-sensitive query");
        assert_eq!(exact.len(), 1);
        assert_eq!(exact[0].pane_id, 2);
    }

    #[test]
    fn global_find_respects_per_pane_and_total_caps() {
        let many: Vec<String> = (0..70).map(|i| format!("needle line {i}")).collect();
        let refs: Vec<&str> = many.iter().map(String::as_str).collect();
        let p1 = make_pane(1, "t1", &[], &refs);
        let tabs_one = [p1];
        let capped_pane =
            collect_global_find_hits(&tabs_one, "needle", false, false, false, 50, 300)
                .expect("valid query");
        assert_eq!(capped_pane.len(), 50);

        let many_tabs: Vec<TermTab> = (1..=8)
            .map(|id| make_pane(id, &format!("tab-{id}"), &[], &refs))
            .collect();
        let capped_total =
            collect_global_find_hits(&many_tabs, "needle", false, false, false, 50, 300)
                .expect("valid query");
        assert_eq!(capped_total.len(), 300);
    }

    #[test]
    fn global_find_handles_invalid_regex_and_empty_query() {
        let tab = make_pane(1, "t", &[], &["hello"]);
        let tabs = [tab];
        assert!(
            collect_global_find_hits(&tabs, "[", false, false, true, 50, 300).is_err(),
            "unclosed regex bracket must return Err"
        );
        let empty = collect_global_find_hits(&tabs, "", false, false, false, 50, 300)
            .expect("empty query succeeds");
        assert!(empty.is_empty());
    }
}
