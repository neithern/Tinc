//! `tinc-pty` 独立零 GUI 终端辅助进程二进制入口：
//! - 默认（无 `--daemon`）：进入直连 stdio 管道模式（兼容 `winc_pty::client::Client` 二进制协议）；
//! - `--daemon` / `daemon`：进入 Tinc 本地后台保活守护进程模式（Unix Domain Socket）。

#![allow(missing_docs)]

fn run_md_exec(args: &[String]) -> std::process::ExitCode {
    use std::io::{self, Write};
    use std::process::{Command, ExitCode, Stdio};

    let args = if args.first().map(String::as_str) == Some("--") {
        &args[1..]
    } else {
        args
    };
    let Some(program) = args.first() else {
        eprintln!("tinc-pty md-run: missing command");
        return ExitCode::from(2);
    };
    let mut child = match Command::new(program)
        .args(&args[1..])
        .stdin(Stdio::inherit())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
    {
        Ok(c) => c,
        Err(err) => {
            eprintln!("tinc-pty md-run: {program}: {err}");
            return ExitCode::from(127);
        }
    };
    let mut stdout = io::stdout().lock();
    let _ = stdout.write_all(tinc_pty::md_filter::START_MARKER);
    let _ = stdout.flush();
    if let Some(mut child_out) = child.stdout.take() {
        let _ = io::copy(&mut child_out, &mut stdout);
    }
    let _ = stdout.write_all(tinc_pty::md_filter::END_MARKER);
    let _ = stdout.flush();
    match child.wait() {
        Ok(status) => status
            .code()
            .and_then(|c| u8::try_from(c).ok())
            .map_or(ExitCode::FAILURE, ExitCode::from),
        Err(_) => ExitCode::FAILURE,
    }
}

fn main() -> std::process::ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if matches!(args.first().map(String::as_str), Some("--daemon" | "daemon")) {
        return tinc_pty::server::run(&args[1..]);
    }
    if matches!(args.first().map(String::as_str), Some("md-run" | "md-exec")) {
        return run_md_exec(&args[1..]);
    }
    match tinc_pty::server::run_stdio_pipe() {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("tinc-pty: {error}");
            std::process::ExitCode::FAILURE
        }
    }
}
