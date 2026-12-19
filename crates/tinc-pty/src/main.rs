//! `tinc-pty` 独立零 GUI 终端辅助进程二进制入口：
//! - 默认（无 `--daemon`）：进入直连 stdio 管道模式（兼容 `winc_pty::client::Client` 二进制协议）；
//! - `--daemon` / `daemon`：进入 Tinc 本地后台保活守护进程模式（Unix Domain Socket）。

#![allow(missing_docs)]

fn main() -> std::process::ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if matches!(args.first().map(String::as_str), Some("--daemon" | "daemon")) {
        return tinc_pty::server::run(&args[1..]);
    }
    match tinc_pty::server::run_stdio_pipe() {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("tinc-pty: {error}");
            std::process::ExitCode::FAILURE
        }
    }
}
