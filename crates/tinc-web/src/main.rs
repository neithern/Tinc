//! `tinc-web` 入口：解析 CLI 参数、执行密码设置或启动桌面伴生 Web 网关。

mod auth;
mod backend;
mod bridge;
mod config;
mod daemon;
mod error;
mod http;
mod ipc_headless;
mod util;
mod ws;

use std::io::{self, BufRead, Write};
use std::path::Path;
use std::process::ExitCode;
use std::sync::Arc;

use crate::auth::{AuthState, TicketStore, hash_password};
use crate::backend::Backend;
use crate::bridge::DesktopBridge;
use crate::config::{CommandAction, Config, RunMode, load_config_file, parse_args, save_config_file};
use crate::daemon::DaemonHub;
use crate::http::{AppState, router};

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match parse_args(&args) {
        Ok(CommandAction::Help) => {
            print!("{}", config::help_text());
            ExitCode::SUCCESS
        }
        Ok(CommandAction::Version) => {
            println!("tinc-web {}", winc_version::VERSION);
            ExitCode::SUCCESS
        }
        Ok(CommandAction::Passwd { config_path }) => match run_passwd(&config_path) {
            Ok(()) => ExitCode::SUCCESS,
            Err(err) => {
                eprintln!("tinc-web passwd: {err}");
                ExitCode::FAILURE
            }
        },
        Ok(CommandAction::Serve(cfg)) => {
            let rt = match tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()
            {
                Ok(rt) => rt,
                Err(err) => {
                    eprintln!("tinc-web: 初始化异步运行时失败：{err}");
                    return ExitCode::FAILURE;
                }
            };
            match rt.block_on(serve(cfg)) {
                Ok(()) => ExitCode::SUCCESS,
                Err(err) => {
                    eprintln!("tinc-web: {err}");
                    ExitCode::FAILURE
                }
            }
        }
        Err(err) => {
            eprintln!("{err}");
            ExitCode::FAILURE
        }
    }
}

fn read_secret_line(prompt: &str) -> Result<String, String> {
    use std::io::IsTerminal;

    eprint!("{prompt}");
    let _ = io::stderr().flush();

    #[cfg(unix)]
    struct EchoRestore(bool);
    #[cfg(unix)]
    impl Drop for EchoRestore {
        fn drop(&mut self) {
            if self.0 {
                let _ = std::process::Command::new("stty")
                    .arg("echo")
                    .stdin(std::process::Stdio::inherit())
                    .status();
                eprintln!();
            }
        }
    }

    #[cfg(unix)]
    let _guard = {
        let hidden = io::stdin().is_terminal()
            && std::process::Command::new("stty")
                .arg("-echo")
                .stdin(std::process::Stdio::inherit())
                .status()
                .is_ok_and(|s| s.success());
        EchoRestore(hidden)
    };

    let mut line = String::new();
    io::stdin()
        .lock()
        .read_line(&mut line)
        .map_err(|e| format!("读取输入失败：{e}"))?;
    Ok(line.trim_end_matches(['\r', '\n']).to_owned())
}

fn run_passwd(config_path: &Path) -> Result<(), String> {
    let pass1 = read_secret_line("请输入新访问密码：")?;
    if pass1.len() < 4 {
        return Err("密码长度至少为 4 位".to_owned());
    }
    let pass2 = read_secret_line("请再次确认密码：")?;
    if pass1 != pass2 {
        return Err("两次输入的密码不一致".to_owned());
    }
    let hash = hash_password(&pass1)?;
    let mut cfg = load_config_file(config_path)?;
    cfg.password_hash = Some(hash);
    save_config_file(config_path, &cfg)?;
    println!("已更新访问密码并保存至 {}（权限 0600）", config_path.display());
    Ok(())
}

async fn serve(cfg: Config) -> Result<(), String> {
    let defaults = config::DesktopDefaults::load_from_desktop_config();

    let (backend, ipc_guard, ipc_claimed) = match cfg.mode {
        RunMode::Bridge => {
            let bridge = DesktopBridge::new(cfg.socket.clone());
            bridge.start_watcher();
            (Backend::Bridge(bridge), None, false)
        }
        RunMode::Daemon => {
            let hub = DaemonHub::start(cfg.tinc_pty.as_deref(), &defaults)?;
            let (guard, claimed) = if cfg.no_ipc {
                (None, false)
            } else {
                let (g, c) =
                    ipc_headless::start_headless_ipc(Arc::clone(&hub), cfg.ipc_socket.clone())?;
                (Some(g), c)
            };
            (Backend::Daemon(hub), guard, claimed)
        }
    };

    if cfg.no_web {
        println!(
            "tinc serve {} 已启动（模式: daemon，无 Web 端口）",
            winc_version::VERSION
        );
        if let Some(guard) = &ipc_guard {
            println!(
                "IPC Socket: {}（全局指针: {}）",
                guard.socket_path().display(),
                if ipc_claimed {
                    "已接管"
                } else {
                    "未接管（保持桌面优先或显式路径）"
                }
            );
        }
        shutdown_signal().await;
        drop(ipc_guard);
        backend.shutdown();
        return Ok(());
    }

    let listen = cfg.listen.clone();
    let listener = tokio::net::TcpListener::bind(&listen)
        .await
        .map_err(|e| format!("绑定监听地址 {listen} 失败：{e}"))?;
    let bound = listener.local_addr().ok();
    if cfg.password_hash.is_none() && cfg.allow_insecure_bind {
        let shown = config::display_listen_addr(&listen, bound);
        eprintln!(
            "警告：正在以【免密 + 非回环】模式监听 {shown}，请确保仅在受控内网或反代认证后使用。"
        );
    }
    let access_urls = config::resolve_access_urls(
        &listen,
        bound,
        &cfg.base_path,
        cfg.public_origin.as_deref(),
    );

    let auth = AuthState::new(
        cfg.password_hash.clone(),
        cfg.cookie_secure,
        &cfg.base_path,
    );
    let mode = cfg.mode.as_str();
    let passwordless = auth.is_passwordless();

    let state = Arc::new(AppState {
        config: cfg,
        auth,
        tickets: TicketStore::default(),
        backend: backend.clone(),
        access_urls: access_urls.clone(),
        defaults,
    });

    println!(
        "tinc-web {} 已启动（模式: {mode}，认证: {}）",
        winc_version::VERSION,
        if passwordless {
            "免密（仅回环）"
        } else {
            "Argon2id 密码保护"
        }
    );
    if let Some(guard) = &ipc_guard {
        println!(
            "IPC Socket: {}（全局指针: {}）",
            guard.socket_path().display(),
            if ipc_claimed {
                "已接管"
            } else {
                "未接管（保持桌面优先或显式路径）"
            }
        );
    }
    for (idx, url) in access_urls.iter().enumerate() {
        if idx == 0 {
            println!("访问地址: {url}");
        } else {
            println!("          {url}");
        }
    }

    let app = router(state);
    let res = axum::serve(listener, app)
        .with_graceful_shutdown(shutdown_signal())
        .await
        .map_err(|e| format!("HTTP 服务异常退出：{e}"));

    drop(ipc_guard);
    backend.shutdown();
    res
}

async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    #[cfg(unix)]
    let terminate = async {
        if let Ok(mut sig) =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        {
            sig.recv().await;
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        () = ctrl_c => {},
        () = terminate => {},
    }
}
