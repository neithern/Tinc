//! `tinc` CLI 的图形界面激活/启动：先经本地 IPC 唤醒已有实例，失败再拉起同目录 `tinc-gui`。

use std::path::PathBuf;
use std::process::{Command, ExitCode, Stdio};

use tinc_support::i18n::{tr, tr_fmt};

/// 激活已有 Tinc GUI 或启动新的 `tinc-gui` 进程。
pub(crate) fn launch(args: &[String]) -> ExitCode {
    let activation_token = activation_token();
    let uris = tinc_ipc::open_targets_to_uris(args);
    if tinc_ipc::try_forward_activate_uris(&uris, activation_token.as_deref()) {
        return ExitCode::SUCCESS;
    }
    let Some(gui) = locate_gui_binary() else {
        eprintln!(
            "{}",
            tr(
                "未找到 tinc-gui 可执行文件，请完整安装 Tinc 或设置 TINC_GUI 环境变量",
                "tinc-gui executable not found; install Tinc completely or set TINC_GUI",
            )
        );
        return ExitCode::FAILURE;
    };
    let mut cmd = Command::new(&gui);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::inherit());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt as _;
        cmd.process_group(0);
    }
    match cmd.spawn() {
        Ok(_) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!(
                "{}",
                tr_fmt!(
                    "启动 tinc-gui 失败（{}）：{err}",
                    "Failed to launch tinc-gui ({}): {err}";
                    gui.display()
                )
            );
            ExitCode::FAILURE
        }
    }
}

/// 读取 Linux Wayland 激活令牌（供单实例唤醒透传焦点）。
pub(crate) fn activation_token() -> Option<String> {
    std::env::var("XDG_ACTIVATION_TOKEN")
        .ok()
        .filter(|s| !s.is_empty())
        .or_else(|| {
            std::env::var("DESKTOP_STARTUP_ID")
                .ok()
                .filter(|s| !s.is_empty())
        })
}

/// 定位 `tinc-gui`：优先 `$TINC_GUI`，其次当前 `tinc`（穿透符号链接）同目录的 `tinc-gui`。
pub(crate) fn locate_gui_binary() -> Option<PathBuf> {
    locate_sibling_binary("TINC_GUI", "tinc-gui")
}

/// 定位与当前 `tinc` CLI 配套的同目录可执行文件（优先读取 `env_var` 环境变量覆盖）。
pub(crate) fn locate_sibling_binary(env_var: &str, name: &str) -> Option<PathBuf> {
    if let Some(path) = std::env::var_os(env_var).filter(|v| !v.is_empty()) {
        let path = PathBuf::from(path);
        if path.is_file() {
            return Some(path);
        }
    }
    let exe = std::env::current_exe().ok()?;
    let real = std::fs::canonicalize(&exe).unwrap_or(exe);
    let sibling = real
        .parent()?
        .join(format!("{name}{}", std::env::consts::EXE_SUFFIX));
    sibling.is_file().then_some(sibling)
}
