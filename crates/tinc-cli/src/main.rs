//! `tinc` 命令行客户端入口：控制子命令 / MCP / Skill 零 GUI 依赖运行，否则唤醒或启动 `tinc-gui`。

pub(crate) use tinc_ipc as ipc;
pub(crate) use tinc_support::{agent, i18n, paths};

mod cli;
mod gui;
mod mcp;
mod web;

use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Some(code) = cli::try_run(&args) {
        return code;
    }
    gui::launch(&args)
}
