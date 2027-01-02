//! 命令行公开手册源与结构解析（同时供 `tinc --help` 与界面「使用手册 → 命令行」使用）。

pub const CLI_MANUAL_INTRO_ZH: &str = "Tinc 独立终端 CLI（面向 AI Coding Agent 与自动化脚本）";
pub const CLI_MANUAL_INTRO_EN: &str = "Tinc standalone terminal CLI (for AI Coding Agents & automation scripts)";

/// 统一纯文本手册源（`## 分组标题` / 无缩进条目 / 两空格缩进说明）。
/// 修改这里会同时更新 `tinc --help` 与界面「使用手册 → 命令行」。
pub const CLI_MANUAL_ZH: &str = "\
## 用法
tinc
  启动 Tinc 图形界面
tinc --version | -v
  显示 Tinc 版本号
tinc --help | -h
  显示此帮助信息
tinc ls [--json]
  列出所有窗口、标签与窗格（含 tag、OSC 7501 状态与 Agent 识别）
tinc new [--cwd <dir>] [--cmd <c>] [--tag <name>] [--env KEY=VAL]
  新建终端标签（可选绑定语义标签与环境变量）
tinc split [--pane <id> | --target-tag <t>] [--direction h|v] [--cwd <dir>] [--cmd <c>] [--tag <name>]
  拆分指定或当前窗格（默认左右拆分 h，可选上下拆分 v 与绑定标签）
tinc send [--pane <id> | --tag <t> | --tags <t,t>] [--paste] [--enter] [--wait [done|blocked|error|idle|any]] [--timeout <ms>] <text>
  向指定、当前或批量标签窗格发送输入（可选括号粘贴与原子化等待完成）
tinc wait [--pane <id> | --panes <id,id> | --tag <t> | --tags <t,t>] [--mode any|all] [--until done|blocked|error|idle|any] [--timeout <ms>]
  事件驱动等待单个或多个窗格达到指定状态或命令结束
tinc watch [--pane <id> | --tag <t>]
  长连接持续订阅终端与 Agent 语义事件流（NDJSON 输出）
tinc capture [--pane <id> | --tag <t>] [--lines <n>] [--last-command] [--ansi] [--json]
  抓取窗格最近文本（可选保留 ANSI 颜色），或按 OSC 133 抓取上一条命令
tinc focus [--pane <id> | --tag <t>]
  切换到并聚焦指定窗格
tinc close [--pane <id> | --tag <t>]
  关闭指定或当前窗格（程序化关闭，无需弹窗确认）
tinc clear [--pane <id> | --tag <t>]
  清空指定或当前窗格屏幕与回滚历史
tinc zoom [--pane <id> | --tag <t>]
  切换指定或当前窗格的最大化状态
tinc rename [--pane <id> | --tag <t>] (<name> | --clear)
  重命名指定或当前窗格所在标签页（--clear 恢复自动标题）
tinc tag [--pane <id>] (<name> | --clear)
  为指定或当前窗格设置/清除语义标签
tinc mcp [--print-config]
  启动内置 stdio MCP Server，或打印客户端配置片段
tinc preview [--close] <file...>
  调起 macOS Quick Look 速览本地文件/图片/PDF（支持 - 从 stdin 读取，--close 关闭）
tinc status [--pane <id>] [--json]
  查看窗格的 OSC 7501 程序状态
tinc skill [--install | --uninstall]
  输出、安装或卸载统一标准 Agent Skill（~/.agents/skills/tinc/SKILL.md）
tinc serve [--no-web] [--ipc-socket <p>] [--no-ipc] [--listen 127.0.0.1:7501]
  启动无头保活服务（daemon 模式 + $TINC_SOCKET IPC，可选纯无头或同时开启 Web）
tinc web [--mode bridge|daemon] [--listen 127.0.0.1:7501] [--base-path <p>] | passwd
  启动浏览器远程网关（bridge 桌面伴生 / daemon 独立保活，默认端口 7501），或设置访问密码

## 环境变量（在 Tinc 终端内自动注入）
TERM_PROGRAM=tinc   TINC_SOCKET   TINC_WINDOW   TINC_PANE
";

pub const CLI_MANUAL_EN: &str = "\
## Usage
tinc
  Launch Tinc GUI
tinc --version | -v
  Show Tinc version
tinc --help | -h
  Show this help message
tinc ls [--json]
  List all windows, tabs, and panes (with tag, OSC 7501 status, and detected agent)
tinc new [--cwd <dir>] [--cmd <c>] [--tag <name>] [--env KEY=VAL]
  Open a new terminal tab (with optional semantic tag & env)
tinc split [--pane <id> | --target-tag <t>] [--direction h|v] [--cwd <dir>] [--cmd <c>] [--tag <name>]
  Split the target or active pane (default h side-by-side, optional v top-bottom & tag)
tinc send [--pane <id> | --tag <t> | --tags <t,t>] [--paste] [--enter] [--wait [done|blocked|error|idle|any]] [--timeout <ms>] <text>
  Send input to one pane or batch tags (optional bracketed paste & atomic wait)
tinc wait [--pane <id> | --panes <id,id> | --tag <t> | --tags <t,t>] [--mode any|all] [--until done|blocked|error|idle|any] [--timeout <ms>]
  Event-driven wait for one or more panes to reach a status or finish a command
tinc watch [--pane <id> | --tag <t>]
  Stream live terminal & Agent semantic events as NDJSON over the local socket
tinc capture [--pane <id> | --tag <t>] [--lines <n>] [--last-command] [--ansi] [--json]
  Capture recent pane output (with optional ANSI styles) or OSC 133 last command output
tinc focus [--pane <id> | --tag <t>]
  Switch to and focus the specified pane
tinc close [--pane <id> | --tag <t>]
  Close the target or active pane programmatically without confirmation
tinc clear [--pane <id> | --tag <t>]
  Clear the target or active pane screen and scrollback
tinc zoom [--pane <id> | --tag <t>]
  Toggle split pane zoom for the target or active pane
tinc rename [--pane <id> | --tag <t>] (<name> | --clear)
  Rename the target or active tab (--clear resets custom title)
tinc tag [--pane <id>] (<name> | --clear)
  Set or clear the semantic tag on a pane
tinc mcp [--print-config]
  Start built-in stdio MCP Server, or print client config snippet
tinc preview [--close] <file...>
  Preview local files, images, or PDFs via macOS Quick Look (supports - from stdin, --close)
tinc status [--pane <id>] [--json]
  Inspect OSC 7501 program status of panes
tinc skill [--install | --uninstall]
  Print, install, or uninstall the unified Agent Skill (~/.agents/skills/tinc/SKILL.md)
tinc serve [--no-web] [--ipc-socket <p>] [--no-ipc] [--listen 127.0.0.1:7501]
  Start headless keep-alive service (daemon mode + $TINC_SOCKET IPC, with optional Web UI)
tinc web [--mode bridge|daemon] [--listen 127.0.0.1:7501] [--base-path <p>] | passwd
  Start the browser gateway (bridge companion / daemon keep-alive, default port 7501) or set password

## Environment variables (auto-injected inside Tinc terminals)
TERM_PROGRAM=tinc   TINC_SOCKET   TINC_WINDOW   TINC_PANE
";

/// 按当前界面语言返回命令行手册纯文本源。
pub fn manual_text() -> &'static str {
    crate::i18n::tr(CLI_MANUAL_ZH, CLI_MANUAL_EN)
}

/// 解析统一纯文本手册源（`## 分组` / 无缩进条目 / 两空格缩进说明）。
pub fn parse_manual_sections(text: &str) -> Vec<(&str, Vec<(&str, &str)>)> {
    let mut sections: Vec<(&str, Vec<(&str, &str)>)> = Vec::new();
    for raw in text.lines() {
        if let Some(title) = raw.strip_prefix("## ") {
            let title = title.trim();
            if !title.is_empty() {
                sections.push((title, Vec::new()));
            }
        } else if let Some(desc) = raw.strip_prefix("  ") {
            let desc = desc.trim();
            if let Some((_, entries)) = sections.last_mut()
                && let Some(last) = entries.last_mut()
            {
                last.1 = desc;
            }
        } else {
            let usage = raw.trim();
            if !usage.is_empty() {
                if sections.is_empty() {
                    sections.push(("", Vec::new()));
                }
                if let Some((_, entries)) = sections.last_mut() {
                    entries.push((usage, ""));
                }
            }
        }
    }
    sections
}

/// 按当前界面语言生成 CLI `--help` 文本；内容来自与界面手册共用的纯文本源。
pub fn help_text() -> String {
    let mut out = String::from(crate::i18n::tr(CLI_MANUAL_INTRO_ZH, CLI_MANUAL_INTRO_EN));
    for (title, entries) in parse_manual_sections(manual_text()) {
        out.push_str("\n\n");
        out.push_str(title);
        out.push(':');
        out.push('\n');
        for (usage, description) in entries {
            let prefix_len = usage.chars().count() + 2;
            out.push_str("  ");
            out.push_str(usage);
            if description.is_empty() {
                out.push('\n');
            } else if prefix_len <= 36 {
                for _ in prefix_len..38 {
                    out.push(' ');
                }
                out.push_str(description);
                out.push('\n');
            } else {
                out.push('\n');
                for _ in 0..38 {
                    out.push(' ');
                }
                out.push_str(description);
                out.push('\n');
            }
        }
    }
    out
}


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cli_manual_plain_text_zh_and_en_match_structure() {
        let zh = parse_manual_sections(CLI_MANUAL_ZH);
        let en = parse_manual_sections(CLI_MANUAL_EN);
        assert_eq!(zh.len(), en.len());
        assert_eq!(zh.len(), 2);
        for (sz, se) in zh.iter().zip(en.iter()) {
            assert_eq!(sz.1.len(), se.1.len());
            for (ez, ee) in sz.1.iter().zip(se.1.iter()) {
                assert_eq!(ez.0, ee.0);
            }
        }
        let help = help_text();
        assert!(help.contains("tinc ls [--json]"));
        assert!(help.contains("TERM_PROGRAM=tinc"));
    }
}
