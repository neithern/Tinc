//! 独立零 GUI 依赖的通用 ACP (Agent Client Protocol) 终端 TUI 桥接器与流式 Markdown 渲染器。
//!
//! 支持：
//! - `acp-tty [--agent <id> | --cmd <program> [args...]] [OPTIONS] [PROMPT]`：交互式极简 TUI 或 `--once` 无交互执行；
//! - `acp-tty list [--json] [--probe]`：识别本机可用 ACP 服务（内置预设 + `~/.config/acp-tty/servers.json`，`--probe` 执行真实 ACP `initialize` 握手探活）；
//! - `acp-tty probe [<id> | --cmd <program> [args...]]`：探活单个 ACP 服务；
//! - `acp-tty md-render [--auto | --force]`：独立的流式 Markdown → ANSI + Unicode 表格管道渲染器。

#![allow(unsafe_code)]

mod acp;
mod format;
mod json_writer;
mod md_render;
mod osc;
mod registry;
#[cfg(unix)]
mod slash;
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

use acp::{AcpBridge, format_model_label, initialize_session, probe_server};
use json_writer::JsonWriter;
use registry::{
    AcpServerSpec, build_custom_cmd_spec, discover_servers, resolve_server_by_id,
    resolve_tinc_binary,
};
use ui::TerminalUI;

pub(crate) const TOOL_BLOCK_PREFIX: char = '▸';

#[derive(Debug, Clone, PartialEq, Eq)]
struct RunArgs {
    agent_id: Option<String>,
    cmd_parts: Vec<String>,
    app_override: Option<String>,
    profile: Option<String>,
    model: Option<String>,
    effort: Option<String>,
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
    let default_profile = std::env::var("HCS_DSH_PROFILE")
        .ok()
        .filter(|s| !s.trim().is_empty());
    let mut args = RunArgs {
        agent_id: None,
        cmd_parts: Vec::new(),
        app_override: None,
        profile: default_profile,
        model: None,
        effort: None,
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
            "--agent" | "-a" => {
                i += 1;
                args.agent_id = Some(
                    argv.get(i)
                        .ok_or_else(|| "--agent requires a value".to_owned())?
                        .clone(),
                );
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
                            "--agent"
                                | "-a"
                                | "--app"
                                | "--profile"
                                | "--model"
                                | "--effort"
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
            "--profile" => {
                i += 1;
                args.profile = Some(
                    argv.get(i)
                        .ok_or_else(|| "--profile requires a value".to_owned())?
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
  acp-tty [OPTIONS] [--] [PROMPT]
  acp-tty <COMMAND> [ARGS]

COMMANDS:
  list [--json] [--probe]                   List detected local ACP servers (presets + servers.json)
  probe [<agent-id> | --cmd <prog> [args]]  Verify a single ACP server via live `initialize` handshake
  md-render [--auto | --force]              Stream Markdown from stdin to ANSI styles & Unicode tables
  help [list | probe | md-render]           Show general or subcommand help
  version                                   Show version

OPTIONS:
  -a, --agent <id>                  ACP preset or custom server id (default: dsh)
  --cmd <program> [args...]         Connect directly to a custom stdio ACP server command
  --app <name>                      Override OSC 7501 app identifier (default: derived from server)
  --profile <name>                  dsh profile for `--agent dsh` (default: $HCS_DSH_PROFILE or acp)
  --model <id>                      Initial model id or substring
  --effort <level>                  Initial reasoning effort (low|medium|high|max)
  --cwd <dir>                       Working directory (default: current directory)
  --name <title>                    Initial terminal window/tab title
  --approve, --dangerously-skip-permissions
                                    Auto-approve ACP permission prompts
  --no-tinc-mcp                     Disable automatic Tinc MCP (`tinc mcp`) injection into session/new
  --once                            Send initial PROMPT, wait for completion, and exit
  -q, --quiet                       Suppress thinking/tool chatter (emit final text only)
  -v, -V, --version                 Show version
  -h, --help                        Show this help

BUILT-IN ACP PRESETS (--agent):
  dsh (deepseek), opencode, goose, kiro, kimi, qwen, gemini (agy), copilot, claude-acp, codex-acp

CUSTOM SERVERS CONFIG (~/.config/acp-tty/servers.json):
  {{ \"servers\": {{ \"my-acp\": {{ \"name\": \"My ACP\", \"app\": \"myacp\", \"command\": \"my-acp\", \"args\": [\"--acp\"], \"env\": {{}} }} }} }}

INTERACTIVE COMMANDS & KEYS:
  /new, /model, /thinking, /skills, /approve, /clear, /help, /quit
                                            Slash commands & inline keyboard pickers
  !cmd                                      Run a local shell command without leaving the session
  @path + Tab                               Complete workspace file paths inline
  Shift+Enter / Option+Enter / trailing \\   Insert a newline in multi-line prompts
  Ctrl-C                                    Cancel active turn or clear input
  Ctrl-D                                    Exit interactive session on empty input

TERMINAL INTEGRATION:
  Emits OSC 133 (collapsible tool blocks & #/## headings), OSC 7501 (status), OSC 7 (cwd), and OSC 2 (title).
  Automatically injects sibling/PATH `tinc mcp` into ACP `session/new` unless `--no-tinc-mcp` is set.

EXAMPLES:
  acp-tty                                   Start interactive DeepSeek Harness (dsh) session
  acp-tty -a opencode                       Start interactive OpenCode ACP session
  acp-tty --cmd my-acp --stdio -- \"hello\"   Connect to a custom ACP server with an initial prompt
  acp-tty -a dsh --once -q -- \"explain git\" One-shot headless run (final answer only)
  acp-tty list --probe                      Discover and handshake-verify all local ACP servers
  cat README.md | acp-tty md-render --force Render Markdown stream to ANSI with Unicode tables",
        version = winc_version::VERSION
    );
}

const PROBE_TIMEOUT: Duration = Duration::from_secs(8);

fn print_list_help() {
    println!(
        "\
acp-tty list — Discover available local ACP servers

USAGE:
  acp-tty list [OPTIONS]

OPTIONS:
  --json        Output machine-readable JSON array
  --probe       Run live ACP `initialize` handshake (8s timeout) in parallel against each candidate
  -h, --help    Show this help

DISCOVERY ORDER:
  1. Built-in presets in $PATH and standard macOS/Unix install directories (plus DeepSeek Harness.app)
  2. Custom entries from ~/.config/acp-tty/servers.json (same id overrides built-in)"
    );
}

fn print_probe_help() {
    println!(
        "\
acp-tty probe — Verify a single local ACP server via live `initialize` handshake

USAGE:
  acp-tty probe [<agent-id>]
  acp-tty probe --cmd <program> [args...]

OPTIONS:
  --cmd <program> [args...]   Probe an arbitrary stdio ACP command directly
  -h, --help                  Show this help

EXAMPLES:
  acp-tty probe dsh
  acp-tty probe opencode
  acp-tty probe --cmd /usr/local/bin/my-acp --acp"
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

fn cmd_list(argv: &[String]) -> ExitCode {
    let mut as_json = false;
    let mut do_probe = false;
    for arg in argv {
        match arg.as_str() {
            "--json" => as_json = true,
            "--probe" => do_probe = true,
            "-h" | "--help" => {
                print_list_help();
                return ExitCode::SUCCESS;
            }
            other => {
                eprintln!("acp-tty list: unknown option: {other}");
                return ExitCode::FAILURE;
            }
        }
    }

    let servers = discover_servers(None);
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));

    let probed: Vec<(AcpServerSpec, Option<Result<acp::ProbeInfo, String>>)> = if do_probe {
        let handles: Vec<_> = servers
            .into_iter()
            .map(|spec| {
                let cwd_clone = cwd.clone();
                thread::spawn(move || {
                    let res = probe_server(&spec, &cwd_clone, PROBE_TIMEOUT);
                    (spec, Some(res))
                })
            })
            .collect();
        handles
            .into_iter()
            .filter_map(|h| h.join().ok())
            .collect()
    } else {
        servers.into_iter().map(|s| (s, None)).collect()
    };

    if as_json {
        let mut w = JsonWriter::with_capacity_pretty(512);
        w.array(|w| {
            for (spec, probe) in &probed {
                w.object(|w| {
                    w.field_str("id", &spec.id);
                    w.field_str("name", &spec.display_name);
                    w.field_str("app", &spec.app_name);
                    w.field_str("source", spec.source);
                    w.field_str("program", &spec.program);
                    w.field_array("args", |w| {
                        for a in &spec.args {
                            w.val_str(a);
                        }
                    });
                    if let Some(res) = probe {
                        match res {
                            Ok(info) => {
                                w.field_bool("acp_ok", true);
                                if let Some(v) = info.protocol_version {
                                    w.field_display("protocol_version", v);
                                }
                                w.field_opt_str("agent_name", info.agent_name.as_deref());
                                w.field_opt_str("agent_version", info.agent_version.as_deref());
                            }
                            Err(err) => {
                                w.field_bool("acp_ok", false);
                                w.field_str("probe_error", err);
                            }
                        }
                    }
                });
            }
        });
        print!("{}", w.into_string());
        return ExitCode::SUCCESS;
    }

    if probed.is_empty() {
        println!("No local ACP servers detected.");
        return ExitCode::SUCCESS;
    }
    for (spec, probe) in &probed {
        let args_str = if spec.args.is_empty() {
            String::new()
        } else {
            format!(" {}", spec.args.join(" "))
        };
        let status = match probe {
            None => String::new(),
            Some(Ok(info)) => {
                let ver = info
                    .agent_version
                    .as_deref()
                    .map(|v| format!(" v{v}"))
                    .unwrap_or_default();
                let reported = info.agent_name.as_deref().unwrap_or("ok");
                format!(
                    "  [ACP ok: {}{}]" ,
                    osc::sanitize_inline(reported),
                    osc::sanitize_multiline(&ver)
                )
            }
            Some(Err(err)) => format!("  [ACP failed: {}]", osc::sanitize_inline(err)),
        };
        println!(
            "{:<12} {:<18} ({:<7})  {}{}{}",
            spec.id, spec.display_name, spec.source, spec.program, args_str, status
        );
    }
    ExitCode::SUCCESS
}

fn cmd_probe(argv: &[String]) -> ExitCode {
    if argv.iter().any(|a| matches!(a.as_str(), "-h" | "--help")) {
        print_probe_help();
        return ExitCode::SUCCESS;
    }
    let spec = if let Some(first) = argv.first()
        && first == "--cmd"
    {
        match build_custom_cmd_spec(&argv[1..], None) {
            Ok(s) => s,
            Err(err) => {
                eprintln!("error: {err}");
                return ExitCode::FAILURE;
            }
        }
    } else {
        let id = argv.first().map(String::as_str).unwrap_or("dsh");
        match resolve_server_by_id(id, None) {
            Ok(s) => s,
            Err(err) => {
                eprintln!("error: {err}");
                return ExitCode::FAILURE;
            }
        }
    };
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    match probe_server(&spec, &cwd, PROBE_TIMEOUT) {
        Ok(info) => {
            println!(
                "ok: {} ({}) protocol={} agent={} version={}",
                spec.id,
                spec.program,
                info.protocol_version
                    .map(|v| v.to_string())
                    .unwrap_or_else(|| "?".to_owned()),
                osc::sanitize_inline(info.agent_name.as_deref().unwrap_or("-")),
                osc::sanitize_inline(info.agent_version.as_deref().unwrap_or("-")),
            );
            ExitCode::SUCCESS
        }
        Err(err) => {
            eprintln!(
                "failed: {} ({}): {}",
                spec.id,
                spec.program,
                osc::sanitize_inline(&err)
            );
            ExitCode::FAILURE
        }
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

    let mut spec: AcpServerSpec = if !args.cmd_parts.is_empty() {
        match build_custom_cmd_spec(&args.cmd_parts, args.app_override.as_deref()) {
            Ok(s) => s,
            Err(err) => {
                eprintln!("error: {err}");
                return ExitCode::FAILURE;
            }
        }
    } else {
        let id = args.agent_id.as_deref().unwrap_or("dsh");
        match resolve_server_by_id(id, args.profile.as_deref()) {
            Ok(s) => s,
            Err(err) => {
                eprintln!("error: {err}");
                return ExitCode::FAILURE;
            }
        }
    };
    if let Some(app_ov) = args
        .app_override
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        spec.app_name = app_ov.to_owned();
    }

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
        let (sid, mut config_opts) = initialize_session(
            &bridge,
            &cwd_str,
            args.model.as_deref(),
            args.effort.as_deref(),
            tinc_mcp_bin.as_deref(),
        )?;
        ui.set_session_id(&sid);

        let initial_prompt = args
            .prompt
            .as_deref()
            .map(str::trim)
            .filter(|p| !p.is_empty());

        if !args.once {
            ui.emit_title(&title);
            ui.emit_cwd(&real_cwd);
            let model_label = format_model_label(&config_opts);
            ui.set_status_model(&model_label);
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
                    agent_id: spec.id.clone(),
                    cwd: real_cwd.clone(),
                    default_title: title.clone(),
                    tinc_mcp_bin: tinc_mcp_bin.clone(),
                };
                tty::run_tty_loop(&ui, &bridge, &ctx, &mut config_opts);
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

fn cmd_help(argv: &[String]) -> ExitCode {
    match argv.first().map(String::as_str) {
        Some("list") => {
            print_list_help();
            ExitCode::SUCCESS
        }
        Some("probe") => {
            print_probe_help();
            ExitCode::SUCCESS
        }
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
        Some("md-render") => md_render::run_md_render_cli(&argv[1..]),
        Some("list") => cmd_list(&argv[1..]),
        Some("probe") => cmd_probe(&argv[1..]),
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
    fn parse_run_args_supports_agent_cmd_flags_and_prompt() {
        let argv: Vec<String> = [
            "--agent",
            "opencode",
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
        assert_eq!(parsed.agent_id.as_deref(), Some("opencode"));
        assert_eq!(parsed.model.as_deref(), Some("gpt-5"));
        assert_eq!(parsed.effort.as_deref(), Some("high"));
        assert!(parsed.skip_permissions);
        assert!(parsed.once);
        assert!(parsed.quiet);
        assert_eq!(parsed.prompt.as_deref(), Some("fix bug"));

        let cmd_argv: Vec<String> = [
            "--cmd",
            "my-acp",
            "--stdio",
            "--app",
            "custom",
            "--",
            "hello",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect();
        let parsed_cmd = parse_run_args(&cmd_argv).unwrap();
        assert_eq!(parsed_cmd.cmd_parts, vec!["my-acp", "--stdio"]);
        assert_eq!(parsed_cmd.app_override.as_deref(), Some("custom"));
        assert_eq!(parsed_cmd.prompt.as_deref(), Some("hello"));
    }
}
