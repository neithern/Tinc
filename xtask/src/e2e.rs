//! 面向真实 `tinc` 二进制的端到端自动化测试套件（`cargo xtask e2e`）。

use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

/// `tinc mcp` 须暴露的核心工具清单（与 `crates/tinc-cli/src/mcp.rs` 对齐）。
const REQUIRED_MCP_TOOLS: &[&str] = &[
    "tinc_list_panes",
    "tinc_new_tab",
    "tinc_split_pane",
    "tinc_send",
    "tinc_wait",
    "tinc_capture",
    "tinc_focus",
    "tinc_close",
    "tinc_tag",
];

/// `cargo xtask e2e` 命令行参数。
#[derive(Debug, Clone, Default)]
pub struct E2eOptions {
    /// 显式指定的 `tinc` 二进制路径。
    pub tinc_bin: Option<PathBuf>,
    /// 显式指定的 `TINC_SOCKET` 路径。
    pub socket: Option<PathBuf>,
    /// 仅运行无头 `mcp_stdio_smoke` 用例。
    pub mcp_only: bool,
    /// 可选过滤单个用例名称。
    pub case: Option<String>,
}

/// 单个用例执行结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CaseResult {
    /// 用例名称。
    pub name: &'static str,
    /// 是否通过。
    pub passed: bool,
    /// 附加说明或错误信息。
    pub detail: String,
}

/// 解析 `e2e` 子命令参数。
pub fn parse_options(args: &[String]) -> Result<E2eOptions, String> {
    let mut opts = E2eOptions::default();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--tinc" => {
                let val = args.get(i + 1).ok_or("--tinc 缺少可执行文件路径")?;
                opts.tinc_bin = Some(PathBuf::from(val));
                i += 2;
            }
            "--socket" => {
                let val = args.get(i + 1).ok_or("--socket 缺少 Socket 路径")?;
                opts.socket = Some(PathBuf::from(val));
                i += 2;
            }
            "--mcp-only" => {
                opts.mcp_only = true;
                i += 1;
            }
            "--case" => {
                let val = args.get(i + 1).ok_or("--case 缺少用例名称")?;
                opts.case = Some(val.clone());
                i += 2;
            }
            other => return Err(format!("未知参数: {other}")),
        }
    }
    Ok(opts)
}

/// 执行 `cargo xtask e2e`。
pub fn run(root: &Path, opts: E2eOptions) -> Result<(), String> {
    let tinc_bin = resolve_tinc_bin(root, opts.tinc_bin.as_deref());
    let socket = opts
        .socket
        .clone()
        .or_else(|| std::env::var_os("TINC_SOCKET").map(PathBuf::from));
    let mut results = Vec::new();

    let should_run = |name: &str| opts.case.as_deref().is_none_or(|filter| filter == name);

    if should_run("mcp_stdio_smoke") {
        results.push(run_case("mcp_stdio_smoke", || mcp_stdio_smoke(&tinc_bin)));
    }

    if !opts.mcp_only {
        let sock_ref = socket.as_deref();
        let pid = std::process::id();

        if should_run("tab_lifecycle") {
            results.push(run_case("tab_lifecycle", || {
                case_tab_lifecycle(&tinc_bin, sock_ref, pid)
            }));
        }
        if should_run("split_and_zoom") {
            results.push(run_case("split_and_zoom", || {
                case_split_and_zoom(&tinc_bin, sock_ref, pid)
            }));
        }
        if should_run("send_wait_capture") {
            results.push(run_case("send_wait_capture", || {
                case_send_wait_capture(&tinc_bin, sock_ref, pid)
            }));
        }
        if should_run("batch_tags_wait") {
            results.push(run_case("batch_tags_wait", || {
                case_batch_tags_wait(&tinc_bin, sock_ref, pid)
            }));
        }
        if should_run("osc7501_status_and_watch") {
            results.push(run_case("osc7501_status_and_watch", || {
                case_osc7501_status_and_watch(&tinc_bin, sock_ref, pid)
            }));
        }
    }

    if results.is_empty() {
        return Err("没有匹配的 E2E 用例".into());
    }

    print!("{}", format_summary(&results));
    let failed = results.iter().filter(|r| !r.passed).count();
    if failed == 0 {
        Ok(())
    } else {
        Err(format!("e2e 未通过：{failed}/{} 个用例失败", results.len()))
    }
}

fn run_case(name: &'static str, f: impl FnOnce() -> Result<String, String>) -> CaseResult {
    match f() {
        Ok(detail) => CaseResult {
            name,
            passed: true,
            detail,
        },
        Err(detail) => CaseResult {
            name,
            passed: false,
            detail,
        },
    }
}

/// 格式化测试汇总输出。
pub fn format_summary(results: &[CaseResult]) -> String {
    let mut out = String::new();
    let mut passed = 0usize;
    for r in results {
        let label = if r.passed { "PASS" } else { "FAIL" };
        if r.passed {
            passed += 1;
        }
        out.push_str(&format!("[{label}] {}: {}\n", r.name, r.detail));
    }
    out.push_str(&format!(
        "Summary: {passed}/{} passed\n",
        results.len()
    ));
    out
}

/// 校验 `tools/list` JSON-RPC 响应是否包含全部核心工具与 `annotations` 字段。
pub fn validate_mcp_tools_list(response: &str) -> Result<usize, String> {
    if !response.contains("\"annotations\"") {
        return Err("tools/list 响应缺少 annotations 字段".into());
    }
    for tool in REQUIRED_MCP_TOOLS {
        let needle = format!("\"name\":\"{tool}\"");
        let spaced = format!("\"name\": \"{tool}\"");
        if !response.contains(&needle) && !response.contains(&spaced) {
            return Err(format!("tools/list 响应缺少工具: {tool}"));
        }
    }
    Ok(REQUIRED_MCP_TOOLS.len())
}

fn resolve_tinc_bin(root: &Path, explicit: Option<&Path>) -> PathBuf {
    if let Some(p) = explicit {
        return p.to_path_buf();
    }
    let candidate = root.join("target/debug/tinc");
    if candidate.is_file() {
        return candidate;
    }
    PathBuf::from("tinc")
}

struct TagGuard<'a> {
    tinc_bin: &'a Path,
    socket: Option<&'a Path>,
    tags: Vec<String>,
}

impl Drop for TagGuard<'_> {
    fn drop(&mut self) {
        for tag in &self.tags {
            let _ = run_tinc_with_timeout(
                self.tinc_bin,
                self.socket,
                &["close", "--tag", tag],
                Duration::from_secs(5),
            );
        }
    }
}

fn run_tinc_with_timeout(
    bin: &Path,
    socket: Option<&Path>,
    args: &[&str],
    timeout: Duration,
) -> Result<(ExitStatus, String, String), String> {
    let mut cmd = Command::new(bin);
    if let Some(sock) = socket {
        cmd.env("TINC_SOCKET", sock);
    }
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("启动 {} {args:?} 失败: {e}", bin.display()))?;
    let mut stdout = child.stdout.take().ok_or("missing stdout")?;
    let mut stderr = child.stderr.take().ok_or("missing stderr")?;
    let out_h = thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = stdout.read_to_end(&mut buf);
        String::from_utf8_lossy(&buf).into_owned()
    });
    let err_h = thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = stderr.read_to_end(&mut buf);
        String::from_utf8_lossy(&buf).into_owned()
    });
    let deadline = Instant::now() + timeout;
    let status = loop {
        if let Some(st) = child.try_wait().map_err(|e| format!("try_wait 失败: {e}"))? {
            break st;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return Err(format!("tinc {args:?} 超时（{timeout:?}）"));
        }
        thread::sleep(Duration::from_millis(20));
    };
    let out = out_h.join().unwrap_or_default();
    let err = err_h.join().unwrap_or_default();
    Ok((status, out, err))
}

fn require_tinc_ok(
    bin: &Path,
    socket: Option<&Path>,
    args: &[&str],
    timeout: Duration,
) -> Result<String, String> {
    let (status, out, err) = run_tinc_with_timeout(bin, socket, args, timeout)?;
    if !status.success() {
        return Err(format!("tinc {args:?} 退出 {status}: {err} {out}"));
    }
    Ok(out)
}

fn mcp_stdio_smoke(tinc_bin: &Path) -> Result<String, String> {
    let mut child = Command::new(tinc_bin)
        .arg("mcp")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("启动 {} mcp 失败: {e}", tinc_bin.display()))?;
    let mut stdin = child.stdin.take().ok_or("missing mcp stdin")?;
    let stdout = child.stdout.take().ok_or("missing mcp stdout")?;

    let (tx, rx) = mpsc::channel::<String>();
    thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            if tx.send(line).is_err() {
                break;
            }
        }
    });

    let init_req = r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2024-11-05","capabilities":{},"clientInfo":{"name":"xtask-e2e","version":"1.0"}}}"#;
    let init_notif = r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#;
    let list_req = r#"{"jsonrpc":"2.0","id":2,"method":"tools/list","params":{}}"#;
    writeln!(stdin, "{init_req}\n{init_notif}\n{list_req}")
        .and_then(|()| stdin.flush())
        .map_err(|e| format!("写入 mcp stdin 失败: {e}"))?;

    let deadline = Instant::now() + Duration::from_secs(5);
    let mut saw_init = false;
    let mut tools_line = None;
    while Instant::now() < deadline && (!saw_init || tools_line.is_none()) {
        let rem = deadline.saturating_duration_since(Instant::now());
        match rx.recv_timeout(rem) {
            Ok(line) if line.contains("\"id\":1") || line.contains("\"id\": 1") => {
                saw_init = true;
            }
            Ok(line) if line.contains("\"id\":2") || line.contains("\"id\": 2") => {
                tools_line = Some(line);
            }
            Ok(_) => {}
            Err(_) => break,
        }
    }

    drop(stdin);
    let _ = child.kill();
    let _ = child.wait();

    if !saw_init {
        return Err("未收到 MCP initialize 响应".into());
    }
    let tools = tools_line.ok_or("未收到 MCP tools/list 响应")?;
    let count = validate_mcp_tools_list(&tools)?;
    Ok(format!("initialize OK, {count} tools verified"))
}

fn case_tab_lifecycle(tinc_bin: &Path, socket: Option<&Path>, pid: u32) -> Result<String, String> {
    let tag = format!("e2e-{pid}-life");
    let _guard = TagGuard {
        tinc_bin,
        socket,
        tags: vec![tag.clone()],
    };
    require_tinc_ok(tinc_bin, socket, &["new", "--tag", &tag], Duration::from_secs(5))?;
    let ls = require_tinc_ok(tinc_bin, socket, &["ls", "--json"], Duration::from_secs(5))?;
    if !ls.contains(&tag) {
        return Err(format!("ls --json 中未找到新建标签 {tag}"));
    }
    require_tinc_ok(
        tinc_bin,
        socket,
        &["rename", "--tag", &tag, "E2E-Renamed"],
        Duration::from_secs(5),
    )?;
    require_tinc_ok(
        tinc_bin,
        socket,
        &["clear", "--tag", &tag],
        Duration::from_secs(5),
    )?;
    require_tinc_ok(
        tinc_bin,
        socket,
        &["close", "--tag", &tag],
        Duration::from_secs(5),
    )?;
    Ok("new/ls/rename/clear/close OK".into())
}

fn case_split_and_zoom(tinc_bin: &Path, socket: Option<&Path>, pid: u32) -> Result<String, String> {
    let tag = format!("e2e-{pid}-split");
    let child_tag = format!("e2e-{pid}-split-b");
    let _guard = TagGuard {
        tinc_bin,
        socket,
        tags: vec![child_tag.clone(), tag.clone()],
    };
    require_tinc_ok(tinc_bin, socket, &["new", "--tag", &tag], Duration::from_secs(5))?;
    require_tinc_ok(
        tinc_bin,
        socket,
        &[
            "split",
            "--target-tag",
            &tag,
            "--direction",
            "h",
            "--tag",
            &child_tag,
        ],
        Duration::from_secs(5),
    )?;
    require_tinc_ok(
        tinc_bin,
        socket,
        &["zoom", "--tag", &tag],
        Duration::from_secs(5),
    )?;
    let ls = require_tinc_ok(tinc_bin, socket, &["ls", "--json"], Duration::from_secs(5))?;
    if !ls.contains(&tag) || !ls.contains(&child_tag) {
        return Err("拆分后 ls --json 缺少预期窗格标签".into());
    }
    Ok("split/zoom OK".into())
}

fn case_send_wait_capture(
    tinc_bin: &Path,
    socket: Option<&Path>,
    pid: u32,
) -> Result<String, String> {
    let tag = format!("e2e-{pid}-swc");
    let _guard = TagGuard {
        tinc_bin,
        socket,
        tags: vec![tag.clone()],
    };
    require_tinc_ok(tinc_bin, socket, &["new", "--tag", &tag], Duration::from_secs(5))?;
    require_tinc_ok(
        tinc_bin,
        socket,
        &[
            "send",
            "--tag",
            &tag,
            "--enter",
            "--wait",
            "done",
            "--timeout",
            "10000",
            "echo TINC_E2E_OK",
        ],
        Duration::from_secs(12),
    )?;
    let cap = require_tinc_ok(
        tinc_bin,
        socket,
        &["capture", "--tag", &tag, "--last-command"],
        Duration::from_secs(5),
    )?;
    if !cap.contains("TINC_E2E_OK") {
        return Err(format!("capture --last-command 缺少 TINC_E2E_OK: {cap}"));
    }
    Ok("send --wait + capture OK".into())
}

fn case_batch_tags_wait(tinc_bin: &Path, socket: Option<&Path>, pid: u32) -> Result<String, String> {
    let t1 = format!("e2e-{pid}-b1");
    let t2 = format!("e2e-{pid}-b2");
    let joined = format!("{t1},{t2}");
    let _guard = TagGuard {
        tinc_bin,
        socket,
        tags: vec![t1.clone(), t2.clone()],
    };
    require_tinc_ok(tinc_bin, socket, &["new", "--tag", &t1], Duration::from_secs(5))?;
    require_tinc_ok(tinc_bin, socket, &["new", "--tag", &t2], Duration::from_secs(5))?;
    require_tinc_ok(
        tinc_bin,
        socket,
        &["send", "--tags", &joined, "--enter", "echo TINC_BATCH_OK"],
        Duration::from_secs(5),
    )?;
    require_tinc_ok(
        tinc_bin,
        socket,
        &[
            "wait",
            "--tags",
            &joined,
            "--mode",
            "all",
            "--until",
            "done",
            "--timeout",
            "10000",
        ],
        Duration::from_secs(12),
    )?;
    Ok("batch send/wait --mode all OK".into())
}

fn case_osc7501_status_and_watch(
    tinc_bin: &Path,
    socket: Option<&Path>,
    pid: u32,
) -> Result<String, String> {
    let tag = format!("e2e-{pid}-osc");
    let _guard = TagGuard {
        tinc_bin,
        socket,
        tags: vec![tag.clone()],
    };
    require_tinc_ok(tinc_bin, socket, &["new", "--tag", &tag], Duration::from_secs(5))?;

    let mut watch_cmd = Command::new(tinc_bin);
    if let Some(sock) = socket {
        watch_cmd.env("TINC_SOCKET", sock);
    }
    let mut watcher: Child = watch_cmd
        .args(["watch", "--tag", &tag])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("启动 tinc watch 失败: {e}"))?;
    let watch_out = watcher.stdout.take().ok_or("missing watch stdout")?;
    let (tx, rx) = mpsc::channel::<String>();
    thread::spawn(move || {
        for line in BufReader::new(watch_out).lines().map_while(Result::ok) {
            if tx.send(line).is_err() {
                break;
            }
        }
    });

    thread::sleep(Duration::from_millis(150));
    require_tinc_ok(
        tinc_bin,
        socket,
        &[
            "send",
            "--tag",
            &tag,
            "--enter",
            "--wait",
            "done",
            "--timeout",
            "10000",
            "printf '\\033]7501;state=working;app=e2e\\007'; sleep 0.2; printf '\\033]7501;state=done;app=e2e\\007'",
        ],
        Duration::from_secs(12),
    )?;

    let deadline = Instant::now() + Duration::from_secs(3);
    let mut saw_event = false;
    while Instant::now() < deadline {
        let rem = deadline.saturating_duration_since(Instant::now());
        match rx.recv_timeout(rem) {
            Ok(line) if line.contains("e2e") || line.contains("working") || line.contains("done") => {
                saw_event = true;
                break;
            }
            Ok(_) => {}
            Err(_) => break,
        }
    }
    let _ = watcher.kill();
    let _ = watcher.wait();

    if !saw_event {
        return Err("tinc watch 未收到预期的 OSC 7501 NDJSON 事件".into());
    }
    Ok("OSC 7501 watch NDJSON OK".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_options_handles_flags_and_errors() {
        let opts = parse_options(&[
            "--mcp-only".into(),
            "--tinc".into(),
            "/tmp/tinc".into(),
            "--case".into(),
            "mcp_stdio_smoke".into(),
        ])
        .unwrap();
        assert!(opts.mcp_only);
        assert_eq!(opts.tinc_bin.as_deref(), Some(Path::new("/tmp/tinc")));
        assert_eq!(opts.case.as_deref(), Some("mcp_stdio_smoke"));
        assert!(parse_options(&["--unknown".into()]).is_err());
        assert!(parse_options(&["--socket".into()]).is_err());
    }

    #[test]
    fn validate_mcp_tools_list_checks_all_required_tools() {
        let good = r#"{"jsonrpc":"2.0","id":2,"result":{"tools":[{"name":"tinc_list_panes","annotations":{}},{"name":"tinc_new_tab"},{"name":"tinc_split_pane"},{"name":"tinc_send"},{"name":"tinc_wait"},{"name":"tinc_capture"},{"name":"tinc_focus"},{"name":"tinc_close"},{"name":"tinc_tag"}]}}"#;
        assert_eq!(validate_mcp_tools_list(good), Ok(9));

        let missing_ann = r#"{"result":{"tools":[{"name":"tinc_list_panes"}]}}"#;
        assert!(validate_mcp_tools_list(missing_ann).is_err());

        let missing_tool = r#"{"result":{"tools":[{"name":"tinc_list_panes","annotations":{}}]}}"#;
        assert!(validate_mcp_tools_list(missing_tool).is_err());
    }

    #[test]
    fn format_summary_reports_counts() {
        let out = format_summary(&[
            CaseResult {
                name: "a",
                passed: true,
                detail: "ok".into(),
            },
            CaseResult {
                name: "b",
                passed: false,
                detail: "boom".into(),
            },
        ]);
        assert!(out.contains("[PASS] a: ok"));
        assert!(out.contains("[FAIL] b: boom"));
        assert!(out.contains("Summary: 1/2 passed"));
    }
}
