//! Headless 远端协作工具包打包（`cargo xtask remote-pack`）：
//! 默认仅打包零 GUI 依赖的 `tinc-pty` 及说明文档 `README-remote.txt`；
//! 传入 `--with-web` 时额外构建前端并以 `--profile gateway` 构建 `tinc-web` 一同打入
//! `dist/tinc-remote-<os>-<arch>.tar.gz`。

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

/// `cargo xtask remote-pack` 参数。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RemotePackOptions {
    pub(crate) target: Option<String>,
    pub(crate) no_build: bool,
    pub(crate) with_web: bool,
    pub(crate) skip_web_assets: bool,
    pub(crate) output: Option<PathBuf>,
}

/// 解析 `remote-pack` 命令行参数。
pub(crate) fn parse_options(args: &[String]) -> Result<RemotePackOptions, String> {
    let mut target = None;
    let mut no_build = false;
    let mut with_web = false;
    let mut skip_web_assets = false;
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
            "--with-web" => {
                with_web = true;
                i += 1;
            }
            "--skip-web-assets" => {
                skip_web_assets = true;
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
        with_web,
        skip_web_assets,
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

/// 根据是否包含 `tinc-web` 生成对应的远端安装说明文本。
pub(crate) fn readme_text(with_web: bool) -> &'static str {
    if with_web {
        "\
Tinc Headless Remote Toolkit (tinc-pty + tinc-web)
==================================================

Zero-GUI remote collaboration & browser gateway binaries for Linux/macOS hosts.

Contents:
- tinc-pty : Standalone PTY daemon (`tinc-pty --daemon`) for persistent sessions.
- tinc-web : Single-binary browser terminal & AI Agent command center (default port 7501).

Install:
  mkdir -p ~/.local/bin
  install -m 755 tinc-pty tinc-web ~/.local/bin/

Quick Start (Headless Keep-Alive Browser Mode):
  # 1. Set an Argon2id password before binding non-loopback interfaces:
  tinc-web passwd
  # 2. Launch the browser gateway backed by tinc-pty --daemon:
  tinc-web --mode daemon --listen 0.0.0.0:7501

Ensure ~/.local/bin is in your remote $PATH. When you connect from desktop Tinc
over SSH (ControlMaster), Tinc also automatically detects `tinc-pty` and CLI Agents.
"
    } else {
        "\
Tinc Headless Remote Toolkit (tinc-pty)
=======================================

Zero-GUI remote collaboration binaries for SSH hosts used with Tinc.

Contents:
- tinc-pty : Standalone PTY daemon (`tinc-pty --daemon`) for persistent sessions.

Install:
  mkdir -p ~/.local/bin
  install -m 755 tinc-pty ~/.local/bin/

Ensure ~/.local/bin is in your remote $PATH. When you connect from Tinc over
SSH (ControlMaster), Tinc automatically detects `tinc-pty` and installed CLI
Agents on this host.
"
    }
}

fn build_web_frontend(root: &Path) -> Result<(), String> {
    let web_dir = root.join("crates/tinc-web/web");
    if !web_dir.join("package.json").is_file() {
        return Err(format!("未找到前端工程：{}", web_dir.display()));
    }
    if !web_dir.join("node_modules/.bin/vite").exists() {
        let status = Command::new("npm")
            .current_dir(&web_dir)
            .arg("ci")
            .status()
            .map_err(|e| format!("执行 npm ci 失败（请确认已安装 Node.js/npm）：{e}"))?;
        if !status.success() {
            return Err("npm ci 安装前端依赖失败".to_owned());
        }
    }
    for script in ["typecheck", "build"] {
        let status = Command::new("npm")
            .current_dir(&web_dir)
            .args(["run", script])
            .status()
            .map_err(|e| format!("执行 npm run {script} 失败：{e}"))?;
        if !status.success() {
            return Err(format!("前端 npm run {script} 失败"));
        }
    }
    Ok(())
}

/// 返回指定 profile 与目标三元组的二进制输出目录。
pub(crate) fn target_bin_dir(root: &Path, target: Option<&str>, profile_dir: &str) -> PathBuf {
    match target {
        Some(triple) => root.join("target").join(triple).join(profile_dir),
        None => root.join("target").join(profile_dir),
    }
}

/// 执行 `cargo xtask remote-pack`。
pub(crate) fn pack(root: &Path, opts: RemotePackOptions) -> Result<(), String> {
    if !opts.no_build {
        let mut cmd = Command::new("cargo");
        cmd.current_dir(root)
            .args(["build", "--release", "-p", "tinc-pty"]);
        if let Some(triple) = opts.target.as_deref() {
            cmd.args(["--target", triple]);
        }
        let status = cmd
            .status()
            .map_err(|e| format!("无法执行 cargo build: {e}"))?;
        if !status.success() {
            return Err("构建 tinc-pty 失败".to_owned());
        }

        if opts.with_web {
            if !opts.skip_web_assets {
                build_web_frontend(root)?;
            }
            let mut web_cmd = Command::new("cargo");
            web_cmd
                .current_dir(root)
                .env("TINC_WEB_REQUIRE_DIST", "1")
                .args(["build", "--profile", "gateway", "-p", "tinc-web"]);
            if let Some(triple) = opts.target.as_deref() {
                web_cmd.args(["--target", triple]);
            }
            let status = web_cmd
                .status()
                .map_err(|e| format!("无法执行 cargo build --profile gateway: {e}"))?;
            if !status.success() {
                return Err("构建 tinc-web 失败".to_owned());
            }
        }
    }

    let pty_dir = target_bin_dir(root, opts.target.as_deref(), "release");
    let tinc_pty = pty_dir.join("tinc-pty");
    if !tinc_pty.is_file() {
        return Err(format!("未找到构建产物: {}", tinc_pty.display()));
    }

    let tinc_web = if opts.with_web {
        let web_dir = target_bin_dir(root, opts.target.as_deref(), "gateway");
        let bin = web_dir.join("tinc-web");
        if !bin.is_file() {
            return Err(format!("未找到 tinc-web 网关产物: {}", bin.display()));
        }
        Some(bin)
    } else {
        None
    };

    let out_path = opts.output.unwrap_or_else(|| {
        root.join("dist")
            .join(default_archive_name(opts.target.as_deref()))
    });
    if let Some(parent) = out_path.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("创建输出目录 {} 失败: {e}", parent.display()))?;
    }

    let stage_root = std::env::temp_dir().join(format!("tinc-remote-pack-{}", std::process::id()));
    let _ = fs::remove_dir_all(&stage_root);
    let stage_dir = stage_root.join("tinc-remote");
    fs::create_dir_all(&stage_dir).map_err(|e| format!("创建临时打包目录失败: {e}"))?;

    fs::copy(&tinc_pty, stage_dir.join("tinc-pty"))
        .map_err(|e| format!("复制 tinc-pty 失败: {e}"))?;
    if let Some(web_bin) = &tinc_web {
        fs::copy(web_bin, stage_dir.join("tinc-web"))
            .map_err(|e| format!("复制 tinc-web 失败: {e}"))?;
    }
    fs::write(
        stage_dir.join("README-remote.txt"),
        readme_text(opts.with_web),
    )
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
            "--with-web".into(),
            "--skip-web-assets".into(),
            "-o".into(),
            "dist/custom.tar.gz".into(),
        ];
        let opts = parse_options(&args).expect("parse ok");
        assert_eq!(opts.target.as_deref(), Some("x86_64-unknown-linux-gnu"));
        assert!(opts.no_build);
        assert!(opts.with_web);
        assert!(opts.skip_web_assets);
        assert_eq!(opts.output, Some(PathBuf::from("dist/custom.tar.gz")));

        assert!(parse_options(&["--target".into()]).is_err());
        assert!(parse_options(&["--output".into()]).is_err());
        assert!(parse_options(&["--unknown".into()]).is_err());
    }

    #[test]
    fn default_archive_name_and_target_dir_format_correctly() {
        assert_eq!(
            default_archive_name(Some("x86_64-unknown-linux-gnu")),
            "tinc-remote-linux-x86_64.tar.gz"
        );
        assert_eq!(
            default_archive_name(Some("aarch64-unknown-linux-musl")),
            "tinc-remote-linux-aarch64.tar.gz"
        );
        assert_eq!(
            target_bin_dir(Path::new("/repo"), Some("x86_64-unknown-linux-musl"), "gateway"),
            PathBuf::from("/repo/target/x86_64-unknown-linux-musl/gateway")
        );
        assert!(readme_text(true).contains("tinc-web"));
        assert!(!readme_text(false).contains("tinc-web"));
    }
}
