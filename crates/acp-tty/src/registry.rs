//! 本地 ACP 服务三层识别与解析模块：
//! 1. 内置常见本地 ACP Agent 静态预设表（毫秒级零进程启动探测）；
//! 2. 用户自定义配置（`~/.config/acp-tty/servers.json`）与 `--cmd` 命令行直连；
//! 3. 按需真实 ACP `initialize` 握手探活（`acp-tty list --probe` / `acp-tty probe`）。

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use winc_json::Json;

/// 可启动的本地 stdio ACP 服务规格。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct AcpServerSpec {
    /// 服务标识（如 `dsh`、`opencode`、`custom`）。
    pub id: String,
    /// 展示名称（如 `DeepSeek Harness`、`OpenCode`）。
    pub display_name: String,
    /// 写入 OSC 7501 `app=` 字段的 Agent 短名（供 Tinc 识别图标与状态）。
    pub app_name: String,
    /// 来源类别：`builtin`、`custom` 或 `cmd`。
    pub source: &'static str,
    /// 可执行文件绝对路径或命令名。
    pub program: String,
    /// 固定启动参数。
    pub args: Vec<String>,
    /// 需要注入的环境变量。
    pub env: Vec<(String, String)>,
    /// `--approve` 时是否额外注入 `DSH_PERMISSION_MODE=danger-full-access`。
    pub dsh_approve_env: bool,
}

struct BuiltinPreset {
    id: &'static str,
    aliases: &'static [&'static str],
    display_name: &'static str,
    app_name: &'static str,
    binary_names: &'static [&'static str],
    args: &'static [&'static str],
    dsh_approve_env: bool,
}

const BUILTIN_PRESETS: &[BuiltinPreset] = &[
    BuiltinPreset {
        id: "dsh",
        aliases: &["deepseek", "dsh-tty"],
        display_name: "DeepSeek Harness",
        app_name: "dsh",
        binary_names: &["dsh"],
        args: &["--profile", "acp"],
        dsh_approve_env: true,
    },
    BuiltinPreset {
        id: "opencode",
        aliases: &[],
        display_name: "OpenCode",
        app_name: "opencode",
        binary_names: &["opencode"],
        args: &["acp"],
        dsh_approve_env: false,
    },
    BuiltinPreset {
        id: "goose",
        aliases: &[],
        display_name: "Goose",
        app_name: "goose",
        binary_names: &["goose"],
        args: &["acp"],
        dsh_approve_env: false,
    },
    BuiltinPreset {
        id: "kiro",
        aliases: &["kiro-cli"],
        display_name: "Kiro CLI",
        app_name: "kiro",
        binary_names: &["kiro-cli"],
        args: &["acp"],
        dsh_approve_env: false,
    },
    BuiltinPreset {
        id: "kimi",
        aliases: &[],
        display_name: "Kimi CLI",
        app_name: "kimi",
        binary_names: &["kimi"],
        args: &["--acp"],
        dsh_approve_env: false,
    },
    BuiltinPreset {
        id: "qwen",
        aliases: &["qwen-code"],
        display_name: "Qwen Code",
        app_name: "qwen",
        binary_names: &["qwen"],
        args: &["--acp"],
        dsh_approve_env: false,
    },
    BuiltinPreset {
        id: "gemini",
        aliases: &["agy", "antigravity"],
        display_name: "Gemini CLI",
        app_name: "agy",
        binary_names: &["agy", "gemini"],
        args: &["--experimental-acp"],
        dsh_approve_env: false,
    },
    BuiltinPreset {
        id: "copilot",
        aliases: &[],
        display_name: "Copilot CLI",
        app_name: "copilot",
        binary_names: &["copilot"],
        args: &["--acp"],
        dsh_approve_env: false,
    },
    BuiltinPreset {
        id: "claude-acp",
        aliases: &["claude"],
        display_name: "Claude Code ACP",
        app_name: "claude",
        binary_names: &["claude-code-acp"],
        args: &[],
        dsh_approve_env: false,
    },
    BuiltinPreset {
        id: "codex-acp",
        aliases: &["codex"],
        display_name: "Codex ACP",
        app_name: "codex",
        binary_names: &["codex-acp"],
        args: &[],
        dsh_approve_env: false,
    },
];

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

/// 将含路径分隔符的命令名解析为绝对路径：相对路径以“校验时”的 `cwd` 为基准固定下来，
/// 这样 `Command::current_dir(--cwd)` 改变子进程工作目录后仍执行同一个已校验的可执行文件。
fn resolve_program_against_cwd(name: &str, cwd: &Path) -> Option<PathBuf> {
    let as_path = Path::new(name);
    if as_path.components().count() <= 1 {
        return None;
    }
    let candidate = if as_path.is_absolute() {
        as_path.to_path_buf()
    } else {
        cwd.join(as_path)
    };
    is_executable_file(&candidate).then_some(candidate)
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
    if as_path.is_absolute() {
        return is_executable_file(as_path).then(|| as_path.to_path_buf());
    }
    if as_path.components().count() > 1 {
        let cwd = std::env::current_dir().ok()?;
        return resolve_program_against_cwd(trimmed, &cwd);
    }
    for dir in dirs {
        let candidate = dir.join(trimmed);
        if is_executable_file(&candidate) {
            return Some(candidate);
        }
    }
    None
}

fn resolve_deepseek_desktop_app_in(
    app_bundle: &Path,
    profile: Option<&str>,
) -> Option<AcpServerSpec> {
    let exe = app_bundle
        .join("Contents")
        .join("MacOS")
        .join("DeepSeek Harness");
    let asar = app_bundle
        .join("Contents")
        .join("Resources")
        .join("app.asar");
    if !exe.is_file() || !asar.is_file() {
        return None;
    }
    let bin_js = asar
        .join("dsh")
        .join("node_modules")
        .join("@deepseek-ai")
        .join("dsh")
        .join("lib")
        .join("bin.js");
    let prof = profile.unwrap_or("acp").to_owned();
    Some(AcpServerSpec {
        id: "dsh".to_owned(),
        display_name: "DeepSeek Harness".to_owned(),
        app_name: "dsh".to_owned(),
        source: "builtin",
        program: exe.to_string_lossy().into_owned(),
        args: vec![
            bin_js.to_string_lossy().into_owned(),
            "--profile".to_owned(),
            prof,
        ],
        env: vec![("ELECTRON_RUN_AS_NODE".to_owned(), "1".to_owned())],
        dsh_approve_env: true,
    })
}

fn resolve_deepseek_desktop_app(
    home: Option<&Path>,
    profile: Option<&str>,
) -> Option<AcpServerSpec> {
    if !cfg!(target_os = "macos") {
        return None;
    }
    if let Some(spec) =
        resolve_deepseek_desktop_app_in(Path::new("/Applications/DeepSeek Harness.app"), profile)
    {
        return Some(spec);
    }
    home.and_then(|h| {
        resolve_deepseek_desktop_app_in(
            &h.join("Applications").join("DeepSeek Harness.app"),
            profile,
        )
    })
}

fn resolve_builtin(
    preset: &BuiltinPreset,
    dirs: &[PathBuf],
    home: Option<&Path>,
    dsh_profile: Option<&str>,
) -> Option<AcpServerSpec> {
    for &bin in preset.binary_names {
        if let Some(path) = find_in_dirs(bin, dirs) {
            let mut args: Vec<String> = preset.args.iter().map(|s| (*s).to_owned()).collect();
            if preset.id == "dsh"
                && let Some(prof) = dsh_profile
            {
                args = vec!["--profile".to_owned(), prof.to_owned()];
            }
            return Some(AcpServerSpec {
                id: preset.id.to_owned(),
                display_name: preset.display_name.to_owned(),
                app_name: preset.app_name.to_owned(),
                source: "builtin",
                program: path.to_string_lossy().into_owned(),
                args,
                env: Vec::new(),
                dsh_approve_env: preset.dsh_approve_env,
            });
        }
    }
    if preset.id == "dsh" {
        return resolve_deepseek_desktop_app(home, dsh_profile);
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
pub(crate) fn custom_config_path(home: Option<&Path>) -> Option<PathBuf> {
    home.map(|h| h.join(".config").join("acp-tty").join("servers.json"))
}

/// 解析 `servers.json` 中的自定义 ACP 服务列表。
///
/// 支持顶层直接为 `{ "<id>": { "command": "...", "args": [...], "env": {...}, "name": "...", "app": "..." } }`
/// 或包裹在 `"servers"` / `"acpServers"` 字段下。
pub(crate) fn parse_custom_servers_json(raw: &str, dirs: &[PathBuf]) -> Vec<AcpServerSpec> {
    let Some(root) = Json::parse(raw) else {
        return Vec::new();
    };
    let Some(map) = root
        .get("servers")
        .or_else(|| root.get("acpServers"))
        .unwrap_or(&root)
        .as_object()
    else {
        return Vec::new();
    };

    let mut out = Vec::new();
    for (id, entry) in map {
        let Some(cmd) = entry
            .get("command")
            .and_then(Json::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        let resolved_program = absolutize_program(
            &find_in_dirs(cmd, dirs)
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or_else(|| cmd.to_owned()),
        );
        let args = entry
            .get("args")
            .and_then(Json::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(Json::as_str)
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        let env = entry
            .get("env")
            .and_then(Json::as_object)
            .map(|obj| {
                obj.iter()
                    .filter_map(|(k, v)| v.as_str().map(|s| (k.clone(), s.to_owned())))
                    .collect()
            })
            .unwrap_or_default();
        let display_name = entry
            .get("name")
            .and_then(Json::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(id)
            .to_owned();
        let app_name = entry
            .get("app")
            .and_then(Json::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(id)
            .to_owned();
        out.push(AcpServerSpec {
            id: id.clone(),
            display_name,
            app_name,
            source: "custom",
            program: resolved_program,
            args,
            env,
            dsh_approve_env: false,
        });
    }
    out
}

fn load_custom_servers(home: Option<&Path>, dirs: &[PathBuf]) -> Vec<AcpServerSpec> {
    let Some(path) = custom_config_path(home) else {
        return Vec::new();
    };
    let Ok(raw) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    parse_custom_servers_json(&raw, dirs)
}

/// 静态发现本机全部可用 ACP 服务（内置预设 + `~/.config/acp-tty/servers.json`，同名自定义项覆盖内置）。
pub(crate) fn discover_servers(dsh_profile: Option<&str>) -> Vec<AcpServerSpec> {
    let home = home_dir();
    let dirs = search_path_dirs(home.as_deref());
    let mut by_id: BTreeMap<String, AcpServerSpec> = BTreeMap::new();
    for preset in BUILTIN_PRESETS {
        if let Some(spec) = resolve_builtin(preset, &dirs, home.as_deref(), dsh_profile) {
            by_id.insert(spec.id.clone(), spec);
        }
    }
    for custom in load_custom_servers(home.as_deref(), &dirs) {
        by_id.insert(custom.id.clone(), custom);
    }
    let mut list: Vec<AcpServerSpec> = by_id.into_values().collect();
    list.sort_by(|a, b| {
        a.display_name
            .to_ascii_lowercase()
            .cmp(&b.display_name.to_ascii_lowercase())
            .then_with(|| a.id.cmp(&b.id))
    });
    list
}

/// 按 `--agent <id>`（支持内置 ID、别名与自定义服务 ID）解析单个 ACP 服务。
pub(crate) fn resolve_server_by_id(
    agent_id: &str,
    dsh_profile: Option<&str>,
) -> Result<AcpServerSpec, String> {
    let query = agent_id.trim();
    if query.is_empty() {
        return Err("agent id cannot be empty".to_owned());
    }
    let home = home_dir();
    let dirs = search_path_dirs(home.as_deref());

    // 1. 优先命中用户自定义 servers.json
    for custom in load_custom_servers(home.as_deref(), &dirs) {
        if custom.id.eq_ignore_ascii_case(query) {
            return Ok(custom);
        }
    }

    // 2. 命中内置预设（含别名）
    if let Some(preset) = BUILTIN_PRESETS.iter().find(|p| {
        p.id.eq_ignore_ascii_case(query)
            || p.aliases.iter().any(|a| a.eq_ignore_ascii_case(query))
    }) {
        return resolve_builtin(preset, &dirs, home.as_deref(), dsh_profile).ok_or_else(|| {
            format!(
                "ACP server `{}` ({}) not found in PATH",
                preset.id, preset.display_name
            )
        });
    }

    Err(format!(
        "unknown ACP agent `{query}` (run `acp-tty list` to see available servers, or use `--cmd <program> [args...]`)"
    ))
}

/// 从 `--cmd <program> [args...]` 构造临时直连 ACP 服务规格。
pub(crate) fn build_custom_cmd_spec(
    cmd_parts: &[String],
    app_override: Option<&str>,
) -> Result<AcpServerSpec, String> {
    let Some(first) = cmd_parts.first().map(|s| s.trim()).filter(|s| !s.is_empty()) else {
        return Err("--cmd requires a program name".to_owned());
    };
    let home = home_dir();
    let dirs = search_path_dirs(home.as_deref());
    let program = absolutize_program(
        &find_in_dirs(first, &dirs)
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_else(|| first.to_owned()),
    );
    let stem = Path::new(first)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("acp")
        .to_owned();
    let app_name = app_override
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(&stem)
        .to_owned();
    Ok(AcpServerSpec {
        id: stem.clone(),
        display_name: stem,
        app_name,
        source: "cmd",
        program,
        args: cmd_parts[1..].to_vec(),
        env: Vec::new(),
        dsh_approve_env: false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_custom_servers_json_supports_top_level_and_nested_objects() {
        let raw = r#"{
            "servers": {
                "my-agent": {
                    "name": "My Agent",
                    "app": "myagent",
                    "command": "/usr/local/bin/my-agent",
                    "args": ["--acp", "--stdio"],
                    "env": { "FOO": "bar" }
                }
            }
        }"#;
        let parsed = parse_custom_servers_json(raw, &[]);
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].id, "my-agent");
        assert_eq!(parsed[0].display_name, "My Agent");
        assert_eq!(parsed[0].app_name, "myagent");
        assert_eq!(parsed[0].program, "/usr/local/bin/my-agent");
        assert_eq!(parsed[0].args, vec!["--acp", "--stdio"]);
        assert_eq!(
            parsed[0].env,
            vec![("FOO".to_owned(), "bar".to_owned())]
        );
    }

    #[test]
    fn build_custom_cmd_spec_derives_app_name_and_respects_override() {
        let spec = build_custom_cmd_spec(
            &["/opt/bin/opencode".to_owned(), "acp".to_owned()],
            None,
        )
        .unwrap();
        assert_eq!(spec.app_name, "opencode");
        assert_eq!(spec.args, vec!["acp"]);

        let spec2 = build_custom_cmd_spec(
            &["/opt/bin/my-acp".to_owned()],
            Some("claude"),
        )
        .unwrap();
        assert_eq!(spec2.app_name, "claude");
    }

    #[cfg(unix)]
    #[test]
    fn relative_program_paths_are_pinned_to_the_validation_cwd() {
        use std::os::unix::fs::PermissionsExt;

        let dir = std::env::temp_dir().join(format!(
            "acp-tty-relative-program-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("mkdir");
        let program = dir.join("agent");
        std::fs::write(&program, b"#!/bin/sh\n").expect("write");
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).expect("chmod");

        let resolved = resolve_program_against_cwd("./agent", &dir).expect("resolved");
        assert!(resolved.is_absolute(), "must be absolute: {resolved:?}");
        assert_eq!(resolved, dir.join("./agent"));
        // 不含分隔符的命令仍走 PATH 查找。
        assert_eq!(resolve_program_against_cwd("agent", &dir), None);

        // 校验未命中时也不能保留相对路径，否则会被 --cwd 重新解释。
        let pinned = absolutize_program("./missing-agent");
        assert!(Path::new(&pinned).is_absolute(), "must be absolute: {pinned}");
        assert!(pinned.ends_with("missing-agent"));
        assert_eq!(absolutize_program("agent"), "agent");
        assert_eq!(absolutize_program("/bin/sh"), "/bin/sh");

        let _ = std::fs::remove_dir_all(&dir);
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

        // 相对路径命令不应把相对父目录注入 PATH，且重复目录应去重。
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
