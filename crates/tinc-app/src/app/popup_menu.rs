//! 窗口内绘制的弹出菜单（直接沿用上游 `winc-app/src/app/input/context_menu/popup.rs` 的数据结构、
//! 交互状态机与键盘/鼠标/滚轮语义）。
//!
//! 在非 macOS 平台（Linux / Windows）替代原生 `NSMenu`：统一承载顶栏应用菜单、右键上下文菜单、
//! 新建 Agent/连接下拉菜单以及设置页下拉选框，并支持多级子菜单展开、滚轮滚动、方向键导航与
//! 单级纯命令菜单的键入筛选。

#![cfg_attr(target_os = "macos", allow(dead_code))]

use std::borrow::Cow;

use cpui_render::Rect;
use winit::event::{KeyEvent, MouseButton};
use winit::keyboard::{Key, NamedKey};

use crate::app::shortcuts::{ShortcutAction, ShortcutMap};
use crate::i18n::tr;
use crate::menu::{MenuCommand, PopupEntry};

use super::TincApp;

/// 菜单上下的内边距（逻辑像素，对齐 Winc `POPUP_PAD`）。
pub(crate) const POPUP_PAD: f32 = 5.0;
/// 左边打勾那一列的宽度（逻辑像素，对齐 Winc `CHECK_COLUMN`）。
pub(crate) const CHECK_COLUMN: f32 = 24.0;
/// 有图标的菜单中图标那一列的宽度（逻辑像素，对齐 Winc `ICON_COLUMN`）。
pub(crate) const ICON_COLUMN: f32 = 22.0;

/// 弹出菜单中的一行（对齐 Winc `PopupRow`）。
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum PopupRow {
    /// 分隔线。
    Separator,
    /// 可执行命令项（含可选副标题、Agent 图标、动态快捷键与勾选状态）。
    Item {
        title: Cow<'static, str>,
        subtitle: Option<Cow<'static, str>>,
        command: MenuCommand,
        key: String,
        enabled: bool,
        checked: bool,
        checkable: bool,
        icon: Option<crate::menu::MenuIcon>,
    },
    /// 子菜单项。
    Submenu {
        title: Cow<'static, str>,
        rows: Vec<PopupRow>,
    },
    /// 键入筛选时首行显示的搜索词（不可选中）。
    Query(String),
}

impl PopupRow {
    /// 是否可以悬停和选中；分隔线、筛选行和禁用项返回 `false`。
    pub(crate) fn selectable(&self) -> bool {
        match self {
            Self::Separator | Self::Query(_) => false,
            Self::Item { enabled, .. } => *enabled,
            Self::Submenu { .. } => true,
        }
    }

    /// 是否在停留时展开子菜单。
    fn expands(&self) -> bool {
        matches!(self, Self::Submenu { .. })
    }
}

/// 打开着的一级菜单（最外层或展开的子菜单，对齐 Winc `PopupLevel`）。
#[derive(Debug, Clone, Default)]
pub(crate) struct PopupLevel {
    /// 各行。
    pub rows: Vec<PopupRow>,
    /// 子菜单展开自上一级的哪一行下标；最外层为 `None`。
    pub parent: Option<usize>,
    /// 鼠标或键盘当前停留的行下标。
    pub hover: Option<usize>,
    /// 内容高度超出菜单可视高度时的滚动偏移（逻辑像素）。
    pub scroll: f32,
    /// 绘制时记下的外框矩形。
    pub rect: Rect,
    /// 绘制时记下的各行矩形（已减去滚动偏移），与 `rows` 一一对应。
    pub row_rects: Vec<Rect>,
    /// 内容总高度（逻辑像素）。
    pub content: f32,
}

/// 窗口内绘制的多级弹出菜单（对齐 Winc `PopupMenu`）。
#[derive(Debug, Clone)]
pub(crate) struct PopupMenu {
    /// 打开着的各级菜单，第 0 级是根菜单。
    pub levels: Vec<PopupLevel>,
    /// 弹出锚点：默认左上角；`right_aligned` 为真时为右上角。
    pub at: (f32, f32),
    /// 是否向右对齐向左展开。
    pub right_aligned: bool,
    /// 第一级菜单最小宽度（逻辑像素）。
    pub min_width: f32,
    /// 是否由顶栏应用菜单按钮触发（再次点击同一按钮时切换关闭）。
    pub is_app_menu: bool,
    /// 键入筛选文字。
    pub query: String,
    /// 开始筛选前第一级的完整行列表。
    all: Option<Vec<PopupRow>>,
    /// 鼠标按下时命中的可执行项 `(按键, 层级, 行下标)`，松开仍在同一项时触发。
    pressed: Option<(MouseButton, usize, usize)>,
}

enum Outcome {
    Redraw,
    Choose(MenuCommand),
    Dismiss,
}

impl PopupMenu {
    /// 从 `PopupEntry` 列表构建窗口内弹出菜单，自动查表填充当前平台的动态快捷键文案，
    /// 并去除首尾及连续重复的分隔线（对齐 Winc `popup_rows`）。
    pub(crate) fn from_entries(
        entries: &[PopupEntry],
        shortcuts: &ShortcutMap,
        at: (f32, f32),
        right_aligned: bool,
        min_width: f32,
        is_app_menu: bool,
    ) -> Self {
        let rows = build_rows(entries, shortcuts);
        Self {
            levels: vec![PopupLevel {
                rows,
                ..PopupLevel::default()
            }],
            at,
            right_aligned,
            min_width,
            is_app_menu,
            query: String::new(),
            all: None,
            pressed: None,
        }
    }

    /// 第 `level` 级筛选前的全部行（保证筛选过程中勾选列宽不变、各行不抖动）。
    pub(crate) fn unfiltered(&self, level: usize) -> &[PopupRow] {
        match (level, &self.all) {
            (0, Some(all)) => all,
            _ => self.levels.get(level).map_or(&[], |lvl| &lvl.rows),
        }
    }

    /// 仅单级且不含子菜单的纯列表菜单允许键入文字筛选（对齐 Winc `filterable`）。
    fn filterable(&self) -> bool {
        let rows = self.all.as_ref().unwrap_or(&self.levels[0].rows);
        self.levels.len() == 1
            && !rows.iter().any(|r| matches!(r, PopupRow::Submenu { .. }))
    }

    /// 更新筛选关键词并刷新第一级菜单行。
    fn set_query(&mut self, query: String) {
        self.pressed = None;
        if self.all.is_none() {
            let rect = self.levels[0].rect;
            if rect.w > 0.0 {
                self.at = (rect.x, rect.y);
                self.min_width = rect.w;
                self.right_aligned = false;
            }
            self.all = Some(self.levels[0].rows.clone());
        }
        let all = self.all.as_deref().unwrap_or_default();
        let rows = if query.is_empty() {
            let rows = all.to_vec();
            self.all = None;
            rows
        } else {
            filtered_rows(all, &query)
        };
        self.query = query;
        let level = &mut self.levels[0];
        level.rows = rows;
        level.scroll = 0.0;
        level.hover = level.rows.iter().position(PopupRow::selectable);
    }

    /// 命中测试：返回 `(层级, 可选行下标)`；从最上层子菜单往回查。
    pub(crate) fn hit(&self, x: f32, y: f32) -> Option<(usize, Option<usize>)> {
        self.levels.iter().enumerate().rev().find_map(|(l, level)| {
            if !level.rect.contains(x, y) {
                return None;
            }
            let row = level.row_rects.iter().position(|r| {
                r.contains(x, y) && r.y >= level.rect.y && r.bottom() <= level.rect.bottom() + 0.5
            });
            Some((l, row))
        })
    }

    fn hit_command(&self, level: usize, row: usize) -> Option<MenuCommand> {
        match self.levels.get(level)?.rows.get(row)? {
            PopupRow::Item {
                enabled: true,
                command,
                ..
            } => Some(*command),
            _ => None,
        }
    }

    /// 停在第 `level` 级第 `row` 行：收起更深子菜单；若该行是子菜单则展开。
    fn hover(&mut self, level: usize, row: Option<usize>) {
        self.levels.truncate(level + 1);
        let current = &mut self.levels[level];
        current.hover = row.filter(|&r| current.rows.get(r).is_some_and(PopupRow::selectable));
        let Some(r) = current.hover else {
            return;
        };
        let child_rows = match &current.rows[r] {
            PopupRow::Submenu { rows, .. } => Some(rows.clone()),
            _ => None,
        };
        if let Some(rows) = child_rows {
            self.levels.push(PopupLevel {
                rows,
                parent: Some(r),
                ..PopupLevel::default()
            });
        }
    }

    /// 在最深一级菜单中上下移动选中行（跳过分隔线与禁用项，两端绕回）。
    fn step(&mut self, down: bool) {
        let level = self.levels.len() - 1;
        let current = &self.levels[level];
        let n = current.rows.len();
        if n == 0 {
            return;
        }
        let mut i = current.hover.unwrap_or(if down { n - 1 } else { 0 });
        for _ in 0..n {
            i = if down { (i + 1) % n } else { (i + n - 1) % n };
            if current.rows[i].selectable() {
                break;
            }
        }
        if current.rows[i].selectable() {
            self.levels[level].hover = Some(i);
            self.reveal(level, i);
        }
    }

    /// 滚动指定层级使第 `row` 行完整露出。
    fn reveal(&mut self, level: usize, row: usize) {
        let level = &mut self.levels[level];
        let (Some(rect), true) = (level.row_rects.get(row), level.rect.h > 0.0) else {
            return;
        };
        let top = level.rect.y + POPUP_PAD;
        let bottom = level.rect.bottom() - POPUP_PAD;
        if rect.y < top {
            level.scroll -= top - rect.y;
        } else if rect.bottom() > bottom {
            level.scroll += rect.bottom() - bottom;
        }
        level.scroll = level.scroll.max(0.0);
    }
}

fn build_rows(entries: &[PopupEntry], shortcuts: &ShortcutMap) -> Vec<PopupRow> {
    let any_checked = entries
        .iter()
        .any(|e| matches!(e, PopupEntry::Item { checked: true, .. }));
    let mut rows = Vec::with_capacity(entries.len());
    for entry in entries {
        match entry {
            PopupEntry::Separator => {
                if rows.last().is_some_and(|r| *r != PopupRow::Separator) {
                    rows.push(PopupRow::Separator);
                }
            }
            PopupEntry::Item {
                title,
                subtitle,
                command,
                enabled,
                checked,
                icon,
            } => {
                let key = ShortcutAction::from_menu_cmd(*command)
                    .map(|action| shortcuts.label(action).to_owned())
                    .unwrap_or_default();
                rows.push(PopupRow::Item {
                    title: title.clone(),
                    subtitle: subtitle.clone(),
                    command: *command,
                    key,
                    enabled: *enabled,
                    checked: *checked,
                    checkable: *checked || any_checked,
                    icon: icon.clone(),
                });
            }
            PopupEntry::Submenu { title, items } => {
                let child_rows = build_rows(items, shortcuts);
                if !child_rows.is_empty() {
                    rows.push(PopupRow::Submenu {
                        title: title.clone(),
                        rows: child_rows,
                    });
                }
            }
        }
    }
    if rows.last() == Some(&PopupRow::Separator) {
        rows.pop();
    }
    rows
}

fn filtered_rows(all: &[PopupRow], typed: &str) -> Vec<PopupRow> {
    let query = typed.to_lowercase();
    let mut matched: Vec<(bool, &PopupRow)> = all
        .iter()
        .filter_map(|row| match row {
            PopupRow::Item { title, .. } => {
                let lower = title.to_lowercase();
                lower
                    .contains(&query)
                    .then(|| (!lower.starts_with(&query), row))
            }
            _ => None,
        })
        .collect();
    matched.sort_by_key(|(later, _)| *later);
    let mut rows = vec![PopupRow::Query(typed.to_owned())];
    if matched.is_empty() {
        rows.push(PopupRow::Item {
            title: Cow::Borrowed(tr("无匹配项", "No Matching Items")),
            subtitle: None,
            command: MenuCommand::Settings,
            key: String::new(),
            enabled: false,
            checked: false,
            checkable: false,
            icon: None,
        });
    }
    rows.extend(matched.into_iter().map(|(_, row)| row.clone()));
    rows
}

impl TincApp {
    /// 关闭窗口内弹出菜单。
    pub(crate) fn dismiss_popup(&mut self) {
        self.tabs_state.header_state.hover_state.context_menu_link = None;
        if self.window_host.popup_menu.take().is_some() {
            self.update_cursor_icon();
            self.request_redraw();
        }
    }

    fn execute_popup_outcome(&mut self, outcome: Outcome) {
        match outcome {
            Outcome::Redraw => self.request_redraw(),
            Outcome::Dismiss => self.dismiss_popup(),
            Outcome::Choose(cmd) => {
                self.window_host.popup_menu = None;
                self.execute_menu_command(cmd);
                self.update_cursor_icon();
                self.request_redraw();
            }
        }
    }

    /// 鼠标移动：弹出菜单打开时消费事件并更新悬停/子菜单展开。
    pub(in crate::app) fn popup_mouse_move(&mut self, x: f32, y: f32) -> bool {
        let Some(popup) = self.window_host.popup_menu.as_deref_mut() else {
            return false;
        };
        if let Some((level, row)) = popup.hit(x, y) {
            let same = popup.levels.len() > level + 1
                && popup.levels[level + 1].parent == row
                && row.is_some();
            if !same {
                popup.hover(level, row);
            }
        } else if let Some(last) = popup.levels.last_mut() {
            last.hover = None;
        }
        self.update_cursor_icon();
        self.request_redraw();
        true
    }

    /// 鼠标按下：菜单内记录按下的命令项或展开子菜单；右键点菜单外关闭并透传，其他键点菜单外关闭并消费。
    pub(in crate::app) fn popup_mouse_down(&mut self, button: MouseButton, x: f32, y: f32) -> bool {
        let Some(popup) = self.window_host.popup_menu.as_deref_mut() else {
            return false;
        };
        popup.pressed = None;
        let hit = popup.hit(x, y);
        if button == MouseButton::Right && hit.is_none() {
            self.dismiss_popup();
            return false;
        }
        if hit.is_some() && !matches!(button, MouseButton::Left | MouseButton::Right) {
            return true;
        }
        let outcome = match hit {
            Some((level, Some(row))) => {
                if popup.hit_command(level, row).is_some() {
                    popup.pressed = Some((button, level, row));
                } else if popup.levels[level].rows[row].expands() {
                    popup.hover(level, Some(row));
                }
                Outcome::Redraw
            }
            Some((_, None)) => Outcome::Redraw,
            None => Outcome::Dismiss,
        };
        self.execute_popup_outcome(outcome);
        true
    }

    /// 鼠标松开：若仍在按下时命中的同一命令项上则执行该命令。
    pub(in crate::app) fn popup_mouse_up(&mut self, button: MouseButton, x: f32, y: f32) -> bool {
        let Some(popup) = self.window_host.popup_menu.as_deref_mut() else {
            return false;
        };
        let Some((pressed_button, p_level, p_row)) = popup.pressed.take() else {
            return true;
        };
        if pressed_button != button {
            return true;
        }
        let outcome = if popup.hit(x, y) == Some((p_level, Some(p_row)))
            && let Some(cmd) = popup.hit_command(p_level, p_row)
        {
            Outcome::Choose(cmd)
        } else {
            Outcome::Redraw
        };
        self.execute_popup_outcome(outcome);
        true
    }

    /// 鼠标滚轮：弹出菜单打开时滚动悬停层级的菜单内容。
    pub(in crate::app) fn popup_wheel(&mut self, dy: f32) -> bool {
        let (x, y) = self.pointer.input_state.mouse;
        let Some(popup) = self.window_host.popup_menu.as_deref_mut() else {
            return false;
        };
        if let Some((level, _)) = popup.hit(x, y) {
            let level = &mut popup.levels[level];
            let max = (level.content - level.rect.h).max(0.0);
            level.scroll = (level.scroll - dy).clamp(0.0, max);
            self.request_redraw();
        }
        true
    }

    /// 键盘事件：弹出菜单打开时支持 `↑/↓/←/→/Enter/Space/Esc` 与纯列表键入筛选。
    pub(in crate::app) fn popup_key(&mut self, event: &KeyEvent) -> bool {
        let mods = self.pointer.input_state.modifiers;
        let shortcut = mods.control_key() || mods.super_key();
        let Some(popup) = self.window_host.popup_menu.as_deref_mut() else {
            return false;
        };
        let key = &event.logical_key;
        let typed = match key {
            Key::Character(text) if !shortcut && popup.filterable() => {
                Some(format!("{}{text}", popup.query))
            }
            Key::Named(NamedKey::Space) if !popup.query.is_empty() => {
                Some(format!("{} ", popup.query))
            }
            Key::Named(NamedKey::Backspace) if !popup.query.is_empty() => {
                let mut query = popup.query.clone();
                query.pop();
                Some(query)
            }
            Key::Named(NamedKey::Escape) if !popup.query.is_empty() => Some(String::new()),
            _ => None,
        };
        if let Some(query) = typed.filter(|q| !q.chars().any(char::is_control)) {
            popup.set_query(query);
            self.request_redraw();
            return true;
        }
        let level = popup.levels.len() - 1;
        let hovered = popup.levels[level].hover;
        let outcome = match key {
            Key::Named(NamedKey::ArrowDown) => {
                popup.step(true);
                Outcome::Redraw
            }
            Key::Named(NamedKey::ArrowUp) => {
                popup.step(false);
                Outcome::Redraw
            }
            Key::Named(NamedKey::ArrowRight) => {
                if let Some(r) = hovered
                    && popup.levels[level].rows[r].expands()
                {
                    popup.hover(level, Some(r));
                    if let Some(sub) = popup.levels.last_mut() {
                        sub.hover = sub.rows.iter().position(PopupRow::selectable);
                    }
                }
                Outcome::Redraw
            }
            Key::Named(NamedKey::ArrowLeft) => {
                if level > 0 {
                    popup.levels.pop();
                }
                Outcome::Redraw
            }
            Key::Named(NamedKey::Enter | NamedKey::Space) => {
                if let Some(r) = hovered {
                    if let Some(cmd) = popup.hit_command(level, r) {
                        Outcome::Choose(cmd)
                    } else if popup.levels[level].rows[r].expands() {
                        popup.hover(level, Some(r));
                        if let Some(sub) = popup.levels.last_mut() {
                            sub.hover = sub.rows.iter().position(PopupRow::selectable);
                        }
                        Outcome::Redraw
                    } else {
                        Outcome::Redraw
                    }
                } else {
                    Outcome::Redraw
                }
            }
            Key::Named(NamedKey::Escape) if level > 0 => {
                popup.levels.pop();
                Outcome::Redraw
            }
            Key::Named(NamedKey::Escape) => Outcome::Dismiss,
            _ => Outcome::Redraw,
        };
        self.execute_popup_outcome(outcome);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn from_entries_trims_separators_and_populates_shortcuts() {
        let map = ShortcutMap::from_prefs(&crate::app::settings::TincPrefs::default());
        let entries = vec![
            PopupEntry::Separator,
            PopupEntry::item("New Tab", MenuCommand::NewTab, true),
            PopupEntry::Separator,
            PopupEntry::Separator,
            PopupEntry::Submenu {
                title: Cow::Borrowed("More"),
                items: vec![PopupEntry::item("Settings", MenuCommand::Settings, true)],
            },
            PopupEntry::Separator,
        ];
        let mut popup = PopupMenu::from_entries(&entries, &map, (10.0, 20.0), false, 0.0, true);
        assert_eq!(popup.levels.len(), 1);
        assert_eq!(popup.levels[0].rows.len(), 3);
        match &popup.levels[0].rows[0] {
            PopupRow::Item { key, .. } => assert!(!key.is_empty()),
            other => panic!("expected item, got {other:?}"),
        }
        assert_eq!(popup.levels[0].rows[1], PopupRow::Separator);
        popup.hover(0, Some(2));
        assert_eq!(popup.levels.len(), 2);
        assert_eq!(popup.levels[1].parent, Some(2));
        assert_eq!(popup.levels[1].rows.len(), 1);
    }

    #[test]
    fn step_skips_separators_and_disabled_items() {
        let map = ShortcutMap::from_prefs(&crate::app::settings::TincPrefs::default());
        let entries = vec![
            PopupEntry::item("A", MenuCommand::Copy, true),
            PopupEntry::Separator,
            PopupEntry::item("Disabled", MenuCommand::Cut, false),
            PopupEntry::item("B", MenuCommand::Paste, true),
        ];
        let mut popup = PopupMenu::from_entries(&entries, &map, (0.0, 0.0), false, 0.0, false);
        popup.step(true);
        assert_eq!(popup.levels[0].hover, Some(0));
        popup.step(true);
        assert_eq!(popup.levels[0].hover, Some(3));
        popup.step(true);
        assert_eq!(popup.levels[0].hover, Some(0));
        popup.step(false);
        assert_eq!(popup.levels[0].hover, Some(3));
    }
}
