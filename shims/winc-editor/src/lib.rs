//! `tinc-app` 用的轻量 `winc-editor` 桩实现。

use std::path::Path;
use std::time::Duration;

/// 首次搜索时间片（毫秒）。
pub const FIRST_SEARCH_SLICE: Duration = Duration::from_millis(8);
/// 后续增量搜索时间片（毫秒）。
pub const SEARCH_SLICE: Duration = Duration::from_millis(8);

/// 文档编号占位类型。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct DocumentId(pub u64);

/// 轻量文本查找器（使用 `regex-lite` + 原生子串扫描，避免引入 `winc-search` / `fancy-regex` / 全量 Unicode 正则表）。
#[derive(Debug, Clone)]
pub struct TextSearch {
    mode: SearchMode,
    whole_word: bool,
}

#[derive(Debug, Clone)]
enum SearchMode {
    Empty,
    LiteralExact(String),
    LiteralAsciiFold(String),
    LiteralUnicodeFold(String),
    Regex(regex_lite::Regex),
}

impl TextSearch {
    /// 构造文本查找器（支持纯文本、区分大小写、全字匹配与正则表达式）。
    ///
    /// # Errors
    ///
    /// 正则语法错误或写法不被支持时返回错误说明。
    pub fn new(
        query: &str,
        case_sensitive: bool,
        whole_word: bool,
        regex: bool,
    ) -> Result<Self, String> {
        if query.is_empty() {
            return Ok(Self {
                mode: SearchMode::Empty,
                whole_word,
            });
        }
        let mode = if regex {
            let compiled = regex_lite::RegexBuilder::new(query)
                .case_insensitive(!case_sensitive)
                .multi_line(true)
                .build()
                .map_err(|e| e.to_string())?;
            SearchMode::Regex(compiled)
        } else if case_sensitive {
            SearchMode::LiteralExact(query.to_owned())
        } else if query.is_ascii() {
            SearchMode::LiteralAsciiFold(query.to_owned())
        } else {
            SearchMode::LiteralUnicodeFold(query.to_lowercase())
        };
        Ok(Self { mode, whole_word })
    }

    /// 返回 `haystack` 中所有匹配的字节范围。
    pub fn find_all(&self, haystack: &str) -> Vec<(usize, usize)> {
        if haystack.is_empty() {
            return Vec::new();
        }
        let mut out = Vec::new();
        match &self.mode {
            SearchMode::Empty => {}
            SearchMode::LiteralExact(needle) => {
                for (start, matched) in haystack.match_indices(needle.as_str()) {
                    let end = start + matched.len();
                    if !self.whole_word || is_whole_word(haystack, start, end) {
                        out.push((start, end));
                    }
                }
            }
            SearchMode::LiteralAsciiFold(needle) => {
                let hb = haystack.as_bytes();
                let nb = needle.as_bytes();
                let mut i = 0;
                while i + nb.len() <= hb.len() {
                    if hb[i..i + nb.len()].eq_ignore_ascii_case(nb) {
                        let end = i + nb.len();
                        if !self.whole_word || is_whole_word(haystack, i, end) {
                            out.push((i, end));
                            i = end;
                            continue;
                        }
                    }
                    i += 1;
                }
            }
            SearchMode::LiteralUnicodeFold(needle_lower) => {
                let needle_chars: Vec<char> = needle_lower.chars().collect();
                let hay_indices: Vec<(usize, char)> = haystack.char_indices().collect();
                let mut i = 0;
                while i + needle_chars.len() <= hay_indices.len() {
                    let matched = needle_chars.iter().enumerate().all(|(k, &nc)| {
                        let hc = hay_indices[i + k].1;
                        hc == nc || hc.to_lowercase().next() == Some(nc)
                    });
                    if matched {
                        let start = hay_indices[i].0;
                        let end = if i + needle_chars.len() < hay_indices.len() {
                            hay_indices[i + needle_chars.len()].0
                        } else {
                            haystack.len()
                        };
                        if !self.whole_word || is_whole_word(haystack, start, end) {
                            out.push((start, end));
                            i += needle_chars.len();
                            continue;
                        }
                    }
                    i += 1;
                }
            }
            SearchMode::Regex(re) => {
                for m in re.find_iter(haystack) {
                    let (start, end) = (m.start(), m.end());
                    if start < end && (!self.whole_word || is_whole_word(haystack, start, end)) {
                        out.push((start, end));
                    }
                }
            }
        }
        out
    }
}

fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

fn is_whole_word(haystack: &str, start: usize, end: usize) -> bool {
    let before_ok = haystack[..start]
        .chars()
        .next_back()
        .is_none_or(|c| !is_word_char(c));
    let after_ok = haystack[end..]
        .chars()
        .next()
        .is_none_or(|c| !is_word_char(c));
    before_ok && after_ok
}

/// 路径行列号解析工具。
pub mod goto {
    /// 文件中的目标位置（行号、列号从 1 起）。
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct TargetPos {
        /// 行号（从 1 起）。
        pub line: u32,
        /// 列号（从 1 起）。
        pub col: Option<usize>,
    }

    /// 拆分 `path:line[:col]`。
    pub fn split_position(text: &str) -> (&str, Option<TargetPos>) {
        let mut parts = text.rsplitn(3, ':');
        let last = parts.next().unwrap_or("");
        let prev = parts.next();
        let rest = parts.next();
        if let (Some(line_str), Some(head)) = (prev, rest)
            && let (Ok(line), Ok(col)) = (line_str.parse::<u32>(), last.parse::<usize>())
            && line > 0
            && col > 0
        {
            return (head, Some(TargetPos { line, col: Some(col) }));
        }
        if let Some(head) = prev
            && let Ok(line) = last.parse::<u32>()
            && line > 0
        {
            return (head, Some(TargetPos { line, col: None }));
        }
        (text, None)
    }

    /// 解析 `#L42`、`#L42C5`、`#L12C5-L20C9`、`#42` 形式的行号锚点（与上游 `winc-editor` 对齐）。
    pub fn parse_anchor(fragment: &str) -> Option<TargetPos> {
        let point = |text: &str| -> Option<(u32, Option<usize>)> {
            let s = text.strip_prefix(['L', 'l']).unwrap_or(text);
            match s.split_once(['C', 'c']) {
                Some((l, c)) => {
                    let line = l.parse::<u32>().ok().filter(|&n| n > 0)?;
                    let col = c.parse::<usize>().ok().filter(|&n| n > 0)?;
                    Some((line, Some(col)))
                }
                None => {
                    let line = s.parse::<u32>().ok().filter(|&n| n > 0)?;
                    Some((line, None))
                }
            }
        };
        let (start, end) = match fragment.split_once('-') {
            Some((start, end)) => (start, Some(end)),
            None => (fragment, None),
        };
        let (line, col) = point(start)?;
        if let Some(end) = end {
            let _ = point(end)?;
        }
        Some(TargetPos { line, col })
    }
}

/// Windows WSL 路径占位模块。
pub mod wsl {
    use std::path::{Path, PathBuf};

    /// WSL 路径定位结果。
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct Place {
        /// 发行版名称。
        pub distro: String,
        /// 发行版内路径。
        pub path: String,
    }

    /// 识别 WSL 路径；纯本地模式暂返回 `None`。
    pub fn locate(_path: &Path) -> Option<Place> {
        None
    }

    /// 将终端路径换算为宿主路径。
    pub fn from_terminal(_root: &Path, path: PathBuf) -> PathBuf {
        path
    }
}

/// 后台任务轻量封装。
pub mod background {
    /// 在独立后台线程执行阻塞任务。
    pub fn spawn_blocking(job: impl FnOnce() + Send + 'static) {
        let _ = std::thread::spawn(job);
    }
}

/// 返回路径用于展示的文件名。
pub fn display_name(path: &Path) -> std::borrow::Cow<'_, str> {
    path.file_name()
        .map(|n| n.to_string_lossy())
        .unwrap_or_else(|| path.to_string_lossy())
}

#[cfg(test)]
mod tests {
    use super::TextSearch;

    #[test]
    fn literal_and_case_insensitive_search() {
        let s = TextSearch::new("foo", false, false, false).unwrap();
        assert_eq!(s.find_all("Foo bar FOO"), vec![(0, 3), (8, 11)]);

        let s_case = TextSearch::new("Foo", true, false, false).unwrap();
        assert_eq!(s_case.find_all("Foo bar FOO"), vec![(0, 3)]);
    }

    #[test]
    fn whole_word_search() {
        let s = TextSearch::new("err", false, true, false).unwrap();
        assert_eq!(s.find_all("error err err_code ERR"), vec![(6, 9), (19, 22)]);
    }

    #[test]
    fn regex_search_and_invalid_pattern() {
        let s = TextSearch::new(r"err(or)?\s+\d+", false, false, true).unwrap();
        assert_eq!(
            s.find_all("WARN 1; Error 404; err 500"),
            vec![(8, 17), (19, 26)]
        );
        assert!(TextSearch::new("[unclosed", false, false, true).is_err());
    }

    #[test]
    fn empty_query_returns_no_matches() {
        let s = TextSearch::new("", false, false, false).unwrap();
        assert!(s.find_all("hello").is_empty());
    }
}
