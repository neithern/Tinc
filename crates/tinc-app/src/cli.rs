//! 面向 AI Agent 与自动化脚本的 `tinc` CLI 子命令。
//!
//! 当命令行首参命中子命令（`ls`、`new`、`split`、`send`、`wait`、`capture`、`focus`、`close`、
//! `clear`、`zoom`、`tag`、`status`、`hooks`、`skill`、`--help`、`--version`）时直接以无界面 CLI 模式执行并退出；否则由 `tinc_app::run()` 启动桌面窗口。

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

use crate::ipc::{
    DEFAULT_WAIT_TIMEOUT_MS, MAX_WAIT_TIMEOUT_MS, SplitDirection, WaitCondition, WaitMode,
    json_string, send_request, send_request_with_timeout, stream_request,
};

/// 若命令行参数属于 CLI 控制子命令，则执行并返回退出码；否则返回 `None` 交由 GUI 启动。
pub fn try_run(args: &[String]) -> Option<ExitCode> {
    let first = args.first()?.as_str();
    match first {
        "ls" | "list" => Some(cmd_ls(&args[1..])),
        "new" => Some(cmd_new(&args[1..])),
        "split" => Some(cmd_split(&args[1..])),
        "send" => Some(cmd_send(&args[1..])),
        "wait" => Some(cmd_wait(&args[1..])),
        "watch" => Some(cmd_watch(&args[1..])),
        "capture" => Some(cmd_capture(&args[1..])),
        "focus" => Some(cmd_focus(&args[1..])),
        "close" => Some(cmd_pane_op("close", &args[1..])),
        "clear" => Some(cmd_pane_op("clear", &args[1..])),
        "zoom" => Some(cmd_pane_op("zoom", &args[1..])),
        "rename" => Some(cmd_rename(&args[1..])),
        "tag" => Some(cmd_tag(&args[1..])),
        "mcp" => Some(cmd_mcp(&args[1..])),
        "preview" => Some(cmd_preview(&args[1..])),
        "status" => Some(cmd_status(&args[1..])),
        "hooks" => Some(cmd_hooks(&args[1..])),
        "skill" => Some(cmd_skill(&args[1..])),
        "--version" | "-v" | "-V" | "version" => {
            println!("tinc {}", winc_version::VERSION);
            Some(ExitCode::SUCCESS)
        }
        "--help" | "-h" | "help" => {
            print_help();
            Some(ExitCode::SUCCESS)
        }
        _ => None,
    }
}

const HELP_TEXT_ZH: &str = "\
Tinc 独立终端 CLI（面向 AI Coding Agent 与自动化脚本）

用法:
  tinc                                启动 Tinc 图形界面
  tinc --version | -v                 显示 Tinc 版本号
  tinc --help | -h                    显示此帮助信息
  tinc ls [--json]                    列出所有窗口、标签与窗格（含 tag、OSC 7501 状态与 Agent 识别）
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
  tinc zoom [--pane <id> | --tag <t>] 切换指定或当前窗格的最大化状态
  tinc rename [--pane <id> | --tag <t>] (<name> | --clear)
                                      重命名指定或当前窗格所在标签页（--clear 恢复自动标题）
  tinc tag [--pane <id>] (<name> | --clear)
                                      为指定或当前窗格设置/清除语义标签
  tinc mcp [--print-config]           启动内置 stdio MCP Server，或打印客户端配置片段
  tinc preview [--close] <file...>    调起 macOS Quick Look 速览本地文件/图片/PDF（支持 - 从 stdin 读取，--close 关闭）
  tinc status [--pane <id>] [--json]  查看窗格的 OSC 7501 程序状态
  tinc hooks [--install-claude | --install-codex | --install-agy | --install-all | --print-claude | --print-codex | --print-agy | --print-remote]
                                      生成或安装多 Agent Hooks/Notify → OSC 7501 桥接脚本（`--print-remote` 输出 SSH/tmux 远端一键安装脚本）
  tinc skill [--install-<agent> | --install-all]
                                      输出或安装 Agent Skill 文档（支持 claude/codex/agy/opencode/copilot/dsh/qoder/pi/grok/kimi）

环境变量（在 Tinc 终端内自动注入）:
  TERM_PROGRAM=tinc   TINC_SOCKET   TINC_WINDOW   TINC_PANE";

const HELP_TEXT_EN: &str = "\
Tinc standalone terminal CLI (for AI Coding Agents & automation scripts)

Usage:
  tinc                                Launch Tinc GUI
  tinc --version | -v                 Show Tinc version
  tinc --help | -h                    Show this help message
  tinc ls [--json]                    List all windows, tabs, and panes (with tag, OSC 7501 status, and detected agent)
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
  tinc zoom [--pane <id> | --tag <t>] Toggle split pane zoom for the target or active pane
  tinc rename [--pane <id> | --tag <t>] (<name> | --clear)
                                      Rename the target or active tab (--clear resets custom title)
  tinc tag [--pane <id>] (<name> | --clear)
                                      Set or clear the semantic tag on a pane
  tinc mcp [--print-config]           Start built-in stdio MCP Server, or print client config snippet
  tinc preview [--close] <file...>    Preview local files, images, or PDFs via macOS Quick Look (supports - from stdin, --close)
  tinc status [--pane <id>] [--json]  Inspect OSC 7501 program status of panes
  tinc hooks [--install-claude | --install-codex | --install-agy | --install-all | --print-claude | --print-codex | --print-agy | --print-remote]
                                      Generate or install Agent Hooks/Notify -> OSC 7501 bridge scripts (`--print-remote` prints SSH/tmux installer)
  tinc skill [--install-<agent> | --install-all]
                                      Print or install Agent Skill docs (claude/codex/agy/opencode/copilot/dsh/qoder/pi/grok/kimi)

Environment variables (auto-injected inside Tinc terminals):
  TERM_PROGRAM=tinc   TINC_SOCKET   TINC_WINDOW   TINC_PANE";

pub(crate) fn help_text() -> &'static str {
    crate::i18n::tr(HELP_TEXT_ZH, HELP_TEXT_EN)
}

fn print_help() {
    println!("{}", help_text());
}

/// 生成新版本首次启动时写入终端的欢迎帮助字节流（使用 `\r\n` 换行）。
pub(crate) fn welcome_help_replay() -> Vec<u8> {
    let mut out = format!("\x1b[1mTinc v{}\x1b[0m\r\n\r\n", winc_version::VERSION);
    for line in help_text().lines() {
        out.push_str(line);
        out.push_str("\r\n");
    }
    out.push_str("\r\n");
    out.into_bytes()
}

fn default_pane() -> Option<u16> {
    std::env::var("TINC_PANE").ok()?.parse::<u16>().ok()
}

fn cmd_ls(args: &[String]) -> ExitCode {
    let _json = args.iter().any(|a| a == "--json");
    match send_request(r#"{"op":"ls"}"#) {
        Ok(resp) => {
            println!("{resp}");
            exit_from_json(&resp)
        }
        Err(err) => {
            eprintln!("tinc ls: {err}");
            ExitCode::FAILURE
        }
    }
}

fn parse_u16_flag(cmd: &str, flag: &str, val: Option<&String>) -> Result<u16, ExitCode> {
    let Some(raw) = val else {
        eprintln!("{}", crate::i18n::tr_fmt!("tinc {cmd}: {flag} 需要指定整数窗格编号", "tinc {cmd}: {flag} requires an integer pane ID"));
        return Err(ExitCode::FAILURE);
    };
    raw.parse::<u16>().map_err(|_| {
        eprintln!("{}", crate::i18n::tr_fmt!("tinc {cmd}: 无效的 {flag} 参数值 `{raw}`", "tinc {cmd}: invalid {flag} value `{raw}`"));
        ExitCode::FAILURE
    })
}

fn parse_u64_flag(cmd: &str, flag: &str, val: Option<&String>) -> Result<u64, ExitCode> {
    let Some(raw) = val else {
        eprintln!("{}", crate::i18n::tr_fmt!("tinc {cmd}: {flag} 需要指定毫秒整数", "tinc {cmd}: {flag} requires a millisecond integer"));
        return Err(ExitCode::FAILURE);
    };
    raw.parse::<u64>().map_err(|_| {
        eprintln!("{}", crate::i18n::tr_fmt!("tinc {cmd}: 无效的 {flag} 参数值 `{raw}`", "tinc {cmd}: invalid {flag} value `{raw}`"));
        ExitCode::FAILURE
    })
}

fn parse_usize_flag(cmd: &str, flag: &str, val: Option<&String>) -> Result<usize, ExitCode> {
    let Some(raw) = val else {
        eprintln!("{}", crate::i18n::tr_fmt!("tinc {cmd}: {flag} 需要指定正整数", "tinc {cmd}: {flag} requires a positive integer"));
        return Err(ExitCode::FAILURE);
    };
    raw.parse::<usize>().map_err(|_| {
        eprintln!("{}", crate::i18n::tr_fmt!("tinc {cmd}: 无效的 {flag} 参数值 `{raw}`", "tinc {cmd}: invalid {flag} value `{raw}`"));
        ExitCode::FAILURE
    })
}

fn parse_str_flag(cmd: &str, flag: &str, val: Option<&String>) -> Result<String, ExitCode> {
    let Some(raw) = val else {
        eprintln!("{}", crate::i18n::tr_fmt!("tinc {cmd}: {flag} 需要指定参数值", "tinc {cmd}: {flag} requires a value"));
        return Err(ExitCode::FAILURE);
    };
    Ok(raw.clone())
}

fn reject_unknown_arg(cmd: &str, arg: &str) -> ExitCode {
    eprintln!("{}", crate::i18n::tr_fmt!("tinc {cmd}: 未知参数 `{arg}`", "tinc {cmd}: unknown argument `{arg}`"));
    ExitCode::FAILURE
}

fn cmd_status(args: &[String]) -> ExitCode {
    let mut pane = default_pane();
    let mut i = 0;
    while i < args.len() {
        if args[i] == "--pane" {
            match parse_u16_flag("status", "--pane", args.get(i + 1)) {
                Ok(id) => pane = Some(id),
                Err(code) => return code,
            }
            i += 2;
            continue;
        }
        return reject_unknown_arg("status", &args[i]);
    }
    match send_request(r#"{"op":"ls"}"#) {
        Ok(resp) => {
            if let Some(p) = pane {
                println!("{{\"filter_pane\":{p},\"result\":{resp}}}");
            } else {
                println!("{resp}");
            }
            exit_from_json(&resp)
        }
        Err(err) => {
            eprintln!("tinc status: {err}");
            ExitCode::FAILURE
        }
    }
}

fn cmd_new(args: &[String]) -> ExitCode {
    let mut cwd: Option<String> = None;
    let mut cmd: Option<String> = None;
    let mut tag: Option<String> = None;
    let mut envs: Vec<(String, String)> = Vec::new();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--cwd" => {
                match parse_str_flag("new", "--cwd", args.get(i + 1)) {
                    Ok(v) => cwd = Some(v),
                    Err(code) => return code,
                }
                i += 2;
            }
            "--cmd" => {
                match parse_str_flag("new", "--cmd", args.get(i + 1)) {
                    Ok(v) => cmd = Some(v),
                    Err(code) => return code,
                }
                i += 2;
            }
            "--tag" => {
                match parse_str_flag("new", "--tag", args.get(i + 1)) {
                    Ok(v) => tag = Some(v),
                    Err(code) => return code,
                }
                i += 2;
            }
            "--env" | "-e" => {
                match parse_str_flag("new", "--env", args.get(i + 1)) {
                    Ok(v) => {
                        if let Some((k, val)) = v.split_once('=')
                            && !k.is_empty()
                        {
                            envs.push((k.to_owned(), val.to_owned()));
                        } else {
                            eprintln!(
                                "{}",
                                crate::i18n::tr(
                                    "tinc new: --env 需要 KEY=VALUE 格式",
                                    "tinc new: --env requires KEY=VALUE format",
                                )
                            );
                            return ExitCode::FAILURE;
                        }
                    }
                    Err(code) => return code,
                }
                i += 2;
            }
            other => return reject_unknown_arg("new", other),
        }
    }
    let mut payload = String::from(r#"{"op":"new""#);
    if let Some(cwd) = cwd {
        payload.push_str(&format!(",\"cwd\":{}", json_string(&cwd)));
    }
    if let Some(cmd) = cmd {
        payload.push_str(&format!(",\"cmd\":{}", json_string(&cmd)));
    }
    if let Some(tag) = tag {
        payload.push_str(&format!(",\"tag\":{}", json_string(&tag)));
    }
    if !envs.is_empty() {
        let pairs: Vec<String> = envs
            .iter()
            .map(|(k, v)| format!("{}:{}", json_string(k), json_string(v)))
            .collect();
        payload.push_str(&format!(",\"env\":{{{}}}", pairs.join(",")));
    }
    payload.push('}');
    match send_request(&payload) {
        Ok(resp) => {
            println!("{resp}");
            exit_from_json(&resp)
        }
        Err(err) => {
            eprintln!("tinc new: {err}");
            ExitCode::FAILURE
        }
    }
}

fn cmd_split(args: &[String]) -> ExitCode {
    let mut pane: Option<u16> = None;
    let mut target_tag: Option<String> = None;
    let mut direction: Option<SplitDirection> = None;
    let mut cwd: Option<String> = None;
    let mut cmd: Option<String> = None;
    let mut tag: Option<String> = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--pane" => {
                match parse_u16_flag("split", "--pane", args.get(i + 1)) {
                    Ok(id) => pane = Some(id),
                    Err(code) => return code,
                }
                i += 2;
            }
            "--target-tag" => {
                match parse_str_flag("split", "--target-tag", args.get(i + 1)) {
                    Ok(v) => target_tag = Some(v),
                    Err(code) => return code,
                }
                i += 2;
            }
            "--direction" | "-d" => {
                let Some(val) = args.get(i + 1) else {
                    eprintln!(
                        "{}",
                        crate::i18n::tr(
                            "tinc split: --direction 需要指定方向（h|v）",
                            "tinc split: --direction requires a value (h|v)",
                        )
                    );
                    return ExitCode::FAILURE;
                };
                let Some(dir) = SplitDirection::parse(val) else {
                    eprintln!("{}", crate::i18n::tr_fmt!("tinc split: 不支持的拆分方向 `{val}`（可选：h|v）", "tinc split: unsupported split direction `{val}` (expected: h|v)"));
                    return ExitCode::FAILURE;
                };
                direction = Some(dir);
                i += 2;
            }
            "--cwd" => {
                match parse_str_flag("split", "--cwd", args.get(i + 1)) {
                    Ok(v) => cwd = Some(v),
                    Err(code) => return code,
                }
                i += 2;
            }
            "--cmd" => {
                match parse_str_flag("split", "--cmd", args.get(i + 1)) {
                    Ok(v) => cmd = Some(v),
                    Err(code) => return code,
                }
                i += 2;
            }
            "--tag" => {
                match parse_str_flag("split", "--tag", args.get(i + 1)) {
                    Ok(v) => tag = Some(v),
                    Err(code) => return code,
                }
                i += 2;
            }
            other => return reject_unknown_arg("split", other),
        }
    }
    if pane.is_none() && target_tag.is_none() {
        pane = default_pane();
    }
    let mut payload = String::from(r#"{"op":"split""#);
    if let Some(pane) = pane {
        payload.push_str(&format!(",\"pane\":{pane}"));
    }
    if let Some(target_tag) = target_tag {
        payload.push_str(&format!(",\"target_tag\":{}", json_string(&target_tag)));
    }
    if let Some(dir) = direction {
        let d = match dir {
            SplitDirection::Horizontal => "h",
            SplitDirection::Vertical => "v",
        };
        payload.push_str(&format!(",\"direction\":\"{d}\""));
    }
    if let Some(cwd) = cwd {
        payload.push_str(&format!(",\"cwd\":{}", json_string(&cwd)));
    }
    if let Some(cmd) = cmd {
        payload.push_str(&format!(",\"cmd\":{}", json_string(&cmd)));
    }
    if let Some(tag) = tag {
        payload.push_str(&format!(",\"tag\":{}", json_string(&tag)));
    }
    payload.push('}');
    match send_request(&payload) {
        Ok(resp) => {
            println!("{resp}");
            exit_from_json(&resp)
        }
        Err(err) => {
            eprintln!("tinc split: {err}");
            ExitCode::FAILURE
        }
    }
}

fn cmd_send(args: &[String]) -> ExitCode {
    let mut pane: Option<u16> = None;
    let mut tag: Option<String> = None;
    let mut tags: Vec<String> = Vec::new();
    let mut paste = false;
    let mut enter = false;
    let mut wait: Option<WaitCondition> = None;
    let mut timeout_ms: Option<u64> = None;
    let mut parts = Vec::new();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--pane" => {
                match parse_u16_flag("send", "--pane", args.get(i + 1)) {
                    Ok(id) => pane = Some(id),
                    Err(code) => return code,
                }
                i += 2;
            }
            "--tag" => {
                match parse_str_flag("send", "--tag", args.get(i + 1)) {
                    Ok(v) => tag = Some(v),
                    Err(code) => return code,
                }
                i += 2;
            }
            "--tags" => {
                match parse_str_flag("send", "--tags", args.get(i + 1)) {
                    Ok(val) => {
                        for part in val.split(',').map(str::trim).filter(|s| !s.is_empty()) {
                            tags.push(part.to_owned());
                        }
                    }
                    Err(code) => return code,
                }
                i += 2;
            }
            "--paste" | "-p" => {
                paste = true;
                i += 1;
            }
            "--enter" | "-e" => {
                enter = true;
                i += 1;
            }
            "--wait" | "-w" => {
                if let Some(next) = args.get(i + 1)
                    && let Some(cond) = WaitCondition::parse(next)
                {
                    wait = Some(cond);
                    i += 2;
                } else {
                    wait = Some(WaitCondition::Any);
                    i += 1;
                }
            }
            "--timeout" => {
                match parse_u64_flag("send", "--timeout", args.get(i + 1)) {
                    Ok(ms) => timeout_ms = Some(ms),
                    Err(code) => return code,
                }
                i += 2;
            }
            "--" => {
                parts.extend(args[i + 1..].iter().cloned());
                break;
            }
            other if other.starts_with("--") => return reject_unknown_arg("send", other),
            other => {
                parts.push(other.to_owned());
                i += 1;
            }
        }
    }
    if !tags.is_empty() && wait.is_some() {
        eprintln!(
            "{}",
            crate::i18n::tr(
                "tinc send: --tags 暂不支持与 --wait 同时使用，请先执行 tinc send --tags ... 再执行 tinc wait --tags ...",
                "tinc send: --tags cannot be combined with --wait; run `tinc send --tags ...` followed by `tinc wait --tags ...`",
            )
        );
        return ExitCode::FAILURE;
    }
    if pane.is_none() && tag.is_none() && tags.is_empty() {
        pane = default_pane();
    }
    let text = parts.join(" ");
    let mut payload = format!(
        r#"{{"op":"send","text":{},"paste":{},"enter":{}"#,
        json_string(&text),
        if paste { "true" } else { "false" },
        if enter { "true" } else { "false" }
    );
    if let Some(pane) = pane {
        payload.push_str(&format!(",\"pane\":{pane}"));
    }
    if let Some(tag) = tag {
        payload.push_str(&format!(",\"tag\":{}", json_string(&tag)));
    }
    if !tags.is_empty() {
        let list: Vec<String> = tags.iter().map(|t| json_string(t)).collect();
        payload.push_str(&format!(",\"tags\":[{}]", list.join(",")));
    }
    if let Some(cond) = wait {
        payload.push_str(&format!(",\"wait\":\"{}\"", cond.as_str()));
    }
    if let Some(ms) = timeout_ms {
        payload.push_str(&format!(",\"timeout_ms\":{ms}"));
    }
    payload.push('}');
    let resp = if wait.is_some() {
        let ms = timeout_ms
            .unwrap_or(DEFAULT_WAIT_TIMEOUT_MS)
            .clamp(100, MAX_WAIT_TIMEOUT_MS);
        send_request_with_timeout(&payload, Duration::from_millis(ms.saturating_add(3_000)))
    } else {
        send_request(&payload)
    };
    match resp {
        Ok(resp) => {
            println!("{resp}");
            exit_from_json(&resp)
        }
        Err(err) => {
            eprintln!("tinc send: {err}");
            ExitCode::FAILURE
        }
    }
}

fn cmd_watch(args: &[String]) -> ExitCode {
    use std::io::Write as _;

    let mut pane: Option<u16> = None;
    let mut tag: Option<String> = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--pane" => {
                match parse_u16_flag("watch", "--pane", args.get(i + 1)) {
                    Ok(id) => pane = Some(id),
                    Err(code) => return code,
                }
                i += 2;
            }
            "--tag" => {
                let Some(val) = args.get(i + 1).filter(|s| !s.trim().is_empty()) else {
                    eprintln!(
                        "{}",
                        crate::i18n::tr(
                            "tinc watch: --tag 需要非空标签名",
                            "tinc watch: --tag requires a non-empty tag name",
                        )
                    );
                    return ExitCode::FAILURE;
                };
                tag = Some(val.clone());
                i += 2;
            }
            "-h" | "--help" => {
                print_help();
                return ExitCode::SUCCESS;
            }
            other => {
                eprintln!(
                    "{}",
                    crate::i18n::tr_fmt!("tinc watch: 未知参数 `{other}`", "tinc watch: unknown argument `{other}`")
                );
                return ExitCode::FAILURE;
            }
        }
    }

    let mut w = crate::ipc::JsonWriter::with_capacity(64);
    w.object(|w| {
        w.field_str("op", "watch");
        w.field_opt_display("pane", pane);
        w.field_opt_str("tag", tag.as_deref());
    });
    let payload = w.into_string();
    let stdout = std::io::stdout();
    let mut out = stdout.lock();
    match stream_request(&payload, |line| {
        writeln!(out, "{line}").is_ok() && out.flush().is_ok()
    }) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("tinc watch: {err}");
            ExitCode::FAILURE
        }
    }
}

fn cmd_wait(args: &[String]) -> ExitCode {
    let mut pane: Option<u16> = None;
    let mut panes: Vec<u16> = Vec::new();
    let mut tag: Option<String> = None;
    let mut tags: Vec<String> = Vec::new();
    let mut mode: Option<WaitMode> = None;
    let mut until = WaitCondition::Done;
    let mut timeout_ms: Option<u64> = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--pane" => {
                match parse_u16_flag("wait", "--pane", args.get(i + 1)) {
                    Ok(id) => pane = Some(id),
                    Err(code) => return code,
                }
                i += 2;
            }
            "--panes" => {
                let Some(val) = args.get(i + 1) else {
                    eprintln!(
                        "{}",
                        crate::i18n::tr(
                            "tinc wait: --panes 需要逗号分隔的窗格编号（如 1,2,3）",
                            "tinc wait: --panes requires comma-separated pane IDs (e.g. 1,2,3)",
                        )
                    );
                    return ExitCode::FAILURE;
                };
                for part in val.split(',').map(str::trim).filter(|s| !s.is_empty()) {
                    match part.parse::<u16>() {
                        Ok(id) => panes.push(id),
                        Err(_) => {
                            eprintln!("{}", crate::i18n::tr_fmt!("tinc wait: 无效的窗格编号 `{part}`", "tinc wait: invalid pane ID `{part}`"));
                            return ExitCode::FAILURE;
                        }
                    }
                }
                i += 2;
            }
            "--tag" => {
                match parse_str_flag("wait", "--tag", args.get(i + 1)) {
                    Ok(v) => tag = Some(v),
                    Err(code) => return code,
                }
                i += 2;
            }
            "--tags" => {
                let Some(val) = args.get(i + 1) else {
                    eprintln!(
                        "{}",
                        crate::i18n::tr(
                            "tinc wait: --tags 需要逗号分隔的标签名（如 build,test）",
                            "tinc wait: --tags requires comma-separated tag names (e.g. build,test)",
                        )
                    );
                    return ExitCode::FAILURE;
                };
                for part in val.split(',').map(str::trim).filter(|s| !s.is_empty()) {
                    tags.push(part.to_owned());
                }
                i += 2;
            }
            "--mode" => {
                let Some(val) = args.get(i + 1) else {
                    eprintln!(
                        "{}",
                        crate::i18n::tr(
                            "tinc wait: --mode 需要指定模式（any|all）",
                            "tinc wait: --mode requires a value (any|all)",
                        )
                    );
                    return ExitCode::FAILURE;
                };
                let Some(m) = WaitMode::parse(val) else {
                    eprintln!("{}", crate::i18n::tr_fmt!("tinc wait: 不支持的等待模式 `{val}`（可选：any|all）", "tinc wait: unsupported wait mode `{val}` (expected: any|all)"));
                    return ExitCode::FAILURE;
                };
                mode = Some(m);
                i += 2;
            }
            "--until" => {
                let Some(val) = args.get(i + 1) else {
                    eprintln!(
                        "{}",
                        crate::i18n::tr(
                            "tinc wait: --until 需要指定条件（done|blocked|error|idle|any）",
                            "tinc wait: --until requires a condition (done|blocked|error|idle|any)",
                        )
                    );
                    return ExitCode::FAILURE;
                };
                let Some(cond) = WaitCondition::parse(val) else {
                    eprintln!("{}", crate::i18n::tr_fmt!("tinc wait: 不支持的等待条件 `{val}`（可选：done|blocked|error|idle|any）", "tinc wait: unsupported wait condition `{val}` (expected: done|blocked|error|idle|any)"));
                    return ExitCode::FAILURE;
                };
                until = cond;
                i += 2;
            }
            "--timeout" => {
                match parse_u64_flag("wait", "--timeout", args.get(i + 1)) {
                    Ok(ms) => timeout_ms = Some(ms),
                    Err(code) => return code,
                }
                i += 2;
            }
            other => return reject_unknown_arg("wait", other),
        }
    }
    if pane.is_none() && panes.is_empty() && tag.is_none() && tags.is_empty() {
        pane = default_pane();
    }
    let mut payload = format!(r#"{{"op":"wait","until":"{}""#, until.as_str());
    if let Some(pane) = pane {
        payload.push_str(&format!(",\"pane\":{pane}"));
    }
    if !panes.is_empty() {
        let list: Vec<String> = panes.iter().map(u16::to_string).collect();
        payload.push_str(&format!(",\"panes\":[{}]", list.join(",")));
    }
    if let Some(tag) = tag {
        payload.push_str(&format!(",\"tag\":{}", json_string(&tag)));
    }
    if !tags.is_empty() {
        let list: Vec<String> = tags.iter().map(|t| json_string(t)).collect();
        payload.push_str(&format!(",\"tags\":[{}]", list.join(",")));
    }
    if let Some(m) = mode {
        let m_str = match m {
            WaitMode::Any => "any",
            WaitMode::All => "all",
        };
        payload.push_str(&format!(",\"mode\":\"{m_str}\""));
    }
    if let Some(ms) = timeout_ms {
        payload.push_str(&format!(",\"timeout_ms\":{ms}"));
    }
    payload.push('}');
    let ms = timeout_ms
        .unwrap_or(DEFAULT_WAIT_TIMEOUT_MS)
        .clamp(100, MAX_WAIT_TIMEOUT_MS);
    match send_request_with_timeout(&payload, Duration::from_millis(ms.saturating_add(3_000))) {
        Ok(resp) => {
            println!("{resp}");
            exit_from_json(&resp)
        }
        Err(err) => {
            eprintln!("tinc wait: {err}");
            ExitCode::FAILURE
        }
    }
}

fn cmd_capture(args: &[String]) -> ExitCode {
    let mut pane: Option<u16> = None;
    let mut tag: Option<String> = None;
    let mut lines: usize = 200;
    let mut last_command = false;
    let mut ansi = false;
    let mut json = false;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--pane" => {
                match parse_u16_flag("capture", "--pane", args.get(i + 1)) {
                    Ok(id) => pane = Some(id),
                    Err(code) => return code,
                }
                i += 2;
            }
            "--tag" => {
                match parse_str_flag("capture", "--tag", args.get(i + 1)) {
                    Ok(v) => tag = Some(v),
                    Err(code) => return code,
                }
                i += 2;
            }
            "--lines" | "-n" => {
                match parse_usize_flag("capture", "--lines", args.get(i + 1)) {
                    Ok(n) => lines = n,
                    Err(code) => return code,
                }
                i += 2;
            }
            "--last-command" | "-L" => {
                last_command = true;
                i += 1;
            }
            "--ansi" => {
                ansi = true;
                i += 1;
            }
            "--json" => {
                json = true;
                i += 1;
            }
            other => return reject_unknown_arg("capture", other),
        }
    }
    if pane.is_none() && tag.is_none() {
        pane = default_pane();
    }
    let mut payload = format!(r#"{{"op":"capture","lines":{lines}"#);
    if let Some(pane) = pane {
        payload.push_str(&format!(",\"pane\":{pane}"));
    }
    if let Some(tag) = tag {
        payload.push_str(&format!(",\"tag\":{}", json_string(&tag)));
    }
    if last_command {
        payload.push_str(",\"last_command\":true");
    }
    if ansi {
        payload.push_str(",\"ansi\":true");
    }
    payload.push('}');
    match send_request(&payload) {
        Ok(resp) => {
            if json {
                println!("{resp}");
            } else if let Some(text) = extract_json_text(&resp) {
                println!("{text}");
            } else {
                println!("{resp}");
            }
            exit_from_json(&resp)
        }
        Err(err) => {
            eprintln!("tinc capture: {err}");
            ExitCode::FAILURE
        }
    }
}

fn cmd_focus(args: &[String]) -> ExitCode {
    let mut pane: Option<u16> = None;
    let mut tag: Option<String> = None;
    let mut i = 0;
    while i < args.len() {
        if args[i] == "--pane" {
            match parse_u16_flag("focus", "--pane", args.get(i + 1)) {
                Ok(id) => pane = Some(id),
                Err(code) => return code,
            }
            i += 2;
            continue;
        }
        if args[i] == "--tag" {
            match parse_str_flag("focus", "--tag", args.get(i + 1)) {
                Ok(v) => tag = Some(v),
                Err(code) => return code,
            }
            i += 2;
            continue;
        }
        if let Ok(n) = args[i].parse::<u16>() {
            pane = Some(n);
            i += 1;
            continue;
        }
        return reject_unknown_arg("focus", &args[i]);
    }
    if pane.is_none() && tag.is_none() {
        pane = default_pane();
    }
    if pane.is_none() && tag.is_none() {
        eprintln!(
            "{}",
            crate::i18n::tr(
                "tinc focus: 请通过 --pane <id> 或 --tag <name> 指定窗格",
                "tinc focus: specify a pane via --pane <id> or --tag <name>",
            )
        );
        return ExitCode::FAILURE;
    }
    let mut payload = String::from(r#"{"op":"focus""#);
    if let Some(pane) = pane {
        payload.push_str(&format!(",\"pane\":{pane}"));
    }
    if let Some(tag) = tag {
        payload.push_str(&format!(",\"tag\":{}", json_string(&tag)));
    }
    payload.push('}');
    match send_request(&payload) {
        Ok(resp) => {
            println!("{resp}");
            exit_from_json(&resp)
        }
        Err(err) => {
            eprintln!("tinc focus: {err}");
            ExitCode::FAILURE
        }
    }
}

fn cmd_pane_op(op: &str, args: &[String]) -> ExitCode {
    let mut pane: Option<u16> = None;
    let mut tag: Option<String> = None;
    let mut i = 0;
    while i < args.len() {
        if args[i] == "--pane" {
            match parse_u16_flag(op, "--pane", args.get(i + 1)) {
                Ok(id) => pane = Some(id),
                Err(code) => return code,
            }
            i += 2;
            continue;
        }
        if args[i] == "--tag" {
            match parse_str_flag(op, "--tag", args.get(i + 1)) {
                Ok(v) => tag = Some(v),
                Err(code) => return code,
            }
            i += 2;
            continue;
        }
        if let Ok(n) = args[i].parse::<u16>() {
            pane = Some(n);
            i += 1;
            continue;
        }
        return reject_unknown_arg(op, &args[i]);
    }
    if pane.is_none() && tag.is_none() {
        pane = default_pane();
    }
    let mut payload = format!(r#"{{"op":{}"#, json_string(op));
    if let Some(pane) = pane {
        payload.push_str(&format!(",\"pane\":{pane}"));
    }
    if let Some(tag) = tag {
        payload.push_str(&format!(",\"tag\":{}", json_string(&tag)));
    }
    payload.push('}');
    match send_request(&payload) {
        Ok(resp) => {
            println!("{resp}");
            exit_from_json(&resp)
        }
        Err(err) => {
            eprintln!("tinc {op}: {err}");
            ExitCode::FAILURE
        }
    }
}

fn cmd_rename(args: &[String]) -> ExitCode {
    let mut pane: Option<u16> = None;
    let mut tag: Option<String> = None;
    let mut clear = false;
    let mut name: Option<String> = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--pane" => {
                match parse_u16_flag("rename", "--pane", args.get(i + 1)) {
                    Ok(id) => pane = Some(id),
                    Err(code) => return code,
                }
                i += 2;
            }
            "--tag" => {
                match parse_str_flag("rename", "--tag", args.get(i + 1)) {
                    Ok(v) => tag = Some(v),
                    Err(code) => return code,
                }
                i += 2;
            }
            "--clear" | "-c" => {
                clear = true;
                i += 1;
            }
            other if other.starts_with("--") => return reject_unknown_arg("rename", other),
            other => {
                if name.is_none() {
                    name = Some(other.to_owned());
                }
                i += 1;
            }
        }
    }
    if pane.is_none() && tag.is_none() {
        pane = default_pane();
    }
    if !clear && name.is_none() {
        eprintln!(
            "{}",
            crate::i18n::tr(
                "tinc rename: 请指定新名称或使用 --clear 恢复默认名称",
                "tinc rename: specify a tab name or use --clear to reset it",
            )
        );
        return ExitCode::FAILURE;
    }
    let val = if clear { "" } else { name.as_deref().unwrap_or("") };
    let mut payload = format!(r#"{{"op":"rename","name":{}"#, json_string(val));
    if let Some(pane) = pane {
        payload.push_str(&format!(",\"pane\":{pane}"));
    }
    if let Some(tag) = tag {
        payload.push_str(&format!(",\"tag\":{}", json_string(&tag)));
    }
    payload.push('}');
    match send_request(&payload) {
        Ok(resp) => {
            println!("{resp}");
            exit_from_json(&resp)
        }
        Err(err) => {
            eprintln!("tinc rename: {err}");
            ExitCode::FAILURE
        }
    }
}

fn cmd_tag(args: &[String]) -> ExitCode {
    let mut pane: Option<u16> = None;
    let mut clear = false;
    let mut name: Option<String> = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--pane" => {
                match parse_u16_flag("tag", "--pane", args.get(i + 1)) {
                    Ok(id) => pane = Some(id),
                    Err(code) => return code,
                }
                i += 2;
            }
            "--clear" | "-c" => {
                clear = true;
                i += 1;
            }
            other if other.starts_with("--") => return reject_unknown_arg("tag", other),
            other => {
                if name.is_none() {
                    name = Some(other.to_owned());
                }
                i += 1;
            }
        }
    }
    if pane.is_none() {
        pane = default_pane();
    }
    if !clear && name.is_none() {
        eprintln!(
            "{}",
            crate::i18n::tr(
                "tinc tag: 请指定标签名或使用 --clear 清除标签",
                "tinc tag: specify a tag name or use --clear to remove it",
            )
        );
        return ExitCode::FAILURE;
    }
    let tag_val = if clear { "" } else { name.as_deref().unwrap_or("") };
    let mut payload = format!(r#"{{"op":"tag","tag":{}"#, json_string(tag_val));
    if let Some(pane) = pane {
        payload.push_str(&format!(",\"pane\":{pane}"));
    }
    payload.push('}');
    match send_request(&payload) {
        Ok(resp) => {
            println!("{resp}");
            exit_from_json(&resp)
        }
        Err(err) => {
            eprintln!("tinc tag: {err}");
            ExitCode::FAILURE
        }
    }
}

fn cmd_preview(args: &[String]) -> ExitCode {
    let mut pane = default_pane();
    let mut title: Option<String> = None;
    let mut close = false;
    let mut raw_paths: Vec<String> = Vec::new();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--pane" => {
                match parse_u16_flag("preview", "--pane", args.get(i + 1)) {
                    Ok(id) => pane = Some(id),
                    Err(code) => return code,
                }
                i += 2;
            }
            "--title" | "-t" => {
                match parse_str_flag("preview", "--title", args.get(i + 1)) {
                    Ok(v) => title = Some(v),
                    Err(code) => return code,
                }
                i += 2;
            }
            "--close" => {
                close = true;
                i += 1;
            }
            "--" => {
                raw_paths.extend(args[i + 1..].iter().cloned());
                break;
            }
            other if other.starts_with("--") => return reject_unknown_arg("preview", other),
            other => {
                raw_paths.push(other.to_owned());
                i += 1;
            }
        }
    }
    if close {
        let mut payload = String::from(r#"{"op":"preview","close":true"#);
        if let Some(pane) = pane {
            payload.push_str(&format!(r#","pane":{pane}"#));
        }
        payload.push('}');
        return match send_request(&payload) {
            Ok(resp) => {
                println!("{resp}");
                exit_from_json(&resp)
            }
            Err(err) => {
                eprintln!("tinc preview: {err}");
                ExitCode::FAILURE
            }
        };
    }
    if raw_paths.is_empty() {
        eprintln!(
            "{}",
            crate::i18n::tr(
                "tinc preview: 请指定一个或多个文件路径（或 `-` 从标准输入读取，或 `--close` 关闭预览）",
                "tinc preview: specify one or more file paths (or `-` to read from stdin, or `--close`)",
            )
        );
        return ExitCode::FAILURE;
    }
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let mut resolved: Vec<String> = Vec::with_capacity(raw_paths.len());
    // stdin 临时文件由本结构管理：默认在出错/退出时删除；成功交给 GUI Quick Look
    // 或 qlmanage 清理器后调用 `hand_off()` 移交所有权。
    let mut temps = PreviewTemps::new();
    for raw in &raw_paths {
        if raw == "-" {
            use std::io::Read;
            let mut buf = Vec::new();
            if let Err(err) = std::io::stdin().read_to_end(&mut buf) {
                eprintln!("{}", crate::i18n::tr_fmt!("tinc preview: 读取标准输入失败：{err}", "tinc preview: failed to read stdin: {err}"));
                return ExitCode::FAILURE;
            }
            if buf.is_empty() {
                eprintln!(
                    "{}",
                    crate::i18n::tr("tinc preview: 标准输入为空", "tinc preview: stdin is empty")
                );
                return ExitCode::FAILURE;
            }
            let ext = sniff_image_ext(&buf);
            match temps.create(&buf, ext) {
                Ok(tmp) => resolved.push(tmp.to_string_lossy().into_owned()),
                Err(err) => {
                    eprintln!("{}", crate::i18n::tr_fmt!("tinc preview: 写入临时图片失败：{err}", "tinc preview: failed to write temp image: {err}"));
                    return ExitCode::FAILURE;
                }
            }
            continue;
        }
        let p = crate::paths::expand_home(raw).unwrap_or_else(|| PathBuf::from(raw));
        let path = if p.is_absolute() { p } else { cwd.join(p) };
        let canonical = std::fs::canonicalize(&path).unwrap_or(path);
        if !canonical.is_file() {
            eprintln!("{}", crate::i18n::tr_fmt!("tinc preview: 文件不存在：{}", "tinc preview: file not found: {}"; canonical.display()));
            return ExitCode::FAILURE;
        }
        resolved.push(canonical.to_string_lossy().into_owned());
    }
    let paths_json: Vec<String> = resolved.iter().map(|p| json_string(p)).collect();
    let mut payload = format!(r#"{{"op":"preview","paths":[{}]"#, paths_json.join(","));
    if let Some(pane) = pane {
        payload.push_str(&format!(r#","pane":{pane}"#));
    }
    if let Some(title) = title {
        payload.push_str(&format!(r#","title":{}"#, json_string(&title)));
    }
    payload.push('}');
    match send_request(&payload) {
        Ok(resp) => {
            let ok = crate::ipc::json_is_ok(&resp);
            if ok {
                // 移交 GUI Quick Look 管理：其面板关闭/下次预览时会按 `tinc-preview-`
                // 文件名清理；失败响应则留给本函数的守卫立即删除。
                temps.hand_off();
            }
            println!("{resp}");
            if ok {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            }
        }
        Err(err) => {
            #[cfg(target_os = "macos")]
            {
                use std::process::{Command, Stdio};
                if let Ok(mut child) = Command::new("qlmanage")
                    .arg("-p")
                    .args(&resolved)
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .spawn()
                {
                    if temps.has_files() {
                        // qlmanage -p 独立于 CLI 进程存活；交给 detached watcher 在其退出后删除
                        // 本次 stdin 临时文件（经私有 0700 目录 + 0600 权限保护）。
                        if spawn_qlmanage_cleanup_watcher(child.id(), temps.files()) {
                            temps.hand_off();
                        } else {
                            // watcher 不可用时退化为等待预览进程退出再清理，至少不留下文件。
                            let _ = child.wait();
                        }
                    }
                    println!(r#"{{"ok":true,"count":{},"fallback":"qlmanage"}}"#, resolved.len());
                    return ExitCode::SUCCESS;
                }
            }
            #[cfg(target_os = "linux")]
            {
                use std::process::{Command, Stdio};
                let mut opened = 0usize;
                for path in &resolved {
                    if Command::new("xdg-open")
                        .arg(path)
                        .stdin(Stdio::null())
                        .stdout(Stdio::null())
                        .stderr(Stdio::null())
                        .spawn()
                        .is_ok()
                    {
                        opened += 1;
                    }
                }
                if opened > 0 {
                    if temps.has_files() && spawn_delayed_cleanup_watcher(temps.files()) {
                        temps.hand_off();
                    }
                    println!(r#"{{"ok":true,"count":{opened},"fallback":"xdg-open"}}"#);
                    return ExitCode::SUCCESS;
                }
            }
            eprintln!("tinc preview: {err}");
            ExitCode::FAILURE
        }
    }
}

/// 根据文件头魔数推断临时预览文件扩展名，确保 Quick Look 可正常识别。
fn sniff_image_ext(buf: &[u8]) -> &'static str {
    if buf.starts_with(b"\x89PNG\r\n\x1a\n") {
        "png"
    } else if buf.starts_with(b"%PDF-") {
        "pdf"
    } else if buf.starts_with(&[0xFF, 0xD8, 0xFF]) {
        "jpg"
    } else if buf.starts_with(b"GIF87a") || buf.starts_with(b"GIF89a") {
        "gif"
    } else if buf.len() >= 12 && &buf[..4] == b"RIFF" && &buf[8..12] == b"WEBP" {
        "webp"
    } else if buf.starts_with(b"BM") {
        "bmp"
    } else if buf.starts_with(b"II*\0") || buf.starts_with(b"MM\0*") {
        "tiff"
    } else {
        "png"
    }
}

/// `tinc preview -` 的 stdin 临时文件生命周期守卫。
///
/// 默认在 `Drop` 时删除本进程创建的全部临时文件；成功移交给 GUI Quick Look 面板或
/// `qlmanage` 清理 watcher 时调用 [`Self::hand_off`] 放弃所有权。
struct PreviewTemps {
    files: Vec<PathBuf>,
}

impl PreviewTemps {
    fn new() -> Self {
        Self { files: Vec::new() }
    }

    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    fn has_files(&self) -> bool {
        !self.files.is_empty()
    }

    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    fn files(&self) -> &[PathBuf] {
        &self.files
    }

    fn create(&mut self, bytes: &[u8], ext: &str) -> std::io::Result<PathBuf> {
        let dir = preview_temp_dir()?;
        let path = create_preview_temp_file(&dir, bytes, ext)?;
        self.files.push(path.clone());
        Ok(path)
    }

    fn hand_off(&mut self) {
        self.files.clear();
    }
}

impl Drop for PreviewTemps {
    fn drop(&mut self) {
        cleanup_preview_files(&self.files);
    }
}

/// 删除指定的临时预览文件（尽力而为；文件可能已被 Quick Look/用户移除）。
fn cleanup_preview_files(files: &[PathBuf]) {
    for path in files {
        let _ = std::fs::remove_file(path);
    }
}

/// 返回 `tinc preview -` 使用的私有临时目录（权限 `0700`、属主为当前 euid、拒绝符号链接）。
#[cfg(unix)]
fn preview_temp_dir() -> std::io::Result<PathBuf> {
    tinc_pty::secure_private_temp_dir("tinc-preview").ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "cannot create private preview temp directory",
        )
    })
}

/// 非 Unix 平台保持可用：由该平台的临时目录承载（本函数只在 Unix 上做安全属主/权限校验）。
#[cfg(not(unix))]
fn preview_temp_dir() -> std::io::Result<PathBuf> {
    Ok(std::env::temp_dir())
}

/// 生成不可预测的临时预览文件名：沿用 GUI Quick Look 清理逻辑识别的 `tinc-preview-` 前缀。
fn preview_temp_file_name(ext: &str) -> std::io::Result<String> {
    let mut token = [0u8; 16];
    #[cfg(unix)]
    {
        use std::io::Read as _;
        let mut random = std::fs::File::open("/dev/urandom")?;
        random.read_exact(&mut token)?;
    }
    #[cfg(not(unix))]
    {
        use std::sync::atomic::{AtomicU64, Ordering};
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let seq = SEQ.fetch_add(1, Ordering::Relaxed);
        token[..8].copy_from_slice(&now.to_le_bytes()[..8]);
        token[8..12].copy_from_slice(&std::process::id().to_le_bytes());
        token[12..].copy_from_slice(&(seq as u32).to_le_bytes());
    }
    let mut name = String::with_capacity(32 + ext.len());
    name.push_str("tinc-preview-");
    for byte in token {
        use std::fmt::Write as _;
        let _ = write!(name, "{byte:02x}");
    }
    name.push('.');
    name.push_str(ext);
    Ok(name)
}

/// 在私有目录中以 `create_new`（`O_CREAT|O_EXCL`，拒绝抢占既有文件/符号链接）创建唯一临时文件，
/// 并在打开后的 fd 上把权限归一化为 `0600` 后写入全部字节。
fn create_preview_temp_file(dir: &Path, bytes: &[u8], ext: &str) -> std::io::Result<PathBuf> {
    use std::io::Write as _;

    for _ in 0..16 {
        let path = dir.join(preview_temp_file_name(ext)?);
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        match opts.open(&path) {
            Ok(mut file) => {
                #[cfg(unix)]
                {
                    use std::os::unix::fs::{MetadataExt, PermissionsExt};
                    if let Err(err) = file.set_permissions(std::fs::Permissions::from_mode(0o600)) {
                        let _ = std::fs::remove_file(&path);
                        return Err(err);
                    }
                    let meta = file.metadata().inspect_err(|_| {
                        let _ = std::fs::remove_file(&path);
                    })?;
                    let expected_uid = tinc_pty::current_user_tag().parse::<u32>().ok();
                    if !meta.is_file() || expected_uid.is_none_or(|uid| meta.uid() != uid) {
                        let _ = std::fs::remove_file(&path);
                        return Err(std::io::Error::new(
                            std::io::ErrorKind::PermissionDenied,
                            "preview temp file is not owned by current user",
                        ));
                    }
                }
                if let Err(err) = file.write_all(bytes) {
                    let _ = std::fs::remove_file(&path);
                    return Err(err);
                }
                return Ok(path);
            }
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(err),
        }
    }
    Err(std::io::Error::new(
        std::io::ErrorKind::AlreadyExists,
        "failed to allocate a unique preview temp file",
    ))
}

/// `qlmanage -p` 在 IPC 不可用的 macOS 上独立存活；由 detached shell 等待其退出后清理 stdin
/// 临时文件（CLI 立即返回，不阻塞用户终端）。
#[cfg(target_os = "macos")]
fn spawn_qlmanage_cleanup_watcher(pid: u32, files: &[PathBuf]) -> bool {
    use std::process::{Command, Stdio};

    if files.is_empty() {
        return true;
    }
    // 脚本是固定常量；pid 与路径经位置参数传入，避免拼接进 shell 文本。
    const SCRIPT: &str = "pid=$1; shift; while kill -0 \"$pid\" 2>/dev/null; do sleep 0.2; done; rm -f -- \"$@\"";
    let mut cmd = Command::new("/bin/sh");
    cmd.arg("-c")
        .arg(SCRIPT)
        .arg("tinc-preview-cleanup")
        .arg(pid.to_string())
        .args(files)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    cmd.spawn().is_ok()
}

/// Linux 下 `xdg-open` 启动外部查看器后会立即退出；延迟 60 秒再清理 `tinc preview -` 的 stdin 临时文件，
/// 让外部查看器有充足时间读取，同时不阻塞 CLI 返回。
#[cfg(target_os = "linux")]
fn spawn_delayed_cleanup_watcher(files: &[PathBuf]) -> bool {
    use std::process::{Command, Stdio};

    if files.is_empty() {
        return true;
    }
    const SCRIPT: &str = "sleep 60; rm -f -- \"$@\"";
    Command::new("/bin/sh")
        .arg("-c")
        .arg(SCRIPT)
        .arg("tinc-preview-cleanup")
        .args(files)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .is_ok()
}

fn cmd_mcp(args: &[String]) -> ExitCode {
    if args.iter().any(|a| a == "--print-config" || a == "--config") {
        println!("{}", crate::agent::mcp_full_config_doc());
        return ExitCode::SUCCESS;
    }
    crate::mcp::run_stdio()
}

fn cmd_hooks(args: &[String]) -> ExitCode {
    use crate::agent::{self, AgentKind};

    let mut install_targets: Vec<AgentKind> = Vec::new();
    let mut print_targets: Vec<AgentKind> = Vec::new();
    let mut print_remote = false;

    for arg in args {
        match arg.as_str() {
            "--install-claude" => install_targets.push(AgentKind::Claude),
            "--install-codex" => install_targets.push(AgentKind::Codex),
            "--install-agy" | "--install-antigravity" | "--install-gemini" => {
                install_targets.push(AgentKind::Agy)
            }
            "--install-all" => {
                for k in AgentKind::ALL {
                    if k.supports_hooks() && !install_targets.contains(&k) {
                        install_targets.push(k);
                    }
                }
            }
            "--print-claude" => print_targets.push(AgentKind::Claude),
            "--print-codex" => print_targets.push(AgentKind::Codex),
            "--print-agy" | "--print-antigravity" | "--print-gemini" => {
                print_targets.push(AgentKind::Agy)
            }
            "--print-remote" | "--remote" => print_remote = true,
            other => {
                eprintln!("{}", crate::i18n::tr_fmt!("tinc hooks: 未知参数 `{other}`（支持 --install-claude | --install-codex | --install-agy | --install-all | --print-claude | --print-codex | --print-agy | --print-remote）", "tinc hooks: unknown argument `{other}` (supported: --install-claude | --install-codex | --install-agy | --install-all | --print-claude | --print-codex | --print-agy | --print-remote)"));
                return ExitCode::FAILURE;
            }
        }
    }

    if print_remote {
        print!("{}", agent::remote_hooks_script());
        return ExitCode::SUCCESS;
    }

    if !install_targets.is_empty() {
        let mut all_ok = true;
        for kind in install_targets {
            match agent::install_hooks(kind) {
                Ok(msg) => println!("[{}] {msg}", kind.display_name()),
                Err(err) => {
                    eprintln!("{}", crate::i18n::tr_fmt!("[{}] 安装失败：{err}", "[{}] Installation failed: {err}"; kind.display_name()));
                    all_ok = false;
                }
            }
        }
        return if all_ok {
            ExitCode::SUCCESS
        } else {
            ExitCode::FAILURE
        };
    }

    if print_targets.is_empty() {
        print_targets.push(AgentKind::Claude);
    }
    for (idx, kind) in print_targets.iter().enumerate() {
        if idx > 0 {
            println!();
        }
        match agent::hooks_snippet(*kind) {
            Ok((script_path, snippet)) => {
                if crate::i18n::is_en() {
                    println!(
                        "# {} bridge script path: {}",
                        kind.display_name(),
                        script_path.display()
                    );
                    let flag = kind.cli_flag();
                    println!(
                        "# Run `tinc hooks --install-{flag}` or `--install-all` to install automatically\n"
                    );
                } else {
                    println!(
                        "# {} 桥接脚本路径：{}",
                        kind.display_name(),
                        script_path.display()
                    );
                    let flag = kind.cli_flag();
                    println!(
                        "# 使用 `tinc hooks --install-{flag}` 或 `--install-all` 自动安装\n"
                    );
                }
                println!("{snippet}");
            }
            Err(err) => {
                eprintln!("tinc hooks: {err}");
                return ExitCode::FAILURE;
            }
        }
    }
    ExitCode::SUCCESS
}

fn cmd_skill(args: &[String]) -> ExitCode {
    use crate::agent::{self, AgentKind};

    let mut install_targets: Vec<AgentKind> = Vec::new();
    for arg in args {
        if arg == "--install-all" {
            for k in AgentKind::ALL {
                if !install_targets.contains(&k) {
                    install_targets.push(k);
                }
            }
        } else if let Some(name) = arg.strip_prefix("--install-")
            && let Some(kind) = AgentKind::from_cli_flag(name)
        {
            if !install_targets.contains(&kind) {
                install_targets.push(kind);
            }
        } else {
            eprintln!("{}", crate::i18n::tr_fmt!("tinc skill: 未知参数 `{arg}`（支持 --install-<agent> 或 --install-all）", "tinc skill: unknown argument `{arg}` (supported: --install-<agent> or --install-all)"));
            return ExitCode::FAILURE;
        }
    }

    if !install_targets.is_empty() {
        let mut all_ok = true;
        for kind in install_targets {
            match agent::install_skill(kind) {
                Ok(msg) => println!("[{}] {msg}", kind.display_name()),
                Err(err) => {
                    eprintln!("{}", crate::i18n::tr_fmt!("[{}] 安装失败：{err}", "[{}] Installation failed: {err}"; kind.display_name()));
                    all_ok = false;
                }
            }
        }
        return if all_ok {
            ExitCode::SUCCESS
        } else {
            ExitCode::FAILURE
        };
    }

    print!("{}", agent::SKILL_MD);
    ExitCode::SUCCESS
}

fn exit_from_json(resp: &str) -> ExitCode {
    if crate::ipc::json_is_ok(resp) {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

fn extract_json_text(resp: &str) -> Option<String> {
    let parsed = winc_config::Json::parse(resp)?;
    parsed
        .as_object()?
        .get("text")?
        .as_str()
        .map(str::to_owned)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exit_from_json_ignores_body_text_with_ok_true() {
        assert_eq!(exit_from_json(r#"{"ok":true,"pane":1}"#), ExitCode::SUCCESS);
        assert_eq!(
            exit_from_json(r#"{"ok":false,"text":"output had \"ok\":true"}"#),
            ExitCode::FAILURE
        );
    }

    #[test]
    fn parse_u16_flag_rejects_missing_and_invalid_values() {
        assert!(parse_u16_flag("close", "--pane", None).is_err());
        assert!(parse_u16_flag("close", "--pane", Some(&"abc".to_owned())).is_err());
        assert_eq!(
            parse_u16_flag("close", "--pane", Some(&"42".to_owned())).unwrap(),
            42
        );
    }

    #[cfg(unix)]
    #[test]
    fn preview_stdin_temp_files_are_private_and_removed_on_drop() {
        use std::os::unix::fs::PermissionsExt;

        let mut temps = PreviewTemps::new();
        let path = temps
            .create(b"preview-bytes", "png")
            .expect("create preview temp file");
        let other = temps.create(b"other", "jpg").unwrap();
        assert_ne!(path, other, "temp names must be unique/unpredictable");
        let private_dir = preview_temp_dir().expect("private preview temp dir");
        assert_eq!(path.parent(), Some(private_dir.as_path()));
        assert!(path.starts_with(std::env::temp_dir()));
        let name = path.file_name().and_then(|n| n.to_str()).unwrap();
        assert!(name.starts_with("tinc-preview-"), "GUI Quick Look relies on this prefix");
        assert!(name.ends_with(".png"));
        assert_eq!(
            std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(std::fs::read(&path).unwrap(), b"preview-bytes");
        drop(temps);
        assert!(!path.exists(), "PreviewTemps drop must remove owned temp files");
        assert!(!other.exists());
    }

    #[cfg(unix)]
    #[test]
    fn preview_stdin_temp_files_hand_off_leaves_cleanup_to_caller() {
        let mut temps = PreviewTemps::new();
        let path = temps.create(b"preview-handoff", "pdf").unwrap();
        let files = temps.files().to_vec();
        temps.hand_off();
        drop(temps);
        assert!(path.exists(), "handed-off temp file stays for GUI Quick Look cleanup");
        cleanup_preview_files(&files);
        assert!(!path.exists(), "explicit cleanup removes handed-off temp files");
    }
}
