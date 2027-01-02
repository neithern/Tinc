//! Tinc 独立仓开发与打包自动化（`cargo xtask <tinc-app | tinc-dmg | linux-install | linux-uninstall | remote-pack | agent-icons | winc-check | winc-diff | winc-mark | perf-check | e2e | check-links>`）。

use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

mod agent_icons;
mod dmg;
mod e2e;
mod linux;
mod perf_check;
mod remote_pack;
mod tinc_dmg;
mod winc_upstream;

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
        Some("linux-install") => linux_install_options(&args[1..]).and_then(linux::install),
        Some("linux-uninstall") => linux_uninstall_options(&args[1..]).and_then(linux::uninstall),
        Some("remote-pack") => remote_pack::parse_options(&args[1..])
            .and_then(|opts| remote_pack::pack(&root(), opts)),
        Some("agent-icons") => agent_icons::generate(&root()),
        Some("winc-check") => winc_upstream::parse_check_options(&args[1..])
            .and_then(|opts| winc_upstream::check(&root(), opts)),
        Some("winc-diff") => winc_upstream::parse_diff_options(&args[1..])
            .and_then(|opts| winc_upstream::diff(&root(), opts)),
        Some("winc-mark") => winc_upstream::parse_mark_options(&args[1..])
            .and_then(|sha| winc_upstream::mark(&root(), sha)),
        Some("perf-check") => perf_check::parse_options(&args[1..])
            .and_then(|opts| perf_check::run(&root(), opts)),
        Some("e2e") => e2e::parse_options(&args[1..])
            .and_then(|opts| e2e::run(&root(), opts)),
        Some("check-links") => check_links(),
        _ => Err("用法: cargo xtask <tinc-app [--target <triple>] [--no-build] | tinc-dmg [--app <Tinc.app>] [--output <path>] | linux-install [--prefix <dir> | --system] [--target <triple>] [--no-build] | linux-uninstall [--prefix <dir> | --system] | remote-pack [--target <triple>] [--with-web] [--skip-web-assets] [--no-build] [--output <path>] | agent-icons | winc-check [--markdown] [--no-fetch] | winc-diff [--no-fetch] <sha...> | winc-mark [sha] | perf-check [--from-log <path> | --live] [--tinc <bin>] [--socket <sock>] [--log <path>] [--scenarios <list>] [--max-draw-p95 <ms>] [--max-redraw-p95 <ms>] [--max-slow <n>] [--max-skip <n>] [--min-partial-ratio <f>] [--markdown] | e2e [--tinc <bin>] [--socket <sock>] [--mcp-only] [--case <name>] | check-links>".into()),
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

fn linux_install_options(args: &[String]) -> Result<linux::InstallOptions<'_>, String> {
    let mut opts = linux::InstallOptions::default();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--prefix" => {
                let value = args.get(i + 1).ok_or("--prefix 缺少安装目录")?;
                opts.prefix = Some(Path::new(value.as_str()));
                i += 2;
            }
            "--system" => {
                opts.prefix = Some(Path::new("/usr"));
                i += 1;
            }
            "--target" => {
                let value = args.get(i + 1).ok_or("--target 缺少目标三元组")?;
                opts.target = Some(value.as_str());
                i += 2;
            }
            "--no-build" | "--prebuilt" => {
                opts.prebuilt = true;
                i += 1;
            }
            other => return Err(format!("未知参数: {other}")),
        }
    }
    Ok(opts)
}

fn linux_uninstall_options(args: &[String]) -> Result<Option<&Path>, String> {
    let mut prefix = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--prefix" => {
                let value = args.get(i + 1).ok_or("--prefix 缺少安装目录")?;
                prefix = Some(Path::new(value.as_str()));
                i += 2;
            }
            "--system" => {
                prefix = Some(Path::new("/usr"));
                i += 1;
            }
            other => return Err(format!("未知参数: {other}")),
        }
    }
    Ok(prefix)
}

/// 仓库根目录（`xtask` 所在目录的上一级）。
pub(crate) fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("xtask 位于仓库根目录下")
        .to_path_buf()
}

/// 构建 release 版的轻量 CLI `tinc`、独立 GUI `tinc-gui` 与零 GUI 辅助进程 `tinc-pty`。
pub(crate) fn build_tinc_release(targets: &[&str]) -> Result<(), String> {
    let status = Command::new(env!("CARGO"))
        .args(["build", "--release", "-p", "tinc-cli", "-p", "tinc-gui", "-p", "tinc-pty"])
        .args(targets.iter().flat_map(|t| ["--target", t]))
        .current_dir(root())
        .status()
        .map_err(|e| e.to_string())?;
    if !status.success() {
        return Err("Tinc release 构建失败".into());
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

/// 校验仓库已彻底脱离 `vendor/winc` 子模块依赖：
/// 1. `crates/`、`xtask/` 下不得残留符号链接；
/// 2. `Cargo.toml`、`crates/`、`xtask/` 中不得残留 `vendor/winc` 源码或路径引用；
/// 3. `upstream/winc.toml` 中 `[mappings]` 登记的每个本地映射路径均须真实存在。
fn check_links() -> Result<(), String> {
    let root_dir = root();
    let mut symlinks = Vec::new();
    let mut vendor_refs = Vec::new();
    let mut dirs = vec![
        root_dir.join("crates"),
        root_dir.join("xtask"),
    ];
    let root_cargo = root_dir.join("Cargo.toml");
    scan_vendor_ref(&root_dir, &root_cargo, &mut vendor_refs)?;

    while let Some(dir) = dirs.pop() {
        let entries = std::fs::read_dir(&dir)
            .map_err(|e| format!("读取 {} 失败：{e}", dir.display()))?;
        for entry in entries {
            let path = entry.map_err(|e| e.to_string())?.path();
            let meta = std::fs::symlink_metadata(&path).map_err(|e| e.to_string())?;
            if meta.file_type().is_symlink() {
                symlinks.push(path);
            } else if meta.is_dir() {
                if matches!(
                    path.file_name().and_then(|n| n.to_str()),
                    Some("node_modules" | "dist")
                ) {
                    continue;
                }
                dirs.push(path);
            } else if is_checkable_source(&path) {
                scan_vendor_ref(&root_dir, &path, &mut vendor_refs)?;
            }
        }
    }

    let manifest = winc_upstream::load_manifest(&root_dir)?;
    let mut missing_mappings = Vec::new();
    for (up, local) in &manifest.mappings {
        if !root_dir.join(local).exists() {
            missing_mappings.push((up.clone(), local.clone()));
        }
    }

    if !symlinks.is_empty() || !vendor_refs.is_empty() || !missing_mappings.is_empty() {
        let rel = |path: &Path| {
            path.strip_prefix(&root_dir)
                .unwrap_or(path)
                .display()
                .to_string()
        };
        let mut msg = String::new();
        if !symlinks.is_empty() {
            symlinks.sort();
            msg.push_str(&format!("发现 {} 个残留符号链接：", symlinks.len()));
            for path in &symlinks {
                msg.push_str(&format!("\n  {}", rel(path)));
            }
        }
        if !vendor_refs.is_empty() {
            if !msg.is_empty() {
                msg.push('\n');
            }
            vendor_refs.sort();
            msg.push_str(&format!(
                "发现 {} 处残留 vendor/winc 引用：",
                vendor_refs.len()
            ));
            for item in &vendor_refs {
                msg.push_str(&format!("\n  {item}"));
            }
        }
        if !missing_mappings.is_empty() {
            if !msg.is_empty() {
                msg.push('\n');
            }
            msg.push_str(&format!(
                "发现 {} 条失效的 upstream/winc.toml 本地映射：",
                missing_mappings.len()
            ));
            for (up, local) in &missing_mappings {
                msg.push_str(&format!("\n  {up} -> {local}"));
            }
        }
        return Err(msg);
    }

    println!(
        "独立仓校验通过：0 符号链接，0 处 vendor/winc 引用，{} 条上游映射全部有效",
        manifest.mappings.len()
    );
    Ok(())
}

fn is_checkable_source(path: &Path) -> bool {
    matches!(
        path.extension().and_then(|e| e.to_str()),
        Some("rs" | "toml")
    )
}

fn scan_vendor_ref(root_dir: &Path, path: &Path, out: &mut Vec<String>) -> Result<(), String> {
    // 跳过自身校验逻辑里的关键字字面量。
    if path.ends_with("xtask/src/main.rs") {
        return Ok(());
    }
    let Ok(text) = std::fs::read_to_string(path) else {
        return Ok(());
    };
    let rel = path
        .strip_prefix(root_dir)
        .unwrap_or(path)
        .display()
        .to_string();
    for (idx, line) in text.lines().enumerate() {
        if line.contains("vendor/winc") {
            out.push(format!("{rel}:{}: {}", idx + 1, line.trim()));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repository_has_no_symlinks_or_vendor_winc_refs() {
        check_links().unwrap();
    }
}
