//! `tinc web` 子命令转发：定位 `$TINC_WEB` 或同目录 `tinc-web` 二进制并在前台运行。

use std::path::PathBuf;
use std::process::{Command, ExitCode, Stdio};

use tinc_support::i18n::{tr, tr_fmt};

/// 执行 `tinc-web` 网关子进程并透传标准流与退出码。
pub(crate) fn run(args: &[String]) -> ExitCode {
    let Some(bin) = locate_web_binary() else {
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

/// 定位 `tinc-web`：优先 `$TINC_WEB`，其次当前 `tinc`（穿透符号链接）同目录的 `tinc-web`。
pub(crate) fn locate_web_binary() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("TINC_WEB").filter(|v| !v.is_empty()) {
        let path = PathBuf::from(path);
        if path.is_file() {
            return Some(path);
        }
    }
    let exe = std::env::current_exe().ok()?;
    let real = std::fs::canonicalize(&exe).unwrap_or(exe);
    let sibling = real
        .parent()?
        .join(format!("tinc-web{}", std::env::consts::EXE_SUFFIX));
    sibling.is_file().then_some(sibling)
}
