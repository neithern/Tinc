//! 内置 `DeepSeek` Harness ACP → 交互式 TTY 桥接器（`tinc dsh-tty`）。
//!
//! 零外部依赖（不依赖系统 Python），通过 JSON-RPC 2.0 NDJSON stdio 桥接
//! `dsh --profile acp`（优先复用统一的 `dsh` 可执行文件探测，未命中时在 macOS 回退到
//! `DeepSeek Harness.app`），并原生输出 `OSC 7501` 状态通知（`app=dsh`）与 `OSC 2` 标题，与 Tinc 的
//! Agent 边栏、标签页图标、进度条与权限审批提示无缝集成。

#![allow(unsafe_code)]

mod acp;
mod format;
mod osc;
#[cfg(unix)]
mod slash;
mod tty;
mod ui;

use std::path::{Path, PathBuf};
use std::process::{Child, ExitCode};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::thread;
use std::time::{Duration, Instant};

use crate::agent::{AgentKind, home_dir, resolve_agent_binary_path};

use acp::{AcpBridge, format_model_label, initialize_session};
use ui::TerminalUI;

pub(crate) const TOOL_BLOCK_PREFIX: char = '▸';

/// `tinc dsh-tty` 启动后端 `dsh --profile acp` 的进程规格（兼容 CLI `dsh` 与 macOS `DeepSeek Harness.app`）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct DshLaunchSpec {
    pub program: String,
    pub args: Vec<String>,
    pub env: Vec<(&'static str, &'static str)>,
}

fn resolve_desktop_app_in(app_bundle: &Path) -> Option<DshLaunchSpec> {
    let exe = app_bundle
        .join("Contents")
        .join("MacOS")
        .join("DeepSeek Harness");
    let asar = app_bundle
        .join("Contents")
        .join("Resources")
        .join("app.asar");
    if !exe.is_file() || !asar.is_file() {
        return None;
    }
    let bin_js = asar
        .join("dsh")
        .join("node_modules")
        .join("@deepseek-ai")
        .join("dsh")
        .join("lib")
        .join("bin.js");
    Some(DshLaunchSpec {
        program: exe.to_string_lossy().into_owned(),
        args: vec![bin_js.to_string_lossy().into_owned()],
        env: vec![("ELECTRON_RUN_AS_NODE", "1")],
    })
}

fn resolve_desktop_app(home: Option<&Path>) -> Option<DshLaunchSpec> {
    if !cfg!(target_os = "macos") {
        return None;
    }
    if let Some(spec) = resolve_desktop_app_in(Path::new("/Applications/DeepSeek Harness.app")) {
        return Some(spec);
    }
    home.and_then(|h| {
        resolve_desktop_app_in(&h.join("Applications").join("DeepSeek Harness.app"))
    })
}

/// 判断本机是否安装了 macOS 桌面版 `DeepSeek Harness.app`（供 `AgentKind::DshTty` 探测复用）。
pub(crate) fn has_desktop_app_in(home: Option<&Path>) -> bool {
    resolve_desktop_app(home).is_some()
}

fn resolve_launch_spec() -> Option<DshLaunchSpec> {
    if let Some(path) = resolve_agent_binary_path(AgentKind::Dsh) {
        return Some(DshLaunchSpec {
            program: path.to_string_lossy().into_owned(),
            args: Vec::new(),
            env: Vec::new(),
        });
    }
    let home = home_dir().ok();
    resolve_desktop_app(home.as_deref())
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct DshTtyArgs {
    profile: String,
    model: Option<String>,
    effort: Option<String>,
    name: Option<String>,
    cwd: PathBuf,
    skip_permissions: bool,
    once: bool,
    quiet: bool,
    prompt: Option<String>,
    show_help: bool,
}

fn parse_args(args: &[String]) -> Result<DshTtyArgs, String> {
    let default_profile = std::env::var("HCS_DSH_PROFILE")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "acp".to_owned());
    let default_cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let mut out = DshTtyArgs {
        profile: default_profile,
        model: None,
        effort: None,
        name: None,
        cwd: default_cwd,
        skip_permissions: false,
        once: false,
        quiet: false,
        prompt: None,
        show_help: false,
    };

    let mut i = 0;
    while i < args.len() {
        let arg = args[i].as_str();
        match arg {
            "-h" | "--help" => {
                out.show_help = true;
                return Ok(out);
            }
            "--profile" => {
                i += 1;
                out.profile = args
                    .get(i)
                    .ok_or_else(|| "--profile requires a value".to_owned())?
                    .clone();
            }
            "--model" => {
                i += 1;
                out.model = Some(
                    args.get(i)
                        .ok_or_else(|| "--model requires a value".to_owned())?
                        .clone(),
                );
            }
            "--effort" => {
                i += 1;
                out.effort = Some(
                    args.get(i)
                        .ok_or_else(|| "--effort requires a value".to_owned())?
                        .clone(),
                );
            }
            "--name" => {
                i += 1;
                out.name = Some(
                    args.get(i)
                        .ok_or_else(|| "--name requires a value".to_owned())?
                        .clone(),
                );
            }
            "--cwd" => {
                i += 1;
                out.cwd = PathBuf::from(
                    args.get(i)
                        .ok_or_else(|| "--cwd requires a value".to_owned())?,
                );
            }
            "--dangerously-skip-permissions" | "--approve" => {
                out.skip_permissions = true;
            }
            "--once" => {
                out.once = true;
            }
            "-q" | "--quiet" | "--final-only" => {
                out.quiet = true;
            }
            "--" => {
                if i + 1 < args.len() {
                    out.prompt = Some(args[i + 1..].join(" "));
                }
                break;
            }
            s if s.starts_with('-') => {
                return Err(format!("unknown option: {s}"));
            }
            _ => {
                if out.prompt.is_some() {
                    return Err(format!("unexpected extra argument: {arg}"));
                }
                out.prompt = Some(arg.to_owned());
            }
        }
        i += 1;
    }
    Ok(out)
}

fn print_help() {
    println!(
        "\
tinc dsh-tty — Bridge DeepSeek Harness (`dsh --profile acp`) into an interactive TTY

Usage:
  tinc dsh-tty [OPTIONS] [PROMPT]

Options:
  --profile <name>                  dsh profile to boot (default: $HCS_DSH_PROFILE or acp)
  --model <provider/model|id>       Select ACP model option
  --effort <level>                  Set ACP reasoning_effort option
  --name <title>                    Terminal title (OSC 2)
  --cwd <dir>                       Working directory for the session
  --dangerously-skip-permissions, --approve
                                    Set DSH_PERMISSION_MODE=danger-full-access and auto-approve
  --once                            Run the initial prompt once and exit (non-interactive)
  -q, --quiet, --final-only         Hide [thought] / [tool] progress lines (keep final reply & OSC 7501)
  -h, --help                        Show this help message"
    );
}

fn shutdown_session(
    ui: &TerminalUI,
    bridge: &AcpBridge,
    session_id: Option<&str>,
    once: bool,
    child: &mut Child,
    worker: Option<thread::JoinHandle<()>>,
) {
    ui.stop.store(true, Ordering::SeqCst);
    ui.cancel_pending_permission();
    ui.queue.push(None);
    if let Some(sid) = session_id
        && !ui.busy.load(Ordering::SeqCst)
    {
        let _ = bridge.request(
            "session/close",
            |w| w.field_str("sessionId", sid),
            Some(Duration::from_secs(2)),
        );
    }
    bridge.close_stdin();

    let wait_deadline = Instant::now() + Duration::from_secs(2);
    loop {
        if child.try_wait().ok().flatten().is_some() {
            break;
        }
        if Instant::now() >= wait_deadline {
            #[cfg(unix)]
            // SAFETY: `child` 在独立进程组（`process_group(0)`）中启动，向负 PID 发送 SIGKILL 回收整棵子树。
            unsafe {
                let _ = libc::kill(-(child.id() as libc::pid_t), libc::SIGKILL);
            }
            let _ = child.kill();
            let _ = child.wait();
            break;
        }
        thread::sleep(Duration::from_millis(20));
    }
    #[cfg(unix)]
    // SAFETY: `child` 在独立进程组中启动，即使主进程优雅退出也补清理残留的孙进程（如 `dsh-ptc-runtime-node`）。
    unsafe {
        let _ = libc::kill(-(child.id() as libc::pid_t), libc::SIGKILL);
    }
    bridge.mark_eof();
    if let Some(h) = worker {
        let _ = h.join();
    }
    if !once {
        ui.emit_status("clear", None, None, None);
    }
    #[cfg(unix)]
    tty::clear_signal_wake_fd();
}

/// 运行 `tinc dsh-tty` 子命令入口。
pub(crate) fn run(argv: &[String]) -> ExitCode {
    let args = match parse_args(argv) {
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
    let title = args.name.clone().unwrap_or_else(|| {
        let base = real_cwd
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or(&cwd_str);
        format!("dsh ({base})")
    });

    let Some(spec) = resolve_launch_spec() else {
        eprintln!("error: DeepSeek Harness (`dsh` or DeepSeek Harness.app) not found");
        return ExitCode::FAILURE;
    };

    #[cfg(unix)]
    // SAFETY: `STDIN_FILENO` 为标准输入描述符，`isatty` 为只读查询调用。
    let is_tty = unsafe { libc::isatty(libc::STDIN_FILENO) != 0 };
    #[cfg(not(unix))]
    let is_tty = false;

    let ui = match TerminalUI::new(args.skip_permissions, is_tty, args.quiet, !args.once) {
        Ok(u) => Arc::new(u),
        Err(err) => {
            eprintln!("error: {err}");
            return ExitCode::FAILURE;
        }
    };

    #[cfg(unix)]
    tty::install_signal_handlers(ui.wake_w, args.once || !is_tty);

    let (bridge, mut child) = match AcpBridge::spawn(
        &spec,
        &args.profile,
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

    let mut session_id: Option<String> = None;
    let mut worker: Option<thread::JoinHandle<()>> = None;

    let result: Result<(), String> = (|| {
        let (sid, mut config_opts) = initialize_session(
            &bridge,
            &cwd_str,
            args.model.as_deref(),
            args.effort.as_deref(),
        )?;
        session_id = Some(sid.clone());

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

        // 先入队初始 prompt（及 --once 结束哨兵）再启动 worker，消除竞态。
        if let Some(prompt) = initial_prompt {
            ui.submit(prompt);
        }
        if args.once {
            ui.queue.push(None);
        }

        let w_ui = Arc::clone(&ui);
        let w_bridge = Arc::clone(&bridge);
        let w_sid = sid.clone();
        worker = Some(thread::spawn(move || w_ui.worker_loop(w_bridge, w_sid)));

        if args.once {
            if let Some(h) = worker.take() {
                let mut cancelled = false;
                while !h.is_finished() {
                    #[cfg(unix)]
                    if tty::signal_stop_requested() {
                        ui.stop.store(true, Ordering::SeqCst);
                        ui.cancel_pending_permission();
                        let _ = bridge.notify("session/cancel", |w| {
                            w.field_str("sessionId", &sid);
                        });
                        cancelled = true;
                        break;
                    }
                    thread::sleep(Duration::from_millis(25));
                }
                if cancelled {
                    // 短暂等待 `session/cancel` 优雅收尾；若仍未返回则交由 `shutdown_session` 关管道并强杀子树后再 join，避免 Ctrl-C 死锁。
                    let grace = Instant::now() + Duration::from_millis(500);
                    while !h.is_finished() && Instant::now() < grace {
                        thread::sleep(Duration::from_millis(25));
                    }
                    if h.is_finished() {
                        let _ = h.join();
                    } else {
                        worker = Some(h);
                    }
                } else {
                    let _ = h.join();
                }
            }
        } else {
            #[cfg(unix)]
            if is_tty {
                tty::run_tty_loop(&ui, &bridge, &sid, &mut config_opts);
            } else {
                tty::run_pipe_loop(&ui);
                if let Some(h) = worker.take() {
                    let _ = h.join();
                }
            }
            #[cfg(not(unix))]
            {
                tty::run_pipe_loop(&ui);
                if let Some(h) = worker.take() {
                    let _ = h.join();
                }
            }
        }
        Ok(())
    })();

    shutdown_session(
        &ui,
        &bridge,
        session_id.as_deref(),
        args.once,
        &mut child,
        worker,
    );

    if let Err(err) = result {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_args_supports_flags_and_initial_prompt() {
        let argv: Vec<String> = [
            "--profile",
            "acp",
            "--model",
            "deepseek/deepseek-reasoner",
            "--effort",
            "high",
            "--approve",
            "--once",
            "--quiet",
            "fix tests",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect();
        let parsed = parse_args(&argv).unwrap();
        assert_eq!(parsed.profile, "acp");
        assert_eq!(parsed.model.as_deref(), Some("deepseek/deepseek-reasoner"));
        assert_eq!(parsed.effort.as_deref(), Some("high"));
        assert!(parsed.skip_permissions);
        assert!(parsed.once);
        assert!(parsed.quiet);
        assert_eq!(parsed.prompt.as_deref(), Some("fix tests"));
    }
}
