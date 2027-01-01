//! Agent Skill 文档、`SKILL.md` 安装/卸载与 MCP 配置文档（无 GUI/Agent 探测依赖）。

use std::path::{Path, PathBuf};

use crate::i18n::is_en;

fn home_dir() -> Result<PathBuf, String> {
    crate::paths::cached_home()
        .map(PathBuf::from)
        .ok_or_else(|| crate::i18n::tr("未找到 HOME 环境变量", "HOME environment variable not set").to_owned())
}

/// 返回跨工具统一的 Tinc `SKILL.md` 安装路径（`~/.agents/skills/tinc/SKILL.md`）。
pub fn skill_path(home: &Path) -> PathBuf {
    home.join(".agents")
        .join("skills")
        .join("tinc")
        .join("SKILL.md")
}

/// 检查 `~/.agents/skills/tinc/SKILL.md` 是否已安装。
pub fn is_skill_installed() -> bool {
    home_dir().ok().is_some_and(|home| skill_path(&home).is_file())
}

/// 安装或更新统一标准位置的 `SKILL.md`（`~/.agents/skills/tinc/SKILL.md`）。
///
/// # Errors
///
/// 当 `$HOME` 缺失、目录创建失败或文件写入失败时返回错误描述。
pub fn install_skill() -> Result<String, String> {
    let home = home_dir()?;
    let target = skill_path(&home);
    if let Some(parent) = target.parent() {
        std::fs::create_dir_all(parent).map_err(|e| {
            crate::i18n::tr_fmt!("创建目录失败：{e}", "Failed to create directory: {e}")
        })?;
    }
    crate::paths::write_atomic(&target, SKILL_MD, false).map_err(|e| {
        crate::i18n::tr_fmt!("写入 Skill 失败：{e}", "Failed to write Skill: {e}")
    })?;
    Ok(crate::i18n::tr_fmt!(
        "已安装 Skill：{}",
        "Installed Skill: {}";
        target.display()
    ))
}

/// 卸载 `~/.agents/skills/tinc/SKILL.md`，若 `tinc/` 目录已空则顺带清理。
///
/// # Errors
///
/// 当 `$HOME` 缺失或删除文件失败（非 `NotFound`）时返回错误描述。
pub fn uninstall_skill() -> Result<String, String> {
    let home = home_dir()?;
    let target = skill_path(&home);
    match std::fs::remove_file(&target) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => {
            return Err(crate::i18n::tr_fmt!(
                "卸载 Skill 失败：{e}",
                "Failed to uninstall Skill: {e}"
            ));
        }
    }
    if let Some(parent) = target.parent() {
        let _ = std::fs::remove_dir(parent);
    }
    Ok(crate::i18n::tr_fmt!(
        "已卸载 Skill：{}",
        "Uninstalled Skill: {}";
        target.display()
    ))
}

/// 返回复制到剪贴板的标准 MCP JSON 配置片段（适用于 Claude Code / Antigravity / Grok Build）。
pub fn mcp_json_snippet() -> &'static str {
    r#"{
  "mcpServers": {
    "tinc": {
      "command": "tinc",
      "args": ["mcp"]
    }
  }
}"#
}

/// 返回涵盖 Claude Code、Antigravity、Codex 的完整 MCP 接入说明。
pub fn mcp_full_config_doc() -> String {
    if is_en() {
        format!(
            "\
# Tinc Built-in MCP Server (stdio JSON-RPC 2.0)
# Prerequisite: install `tinc` to PATH via Settings -> Integrations -> Install tinc command (or use its absolute path)

## 1. Claude Code (one-line CLI setup)
claude mcp add tinc -- tinc mcp

## 2. Claude Code / Antigravity / Grok Build (JSON config)
{}

## 3. Codex CLI (~/.codex/config.toml)
[mcp_servers.tinc]
command = \"tinc\"
args = [\"mcp\"]",
            mcp_json_snippet()
        )
    } else {
        format!(
            "\
# Tinc 内置 MCP Server（stdio JSON-RPC 2.0）
# 前提：已通过「设置 → 集成 → 安装 tinc 命令」将 tinc 安装到 PATH（或使用绝对路径）

## 1. Claude Code（命令行一键添加）
claude mcp add tinc -- tinc mcp

## 2. Claude Code / Antigravity / Grok Build（JSON 配置）
{}

## 3. Codex CLI（~/.codex/config.toml）
[mcp_servers.tinc]
command = \"tinc\"
args = [\"mcp\"]",
            mcp_json_snippet()
        )
    }
}

/// 内嵌的 Tinc Agent Skill 文档（供 `tinc skill` 输出及安装到 `~/.agents/skills/tinc/SKILL.md`）。
pub const SKILL_MD: &str = r#"---
name: tinc
description: Control panes, run parallel tasks, wait for agent states, capture structured command output, and report OSC 7501 status inside the Tinc terminal.
---

# Tinc Terminal Control

When running inside Tinc (`TERM_PROGRAM=tinc`, `$TINC_SOCKET`, `$TINC_WINDOW`, `$TINC_PANE` are set), you can control Tinc panes via the `tinc` CLI or the built-in MCP server (`tinc mcp`):

## Commands
- `tinc ls --json` — List all windows, tabs, and panes, including their `pane` id, semantic `tag`, `cwd`, `process`, detected `agent`, and OSC 7501 `status` (`idle`, `working`, `blocked`, `done`, `error`) and `progress`.
- `tinc split [--direction h|v] [--target-tag <t>] [--tag <name>] --cwd <dir> --cmd "<command>"` — Open a horizontal (`h`, default) or vertical (`v`) split pane and optionally assign a semantic tag.
- `tinc new [--tag <name>] [--env KEY=VAL] --cwd <dir> --cmd "<command>"` — Open a new tab with an optional semantic tag and environment variables.
- `tinc rename [--pane <id> | --tag <t>] (<name> | --clear)` — Rename a tab programmatically (`--clear` resets to auto title).
- `tinc tag [--pane <id>] <name>` / `tinc tag [--pane <id>] --clear` — Set or clear a pane's semantic tag for stable addressing.
- `tinc send [--pane <id> | --tag <t> | --tags a,b] [--paste] --enter "<command>"` — Send input to a pane or batch of tagged panes (`--paste` uses bracketed paste and normalizes newlines). Add `--wait [done|blocked|error|idle|any]` for single-pane atomic wait.
- `tinc wait [--pane <id> | --panes 1,2 | --tag <t> | --tags a,b] [--mode any|all] --until done --timeout 120000` — Event-driven wait for one or multiple panes (no polling needed).
- `tinc capture [--pane <id> | --tag <t>] [--last-command] [--ansi] [--lines 200] [--json]` — Read recent output (use `--ansi` to preserve SGR styles/colors), or use `--last-command --json` to capture structured OSC 133 command metadata (`command`, `cwd`, `exit_code`, `duration_ms`, `running`, `text`).
- `tinc focus [--pane <id> | --tag <t>]` — Focus a pane in Tinc.
- `tinc close [--pane <id> | --tag <t>]` — Programmatically close a pane without confirmation dialogs.
- `tinc clear [--pane <id> | --tag <t>]` — Clear a pane's screen and scrollback buffer.
- `tinc zoom [--pane <id> | --tag <t>]` — Toggle split zoom for a pane.
- `tinc preview [--close] <file...>` — Preview one or more local files (images, PDFs, media, documents) via macOS Quick Look (`QLPreviewPanel`, supports `-` from stdin and `--close`).
- `tinc mcp [--print-config]` — Start the built-in stdio MCP server or print client MCP configuration snippets.
- `tinc skill [--install | --uninstall]` — Print, install, or uninstall this Skill at `~/.agents/skills/tinc/SKILL.md`.

## Reporting Program Status (OSC 7501)
Tinc natively renders OSC 7501 status indicators, progress bars, and macOS notifications:
- Working with progress: `printf '\e]7501;state=working:progress=45\e\\'`
- Waiting for user permission/question: `printf '\e]7501;state=blocked:kind=permission\e\\'`
- Finished: `printf '\e]7501;state=done\e\\'`
- Error: `printf '\e]7501;state=error\e\\'`
- Clear: `printf '\e]7501;state=clear\e\\'`
"#;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn skill_path_uses_unified_agents_dir() {
        let home = Path::new("/tmp/tinc-test-home");
        assert_eq!(
            skill_path(home),
            home.join(".agents")
                .join("skills")
                .join("tinc")
                .join("SKILL.md")
        );
    }
}
