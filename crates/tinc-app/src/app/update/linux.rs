//! Linux 应用内更新实现：按当前安装来源自动分流（RPM / DEB / 用户目录自安装 / 只读回退），
//! 与 `update.rs` 共享 GitHub Releases 检查、进度条、SHA256 校验和重启状态机。

#![cfg_attr(not(target_os = "linux"), allow(dead_code))]

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use std::sync::atomic::{AtomicU64, Ordering};

use crate::i18n::{tr, tr_fmt};

const BINARIES: &[&str] = &["tinc", "tinc-gui", "tinc-pty", "acp-tty"];
static STAGE_TEMP_SEQ: AtomicU64 = AtomicU64::new(1);

/// Linux 当前运行实例的安装方式。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum LinuxInstallMode {
    /// 系统 RPM 包托管（`/usr/bin/tinc-gui` 由已安装 RPM 拥有，通过 `rpm -qf /usr/bin/tinc-gui` 判定，避免与 VPN 软件 `tinc` 混淆）。
    Rpm { exe_path: PathBuf },
    /// 系统 DEB 包托管（`/usr/bin/tinc-gui` 由已安装 DEB 拥有，通过 `dpkg -S /usr/bin/tinc-gui` 判定，避免与 VPN 软件 `tinc` 混淆）。
    Deb { exe_path: PathBuf },
    /// 用户可写目录自安装（`.tar.gz` 或 `cargo xtask linux-install`）。
    UserDir { exe_path: PathBuf, bin_dir: PathBuf },
    /// 开发构建或只读未知目录：下载校验后打开所在目录供手动安装。
    Fallback { prefer_ext: &'static str },
}

impl LinuxInstallMode {
    /// 当前模式对应的 Release 产物扩展名。
    pub(super) fn asset_ext(&self) -> &'static str {
        match self {
            Self::Rpm { .. } => "rpm",
            Self::Deb { .. } => "deb",
            Self::UserDir { .. } => "tar.gz",
            Self::Fallback { prefer_ext } => prefer_ext,
        }
    }
}

/// Linux 更新包安装结果。
pub(super) enum LinuxInstallOutcome {
    /// 已原子替换或通过包管理器升级完成，可重启生效。
    InstalledAndReady { exe_path: PathBuf },
    /// 无法自动安装（如开发构建或无 `pkexec`），已打开下载包所在目录。
    OpenedPackage { pkg_path: PathBuf },
    /// 用户取消了系统授权对话框（`pkexec` 退出码 126/127）。
    Canceled,
    /// 安装失败。
    Failed(String),
}

/// 根据版本号、CPU 架构与扩展名生成与 `release-tinc-linux.yml` 一致的 Linux 产物文件名。
pub(super) fn linux_asset_name(version: &str, arch: &str, ext: &str) -> Option<String> {
    let suffix = match arch {
        "x86_64" => "x86_64",
        "aarch64" => "aarch64",
        _ => return None,
    };
    let clean = super::normalized_release_version(version)?;
    Some(format!("Tinc-{clean}-linux-{suffix}.{ext}"))
}

/// 规范化当前可执行文件路径：剥离 Linux `/proc/self/exe` 在二进制被原地替换后附加的
/// `" (deleted)"` 后缀，再尝试 `canonicalize`，避免安装模式误判或重启执行到不存在的路径。
pub(super) fn normalize_running_exe(exe: PathBuf) -> PathBuf {
    let cleaned = if !exe.exists()
        && let Some(raw) = exe.to_str()
        && let Some(stripped) = raw.strip_suffix(" (deleted)")
    {
        PathBuf::from(stripped)
    } else {
        exe
    };
    fs::canonicalize(&cleaned).unwrap_or(cleaned)
}

/// 探测当前运行的 Linux `tinc-gui` 安装方式。
#[cfg(target_os = "linux")]
pub(super) fn detect_install_mode() -> LinuxInstallMode {
    let Ok(exe) = std::env::current_exe() else {
        return LinuxInstallMode::Fallback {
            prefer_ext: detect_distro_pkg_ext(),
        };
    };
    let exe = normalize_running_exe(exe);
    if is_dev_build_path(&exe) {
        return LinuxInstallMode::Fallback {
            prefer_ext: detect_distro_pkg_ext(),
        };
    }
    if exe == Path::new("/usr/bin/tinc-gui") {
        if command_succeeds("rpm", &["-qf", "/usr/bin/tinc-gui"]) {
            return LinuxInstallMode::Rpm { exe_path: exe };
        }
        if command_succeeds("dpkg", &["-S", "/usr/bin/tinc-gui"]) {
            return LinuxInstallMode::Deb { exe_path: exe };
        }
    }
    if let Some(bin_dir) = exe.parent().map(Path::to_path_buf)
        && is_dir_writable(&bin_dir)
    {
        return LinuxInstallMode::UserDir {
            exe_path: exe,
            bin_dir,
        };
    }
    LinuxInstallMode::Fallback {
        prefer_ext: detect_distro_pkg_ext(),
    }
}

/// 判断可执行文件路径是否位于 Cargo 开发构建目录（`target/debug` 或 `target/release`）。
pub(super) fn is_dev_build_path(exe: &Path) -> bool {
    let mut prev: Option<&std::ffi::OsStr> = None;
    for comp in exe.components() {
        let cur = comp.as_os_str();
        if prev == Some(std::ffi::OsStr::new("target"))
            && (cur == std::ffi::OsStr::new("debug") || cur == std::ffi::OsStr::new("release"))
        {
            return true;
        }
        prev = Some(cur);
    }
    false
}

#[cfg(target_os = "linux")]
fn detect_distro_pkg_ext() -> &'static str {
    if command_exists("rpm") {
        "rpm"
    } else if command_exists("dpkg") {
        "deb"
    } else {
        "tar.gz"
    }
}

#[cfg(target_os = "linux")]
fn command_exists(program: &str) -> bool {
    Command::new("sh")
        .args(["-c", "command -v \"$1\" >/dev/null 2>&1", "_", program])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

#[cfg(target_os = "linux")]
fn command_succeeds(program: &str, args: &[&str]) -> bool {
    Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

fn is_dir_writable(dir: &Path) -> bool {
    let probe = dir.join(format!(".tinc-update-probe.{}", std::process::id()));
    match fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&probe)
    {
        Ok(_) => {
            let _ = fs::remove_file(&probe);
            true
        }
        Err(_) => false,
    }
}

/// 安装已通过 SHA256 校验的 Linux 更新包。
#[cfg(target_os = "linux")]
pub(super) fn install_verified_package(
    mode: &LinuxInstallMode,
    pkg_path: &Path,
    work_dir: &Path,
) -> LinuxInstallOutcome {
    match mode {
        LinuxInstallMode::Rpm { exe_path } => install_system_package(
            pkg_path,
            exe_path,
            &[("dnf", &["upgrade", "-y"]), ("rpm", &["-Uvh", "--replacepkgs"])],
        ),
        LinuxInstallMode::Deb { exe_path } => install_system_package(
            pkg_path,
            exe_path,
            &[
                // `pkg_path` 位于用户 `0700` 私有临时目录，`_apt` 沙盒用户无法读取，需显式以 root 读取本地 `.deb`。
                ("apt-get", &["-o", "APT::Sandbox::User=root", "install", "-y"]),
                ("dpkg", &["-i"]),
            ],
        ),
        LinuxInstallMode::UserDir { exe_path, bin_dir } => {
            match install_from_tarball(pkg_path, bin_dir, work_dir) {
                Ok(()) => {
                    let _ = fs::remove_file(pkg_path);
                    LinuxInstallOutcome::InstalledAndReady {
                        exe_path: exe_path.clone(),
                    }
                }
                Err(err) => LinuxInstallOutcome::Failed(err),
            }
        }
        LinuxInstallMode::Fallback { .. } => {
            open_downloaded_package(pkg_path);
            LinuxInstallOutcome::OpenedPackage {
                pkg_path: pkg_path.to_path_buf(),
            }
        }
    }
}

#[cfg(target_os = "linux")]
fn install_system_package(
    pkg_path: &Path,
    exe_path: &Path,
    candidates: &[(&str, &[&str])],
) -> LinuxInstallOutcome {
    if !command_exists("pkexec") {
        open_downloaded_package(pkg_path);
        return LinuxInstallOutcome::OpenedPackage {
            pkg_path: pkg_path.to_path_buf(),
        };
    }
    let Some((mgr, mgr_args)) = candidates.iter().find(|(mgr, _)| command_exists(mgr)) else {
        open_downloaded_package(pkg_path);
        return LinuxInstallOutcome::OpenedPackage {
            pkg_path: pkg_path.to_path_buf(),
        };
    };
    let output = match Command::new("pkexec")
        .arg(mgr)
        .args(*mgr_args)
        .arg(pkg_path)
        .stdin(Stdio::null())
        .output()
    {
        Ok(out) => out,
        Err(err) => {
            return LinuxInstallOutcome::Failed(crate::i18n::tr_fmt!(
                "调用系统授权安装失败：{err}",
                "Failed to invoke system installer: {err}"
            ));
        }
    };
    if output.status.success() {
        let _ = fs::remove_file(pkg_path);
        return LinuxInstallOutcome::InstalledAndReady {
            exe_path: exe_path.to_path_buf(),
        };
    }
    // Polkit `pkexec` 退出码 126（用户取消）或 127（授权失败/未认证）视为取消而非错误。
    if matches!(output.status.code(), Some(126 | 127)) {
        let _ = fs::remove_file(pkg_path);
        return LinuxInstallOutcome::Canceled;
    }
    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
    let detail = if stderr.is_empty() {
        format!("exit status {}", output.status)
    } else {
        stderr
    };
    LinuxInstallOutcome::Failed(crate::i18n::tr_fmt!(
        "安装更新包失败：{detail}",
        "Package installation failed: {detail}"
    ))
}

#[cfg(target_os = "linux")]
fn open_downloaded_package(pkg_path: &Path) {
    let target = pkg_path.parent().unwrap_or(pkg_path);
    let _ = Command::new("xdg-open")
        .arg(target)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
}

/// 解压 `.tar.gz` 并以「同目录临时文件 + 原子 `rename`」替换 `bin_dir` 中的二进制文件。
pub(super) fn install_from_tarball(
    tarball: &Path,
    bin_dir: &Path,
    work_dir: &Path,
) -> Result<(), String> {
    let extract_dir = work_dir.join(format!("extract-{}", std::process::id()));
    let _ = fs::remove_dir_all(&extract_dir);
    fs::create_dir_all(&extract_dir)
        .map_err(|e| tr_fmt!("创建解压目录失败：{e}", "Failed to create extract directory: {e}"))?;

    let result = (|| -> Result<(), String> {
        let status = Command::new("tar")
            .args(["-xzf"])
            .arg(tarball)
            .arg("-C")
            .arg(&extract_dir)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .output()
            .map_err(|e| tr_fmt!("解压更新包失败：{e}", "Failed to extract update archive: {e}"))?;
        if !status.status.success() {
            let err = String::from_utf8_lossy(&status.stderr).trim().to_owned();
            return Err(tr_fmt!(
                "解压更新包失败：{err}",
                "Failed to extract update archive: {err}"
            ));
        }

        let stage_dir = find_extracted_stage_dir(&extract_dir).ok_or_else(|| {
            tr("更新包目录结构异常，已取消安装", "Unexpected archive layout; installation cancelled")
                .to_owned()
        })?;
        install_from_stage_dir(&stage_dir, bin_dir)
    })();

    let _ = fs::remove_dir_all(&extract_dir);
    result
}

/// 在解压目录中定位包含 `bin/tinc` 的顶层目录。
fn find_extracted_stage_dir(extract_dir: &Path) -> Option<PathBuf> {
    if extract_dir.join("bin/tinc").is_file() {
        return Some(extract_dir.to_path_buf());
    }
    for entry in fs::read_dir(extract_dir).ok()?.flatten() {
        let path = entry.path();
        if path.is_dir() && path.join("bin/tinc").is_file() {
            return Some(path);
        }
    }
    None
}

/// 将解压后的 `bin/{tinc,tinc-gui,tinc-pty,acp-tty}` 两阶段原子替换到 `bin_dir`（拒绝符号链接逃逸，
/// 先全部暂存并设权，再统一 `rename`，避免磁盘满时出现 `tinc` 与 `tinc-pty` 版本不一致）。
pub(super) fn install_from_stage_dir(stage_dir: &Path, bin_dir: &Path) -> Result<(), String> {
    let src_bin_dir = stage_dir.join("bin");
    for name in BINARIES {
        let src = src_bin_dir.join(name);
        let meta = fs::symlink_metadata(&src).map_err(|_| {
            tr_fmt!(
                "更新包缺少必要文件 bin/{name}",
                "Update archive is missing required file bin/{name}"
            )
        })?;
        if !meta.file_type().is_file() {
            return Err(tr_fmt!(
                "更新包中的 bin/{name} 不是普通文件，已拒绝安装",
                "Refused to install: bin/{name} in update archive is not a regular file"
            ));
        }
    }
    let mut staged: Vec<(PathBuf, PathBuf)> = Vec::with_capacity(BINARIES.len());
    for name in BINARIES {
        let src = src_bin_dir.join(name);
        let dst = bin_dir.join(name);
        match stage_temp_file(&src, &dst, 0o755) {
            Ok(tmp) => staged.push((tmp, dst)),
            Err(err) => {
                for (tmp, _) in staged {
                    let _ = fs::remove_file(&tmp);
                }
                return Err(err);
            }
        }
    }
    for (idx, (tmp, dst)) in staged.iter().enumerate() {
        if let Err(err) = fs::rename(tmp, dst) {
            for (rem_tmp, _) in &staged[idx..] {
                let _ = fs::remove_file(rem_tmp);
            }
            return Err(tr_fmt!(
                "替换 {} 失败：{err}",
                "Failed to replace {}: {err}";
                dst.display()
            ));
        }
    }

    // 若用户目录已有图标（例如由 `install.sh` 或 `cargo xtask linux-install` 安装），顺手同步更新。
    let src_icon = stage_dir.join("share/tinc.svg");
    if fs::symlink_metadata(&src_icon).is_ok_and(|m| m.file_type().is_file())
        && let Some(data_home) = xdg_data_home()
    {
        let dst_icon = data_home.join("icons/hicolor/scalable/apps/tinc.svg");
        if dst_icon.is_file()
            && let Ok(tmp) = stage_temp_file(&src_icon, &dst_icon, 0o644)
            && fs::rename(&tmp, &dst_icon).is_err()
        {
            let _ = fs::remove_file(&tmp);
        }
    }
    Ok(())
}

fn xdg_data_home() -> Option<PathBuf> {
    std::env::var_os("XDG_DATA_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| crate::paths::cached_home().map(|h| PathBuf::from(h).join(".local/share")))
}

fn stage_temp_file(src: &Path, dst: &Path, mode: u32) -> Result<PathBuf, String> {
    let name = dst
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "tinc".to_owned());
    let seq = STAGE_TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = dst.with_file_name(format!(".{name}.new.{}.{seq}", std::process::id()));
    let res = (|| -> io::Result<()> {
        let mut src_file = fs::File::open(src)?;
        let mut opts = fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(mode);
        }
        let mut dst_file = opts.open(&tmp)?;
        io::copy(&mut src_file, &mut dst_file)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            dst_file.set_permissions(fs::Permissions::from_mode(mode))?;
        }
        #[cfg(not(unix))]
        let _ = mode;
        Ok(())
    })();
    if let Err(err) = res {
        let _ = fs::remove_file(&tmp);
        return Err(tr_fmt!(
            "暂存 {} 失败：{err}",
            "Failed to stage {}: {err}";
            dst.display()
        ));
    }
    Ok(tmp)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static SEQ: AtomicU64 = AtomicU64::new(1);

    #[test]
    fn linux_asset_name_matches_ci_naming() {
        assert_eq!(
            linux_asset_name("0.4.41", "x86_64", "rpm").as_deref(),
            Some("Tinc-0.4.41-linux-x86_64.rpm")
        );
        assert_eq!(
            linux_asset_name("v0.4.41", "aarch64", "deb").as_deref(),
            Some("Tinc-0.4.41-linux-aarch64.deb")
        );
        assert_eq!(
            linux_asset_name("0.4.41", "aarch64", "tar.gz").as_deref(),
            Some("Tinc-0.4.41-linux-aarch64.tar.gz")
        );
        assert_eq!(linux_asset_name("0.4.41", "riscv64", "tar.gz"), None);
    }

    #[test]
    fn is_dev_build_path_detects_cargo_target_dirs() {
        assert!(is_dev_build_path(Path::new("/home/user/tinc/target/debug/tinc-gui")));
        assert!(is_dev_build_path(Path::new("/home/user/tinc/target/release/tinc-gui")));
        assert!(!is_dev_build_path(Path::new("/home/user/.local/bin/tinc")));
        assert!(!is_dev_build_path(Path::new("/usr/bin/tinc")));
    }

    #[test]
    fn normalize_running_exe_strips_deleted_suffix() {
        let deleted = PathBuf::from("/nonexistent-tinc-dir/bin/tinc (deleted)");
        assert_eq!(
            normalize_running_exe(deleted),
            PathBuf::from("/nonexistent-tinc-dir/bin/tinc")
        );
    }

    #[test]
    fn install_from_stage_dir_replaces_binaries_atomically() {
        let base = std::env::temp_dir().join(format!(
            "tinc-update-linux-test-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let stage = base.join("stage");
        let dst = base.join("bin");
        fs::create_dir_all(stage.join("bin")).unwrap();
        fs::create_dir_all(&dst).unwrap();
        for name in BINARIES {
            fs::write(dst.join(name), "old").unwrap();
            fs::write(stage.join("bin").join(name), format!("new-{name}")).unwrap();
        }

        install_from_stage_dir(&stage, &dst).unwrap();
        for name in BINARIES {
            assert_eq!(fs::read_to_string(dst.join(name)).unwrap(), format!("new-{name}"));
        }

        let _ = fs::remove_dir_all(&base);
    }
}
