//! `DeepSeek` Harness（`dsh`）专属探测与启动适配逻辑。
//!
//! 集中封装 `dsh` 相对其他 18 种标准 CLI Agent 的全部特殊处理：
//! - 同时兼容 Web/CLI 版 `dsh` 与 macOS 桌面版 `DeepSeek Harness.app`（即使未安装 `/usr/local/bin/dsh` 也能探测并注入 `ELECTRON_RUN_AS_NODE=1` 拉起）；
//! - 顶栏「新建 Agent 终端」在无 `dsh` 命令或缺少原生 `tui` profile 时自动改走内置 `tinc dsh-tty`；
//! - 行内 `?` 快捷指令在本机无 `dsh` 命令时自动改走 `tinc dsh-tty --once --quiet`。

use std::path::{Path, PathBuf};

use super::command::{append_extra_args, resolve_login_shell};
use super::{AgentAdapter, AgentPermissionMode, home_dir, search_path_dirs};

/// `DeepSeek` Harness (`dsh`) 的实际进程启动规格（兼容 Web/CLI 版 `dsh` 与 macOS 桌面版 `DeepSeek Harness.app`）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DshLaunchSpec {
    /// 可执行文件绝对路径或命令名。
    pub program: String,
    /// 前置参数（桌面版 App 兜底时为 `app.asar/.../bin.js`）。
    pub args: Vec<String>,
    /// 需要注入的环境变量（桌面版 App 兜底时为 `ELECTRON_RUN_AS_NODE=1`）。
    pub env: Vec<(&'static str, &'static str)>,
}

/// 在给定 `.app` 包目录中探测 macOS 桌面版 `DeepSeek Harness.app`。
fn resolve_desktop_app_in(app_bundle: &Path) -> Option<DshLaunchSpec> {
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
    Some(DshLaunchSpec {
        program: exe.to_string_lossy().into_owned(),
        args: vec![bin_js.to_string_lossy().into_owned()],
        env: vec![("ELECTRON_RUN_AS_NODE", "1")],
    })
}

fn resolve_desktop_app(home: Option<&Path>) -> Option<DshLaunchSpec> {
    if !cfg!(target_os = "macos") {
        return None;
    }
    let system_app = Path::new("/Applications/DeepSeek Harness.app");
    if let Some(spec) = resolve_desktop_app_in(system_app) {
        return Some(spec);
    }
    home.and_then(|h| {
        resolve_desktop_app_in(&h.join("Applications").join("DeepSeek Harness.app"))
    })
}

/// 解析本机 `DeepSeek` Harness 启动规格：
/// 1. 优先命中 `PATH` 与常见安装目录中的 `dsh`（覆盖 Web/CLI 版与桌面版已安装的 `/usr/local/bin/dsh`）；
/// 2. 未命中时在 macOS 自动回退到 `/Applications/DeepSeek Harness.app`（`ELECTRON_RUN_AS_NODE=1`）。
pub(crate) fn resolve_launch_spec() -> Option<DshLaunchSpec> {
    let home = home_dir().ok();
    let dirs = search_path_dirs(home.as_deref());
    if let Some(path) = crate::paths::find_in_dirs("dsh", dirs.iter().map(PathBuf::as_path)) {
        return Some(DshLaunchSpec {
            program: path.to_string_lossy().into_owned(),
            args: Vec::new(),
            env: Vec::new(),
        });
    }
    resolve_desktop_app(home.as_deref())
}

/// 判断本机 `DeepSeek` Harness 是否配置了原生 `tui` profile（`$DSH_HOME/profiles/tui` 或 `~/.dsh/profiles/tui`）。
pub(crate) fn has_tui_profile() -> bool {
    let dsh_home = std::env::var_os("DSH_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| home_dir().ok().map(|h| h.join(".dsh")));
    dsh_home.is_some_and(|base| base.join("profiles").join("tui").is_dir())
}

/// 构造通过 Tinc 内置 `tinc dsh-tty` 桥接 `DeepSeek` Harness（Web / 桌面版 `dsh --profile acp`）
/// 的终端启动参数，供未安装原生 `tui` profile 或本机无 `dsh` 命令时开箱即用。
pub(crate) fn build_dsh_tty_shell(
    tinc_exe: &Path,
    user_shell: Option<&str>,
) -> (String, Vec<String>) {
    let exe_token = crate::paths::shell_quote_path(tinc_exe);
    (
        resolve_login_shell(user_shell),
        vec!["-lic".to_owned(), format!("exec {exe_token} dsh-tty")],
    )
}

/// 构造通过内置 `tinc dsh-tty --once --quiet` 执行单次无交互 `DeepSeek` 快捷指令的命令
/// （当本机未安装 `dsh` 命令、仅安装桌面版 `DeepSeek Harness.app` 时自动兜底）。
pub(crate) fn build_dsh_tty_headless_command(
    tinc_exe: &Path,
    prompt: &str,
    permission: AgentPermissionMode,
    extra_args: &str,
) -> String {
    let mut cmd = format!(
        "{} dsh-tty --once --quiet",
        crate::paths::shell_quote_path(tinc_exe)
    );
    if permission == AgentPermissionMode::AllowAll {
        cmd.push_str(" --approve");
    }
    append_extra_args(&mut cmd, extra_args);
    cmd.push_str(" -- ");
    cmd.push_str(&crate::paths::shell_quote_single(prompt));
    cmd
}

/// `DeepSeek` Harness（`dsh`）的 [`AgentAdapter`] 单例实现。
pub(crate) struct DshAdapter;

/// 供 [`super::AgentKind::adapter`] 静态分发的 `dsh` 适配器实例。
pub(crate) static DSH_ADAPTER: DshAdapter = DshAdapter;

impl AgentAdapter for DshAdapter {
    fn is_installed_fallback(&self, home: Option<&Path>) -> bool {
        resolve_desktop_app(home).is_some()
    }

    fn tui_shell_override(
        &self,
        resolved_bin: Option<&str>,
        user_shell: Option<&str>,
    ) -> Option<(String, Vec<String>)> {
        if resolved_bin.is_some() && has_tui_profile() {
            return None;
        }
        let exe = std::env::current_exe().ok()?;
        Some(build_dsh_tty_shell(&exe, user_shell))
    }

    fn headless_command_override(
        &self,
        is_remote: bool,
        resolved_local: Option<&str>,
        prompt: &str,
        permission: AgentPermissionMode,
        extra_args: &str,
        _continue_session: bool,
    ) -> Option<String> {
        if is_remote || resolved_local.is_some() {
            return None;
        }
        let exe = std::env::current_exe().ok()?;
        Some(build_dsh_tty_headless_command(
            &exe, prompt, permission, extra_args,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::AgentKind;

    #[test]
    fn build_dsh_tty_shell_and_headless_command_format_safely() {
        let exe = Path::new("/Applications/Tinc.app/Contents/MacOS/tinc");
        let (sh, args) = build_dsh_tty_shell(exe, Some("/bin/zsh"));
        assert_eq!(sh, "/bin/zsh");
        assert_eq!(
            args,
            vec!["-lic", "exec /Applications/Tinc.app/Contents/MacOS/tinc dsh-tty"]
        );

        assert_eq!(
            build_dsh_tty_headless_command(
                exe,
                "--explain error",
                AgentPermissionMode::AllowAll,
                "--name \"my  task\" --effort high",
            ),
            "/Applications/Tinc.app/Contents/MacOS/tinc dsh-tty --once --quiet --approve --name \"my  task\" --effort high -- '--explain error'"
        );
    }

    #[test]
    fn dsh_adapter_dispatches_via_agent_kind() {
        assert!(AgentKind::Dsh.adapter().is_some());
        assert!(AgentKind::Claude.adapter().is_none());

        let adapter = AgentKind::Dsh.adapter().unwrap();
        // 远端窗格或本机已有 dsh 二进制时不覆盖，交由标准 headless 命令构造
        assert!(
            adapter
                .headless_command_override(true, None, "hi", AgentPermissionMode::Safe, "", false)
                .is_none()
        );
        assert!(
            adapter
                .headless_command_override(
                    false,
                    Some("dsh"),
                    "hi",
                    AgentPermissionMode::Safe,
                    "",
                    false,
                )
                .is_none()
        );
        // 本机无 dsh 二进制时回退到内置 tinc dsh-tty --once --quiet
        let cmd = adapter
            .headless_command_override(false, None, "hi", AgentPermissionMode::Safe, "", false)
            .expect("local fallback command");
        assert!(cmd.contains("dsh-tty --once --quiet -- 'hi'"));
    }
}
