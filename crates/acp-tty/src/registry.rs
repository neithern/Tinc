//! ACP 桥接服务命令解析与子进程 `PATH` / `tinc` 路径工具。

use std::path::{Path, PathBuf};

/// 单个可启动的 stdio ACP 服务规格。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct AcpServerSpec {
    /// 用于 OSC 7501 `app` 标识、斜杠命令技能目录与标题的短名（如 `dsh`、`my-acp`）。
    pub app_name: String,
    /// 可执行文件路径或命令名。
    pub program: String,
    /// 启动参数。
    pub args: Vec<String>,
    /// `--approve` 时是否额外注入 `DSH_PERMISSION_MODE=danger-full-access`。
    pub dsh_approve_env: bool,
}

pub(crate) fn home_dir() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

/// 将绝对路径中的 `$HOME` 前缀缩写为 `~`。
pub(crate) fn shorten_home(path: &str) -> String {
    if let Some(home) = home_dir() {
        let h = home.to_string_lossy();
        if !h.is_empty() {
            if path == h.as_ref() {
                return "~".to_owned();
            }
            if let Some(rest) = path.strip_prefix(h.as_ref())
                && rest.starts_with('/')
            {
                return format!("~{rest}");
            }
        }
    }
    path.to_owned()
}

/// 合并给定 `PATH`、`extra_dir` 与 macOS GUI 进程常缺的常用安装目录（保持优先级并去重）。
fn search_path_dirs_from(
    current_path: Option<&std::ffi::OsStr>,
    extra_dir: Option<&Path>,
    home: Option<&Path>,
) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    let mut push_unique = |p: PathBuf| {
        if !p.as_os_str().is_empty() && !dirs.contains(&p) {
            dirs.push(p);
        }
    };
    if let Some(path_os) = current_path {
        for dir in std::env::split_paths(path_os) {
            push_unique(dir);
        }
    }
    if let Some(dir) = extra_dir
        && dir.is_absolute()
    {
        push_unique(dir.to_path_buf());
    }
    push_unique(PathBuf::from("/opt/homebrew/bin"));
    push_unique(PathBuf::from("/usr/local/bin"));
    if let Some(home) = home {
        push_unique(home.join(".local").join("bin"));
        push_unique(home.join(".npm-global").join("bin"));
        push_unique(home.join(".volta").join("bin"));
        push_unique(home.join(".bun").join("bin"));
        push_unique(home.join(".cargo").join("bin"));
    }
    dirs
}

/// 合并当前 `PATH` 与 macOS GUI 进程常缺的常用安装目录。
pub(crate) fn search_path_dirs(home: Option<&Path>) -> Vec<PathBuf> {
    let current = std::env::var_os("PATH");
    search_path_dirs_from(current.as_deref(), None, home)
}

/// 为 ACP 子进程构造补全后的 `PATH`（保留原有 `PATH` 顺序，补充 `program` 所在目录与常见安装目录），
/// 避免 macOS GUI 进程缺少 `/usr/local/bin`、`/opt/homebrew/bin` 等目录时 `#!/usr/bin/env node` 类脚本启动失败。
fn child_path_env_from(
    current_path: Option<&std::ffi::OsStr>,
    program: &str,
    home: Option<&Path>,
) -> Option<std::ffi::OsString> {
    let program_dir = Path::new(program).parent().filter(|p| p.is_absolute());
    let dirs = search_path_dirs_from(current_path, program_dir, home);
    std::env::join_paths(dirs).ok()
}

pub(crate) fn child_path_env(program: &str) -> Option<std::ffi::OsString> {
    let current = std::env::var_os("PATH");
    let home = home_dir();
    child_path_env_from(current.as_deref(), program, home.as_deref())
}

fn is_executable_file(path: &Path) -> bool {
    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        (meta.permissions().mode() & 0o111) != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

/// 把含路径分隔符的相对可执行文件名固定为当前调用 cwd 下的绝对路径；
/// 即使该文件当前不存在，也避免后续 `Command::current_dir(--cwd)` 把它误执行成目标 cwd 中的同名文件。
pub(crate) fn absolutize_program(program: &str) -> String {
    let path = Path::new(program);
    if path.is_absolute() || path.components().count() <= 1 {
        return program.to_owned();
    }
    std::env::current_dir()
        .map(|cwd| cwd.join(path).to_string_lossy().into_owned())
        .unwrap_or_else(|_| program.to_owned())
}

pub(crate) fn find_in_dirs(name: &str, dirs: &[PathBuf]) -> Option<PathBuf> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return None;
    }
    let as_path = Path::new(trimmed);
    if as_path.components().count() > 1 {
        let candidate = if as_path.is_absolute() {
            as_path.to_path_buf()
        } else {
            std::env::current_dir().ok()?.join(as_path)
        };
        return is_executable_file(&candidate).then_some(candidate);
    }
    for dir in dirs {
        let cand = dir.join(trimmed);
        if is_executable_file(&cand) {
            return Some(cand);
        }
    }
    None
}

/// 查找同目录（穿透符号链接）或 `PATH` 中的 `tinc` 可执行文件路径（用于在 ACP `session/new` 中注入 Tinc MCP 服务）。
pub(crate) fn resolve_tinc_binary() -> Option<PathBuf> {
    if let Ok(exe) = std::env::current_exe() {
        let real = std::fs::canonicalize(&exe).unwrap_or(exe);
        if let Some(dir) = real.parent() {
            let sibling = dir.join("tinc");
            if is_executable_file(&sibling) {
                return Some(sibling);
            }
        }
    }
    let home = home_dir();
    let dirs = search_path_dirs(home.as_deref());
    find_in_dirs("tinc", &dirs)
}

/// 从 `--cmd <program> [args...]` 构造 stdio ACP 服务规格。
pub(crate) fn build_custom_cmd_spec(
    cmd_parts: &[String],
    app_override: Option<&str>,
) -> Result<AcpServerSpec, String> {
    let Some(first) = cmd_parts.first().map(|s| s.trim()).filter(|s| !s.is_empty()) else {
        return Err("--cmd requires a program name".to_owned());
    };
    let home = home_dir();
    let dirs = search_path_dirs(home.as_deref());
    let program = find_in_dirs(first, &dirs)
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|| absolutize_program(first));
    let stem = Path::new(&program)
        .file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("acp");
    let app_name = app_override
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(stem)
        .to_owned();
    let dsh_approve_env = stem.eq_ignore_ascii_case("dsh") || app_name.eq_ignore_ascii_case("dsh");
    Ok(AcpServerSpec {
        app_name,
        program,
        args: cmd_parts[1..].to_vec(),
        dsh_approve_env,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn build_custom_cmd_spec_derives_app_name_and_respects_override() {
        let spec = build_custom_cmd_spec(
            &["/opt/bin/opencode".to_owned(), "acp".to_owned()],
            None,
        )
        .unwrap();
        assert_eq!(spec.app_name, "opencode");
        assert_eq!(spec.args, vec!["acp"]);
        assert!(!spec.dsh_approve_env);

        let spec2 =
            build_custom_cmd_spec(&["/opt/bin/my-acp".to_owned()], Some("claude")).unwrap();
        assert_eq!(spec2.app_name, "claude");

        let dsh_spec = build_custom_cmd_spec(
            &[
                "/usr/local/bin/dsh".to_owned(),
                "--profile".to_owned(),
                "acp".to_owned(),
            ],
            Some("dsh"),
        )
        .unwrap();
        assert!(dsh_spec.dsh_approve_env);
    }

    #[cfg(unix)]
    #[test]
    fn absolutize_program_pins_relative_paths() {
        let pinned = absolutize_program("./missing-agent");
        assert!(Path::new(&pinned).is_absolute(), "must be absolute: {pinned}");
        assert!(pinned.ends_with("missing-agent"));
        assert_eq!(absolutize_program("agent"), "agent");
        assert_eq!(absolutize_program("/bin/sh"), "/bin/sh");
    }

    #[test]
    fn child_path_env_appends_program_dir_and_standard_gui_dirs() {
        let base = std::env::join_paths([Path::new("/usr/bin"), Path::new("/bin")]).unwrap();
        let home = Path::new("/Users/tester");
        let built = child_path_env_from(
            Some(base.as_os_str()),
            "/custom/node/bin/dsh",
            Some(home),
        )
        .expect("join_paths");
        let dirs: Vec<PathBuf> = std::env::split_paths(&built).collect();

        assert_eq!(dirs[0], PathBuf::from("/usr/bin"));
        assert_eq!(dirs[1], PathBuf::from("/bin"));
        assert_eq!(dirs[2], PathBuf::from("/custom/node/bin"));
        assert!(dirs.contains(&PathBuf::from("/opt/homebrew/bin")));
        assert!(dirs.contains(&PathBuf::from("/usr/local/bin")));
        assert!(dirs.contains(&home.join(".local").join("bin")));
        assert!(dirs.contains(&home.join(".volta").join("bin")));

        let dup_base =
            std::env::join_paths([Path::new("/usr/local/bin"), Path::new("/usr/bin")]).unwrap();
        let built_rel =
            child_path_env_from(Some(dup_base.as_os_str()), "dsh", Some(home)).expect("join_paths");
        let rel_dirs: Vec<PathBuf> = std::env::split_paths(&built_rel).collect();
        assert_eq!(
            rel_dirs
                .iter()
                .filter(|d| d.as_path() == Path::new("/usr/local/bin"))
                .count(),
            1
        );
        assert!(!rel_dirs.contains(&PathBuf::from("")));
    }
}
