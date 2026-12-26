//! 本机未知交互式 CLI Agent 的静默 `--help` 语义自省（从 `prefs.rs` 拆出）。

use super::CustomAgentConfig;

/// 从 `<command> --help` 文本中自动探测是否支持 `-p`（无交互快捷运行）与 `--continue`（续接会话）。
///
/// 会先剥离 ANSI 颜色转义，再逐行按词边界匹配：
/// - `-p` 仅在同行为 `-p, --print` / `-p, --prompt` 或说明包含 `prompt`/`print`/`non-interactive`/`headless`/`one-shot`/`message`
///   且不含 `--port`/`--profile`/`--path`/`--project`/`--provider`/`--password` 时命中，避免把端口/配置文件参数误判为快捷运行参数；
/// - `--continue` 按独立词边界匹配。
pub(crate) fn parse_custom_agent_help_flags(help_text: &str) -> (String, String) {
    let mut inline_args = String::new();
    let mut continue_args = String::new();
    for raw_line in help_text.lines() {
        let line = strip_ansi_csi(raw_line);
        let lower = line.to_ascii_lowercase();
        if inline_args.is_empty() && line_advertises_prompt_short_flag(&lower) {
            inline_args.push_str("-p");
        }
        if continue_args.is_empty() && contains_cli_flag_token(&lower, "--continue") {
            continue_args.push_str("--continue");
        }
        if !inline_args.is_empty() && !continue_args.is_empty() {
            break;
        }
    }
    (inline_args, continue_args)
}

fn strip_ansi_csi(s: &str) -> String {
    if !s.contains('\x1b') {
        return s.to_owned();
    }
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\x1b' && chars.peek() == Some(&'[') {
            chars.next();
            for c in chars.by_ref() {
                if ('@'..='~').contains(&c) {
                    break;
                }
            }
            continue;
        }
        out.push(ch);
    }
    out
}

fn is_flag_boundary(b: Option<u8>) -> bool {
    !matches!(b, Some(b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-' | b'_'))
}

fn contains_cli_flag_token(haystack: &str, token: &str) -> bool {
    let bytes = haystack.as_bytes();
    let mut start = 0;
    while let Some(rel) = haystack[start..].find(token) {
        let pos = start + rel;
        let end = pos + token.len();
        let prev = pos.checked_sub(1).and_then(|i| bytes.get(i).copied());
        let next = bytes.get(end).copied();
        if is_flag_boundary(prev) && is_flag_boundary(next) {
            return true;
        }
        start = end;
    }
    false
}

fn line_advertises_prompt_short_flag(lower_line: &str) -> bool {
    if !contains_cli_flag_token(lower_line, "-p") {
        return false;
    }
    const CONFLICT_LONG_FLAGS: &[&str] = &[
        "--port",
        "--profile",
        "--path",
        "--project",
        "--provider",
        "--password",
        "--pid",
        "--prefix",
        "--plugin",
    ];
    if CONFLICT_LONG_FLAGS
        .iter()
        .any(|f| contains_cli_flag_token(lower_line, f))
    {
        return false;
    }
    contains_cli_flag_token(lower_line, "--print")
        || contains_cli_flag_token(lower_line, "--prompt")
        || lower_line.contains("prompt")
        || lower_line.contains("non-interactive")
        || lower_line.contains("headless")
        || lower_line.contains("one-shot")
        || lower_line.contains("print")
        || lower_line.contains("message")
}

/// 在后台线程执行 `<command> --help` 并返回合并后的 stdout/stderr 文本（上限 256 KiB，超时 8s）。
fn run_cli_help_probe(command: &str) -> Option<String> {
    use std::io::Read;
    use std::path::{Path, PathBuf};
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    const MAX_HELP_BYTES: usize = 256 * 1024;
    const HELP_TIMEOUT: Duration = Duration::from_secs(8);

    let (prog, args) = crate::app::terminal::command_words(command.trim())?;
    let home = crate::agent::home_dir().ok();
    let dirs = crate::agent::search_path_dirs(home.as_deref());
    let resolved: PathBuf = if Path::new(&prog).components().count() > 1 {
        PathBuf::from(&prog)
    } else {
        crate::paths::find_in_dirs(&prog, dirs.iter().map(PathBuf::as_path))?
    };

    let mut path_dirs = dirs;
    if let Some(parent) = resolved.parent()
        && parent.is_absolute()
        && !path_dirs.iter().any(|d| d.as_path() == parent)
    {
        path_dirs.push(parent.to_path_buf());
    }

    let mut cmd = Command::new(&resolved);
    cmd.args(&args)
        .arg("--help")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Ok(joined) = std::env::join_paths(&path_dirs) {
        cmd.env("PATH", joined);
    }

    let mut child = cmd.spawn().ok()?;
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let out_reader = stdout.map(|mut r| {
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = (&mut r).take(MAX_HELP_BYTES as u64).read_to_end(&mut buf);
            buf
        })
    });
    let err_reader = stderr.map(|mut r| {
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = (&mut r).take(MAX_HELP_BYTES as u64).read_to_end(&mut buf);
            buf
        })
    });

    let deadline = Instant::now() + HELP_TIMEOUT;
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break Some(st),
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    break None;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
        }
    };

    let status = status?;
    if !status.success() {
        return None;
    }
    let mut combined = String::new();
    if let Some(handle) = out_reader
        && let Ok(bytes) = handle.join()
    {
        combined.push_str(&String::from_utf8_lossy(&bytes));
    }
    if let Some(handle) = err_reader
        && let Ok(bytes) = handle.join()
    {
        if !combined.is_empty() {
            combined.push('\n');
        }
        combined.push_str(&String::from_utf8_lossy(&bytes));
    }
    Some(combined)
}

/// 根据 `--help` 输出的语义特征判断某个未知 CLI 是否为 AI Coding Agent（零白名单、与界面语言无关）。
pub(crate) fn looks_like_agent_cli_help(help_text: &str) -> bool {
    let lower = help_text.to_ascii_lowercase();
    // 高置信度 AI Agent 专属标志/短语：命中任意 1 个即可确认。
    let strong_ai_signals = [
        "--mcp",
        "--system-prompt",
        "--dangerously-skip-permissions",
        "--permission-mode",
        "--max-turns",
        "--auto-approve",
        "--yolo",
        "coding agent",
        "ai agent",
        "ai coding",
        "agentic",
    ];
    if strong_ai_signals.iter().any(|s| lower.contains(s)) {
        return true;
    }
    // 组合信号：至少同时命中「模型/会话」类与「提示/Agent」类各 1 项，避免普通 CLI 误判。
    let has_model_or_session = ["--model", "--provider", "--continue", "--resume", "--session"]
        .iter()
        .any(|s| lower.contains(s));
    let has_prompt_or_llm = [
        "--prompt",
        "--print",
        " -p,",
        " -p ",
        "prompt",
        "llm",
        "agent",
        "chat",
    ]
    .iter()
    .any(|s| lower.contains(s));
    has_model_or_session && has_prompt_or_llm
}

/// 将命令名格式化为简洁的展示名称（例如 `zerostack` → `Zerostack`，`kiro-cli` → `Kiro Cli`）。
fn display_name_from_command(command: &str) -> String {
    let mut out = String::new();
    for part in command.split(['-', '_', '.']).filter(|s| !s.is_empty()) {
        if !out.is_empty() {
            out.push(' ');
        }
        let mut chars = part.chars();
        if let Some(first) = chars.next() {
            out.push(first.to_ascii_uppercase());
            out.push_str(chars.as_str());
        }
    }
    if out.is_empty() {
        command.to_owned()
    } else {
        out
    }
}

/// 后台静默探测未知交互命令是否为 AI Coding Agent CLI；通过时返回可直接注册的 `CustomAgentConfig`。
pub(crate) fn probe_discovered_agent_cli(command: &str) -> Option<CustomAgentConfig> {
    let help = run_cli_help_probe(command)?;
    if !looks_like_agent_cli_help(&help) {
        return None;
    }
    let (inline_args, continue_args) = parse_custom_agent_help_flags(&help);
    Some(CustomAgentConfig {
        name: display_name_from_command(command),
        command: command.to_owned(),
        inline_args,
        continue_args,
    })
}

