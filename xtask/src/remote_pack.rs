//! Headless 远端协作工具包打包（`cargo xtask remote-pack`）：
//! 仅打包零 GUI 依赖的 `tinc-pty` + `acp-tty` 及说明文档 `README-remote.txt`
//! 为 `dist/tinc-remote-<os>-<arch>.tar.gz`。

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

/// `cargo xtask remote-pack` 参数。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RemotePackOptions {
    pub(crate) target: Option<String>,
    pub(crate) no_build: bool,
    pub(crate) output: Option<PathBuf>,
}

/// 解析 `remote-pack` 命令行参数。
pub(crate) fn parse_options(args: &[String]) -> Result<RemotePackOptions, String> {
    let mut target = None;
    let mut no_build = false;
    let mut output = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--target" => {
                let value = args.get(i + 1).ok_or("--target 缺少目标三元组")?;
                target = Some(value.clone());
                i += 2;
            }
            "--no-build" | "--prebuilt" => {
                no_build = true;
                i += 1;
            }
            "--output" | "-o" => {
                let value = args.get(i + 1).ok_or("--output 缺少输出路径")?;
                output = Some(PathBuf::from(value));
                i += 2;
            }
            other => return Err(format!("未知参数: {other}")),
        }
    }
    Ok(RemotePackOptions {
        target,
        no_build,
        output,
    })
}

/// 根据目标三元组或宿主平台生成默认压缩包文件名（`tinc-remote-<os>-<arch>.tar.gz`）。
pub(crate) fn default_archive_name(target: Option<&str>) -> String {
    let (os, arch) = if let Some(triple) = target {
        let mut parts = triple.split('-');
        let arch = parts.next().unwrap_or(std::env::consts::ARCH);
        let os = if triple.contains("linux") {
            "linux"
        } else if triple.contains("darwin") || triple.contains("macos") {
            "macos"
        } else {
            std::env::consts::OS
        };
        (os, arch)
    } else {
        (std::env::consts::OS, std::env::consts::ARCH)
    };
    format!("tinc-remote-{os}-{arch}.tar.gz")
}

const README_REMOTE_TEXT: &str = "\
Tinc Headless Remote Toolkit (tinc-pty + acp-tty)
=================================================

Zero-GUI remote collaboration binaries for SSH hosts used with Tinc.

Contents:
- tinc-pty : Standalone PTY daemon (`tinc-pty --daemon`) for persistent remote
             sessions over SSH forwarding and OSC 7502 Markdown filtering.
- acp-tty  : Standalone universal ACP TUI bridge and streaming `md-render`.

Install:
  mkdir -p ~/.local/bin
  install -m 755 tinc-pty acp-tty ~/.local/bin/

Ensure ~/.local/bin is in your remote $PATH. When you connect from Tinc over
SSH (ControlMaster), Tinc automatically detects `tinc-pty`, `acp-tty`, and
installed CLI Agents on this host.
";

/// 执行 `cargo xtask remote-pack`。
pub(crate) fn pack(root: &Path, opts: RemotePackOptions) -> Result<(), String> {
    if !opts.no_build {
        let mut cmd = Command::new("cargo");
        cmd.current_dir(root)
            .args(["build", "--release", "-p", "tinc-pty", "-p", "acp-tty"]);
        if let Some(triple) = opts.target.as_deref() {
            cmd.args(["--target", triple]);
        }
        let status = cmd
            .status()
            .map_err(|e| format!("无法执行 cargo build: {e}"))?;
        if !status.success() {
            return Err("构建 tinc-pty / acp-tty 失败".to_owned());
        }
    }

    let bin_dir = match opts.target.as_deref() {
        Some(triple) => root.join("target").join(triple).join("release"),
        None => root.join("target").join("release"),
    };
    let tinc_pty = bin_dir.join("tinc-pty");
    let acp_tty = bin_dir.join("acp-tty");
    for bin in [&tinc_pty, &acp_tty] {
        if !bin.is_file() {
            return Err(format!("未找到构建产物: {}", bin.display()));
        }
    }

    let out_path = opts
        .output
        .unwrap_or_else(|| root.join("dist").join(default_archive_name(opts.target.as_deref())));
    if let Some(parent) = out_path.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("创建输出目录 {} 失败: {e}", parent.display()))?;
    }

    let stage_root = std::env::temp_dir().join(format!("tinc-remote-pack-{}", std::process::id()));
    let _ = fs::remove_dir_all(&stage_root);
    let stage_dir = stage_root.join("tinc-remote");
    fs::create_dir_all(&stage_dir)
        .map_err(|e| format!("创建临时打包目录失败: {e}"))?;

    fs::copy(&tinc_pty, stage_dir.join("tinc-pty"))
        .map_err(|e| format!("复制 tinc-pty 失败: {e}"))?;
    fs::copy(&acp_tty, stage_dir.join("acp-tty"))
        .map_err(|e| format!("复制 acp-tty 失败: {e}"))?;
    fs::write(stage_dir.join("README-remote.txt"), README_REMOTE_TEXT)
        .map_err(|e| format!("写入 README-remote.txt 失败: {e}"))?;

    let status = Command::new("tar")
        .args(["-czf"])
        .arg(&out_path)
        .arg("-C")
        .arg(&stage_root)
        .arg("tinc-remote")
        .status()
        .map_err(|e| format!("执行 tar 打包失败: {e}"))?;
    let _ = fs::remove_dir_all(&stage_root);
    if !status.success() {
        return Err("tar 打包失败".to_owned());
    }
    println!("{}", out_path.display());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_remote_pack_options_handles_flags_and_errors() {
        let args: Vec<String> = vec![
            "--target".into(),
            "x86_64-unknown-linux-gnu".into(),
            "--no-build".into(),
            "-o".into(),
            "dist/custom.tar.gz".into(),
        ];
        let opts = parse_options(&args).expect("parse ok");
        assert_eq!(opts.target.as_deref(), Some("x86_64-unknown-linux-gnu"));
        assert!(opts.no_build);
        assert_eq!(opts.output, Some(PathBuf::from("dist/custom.tar.gz")));

        assert!(parse_options(&["--target".into()]).is_err());
        assert!(parse_options(&["--output".into()]).is_err());
        assert!(parse_options(&["--unknown".into()]).is_err());
    }

    #[test]
    fn default_archive_name_formats_target_triple() {
        assert_eq!(
            default_archive_name(Some("x86_64-unknown-linux-gnu")),
            "tinc-remote-linux-x86_64.tar.gz"
        );
        assert_eq!(
            default_archive_name(Some("aarch64-unknown-linux-gnu")),
            "tinc-remote-linux-aarch64.tar.gz"
        );
    }
}
