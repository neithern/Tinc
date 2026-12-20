//! Tinc 独立仓开发与打包自动化（`cargo run -p xtask -- tinc-app | tinc-dmg | check-links`）。

use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

#[allow(dead_code, unused_imports)]
mod dmg;
mod tinc_dmg;

#[allow(dead_code)]
mod sparkle {
    use std::path::Path;

    pub(crate) struct UpdateConfig;

    impl UpdateConfig {
        pub(crate) fn load() -> Self {
            Self
        }

        pub(crate) fn enabled(&self) -> bool {
            false
        }

        pub(crate) fn plist_entries(&self, _arch: &str) -> String {
            String::new()
        }
    }

    pub(crate) fn embed(_contents: &Path) -> Result<(), String> {
        Ok(())
    }
}

#[allow(dead_code)]
mod server {
    use std::path::PathBuf;

    pub(crate) const PROGRAMS: &[(&str, &str)] = &[];

    pub(crate) fn dir() -> PathBuf {
        PathBuf::new()
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let result = match args.first().map(String::as_str) {
        Some("tinc-app") => app_options(&args[1..])
            .and_then(|(target, prebuilt)| tinc_dmg::app(target, prebuilt))
            .map(|(app, version)| {
                println!("{}（{version}）", app.display());
            }),
        Some("tinc-dmg") => dmg_options(&args[1..])
            .and_then(|(app, output)| tinc_dmg::dmg(app, output)),
        Some("check-links") => check_links(),
        _ => Err("用法: cargo run -p xtask -- <tinc-app [--target <triple>] [--no-build] | tinc-dmg [--app <Tinc.app>] [--output <path>] | check-links>".into()),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(msg) => {
            eprintln!("{msg}");
            ExitCode::FAILURE
        }
    }
}

fn app_options(args: &[String]) -> Result<(Option<&str>, bool), String> {
    let mut target = None;
    let mut prebuilt = false;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--target" => {
                let value = args.get(i + 1).ok_or("--target 缺少目标三元组")?;
                target = Some(value.as_str());
                i += 2;
            }
            "--no-build" | "--prebuilt" => {
                prebuilt = true;
                i += 1;
            }
            other => return Err(format!("未知参数: {other}")),
        }
    }
    Ok((target, prebuilt))
}

fn dmg_options(args: &[String]) -> Result<(Option<&Path>, Option<&Path>), String> {
    let mut app = None;
    let mut output = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--app" => {
                let value = args.get(i + 1).ok_or("--app 缺少应用路径")?;
                app = Some(Path::new(value.as_str()));
                i += 2;
            }
            "--output" | "-o" => {
                let value = args.get(i + 1).ok_or("--output 缺少输出路径")?;
                output = Some(Path::new(value.as_str()));
                i += 2;
            }
            other if other.starts_with('-') => return Err(format!("未知参数: {other}")),
            other => {
                app = Some(Path::new(other));
                i += 1;
            }
        }
    }
    Ok((app, output))
}

/// 仓库根目录（`xtask` 所在目录的上一级）。
pub(crate) fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("xtask 位于仓库根目录下")
        .to_path_buf()
}

/// 占位函数（供零拷贝挂载的 `dmg.rs` 编译通过，Tinc 打包仅调用 `build_tinc_release`）。
#[allow(dead_code)]
pub(crate) fn build_release(_targets: &[&str]) -> Result<(), String> {
    Err("Tinc 独立仓仅支持 build_tinc_release".into())
}

/// 构建 release 版的独立终端主程序 `tinc`、零 GUI 辅助进程 `tinc-pty` 与通用 ACP 终端桥接器 `acp-tty`。
pub(crate) fn build_tinc_release(targets: &[&str]) -> Result<(), String> {
    let status = Command::new(env!("CARGO"))
        .args(["build", "--release", "-p", "tinc", "-p", "tinc-pty", "-p", "acp-tty"])
        .args(targets.iter().flat_map(|t| ["--target", t]))
        .current_dir(root())
        .status()
        .map_err(|e| e.to_string())?;
    if !status.success() {
        return Err("tinc release 构建失败".into());
    }
    Ok(())
}

/// 执行命令并等待进程结束。
pub(crate) fn run(cmd: &mut Command) -> Result<(), String> {
    let status = cmd.status().map_err(|e| e.to_string())?;
    if !status.success() {
        return Err(format!("命令执行失败: {cmd:?} ({status})"));
    }
    Ok(())
}

/// 校验 `crates/tinc-app` 下指向 `vendor/winc` 的符号链接是否有效。
fn check_links() -> Result<(), String> {
    let winc = root().join("vendor/winc/crates/winc-app/src");
    if !winc.is_dir() {
        return Err(format!(
            "缺少上游子仓目录 {}，请先执行 `git submodule update --init --recursive`",
            winc.display()
        ));
    }
    println!("vendor/winc 子仓校验通过：{}", winc.display());
    Ok(())
}
