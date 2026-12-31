//! 终端 OSC 8 超链接、纯文本网址与本地文件路径检测及系统/编辑器打开。

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

use super::*;

const LOCAL_LINK_CACHE_TTL: Duration = Duration::from_secs(5);
const LOCAL_LINK_CACHE_CAP: usize = 256;

type LinkCacheKey = (String, Vec<u8>);
type LinkCacheVal = Option<(PathBuf, bool)>;

struct LinkProbeReq {
    raw: String,
    cwd: Vec<u8>,
    wake: Arc<dyn Fn() + Send + Sync>,
}

static LOCAL_LINK_CACHE: OnceLock<Mutex<HashMap<LinkCacheKey, (Instant, LinkCacheVal)>>> =
    OnceLock::new();
static LINK_PROBE_IN_FLIGHT: OnceLock<Mutex<HashSet<LinkCacheKey>>> = OnceLock::new();
static LINK_PROBE_WORKER: crate::worker::QueueWorker<crate::worker::LatestSlot<LinkProbeReq>> =
    crate::worker::QueueWorker::new("tinc-link-probe", run_link_probe);
static LINK_PROBE_GEN: AtomicU64 = AtomicU64::new(0);

fn link_cache() -> &'static Mutex<HashMap<LinkCacheKey, (Instant, LinkCacheVal)>> {
    LOCAL_LINK_CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn link_in_flight() -> &'static Mutex<HashSet<LinkCacheKey>> {
    LINK_PROBE_IN_FLIGHT.get_or_init(|| Mutex::new(HashSet::new()))
}

fn run_link_probe(req: LinkProbeReq) {
    let resolved = resolve_local_candidate(&req.raw, &req.cwd).map(|p| {
        let is_file = p.is_file();
        (p, is_file)
    });
    let key = (req.raw, req.cwd);
    {
        let mut cache = link_cache().lock().unwrap_or_else(|e| e.into_inner());
        if cache.len() >= LOCAL_LINK_CACHE_CAP {
            let now = Instant::now();
            cache.retain(|_, (at, _)| now.duration_since(*at) < LOCAL_LINK_CACHE_TTL);
            if cache.len() >= LOCAL_LINK_CACHE_CAP {
                cache.clear();
            }
        }
        cache.insert(key.clone(), (Instant::now(), resolved));
    }
    link_in_flight()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&key);
    LINK_PROBE_GEN.fetch_add(1, Ordering::Release);
    (req.wake)();
}

fn enqueue_link_probe(raw: String, cwd: Vec<u8>, wake: Arc<dyn Fn() + Send + Sync>) {
    let key = (raw.clone(), cwd.clone());
    {
        let mut inflight = link_in_flight().lock().unwrap_or_else(|e| e.into_inner());
        if !inflight.insert(key.clone()) {
            return;
        }
    }
    // 最新覆盖语义：鼠标快速划过多条路径时只保留最新一条待探测，释放被覆盖旧项的 in-flight 标记。
    let Some(replaced) =
        LINK_PROBE_WORKER.update(|slot| slot.replace(LinkProbeReq { raw, cwd, wake }))
    else {
        link_in_flight()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&key);
        return;
    };
    if let Some(old) = replaced {
        link_in_flight()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&(old.raw, old.cwd));
    }
}

/// 返回当前进程级后台链接探测完成代数（由各窗口独立比对，避免多窗口竞态丢失）。
pub(super) fn link_probe_gen() -> u64 {
    LINK_PROBE_GEN.load(Ordering::Acquire)
}

fn line_cell_width(line: &winc_pty::protocol::Line) -> usize {
    winc_pty::width::cells(&line.text)
        .map(|(_, w)| w)
        .sum()
}

/// 将链接目标转换为可复制文本。
pub(super) fn copy_link_text(target: &LinkTarget) -> String {
    match target {
        LinkTarget::Url(uri) => uri.clone(),
        LinkTarget::LocalPath { path, .. } => path.to_string_lossy().into_owned(),
        LinkTarget::RemotePath { path, .. } => path.clone(),
    }
}

impl TincApp {
    /// 当鼠标在同一终端格内移动且修饰键未变时直接复用上次 `hover_link`，避免重复扫描。
    pub(super) fn link_at_cached(&mut self, x: f32, y: f32) -> Option<HoveredLink> {
        let link_mod = if cfg!(target_os = "macos") {
            self.pointer.input_state.modifiers.super_key()
        } else {
            self.pointer.input_state.modifiers.control_key()
        };
        if !link_mod
            || self.settings.open
            || self.window_host.confirm.is_some()
            || self.in_agent_sidebar(x, y)
        {
            self.tabs_state.header_state.hover_state.hover_link_key = None;
            return None;
        }
        let (tab, pane_rect) = self.pane_and_rect_at(x, y)?;
        let grid = self.grid_rect_for(pane_rect);
        if !grid.contains(x, y) {
            self.tabs_state.header_state.hover_state.hover_link_key = None;
            return None;
        }
        let lh = self.theme_state.fonts.terminal_line_height;
        let (first, cut) = tab.viewport();
        let origin = grid.y - cut * lh;
        let row_offset = ((y - origin) / lh).floor().max(0.0) as u64;
        let Some(ViewRow::Line(line_no)) = tab.row_at(first + row_offset) else {
            self.tabs_state.header_state.hover_state.hover_link_key = None;
            return None;
        };
        let col = ((x - grid.x) / self.theme_state.metrics.terminal_cell).floor().max(0.0) as usize;
        let key = (tab.id, line_no, col, link_mod);
        if self.tabs_state.header_state.hover_state.hover_link_key == Some(key) {
            return self.tabs_state.header_state.hover_state.hover_link.clone();
        }
        let link = self.link_at_cell(tab, line_no, col, false);
        self.tabs_state.header_state.hover_state.hover_link_key = Some(key);
        link
    }

    /// 后台本地路径探测完成后刷新当前光标位置的悬停链接。
    pub(super) fn refresh_hover_link(&mut self) -> bool {
        if self.settings.open
            || self.window_host.confirm.is_some()
            || !matches!(self.pointer.drag, Drag::None)
            || self.tabs_state.header_state.hover_state.hover.is_some()
            || self.tabs_state.header_state.hover_state.hover_split.is_some()
            || self.tabs_state.header_state.hover_state.hover_sticky
            || self.tabs_state.header_state.hover_state.hover_band.is_some()
            || self.in_agent_sidebar(self.pointer.input_state.mouse.0, self.pointer.input_state.mouse.1)
        {
            return false;
        }
        self.tabs_state.header_state.hover_state.hover_link_key = None;
        let (x, y) = self.pointer.input_state.mouse;
        let link = self.link_at_cached(x, y);
        if link != self.tabs_state.header_state.hover_state.hover_link {
            self.tabs_state.header_state.hover_state.hover_link = link;
            self.update_cursor_icon();
            return true;
        }
        false
    }

    /// 检测按住 `⌘` 时鼠标位置是否命中 OSC 8 超链接或纯文本网址（支持折行多段与非活动分屏）。
    pub(super) fn link_at(&self, x: f32, y: f32) -> Option<HoveredLink> {
        let link_mod = if cfg!(target_os = "macos") {
            self.pointer.input_state.modifiers.super_key()
        } else {
            self.pointer.input_state.modifiers.control_key()
        };
        if !link_mod {
            return None;
        }
        self.link_at_point(x, y, false)
    }

    /// 右键菜单探测链接：不要求按住修饰键；本地路径首次命中也允许同步解析。
    pub(super) fn link_at_for_context_menu(&self, x: f32, y: f32) -> Option<HoveredLink> {
        self.link_at_point(x, y, true)
    }

    pub(super) fn link_at_point(
        &self,
        x: f32,
        y: f32,
        sync_local_resolve: bool,
    ) -> Option<HoveredLink> {
        if self.settings.open
            || self.window_host.confirm.is_some()
            || self.in_agent_sidebar(x, y)
        {
            return None;
        }
        let (tab, pane_rect) = self.pane_and_rect_at(x, y)?;
        let grid = self.grid_rect_for(pane_rect);
        if !grid.contains(x, y) {
            return None;
        }
        let lh = self.theme_state.fonts.terminal_line_height;
        let (first, cut) = tab.viewport();
        let origin = grid.y - cut * lh;
        let row_offset = ((y - origin) / lh).floor().max(0.0) as u64;
        let ViewRow::Line(line_no) = tab.row_at(first + row_offset)? else {
            return None;
        };
        let col = ((x - grid.x) / self.theme_state.metrics.terminal_cell).floor().max(0.0) as usize;
        self.link_at_cell(tab, line_no, col, sync_local_resolve)
    }

    fn link_at_cell(
        &self,
        tab: &TermTab,
        line_no: u64,
        col: usize,
        sync_local_resolve: bool,
    ) -> Option<HoveredLink> {
        let line = tab.line(line_no)?;

        // 1. 优先匹配 OSC 8 超链接。
        let mut link_id = 0u16;
        for (i, run) in line.runs.iter().enumerate() {
            let run_start = usize::from(run.start);
            let run_end = line
                .runs
                .get(i + 1)
                .map_or(usize::from(tab.size.cols), |next| usize::from(next.start));
            if col >= run_start && col < run_end {
                link_id = run.style.link;
                break;
            }
        }
        let (first_line, last_line) = tab.logical_rows(line_no);
        if link_id != 0
            && let Some(uri) = tab.link(link_id).cloned()
        {
            let mut spans = Vec::new();
            for l in first_line..=last_line {
                let Some(row) = tab.line(l) else { continue };
                let mut s = usize::MAX;
                let mut e = 0usize;
                for (i, run) in row.runs.iter().enumerate() {
                    if run.style.link == link_id {
                        s = s.min(usize::from(run.start));
                        let next = row
                            .runs
                            .get(i + 1)
                            .map_or(usize::from(tab.size.cols), |n| usize::from(n.start));
                        e = e.max(next);
                    }
                }
                if s < e {
                    spans.push((l, s, e));
                }
            }
            if !spans.is_empty() {
                return Some(HoveredLink {
                    tab: tab.id,
                    spans,
                    label: uri.clone(),
                    target: LinkTarget::Url(uri),
                });
            }
        }

        // 2. 回退到纯文本网址识别（支持跨软换行折行）。
        let mut group_lines = Vec::new();
        let mut group_nos = Vec::new();
        let mut hit_idx = None;
        for l in first_line..=last_line {
            if let Some(row) = tab.line(l) {
                if l == line_no {
                    hit_idx = Some(group_lines.len());
                }
                group_lines.push(row);
                group_nos.push(l);
            }
        }
        let hit_idx = hit_idx?;
        if let Some((hit_s, hit_e, uri)) = terminal::locate::url_across(&group_lines, hit_idx, col) {
            let spans = expand_wrapped_spans(
                &group_lines,
                &group_nos,
                hit_idx,
                hit_s,
                hit_e,
                |idx, c| {
                    terminal::locate::url_across(&group_lines, idx, c)
                        .filter(|(_, _, u)| u == &uri)
                        .map(|(s, e, _)| (s, e))
                },
            );
            return Some(HoveredLink {
                tab: tab.id,
                spans,
                label: uri.clone(),
                target: LinkTarget::Url(uri),
            });
        }

        // 3. 识别文件路径（支持跨软换行折行）：SSH 复用窗格识别远端路径供按需拉取预览；本地窗格查短 TTL 缓存并后台探测。
        if self.pane_has_ssh_control(tab.id) {
            if let Some(hit) = remote_collab::remote_path_across(&group_lines, hit_idx, col, &tab.cwd)
            {
                let spans = expand_wrapped_spans(
                    &group_lines,
                    &group_nos,
                    hit_idx,
                    hit.start,
                    hit.end,
                    |idx, c| {
                        remote_collab::remote_path_across(&group_lines, idx, c, &tab.cwd)
                            .filter(|other| other.path == hit.path)
                            .map(|other| (other.start, other.end))
                    },
                );
                let label = remote_collab::format_remote_label(&hit.path, hit.line, hit.col);
                return Some(HoveredLink {
                    tab: tab.id,
                    spans,
                    label,
                    target: Self::remote_link_target(tab.id, hit.path, hit.line, hit.col),
                });
            }
            return None;
        }
        if let Some((s, e, raw_path, path, target_line, target_col)) = local_path_across_cached(
            &group_lines,
            hit_idx,
            col,
            &tab.cwd,
            Arc::clone(&self.window_host.wake),
            sync_local_resolve,
        ) {
            let spans = expand_wrapped_spans(
                &group_lines,
                &group_nos,
                hit_idx,
                s,
                e,
                |idx, c| {
                    terminal::locate::location_across(&group_lines, idx, c, true)
                        .filter(|other| other.path == raw_path)
                        .map(|other| (other.start, other.end))
                },
            );
            let label = format_local_label(&path, target_line, target_col);
            return Some(HoveredLink {
                tab: tab.id,
                spans,
                label,
                target: LinkTarget::LocalPath {
                    path,
                    line: target_line,
                    col: target_col,
                },
            });
        }
        None
    }

    /// 打开 `⌘+点击` 或 Hint 模式命中的链接：URL 直接打开；本地路径按默认关联编辑器协议跳转行列号，
    /// 对会被直接执行的可执行文件先弹出内置确认框，其余回退系统默认应用；SSH 远端路径后台拉取并预览。
    pub(super) fn open_link_target(&mut self, target: LinkTarget) {
        match target {
            LinkTarget::Url(uri) => open_url(&uri),
            LinkTarget::RemotePath { pane_id, path, .. } => {
                self.preview_remote_file(pane_id, path);
            }
            LinkTarget::LocalPath { path, line, col } => {
                #[cfg(target_os = "macos")]
                let bundle_id = crate::macos::default_app_bundle_id(&path);
                #[cfg(target_os = "linux")]
                let bundle_id = linux_default_app_desktop_id(&path);
                #[cfg(not(any(target_os = "macos", target_os = "linux")))]
                let bundle_id: Option<String> = None;

                if let (Some(line), Some(id)) = (line, bundle_id.as_deref())
                    && let Some(editor_url) = editor_url_for_bundle_id(id, &path, line, col)
                {
                    open_url(&editor_url);
                    return;
                }

                if should_confirm_executable(&path, bundle_id.as_deref()) {
                    let name = path
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or_else(|| {
                            path.to_str()
                                .unwrap_or(crate::i18n::tr("可执行文件", "executable"))
                        });
                    self.open_confirm(
                        crate::i18n::tr_fmt!("运行可执行文件“{name}”？", "Run executable \"{name}\"?"),
                        crate::i18n::tr_fmt!("{} 将由系统默认终端执行。", "{} will be executed by the system default terminal."; path.display()),
                        crate::i18n::tr("运行", "Run").to_owned(),
                        true,
                        ConfirmAction::OpenExecutable(path),
                    );
                    return;
                }

                open_paths_with_system(&[path]);
            }
        }
    }

    /// 扫描当前可见屏幕上的 OSC 8 链接、纯文本 URL 与本地文件路径并生成键盘 Hint 候选列表。
    pub(crate) fn collect_visible_link_hints(&self, tab: &TermTab) -> Vec<LinkHint> {
        const MAX_LINK_HINTS: usize = 50;

        let (first, _) = tab.viewport();
        let count = tab.grid_rows().saturating_add(1) as u64;
        let mut raw_hints: Vec<(u64, usize, LinkTarget, String)> = Vec::new();
        let mut seen_pos: HashSet<(u64, usize)> = HashSet::new();

        for view_row in tab.rows_from(first, count) {
            if raw_hints.len() >= MAX_LINK_HINTS {
                break;
            }
            let ViewRow::Line(line_no) = view_row else {
                continue;
            };
            let Some(line) = tab.line(line_no) else {
                continue;
            };
            let row_width = line_cell_width(line);

            // 1. OSC 8 超链接起始格。
            let mut active_osc8: u16 = 0;
            for run in &line.runs {
                if raw_hints.len() >= MAX_LINK_HINTS {
                    break;
                }
                if run.style.link != 0
                    && run.style.link != active_osc8
                    && let Some(uri) = tab.link(run.style.link)
                {
                    let col = usize::from(run.start);
                    if seen_pos.insert((line_no, col)) {
                        raw_hints.push((
                            line_no,
                            col,
                            LinkTarget::Url(uri.clone()),
                            uri.clone(),
                        ));
                    }
                }
                active_osc8 = run.style.link;
            }

            // 2. 纯文本 URL（避免在软换行续行首重复标注已在本屏上一行标出的同一 URL）。
            let (first_line, last_line) = tab.logical_rows(line_no);
            let mut group_lines = Vec::new();
            let mut group_nos = Vec::new();
            let mut hit_idx = None;
            for l in first_line..=last_line {
                if let Some(r) = tab.line(l) {
                    if l == line_no {
                        hit_idx = Some(group_lines.len());
                    }
                    group_lines.push(r);
                    group_nos.push(l);
                }
            }
            if let Some(hit_idx) = hit_idx {
                let mut col = 0usize;
                while col < row_width && raw_hints.len() < MAX_LINK_HINTS {
                    if let Some((s, e, uri)) =
                        terminal::locate::url_across(&group_lines, hit_idx, col)
                    {
                        let continued_from_visible_prev = s == 0
                            && hit_idx > 0
                            && group_nos[hit_idx - 1] >= first
                            && {
                                let prev_w = line_cell_width(group_lines[hit_idx - 1]);
                                prev_w > 0
                                    && terminal::locate::url_across(
                                        &group_lines,
                                        hit_idx - 1,
                                        prev_w - 1,
                                    )
                                    .is_some_and(|(_, pe, pu)| pe == prev_w && pu == uri)
                            };
                        if !continued_from_visible_prev && seen_pos.insert((line_no, s)) {
                            raw_hints.push((line_no, s, LinkTarget::Url(uri.clone()), uri));
                        }
                        col = e.max(col + 1);
                    } else {
                        col += 1;
                    }
                }
            }

            // 3. 本地文件/目录路径，或 SSH 复用窗格的远端文件路径。
            let is_ssh_control = self.pane_has_ssh_control(tab.id);
            for loc in terminal::locate::locations(line, true) {
                if raw_hints.len() >= MAX_LINK_HINTS {
                    break;
                }
                if loc.path.contains("://")
                    || loc.path.is_empty()
                    || matches!(loc.path.as_str(), "." | "..")
                {
                    continue;
                }
                if is_ssh_control {
                    if let Some(resolved) = remote_collab::resolve_remote_path(&loc.path, &tab.cwd)
                        && resolved != "/"
                        && seen_pos.insert((line_no, loc.start))
                    {
                        let target_line = loc.line.and_then(|v| u32::try_from(v).ok());
                        let target_col = loc.col.and_then(|v| u32::try_from(v).ok());
                        let raw = remote_collab::format_remote_label(&resolved, target_line, target_col);
                        raw_hints.push((
                            line_no,
                            loc.start,
                            Self::remote_link_target(tab.id, resolved, target_line, target_col),
                            raw,
                        ));
                    }
                    continue;
                }
                if let Some((resolved, is_file)) =
                    resolve_local_cached_or_sync(&loc.path, &tab.cwd)
                    && seen_pos.insert((line_no, loc.start))
                {
                    let target_line = loc.line.and_then(|v| u32::try_from(v).ok());
                    let target_col = loc.col.and_then(|v| u32::try_from(v).ok());
                    let (tl, tc) = if target_line.is_some() && !is_file {
                        (None, None)
                    } else {
                        (target_line, target_col)
                    };
                    let raw = format_local_label(&resolved, tl, tc);
                    raw_hints.push((
                        line_no,
                        loc.start,
                        LinkTarget::LocalPath {
                            path: resolved,
                            line: tl,
                            col: tc,
                        },
                        raw,
                    ));
                }
            }
        }

        let labels = assign_hint_labels(raw_hints.len());
        raw_hints
            .into_iter()
            .zip(labels)
            .map(|((line_no, start_col, target, raw), label)| LinkHint {
                label,
                line_no,
                start_col,
                target,
                raw,
            })
            .collect()
    }

    /// 进入键盘 URL/路径 Hint 模式（`⇧⌘U`）。
    pub(crate) fn enter_link_hint_mode(&mut self) {
        self.finish_rename(true);
        let Some(tab) = self.tabs_state.tabs.get(self.tabs_state.active) else {
            return;
        };
        let pane_id = tab.id;
        let hints = self.collect_visible_link_hints(tab);
        if hints.is_empty() {
            self.tabs_state.header_state.hover_state.link_hints = None;
            self.show_notice_level(
                NoticeLevel::Info,
                crate::i18n::tr(
                    "当前屏幕未检测到链接或文件路径",
                    "No URLs or file paths found on screen",
                )
                .to_owned(),
            );
            return;
        }
        self.tabs_state.header_state.hover_state.link_hints = Some(LinkHintState {
            pane_id,
            hints,
            input: String::new(),
        });
        self.request_redraw();
    }
}

/// 为 `count` 个候选分配无前缀歧义的最短主页键标签（≤26 用单字符，>26 保留末两位作双字符前缀）。
fn assign_hint_labels(count: usize) -> Vec<String> {
    const ALPHA: &[u8] = b"asdfghjklqwertyuiopzxcvbnm";
    let mut out = Vec::with_capacity(count);
    if count <= ALPHA.len() {
        for &b in &ALPHA[..count] {
            out.push(char::from(b).to_string());
        }
        return out;
    }
    let prefix_slots = (count - ALPHA.len()).div_ceil(ALPHA.len() - 1).min(ALPHA.len());
    let single_count = ALPHA.len() - prefix_slots;
    for &b in &ALPHA[..single_count] {
        out.push(char::from(b).to_string());
    }
    for &p in &ALPHA[single_count..] {
        for &s in ALPHA {
            if out.len() >= count {
                return out;
            }
            out.push(format!("{}{}", char::from(p), char::from(s)));
        }
    }
    out
}

/// 优先读取本地路径短 TTL 缓存；未命中时解析并写入缓存（供显式触发 `⇧⌘U` Hint 模式使用）。
fn resolve_local_cached_or_sync(raw: &str, cwd: &[u8]) -> Option<(PathBuf, bool)> {
    let key = (raw.to_owned(), cwd.to_vec());
    {
        let guard = link_cache().lock().unwrap_or_else(|e| e.into_inner());
        if let Some((at, val)) = guard.get(&key)
            && at.elapsed() < LOCAL_LINK_CACHE_TTL
        {
            return val.clone();
        }
    }
    let resolved = resolve_local_candidate(raw, cwd).map(|p| {
        let is_file = p.is_file();
        (p, is_file)
    });
    {
        let mut cache = link_cache().lock().unwrap_or_else(|e| e.into_inner());
        if cache.len() >= LOCAL_LINK_CACHE_CAP {
            let now = Instant::now();
            cache.retain(|_, (at, _)| now.duration_since(*at) < LOCAL_LINK_CACHE_TTL);
            if cache.len() >= LOCAL_LINK_CACHE_CAP {
                cache.clear();
            }
        }
        cache.insert(key, (Instant::now(), resolved.clone()));
    }
    resolved
}

/// 是否允许交给系统默认应用打开的外部 URL scheme（Windows 分支使用）。
///
/// 终端输出可由任意进程/远端会话控制，必须拒绝 `file:`、`cmd`/脚本协议等非预期 scheme；
/// 仅允许浏览器与邮件客户端常用的 `http`、`https`、`mailto`，并拒绝空白/控制字符。
#[cfg(any(windows, test))]
fn is_allowed_external_url(uri: &str) -> bool {
    if uri.is_empty() || uri.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return false;
    }
    let Some((scheme, rest)) = uri.split_once(':') else {
        return false;
    };
    match scheme.to_ascii_lowercase().as_str() {
        "http" | "https" => rest.starts_with("//") && rest.len() > 2,
        "mailto" => !rest.is_empty(),
        _ => false,
    }
}

/// Windows 上通过 `ShellExecuteW` 直接打开 URL 或本地路径，避免经过 `cmd.exe` 解释元字符。
#[cfg(windows)]
mod win_open {
    #![allow(unsafe_code)]

    use std::ffi::{c_void, OsStr};
    use std::os::windows::ffi::OsStrExt;

    #[link(name = "shell32")]
    unsafe extern "system" {
        fn ShellExecuteW(
            hwnd: *mut c_void,
            lp_operation: *const u16,
            lp_file: *const u16,
            lp_parameters: *const u16,
            lp_directory: *const u16,
            show_cmd: i32,
        ) -> *mut c_void;
    }

    fn wide_null(text: &OsStr) -> Vec<u16> {
        text.encode_wide().chain(std::iter::once(0)).collect()
    }

    /// 返回 ShellExecuteW 是否报告成功（返回值 > 32）。
    pub(super) fn open_target(target: &OsStr) -> bool {
        let operation = wide_null(OsStr::new("open"));
        let file = wide_null(target);
        // SAFETY: 指针均指向以 NUL 结尾的 UTF-16 缓冲区且在调用期间存活；
        // ShellExecuteW 只读取这些参数，不保留指针，也不要求 COM 初始化。
        let result = unsafe {
            ShellExecuteW(
                std::ptr::null_mut(),
                operation.as_ptr(),
                file.as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                1, // SW_SHOWNORMAL
            )
        };
        (result as isize) > 32
    }
}

pub(crate) fn open_url(uri: &str) {
    #[cfg(target_os = "macos")]
    let _ = std::process::Command::new("open").arg(uri).spawn();
    #[cfg(target_os = "linux")]
    let _ = std::process::Command::new("xdg-open").arg(uri).spawn();
    #[cfg(windows)]
    if is_allowed_external_url(uri) {
        let _ = win_open::open_target(std::ffi::OsStr::new(uri));
    }
}

/// 使用系统默认应用打开一个或多个本地文件（如图片）。
pub(crate) fn open_paths_with_system(paths: &[PathBuf]) {
    if paths.is_empty() {
        return;
    }
    #[cfg(target_os = "macos")]
    {
        let _ = std::process::Command::new("open").args(paths).spawn();
    }
    #[cfg(target_os = "linux")]
    {
        for path in paths {
            let _ = std::process::Command::new("xdg-open").arg(path).spawn();
        }
    }
    #[cfg(windows)]
    {
        for path in paths {
            let _ = win_open::open_target(path.as_os_str());
        }
    }
}

/// 将本地路径与可选行列号格式化为悬停提示文本。
fn format_local_label(path: &Path, line: Option<u32>, col: Option<u32>) -> String {
    match (line, col) {
        (Some(l), Some(c)) => format!("{}:{l}:{c}", path.display()),
        (Some(l), None) => format!("{}:{l}", path.display()),
        _ => path.display().to_string(),
    }
}

/// 通过 `xdg-mime` 查询 Linux 下文件默认关联应用的 `.desktop` 标识（不含 `.desktop` 后缀）。
#[cfg(target_os = "linux")]
fn linux_default_app_desktop_id(path: &Path) -> Option<String> {
    use std::process::{Command, Stdio};

    let query_default = |mime: &str| -> Option<String> {
        let out = Command::new("xdg-mime")
            .args(["query", "default", mime])
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
            .ok()?;
        if !out.status.success() {
            return None;
        }
        let raw = String::from_utf8_lossy(&out.stdout).trim().to_owned();
        if raw.is_empty() {
            return None;
        }
        Some(raw.strip_suffix(".desktop").unwrap_or(&raw).to_owned())
    };

    let mime = Command::new("xdg-mime")
        .args(["query", "filetype"])
        .arg(path)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned())
        .filter(|s| !s.is_empty());

    if let Some(m) = mime.as_deref()
        && let Some(id) = query_default(m)
    {
        return Some(id);
    }
    if mime.as_deref() != Some("text/plain") {
        return query_default("text/plain");
    }
    None
}

/// 若 `bundle_id`（macOS Bundle ID 或 Linux `.desktop` 标识）对应的编辑器支持
/// `<scheme>://file/<绝对路径>:<行>[:<列>]` 协议，返回跳转 URL。
fn editor_url_for_bundle_id(
    bundle_id: &str,
    path: &Path,
    line: u32,
    col: Option<u32>,
) -> Option<String> {
    let lower = bundle_id.to_ascii_lowercase();
    let normalized = lower.strip_suffix(".desktop").unwrap_or(&lower);
    let scheme = match normalized {
        "com.deeix.winc" | "winc" => "winc",
        "com.microsoft.vscode" | "code" | "code-url-handler" => "vscode",
        "com.microsoft.vscodeinsiders" | "code-insiders" | "code-insiders-url-handler" => {
            "vscode-insiders"
        }
        "com.vscodium" | "com.visualstudio.code.oss" | "codium" | "vscodium" | "code-oss" => {
            "vscodium"
        }
        "com.todesktop.230313mzl4w4u92" | "cursor" | "cursor-url-handler" => "cursor",
        "com.exafunction.windsurf" | "windsurf" | "windsurf-url-handler" => "windsurf",
        "com.trae.app" | "trae" => "trae",
        "dev.zed.zed" | "dev.zed.zed-preview" | "zed" | "zed-preview" => "zed",
        _ => return None,
    };
    let encoded = percent_encode_url_path(path);
    let slash = if encoded.starts_with('/') { "" } else { "/" };
    Some(match col {
        Some(c) => format!("{scheme}://file{slash}{encoded}:{line}:{c}"),
        None => format!("{scheme}://file{slash}{encoded}:{line}"),
    })
}

/// 对绝对文件路径做 URL 路径百分号编码（保留 ASCII 字母数字与 `/-._~`，冒号编码为 `%3A`）。
pub(crate) fn percent_encode_url_path(path: &Path) -> String {
    let bytes = os_bytes(path.as_os_str());
    let mut out = String::with_capacity(bytes.len());
    for byte in bytes {
        if byte.is_ascii_alphanumeric() || b"/-._~".contains(&byte) {
            out.push(char::from(byte));
        } else {
            use std::fmt::Write;
            let _ = write!(out, "%{byte:02X}");
        }
    }
    out
}

/// 判断通过系统 `open` 打开 `path` 时是否会被直接作为可执行文件运行，需要弹出确认框。
fn should_confirm_executable(path: &Path, bundle_id: Option<&str>) -> bool {
    if !path.is_file() {
        return false;
    }
    if let Some(ext) = path.extension().and_then(|e| e.to_str())
        && (ext.eq_ignore_ascii_case("command") || ext.eq_ignore_ascii_case("tool"))
    {
        return true;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let is_exec = path
            .metadata()
            .is_ok_and(|m| m.permissions().mode() & 0o111 != 0);
        if !is_exec {
            return false;
        }
        if path.extension().is_none() {
            return true;
        }
        if let Some(id) = bundle_id {
            let lower = id.to_ascii_lowercase();
            let normalized = lower.strip_suffix(".desktop").unwrap_or(&lower);
            return matches!(
                normalized,
                "com.apple.terminal"
                    | "com.deeix.tinc"
                    | "tinc"
                    | "com.googlecode.iterm2"
                    | "dev.warp.warp-stable"
                    | "com.mitchellh.ghostty"
                    | "net.kovidgoyal.kitty"
                    | "kitty"
                    | "org.alacritty"
                    | "alacritty"
                    | "com.github.wez.wezterm"
                    | "org.wezfurlong.wezterm"
                    | "org.gnome.terminal"
                    | "org.gnome.console"
                    | "org.kde.konsole"
            );
        }
    }
    #[cfg(not(unix))]
    let _ = bundle_id;
    false
}

/// 将折行命中段向前后相邻显示行扩展，供跨行 URL 与跨行文件路径下划线高亮共用。
fn expand_wrapped_spans(
    group_lines: &[&winc_pty::protocol::Line],
    group_nos: &[u64],
    hit_idx: usize,
    hit_s: usize,
    hit_e: usize,
    match_at: impl Fn(usize, usize) -> Option<(usize, usize)>,
) -> Vec<(u64, usize, usize)> {
    let mut spans = vec![(group_nos[hit_idx], hit_s, hit_e)];
    // 仅当当前段紧贴本行第 0 格时才可能从上一行折入。
    let mut idx = hit_idx;
    let mut cur_s = hit_s;
    while cur_s == 0 && idx > 0 {
        idx -= 1;
        let width = line_cell_width(group_lines[idx]);
        if width == 0 {
            break;
        }
        if let Some((s, e)) = match_at(idx, width - 1)
            && e == width
        {
            spans.push((group_nos[idx], s, e));
            cur_s = s;
        } else {
            break;
        }
    }
    spans.reverse();
    // 仅当当前段紧贴本行末格时才可能折入下一行。
    let mut prev_idx = hit_idx;
    let mut prev_e = hit_e;
    for (idx, &line_num) in group_nos.iter().enumerate().skip(hit_idx + 1) {
        if prev_e != line_cell_width(group_lines[prev_idx]) {
            break;
        }
        if let Some((s, e)) = match_at(idx, 0)
            && s == 0
        {
            spans.push((line_num, s, e));
            prev_idx = idx;
            prev_e = e;
        } else {
            break;
        }
    }
    spans
}

#[cfg(test)]
type LocalPathHit = (usize, usize, PathBuf, Option<u32>, Option<u32>);
type LocalPathAcrossHit = (usize, usize, String, PathBuf, Option<u32>, Option<u32>);

/// 非阻塞跨折行版本：先用 `location_across` 拼出完整路径，再查短 TTL 缓存，未命中时派发后台线程探测并在完成后 `wake`。
fn local_path_across_cached(
    rows: &[&winc_pty::protocol::Line],
    row: usize,
    col: usize,
    cwd: &[u8],
    wake: Arc<dyn Fn() + Send + Sync>,
    sync_local_resolve: bool,
) -> Option<LocalPathAcrossHit> {
    let loc = terminal::locate::location_across(rows, row, col, true)?;
    if loc.path.contains("://") || loc.path.is_empty() || matches!(loc.path.as_str(), "." | "..") {
        return None;
    }
    let key = (loc.path.clone(), cwd.to_vec());
    let cached = {
        let guard = link_cache().lock().unwrap_or_else(|e| e.into_inner());
        guard.get(&key).and_then(|(at, val)| {
            (at.elapsed() < LOCAL_LINK_CACHE_TTL).then(|| val.clone())
        })
    };
    match cached {
        Some(Some((resolved, is_file))) => {
            let target_line = loc.line.and_then(|v| u32::try_from(v).ok());
            let target_col = loc.col.and_then(|v| u32::try_from(v).ok());
            if target_line.is_some() && !is_file {
                return Some((loc.start, loc.end, loc.path, resolved, None, None));
            }
            Some((loc.start, loc.end, loc.path, resolved, target_line, target_col))
        }
        Some(None) => None,
        None if sync_local_resolve => {
            let (resolved, is_file) = resolve_local_cached_or_sync(&loc.path, cwd)?;
            let target_line = loc.line.and_then(|v| u32::try_from(v).ok());
            let target_col = loc.col.and_then(|v| u32::try_from(v).ok());
            if target_line.is_some() && !is_file {
                return Some((loc.start, loc.end, loc.path, resolved, None, None));
            }
            Some((loc.start, loc.end, loc.path, resolved, target_line, target_col))
        }
        None => {
            enqueue_link_probe(loc.path, cwd.to_vec(), wake);
            None
        }
    }
}

/// 复用共享 `terminal::locate::locations(line, true)` 在终端行内定位包含 `col` 的本地文件或目录路径。
#[cfg(test)]
fn local_path_at_col(
    line: &winc_pty::protocol::Line,
    col: usize,
    cwd: &[u8],
) -> Option<LocalPathHit> {
    for loc in terminal::locate::locations(line, true) {
        if col < loc.start || col >= loc.end {
            continue;
        }
        if loc.path.contains("://") {
            return None;
        }
        let resolved = resolve_local_candidate(&loc.path, cwd)?;
        let target_line = loc.line.and_then(|v| u32::try_from(v).ok());
        let target_col = loc.col.and_then(|v| u32::try_from(v).ok());
        if target_line.is_some() && !resolved.is_file() {
            return Some((loc.start, loc.end, resolved, None, None));
        }
        return Some((loc.start, loc.end, resolved, target_line, target_col));
    }
    None
}

/// 将本地路径片段（支持 `~/`、绝对路径、相对 `cwd` 及 `git diff` 的 `a/` `b/` 前缀）解析为存在的路径。
fn resolve_local_candidate(raw: &str, cwd: &[u8]) -> Option<PathBuf> {
    if raw.is_empty() || matches!(raw, "." | "..") {
        return None;
    }
    let resolve = |s: &str| -> Option<PathBuf> {
        let p = crate::paths::expand_home(s)?;
        let candidate = if p.is_absolute() {
            p
        } else {
            let base = std::str::from_utf8(cwd).ok().filter(|d| !d.is_empty())?;
            Path::new(base).join(p)
        };
        candidate
            .exists()
            .then(|| std::fs::canonicalize(&candidate).unwrap_or(candidate))
    };
    if let Some(found) = resolve(raw) {
        return Some(found);
    }
    if let Some(stripped) = raw.strip_prefix("a/").or_else(|| raw.strip_prefix("b/"))
        && let Some(found) = resolve(stripped)
        && found.is_file()
    {
        return Some(found);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use winc_pty::protocol::Line;

    fn test_line(text: &str) -> Line {
        Line {
            text: text.to_owned(),
            runs: Vec::new(),
            marks: Default::default(),
            wrapped: false,
        }
    }

    #[test]
    fn local_path_at_col_supports_tsc_python_and_bare_names() {
        let dir = std::env::temp_dir().join(format!("tinc_links_test_{}", std::process::id()));
        let _ = std::fs::create_dir_all(dir.join("src"));
        let ts_file = dir.join("src/app.ts");
        let py_file = dir.join("app.py");
        let mk_file = dir.join("Makefile");
        std::fs::write(&ts_file, "").unwrap();
        std::fs::write(&py_file, "").unwrap();
        std::fs::write(&mk_file, "").unwrap();
        let cwd = dir.to_string_lossy().as_bytes().to_vec();

        let tsc = test_line("src/app.ts(12,5): error TS2304");
        let (_, _, path, line, col) = local_path_at_col(&tsc, 2, &cwd).unwrap();
        assert_eq!(path, std::fs::canonicalize(&ts_file).unwrap());
        assert_eq!((line, col), (Some(12), Some(5)));

        let py = test_line(r#"  File "app.py", line 42, in main"#);
        let (_, _, path, line, col) = local_path_at_col(&py, 10, &cwd).unwrap();
        assert_eq!(path, std::fs::canonicalize(&py_file).unwrap());
        assert_eq!((line, col), (Some(42), None));

        let bare = test_line("Makefile");
        let (_, _, path, line, col) = local_path_at_col(&bare, 1, &cwd).unwrap();
        assert_eq!(path, std::fs::canonicalize(&mk_file).unwrap());
        assert_eq!((line, col), (None, None));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn copy_link_text_returns_address_and_path() {
        assert_eq!(
            copy_link_text(&LinkTarget::Url("https://example.com/x".into())),
            "https://example.com/x"
        );
        assert_eq!(
            copy_link_text(&LinkTarget::LocalPath {
                path: PathBuf::from("/tmp/a b.rs"),
                line: Some(3),
                col: None,
            }),
            "/tmp/a b.rs"
        );
        assert_eq!(
            copy_link_text(&LinkTarget::RemotePath {
                pane_id: 1,
                path: "/srv/app".into(),
                line: None,
                col: None,
            }),
            "/srv/app"
        );
    }

    #[test]
    fn context_menu_local_path_resolves_synchronously_on_first_hit() {
        let dir = std::env::temp_dir().join(format!(
            "tinc_links_ctx_test_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("src")).unwrap();
        let file = dir.join("src/app.ts");
        std::fs::write(&file, "").unwrap();
        let cwd = dir.to_string_lossy().as_bytes().to_vec();
        let line = test_line("src/app.ts(12,5): error TS2304");
        let hit = local_path_across_cached(
            &[&line],
            0,
            2,
            &cwd,
            Arc::new(|| {}),
            true,
        )
        .expect("sync context lookup returns hit");
        assert_eq!(hit.3, std::fs::canonicalize(&file).unwrap());
        assert_eq!((hit.4, hit.5), (Some(12), Some(5)));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn percent_encode_url_path_encodes_spaces_and_unicode() {
        let encoded = percent_encode_url_path(Path::new("/tmp/my file/测试.rs"));
        assert_eq!(encoded, "/tmp/my%20file/%E6%B5%8B%E8%AF%95.rs");
    }

    #[test]
    fn hint_labels_are_unique_and_prefix_free() {
        for count in [1, 10, 26, 27, 50] {
            let labels = assign_hint_labels(count);
            assert_eq!(labels.len(), count);
            let uniq: HashSet<&str> = labels.iter().map(String::as_str).collect();
            assert_eq!(uniq.len(), count);
            for (i, a) in labels.iter().enumerate() {
                for (j, b) in labels.iter().enumerate() {
                    if i != j {
                        assert!(!b.starts_with(a), "hint label `{a}` is a prefix of `{b}`");
                    }
                }
            }
        }
    }

    #[cfg(any(windows, test))]
    #[test]
    fn external_url_scheme_allowlist_rejects_command_and_file_schemes() {
        for allowed in [
            "https://example.com/path?a=1&b=2",
            "http://example.com",
            "HTTPS://example.com",
            "mailto:user@example.com?subject=hi",
        ] {
            assert!(is_allowed_external_url(allowed), "{allowed}");
        }
        for rejected in [
            "file:///etc/passwd",
            "cmd:calc.exe",
            "javascript:alert(1)",
            "https://example.com/\ncalc",
            "https://",
            "mailto:",
            "not-a-url",
            "",
        ] {
            assert!(!is_allowed_external_url(rejected), "{rejected}");
        }
    }

    #[test]
    fn editor_url_supports_linux_desktop_ids_including_winc() {
        let p = Path::new("/home/user/src/main.rs");
        assert_eq!(
            editor_url_for_bundle_id("winc.desktop", p, 42, Some(8)).as_deref(),
            Some("winc://file/home/user/src/main.rs:42:8")
        );
        assert_eq!(
            editor_url_for_bundle_id("com.deeix.winc.desktop", p, 10, None).as_deref(),
            Some("winc://file/home/user/src/main.rs:10")
        );
        assert_eq!(
            editor_url_for_bundle_id("code.desktop", p, 7, Some(3)).as_deref(),
            Some("vscode://file/home/user/src/main.rs:7:3")
        );
        assert_eq!(
            editor_url_for_bundle_id("dev.zed.Zed.desktop", p, 12, None).as_deref(),
            Some("zed://file/home/user/src/main.rs:12")
        );
    }
}
