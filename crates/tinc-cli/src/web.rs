//! `tinc web` 子命令转发：定位 `$TINC_WEB` 或同目录 `tinc-web` 二进制并在前台运行。

use std::process::{Command, ExitCode, Stdio};

use tinc_support::i18n::{tr, tr_fmt};

/// 执行 `tinc serve`：默认以 `--mode daemon` 启动无头保活服务（支持 `--no-web`、`--ipc-socket` 等参数）。
pub(crate) fn run_serve(args: &[String]) -> ExitCode {
    let is_passthrough = matches!(
        args.first().map(String::as_str),
        Some("-h" | "--help" | "help" | "-v" | "-V" | "--version" | "version" | "passwd")
    );
    if is_passthrough {
        return run(args);
    }
    let has_mode = args
        .iter()
        .any(|a| a == "--mode" || a.starts_with("--mode="));
    if has_mode {
        return run(args);
    }
    let mut forwarded = Vec::with_capacity(args.len() + 2);
    forwarded.push("--mode".to_owned());
    forwarded.push("daemon".to_owned());
    forwarded.extend_from_slice(args);
    run(&forwarded)
}

/// 执行 `tinc-web` 网关子进程并透传标准流与退出码。
pub(crate) fn run(args: &[String]) -> ExitCode {
    let Some(bin) = crate::gui::locate_sibling_binary("TINC_WEB", "tinc-web") else {
        eprintln!(
            "{}",
            tr(
                "未找到 tinc-web 可执行文件，请先构建/安装 tinc-web 或设置 TINC_WEB 环境变量",
                "tinc-web executable not found; build/install tinc-web or set TINC_WEB",
            )
        );
        return ExitCode::FAILURE;
    };
    let status = Command::new(&bin)
        .args(args)
        .stdin(Stdio::inherit())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit())
        .status();
    match status {
        Ok(s) => match s.code() {
            Some(0) => ExitCode::SUCCESS,
            Some(code) if (0..=255).contains(&code) => ExitCode::from(code as u8),
            _ => ExitCode::FAILURE,
        },
        Err(err) => {
            eprintln!(
                "{}",
                tr_fmt!(
                    "启动 tinc-web 失败（{}）：{err}",
                    "Failed to launch tinc-web ({}): {err}";
                    bin.display()
                )
            );
            ExitCode::FAILURE
        }
    }
}
