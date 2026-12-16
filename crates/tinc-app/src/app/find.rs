//! 终端内查找条状态、增量历史搜索与匹配跳转。

use super::*;

impl TincApp {
    /// 打开查找条（`⌘F`）。
    pub(super) fn open_find(&mut self) {
        if self.agent_panel.pending_payload.is_some() {
            self.cancel_agent_pick();
        }
        let Some(tab) = self.tabs.get(self.active) else {
            return;
        };
        let (id, history) = (tab.id, tab.history);
        if self.find.as_ref().is_none_or(|f| f.tab != id) {
            let loaded = history.0 >= history.1;
            let mut field = TextField::default();
            field.set_history(self.search_history.iter().rev().cloned());
            self.find = Some(TermFind {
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
            });
            if !loaded {
                self.request_history(id, history, ReqKind::Find);
            }
        }
        if self.find_bar_rect().is_none() {
            self.find = None;
            self.requests.retain(|_, &mut (_, k)| k != ReqKind::Find);
            self.settle_focus();
            self.show_notice_level(
                NoticeLevel::Info,
                crate::i18n::tr("当前窗格过窄，无法显示查找条", "Pane too narrow to show find bar")
                    .to_owned(),
            );
            return;
        }
        if let Some(find) = &mut self.find {
            if !find.field.recalling() {
                find.field
                    .set_history(self.search_history.iter().rev().cloned());
            }
            find.field.select_all();
        }
        self.preedit.clear();
        self.preedit_cursor = None;
        self.ime.field_preedit.clear();
        self.set_focus(Focus::Find);
        self.reset_blink();
        self.recompute_find();
        self.request_redraw();
    }

    /// 关闭查找条。
    pub(super) fn close_find(&mut self) {
        self.remember_current_find();
        self.find = None;
        self.ime.field_preedit.clear();
        self.requests.retain(|_, &mut (_, k)| k != ReqKind::Find);
        self.settle_focus();
        self.request_redraw();
    }

    /// 把当前查找框中的非空搜索词记入历史并同步持久化。
    pub(super) fn remember_current_find(&mut self) {
        let Some(query) = self.find.as_mut().map(|f| {
            f.field.remember();
            f.field.text().to_owned()
        }) else {
            return;
        };
        self.record_search_history(&query);
    }

    /// 记录非空搜索词到共享历史，同步到查找框并通知外壳持久化。
    pub(super) fn record_search_history(&mut self, query: &str) {
        if !state::remember_search_in(&mut self.search_history, query) {
            return;
        }
        self.sync_find_field_history();
        (self.notify_search_history)();
    }

    /// 以指定关键字打开或更新查找条并立即刷新匹配结果。
    fn apply_find_query(&mut self, query: &str, select_all: bool) {
        if self.find.is_none() {
            self.open_find();
        }
        if let Some(find) = &mut self.find {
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
        let Some(tab) = self.tabs.get(self.active) else {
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
        let Some(query) = self.search_history.get(index).cloned() else {
            return;
        };
        self.apply_find_query(&query, false);
    }

    /// 清空全部终端搜索历史并同步到所有窗口与 `state.json`。
    pub(super) fn clear_search_history(&mut self) {
        if self.search_history.is_empty() {
            return;
        }
        self.search_history.clear();
        if let Some(find) = &mut self.find {
            find.field.set_history(std::iter::empty());
        }
        (self.notify_search_history)();
        self.request_redraw();
    }

    /// 采用其他窗口广播过来的搜索历史。
    pub(crate) fn adopt_search_history(&mut self, history: Vec<String>) {
        self.search_history = history;
        self.sync_find_field_history();
        self.request_redraw();
    }

    fn sync_find_field_history(&mut self) {
        if let Some(find) = &mut self.find
            && !find.field.recalling()
        {
            find.field
                .set_history(self.search_history.iter().rev().cloned());
        }
    }

    /// 重新计算查找条的全部匹配，但尽量保留当前高亮命中的绝对坐标（用于异步历史回传完毕）。
    pub(super) fn recompute_find_preserve_current(&mut self) {
        let prev = self
            .find
            .as_ref()
            .and_then(|f| f.current.and_then(|i| f.matches.get(i)).copied());
        self.restart_find();
        if let Some(find) = &mut self.find {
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
        let Some(find) = &mut self.find else {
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
                    .tabs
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
        let Some(find) = &mut self.find else {
            return false;
        };
        if find.matcher.is_none() {
            return false;
        }
        let Some((hist_start, hist_end)) = self
            .tabs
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
        let Some(find) = self.find.as_mut() else {
            return (false, false);
        };
        if find.scan.is_none() || find.matcher.is_none() {
            return (false, false);
        }
        let tab_id = find.tab;
        let Some(tab) = self
            .tabs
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
        let Some(find) = &mut self.find else {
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
        let Some(find) = &mut self.find else {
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
        let Some((tab_id, start, end)) = self.find.as_ref().and_then(|f| {
            let (s, e) = f.current.and_then(|i| f.matches.get(i)).copied()?;
            Some((f.tab, s, e))
        }) else {
            return;
        };
        self.rect_select = None;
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
        let grid = Self::grid_rect_for(card);
        let lh = self.fonts.terminal_line_height;
        let cell = self.metrics.terminal_cell;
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
}
