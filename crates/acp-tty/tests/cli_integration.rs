#![allow(missing_docs)]

use std::io::{Read, Write};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, Instant};

const BIN_PATH: &str = env!("CARGO_BIN_EXE_acp-tty");
#[cfg(unix)]
static TEMP_SEQ: AtomicU64 = AtomicU64::new(1);

fn run_with_timeout(cmd: &mut Command, stdin_bytes: Option<&[u8]>, timeout: Duration) -> (ExitStatus, String, String) {
    cmd.stdin(if stdin_bytes.is_some() {
        Stdio::piped()
    } else {
        Stdio::null()
    })
    .stdout(Stdio::piped())
    .stderr(Stdio::piped());

    let mut child: Child = cmd.spawn().expect("spawn acp-tty");

    if let Some(bytes) = stdin_bytes {
        let mut stdin = child.stdin.take().expect("piped stdin");
        let payload = bytes.to_vec();
        thread::spawn(move || {
            let _ = stdin.write_all(&payload);
        });
    }

    let mut stdout = child.stdout.take().expect("piped stdout");
    let mut stderr = child.stderr.take().expect("piped stderr");
    let out_handle = thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = stdout.read_to_end(&mut buf);
        String::from_utf8_lossy(&buf).into_owned()
    });
    let err_handle = thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = stderr.read_to_end(&mut buf);
        String::from_utf8_lossy(&buf).into_owned()
    });

    let deadline = Instant::now() + timeout;
    let status = loop {
        if let Some(status) = child.try_wait().expect("try_wait acp-tty") {
            break status;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            let out = out_handle.join().unwrap_or_default();
            let err = err_handle.join().unwrap_or_default();
            panic!("acp-tty timed out after {timeout:?}\nstdout={out}\nstderr={err}");
        }
        thread::sleep(Duration::from_millis(20));
    };

    let out = out_handle.join().unwrap_or_default();
    let err = err_handle.join().unwrap_or_default();
    (status, out, err)
}

#[test]
fn cli_version_and_help() {
    let mut ver_cmd = Command::new(BIN_PATH);
    ver_cmd.arg("--version");
    let (status, out, err) = run_with_timeout(&mut ver_cmd, None, Duration::from_secs(5));
    assert!(status.success(), "stderr={err}");
    assert!(out.starts_with("acp-tty "), "stdout={out}");

    let mut help_cmd = Command::new(BIN_PATH);
    help_cmd.arg("--help");
    let (status, out, err) = run_with_timeout(&mut help_cmd, None, Duration::from_secs(5));
    assert!(status.success(), "stderr={err}");
    assert!(!out.contains("md-render"), "stdout={out}");
    assert!(out.contains("--cmd"), "stdout={out}");

}

#[cfg(unix)]
struct MockScriptGuard {
    dir: std::path::PathBuf,
    script: std::path::PathBuf,
}

#[cfg(unix)]
impl MockScriptGuard {
    fn new(tag: &str, body: &str) -> Self {
        use std::os::unix::fs::PermissionsExt;

        let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("acp-it-{tag}-{}-{seq}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create temp dir");
        let script = dir.join("mock_acp.sh");
        std::fs::write(&script, body).expect("write mock script");
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755))
            .expect("chmod mock script");
        Self { dir, script }
    }
}

#[cfg(unix)]
impl Drop for MockScriptGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

#[cfg(unix)]
const MOCK_ACP_SUCCESS: &str = r#"#!/bin/sh
while IFS= read -r line; do
  id=$(printf '%s\n' "$line" | sed -n 's/.*"id"[[:space:]]*:[[:space:]]*\([0-9][0-9]*\).*/\1/p')
  case "$line" in
    *'"method":"initialize"'*|*'"method": "initialize"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"protocolVersion":1,"agentCapabilities":{}}}\n' "$id"
      ;;
    *'"method":"session/new"'*|*'"method": "session/new"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"sessionId":"mock-s1"}}\n' "$id"
      ;;
    *'"method":"session/prompt"'*|*'"method": "session/prompt"'*)
      printf '%s\n' '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"mock-s1","update":{"sessionUpdate":"tool_call","title":"read_file","rawInput":{"path":"Cargo.toml"}}}}'
      printf '%s\n' '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"mock-s1","update":{"sessionUpdate":"tool_call_update","status":"completed"}}}'
      printf '%s\n' '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"mock-s1","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"MOCK_ACP_REPLY_OK"}}}}'
      printf '{"jsonrpc":"2.0","id":%s,"result":{"stopReason":"end_turn"}}\n' "$id"
      ;;
  esac
done
"#;

#[cfg(unix)]
const MOCK_ACP_ERROR: &str = r#"#!/bin/sh
while IFS= read -r line; do
  id=$(printf '%s\n' "$line" | sed -n 's/.*"id"[[:space:]]*:[[:space:]]*\([0-9][0-9]*\).*/\1/p')
  case "$line" in
    *'"method":"initialize"'*|*'"method": "initialize"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"protocolVersion":1,"agentCapabilities":{}}}\n' "$id"
      ;;
    *'"method":"session/new"'*|*'"method": "session/new"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"sessionId":"mock-s1"}}\n' "$id"
      ;;
    *'"method":"session/prompt"'*|*'"method": "session/prompt"'*)
      printf '{"jsonrpc":"2.0","id":%s,"error":{"code":-32000,"message":"mock backend boom"}}\n' "$id"
      ;;
  esac
done
"#;

#[cfg(unix)]
#[test]
fn acp_once_streams_reply_and_tool_call() {
    let mock = MockScriptGuard::new("ok", MOCK_ACP_SUCCESS);
    let mut cmd = Command::new(BIN_PATH);
    cmd.args([
        "--cmd",
        "/bin/sh",
        mock.script.to_str().expect("utf-8 script path"),
        "--no-tinc-mcp",
        "--once",
        "hello",
    ]);
    let (status, out, err) = run_with_timeout(&mut cmd, None, Duration::from_secs(10));
    assert!(
        status.success(),
        "expected success, got {status:?}\nstdout={out}\nstderr={err}"
    );
    assert!(
        out.contains("read_file"),
        "expected tool_call title in stdout:\n{out}\nstderr={err}"
    );
    assert!(
        out.contains("MOCK_ACP_REPLY_OK"),
        "expected assistant reply in stdout:\n{out}\nstderr={err}"
    );
    assert!(
        out.contains("\x1b]7502;md=start\x07")
            && out.contains("\x1b]7502;md=end\x07"),
        "expected OSC 7502 markdown markers in stdout:\n{out}"
    );
}

#[cfg(unix)]
#[test]
fn acp_once_propagates_rpc_error() {
    let mock = MockScriptGuard::new("err", MOCK_ACP_ERROR);
    let mut cmd = Command::new(BIN_PATH);
    cmd.args([
        "--cmd",
        "/bin/sh",
        mock.script.to_str().expect("utf-8 script path"),
        "--no-tinc-mcp",
        "--once",
        "hello",
    ]);
    let (status, out, err) = run_with_timeout(&mut cmd, None, Duration::from_secs(10));
    assert!(
        !status.success(),
        "expected non-zero exit on RPC error\nstdout={out}\nstderr={err}"
    );
    let combined = format!("{out}\n{err}");
    assert!(
        combined.contains("mock backend boom"),
        "expected RPC error message in output:\n{combined}"
    );
}
