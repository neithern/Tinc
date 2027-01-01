//! Linux release 构建与 FHS 目录结构安装/卸载（与 `.rpm` / `.deb` 安装布局一致）。
//!
//! 安装文件清单（相对 `<prefix>`，默认 `~/.local`，`--system` 时为 `/usr`）：
//! - `<prefix>/bin/tinc`（0755，轻量 CLI）
//! - `<prefix>/bin/tinc-gui`（0755，图形界面）
//! - `<prefix>/bin/tinc-pty`（0755）
//! - `<prefix>/bin/acp-tty`（0755）
//! - `<prefix>/share/applications/tinc.desktop`（0644）
//! - `<prefix>/share/icons/hicolor/scalable/apps/tinc.svg`（0644）

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

const BINARIES: &[&str] = &["tinc", "tinc-gui", "tinc-pty", "acp-tty"];
const DESKTOP_TEMPLATE: &str = "crates/tinc-app/assets/tinc.desktop";
const ICON_ASSET: &str = "crates/tinc-app/assets/icon.svg";

/// `cargo xtask linux-install` 参数。
#[derive(Debug, Default)]
pub(crate) struct InstallOptions<'a> {
    pub prefix: Option<&'a Path>,
    pub target: Option<&'a str>,
    pub prebuilt: bool,
}

/// 构建（可选）并按 FHS 结构安装 Linux release 二进制、`.desktop` 与应用图标。
pub(crate) fn install(opts: InstallOptions<'_>) -> Result<(), String> {
    let root = crate::root();
    let prefix = resolve_prefix(opts.prefix)?;

    if !opts.prebuilt {
        let targets: Vec<&str> = opts.target.into_iter().collect();
        crate::build_tinc_release(&targets)?;
    }

    let release_dir = match opts.target {
        Some(triple) => root.join("target").join(triple).join("release"),
        None => root.join("target/release"),
    };

    install_from_dirs(&root, &release_dir, &prefix)?;
    refresh_desktop_caches(&prefix);

    println!("已安装 Tinc 到 {}", prefix.display());
    println!("  二进制: {}/bin/{{tinc,tinc-gui,tinc-pty,acp-tty}}", prefix.display());
    println!(
        "  桌面入口: {}/share/applications/tinc.desktop",
        prefix.display()
    );
    println!(
        "  应用图标: {}/share/icons/hicolor/scalable/apps/tinc.svg",
        prefix.display()
    );
    Ok(())
}

/// 卸载 `linux-install` 写入的 6 个文件。
pub(crate) fn uninstall(prefix: Option<&Path>) -> Result<(), String> {
    let prefix = resolve_prefix(prefix)?;
    let removed = uninstall_from_prefix(&prefix)?;
    refresh_desktop_caches(&prefix);
    if removed == 0 {
        println!("在 {} 下未找到已安装的 Tinc 文件", prefix.display());
    } else {
        println!("已从 {} 卸载 {removed} 个 Tinc 文件", prefix.display());
    }
    Ok(())
}

/// 解析安装前缀：显式传入优先（相对路径自动转为绝对路径，确保 `.desktop` 的 `Exec=` 有效），
/// 否则默认 `$HOME/.local`。
fn resolve_prefix(explicit: Option<&Path>) -> Result<PathBuf, String> {
    if let Some(path) = explicit {
        if path.is_absolute() {
            return Ok(path.to_path_buf());
        }
        let cwd = std::env::current_dir()
            .map_err(|e| format!("无法获取当前工作目录以解析 --prefix：{e}"))?;
        return Ok(cwd.join(path));
    }
    let home = std::env::var_os("HOME")
        .filter(|v| !v.is_empty())
        .ok_or_else(|| "无法读取 HOME 环境变量，请使用 --prefix <目录> 指定安装路径".to_owned())?;
    Ok(PathBuf::from(home).join(".local"))
}

/// 生成指向 `exec_bin` 的 `.desktop` 文本（保留仓库模板中的全部字段与 `MimeType`）。
fn render_desktop_entry(template: &str, exec_bin: &Path) -> String {
    let bin_str = exec_bin.to_string_lossy();
    let exec_line = if bin_str.contains(' ') {
        format!("Exec=\"{bin_str}\" %U")
    } else {
        format!("Exec={bin_str} %U")
    };
    let mut out = String::with_capacity(template.len() + exec_line.len());
    let mut replaced = false;
    for line in template.lines() {
        if line.starts_with("Exec=") {
            out.push_str(&exec_line);
            replaced = true;
        } else {
            out.push_str(line);
        }
        out.push('\n');
    }
    if !replaced {
        out.push_str(&exec_line);
        out.push('\n');
    }
    out
}

fn install_from_dirs(root: &Path, release_dir: &Path, prefix: &Path) -> Result<(), String> {
    let bin_dir = prefix.join("bin");
    let apps_dir = prefix.join("share/applications");
    let icon_dir = prefix.join("share/icons/hicolor/scalable/apps");

    for dir in [&bin_dir, &apps_dir, &icon_dir] {
        fs::create_dir_all(dir).map_err(|e| format_io_err("创建目录", dir, prefix, &e))?;
    }

    for name in BINARIES {
        let src = release_dir.join(name);
        if !src.is_file() {
            return Err(format!(
                "找不到 release 二进制 {}（若使用了 --no-build，请先执行 release 构建）",
                src.display()
            ));
        }
        let dst = bin_dir.join(name);
        atomic_copy(&src, &dst, 0o755, prefix)?;
    }

    let desktop_src = root.join(DESKTOP_TEMPLATE);
    let template = fs::read_to_string(&desktop_src)
        .map_err(|e| format!("读取 {} 失败：{e}", desktop_src.display()))?;
    let rendered = render_desktop_entry(&template, &bin_dir.join("tinc-gui"));
    atomic_write(&apps_dir.join("tinc.desktop"), rendered.as_bytes(), 0o644, prefix)?;

    let icon_src = root.join(ICON_ASSET);
    if !icon_src.is_file() {
        return Err(format!("找不到图标资源 {}", icon_src.display()));
    }
    atomic_copy(&icon_src, &icon_dir.join("tinc.svg"), 0o644, prefix)?;

    Ok(())
}

fn uninstall_from_prefix(prefix: &Path) -> Result<usize, String> {
    let mut paths = Vec::with_capacity(BINARIES.len() + 2);
    for name in BINARIES {
        paths.push(prefix.join("bin").join(name));
    }
    paths.push(prefix.join("share/applications/tinc.desktop"));
    paths.push(prefix.join("share/icons/hicolor/scalable/apps/tinc.svg"));

    let mut removed = 0usize;
    for path in paths {
        match fs::remove_file(&path) {
            Ok(()) => removed += 1,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(format_io_err("删除文件", &path, prefix, &e)),
        }
    }
    Ok(removed)
}

/// 写入同目录临时文件后原子替换目标路径，避免在 Linux 上覆盖正在运行的二进制时报 `ETXTBSY`。
fn atomic_copy(src: &Path, dst: &Path, mode: u32, prefix: &Path) -> Result<(), String> {
    let tmp = temp_sibling(dst);
    let copy_res = (|| -> io::Result<()> {
        fs::copy(src, &tmp)?;
        set_mode(&tmp, mode)?;
        fs::rename(&tmp, dst)
    })();
    if let Err(e) = copy_res {
        let _ = fs::remove_file(&tmp);
        return Err(format_io_err("安装文件", dst, prefix, &e));
    }
    Ok(())
}

fn atomic_write(dst: &Path, bytes: &[u8], mode: u32, prefix: &Path) -> Result<(), String> {
    let tmp = temp_sibling(dst);
    let write_res = (|| -> io::Result<()> {
        fs::write(&tmp, bytes)?;
        set_mode(&tmp, mode)?;
        fs::rename(&tmp, dst)
    })();
    if let Err(e) = write_res {
        let _ = fs::remove_file(&tmp);
        return Err(format_io_err("写入文件", dst, prefix, &e));
    }
    Ok(())
}

fn temp_sibling(dst: &Path) -> PathBuf {
    let name = dst
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "tinc".to_owned());
    dst.with_file_name(format!(".{name}.tmp.{}", std::process::id()))
}

fn set_mode(path: &Path, mode: u32) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(mode))
    }
    #[cfg(not(unix))]
    {
        let _ = (path, mode);
        Ok(())
    }
}

fn format_io_err(action: &str, path: &Path, prefix: &Path, err: &io::Error) -> String {
    if err.kind() == io::ErrorKind::PermissionDenied {
        format!(
            "{action} {} 失败（权限不足）；若是系统目录安装，请先构建后再用 sudo 执行：\n  cargo xtask linux-install --prefix {} --no-build",
            path.display(),
            prefix.display()
        )
    } else {
        format!("{action} {} 失败：{err}", path.display())
    }
}

fn refresh_desktop_caches(prefix: &Path) {
    let apps_dir = prefix.join("share/applications");
    let _ = Command::new("update-desktop-database")
        .arg(&apps_dir)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    let hicolor = prefix.join("share/icons/hicolor");
    let _ = Command::new("gtk-update-icon-cache")
        .args(["-q", "-t", "-f"])
        .arg(&hicolor)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static SEQ: AtomicU64 = AtomicU64::new(1);

    #[test]
    fn render_desktop_entry_rewrites_exec_and_preserves_mime_types() {
        let tpl = "[Desktop Entry]\nName=Tinc\nExec=/usr/bin/tinc-gui %U\nMimeType=inode/directory;\n";
        let rendered = render_desktop_entry(tpl, Path::new("/home/user/.local/bin/tinc-gui"));
        assert!(rendered.contains("Exec=/home/user/.local/bin/tinc-gui %U\n"));
        assert!(rendered.contains("MimeType=inode/directory;\n"));

        let spaced = render_desktop_entry(tpl, Path::new("/opt/my apps/bin/tinc-gui"));
        assert!(spaced.contains("Exec=\"/opt/my apps/bin/tinc-gui\" %U\n"));
    }

    #[test]
    fn install_and_uninstall_roundtrip_matches_fhs_layout() {
        let base = std::env::temp_dir().join(format!(
            "tinc-xtask-linux-test-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let release = base.join("release");
        let prefix = base.join("prefix");
        fs::create_dir_all(&release).unwrap();
        for bin in BINARIES {
            fs::write(release.join(bin), format!("fake-{bin}")).unwrap();
        }

        let root = crate::root();
        install_from_dirs(&root, &release, &prefix).unwrap();

        for bin in BINARIES {
            assert!(prefix.join("bin").join(bin).is_file());
        }
        let desktop = fs::read_to_string(prefix.join("share/applications/tinc.desktop")).unwrap();
        assert!(desktop.contains(&format!("Exec={} %U", prefix.join("bin/tinc-gui").display())));
        assert!(desktop.contains("Icon=tinc"));
        assert!(prefix
            .join("share/icons/hicolor/scalable/apps/tinc.svg")
            .is_file());

        let removed = uninstall_from_prefix(&prefix).unwrap();
        assert_eq!(removed, 6);
        assert_eq!(uninstall_from_prefix(&prefix).unwrap(), 0);

        let _ = fs::remove_dir_all(&base);
    }
}
