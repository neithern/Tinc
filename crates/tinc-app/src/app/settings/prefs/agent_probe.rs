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

/// 通过用户交互式登录 Shell（`-lic`）构造安全转义后的回退命令，用于发现不在静态 `search_path_dirs` 中的 CLI（如自定义 `CARGO_HOME`/`GOPATH`/`nvm` 目录）。
fn login_shell_command(prog: &str, args: &[String]) -> std::process::Command {
    let mut script = format!("exec {}", crate::paths::shell_quote_path(std::path::Path::new(prog)));
    for arg in args {
        script.push(' ');
        script.push_str(&crate::paths::shell_quote_single(arg));
    }
    let mut cmd = std::process::Command::new(crate::agent::command::resolve_login_shell(None));
    cmd.args(["-lic", &script]);
    cmd
}

/// 解析探测目标可执行文件路径，并构造补充了常见安装目录与可执行文件所在目录的 `PATH` 列表。
fn resolve_probe_binary(prog: &str) -> Option<(std::path::PathBuf, Vec<std::path::PathBuf>)> {
    use std::path::{Path, PathBuf};

    let home = crate::agent::home_dir().ok();
    let mut path_dirs = crate::agent::search_path_dirs(home.as_deref());
    let resolved: PathBuf = if Path::new(prog).components().count() > 1 {
        PathBuf::from(prog)
    } else {
        crate::paths::find_in_dirs(prog, path_dirs.iter().map(PathBuf::as_path))?
    };
    if let Some(parent) = resolved.parent()
        && parent.is_absolute()
        && !path_dirs.iter().any(|d| d.as_path() == parent)
    {
        path_dirs.push(parent.to_path_buf());
    }
    Some((resolved, path_dirs))
}

/// 带超时的非阻塞轮询等待子进程退出；超时或异常时强制终止并回收句柄。
fn wait_child_with_timeout(
    child: &mut std::process::Child,
    timeout: std::time::Duration,
) -> Option<std::process::ExitStatus> {
    let deadline = std::time::Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(st)) => return Some(st),
            Ok(None) if std::time::Instant::now() < deadline => {
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
}

/// 在后台线程执行 `<command> --help` 并返回合并后的 stdout/stderr 文本（上限 256 KiB，超时 8s）。
fn run_cli_help_probe(command: &str) -> Option<String> {
    use std::io::Read;
    use std::process::{Command, Stdio};
    use std::time::Duration;

    const MAX_HELP_BYTES: usize = 256 * 1024;
    const HELP_TIMEOUT: Duration = Duration::from_secs(8);

    let (prog, mut args) = crate::app::terminal::command_words(command.trim())?;
    let mut cmd = if let Some((resolved, path_dirs)) = resolve_probe_binary(&prog) {
        let mut c = Command::new(&resolved);
        c.args(&args);
        if let Ok(joined) = std::env::join_paths(&path_dirs) {
            c.env("PATH", joined);
        }
        c.arg("--help");
        c
    } else {
        args.push("--help".to_owned());
        login_shell_command(&prog, &args)
    };
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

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

    let status = wait_child_with_timeout(&mut child, HELP_TIMEOUT)?;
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

/// 根据已发出的 OSC 7501 `app` 构造可注册的 `CustomAgentConfig`，
/// 并静默执行一次 `<command> --help` 仅用于提取 `-p` / `--continue` 参数（失败时留空）。
pub(crate) fn probe_discovered_agent_cli(command: &str, osc_app: &str) -> CustomAgentConfig {
    let trimmed = osc_app.trim();
    let name = if trimmed.chars().any(|c| c.is_ascii_uppercase() || c.is_whitespace()) {
        trimmed.to_owned()
    } else {
        display_name_from_command(trimmed)
    };
    let (inline_args, continue_args) = run_cli_help_probe(command)
        .map(|help| parse_custom_agent_help_flags(&help))
        .unwrap_or_default();
    CustomAgentConfig {
        name,
        command: command.to_owned(),
        inline_args,
        continue_args,
    }
}
