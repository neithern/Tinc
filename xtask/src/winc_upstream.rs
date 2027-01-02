//! 上游 Winc 变更追踪工具（零额外依赖）：
//! - `cargo xtask winc-check [--markdown] [--no-fetch]`
//! - `cargo xtask winc-diff [--no-fetch] <sha...>`
//! - `cargo xtask winc-mark [sha]`

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::Command;

/// 追踪清单相对仓库根目录的位置。
pub(crate) const MANIFEST_REL: &str = "upstream/winc.toml";
/// 上游 blobless bare 缓存相对仓库根目录的位置。
const CACHE_REL: &str = "target/winc-upstream.git";

/// 单条追踪分组配置。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct WatchGroup {
    pub id: String,
    pub priority: String,
    pub title: String,
    pub paths: Vec<String>,
    pub deps: Vec<String>,
}

/// 解析后的 `upstream/winc.toml` 清单。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Manifest {
    pub repo: String,
    pub branch: String,
    /// 当前内化源码对应的上游基线提交（说明性字段，可为空以兼容旧清单）。
    pub synced_commit: String,
    pub last_reviewed: String,
    pub groups: Vec<WatchGroup>,
    pub mappings: Vec<(String, String)>,
}

impl Manifest {
    /// 返回所有分组去重后的关注路径模式。
    fn all_watch_patterns(&self) -> Vec<String> {
        let mut out = Vec::new();
        for group in &self.groups {
            for pat in &group.paths {
                if !out.iter().any(|existing| existing == pat) {
                    out.push(pat.clone());
                }
            }
        }
        out
    }

    /// 返回上游文件路径对应的 Tinc 本地路径提示（按最长前缀匹配）。
    fn map_to_local(&self, upstream_path: &str) -> Option<String> {
        let mut best: Option<(&str, &str)> = None;
        for (up, local) in &self.mappings {
            let exact_or_prefix = upstream_path == up.as_str()
                || upstream_path
                    .strip_prefix(up.as_str())
                    .is_some_and(|rest| rest.starts_with('/'));
            if exact_or_prefix && best.is_none_or(|(prev, _)| up.len() > prev.len()) {
                best = Some((up.as_str(), local.as_str()));
            }
        }
        let (up, local) = best?;
        if upstream_path == up {
            Some(local.to_owned())
        } else {
            let rest = upstream_path.strip_prefix(up).unwrap_or_default();
            Some(format!("{local}{rest}"))
        }
    }
}

/// `winc-check` 命令参数。
#[derive(Debug, Default)]
pub(crate) struct CheckOptions {
    pub markdown: bool,
    pub no_fetch: bool,
}

/// `winc-diff` 命令参数。
#[derive(Debug, Default)]
pub(crate) struct DiffOptions {
    pub no_fetch: bool,
    pub shas: Vec<String>,
}

pub(crate) fn parse_check_options(args: &[String]) -> Result<CheckOptions, String> {
    let mut opts = CheckOptions::default();
    for arg in args {
        match arg.as_str() {
            "--markdown" | "--md" => opts.markdown = true,
            "--no-fetch" | "--offline" => opts.no_fetch = true,
            other => return Err(format!("未知参数: {other}")),
        }
    }
    Ok(opts)
}

pub(crate) fn parse_diff_options(args: &[String]) -> Result<DiffOptions, String> {
    let mut opts = DiffOptions::default();
    for arg in args {
        match arg.as_str() {
            "--no-fetch" | "--offline" => opts.no_fetch = true,
            other if other.starts_with('-') => return Err(format!("未知参数: {other}")),
            sha => opts.shas.push(sha.to_owned()),
        }
    }
    if opts.shas.is_empty() {
        return Err("用法: cargo xtask winc-diff [--no-fetch] <sha...>".into());
    }
    Ok(opts)
}

pub(crate) fn parse_mark_options(args: &[String]) -> Result<Option<String>, String> {
    match args {
        [] => Ok(None),
        [sha] if !sha.starts_with('-') => Ok(Some(sha.clone())),
        _ => Err("用法: cargo xtask winc-mark [sha]".into()),
    }
}

/// 去除 TOML 行尾 `#` 注释（保留双引号字符串内部的 `#`）。
fn strip_toml_comment(line: &str) -> &str {
    let mut in_quotes = false;
    let mut escaped = false;
    for (idx, ch) in line.char_indices() {
        if in_quotes {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_quotes = false;
            }
        } else if ch == '"' {
            in_quotes = true;
        } else if ch == '#' {
            return &line[..idx];
        }
    }
    line
}

fn unquote_toml_string(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.len() >= 2 && trimmed.starts_with('"') && trimmed.ends_with('"') {
        Ok(trimmed[1..trimmed.len() - 1]
            .replace("\\\"", "\"")
            .replace("\\\\", "\\"))
    } else {
        Err(format!("期望 TOML 双引号字符串：{trimmed}"))
    }
}

fn parse_toml_string_array(raw: &str) -> Result<Vec<String>, String> {
    let trimmed = raw.trim();
    let inner = trimmed
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .ok_or_else(|| format!("期望 TOML 数组：{trimmed}"))?;
    let mut items = Vec::new();
    let mut in_quotes = false;
    let mut escaped = false;
    let mut buf = String::new();
    for ch in inner.chars() {
        if in_quotes {
            if escaped {
                buf.push(ch);
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_quotes = false;
                items.push(std::mem::take(&mut buf));
            } else {
                buf.push(ch);
            }
        } else if ch == '"' {
            in_quotes = true;
        } else if ch.is_whitespace() || ch == ',' {
            continue;
        } else {
            return Err(format!("TOML 数组中包含非法字符 `{ch}`：{trimmed}"));
        }
    }
    if in_quotes {
        return Err(format!("TOML 数组引号未闭合：{trimmed}"));
    }
    Ok(items)
}

/// 解析 `upstream/winc.toml`（仅支持本项目使用的平面键、分组表与字符串数组，避免引入 `toml` 依赖）。
pub(crate) fn parse_manifest(text: &str) -> Result<Manifest, String> {
    let mut manifest = Manifest::default();
    let mut section = Section::Root;
    let mut current_group: Option<WatchGroup> = None;

    let lines: Vec<&str> = text.lines().collect();
    let mut i = 0;
    while i < lines.len() {
        let line = strip_toml_comment(lines[i]).trim();
        i += 1;
        if line.is_empty() {
            continue;
        }
        if let Some(header) = line.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
            if let Some(group) = current_group.take() {
                manifest.groups.push(group);
            }
            if let Some(id) = header.strip_prefix("groups.") {
                section = Section::Group;
                current_group = Some(WatchGroup {
                    id: id.trim().to_owned(),
                    priority: "medium".to_owned(),
                    ..WatchGroup::default()
                });
            } else if header.trim() == "mappings" {
                section = Section::Mappings;
            } else {
                return Err(format!("未知 TOML 分段：[{header}]"));
            }
            continue;
        }
        let Some((raw_key, raw_val)) = line.split_once('=') else {
            return Err(format!("无法解析 TOML 行：{line}"));
        };
        let key = raw_key.trim();
        let mut val = raw_val.trim().to_owned();
        if val.starts_with('[') && !val.ends_with(']') {
            while i < lines.len() {
                let next = strip_toml_comment(lines[i]).trim();
                i += 1;
                if next.is_empty() {
                    continue;
                }
                val.push(' ');
                val.push_str(next);
                if next.ends_with(']') {
                    break;
                }
            }
        }
        match section {
            Section::Root => match key {
                "repo" => manifest.repo = unquote_toml_string(&val)?,
                "branch" => manifest.branch = unquote_toml_string(&val)?,
                "synced_commit" => manifest.synced_commit = unquote_toml_string(&val)?,
                "last_reviewed" => manifest.last_reviewed = unquote_toml_string(&val)?,
                other => return Err(format!("未知根配置项：{other}")),
            },
            Section::Group => {
                let group = current_group
                    .as_mut()
                    .ok_or("内部分组解析状态异常")?;
                match key {
                    "priority" => group.priority = unquote_toml_string(&val)?,
                    "title" => group.title = unquote_toml_string(&val)?,
                    "paths" => group.paths = parse_toml_string_array(&val)?,
                    "deps" => group.deps = parse_toml_string_array(&val)?,
                    other => return Err(format!("未知分组配置项：{other}")),
                }
            }
            Section::Mappings => {
                let up = unquote_toml_string(key)?;
                let local = unquote_toml_string(&val)?;
                manifest.mappings.push((up, local));
            }
        }
    }
    if let Some(group) = current_group.take() {
        manifest.groups.push(group);
    }
    if manifest.repo.is_empty() || manifest.branch.is_empty() || manifest.last_reviewed.is_empty() {
        return Err("upstream/winc.toml 缺少必填字段 repo / branch / last_reviewed".into());
    }
    Ok(manifest)
}

#[derive(Clone, Copy)]
enum Section {
    Root,
    Group,
    Mappings,
}

/// 保留原有注释与排版，仅就地更新 `last_reviewed = "..."` 一行。
pub(crate) fn update_last_reviewed(text: &str, new_sha: &str) -> Result<String, String> {
    let mut updated = false;
    let mut out = String::with_capacity(text.len() + 16);
    for segment in text.split_inclusive('\n') {
        let (line, nl) = segment
            .strip_suffix('\n')
            .map_or((segment, ""), |l| (l, "\n"));
        if !updated && line.trim_start().starts_with("last_reviewed")
            && let Some((_, _)) = line.split_once('=')
        {
            out.push_str("last_reviewed = \"");
            out.push_str(new_sha);
            out.push('"');
            out.push_str(nl);
            updated = true;
        } else {
            out.push_str(segment);
        }
    }
    if !updated {
        return Err("未在 upstream/winc.toml 中找到 last_reviewed 字段".into());
    }
    Ok(out)
}

/// 展开单层 `{a,b,c}` 花括号模式。
fn expand_braces(pattern: &str) -> Vec<String> {
    let Some(open) = pattern.find('{') else {
        return vec![pattern.to_owned()];
    };
    let Some(rel_close) = pattern[open + 1..].find('}') else {
        return vec![pattern.to_owned()];
    };
    let close = open + 1 + rel_close;
    let prefix = &pattern[..open];
    let suffix = &pattern[close + 1..];
    let mut out = Vec::new();
    for part in pattern[open + 1..close].split(',') {
        out.extend(expand_braces(&format!("{prefix}{part}{suffix}")));
    }
    out
}

/// 匹配单个不含花括号的模式（支持精确路径、`dir/**` 与 `prefix*`）。
fn matches_simple(pattern: &str, path: &str) -> bool {
    if let Some(dir) = pattern.strip_suffix("/**") {
        path == dir
            || path
                .strip_prefix(dir)
                .is_some_and(|rest| rest.starts_with('/'))
    } else if let Some(prefix) = pattern.strip_suffix('*') {
        path.starts_with(prefix)
    } else {
        path == pattern
    }
}

/// 判断上游文件路径是否命中关注模式（支持 `{a,b}`、`dir/**`、`prefix*`）。
pub(crate) fn path_matches_pattern(pattern: &str, path: &str) -> bool {
    expand_braces(pattern)
        .iter()
        .any(|pat| matches_simple(pat, path))
}

fn manifest_path(root: &Path) -> PathBuf {
    root.join(MANIFEST_REL)
}

fn cache_path(root: &Path) -> PathBuf {
    root.join(CACHE_REL)
}

pub(crate) fn load_manifest(root: &Path) -> Result<Manifest, String> {
    let path = manifest_path(root);
    let text = std::fs::read_to_string(&path)
        .map_err(|e| format!("读取 {} 失败：{e}", path.display()))?;
    parse_manifest(&text)
}

fn ensure_cache(root: &Path, manifest: &Manifest, no_fetch: bool) -> Result<PathBuf, String> {
    let cache = cache_path(root);
    if !cache.exists() {
        if no_fetch {
            return Err(format!(
                "上游缓存不存在：{}（请先去掉 --no-fetch 运行一次 cargo xtask winc-check）",
                cache.display()
            ));
        }
        if let Some(parent) = cache.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("创建缓存目录失败：{e}"))?;
        }
        let status = Command::new("git")
            .args([
                "clone",
                "--bare",
                "--filter=blob:none",
                "--branch",
                &manifest.branch,
                "--single-branch",
                &manifest.repo,
            ])
            .arg(&cache)
            .status()
            .map_err(|e| format!("运行 git clone 失败：{e}"))?;
        if !status.success() {
            return Err(format!("克隆上游 Winc 缓存失败：{status}"));
        }
        let fetch = Command::new("git")
            .arg("-C")
            .arg(&cache)
            .args(["fetch", "--prune", "origin", &manifest.branch])
            .status()
            .map_err(|e| format!("运行 git fetch 失败：{e}"))?;
        if !fetch.success() {
            return Err(format!("更新上游 Winc FETCH_HEAD 失败：{fetch}"));
        }
        return Ok(cache);
    }
    if !no_fetch {
        let status = Command::new("git")
            .arg("-C")
            .arg(&cache)
            .args(["fetch", "--prune", "origin", &manifest.branch])
            .status()
            .map_err(|e| format!("运行 git fetch 失败：{e}"))?;
        if !status.success() {
            return Err(format!("拉取上游 Winc 失败：{status}"));
        }
    }
    Ok(cache)
}

fn git_output(cache: &Path, args: &[&str]) -> Result<String, String> {
    let out = Command::new("git")
        .arg("-C")
        .arg(cache)
        .args(args)
        .output()
        .map_err(|e| format!("运行 git {:?} 失败：{e}", args))?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        return Err(format!("git {:?} 失败：{stderr}", args));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

fn resolve_head_sha(cache: &Path, rev: &str) -> Result<String, String> {
    Ok(git_output(cache, &["rev-parse", rev])?.trim().to_owned())
}

#[derive(Debug)]
struct UpstreamCommit {
    sha: String,
    short: String,
    date: String,
    subject: String,
    files: Vec<String>,
}

fn parse_git_log(output: &str) -> Vec<UpstreamCommit> {
    let mut commits = Vec::new();
    let mut current: Option<UpstreamCommit> = None;
    for line in output.lines() {
        if let Some(meta) = line.strip_prefix('\x1e') {
            if let Some(commit) = current.take() {
                commits.push(commit);
            }
            let mut parts = meta.splitn(4, '\x1f');
            let sha = parts.next().unwrap_or_default().to_owned();
            let short = parts.next().unwrap_or_default().to_owned();
            let date = parts.next().unwrap_or_default().to_owned();
            let subject = parts.next().unwrap_or_default().to_owned();
            if !sha.is_empty() {
                current = Some(UpstreamCommit {
                    sha,
                    short,
                    date,
                    subject,
                    files: Vec::new(),
                });
            }
        } else if !line.trim().is_empty()
            && let Some(commit) = current.as_mut()
        {
            commit.files.push(line.trim().to_owned());
        }
    }
    if let Some(commit) = current.take() {
        commits.push(commit);
    }
    commits
}

/// 从根 `Cargo.toml` 文本中提取 `[workspace.dependencies]`（或 `[dependencies]`）指定依赖的声明值。
pub(crate) fn extract_cargo_dep_versions(
    cargo_toml: &str,
    watched: &[String],
) -> BTreeMap<String, String> {
    let mut result = BTreeMap::new();
    let mut in_deps = false;
    for raw in cargo_toml.lines() {
        let line = strip_toml_comment(raw).trim();
        if line.is_empty() {
            continue;
        }
        if let Some(header) = line.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
            in_deps = matches!(header.trim(), "workspace.dependencies" | "dependencies");
            continue;
        }
        if !in_deps {
            continue;
        }
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        let name = k.trim();
        if !watched.iter().any(|w| w == name) {
            continue;
        }
        let val = v.trim();
        let version = if val.starts_with('{') {
            extract_inline_version(val).unwrap_or_else(|| val.to_owned())
        } else {
            unquote_toml_string(val).unwrap_or_else(|_| val.to_owned())
        };
        result.insert(name.to_owned(), version);
    }
    result
}

fn extract_inline_version(inline: &str) -> Option<String> {
    let inner = inline.strip_prefix('{')?.strip_suffix('}')?;
    for part in inner.split(',') {
        let (k, v) = part.split_once('=')?;
        if k.trim() == "version" {
            return unquote_toml_string(v).ok();
        }
    }
    None
}

fn diff_watched_deps(
    old_toml: &str,
    new_toml: &str,
    watched: &[String],
) -> Vec<(String, String, String)> {
    let old_map = extract_cargo_dep_versions(old_toml, watched);
    let new_map = extract_cargo_dep_versions(new_toml, watched);
    let mut changes = Vec::new();
    for dep in watched {
        let old_v = old_map.get(dep).map(String::as_str).unwrap_or("-");
        let new_v = new_map.get(dep).map(String::as_str).unwrap_or("-");
        if old_v != new_v {
            changes.push((dep.clone(), old_v.to_owned(), new_v.to_owned()));
        }
    }
    changes
}

/// 执行 `cargo xtask winc-check`。
pub(crate) fn check(root: &Path, opts: CheckOptions) -> Result<(), String> {
    let manifest = load_manifest(root)?;
    let cache = ensure_cache(root, &manifest, opts.no_fetch)?;
    let target_rev = if resolve_head_sha(&cache, "FETCH_HEAD").is_ok() {
        "FETCH_HEAD"
    } else {
        "HEAD"
    };
    let head_sha = resolve_head_sha(&cache, target_rev)?;
    let base_sha = resolve_head_sha(&cache, &manifest.last_reviewed)?;
    let head_short: String = head_sha.chars().take(9).collect();
    let base_short: String = base_sha.chars().take(9).collect();

    if head_sha == base_sha {
        if opts.markdown {
            println!("上游 Winc（`{}`）暂无新提交（当前基线 `{base_short}`）。", manifest.branch);
        } else {
            println!("上游 Winc（{}）暂无新提交（基线 {base_short}）。", manifest.branch);
        }
        return Ok(());
    }

    let range = format!("{base_sha}..{head_sha}");
    let log = git_output(
        &cache,
        &[
            "log",
            "--no-merges",
            "--date=short",
            "--name-only",
            "--format=%x1e%H%x1f%h%x1f%ad%x1f%s",
            &range,
        ],
    )?;
    let commits = parse_git_log(&log);
    let total = commits.len();

    type GroupEntries<'a> = Vec<(&'a UpstreamCommit, Vec<&'a str>)>;
    let mut matched_by_group: Vec<(&WatchGroup, GroupEntries<'_>)> = manifest
        .groups
        .iter()
        .map(|g| (g, Vec::new()))
        .collect();
    let mut matched_shas = BTreeSet::new();

    for commit in &commits {
        for (group, entries) in &mut matched_by_group {
            let files: Vec<&str> = commit
                .files
                .iter()
                .map(String::as_str)
                .filter(|f| group.paths.iter().any(|p| path_matches_pattern(p, f)))
                .collect();
            if !files.is_empty() {
                matched_shas.insert(commit.sha.as_str());
                entries.push((commit, files));
            }
        }
    }

    let dep_changes: Vec<(String, String, String)> = manifest
        .groups
        .iter()
        .find(|g| !g.deps.is_empty())
        .and_then(|g| {
            let old_toml = git_output(&cache, &["show", &format!("{}:Cargo.toml", manifest.last_reviewed)]).ok()?;
            let new_toml = git_output(&cache, &["show", &format!("{head_sha}:Cargo.toml")]).ok()?;
            Some(diff_watched_deps(&old_toml, &new_toml, &g.deps))
        })
        .unwrap_or_default();

    let filtered = total.saturating_sub(matched_shas.len());
    if opts.markdown {
        println!(
            "## Winc 上游更新摘要（`{base_short}..{head_short}`）\n\n- 总提交：{total}，命中关注路径：{}，已过滤：{filtered}\n",
            matched_shas.len()
        );
        if !dep_changes.is_empty() {
            println!("### 共享依赖版本变化\n");
            for (name, old_v, new_v) in &dep_changes {
                println!("- `{name}`: `{old_v}` → `{new_v}`");
            }
            println!();
        }
        for (group, entries) in &matched_by_group {
            if entries.is_empty() {
                continue;
            }
            println!(
                "### [{}] {}（{} 条）\n",
                group.priority.to_ascii_uppercase(),
                group.title,
                entries.len()
            );
            for (commit, files) in entries {
                let preview = format_file_preview(files, 4);
                println!(
                    "- [`{}`]({}/commit/{}) {} — {} (`{preview}`)",
                    commit.short, manifest.repo, commit.sha, commit.date, commit.subject
                );
            }
            println!();
        }
        if matched_shas.is_empty() && dep_changes.is_empty() {
            println!(
                "没有命中关注路径的提交。可执行 `cargo xtask winc-mark {head_short}` 推进游标。"
            );
        } else {
            println!(
                "> 审阅完成后：用 `cargo xtask winc-diff <sha...>` 导出补丁，或 `cargo xtask winc-mark {head_short}` 推进游标。"
            );
        }
    } else {
        println!(
            "Winc 上游（{}）: {base_short}..{head_short}（共 {total} 条，命中 {} 条，过滤 {filtered} 条）",
            manifest.branch,
            matched_shas.len()
        );
        if !dep_changes.is_empty() {
            println!("\n[共享依赖变化]");
            for (name, old_v, new_v) in &dep_changes {
                println!("  {name}: {old_v} -> {new_v}");
            }
        }
        for (group, entries) in &matched_by_group {
            if entries.is_empty() {
                continue;
            }
            println!(
                "\n[{}] {}（{} 条）",
                group.priority.to_ascii_uppercase(),
                group.title,
                entries.len()
            );
            for (commit, files) in entries {
                println!(
                    "  {} {} {} [{}]",
                    commit.short,
                    commit.date,
                    commit.subject,
                    format_file_preview(files, 3)
                );
            }
        }
    }
    Ok(())
}

fn format_file_preview(files: &[&str], max_show: usize) -> String {
    if files.len() <= max_show {
        files.join(", ")
    } else {
        format!(
            "{} 等 {} 个文件",
            files[..max_show].join(", "),
            files.len()
        )
    }
}

/// 执行 `cargo xtask winc-diff`。
pub(crate) fn diff(root: &Path, opts: DiffOptions) -> Result<(), String> {
    let manifest = load_manifest(root)?;
    let cache = ensure_cache(root, &manifest, opts.no_fetch)?;
    let patterns = manifest.all_watch_patterns();

    for sha in &opts.shas {
        let full = resolve_head_sha(&cache, sha)?;
        let header = git_output(&cache, &["show", "--no-patch", "--format=%h %ad %s", "--date=short", &full])?;
        let names = git_output(&cache, &["diff-tree", "--root", "--no-commit-id", "--name-only", "-r", &full])?;
        let watched_files: Vec<&str> = names
            .lines()
            .filter(|f| patterns.iter().any(|p| path_matches_pattern(p, f)))
            .collect();

        println!("=== {} ===", header.trim());
        if watched_files.is_empty() {
            println!("（该提交未命中任何关注路径）\n");
            continue;
        }
        println!("对应本地路径：");
        for f in &watched_files {
            if let Some(local) = manifest.map_to_local(f) {
                println!("  {f} -> {local}");
            } else {
                println!("  {f}");
            }
        }
        let mut args = vec!["show", "--patch", "--format=", &full, "--"];
        args.extend(watched_files.iter().copied());
        let patch = git_output(&cache, &args)?;
        print!("{patch}");
        if !patch.ends_with('\n') {
            println!();
        }
    }
    Ok(())
}

/// 执行 `cargo xtask winc-mark`。
pub(crate) fn mark(root: &Path, sha_arg: Option<String>) -> Result<(), String> {
    let path = manifest_path(root);
    let text = std::fs::read_to_string(&path)
        .map_err(|e| format!("读取 {} 失败：{e}", path.display()))?;
    let target_sha = match sha_arg {
        Some(sha) => {
            let cache = cache_path(root);
            if cache.exists() {
                resolve_head_sha(&cache, &sha).unwrap_or(sha)
            } else {
                sha
            }
        }
        None => {
            let cache = cache_path(root);
            if !cache.exists() {
                return Err(format!(
                    "未指定 sha 且缓存不存在：{}（请先运行 cargo xtask winc-check 或显式传入 sha）",
                    cache.display()
                ));
            }
            resolve_head_sha(&cache, "FETCH_HEAD")
                .or_else(|_| resolve_head_sha(&cache, "HEAD"))?
        }
    };
    let next = update_last_reviewed(&text, &target_sha)?;
    std::fs::write(&path, next)
        .map_err(|e| format!("写入 {} 失败：{e}", path.display()))?;
    println!("已更新 {} 的 last_reviewed -> {target_sha}", path.display());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_repository_manifest() {
        let manifest = load_manifest(&crate::root()).unwrap();
        assert!(matches!(manifest.branch.as_str(), "main" | "dev"));
        assert!(manifest.groups.len() >= 4);
        assert!(manifest.map_to_local("crates/winc-pty/src/lib.rs").as_deref() == Some("crates/winc-pty/src/lib.rs"));
        assert_eq!(
            manifest.map_to_local("crates/winc-app/src/wayland.rs").as_deref(),
            Some("crates/tinc-app/src/linux/wayland.rs")
        );
    }

    #[test]
    fn glob_and_brace_matching() {
        assert!(path_matches_pattern("crates/winc-pty/**", "crates/winc-pty/src/server.rs"));
        assert!(!path_matches_pattern("crates/winc-pty/**", "crates/winc-pty-extra/a.rs"));
        assert!(path_matches_pattern(
            "crates/winc-app/src/app/terminal/{tab,locate}*",
            "crates/winc-app/src/app/terminal/locate/tests.rs"
        ));
        assert!(path_matches_pattern(
            "crates/winc-app/src/app/terminal/{tab,locate}*",
            "crates/winc-app/src/app/terminal/tab.rs"
        ));
        assert!(!path_matches_pattern(
            "crates/winc-app/src/app/terminal/{tab,locate}*",
            "crates/winc-app/src/app/terminal/other.rs"
        ));
    }

    #[test]
    fn extracts_and_diffs_cargo_versions() {
        let old = r#"
[workspace.dependencies]
cpui-render = "0.4.2"
winit = { version = "0.30", features = ["x11"] }
unrelated = "1.0"
"#;
        let new = r#"
[workspace.dependencies]
cpui-render = "0.4.3"
winit = { version = "0.30", features = ["x11"] }
unrelated = "2.0"
"#;
        let watched = vec!["cpui-render".to_owned(), "winit".to_owned()];
        assert_eq!(
            diff_watched_deps(old, new, &watched),
            vec![("cpui-render".to_owned(), "0.4.2".to_owned(), "0.4.3".to_owned())]
        );
    }

    #[test]
    fn update_last_reviewed_preserves_comments() {
        let src = "# comment\nrepo = \"https://example.com\"\nlast_reviewed = \"old\"\n";
        let out = update_last_reviewed(src, "newsha123").unwrap();
        assert_eq!(
            out,
            "# comment\nrepo = \"https://example.com\"\nlast_reviewed = \"newsha123\"\n"
        );
    }
}
