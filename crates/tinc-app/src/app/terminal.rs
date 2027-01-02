//! 终端会话核心子模块（复用 `winc-app/src/app/terminal/{tab,cursor,locate}.rs`）。

/// 终端光标形状与闪烁规则（内化自 Winc `winc-app`）。
pub(crate) mod cursor;

/// 命令块折叠、复制与重跑操作（从 `app/keyboard.rs` 迁回）。
mod blocks;

/// 终端内联图片（Kitty 图形协议）解码与放置状态模块（内化自 Winc `winc-app`）。
pub(crate) mod images;

/// 按会话环境隔离的最近访问目录历史与安全 `cd` 命令构建。
pub(crate) mod recent_dirs;

/// 直接零拷贝挂载 `winc-app` 的终端输出网址与位置识别模块（通过符号链接支持 `cargo test` 解析 `locate/tests.rs`）。
#[allow(dead_code)]
pub(crate) mod locate;

/// 供零拷贝挂载的 `locate.rs` 引用的终端路径解析辅助模块（纯本地模式）。
#[allow(dead_code)]
pub(super) mod helper {
    use std::path::{Path, PathBuf};

    #[cfg(unix)]
    pub(super) fn bytes_path(bytes: &[u8]) -> PathBuf {
        use std::os::unix::ffi::OsStrExt;
        PathBuf::from(std::ffi::OsStr::from_bytes(bytes))
    }

    #[cfg(not(unix))]
    pub(super) fn bytes_path(bytes: &[u8]) -> PathBuf {
        PathBuf::from(String::from_utf8_lossy(bytes).into_owned())
    }

    /// 过滤跨主机网络/虚拟路径后返回终端报告的路径。
    pub(super) fn reported_path(root: Option<&Path>, path: PathBuf) -> Option<PathBuf> {
        if crate::winc_backend::is_remote(&path) {
            return None;
        }
        if path.to_str().is_some_and(crate::winc_backend::names_host)
            && !root.is_some_and(|r| path.starts_with(r))
        {
            return None;
        }
        Some(path)
    }
}

/// 直接零拷贝挂载 `winc-app` 的终端标签状态与选区/回滚/命令块/拆分数据结构（通过符号链接支持 `cargo test` 解析 `tab/tests.rs`）。
#[allow(dead_code)]
pub(crate) mod tab;

/// 拆分树占位模块（满足 `tab.rs::TermSplit::layout` 的字段签名；Tinc 使用独立的 `crate::app::layout::TabLayout` 管理多窗格树）。
#[allow(dead_code)]
pub(crate) mod split_layout {
    #[derive(Debug, Default)]
    pub(crate) struct PaneLayout;
}

/// 运行配置占位模块（满足 `tab.rs` 的字段签名，纯本地终端模式不使用）。
#[allow(dead_code)]
pub(crate) mod run {
    /// 运行配置占位结构。
    #[derive(Debug, Clone)]
    pub(crate) struct RunConfig {
        /// 配置名称。
        pub(crate) name: String,
    }

    /// 运行条目占位结构。
    #[derive(Debug, Clone)]
    pub(crate) struct RunEntry {
        /// 对应配置。
        pub(crate) config: RunConfig,
    }
}

pub(crate) use tab::{
    DaemonSessionRef, Point, SETTLE, Selection, TabEnd, TabMark, TermSplit, TermTab, Unit, ViewRow,
    col_at, logical_text,
};

/// 标签最宽宽度（逻辑像素）。
pub(crate) const TAB_MAX: f32 = 220.0;
/// 标签多、窗口窄时一起变窄的最小宽度（逻辑像素）。
pub(crate) const TAB_SQUEEZED: f32 = 72.0;
/// 横向标签之间的间距（逻辑像素）。
pub(crate) const TAB_GAP: f32 = 1.0;
/// 命令块色带离窗格左边的距离（逻辑像素）。
pub(crate) const BAND_X: f32 = 5.0;
/// 命令块色带宽度（逻辑像素，对齐 Winc `MARK_W`）。
pub(crate) const MARK_W: f32 = 2.0;
/// 查找条显示三个选项开关（`Aa`/`ab`/`.*`）所需的最小宽度（逻辑像素）。
pub(crate) const FIND_OPTIONS_MIN: f32 = 260.0;

/// 取出 `tabs` 中第 `index` 个标签的全部拆分终端（按排列顺序）以及前台终端位置。
pub(crate) fn take_group(tabs: &mut Vec<TermTab>, index: usize) -> (Vec<TermTab>, usize) {
    let mut focused = tabs.remove(index);
    match focused.split.take() {
        None => (vec![focused], 0),
        Some(split) => {
            let TermSplit { mut others, at, .. } = *split;
            others.insert(at, focused);
            (others, at)
        }
    }
}

/// 将拆分终端 `all` 放回 `tabs` 的第 `index` 个标签，第 `at` 个设为前台。
pub(crate) fn put_group(tabs: &mut Vec<TermTab>, index: usize, mut all: Vec<TermTab>, at: usize) {
    let at = at.min(all.len().saturating_sub(1));
    let mut focused = all.remove(at);
    if !all.is_empty() {
        focused.split = Some(Box::new(TermSplit {
            others: all,
            at,
            layout: split_layout::PaneLayout,
        }));
    }
    tabs.insert(index, focused);
}

/// 将拆分出的终端 `tab` 插入 `tabs[index]` 的前台终端之后并设为前台。
pub(crate) fn insert_pane(tabs: &mut Vec<TermTab>, index: usize, tab: TermTab) {
    let (mut all, at) = take_group(tabs, index);
    all.insert(at + 1, tab);
    put_group(tabs, index, all, at + 1);
}

/// 命令运行时长格式化（对齐 `winc-app/src/app/terminal/blocks.rs::format_duration`）。
pub(crate) fn format_duration(ms: u32) -> String {
    let secs = ms / 1000;
    if secs < 60 {
        format!("{:.1} s", ms as f64 / 1000.0)
    } else if secs < 3600 {
        format!("{} min {} s", secs / 60, secs % 60)
    } else {
        format!("{} h {} min", secs / 3600, (secs % 3600) / 60)
    }
}

/// 按各标签名字需要的宽度 `names`（含内边距，整数逻辑像素）排出放进 `room` 的各标签宽度
/// （对齐 `winc-app/src/app/terminal/strip.rs::fit_named_tabs`）。
///
/// 标签宽度随名字，最宽 [`TAB_MAX`]，没有固定的下限，放得下时不把多余的空间分给标签；
/// 放不下时按 [`fit_tabs`] 一起收窄。
///
/// 复用调用方提供的 `widths` 缓冲，避免绘制热路径逐帧分配。
pub(crate) fn fit_named_tabs_into(widths: &mut Vec<f32>, names: &[f32], room: f32) {
    widths.clear();
    widths.extend(names.iter().map(|&w| w.min(TAB_MAX)));
    fit_tabs(widths, room);
}

/// 标签加起来放不下 `room` 时一起变窄：最宽的先窄，窄到一样宽以后一起窄。原本就比
/// [`TAB_SQUEEZED`] 窄的标签保持原宽，其余最窄到 [`TAB_SQUEEZED`]。
pub(crate) fn fit_tabs(widths: &mut [f32], room: f32) {
    let gaps = TAB_GAP * widths.len().saturating_sub(1) as f32;
    let room = (room - gaps).max(0.0);
    if widths.iter().sum::<f32>() <= room {
        return;
    }
    let cap = shared_limit(widths, room);
    let floor = room.min(TAB_SQUEEZED);
    for w in widths {
        let least = w.min(floor);
        *w = w.min(cap).max(least).floor().max(0.0);
    }
}

fn shared_limit(values: &[f32], room: f32) -> f32 {
    let mut cap = room / values.len().max(1) as f32;
    loop {
        let narrow = values.iter().filter(|&&w| w < cap);
        let (sum, count) = narrow.fold((0.0, 0), |(s, n), w| (s + w, n + 1));
        let next = (room - sum) / (values.len() - count).max(1) as f32;
        if next <= cap || count == values.len() {
            return cap;
        }
        cap = next;
    }
}

/// 暴露 `TermTab::char_boundary` 供 `app.rs` 在鼠标拖选时按宽字符边界取列。
pub(crate) fn char_boundary(tab: &TermTab, line: u64, at: f32) -> usize {
    tab.char_boundary(line, at)
}

/// 下拉菜单中可选的一个本地 Shell。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ShellChoice {
    /// 展示名称（如 `zsh`、`fish`）。
    pub name: String,
    /// 可执行文件路径。
    pub program: String,
    /// 启动参数。
    pub args: Vec<String>,
}

/// 将用户配置的 `terminal.shell` 字符串拆分为 `(程序, 参数列表)`（支持单双引号与反斜杠转义）。
pub(crate) fn command_words(command: &str) -> Option<(String, Vec<String>)> {
    let mut words = Vec::new();
    let mut word = String::new();
    let mut quote: Option<char> = None;
    let mut chars = command.chars();
    while let Some(c) = chars.next() {
        match quote {
            Some(q) if c == q => quote = None,
            Some('"') if c == '\\' => {
                if let Some(next) = chars.next() {
                    word.push(next);
                }
            }
            Some(_) => word.push(c),
            None if c.is_whitespace() => {
                if !word.is_empty() {
                    words.push(std::mem::take(&mut word));
                }
            }
            None if matches!(c, '\'' | '"') => quote = Some(c),
            None if c == '\\' => {
                if let Some(next) = chars.next() {
                    word.push(next);
                }
            }
            None => word.push(c),
        }
    }
    if !word.is_empty() {
        words.push(word);
    }
    let mut iter = words.into_iter();
    Some((iter.next()?, iter.collect()))
}

/// 将 `(程序, 参数列表)` 格式化为可被 [`command_words`] 无损还原的命令行字符串。
pub(crate) fn format_command_words(program: &str, args: &[String]) -> String {
    let quote = |s: &str| {
        if s.is_empty()
            || s.chars()
                .any(|c| c.is_whitespace() || matches!(c, '\'' | '"' | '\\'))
        {
            let escaped = s.replace('\\', "\\\\").replace('"', "\\\"");
            format!("\"{escaped}\"")
        } else {
            s.to_owned()
        }
    };
    std::iter::once(quote(program))
        .chain(args.iter().map(|a| quote(a)))
        .collect::<Vec<_>>()
        .join(" ")
}

/// 从程序路径中提取用于展示的短名称。
pub(crate) fn program_name(program: &str) -> String {
    std::path::Path::new(program)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(program)
        .to_owned()
}

/// 按单个路径构造 `ShellChoice`（不做文件系统扫描，供启动最小列表使用）。
fn shell_choice_from_path(path: &str) -> Option<ShellChoice> {
    let trimmed = path.trim();
    if trimmed.is_empty() {
        return None;
    }
    Some(ShellChoice {
        name: program_name(trimmed),
        program: trimmed.to_owned(),
        args: Vec::new(),
    })
}

/// 合并探测到的本机 Shell 与配置的 `terminal.shells` 自定义项：同名时自定义覆盖，自定义项按名称排列。
pub(crate) fn merge_custom_shells(
    detected: &[ShellChoice],
    custom: &std::collections::BTreeMap<String, String>,
) -> Vec<ShellChoice> {
    let parsed: Vec<ShellChoice> = custom
        .iter()
        .filter_map(|(name, command)| {
            let (program, args) = command_words(command)?;
            Some(ShellChoice {
                name: name.clone(),
                program,
                args,
            })
        })
        .collect();
    let mut out: Vec<ShellChoice> = detected
        .iter()
        .filter(|shell| parsed.iter().all(|custom| custom.name != shell.name))
        .cloned()
        .collect();
    out.extend(parsed);
    out
}

/// 启动阶段使用的最小本地 Shell 列表：仅读取 `$SHELL` 环境变量，避免首帧前同步扫描 `/etc/shells` 与多处候选路径。
pub(crate) fn minimal_local_shells() -> Vec<ShellChoice> {
    std::env::var("SHELL")
        .ok()
        .as_deref()
        .and_then(shell_choice_from_path)
        .into_iter()
        .collect()
}

/// 探测本机可用的 Shell 列表（优先 `$SHELL`，其次 `/etc/shells` 与常见路径）。
pub(crate) fn detect_local_shells() -> Vec<ShellChoice> {
    use std::path::Path;
    let mut seen = Vec::<String>::new();
    let mut out = Vec::new();
    let mut push = |path: &str| {
        let trimmed = path.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            return;
        }
        let p = Path::new(trimmed);
        if !p.is_file() {
            return;
        }
        let canonical = std::fs::canonicalize(p)
            .ok()
            .and_then(|c| c.to_str().map(str::to_owned))
            .unwrap_or_else(|| trimmed.to_owned());
        if seen.iter().any(|s| s == &canonical) {
            return;
        }
        seen.push(canonical);
        out.push(ShellChoice {
            name: program_name(trimmed),
            program: trimmed.to_owned(),
            args: Vec::new(),
        });
    };
    if let Ok(shell) = std::env::var("SHELL") {
        push(&shell);
    }
    if let Ok(content) = std::fs::read_to_string("/etc/shells") {
        for line in content.lines() {
            push(line);
        }
    }
    for dir in ["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin", "/bin"] {
        for bin in ["zsh", "bash", "fish", "nu", "pwsh"] {
            push(&format!("{dir}/{bin}"));
        }
    }
    out
}

#[cfg(test)]
mod shell_tests {
    use super::{ShellChoice, merge_custom_shells};

    #[test]
    fn custom_shells_override_detected_and_are_sorted() {
        let detected = vec![
            ShellChoice {
                name: "zsh".to_owned(),
                program: "/bin/zsh".to_owned(),
                args: Vec::new(),
            },
            ShellChoice {
                name: "bash".to_owned(),
                program: "/bin/bash".to_owned(),
                args: Vec::new(),
            },
        ];
        let custom = std::collections::BTreeMap::from([
            ("zsh".to_owned(), "/opt/zsh --login".to_owned()),
            ("fish".to_owned(), "/usr/bin/fish -i".to_owned()),
        ]);
        let merged = merge_custom_shells(&detected, &custom);
        assert_eq!(merged.len(), 3);
        assert_eq!(merged[0].name, "bash");
        assert_eq!(merged[1].name, "fish");
        assert_eq!(merged[1].program, "/usr/bin/fish");
        assert_eq!(merged[1].args, vec!["-i"]);
        assert_eq!(merged[2].name, "zsh");
        assert_eq!(merged[2].program, "/opt/zsh");
        assert_eq!(merged[2].args, vec!["--login"]);

        // 解析不出可执行程序的同名配置不遮蔽已检测到的 shell。
        let broken = std::collections::BTreeMap::from([("bash".to_owned(), "\"\"".to_owned())]);
        let merged = merge_custom_shells(&detected, &broken);
        assert_eq!(merged.len(), 2);
        assert_eq!(merged[1].name, "bash");
    }
}
