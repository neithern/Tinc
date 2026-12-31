//! 独立零 GUI 依赖的通用 ACP (Agent Client Protocol) 终端 TUI 桥接器与流式 Markdown 渲染器。
//!
//! 支持：
//! - `acp-tty --cmd <program> [args...] [OPTIONS] [--] [PROMPT]`：交互式极简 TUI 或 `--once` 无交互执行；
//! - `acp-tty md-render [--auto | --force] [--width <auto|N>]`：独立的流式 Markdown → ANSI + Unicode 表格管道渲染器。

#![allow(unsafe_code)]

mod acp;
mod format;
mod i18n;
mod md_render;
mod osc;
mod registry;
#[cfg(unix)]
mod slash;
mod store;
mod tty;
mod ui;
mod upstream_md;

#[allow(unused_imports)]
pub(crate) use upstream_md::{convert, markdown, svg};

use std::path::PathBuf;
use std::process::{Child, ExitCode};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::thread;
use std::time::{Duration, Instant};

use acp::{AcpBridge, initialize_session};
use registry::{AcpServerSpec, build_custom_cmd_spec, resolve_tinc_binary};
use ui::TerminalUI;

pub(crate) const TOOL_BLOCK_PREFIX: char = '▸';

#[derive(Debug, Clone, PartialEq, Eq)]
struct RunArgs {
    cmd_parts: Vec<String>,
    app_override: Option<String>,
    model: Option<String>,
    effort: Option<String>,
    resume: Option<String>,
    continue_last: bool,
    cwd: PathBuf,
    name: Option<String>,
    skip_permissions: bool,
    no_tinc_mcp: bool,
    once: bool,
    quiet: bool,
    prompt: Option<String>,
    show_help: bool,
    show_version: bool,
}

fn parse_run_args(argv: &[String]) -> Result<RunArgs, String> {
    let mut args = RunArgs {
        cmd_parts: Vec::new(),
        app_override: None,
        model: None,
        effort: None,
        resume: None,
        continue_last: false,
        cwd: std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")),
        name: None,
        skip_permissions: false,
        no_tinc_mcp: false,
        once: false,
        quiet: false,
        prompt: None,
        show_help: false,
        show_version: false,
    };

    let mut pos: Vec<String> = Vec::new();
    let mut i = 0;
    let mut after_double_dash = false;
    while i < argv.len() {
        let a = &argv[i];
        if after_double_dash {
            pos.push(a.clone());
            i += 1;
            continue;
        }
        match a.as_str() {
            "--" => after_double_dash = true,
            "-h" | "--help" => {
                args.show_help = true;
                return Ok(args);
            }
            "-v" | "-V" | "--version" => {
                args.show_version = true;
                return Ok(args);
            }
            "--cmd" => {
                i += 1;
                let first = argv
                    .get(i)
                    .ok_or_else(|| "--cmd requires a program name".to_owned())?
                    .clone();
                args.cmd_parts.push(first);
                while let Some(next) = argv.get(i + 1) {
                    if next == "--"
                        || matches!(
                            next.as_str(),
                            "--app"
                                | "--model"
                                | "--effort"
                                | "--resume"
                                | "--continue"
                                | "--cwd"
                                | "--name"
                                | "--approve"
                                | "--dangerously-skip-permissions"
                                | "--no-tinc-mcp"
                                | "--once"
                                | "--quiet"
                                | "-q"
                                | "-h"
                                | "--help"
                        )
                    {
                        break;
                    }
                    i += 1;
                    args.cmd_parts.push(next.clone());
                }
            }
            "--app" => {
                i += 1;
                args.app_override = Some(
                    argv.get(i)
                        .ok_or_else(|| "--app requires a value".to_owned())?
                        .clone(),
                );
            }
            "--model" => {
                i += 1;
                args.model = Some(
                    argv.get(i)
                        .ok_or_else(|| "--model requires a value".to_owned())?
                        .clone(),
                );
            }
            "--effort" => {
                i += 1;
                args.effort = Some(
                    argv.get(i)
                        .ok_or_else(|| "--effort requires a value".to_owned())?
                        .clone(),
                );
            }
            "--resume" => {
                i += 1;
                args.resume = Some(
                    argv.get(i)
                        .ok_or_else(|| "--resume requires a session id".to_owned())?
                        .clone(),
                );
            }
            "--continue" | "-c" => args.continue_last = true,
            "--cwd" => {
                i += 1;
                args.cwd = PathBuf::from(
                    argv.get(i)
                        .ok_or_else(|| "--cwd requires a value".to_owned())?,
                );
            }
            "--name" => {
                i += 1;
                args.name = Some(
                    argv.get(i)
                        .ok_or_else(|| "--name requires a value".to_owned())?
                        .clone(),
                );
            }
            "--approve" | "--dangerously-skip-permissions" => {
                args.skip_permissions = true;
            }
            "--no-tinc-mcp" => args.no_tinc_mcp = true,
            "--once" => args.once = true,
            "--quiet" | "-q" => args.quiet = true,
            other if other.starts_with('-') => {
                return Err(format!("unknown option: {other}"));
            }
            _ => pos.push(a.clone()),
        }
        i += 1;
    }
    if !pos.is_empty() {
        args.prompt = Some(pos.join(" "));
    }
    Ok(args)
}

fn print_help() {
    println!(
        "\
acp-tty {version} — Standalone ACP (Agent Client Protocol) interactive TTY bridge & Markdown renderer

USAGE:
  acp-tty --cmd <program> [args...] [OPTIONS] [--] [PROMPT]
  acp-tty <COMMAND> [ARGS]

COMMANDS:
  probe --cmd <program> [args...]           Probe ACP initialize handshake and exit
  md-render [--auto | --force] [--width]    Stream Markdown from stdin to ANSI styles & Unicode tables
  help [md-render]                          Show general or subcommand help
  version                                   Show version

OPTIONS:
  --cmd <program> [args...]         Connect directly to a stdio ACP server command (required)
  --app <name>                      Override OSC 7501 app identifier (default: derived from command)
  --model <id>                      Initial model id or substring
  --effort <level>                  Initial reasoning effort (low|medium|high|max)
  --resume <session_id>             Resume a previous ACP session (load -> resume fallback)
  -c, --continue                    Resume the most recent session for this directory
  --cwd <dir>                       Working directory (default: current directory)
  --name <title>                    Initial terminal window/tab title
  --approve, --dangerously-skip-permissions
                                    Auto-approve ACP permission prompts
  --no-tinc-mcp                     Disable automatic Tinc MCP (`tinc mcp`) injection into session/new
  --once                            Send initial PROMPT, wait for completion, and exit
  -q, --quiet                       Suppress thinking/tool chatter (emit final text only)
  -v, -V, --version                 Show version
  -h, --help                        Show this help

EXAMPLES:
  acp-tty --app dsh --cmd dsh --profile acp
  acp-tty --cmd my-acp --stdio -- \"hello\"
  cat README.md | acp-tty md-render --force",
        version = winc_version::VERSION
    );
}

pub(crate) fn terminate_child(child: &mut Child, grace: Duration) {
    #[cfg(unix)]
    let pgid = libc::pid_t::try_from(child.id()).ok().filter(|&p| p > 1);
    #[cfg(unix)]
    if let Some(pgid) = pgid {
        // SAFETY: `pgid` 为本进程派生的独立进程组 ID，向其发送 SIGTERM 回收整个子进程树。
        unsafe {
            libc::kill(-pgid, libc::SIGTERM);
        }
    }
    let deadline = Instant::now() + grace;
    let mut exited = false;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => {
                exited = true;
                break;
            }
            Ok(None) if Instant::now() < deadline => {
                thread::sleep(Duration::from_millis(20));
            }
            _ => break,
        }
    }
    #[cfg(unix)]
    if let Some(pgid) = pgid {
        // SAFETY: 即使主进程已优雅退出，也向独立进程组补发 SIGKILL，防止孙进程（如 MCP / Node runtime）残留。
        unsafe {
            libc::kill(-pgid, libc::SIGKILL);
        }
    }
    if !exited {
        let _ = child.kill();
        let _ = child.wait();
    }
}

fn run_session(argv: &[String]) -> ExitCode {
    let args = match parse_run_args(argv) {
        Ok(a) => a,
        Err(err) => {
            eprintln!("error: {err}");
            return ExitCode::FAILURE;
        }
    };
    if args.show_help {
        print_help();
        return ExitCode::SUCCESS;
    }
    if args.show_version {
        println!("acp-tty {}", winc_version::VERSION);
        return ExitCode::SUCCESS;
    }
    if args.once && args.prompt.as_deref().is_none_or(|p| p.trim().is_empty()) {
        eprintln!("error: --once requires a non-empty prompt");
        return ExitCode::FAILURE;
    }
    if !args.cwd.is_dir() {
        eprintln!("error: cwd is not a directory: {}", args.cwd.display());
        return ExitCode::FAILURE;
    }
    let real_cwd = std::fs::canonicalize(&args.cwd).unwrap_or_else(|_| args.cwd.clone());
    let cwd_str = real_cwd.to_string_lossy().into_owned();

    let spec: AcpServerSpec = if !args.cmd_parts.is_empty() {
        match build_custom_cmd_spec(&args.cmd_parts, args.app_override.as_deref()) {
            Ok(s) => s,
            Err(err) => {
                eprintln!("error: {err}");
                return ExitCode::FAILURE;
            }
        }
    } else {
        eprintln!("error: --cmd <program> [args...] is required (see `acp-tty --help`)");
        return ExitCode::FAILURE;
    };

    let session_name = args
        .name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| {
            real_cwd
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or(&cwd_str)
                .to_owned()
        });
    let title = ui::format_session_title(&spec.app_name, &session_name);

    #[cfg(unix)]
    // SAFETY: `STDIN_FILENO` 为标准输入描述符，`isatty` 为只读查询调用。
    let is_tty = unsafe { libc::isatty(libc::STDIN_FILENO) != 0 };
    #[cfg(not(unix))]
    let is_tty = false;

    let ui = match TerminalUI::new(
        spec.app_name.clone(),
        args.skip_permissions,
        is_tty,
        args.quiet,
        !args.once,
    ) {
        Ok(u) => Arc::new(u),
        Err(err) => {
            eprintln!("error: {err}");
            return ExitCode::FAILURE;
        }
    };

    let (bridge, mut child) = match AcpBridge::spawn(
        &spec,
        &real_cwd,
        args.skip_permissions,
        Arc::clone(&ui),
    ) {
        Ok(pair) => pair,
        Err(err) => {
            eprintln!("error: {err}");
            return ExitCode::FAILURE;
        }
    };

    #[cfg(unix)]
    tty::install_signal_handlers(ui.wake_w);

    let mut worker: Option<thread::JoinHandle<()>> = None;

    let tinc_mcp_bin = if args.no_tinc_mcp {
        None
    } else {
        resolve_tinc_binary()
    };
    let result: Result<(), String> = (|| {
        if !args.once {
            ui.set_scope(&cwd_str, &spec.app_name);
        }
        let init = initialize_session(
            &bridge,
            &cwd_str,
            &spec.app_name,
            args.resume.as_deref(),
            args.continue_last,
            args.model.as_deref(),
            args.effort.as_deref(),
            tinc_mcp_bin.as_deref(),
        )?;
        ui.set_session_id(&init.session_id);
        ui.set_auth_methods(init.auth_methods);
        ui.set_session_state(init.config_opts, init.modes);

        let initial_prompt = args
            .prompt
            .as_deref()
            .map(str::trim)
            .filter(|p| !p.is_empty());

        if !args.once {
            ui.emit_title(&title);
            ui.emit_cwd(&real_cwd);
            ui.emit_session_header(&real_cwd, initial_prompt.is_some());
            if let Some(prompt) = initial_prompt {
                if is_tty {
                    ui.print_line(&format!("\x1b[1;36m❯\x1b[0m {prompt}"));
                } else {
                    ui.print_line(&format!("❯ {prompt}"));
                }
            } else {
                ui.emit_prompt();
            }
        } else if args.name.is_some() {
            ui.emit_title(&title);
        }
        ui.emit_status("idle", None, None, None);

        if let Some(prompt) = initial_prompt {
            ui.submit(prompt);
        }
        if args.once {
            ui.queue.push(None);
        }

        let w_ui = Arc::clone(&ui);
        let w_bridge = Arc::clone(&bridge);
        worker = Some(thread::spawn(move || w_ui.worker_loop(w_bridge)));

        if args.once {
            wait_worker_or_signal(&mut worker, &ui, &bridge);
        } else {
            #[cfg(unix)]
            let ran_tty = if is_tty {
                let ctx = slash::SessionContext {
                    agent_id: spec.app_name.clone(),
                    cwd: real_cwd.clone(),
                    default_title: title.clone(),
                    tinc_mcp_bin: tinc_mcp_bin.clone(),
                };
                tty::run_tty_loop(&ui, &bridge, &ctx);
                true
            } else {
                false
            };
            #[cfg(not(unix))]
            let ran_tty = false;
            if !ran_tty {
                tty::run_pipe_loop(&ui);
                // 管道 stdin EOF 后等待 worker 排空期间同样响应 SIGTERM/SIGHUP/SIGINT，
                // 避免上游 ACP 服务端卡住时永久阻塞在 `join()` 导致子进程与 `tinc mcp` 残留。
                if !ui.stop.load(Ordering::SeqCst) {
                    wait_worker_or_signal(&mut worker, &ui, &bridge);
                }
            }
        }
        Ok(())
    })();

    ui.stop.store(true, Ordering::SeqCst);
    ui.queue.push(None);
    ui.cancel_pending_permission();
    let final_sid = ui.current_session_id();
    if ui.busy.load(Ordering::SeqCst) && !final_sid.is_empty() {
        let _ = bridge.notify("session/cancel", |w| {
            w.field_str("sessionId", &final_sid);
        });
    }
    bridge.close_stdin();
    terminate_child(&mut child, Duration::from_millis(800));
    bridge.mark_eof();
    if let Some(handle) = worker {
        let _ = handle.join();
    }
    if !args.once {
        ui.finish_active_block(if result.is_ok() { 0 } else { 1 });
        ui.emit_status("clear", None, None, None);
    }
    #[cfg(unix)]
    tty::clear_signal_wake_fd();

    if let Err(err) = result {
        let err = osc::sanitize_multiline(&err);
        let tail = bridge.stderr_summary();
        if tail.is_empty() {
            eprintln!("error: {err}");
        } else {
            eprintln!("error: {err} ({tail})");
        }
        return ExitCode::FAILURE;
    }
    if args.once && ui.had_error.load(Ordering::SeqCst) {
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}

/// 等待 worker 线程自然结束；若期间收到终止信号（`SIGTERM`/`SIGHUP`/`SIGINT`），
/// 立即发送 `session/cancel` 并最多等待 500ms 宽限期，超时则交回句柄由外层强杀子进程并 `mark_eof`。
fn wait_worker_or_signal(
    worker: &mut Option<thread::JoinHandle<()>>,
    ui: &ui::TerminalUI,
    bridge: &acp::AcpBridge,
) {
    let Some(h) = worker.take() else {
        return;
    };
    let mut cancelled = false;
    while !h.is_finished() {
        #[cfg(unix)]
        if tty::signal_stop_requested() {
            ui.stop.store(true, Ordering::SeqCst);
            ui.cancel_pending_permission();
            let cur_sid = ui.current_session_id();
            if !cur_sid.is_empty() {
                let _ = bridge.notify("session/cancel", |w| {
                    w.field_str("sessionId", &cur_sid);
                });
            }
            cancelled = true;
            break;
        }
        thread::sleep(Duration::from_millis(25));
    }
    if cancelled {
        let grace = Instant::now() + Duration::from_millis(500);
        while !h.is_finished() && Instant::now() < grace {
            thread::sleep(Duration::from_millis(25));
        }
        if h.is_finished() {
            let _ = h.join();
        } else {
            *worker = Some(h);
        }
    } else {
        let _ = h.join();
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ProbeArgs {
    cmd_parts: Vec<String>,
    cwd: PathBuf,
    timeout_secs: u64,
    show_help: bool,
}

fn parse_probe_args(argv: &[String]) -> Result<ProbeArgs, String> {
    let mut args = ProbeArgs {
        cmd_parts: Vec::new(),
        cwd: std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")),
        timeout_secs: 3,
        show_help: false,
    };
    let mut i = 0;
    while i < argv.len() {
        match argv[i].as_str() {
            "-h" | "--help" => {
                args.show_help = true;
                return Ok(args);
            }
            "--cmd" => {
                i += 1;
                let first = argv
                    .get(i)
                    .ok_or_else(|| "--cmd requires a program name".to_owned())?
                    .clone();
                args.cmd_parts.push(first);
                while let Some(next) = argv.get(i + 1) {
                    if matches!(next.as_str(), "--" | "--cwd" | "--timeout" | "-h" | "--help") {
                        break;
                    }
                    i += 1;
                    args.cmd_parts.push(next.clone());
                }
            }
            "--cwd" => {
                i += 1;
                args.cwd = PathBuf::from(
                    argv.get(i)
                        .ok_or_else(|| "--cwd requires a value".to_owned())?,
                );
            }
            "--timeout" => {
                i += 1;
                let raw = argv
                    .get(i)
                    .ok_or_else(|| "--timeout requires seconds".to_owned())?;
                let secs: u64 = raw
                    .parse()
                    .map_err(|_| format!("invalid --timeout value: {raw}"))?;
                args.timeout_secs = secs.clamp(1, 15);
            }
            "--" => {}
            other => {
                return Err(format!("unknown option: {other}"));
            }
        }
        i += 1;
    }
    if !args.show_help && args.cmd_parts.is_empty() {
        return Err("--cmd <program> [args...] is required".to_owned());
    }
    Ok(args)
}

fn cmd_probe(argv: &[String]) -> ExitCode {
    let args = match parse_probe_args(argv) {
        Ok(a) => a,
        Err(err) => {
            eprintln!("error: {err}");
            return ExitCode::FAILURE;
        }
    };
    if args.show_help {
        println!(
            "USAGE:\n  acp-tty probe --cmd <program> [args...] [--cwd <dir>] [--timeout <secs>]"
        );
        return ExitCode::SUCCESS;
    }
    if !args.cwd.is_dir() {
        eprintln!("error: cwd is not a directory: {}", args.cwd.display());
        return ExitCode::FAILURE;
    }
    let real_cwd = std::fs::canonicalize(&args.cwd).unwrap_or_else(|_| args.cwd.clone());
    let spec = match build_custom_cmd_spec(&args.cmd_parts, None) {
        Ok(s) => s,
        Err(err) => {
            eprintln!("error: {err}");
            return ExitCode::FAILURE;
        }
    };
    let ui = match TerminalUI::new(spec.app_name.clone(), true, false, true, false) {
        Ok(u) => Arc::new(u),
        Err(err) => {
            eprintln!("error: {err}");
            return ExitCode::FAILURE;
        }
    };
    let (bridge, mut child) =
        match AcpBridge::spawn(&spec, &real_cwd, true, Arc::clone(&ui)) {
            Ok(pair) => pair,
            Err(err) => {
                eprintln!("error: {err}");
                return ExitCode::FAILURE;
            }
        };
    let ok = acp::send_initialize(&bridge, Duration::from_secs(args.timeout_secs)).is_ok_and(|res| {
        res.as_object().is_some_and(|obj| {
            obj.contains_key("protocolVersion") || obj.contains_key("agentCapabilities")
        })
    });
    ui.stop.store(true, Ordering::SeqCst);
    bridge.close_stdin();
    terminate_child(&mut child, Duration::from_millis(300));
    bridge.mark_eof();
    if ok {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

fn cmd_help(argv: &[String]) -> ExitCode {
    match argv.first().map(String::as_str) {
        Some("md-render") => md_render::run_md_render_cli(&["--help".to_owned()]),
        None => {
            print_help();
            ExitCode::SUCCESS
        }
        Some(other) => {
            eprintln!("acp-tty help: unknown command `{other}`");
            ExitCode::FAILURE
        }
    }
}

fn main() -> ExitCode {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    match argv.first().map(String::as_str) {
        Some("probe") => cmd_probe(&argv[1..]),
        Some("md-render") => md_render::run_md_render_cli(&argv[1..]),
        Some("help") => cmd_help(&argv[1..]),
        Some("version") => {
            println!("acp-tty {}", winc_version::VERSION);
            ExitCode::SUCCESS
        }
        _ => run_session(&argv),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_run_args_supports_cmd_flags_and_prompt() {
        let argv: Vec<String> = [
            "--cmd",
            "dsh",
            "--profile",
            "acp",
            "--app",
            "dsh",
            "--model",
            "gpt-5",
            "--effort",
            "high",
            "--approve",
            "--once",
            "--quiet",
            "--",
            "fix",
            "bug",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect();
        let parsed = parse_run_args(&argv).unwrap();
        assert_eq!(parsed.cmd_parts, vec!["dsh", "--profile", "acp"]);
        assert_eq!(parsed.app_override.as_deref(), Some("dsh"));
        assert_eq!(parsed.model.as_deref(), Some("gpt-5"));
        assert_eq!(parsed.effort.as_deref(), Some("high"));
        assert!(parsed.skip_permissions);
        assert!(parsed.once);
        assert!(parsed.quiet);
        assert_eq!(parsed.prompt.as_deref(), Some("fix bug"));
    }

    #[test]
    fn parse_probe_args_parses_cmd_and_timeout() {
        let argv: Vec<String> = ["--cmd", "kiro-cli", "acp", "--timeout", "30"]
            .into_iter()
            .map(str::to_owned)
            .collect();
        let parsed = parse_probe_args(&argv).unwrap();
        assert_eq!(parsed.cmd_parts, vec!["kiro-cli", "acp"]);
        assert_eq!(parsed.timeout_secs, 15);
        assert!(!parsed.show_help);

        let missing: Vec<String> = Vec::new();
        assert!(parse_probe_args(&missing).is_err());

        let help: Vec<String> = ["--help"].into_iter().map(str::to_owned).collect();
        assert!(parse_probe_args(&help).unwrap().show_help);
    }

    #[test]
    fn parse_run_args_supports_resume_and_continue() {
        let argv: Vec<String> = ["--cmd", "dsh", "--resume", "sess-42", "--continue"]
            .into_iter()
            .map(str::to_owned)
            .collect();
        let parsed = parse_run_args(&argv).unwrap();
        assert_eq!(parsed.resume.as_deref(), Some("sess-42"));
        assert!(parsed.continue_last);

        let short: Vec<String> = ["--cmd", "dsh", "-c"]
            .into_iter()
            .map(str::to_owned)
            .collect();
        let parsed_short = parse_run_args(&short).unwrap();
        assert_eq!(parsed_short.cmd_parts, vec!["dsh", "-c"]);
        assert!(!parsed_short.continue_last);

        let nested: Vec<String> = ["--cmd", "my-agent", "-c", "cfg.toml", "--continue"]
            .into_iter()
            .map(str::to_owned)
            .collect();
        let parsed_nested = parse_run_args(&nested).unwrap();
        assert_eq!(parsed_nested.cmd_parts, vec!["my-agent", "-c", "cfg.toml"]);
        assert!(parsed_nested.continue_last);

        let leading: Vec<String> = ["-c", "--cmd", "dsh"]
            .into_iter()
            .map(str::to_owned)
            .collect();
        let parsed_leading = parse_run_args(&leading).unwrap();
        assert!(parsed_leading.continue_last);
        assert!(parsed_leading.resume.is_none());
    }
}
