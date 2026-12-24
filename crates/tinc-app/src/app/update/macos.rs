//! macOS 应用内升级实现：codesign 身份与 `TeamIdentifier` 信任锚校验、Gatekeeper（`spctl`）
//! 公证校验、DMG 只读挂载、符号链接逃逸检查与 `.app` 原地原子替换。

use std::path::{Path, PathBuf};
use std::process::Command;

pub(super) const TINC_BUNDLE_IDENTIFIER: &str = "com.deeix.tinc";

/// 从 `codesign -d --verbose=4` 输出解析出的签名身份信息。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct CodeSignIdentity {
    pub(super) identifier: Option<String>,
    pub(super) team_identifier: Option<String>,
    pub(super) authorities: Vec<String>,
    pub(super) adhoc: bool,
}

impl CodeSignIdentity {
    pub(super) fn has_developer_id_authority(&self) -> bool {
        self.authorities
            .iter()
            .any(|authority| authority.starts_with("Developer ID Application:"))
    }

    pub(super) fn has_apple_signature_authority(&self) -> bool {
        self.authorities.iter().any(|authority| {
            authority.starts_with("Developer ID Application:")
                || authority.starts_with("Apple Development:")
        })
    }
}

/// 解析 `codesign -d --verbose=4` 的身份输出（字段按行出现，忽略其它行）。
pub(super) fn parse_codesign_identity(output: &str) -> CodeSignIdentity {
    let mut identity = CodeSignIdentity::default();
    for raw in output.lines() {
        let line = raw.trim_end_matches('\r').trim();
        if let Some(value) = line.strip_prefix("Identifier=") {
            let value = value.trim();
            if identity.identifier.is_none() && !value.is_empty() {
                identity.identifier = Some(value.to_owned());
            }
        } else if let Some(value) = line.strip_prefix("TeamIdentifier=") {
            let value = value.trim();
            if identity.team_identifier.is_none()
                && !value.is_empty()
                && !value.eq_ignore_ascii_case("not set")
            {
                identity.team_identifier = Some(value.to_owned());
            }
        } else if let Some(value) = line.strip_prefix("Authority=") {
            let value = value.trim();
            if !value.is_empty() {
                identity.authorities.push(value.to_owned());
            }
        } else if line
            .strip_prefix("Signature=")
            .is_some_and(|value| value.trim() == "adhoc")
            || (line.starts_with("CodeDirectory ")
                && line.to_ascii_lowercase().contains("adhoc"))
        {
            identity.adhoc = true;
        }
    }
    identity
}

pub(super) fn valid_team_identifier(team_identifier: &str) -> bool {
    !team_identifier.is_empty()
        && team_identifier.len() <= 64
        && team_identifier.bytes().all(|b| b.is_ascii_alphanumeric())
}

/// 由当前正在运行的应用签名确定更新应信任的 TeamIdentifier；ad-hoc、缺 Team、
/// 非 `com.deeix.tinc` 标识或非 Apple 开发者签名一律拒绝。
pub(super) fn expected_team_identifier(identity: &CodeSignIdentity) -> Result<String, String> {
    if identity.adhoc {
        return Err(crate::i18n::tr(
            "当前运行的 Tinc 使用临时签名（ad-hoc），无法建立更新信任锚，已取消自动安装",
            "The running Tinc is ad-hoc signed; cannot establish an update trust anchor",
        )
        .to_owned());
    }
    if identity.identifier.as_deref() != Some(TINC_BUNDLE_IDENTIFIER) {
        return Err(crate::i18n::tr_fmt!(
            "当前运行的 Tinc 签名标识不是 {}，无法建立更新信任锚",
            "The running Tinc is not signed with identifier {}; cannot establish an update trust anchor";
            TINC_BUNDLE_IDENTIFIER
        ));
    }
    let Some(team) = identity
        .team_identifier
        .as_deref()
        .filter(|team| valid_team_identifier(team))
    else {
        return Err(crate::i18n::tr(
            "当前运行的 Tinc 缺少有效的签名 TeamIdentifier，无法建立更新信任锚",
            "The running Tinc has no valid signing TeamIdentifier; cannot establish an update trust anchor",
        )
        .to_owned());
    };
    if !identity.has_apple_signature_authority() {
        return Err(crate::i18n::tr(
            "当前运行的 Tinc 不是由 Apple 开发者证书签名，无法建立更新信任锚",
            "The running Tinc is not signed by an Apple developer certificate; cannot establish an update trust anchor",
        )
        .to_owned());
    }
    Ok(team.to_owned())
}

/// 构造绑定 `com.deeix.tinc` 与签名 `TeamIdentifier` 的 codesign 验证要求。
pub(super) fn codesign_requirement(team_identifier: &str) -> Option<String> {
    if !valid_team_identifier(team_identifier) {
        return None;
    }
    Some(format!(
        "anchor apple generic and identifier \"{TINC_BUNDLE_IDENTIFIER}\" and certificate leaf[subject.OU] = \"{team_identifier}\""
    ))
}

/// 校验下载包的身份信息：必须非 ad-hoc、标识为 `com.deeix.tinc`、Team 与当前运行应用一致，
/// 且由 Developer ID Application 证书签名。
pub(super) fn verify_downloaded_app_identity(
    identity: &CodeSignIdentity,
    expected_team: &str,
) -> Result<(), String> {
    if !valid_team_identifier(expected_team) {
        return Err(crate::i18n::tr(
            "无效的期望 TeamIdentifier，无法校验更新包",
            "Invalid expected TeamIdentifier; cannot verify update package",
        )
        .to_owned());
    }
    if identity.adhoc {
        return Err(crate::i18n::tr(
            "更新包为临时签名（ad-hoc），已拒绝安装",
            "Update package is ad-hoc signed; installation rejected",
        )
        .to_owned());
    }
    if identity.identifier.as_deref() != Some(TINC_BUNDLE_IDENTIFIER) {
        return Err(crate::i18n::tr_fmt!(
            "更新包签名标识不匹配：期望 {}，实际 {}",
            "Update package identifier mismatch: expected {}, got {}";
            TINC_BUNDLE_IDENTIFIER,
            identity.identifier.as_deref().unwrap_or("<missing>")
        ));
    }
    if identity.team_identifier.as_deref() != Some(expected_team) {
        return Err(crate::i18n::tr_fmt!(
            "更新包 TeamIdentifier 不匹配：期望 {}，实际 {}",
            "Update package TeamIdentifier mismatch: expected {}, got {}";
            expected_team,
            identity.team_identifier.as_deref().unwrap_or("<missing>")
        ));
    }
    if !identity.has_developer_id_authority() {
        return Err(crate::i18n::tr(
            "更新包不是 Developer ID Application 签名，已拒绝安装",
            "Update package is not signed with a Developer ID Application certificate; installation rejected",
        )
        .to_owned());
    }
    Ok(())
}

/// 读取应用包/可执行文件的 codesign 身份信息；codesign 不可用或失败时返回错误（调用方 fail-closed）。
fn read_codesign_identity(app: &Path) -> Result<CodeSignIdentity, String> {
    let output = Command::new("/usr/bin/codesign")
        .args(["-d", "--verbose=4"])
        .arg(app)
        .output()
        .map_err(|e| {
            crate::i18n::tr_fmt!(
                "无法运行 codesign 读取签名身份：{e}",
                "Failed to run codesign to read signing identity: {e}"
            )
        })?;
    let mut combined = String::from_utf8_lossy(&output.stderr).into_owned();
    combined.push_str(&String::from_utf8_lossy(&output.stdout));
    if !output.status.success() {
        return Err(crate::i18n::tr_fmt!(
            "无法读取 {} 的签名身份（codesign 退出状态 {}）：{}",
            "Failed to read signing identity of {} (codesign exited with {}): {}";
            app.display(),
            output.status,
            combined.trim()
        ));
    }
    Ok(parse_codesign_identity(&combined))
}

/// 用 codesign 验证更新包满足固定标识 + 团队要求，并复核 Developer ID 身份。
fn verify_downloaded_app_with_codesign(app: &Path, expected_team: &str) -> Result<(), String> {
    let requirement = codesign_requirement(expected_team).ok_or_else(|| {
        crate::i18n::tr(
            "无效的期望 TeamIdentifier，无法构造签名验证要求",
            "Invalid expected TeamIdentifier; cannot build signature requirement",
        )
        .to_owned()
    })?;
    let output = Command::new("/usr/bin/codesign")
        .args(["--verify", "--deep", "--strict"])
        .arg(format!("-R={requirement}"))
        .arg(app)
        .output()
        .map_err(|e| {
            crate::i18n::tr_fmt!(
                "无法运行 codesign 校验更新包签名：{e}",
                "Failed to run codesign to verify update signature: {e}"
            )
        })?;
    let mut combined = String::from_utf8_lossy(&output.stderr).into_owned();
    combined.push_str(&String::from_utf8_lossy(&output.stdout));
    if !output.status.success() {
        return Err(crate::i18n::tr_fmt!(
            "更新包签名校验失败：{}",
            "Update package failed code signature verification: {}";
            combined.trim()
        ));
    }
    let identity = read_codesign_identity(app)?;
    verify_downloaded_app_identity(&identity, expected_team)
}

/// 使用 Gatekeeper（`spctl`）验证更新 DMG 已由 Developer ID 签名且通过 Apple 公证。
/// `spctl` 不可用或评估被拒时返回错误（调用方 fail-closed）。
fn verify_dmg_notarization(dmg_path: &Path) -> Result<(), String> {
    let output = Command::new("/usr/sbin/spctl")
        .args([
            "-a",
            "-vv",
            "-t",
            "open",
            "--context",
            "context:primary-signature",
        ])
        .arg(dmg_path)
        .output()
        .map_err(|e| {
            crate::i18n::tr_fmt!(
                "无法运行 spctl 校验更新包公证状态：{e}",
                "Failed to run spctl to validate update notarization: {e}"
            )
        })?;
    if !output.status.success() {
        let mut combined = String::from_utf8_lossy(&output.stderr).into_owned();
        combined.push_str(&String::from_utf8_lossy(&output.stdout));
        return Err(crate::i18n::tr_fmt!(
            "更新包未通过 Gatekeeper 公证校验：{}",
            "Update package failed Gatekeeper notarization assessment: {}";
            combined.trim()
        ));
    }
    Ok(())
}

pub(super) fn running_writable_app_bundle() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let canon = std::fs::canonicalize(&exe).unwrap_or(exe);
    if !canon.ends_with("Contents/MacOS/tinc") {
        return None;
    }
    let app_path = canon.parent()?.parent()?.parent()?.to_path_buf();
    if app_path.extension().and_then(|e| e.to_str()) != Some("app") {
        return None;
    }
    // 排除 App Translocation 只读随机挂载路径，以及需要提权的只读目录。
    let app_str = app_path.to_string_lossy();
    if app_str.contains("/AppTranslocation/") {
        return None;
    }
    let parent = app_path.parent()?;
    let probe = parent.join(format!(".tinc-update-probe-{}", std::process::id()));
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&probe)
        .ok()?;
    let _ = std::fs::remove_file(&probe);
    Some(app_path)
}

struct MountGuard(PathBuf);

impl Drop for MountGuard {
    fn drop(&mut self) {
        let _ = Command::new("/usr/bin/hdiutil")
            .args(["detach", "-quiet", "-force"])
            .arg(&self.0)
            .status();
        let _ = std::fs::remove_dir(&self.0);
    }
}

pub(super) enum UpdateInstallError {
    /// 身份/签名/公证校验失败：fail-closed，不再回退到打开 DMG。
    Trust(String),
    /// 挂载、复制或替换失败：保留回退到打开 DMG 的既有行为。
    Filesystem,
}

/// 校验挂载后的 `Tinc.app`：根必须是真实目录，且内部每个符号链接规范化后的真实目标
/// 仍位于 `Tinc.app` 内（不能逃逸到 bundle/mount 之外的宿主路径）。
/// 在 codesign 验证与 ditto 复制之前调用，拒绝恶意 DMG 用符号链接把校验/复制引向宿主文件。
pub(super) fn validate_bundle_symlinks(bundle_root: &Path, mount_root: &Path) -> Result<(), String> {
    let meta = std::fs::symlink_metadata(bundle_root).map_err(|e| {
        crate::i18n::tr_fmt!(
            "无法读取更新包目录 {}：{e}",
            "Failed to inspect update bundle {}: {e}";
            bundle_root.display()
        )
    })?;
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return Err(crate::i18n::tr(
            "更新包中的 Tinc.app 不是真实目录（疑似符号链接），已拒绝安装",
            "Tinc.app in the update image is not a real directory (symlink suspected); installation rejected",
        )
        .to_owned());
    }
    let bundle_canon = std::fs::canonicalize(bundle_root).map_err(|e| {
        crate::i18n::tr_fmt!(
            "无法解析更新包目录 {}：{e}",
            "Failed to resolve update bundle {}: {e}";
            bundle_root.display()
        )
    })?;
    let mount_canon = std::fs::canonicalize(mount_root).map_err(|e| {
        crate::i18n::tr_fmt!(
            "无法解析更新挂载目录 {}：{e}",
            "Failed to resolve update mount {}: {e}";
            mount_root.display()
        )
    })?;
    if !bundle_canon.starts_with(&mount_canon) {
        return Err(crate::i18n::tr(
            "更新包 Tinc.app 位于挂载目录之外，已拒绝安装",
            "Update bundle Tinc.app is outside the mounted image; installation rejected",
        )
        .to_owned());
    }
    let mut dirs = vec![bundle_root.to_path_buf()];
    while let Some(dir) = dirs.pop() {
        let entries = std::fs::read_dir(&dir).map_err(|e| {
            crate::i18n::tr_fmt!(
                "读取更新包目录 {} 失败：{e}",
                "Failed to read update bundle directory {}: {e}";
                dir.display()
            )
        })?;
        for entry in entries {
            let path = entry.map_err(|e| e.to_string())?.path();
            let meta = std::fs::symlink_metadata(&path).map_err(|e| e.to_string())?;
            if meta.file_type().is_symlink() {
                let target = std::fs::canonicalize(&path).map_err(|e| {
                    crate::i18n::tr_fmt!(
                        "更新包包含无法解析的符号链接 {}：{e}",
                        "Update bundle contains an unresolvable symlink {}: {e}";
                        path.display()
                    )
                })?;
                if !target.starts_with(&bundle_canon) {
                    return Err(crate::i18n::tr_fmt!(
                        "更新包符号链接逃逸出 Tinc.app：{} -> {}",
                        "Update bundle symlink escapes Tinc.app: {} -> {}";
                        path.display(),
                        target.display()
                    ));
                }
            } else if meta.is_dir() {
                dirs.push(path);
            }
        }
    }
    Ok(())
}

pub(super) fn install_app_from_dmg(
    dmg_path: &Path,
    app_path: &Path,
    work_dir: &Path,
) -> Result<(), UpdateInstallError> {
    // 信任锚：以当前运行应用的签名 TeamIdentifier 为准，缺失/ad-hoc 时 fail-closed。
    let running_identity =
        read_codesign_identity(app_path).map_err(UpdateInstallError::Trust)?;
    let expected_team =
        expected_team_identifier(&running_identity).map_err(UpdateInstallError::Trust)?;

    // 更新镜像必须已由 Developer ID 签名并通过 Apple 公证（与发布 workflow 的 spctl 门禁一致）。
    verify_dmg_notarization(dmg_path).map_err(UpdateInstallError::Trust)?;

    let mount_dir = work_dir.join(format!("mount-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&mount_dir);
    std::fs::create_dir_all(&mount_dir).map_err(|_| UpdateInstallError::Filesystem)?;

    let attach_ok = Command::new("/usr/bin/hdiutil")
        .args(["attach", "-nobrowse", "-readonly", "-mountpoint"])
        .arg(&mount_dir)
        .arg(dmg_path)
        .output()
        .is_ok_and(|o| o.status.success());
    if !attach_ok {
        let _ = std::fs::remove_dir(&mount_dir);
        return Err(UpdateInstallError::Filesystem);
    }
    let _guard = MountGuard(mount_dir.clone());

    let src_app = mount_dir.join("Tinc.app");
    if !src_app.is_dir() {
        return Err(UpdateInstallError::Filesystem);
    }
    validate_bundle_symlinks(&src_app, &mount_dir).map_err(UpdateInstallError::Trust)?;
    verify_downloaded_app_with_codesign(&src_app, &expected_team)
        .map_err(UpdateInstallError::Trust)?;

    let parent = app_path.parent().ok_or(UpdateInstallError::Filesystem)?;
    let pid = std::process::id();
    let staged = parent.join(format!(".Tinc.app.new.{pid}"));
    let backup = parent.join(format!(".Tinc.app.old.{pid}"));
    let _ = std::fs::remove_dir_all(&staged);
    let _ = std::fs::remove_dir_all(&backup);

    let copied = Command::new("/usr/bin/ditto")
        .arg(&src_app)
        .arg(&staged)
        .output()
        .is_ok_and(|o| o.status.success());
    if !copied || !staged.is_dir() {
        let _ = std::fs::remove_dir_all(&staged);
        return Err(UpdateInstallError::Filesystem);
    }

    if std::fs::rename(app_path, &backup).is_err() {
        let _ = std::fs::remove_dir_all(&staged);
        return Err(UpdateInstallError::Filesystem);
    }
    if std::fs::rename(&staged, app_path).is_err() {
        let _ = std::fs::rename(&backup, app_path);
        let _ = std::fs::remove_dir_all(&staged);
        return Err(UpdateInstallError::Filesystem);
    }
    let _ = std::fs::remove_dir_all(&backup);
    Ok(())
}
