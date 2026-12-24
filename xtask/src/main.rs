//! Tinc 独立仓开发与打包自动化（`cargo xtask <tinc-app | tinc-dmg | linux-install | linux-uninstall | remote-pack | agent-icons | check-links>`）。

use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

mod agent_icons;
mod dmg;
mod linux;
mod remote_pack;
mod tinc_dmg;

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
        Some("check-links") => check_links(),
        _ => Err("用法: cargo xtask <tinc-app [--target <triple>] [--no-build] | tinc-dmg [--app <Tinc.app>] [--output <path>] | linux-install [--prefix <dir> | --system] [--target <triple>] [--no-build] | linux-uninstall [--prefix <dir> | --system] | remote-pack [--target <triple>] [--no-build] [--output <path>] | agent-icons | check-links>".into()),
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

/// 符号链接相对 `vendor/winc` 的校验结果。
#[derive(Debug, PartialEq, Eq)]
enum SymlinkScope {
    /// 目标存在且规范化后位于 `vendor/winc` 内。
    Valid,
    /// 目标不存在（悬空链接）。
    Dangling,
    /// 目标存在但逃逸出 `vendor/winc`。
    OutsideVendor(PathBuf),
}

/// 校验单个符号链接：必须存在，且规范化后的真实目标位于 `vendor/winc` 内。
fn classify_symlink(vendor_root: &Path, link: &Path) -> SymlinkScope {
    match std::fs::canonicalize(link) {
        Err(_) => SymlinkScope::Dangling,
        Ok(target) if target.starts_with(vendor_root) => SymlinkScope::Valid,
        Ok(target) => SymlinkScope::OutsideVendor(target),
    }
}

/// 校验 Tinc 自有源码与 shim 下指向 `vendor/winc` 的全部符号链接：
/// 目标必须存在，且经规范化的真实路径不得逃逸出 `vendor/winc`。
///
/// 仅检查 `vendor/winc` 目录存在会漏掉上游删除目录后遗留的悬空链接；仅检查目标存在
/// 会漏掉被改指到仓库外任意路径的符号链接。这里递归遍历每一个链接并做双重校验。
/// 覆盖 `crates/tinc-app/src`、`shims` 与 `xtask/src`；当前所有 tracked 链接均指向
/// `vendor/winc`，因此没有额外例外。
fn check_links() -> Result<(), String> {
    let root_dir = root();
    let winc = root_dir.join("vendor/winc/crates/winc-app/src");
    if !winc.is_dir() {
        return Err(format!(
            "缺少上游子仓目录 {}，请先执行 `git submodule update --init --recursive`",
            winc.display()
        ));
    }
    let vendor_root = std::fs::canonicalize(root_dir.join("vendor/winc"))
        .map_err(|e| format!("无法解析 vendor/winc 路径：{e}"))?;
    // 扫描所有 Tinc 自有的符号链接目录：主应用源码 + 两个用于依赖收口的 shim。
    let mut dirs = vec![
        root_dir.join("crates/tinc-app/src"),
        root_dir.join("shims"),
        root_dir.join("xtask/src"),
    ];
    let mut checked = 0usize;
    let mut dangling = Vec::new();
    let mut outside = Vec::new();
    while let Some(dir) = dirs.pop() {
        let entries = std::fs::read_dir(&dir)
            .map_err(|e| format!("读取 {} 失败：{e}", dir.display()))?;
        for entry in entries {
            let path = entry.map_err(|e| e.to_string())?.path();
            let meta = std::fs::symlink_metadata(&path).map_err(|e| e.to_string())?;
            if meta.file_type().is_symlink() {
                checked += 1;
                match classify_symlink(&vendor_root, &path) {
                    SymlinkScope::Valid => {}
                    SymlinkScope::Dangling => dangling.push(path),
                    SymlinkScope::OutsideVendor(target) => outside.push((path, target)),
                }
            } else if meta.is_dir() {
                dirs.push(path);
            }
        }
    }
    if !dangling.is_empty() || !outside.is_empty() {
        let rel = |path: &Path| {
            path.strip_prefix(&root_dir)
                .unwrap_or(path)
                .display()
                .to_string()
        };
        dangling.sort();
        outside.sort_by(|a, b| a.0.cmp(&b.0));
        let mut msg = String::new();
        if !dangling.is_empty() {
            msg.push_str(&format!("发现 {} 个悬空符号链接：", dangling.len()));
            for path in &dangling {
                msg.push_str(&format!("\n  {}", rel(path)));
            }
        }
        if !outside.is_empty() {
            if !msg.is_empty() {
                msg.push('\n');
            }
            msg.push_str(&format!(
                "发现 {} 个指向 vendor/winc 之外的符号链接：",
                outside.len()
            ));
            for (path, target) in &outside {
                msg.push_str(&format!("\n  {} -> {}", rel(path), target.display()));
            }
        }
        return Err(msg);
    }
    println!(
        "vendor/winc 子仓校验通过：{}（检查 {checked} 个符号链接）",
        winc.display()
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static TEMP_SEQ: AtomicU64 = AtomicU64::new(1);

    #[test]
    fn classify_symlink_accepts_only_targets_inside_vendor_winc() {
        let root = std::env::temp_dir().join(format!(
            "tinc-xtask-symlink-scope-{}-{}",
            std::process::id(),
            TEMP_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let vendor_file = root.join("vendor/winc/crates/winc-app/src/ok.rs");
        let outside_file = root.join("outside/evil.rs");
        let scan = root.join("scan");
        std::fs::create_dir_all(vendor_file.parent().unwrap()).unwrap();
        std::fs::create_dir_all(outside_file.parent().unwrap()).unwrap();
        std::fs::create_dir_all(&scan).unwrap();
        std::fs::write(&vendor_file, "").unwrap();
        std::fs::write(&outside_file, "").unwrap();

        let vendor_root = std::fs::canonicalize(root.join("vendor/winc")).unwrap();

        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;
            let good = scan.join("good.rs");
            let dangling = scan.join("dangling.rs");
            let outside = scan.join("outside.rs");
            symlink("../vendor/winc/crates/winc-app/src/ok.rs", &good).unwrap();
            symlink("../vendor/winc/crates/winc-app/src/missing.rs", &dangling).unwrap();
            symlink("../outside/evil.rs", &outside).unwrap();

            assert_eq!(classify_symlink(&vendor_root, &good), SymlinkScope::Valid);
            assert_eq!(
                classify_symlink(&vendor_root, &dangling),
                SymlinkScope::Dangling
            );
            match classify_symlink(&vendor_root, &outside) {
                SymlinkScope::OutsideVendor(target) => {
                    assert_eq!(target, std::fs::canonicalize(&outside_file).unwrap());
                }
                other => panic!("expected OutsideVendor, got {other:?}"),
            }
        }

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn repository_symlinks_stay_within_vendor_scope() {
        if root().join("vendor/winc").is_dir() {
            check_links().unwrap();
        }
    }
}
