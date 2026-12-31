//! 统一命令面板（「显示命令面板」，对齐 Winc 一框多模式 Picker）：
//! - `>` 前缀（`⇧⌘P` / 顶栏闪电按钮）：全部命令（四档中/英/拼音检索 + 最近使用 + 二级主题/Agent/Shell 选择器）；
//! - 无前缀（`⌘P` / 删去 `>`）：当前终端工作目录导航（`..` + 单层子目录，`Tab` 下钻、`Enter` 直接 `cd`、`⇧↩` 新标签打开）；
//! - `@` 前缀：当前窗口全部标签页与窗格（含 Agent 状态）；
//! - `/` 前缀（`⇧⌘F`）：跨标签/跨窗格全局输出查找（支持 `Aa` / `ab` / `.*`）；
//! - `:` 前缀：当前活动终端的 OSC 133 历史命令块导航（`Enter` 定位、`⇧↩` 重跑）；
//! - `~` 前缀：SSH 主机、Herdr 远程机器与运行中终端、已安装 AI Agent 快速连接。

mod catalog;

pub(crate) use catalog::{
    PALETTE_ITEMS, PaletteCmd, SubPickerKind, matched_indices, needle, rate,
};
use catalog::{MAX_RECENT_CMDS, search_commands_with_recent};

use std::path::{Path, PathBuf};
use std::sync::{Arc, mpsc};

use winc_config::ThemeChoice;
use winc_pty::protocol::{Modes, ToHelper};
use winit::event::{ElementState, KeyEvent};
use winit::keyboard::{Key, NamedKey};

use crate::agent::AgentKind;
use crate::field::TextField;
use crate::i18n::tr;
use crate::paths::shell_quote_path;

use super::find::{GLOBAL_FIND_MAX_PER_PANE, GLOBAL_FIND_MAX_TOTAL, collect_global_find_hits};
use super::geometry;
use super::helper::os_bytes;
use super::keyboard::handle_field_key;
use super::shortcuts::{KeyChord, ShortcutAction};
use super::terminal::TabMark;
use super::ui_state::CardMotion;
use super::{Focus, GlobalFindHit, TincApp};

/// 命令面板列表最多同时显示的可见行数。
pub(crate) const PALETTE_VISIBLE_ROWS: usize = 10;
/// 单层目录扫描上限（避免超大型目录或网络盘卡顿）。
const MAX_DIR_ENTRIES: usize = 500;

/// 命令面板当前工作模式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PaletteMode {
    /// 无前缀：当前终端工作目录导航（`..` + 子目录）。
    Directory,
    /// `>` 前缀：命令列表。
    Commands,
    /// `@` 前缀：标签与窗格跳转。
    Tabs,
    /// `/` 前缀：跨标签/跨窗格全局输出查找。
    GlobalFind,
    /// `:` 前缀：当前窗格历史命令块导航。
    Blocks,
    /// `~` 前缀：SSH / Herdr / Agent 快速连接。
    Connect,
    /// 卡片内二级子选择器。
    SubPicker(SubPickerKind),
}

/// 快速连接条目的目标类型。
#[derive(Debug, Clone)]
pub(crate) enum ConnectTarget {
    SshHost(String),
    DockerContainer(String),
    HcNew,
    HcLive(String),
    HcMachine(String),
    Agent(AgentKind),
    CustomAgent(usize),
}

/// 二级子选择器条目动作。
#[derive(Debug, Clone)]
pub(crate) enum SubPickerAction {
    UiTheme { dark: bool, id: String },
    TerminalTheme(Option<ThemeChoice>),
    NewAgent(AgentKind),
    NewCustomAgent(usize),
    NewShell { program: String, args: Vec<String> },
    GotoRecentDir { path: String, remote: bool },
}

/// 主题实时预览时的还原快照（按 `Esc` 取消二级主题选择器时还原）。
#[derive(Debug, Clone)]
pub(crate) enum ThemePreviewBackup {
    Ui { dark: bool, prev: Option<String> },
    Terminal(Option<ThemeChoice>),
}

/// 命令面板统一列表行数据（按模式承载最小展示与执行元数据）。
#[derive(Debug, Clone)]
pub(crate) enum PaletteRow {
    Dir {
        name: String,
        path: PathBuf,
        is_parent: bool,
    },
    Command(usize),
    Tab {
        tab_idx: usize,
        pane_id: u16,
        title: String,
        subtitle: String,
        agent_icon: Option<crate::app::agent_panel::AgentBadgeIcon>,
        visual_state: crate::app::agent_panel::AgentVisualState,
        mark: Option<TabMark>,
        env_name: Option<&'static str>,
        is_active: bool,
    },
    FindHit(GlobalFindHit),
    Block {
        id: u32,
        line: u64,
        command: String,
        exit: Option<i32>,
        running: bool,
    },
    Connect {
        label: String,
        detail: String,
        tag: &'static str,
        target: ConnectTarget,
    },
    SubItem {
        label: String,
        detail: String,
        active: bool,
        action: SubPickerAction,
    },
}

/// 统一命令面板交互状态。
pub(crate) struct CommandPaletteState {
    pub(crate) field: TextField,
    pub(crate) mode: PaletteMode,
    /// 当前二级子选择器（若激活，优先于前缀解析）。
    pub(crate) sub_picker: Option<SubPickerKind>,
    /// 二级主题选择器预览还原快照。
    pub(crate) theme_backup: Option<ThemePreviewBackup>,
    /// 目录导航当前浏览路径（惰性初始化，仅进入目录模式时在后台扫描填充）。
    pub(crate) browse_dir: Option<PathBuf>,
    /// 缓存后的当前目录短路径文案（使用 `crate::paths::shorten_home`，供渲染热路径零分配读取）。
    pub(crate) browse_dir_display: String,
    /// 目录导航缓存的当前层子目录名（排序后），切换目录时后台刷新。
    pub(crate) cached_subdirs: Vec<String>,
    /// 后台目录扫描代号（过滤过期回包）。
    dir_scan_gen: u64,
    /// 是否有目录扫描任务在途。
    pub(crate) dir_scanning: bool,
    /// 后台目录扫描结果通道：`(generation, resolved_dir, subdirs)`。
    dir_scan_rx: Option<mpsc::Receiver<(u64, PathBuf, Vec<String>)>>,
    /// 是否已在本轮面板会话中发起过初次连接探测（`connect_probed` 就绪前防重入）。
    connect_probe_requested: bool,
    /// 是否已在本轮面板会话中触发过 `~` 连接目标后台刷新（避免每次按键重复派发）。
    connect_refresh_requested: bool,
    /// 当前活动窗格是否为远端会话（缓存供目录模式提示与 `Enter` 行为复用，渲染热路径零计算）。
    pub(crate) active_pane_remote: bool,
    /// 统一渲染与执行结果行。
    pub(crate) rows: Vec<PaletteRow>,
    /// `>` 命令模式空查询时置顶的最近使用命令条数。
    pub(crate) recent_count: usize,
    /// `/` 全局查找选项开关。
    pub(crate) find_case: bool,
    pub(crate) find_word: bool,
    pub(crate) find_regex: bool,
    pub(crate) find_invalid: bool,
    pub(crate) selected: usize,
    pub(crate) scroll: usize,
    pub(crate) scroll_acc: f32,
    pub(crate) motion: CardMotion,
}

impl CommandPaletteState {
    fn new() -> Self {
        Self {
            field: TextField::default(),
            mode: PaletteMode::Commands,
            sub_picker: None,
            theme_backup: None,
            browse_dir: None,
            browse_dir_display: String::new(),
            cached_subdirs: Vec::new(),
            dir_scan_gen: 0,
            dir_scanning: false,
            dir_scan_rx: None,
            connect_probe_requested: false,
            connect_refresh_requested: false,
            active_pane_remote: false,
            rows: Vec::new(),
            recent_count: 0,
            find_case: false,
            find_word: false,
            find_regex: false,
            find_invalid: false,
            selected: 0,
            scroll: 0,
            scroll_acc: 0.0,
            motion: CardMotion::new(),
        }
    }

    /// 返回当前列表总行数。
    #[inline]
    pub(crate) fn row_count(&self) -> usize {
        self.rows.len()
    }

    /// 返回去掉模式前缀后的有效查询文本（用于高亮与匹配）。
    pub(crate) fn effective_query(&self) -> &str {
        let raw = self.field.text();
        if self.sub_picker.is_some() {
            return raw;
        }
        parse_mode_prefix(raw).1
    }

    /// 保证选中行处于可见滚动窗口内。
    pub(crate) fn ensure_selected_visible(&mut self) {
        if self.selected < self.scroll {
            self.scroll = self.selected;
        } else if self.selected >= self.scroll + PALETTE_VISIBLE_ROWS {
            self.scroll = self.selected + 1 - PALETTE_VISIBLE_ROWS;
        }
        let max_scroll = self.rows.len().saturating_sub(PALETTE_VISIBLE_ROWS);
        self.scroll = self.scroll.min(max_scroll);
    }
}

/// 按首字符解析命令面板模式与去前缀后的查询串（对齐 Winc 前缀范式，兼容中文输入法全角前缀）。
pub(crate) fn parse_mode_prefix(raw: &str) -> (PaletteMode, &str) {
    let Some(first) = raw.chars().next() else {
        return (PaletteMode::Directory, "");
    };
    let rest = &raw[first.len_utf8()..];
    match first {
        '>' | '＞' => (PaletteMode::Commands, rest.trim_start()),
        '@' | '＠' => (PaletteMode::Tabs, rest.trim_start()),
        '/' | '／' => (PaletteMode::GlobalFind, rest),
        ':' | '：' => (PaletteMode::Blocks, rest.trim_start()),
        '~' | '～' | '〜' => (PaletteMode::Connect, rest.trim_start()),
        _ => (PaletteMode::Directory, raw.trim()),
    }
}

/// 读取 `dir` 下单层子目录名（升序排列，上限 `MAX_DIR_ENTRIES`）。
pub(crate) fn read_subdirectories(dir: &Path) -> Vec<String> {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut dirs = Vec::new();
    for entry in rd.flatten() {
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        let is_dir = ft.is_dir() || (ft.is_symlink() && entry.path().is_dir());
        if !is_dir {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        if !name.is_empty() {
            dirs.push(name);
            if dirs.len() >= MAX_DIR_ENTRIES {
                break;
            }
        }
    }
    dirs.sort_by(|a, b| a.to_ascii_lowercase().cmp(&b.to_ascii_lowercase()).then(a.cmp(b)));
    dirs
}

/// 过滤目录导航列表：默认隐藏 `.` 开头目录，输入以 `.` 开头时显示隐藏目录；非根目录首项置顶 `..`。
pub(crate) fn filter_directory_rows(
    browse_dir: &Path,
    subdirs: &[String],
    query: &str,
) -> Vec<PaletteRow> {
    let q = needle(query);
    let show_hidden = query.starts_with('.');
    let mut rows = Vec::new();

    if let Some(parent) = browse_dir.parent()
        && (q.is_empty() || rate(&q, "..").is_some())
    {
        rows.push(PaletteRow::Dir {
            name: "..".to_owned(),
            path: parent.to_path_buf(),
            is_parent: true,
        });
    }

    if q.is_empty() {
        for name in subdirs {
            if !show_hidden && name.starts_with('.') {
                continue;
            }
            rows.push(PaletteRow::Dir {
                name: name.clone(),
                path: browse_dir.join(name),
                is_parent: false,
            });
        }
        return rows;
    }

    let mut scored: Vec<(u32, usize)> = subdirs
        .iter()
        .enumerate()
        .filter(|(_, name)| show_hidden || !name.starts_with('.'))
        .filter_map(|(i, name)| Some((rate(&q, name)?, i)))
        .collect();
    scored.sort_unstable();
    for (_, i) in scored {
        let name = &subdirs[i];
        rows.push(PaletteRow::Dir {
            name: name.clone(),
            path: browse_dir.join(name),
            is_parent: false,
        });
    }
    rows
}

/// 在后台线程解析有效浏览目录（若候选目录不存在或为远端路径则回退 `$HOME` / 当前目录 / `/`）。
fn resolve_palette_browse_dir_blocking(candidate: Option<PathBuf>) -> PathBuf {
    if let Some(p) = candidate
        && p.is_dir()
    {
        return p;
    }
    crate::paths::cached_home()
        .map(PathBuf::from)
        .filter(|p| p.is_dir())
        .or_else(|| std::env::current_dir().ok())
        .unwrap_or_else(|| PathBuf::from("/"))
}

/// `@` 标签/窗格检索项输入元数据（解耦 `TincApp` 以便单测验证）。
struct PaletteTabInput<'a> {
    pane_name: &'a str,
    agent_name: Option<&'a str>,
    osc_title: &'a str,
    fallback_label: &'a str,
    pane_tag: Option<&'a str>,
    pane_id: u16,
    multi_pane: bool,
    cwd: &'a [u8],
}

/// 组装 `@` 标签/窗格检索项的展示标题与副标题，并按查询词打分（与顶栏标题保持一致）。
fn score_palette_tab_row(q: &[char], input: PaletteTabInput<'_>) -> Option<(u32, String, String)> {
    let title = if !input.pane_name.is_empty() {
        input.pane_name.to_owned()
    } else {
        super::agent_panel::resolve_agent_pane_heading(
            input.agent_name,
            input.osc_title,
            input.fallback_label,
        )
        .to_owned()
    };

    let cwd_display = if input.cwd.is_empty() {
        String::new()
    } else {
        crate::paths::shorten_home(&String::from_utf8_lossy(input.cwd))
    };

    let mut sub_parts: Vec<String> = Vec::with_capacity(3);
    if let Some(tag) = input.pane_tag.filter(|t| !t.is_empty()) {
        sub_parts.push(format!("#{tag}"));
    }
    if input.multi_pane {
        sub_parts.push(format!("#{}", input.pane_id));
    }
    if !cwd_display.is_empty() {
        sub_parts.push(cwd_display);
    }
    let subtitle = sub_parts.join(" · ");

    let score = if q.is_empty() {
        Some(0)
    } else {
        [
            Some(title.as_str()),
            input.agent_name,
            input.pane_tag,
            (!subtitle.is_empty()).then_some(subtitle.as_str()),
        ]
        .into_iter()
        .flatten()
        .filter_map(|t| rate(q, t))
        .min()
    }?;

    Some((score, title, subtitle))
}

impl TincApp {
    /// 获取当前活动终端的候选目录路径（纯内存解析，不在主线程执行 `is_dir()` 等文件系统调用）。
    fn initial_palette_browse_dir_candidate(&self) -> Option<PathBuf> {
        let raw = self.active_cwd();
        if raw.is_empty() {
            None
        } else {
            Some(PathBuf::from(String::from_utf8_lossy(&raw).into_owned()))
        }
    }

    /// 在后台线程池异步扫描命令面板目标目录（带 `generation` 过滤过期回包并唤醒主线程刷新）。
    fn start_palette_dir_scan(&mut self, candidate: Option<PathBuf>) {
        let Some(pal) = &mut self.tabs_state.search_state.command_palette else {
            return;
        };
        let preview_path = candidate
            .clone()
            .or_else(|| crate::paths::cached_home().map(PathBuf::from));
        pal.browse_dir = preview_path.clone();
        pal.browse_dir_display = preview_path
            .as_ref()
            .map(|p| crate::paths::shorten_home(&p.to_string_lossy()))
            .unwrap_or_default();
        pal.cached_subdirs.clear();
        pal.dir_scan_gen = pal.dir_scan_gen.wrapping_add(1);
        let scan_gen = pal.dir_scan_gen;
        let (tx, rx) = mpsc::channel();
        pal.dir_scan_rx = Some(rx);
        pal.dir_scanning = true;

        let wake = Arc::clone(&self.window_host.wake);
        if !crate::worker::run_blocking(move || {
            let resolved = resolve_palette_browse_dir_blocking(candidate);
            let subdirs = read_subdirectories(&resolved);
            let _ = tx.send((scan_gen, resolved, subdirs));
            wake();
        }) && let Some(pal) = &mut self.tabs_state.search_state.command_palette
        {
            pal.dir_scanning = false;
            pal.dir_scan_rx = None;
        }
    }

    /// 消费后台目录扫描回包并刷新目录列表（由主循环定时/唤醒轮询调用）。
    pub(super) fn poll_palette_dir_scan(&mut self) -> bool {
        let latest = {
            let Some(pal) = &mut self.tabs_state.search_state.command_palette else {
                return false;
            };
            let Some(rx) = pal.dir_scan_rx.as_ref() else {
                return false;
            };
            let mut got = None;
            let mut disconnected = false;
            loop {
                match rx.try_recv() {
                    Ok(item) => got = Some(item),
                    Err(mpsc::TryRecvError::Empty) => break,
                    Err(mpsc::TryRecvError::Disconnected) => {
                        disconnected = true;
                        break;
                    }
                }
            }
            if let Some((scan_gen, dir, subdirs)) = got
                && scan_gen == pal.dir_scan_gen
            {
                pal.browse_dir_display = crate::paths::shorten_home(&dir.to_string_lossy());
                pal.browse_dir = Some(dir);
                pal.cached_subdirs = subdirs;
                pal.dir_scanning = false;
                pal.dir_scan_rx = None;
                true
            } else {
                if disconnected {
                    pal.dir_scanning = false;
                    pal.dir_scan_rx = None;
                }
                false
            }
        };
        if latest {
            self.recompute_command_palette();
            return true;
        }
        false
    }

    /// 后台本机 Shell 探测完成时，若命令面板正停留在「选择 Shell」子选择器则立即刷新。
    pub(crate) fn refresh_palette_after_shells_probed(&mut self) {
        if self
            .tabs_state
            .search_state
            .command_palette
            .as_ref()
            .is_some_and(|p| p.mode == PaletteMode::SubPicker(SubPickerKind::NewShellTab))
        {
            self.recompute_command_palette();
        }
    }

    /// SSH / Herdr 后台列表刷新完成时，若命令面板正停留在 `~` 连接模式则自动刷新候选行。
    pub(crate) fn refresh_palette_after_connect_updated(&mut self) {
        if self
            .tabs_state
            .search_state
            .command_palette
            .as_ref()
            .is_some_and(|p| p.mode == PaletteMode::Connect)
        {
            self.recompute_command_palette();
        }
    }

    /// 进入 `~` 连接模式时按需触发 SSH 主机与 Herdr 运行中终端 / 远程机器后台刷新（每轮面板会话最多触发一次）。
    fn ensure_palette_connect_refreshed(&mut self) {
        if !self.runtime_caches.probes.connect_probed {
            let need_probe = self
                .tabs_state
                .search_state
                .command_palette
                .as_mut()
                .is_some_and(|p| {
                    if p.connect_probe_requested {
                        false
                    } else {
                        p.connect_probe_requested = true;
                        true
                    }
                });
            if need_probe {
                self.window_host.shell.request_connect_probe();
            }
            return;
        }
        let should_trigger = self
            .tabs_state
            .search_state
            .command_palette
            .as_mut()
            .is_some_and(|p| {
                if p.connect_refresh_requested {
                    false
                } else {
                    p.connect_refresh_requested = true;
                    true
                }
            });
        if !should_trigger {
            return;
        }
        super::ssh_config::spawn_refresh_ssh_hosts();
        if !super::connect_sources::is_cached_fresh() {
            self.window_host.shell.request_connect_probe();
        }
    }

    /// 判断当前活动窗格是否为远端会话（SSH，避免目录模式向远端误注入本机路径）。
    pub(crate) fn is_active_pane_remote_session(&self) -> bool {
        let Some(tab) = self.tabs_state.tabs.get(self.tabs_state.active) else {
            return false;
        };
        let pane_id = tab.id;
        super::ipc_ops::is_remote_or_container_pane(tab) || self.is_pane_ssh(pane_id)
    }

    /// 打开命令面板并预填 `>`（对齐 Winc `⇧⌘P`）。
    pub(crate) fn open_command_palette(&mut self) {
        self.open_command_palette_with_text(">", None);
    }

    /// 打开快速切换目录面板（无前缀目录导航，对齐 Winc `⌘P`）。
    pub(crate) fn open_quick_dir(&mut self) {
        self.open_command_palette_with_text("", None);
    }

    /// 切换指定模式的命令面板：若面板已打开且正处于该顶层模式则关闭，否则切换到该模式。
    pub(crate) fn toggle_command_palette_mode(&mut self, mode: PaletteMode) {
        let already_in_mode = self
            .tabs_state
            .search_state
            .command_palette
            .as_ref()
            .is_some_and(|p| p.mode == mode && p.sub_picker.is_none());
        if already_in_mode {
            self.close_command_palette();
            return;
        }
        match mode {
            PaletteMode::Commands => self.open_command_palette(),
            PaletteMode::Directory => self.open_quick_dir(),
            PaletteMode::GlobalFind => self.open_global_find(),
            PaletteMode::Tabs => self.open_command_palette_with_text("@", None),
            PaletteMode::Blocks => self.open_command_palette_with_text(":", None),
            PaletteMode::Connect => self.open_command_palette_with_text("~", None),
            PaletteMode::SubPicker(kind) => self.enter_palette_sub_picker(kind),
        }
    }

    /// 以指定初始文本打开统一命令面板；`select_from` 非空时选中 `[select_from..len]` 便于直接覆盖输入。
    pub(crate) fn open_command_palette_with_text(
        &mut self,
        initial: &str,
        select_from: Option<usize>,
    ) {
        if self.window_host.flags.is_settings_window || self.window_host.confirm.is_some() {
            return;
        }
        self.stash_inline_agent_for_switch();
        if self.tabs_state.agent_panel.pending_payload.is_some() {
            self.cancel_agent_pick();
        }
        if self.settings.open {
            self.close_settings();
        }
        self.dismiss_popup();
        self.dismiss_popover(false);
        if self.tabs_state.search_state.find.is_some() {
            self.remember_current_find();
            self.tabs_state.search_state.find = None;
            self.runtime_caches
                .request_state
                .requests
                .retain(|_, &mut (_, k)| k != super::ReqKind::Find);
        }
        self.tabs_state.search_state.command_palette_leaving = None;

        // 复用已打开的面板直接切换模式，不重复播放弹出动画
        if self.tabs_state.search_state.command_palette.is_some() {
            self.record_palette_global_find_history();
            self.restore_palette_theme_preview();
            if let Some(pal) = &mut self.tabs_state.search_state.command_palette {
                pal.sub_picker = None;
                if initial.is_empty() {
                    // 重新切回无前缀目录模式时清空缓存，由 `recompute_command_palette` 触发异步重扫
                    pal.browse_dir = None;
                    pal.cached_subdirs.clear();
                    pal.dir_scanning = false;
                    pal.dir_scan_rx = None;
                }
                pal.field.set_text(initial);
                if let Some(start) = select_from {
                    pal.field.set_caret(start, false);
                    pal.field.set_caret(initial.len(), true);
                } else {
                    pal.field.set_caret(initial.len(), false);
                }
            }
        } else {
            let animations = self.animations_enabled();
            self.runtime_caches.render_cache.scrollbars.reset_target(
                geometry::ScrollbarTarget::CommandPalette,
                false,
                animations,
            );
            let mut state = CommandPaletteState::new();
            state.field.set_text(initial);
            if let Some(start) = select_from {
                state.field.set_caret(start, false);
                state.field.set_caret(initial.len(), true);
            } else {
                state.field.set_caret(initial.len(), false);
            }
            self.tabs_state.search_state.command_palette = Some(Box::new(state));
        }

        self.ime.preedit_cursor = None;
        self.ime.field_preedit.clear();
        self.set_focus(Focus::CommandPalette);
        self.reset_blink();
        self.recompute_command_palette();
    }

    /// 若处于二级主题实时预览且未确认，还原原主题配置。
    fn restore_palette_theme_preview(&mut self) {
        let backup = self
            .tabs_state
            .search_state
            .command_palette
            .as_mut()
            .and_then(|p| p.theme_backup.take());
        let Some(backup) = backup else {
            return;
        };
        match backup {
            ThemePreviewBackup::Ui { dark, prev } => {
                super::appearance::set_configured_theme_id(&mut self.config, dark, prev);
            }
            ThemePreviewBackup::Terminal(prev) => {
                self.config.terminal_theme = prev;
            }
        }
        self.refresh_palette();
    }

    /// 若命令面板当前处于 `/` 全局查找模式且有非空查询词，将其写入共享搜索历史。
    fn record_palette_global_find_history(&mut self) {
        let query = self
            .tabs_state
            .search_state
            .command_palette
            .as_ref()
            .filter(|p| p.mode == PaletteMode::GlobalFind)
            .map(|p| p.effective_query())
            .filter(|q| !q.is_empty())
            .map(str::to_owned);
        if let Some(q) = query {
            self.record_search_history(&q);
        }
    }

    /// 关闭命令面板并归还焦点给当前终端（启用动效时保留最后一帧快照播放 Winc 同款淡出）。
    pub(crate) fn close_command_palette(&mut self) {
        self.record_palette_global_find_history();
        self.restore_palette_theme_preview();
        if let Some(pal) = self.tabs_state.search_state.command_palette.take() {
            self.tabs_state.search_state.command_palette_leaving =
                pal.motion.into_ghost(self.animations_enabled());
            self.ime.field_preedit.clear();
            self.settle_focus();
            self.restore_inline_agent_for_active_pane();
            self.request_redraw();
        }
    }

    /// 进入二级子选择器（在同一张卡片内切换，按 `Esc` 返回 `>` 命令模式）。
    fn enter_palette_sub_picker(&mut self, kind: SubPickerKind) {
        if kind == SubPickerKind::NewShellTab && !self.runtime_caches.probes.shells_probed {
            self.window_host.shell.request_shells_probe();
        }
        let backup = match kind {
            SubPickerKind::UiTheme => {
                let dark = self.theme_state.palette.dark;
                let prev = super::appearance::configured_theme_id(&self.config, dark)
                    .map(str::to_owned);
                Some(ThemePreviewBackup::Ui { dark, prev })
            }
            SubPickerKind::TerminalTheme => {
                Some(ThemePreviewBackup::Terminal(self.config.terminal_theme))
            }
            _ => None,
        };
        if let Some(pal) = &mut self.tabs_state.search_state.command_palette {
            pal.sub_picker = Some(kind);
            pal.theme_backup = backup;
            pal.field.set_text("");
            pal.field.set_caret(0, false);
        }
        self.recompute_command_palette();
    }

    /// 根据当前输入与模式重新计算命令面板全部匹配行。
    pub(super) fn recompute_command_palette(&mut self) {
        let Some((sub_picker, raw_text, browse_dir, subdirs, find_case, find_word, find_regex)) =
            self.tabs_state
                .search_state
                .command_palette
                .as_ref()
                .map(|p| {
                    (
                        p.sub_picker,
                        p.field.text().to_owned(),
                        p.browse_dir.clone(),
                        p.cached_subdirs.clone(),
                        p.find_case,
                        p.find_word,
                        p.find_regex,
                    )
                })
        else {
            return;
        };

        let (mode, query) = if let Some(kind) = sub_picker {
            (PaletteMode::SubPicker(kind), raw_text.as_str())
        } else {
            parse_mode_prefix(&raw_text)
        };

        let mut browse_dir = browse_dir;
        let mut subdirs = subdirs;
        if mode == PaletteMode::Directory && browse_dir.is_none() {
            let candidate = self.initial_palette_browse_dir_candidate();
            self.start_palette_dir_scan(candidate);
            if let Some(pal) = self.tabs_state.search_state.command_palette.as_ref() {
                browse_dir = pal.browse_dir.clone();
                subdirs = pal.cached_subdirs.clone();
            }
        }

        let mut recent_count = 0usize;
        let mut find_invalid = false;
        if matches!(
            mode,
            PaletteMode::Connect | PaletteMode::SubPicker(SubPickerKind::NewAgentTab)
        ) {
            self.ensure_installed_agents_probed();
        }
        if mode == PaletteMode::Connect {
            self.ensure_palette_connect_refreshed();
        }
        let active_pane_remote = if mode == PaletteMode::Directory {
            self.is_active_pane_remote_session()
        } else {
            false
        };
        let rows: Vec<PaletteRow> = match mode {
            PaletteMode::Directory => browse_dir
                .as_deref()
                .map(|dir| filter_directory_rows(dir, &subdirs, query))
                .unwrap_or_default(),
            PaletteMode::Commands => {
                let (indices, rec) = search_commands_with_recent(
                    query,
                    &self.tabs_state.search_state.recent_palette_cmds,
                );
                recent_count = rec;
                indices.into_iter().map(PaletteRow::Command).collect()
            }
            PaletteMode::Tabs => {
                self.sync_agent_snapshots();
                self.collect_palette_tab_rows(query)
            }
            PaletteMode::GlobalFind => {
                match collect_global_find_hits(
                    &self.tabs_state.tabs,
                    query,
                    find_case,
                    find_word,
                    find_regex,
                    GLOBAL_FIND_MAX_PER_PANE,
                    GLOBAL_FIND_MAX_TOTAL,
                ) {
                    Ok(hits) => hits.into_iter().map(PaletteRow::FindHit).collect(),
                    Err(()) => {
                        find_invalid = true;
                        Vec::new()
                    }
                }
            }
            PaletteMode::Blocks => self.collect_palette_block_rows(query),
            PaletteMode::Connect => self.collect_palette_connect_rows(query),
            PaletteMode::SubPicker(kind) => self.collect_palette_sub_rows(kind, query),
        };

        // 主题二级选择器打开时默认选中当前生效的主题
        let initial_sel = if matches!(mode, PaletteMode::SubPicker(SubPickerKind::UiTheme | SubPickerKind::TerminalTheme))
            && query.is_empty()
        {
            rows.iter()
                .position(|r| matches!(r, PaletteRow::SubItem { active: true, .. }))
                .unwrap_or(0)
        } else {
            0
        };

        if let Some(pal) = &mut self.tabs_state.search_state.command_palette {
            pal.mode = mode;
            pal.active_pane_remote = active_pane_remote;
            pal.rows = rows;
            pal.recent_count = recent_count;
            pal.find_invalid = find_invalid;
            pal.selected = initial_sel;
            pal.scroll = 0;
            pal.scroll_acc = 0.0;
            pal.ensure_selected_visible();
        }
        self.apply_selected_theme_preview();
        self.request_redraw();
    }

    fn collect_palette_tab_rows(&self, query: &str) -> Vec<PaletteRow> {
        let q = needle(query);
        let mut items = Vec::new();
        for (tab_idx, tab) in self.tabs_state.tabs.iter().enumerate() {
            let multi_pane = tab.panes().count() > 1;
            for pane in tab.split_order() {
                let snap = self.pane_agent_snapshot(pane.id);
                let agent_name = snap
                    .and_then(|s| s.agent_name.as_deref())
                    .or_else(|| {
                        super::ipc_ops::pane_agent_info_with_custom(
                            pane,
                            &self.prefs_state.prefs.custom_agents,
                        )
                        .map(|(_, name)| name)
                    });
                let pane_tag = self
                    .tabs_state
                    .pane_ui
                    .pane_tags
                    .get(&pane.id)
                    .map(String::as_str);
                let Some((sc, title, subtitle)) = score_palette_tab_row(
                    &q,
                    PaletteTabInput {
                        pane_name: &pane.name,
                        agent_name,
                        osc_title: &pane.title,
                        fallback_label: pane.label(),
                        pane_tag,
                        pane_id: pane.id,
                        multi_pane,
                        cwd: &pane.cwd,
                    },
                ) else {
                    continue;
                };
                let agent_icon = snap.and_then(crate::app::agent_panel::snapshot_badge_icon);
                let visual_state = crate::app::agent_panel::pane_visual_state(pane, snap);
                let has_agent = snap.is_some_and(|s| s.agent_name.is_some());
                let mark = if pane.ended.is_none()
                    && !has_agent
                    && visual_state == crate::app::agent_panel::AgentVisualState::Idle
                {
                    super::ipc_ops::pane_effective_mark(pane)
                } else {
                    None
                };
                let env_name = self.tab_session_env_name(pane);
                let is_active = tab_idx == self.tabs_state.active && pane.id == tab.id;
                items.push((
                    sc,
                    PaletteRow::Tab {
                        tab_idx,
                        pane_id: pane.id,
                        title,
                        subtitle,
                        agent_icon,
                        visual_state,
                        mark,
                        env_name,
                        is_active,
                    },
                ));
            }
        }
        items.sort_by_key(|(sc, _)| *sc);
        items.into_iter().map(|(_, row)| row).collect()
    }

    fn collect_palette_block_rows(&self, query: &str) -> Vec<PaletteRow> {
        let Some(tab) = self.tabs_state.tabs.get(self.tabs_state.active) else {
            return Vec::new();
        };
        let q = needle(query);
        let mut scored = Vec::new();
        for (order, b) in tab.blocks.iter().rev().enumerate() {
            let cmd = b.text.trim();
            if cmd.is_empty() {
                continue;
            }
            let score = if q.is_empty() {
                Some(order as u32)
            } else {
                rate(&q, cmd)
            };
            if let Some(sc) = score {
                scored.push((
                    sc,
                    order,
                    PaletteRow::Block {
                        id: b.id,
                        line: b.command,
                        command: cmd.to_owned(),
                        exit: b.exit,
                        running: b.running(),
                    },
                ));
            }
        }
        scored.sort_by_key(|(sc, ord, _)| (*sc, *ord));
        scored.into_iter().map(|(_, _, row)| row).collect()
    }

    fn collect_palette_connect_rows(&self, query: &str) -> Vec<PaletteRow> {
        let q = needle(query);
        let recents = &self.tabs_state.search_state.shared_history.recent_remotes;
        let mut candidates: Vec<(String, String, &'static str, ConnectTarget)> = Vec::new();

        // 复用 `menu_ops::ordered_ssh_hosts`（合并 `~/.ssh/config` 与历史手动 SSH，与各菜单一致）。
        let ssh_hosts = super::menu_ops::ordered_ssh_hosts(
            &self.tabs_state.search_state.shared_history.recent_ssh_targets,
        );
        for host in ssh_hosts {
            candidates.push((
                host.clone(),
                format!("ssh {host}"),
                "SSH",
                ConnectTarget::SshHost(host),
            ));
        }

        let snap = super::connect_sources::cached_snapshot();
        let mut containers = snap.docker_containers;
        super::state::order_with_recents(&mut containers, |c| c.name.as_str(), recents);
        for c in containers {
            let detail = if c.image.is_empty() {
                format!("docker exec -it {}", c.name)
            } else {
                c.image
            };
            candidates.push((
                c.name.clone(),
                detail,
                "Docker",
                ConnectTarget::DockerContainer(c.name),
            ));
        }
        if snap.hc_bin.is_some() {
            candidates.push((
                crate::i18n::tr("新建 Herdr 终端", "New Herdr Terminal").to_owned(),
                "hc run".to_owned(),
                "Herdr",
                ConnectTarget::HcNew,
            ));
            let mut live_items = snap.hc_live;
            super::state::order_with_recents(
                &mut live_items,
                |item| item.address.split('/').next().unwrap_or(&item.address),
                recents,
            );
            for live in live_items {
                candidates.push((
                    live.address.clone(),
                    live.cwd,
                    "Herdr",
                    ConnectTarget::HcLive(live.address),
                ));
            }
            let mut machines = snap.hc_machines;
            super::state::order_with_recents(&mut machines, |m| m.name.as_str(), recents);
            for m in machines {
                candidates.push((
                    m.name.clone(),
                    m.target,
                    "Herdr",
                    ConnectTarget::HcMachine(m.name),
                ));
            }
        }

        let tui_mask = self.effective_installed_agents_mask();
        for kind in AgentKind::ALL {
            if (tui_mask & kind.bit()) == 0 {
                continue;
            }
            candidates.push((
                kind.display_name().to_owned(),
                kind.default_binary_name().to_owned(),
                "Agent",
                ConnectTarget::Agent(kind),
            ));
        }
        for (idx, custom) in self.prefs_state.prefs.custom_agents.iter().enumerate() {
            candidates.push((
                custom.name.clone(),
                custom.command.clone(),
                "Agent",
                ConnectTarget::CustomAgent(idx),
            ));
        }

        let mut scored = Vec::new();
        for (idx, (label, detail, tag, target)) in candidates.into_iter().enumerate() {
            let score = if q.is_empty() {
                Some(idx as u32)
            } else {
                [label.as_str(), detail.as_str(), tag]
                    .into_iter()
                    .filter_map(|t| rate(&q, t))
                    .min()
            };
            if let Some(sc) = score {
                scored.push((
                    sc,
                    idx,
                    PaletteRow::Connect {
                        label,
                        detail,
                        tag,
                        target,
                    },
                ));
            }
        }
        scored.sort_by_key(|(sc, idx, _)| (*sc, *idx));
        scored.into_iter().map(|(_, _, row)| row).collect()
    }

    fn collect_palette_sub_rows(&self, kind: SubPickerKind, query: &str) -> Vec<PaletteRow> {
        let q = needle(query);
        let mut items: Vec<(String, String, bool, SubPickerAction)> = Vec::new();
        match kind {
            SubPickerKind::UiTheme => {
                let dark = self.theme_state.palette.dark;
                let saved_id = self
                    .tabs_state
                    .search_state
                    .command_palette
                    .as_ref()
                    .and_then(|p| match p.theme_backup.as_ref() {
                        Some(ThemePreviewBackup::Ui { dark: d, prev }) if *d == dark => {
                            Some(prev.as_deref())
                        }
                        _ => None,
                    })
                    .unwrap_or_else(|| super::appearance::configured_theme_id(&self.config, dark));
                let active_idx = self.theme_state.themes.index(dark, saved_id);
                for (i, entry) in super::appearance::visible_theme_entries(
                    &self.theme_state.themes,
                    dark,
                    saved_id,
                ) {
                    items.push((
                        entry.name().to_owned(),
                        entry.id.to_string(),
                        i == active_idx,
                        SubPickerAction::UiTheme {
                            dark,
                            id: entry.id.to_string(),
                        },
                    ));
                }
            }
            SubPickerKind::TerminalTheme => {
                let saved_choice = self
                    .tabs_state
                    .search_state
                    .command_palette
                    .as_ref()
                    .and_then(|p| match p.theme_backup.as_ref() {
                        Some(ThemePreviewBackup::Terminal(prev)) => Some(*prev),
                        _ => None,
                    })
                    .unwrap_or(self.config.terminal_theme);
                let cur = saved_choice.unwrap_or(ThemeChoice::Auto);
                items.push((
                    tr("跟随应用主题", "Follow App Theme").to_owned(),
                    "Auto".to_owned(),
                    cur == ThemeChoice::Auto,
                    SubPickerAction::TerminalTheme(None),
                ));
                items.push((
                    tr("始终深色终端", "Always Dark Terminal").to_owned(),
                    "Dark".to_owned(),
                    cur == ThemeChoice::Dark,
                    SubPickerAction::TerminalTheme(Some(ThemeChoice::Dark)),
                ));
                items.push((
                    tr("始终浅色终端", "Always Light Terminal").to_owned(),
                    "Light".to_owned(),
                    cur == ThemeChoice::Light,
                    SubPickerAction::TerminalTheme(Some(ThemeChoice::Light)),
                ));
            }
            SubPickerKind::NewAgentTab => {
                let tui_mask = self.effective_installed_agents_mask();
                for agent in AgentKind::ALL {
                    if (tui_mask & agent.bit()) == 0 {
                        continue;
                    }
                    items.push((
                        agent.display_name().to_owned(),
                        agent.default_binary_name().to_owned(),
                        false,
                        SubPickerAction::NewAgent(agent),
                    ));
                }
                for (idx, custom) in self.prefs_state.prefs.custom_agents.iter().enumerate() {
                    items.push((
                        custom.name.clone(),
                        custom.command.clone(),
                        false,
                        SubPickerAction::NewCustomAgent(idx),
                    ));
                }
            }
            SubPickerKind::NewShellTab => {
                for choice in self.effective_shells() {
                    items.push((
                        choice.name.clone(),
                        choice.program.clone(),
                        false,
                        SubPickerAction::NewShell {
                            program: choice.program,
                            args: choice.args,
                        },
                    ));
                }
            }
            SubPickerKind::RecentDirs => {
                let self_remote_dirs: Vec<String>;
                let (dirs, remote, current) = if let Some(tab) =
                    self.tabs_state.tabs.get(self.tabs_state.active)
                {
                    let scope = self.dir_scope_for_pane(tab);
                    let remote = matches!(scope, super::terminal::recent_dirs::DirScope::Remote(_));
                    let current = if tab.cwd.is_empty() {
                        None
                    } else {
                        let lossy = String::from_utf8_lossy(&tab.cwd);
                        super::terminal::recent_dirs::normalize_dir(&lossy)
                    };
                    let slice: &[String] = match scope {
                        super::terminal::recent_dirs::DirScope::Local => &self
                            .tabs_state
                            .search_state
                            .shared_history
                            .recent_local_dirs,
                        super::terminal::recent_dirs::DirScope::Remote(key) => {
                            self_remote_dirs = self
                                .tabs_state
                                .session_lifecycle
                                .remote_recent_dirs
                                .get(&key)
                                .cloned()
                                .unwrap_or_default();
                            &self_remote_dirs
                        }
                    };
                    (slice.to_vec(), remote, current)
                } else {
                    (Vec::new(), false, None)
                };
                for dir in dirs {
                    if current.as_deref() == Some(dir.as_str()) {
                        continue;
                    }
                    let (leaf, parent) =
                        super::terminal::recent_dirs::dir_label(&dir, remote);
                    items.push((
                        leaf,
                        parent,
                        false,
                        SubPickerAction::GotoRecentDir { path: dir, remote },
                    ));
                }
            }
        }

        let mut scored = Vec::new();
        for (idx, (label, detail, active, action)) in items.into_iter().enumerate() {
            let score = if q.is_empty() {
                Some(idx as u32)
            } else {
                [label.as_str(), detail.as_str()]
                    .into_iter()
                    .filter_map(|t| rate(&q, t))
                    .min()
            };
            if let Some(sc) = score {
                scored.push((
                    sc,
                    idx,
                    PaletteRow::SubItem {
                        label,
                        detail,
                        active,
                        action,
                    },
                ));
            }
        }
        scored.sort_by_key(|(sc, idx, _)| (*sc, *idx));
        scored.into_iter().map(|(_, _, row)| row).collect()
    }

    /// 主题二级选择器上下移动时实时预览当前选中主题。
    fn apply_selected_theme_preview(&mut self) {
        let action = self
            .tabs_state
            .search_state
            .command_palette
            .as_ref()
            .and_then(|p| p.rows.get(p.selected))
            .and_then(|row| match row {
                PaletteRow::SubItem { action, .. } => Some(action.clone()),
                _ => None,
            });
        match action {
            Some(SubPickerAction::UiTheme { dark, id }) => {
                super::appearance::set_configured_theme_id(&mut self.config, dark, Some(id));
                self.refresh_palette();
            }
            Some(SubPickerAction::TerminalTheme(choice)) => {
                self.config.terminal_theme = choice;
                self.refresh_palette();
            }
            _ => {}
        }
    }

    /// 在目录导航模式下按 `Tab`（或末尾 `→`）在面板内进入选中子目录或 `..` 上级目录。
    fn drill_directory_in_palette(&mut self) -> bool {
        let next_dir = self
            .tabs_state
            .search_state
            .command_palette
            .as_ref()
            .filter(|p| p.mode == PaletteMode::Directory)
            .and_then(|p| p.rows.get(p.selected))
            .and_then(|row| match row {
                PaletteRow::Dir { path, .. } => Some(path.clone()),
                _ => None,
            });
        let Some(dir) = next_dir else {
            return false;
        };
        if let Some(pal) = &mut self.tabs_state.search_state.command_palette {
            pal.field.set_text("");
            pal.field.set_caret(0, false);
        }
        self.start_palette_dir_scan(Some(dir));
        self.recompute_command_palette();
        true
    }

    /// 向当前活动终端发送 `cd <target>\r`；若当前窗格为远端会话（SSH / 远程 Herdr）、已退出、
    /// 已锁定或处于全屏 TUI（`ALT_SCREEN`），则改为在目标本机目录新建本地标签页，避免误注入。
    fn send_cd_to_active_terminal(&mut self, target: &Path) {
        let is_remote = self.is_active_pane_remote_session();
        let Some((pane_id, fallback_new_tab)) =
            self.tabs_state.tabs.get(self.tabs_state.active).map(|tab| {
                let locked = self.tabs_state.pane_ui.locked_panes.contains(&tab.id);
                let unsafe_to_inject = is_remote
                    || tab.ended.is_some()
                    || locked
                    || tab.modes.has(Modes::ALT_SCREEN);
                (tab.id, unsafe_to_inject)
            })
        else {
            self.new_tab(os_bytes(target.as_os_str()));
            return;
        };
        if fallback_new_tab {
            self.new_tab(os_bytes(target.as_os_str()));
            return;
        }
        let cmd = format!("cd {}\r", shell_quote_path(target));
        self.send_to_pane_transport(
            pane_id,
            &ToHelper::Input {
                tab: pane_id,
                bytes: cmd.into_bytes(),
                rest: 0,
            },
        );
    }

    /// 执行命令面板中第 `result_idx` 条命中项（`shift = true` 时在目录模式新建标签、命令块模式重跑命令）。
    pub(super) fn execute_command_palette_item(&mut self, result_idx: usize, shift: bool) {
        let Some((row, find_query, find_case, find_word, find_regex)) = self
            .tabs_state
            .search_state
            .command_palette
            .as_ref()
            .and_then(|p| {
                Some((
                    p.rows.get(result_idx)?.clone(),
                    p.effective_query().to_owned(),
                    p.find_case,
                    p.find_word,
                    p.find_regex,
                ))
            })
        else {
            return;
        };

        match row {
            PaletteRow::Dir { path, .. } => {
                self.close_command_palette();
                if shift {
                    self.new_tab(os_bytes(path.as_os_str()));
                } else {
                    self.send_cd_to_active_terminal(&path);
                }
            }
            PaletteRow::Command(item_idx) => {
                let Some(item) = PALETTE_ITEMS.get(item_idx).copied() else {
                    return;
                };
                let recent = &mut self.tabs_state.search_state.recent_palette_cmds;
                recent.retain(|&i| i != item_idx);
                recent.insert(0, item_idx);
                recent.truncate(MAX_RECENT_CMDS);

                match item.cmd {
                    PaletteCmd::SubPicker(kind) => {
                        self.enter_palette_sub_picker(kind);
                    }
                    PaletteCmd::SwitchPrefix(prefix) => {
                        self.open_command_palette_with_text(prefix, None);
                    }
                    PaletteCmd::Shortcut(ShortcutAction::QuickOpenDir) => {
                        self.open_quick_dir();
                    }
                    PaletteCmd::Shortcut(ShortcutAction::GlobalFind) => {
                        self.open_global_find();
                    }
                    PaletteCmd::Shortcut(action) => {
                        self.close_command_palette();
                        let _ = self.execute_shortcut_action(action);
                    }
                    PaletteCmd::Menu(menu) => {
                        self.close_command_palette();
                        self.execute_menu_command(menu);
                    }
                }
            }
            PaletteRow::Tab {
                tab_idx, pane_id, ..
            } => {
                self.close_command_palette();
                self.activate_tab(tab_idx);
                if let Some(at) = self
                    .tabs_state
                    .tabs
                    .get(tab_idx)
                    .and_then(|t| t.pane_index(pane_id))
                {
                    self.focus_pane(at);
                }
                self.request_redraw();
            }
            PaletteRow::FindHit(hit) => {
                self.close_command_palette();
                self.jump_to_global_find_result(
                    hit,
                    &find_query,
                    find_case,
                    find_word,
                    find_regex,
                );
            }
            PaletteRow::Block { id, line, .. } => {
                self.close_command_palette();
                if shift {
                    self.rerun_block_command(id);
                } else if let Some(tab) = self.tabs_state.tabs.get_mut(self.tabs_state.active) {
                    tab.jump = Some(id);
                    tab.reveal(line);
                    self.fetch_missing_history();
                    self.request_redraw();
                }
            }
            PaletteRow::Connect { target, .. } => {
                self.close_command_palette();
                match target {
                    ConnectTarget::SshHost(host) => self.connect_ssh_host(host),
                    ConnectTarget::DockerContainer(name) => self.connect_docker_container(&name),
                    ConnectTarget::HcNew => self.connect_hc_new(),
                    ConnectTarget::HcLive(address) => self.connect_hc_live(&address),
                    ConnectTarget::HcMachine(name) => self.connect_hc_machine(&name),
                    ConnectTarget::Agent(kind) => self.open_new_agent_tab(kind),
                    ConnectTarget::CustomAgent(idx) => {
                        if let Some(agent) = self.prefs_state.prefs.custom_agents.get(idx).cloned() {
                            self.open_new_custom_agent_tab(&agent);
                        }
                    }
                }
            }
            PaletteRow::SubItem { action, .. } => {
                // 确认选中后清空 theme_backup，防止 close_command_palette 还原主题
                if let Some(pal) = &mut self.tabs_state.search_state.command_palette {
                    pal.theme_backup = None;
                }
                match action {
                    SubPickerAction::UiTheme { dark, id } => {
                        super::appearance::set_configured_theme_id(
                            &mut self.config,
                            dark,
                            Some(id),
                        );
                        self.refresh_palette();
                        self.save_config();
                        self.close_command_palette();
                    }
                    SubPickerAction::TerminalTheme(choice) => {
                        self.config.terminal_theme = choice;
                        self.refresh_palette();
                        self.save_config();
                        self.close_command_palette();
                    }
                    SubPickerAction::NewAgent(kind) => {
                        self.close_command_palette();
                        self.open_new_agent_tab(kind);
                    }
                    SubPickerAction::NewCustomAgent(idx) => {
                        self.close_command_palette();
                        if let Some(agent) = self.prefs_state.prefs.custom_agents.get(idx).cloned() {
                            self.open_new_custom_agent_tab(&agent);
                        }
                    }
                    SubPickerAction::NewShell { program, args } => {
                        self.close_command_palette();
                        let cwd = self.active_cwd();
                        self.new_tab_with_shell(cwd, Some((program, args)));
                    }
                    SubPickerAction::GotoRecentDir { path, remote } => {
                        self.close_command_palette();
                        if shift && !remote {
                            self.new_tab(path.into_bytes());
                            return;
                        }
                        let Some((pane_id, busy)) =
                            self.tabs_state.tabs.get(self.tabs_state.active).map(|tab| {
                                let busy = tab.ended.is_some()
                                    || tab.modes.has(Modes::ALT_SCREEN)
                                    || super::ipc_ops::pane_effective_busy(tab).is_some();
                                (tab.id, busy)
                            })
                        else {
                            return;
                        };
                        if busy {
                            self.show_notice_level(
                                super::NoticeLevel::Info,
                                tr(
                                    "当前终端正在运行程序或处于全屏应用，无法切换目录",
                                    "The terminal is busy or in a full-screen app; cannot change directory",
                                )
                                .to_owned(),
                            );
                            return;
                        }
                        let bytes = super::terminal::recent_dirs::cd_command_bytes(&path);
                        self.send_to_pane_transport(
                            pane_id,
                            &ToHelper::Input {
                                tab: pane_id,
                                bytes,
                                rest: 0,
                            },
                        );
                    }
                }
            }
        }
    }

    /// 处理命令面板聚焦时的键盘输入。
    pub(super) fn on_key_command_palette(&mut self, event: &KeyEvent, cmd: bool) {
        if event.state != ElementState::Pressed {
            return;
        }
        if !self.ime.field_preedit.is_empty()
            && matches!(
                event.logical_key,
                Key::Named(
                    NamedKey::Escape
                        | NamedKey::Enter
                        | NamedKey::Tab
                        | NamedKey::ArrowUp
                        | NamedKey::ArrowDown
                        | NamedKey::PageUp
                        | NamedKey::PageDown
                )
            )
        {
            return;
        }
        if let Some(chord) = KeyChord::from_winit(event, self.pointer.input_state.modifiers) {
            if self.prefs_state.shortcuts.matches(ShortcutAction::ShowCommands, chord) {
                self.toggle_command_palette_mode(PaletteMode::Commands);
                return;
            }
            if self.prefs_state.shortcuts.matches(ShortcutAction::QuickOpenDir, chord) {
                self.toggle_command_palette_mode(PaletteMode::Directory);
                return;
            }
            if self.prefs_state.shortcuts.matches(ShortcutAction::GlobalFind, chord) {
                self.toggle_command_palette_mode(PaletteMode::GlobalFind);
                return;
            }
        }

        let ctrl = self.pointer.input_state.modifiers.control_key();
        let shift = self.pointer.input_state.modifiers.shift_key();
        match &event.logical_key {
            Key::Named(NamedKey::Escape) => {
                // 二级子选择器按 Esc 先还原预览并返回 `>` 命令列表
                if self
                    .tabs_state
                    .search_state
                    .command_palette
                    .as_ref()
                    .is_some_and(|p| p.sub_picker.is_some())
                {
                    self.restore_palette_theme_preview();
                    if let Some(pal) = &mut self.tabs_state.search_state.command_palette {
                        pal.sub_picker = None;
                        pal.field.set_text(">");
                        pal.field.set_caret(1, false);
                    }
                    self.recompute_command_palette();
                } else {
                    self.close_command_palette();
                }
                return;
            }
            Key::Named(NamedKey::Enter) => {
                if let Some(sel) = self
                    .tabs_state
                    .search_state
                    .command_palette
                    .as_ref()
                    .filter(|p| !p.rows.is_empty())
                    .map(|p| p.selected.min(p.rows.len() - 1))
                {
                    self.execute_command_palette_item(sel, shift);
                }
                return;
            }
            Key::Named(NamedKey::Tab) => {
                if self.drill_directory_in_palette() {
                    return;
                }
            }
            Key::Named(NamedKey::ArrowRight)
                if !shift
                    && !cmd
                    && self
                        .tabs_state
                        .search_state
                        .command_palette
                        .as_ref()
                        .is_some_and(|p| {
                            p.mode == PaletteMode::Directory
                                && p.field.caret() == p.field.text().len()
                        }) =>
            {
                if self.drill_directory_in_palette() {
                    return;
                }
            }
            Key::Named(NamedKey::ArrowUp) => {
                self.move_palette_selection(-1);
                return;
            }
            Key::Named(NamedKey::ArrowDown) => {
                self.move_palette_selection(1);
                return;
            }
            Key::Named(NamedKey::PageUp) => {
                self.move_palette_selection(-(PALETTE_VISIBLE_ROWS as isize));
                return;
            }
            Key::Named(NamedKey::PageDown) => {
                self.move_palette_selection(PALETTE_VISIBLE_ROWS as isize);
                return;
            }
            Key::Character(s) if ctrl && !cmd && s.eq_ignore_ascii_case("p") => {
                self.move_palette_selection(-1);
                return;
            }
            Key::Character(s) if ctrl && !cmd && s.eq_ignore_ascii_case("n") => {
                self.move_palette_selection(1);
                return;
            }
            _ => {}
        }

        let mut changed = false;
        let _ = self.clipboard_mut();
        if let Some(pal) = &mut self.tabs_state.search_state.command_palette {
            let before = pal.field.text().to_owned();
            let clip = self.window_host.clipboard.as_mut();
            handle_field_key(&mut pal.field, event, self.pointer.input_state.modifiers, cmd, clip);
            changed = pal.field.text() != before;
        }
        if changed {
            self.recompute_command_palette();
        }
        self.reset_blink();
        self.request_redraw();
    }

    fn move_palette_selection(&mut self, delta: isize) {
        let Some(pal) = &mut self.tabs_state.search_state.command_palette else {
            return;
        };
        let len = pal.rows.len();
        if len == 0 {
            return;
        }
        if delta == -1 && pal.selected == 0 {
            pal.selected = len - 1;
        } else if delta == 1 && pal.selected + 1 >= len {
            pal.selected = 0;
        } else {
            let next = (pal.selected as isize + delta).clamp(0, (len - 1) as isize) as usize;
            pal.selected = next;
        }
        pal.ensure_selected_visible();
        self.apply_selected_theme_preview();
        self.request_redraw();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn search_palette_matches_chinese_english_and_pinyin() {
        let (by_zh, _) = search_commands_with_recent("拆分", &[]);
        assert!(by_zh.iter().any(|&i| PALETTE_ITEMS[i].zh == "向右拆分"));

        let (by_en, _) = search_commands_with_recent("split right", &[]);
        assert_eq!(PALETTE_ITEMS[by_en[0]].en, "Split Right");

        let (by_initials, _) = search_commands_with_recent("sz", &[]);
        assert_eq!(PALETTE_ITEMS[by_initials[0]].zh, "打开设置");

        let (by_full_pinyin, _) = search_commands_with_recent("qingping", &[]);
        assert_eq!(PALETTE_ITEMS[by_full_pinyin[0]].zh, "清空屏幕与回滚");
    }

    #[test]
    fn matched_indices_highlights_contiguous_and_subsequence() {
        let q = needle("拆分");
        assert_eq!(matched_indices(&q, "向右拆分"), vec![2, 3]);

        let q2 = needle("sr");
        assert_eq!(matched_indices(&q2, "Split Right"), vec![0, 6]);
    }

    #[test]
    fn parse_mode_prefix_routes_all_modes() {
        assert_eq!(parse_mode_prefix(">split"), (PaletteMode::Commands, "split"));
        assert_eq!(parse_mode_prefix("＞ split"), (PaletteMode::Commands, "split"));
        assert_eq!(parse_mode_prefix("> "), (PaletteMode::Commands, ""));
        assert_eq!(parse_mode_prefix("@tab"), (PaletteMode::Tabs, "tab"));
        assert_eq!(parse_mode_prefix("＠tab"), (PaletteMode::Tabs, "tab"));
        assert_eq!(parse_mode_prefix("/err"), (PaletteMode::GlobalFind, "err"));
        assert_eq!(parse_mode_prefix("／err"), (PaletteMode::GlobalFind, "err"));
        assert_eq!(parse_mode_prefix(":git"), (PaletteMode::Blocks, "git"));
        assert_eq!(parse_mode_prefix("：git"), (PaletteMode::Blocks, "git"));
        assert_eq!(parse_mode_prefix("~prod"), (PaletteMode::Connect, "prod"));
        assert_eq!(parse_mode_prefix("～prod"), (PaletteMode::Connect, "prod"));
        assert_eq!(parse_mode_prefix("〜claude"), (PaletteMode::Connect, "claude"));
        assert_eq!(parse_mode_prefix("src"), (PaletteMode::Directory, "src"));
        assert_eq!(parse_mode_prefix(""), (PaletteMode::Directory, ""));
    }

    #[test]
    fn filter_directory_rows_handles_parent_and_hidden_dirs() {
        let dir = PathBuf::from("/tmp/project");
        let subdirs = vec![
            ".git".to_owned(),
            "crates".to_owned(),
            "docs".to_owned(),
        ];
        // 空查询：包含 `..`，隐藏 `.git`
        let rows = filter_directory_rows(&dir, &subdirs, "");
        let names: Vec<&str> = rows
            .iter()
            .filter_map(|r| match r {
                PaletteRow::Dir { name, .. } => Some(name.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(names, vec!["..", "crates", "docs"]);

        // 输入 `.` 开头时显示隐藏目录
        let hidden = filter_directory_rows(&dir, &subdirs, ".g");
        let hidden_names: Vec<&str> = hidden
            .iter()
            .filter_map(|r| match r {
                PaletteRow::Dir { name, .. } => Some(name.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(hidden_names, vec![".git"]);
    }

    #[test]
    fn score_palette_tab_row_matches_renamed_tab_agent_and_pane_tag() {
        // 1. 用户手动重命名 `tab.name` 优先作为显示标题，且可直接搜索命中
        let q_name = needle("部署");
        let (sc, title, sub) = score_palette_tab_row(
            &q_name,
            PaletteTabInput {
                pane_name: "部署监控",
                agent_name: Some("Claude"),
                osc_title: "bash",
                fallback_label: "zsh",
                pane_tag: Some("prod"),
                pane_id: 2,
                multi_pane: true,
                cwd: b"/tmp/app",
            },
        )
        .expect("should match renamed tab.name");
        assert!(sc < 10_000);
        assert_eq!(title, "部署监控");
        assert!(sub.contains("#prod"));
        assert!(sub.contains("#2"));

        // 2. 无手动重命名且无 OSC 标题时，复用 `resolve_agent_pane_heading` 展示 Agent 名并支持检索
        let q_agent = needle("claude");
        let (_, agent_title, _) = score_palette_tab_row(
            &q_agent,
            PaletteTabInput {
                pane_name: "",
                agent_name: Some("Claude"),
                osc_title: "",
                fallback_label: "zsh",
                pane_tag: None,
                pane_id: 1,
                multi_pane: false,
                cwd: b"/tmp/app",
            },
        )
        .expect("should match agent heading");
        assert_eq!(agent_title, "Claude");

        // 3. `pane_tags` 可直接通过 `@` 检索命中
        let q_tag = needle("backend");
        let (_, _, tag_sub) = score_palette_tab_row(
            &q_tag,
            PaletteTabInput {
                pane_name: "",
                agent_name: None,
                osc_title: "cargo test",
                fallback_label: "zsh",
                pane_tag: Some("backend"),
                pane_id: 3,
                multi_pane: false,
                cwd: b"/tmp/srv",
            },
        )
        .expect("should match pane tag");
        assert!(tag_sub.starts_with("#backend"));
    }
}
