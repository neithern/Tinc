#![cfg(unix)]
#![allow(missing_docs)]

use std::collections::BTreeMap;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use tinc_pty::client::DaemonClient;
use tinc_pty::protocol::CtrlResponse;
use winc_pty::client::{Client as PipeClient, Poll as PipePoll};
use winc_pty::protocol::{FromHelper, Size, ToHelper};

const BIN_PATH: &str = env!("CARGO_BIN_EXE_tinc-pty");
static TEMP_SEQ: AtomicU64 = AtomicU64::new(1);

struct TempDirGuard {
    path: PathBuf,
}

impl TempDirGuard {
    fn new(tag: &str) -> Self {
        let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("tpit-{tag}-{}-{seq}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).expect("create temp dir");
        Self { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

struct ChildGuard {
    child: Option<Child>,
}

impl ChildGuard {
    fn spawn_daemon(sock: &Path, idle_timeout_secs: u64) -> Self {
        let child = Command::new(BIN_PATH)
            .args([
                "--daemon",
                "--foreground",
                "--socket",
                sock.to_str().expect("utf-8 socket path"),
                "--idle-timeout",
                &idle_timeout_secs.to_string(),
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn tinc-pty --daemon");
        Self { child: Some(child) }
    }

    fn wait_exit(mut self, timeout: Duration) -> ExitStatus {
        let mut child = self.child.take().expect("child present");
        let deadline = Instant::now() + timeout;
        loop {
            if let Some(status) = child.try_wait().expect("try_wait daemon") {
                return status;
            }
            if Instant::now() >= deadline {
                let _ = child.kill();
                let out = child.wait_with_output().ok();
                let stderr = out
                    .map(|o| String::from_utf8_lossy(&o.stderr).into_owned())
                    .unwrap_or_default();
                panic!("daemon did not exit within {timeout:?}; stderr={stderr}");
            }
            std::thread::sleep(Duration::from_millis(25));
        }
    }
}

impl Drop for ChildGuard {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.take()
            && child.try_wait().ok().flatten().is_none()
        {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

fn default_size() -> Size {
    Size {
        cols: 80,
        rows: 24,
        width: 720,
        height: 432,
    }
}

fn spawn_sh_msg(tab: u16, cwd: &Path, size: Size) -> ToHelper {
    ToHelper::Spawn {
        tab,
        program: Some(b"/bin/sh".to_vec()),
        args: Vec::new(),
        login: false,
        cwd: cwd.as_os_str().as_bytes().to_vec(),
        env: Vec::new(),
        scrollback: 1000,
        size,
        integration: None,
        banner: Vec::new(),
        replay: Vec::new(),
        record: None,
    }
}

fn connect_with_retry(sock: &Path, timeout: Duration) -> DaemonClient {
    let deadline = Instant::now() + timeout;
    loop {
        if let Ok(client) = DaemonClient::connect_socket(sock) {
            return client;
        }
        assert!(
            Instant::now() < deadline,
            "timed out connecting to daemon socket {}",
            sock.display()
        );
        std::thread::sleep(Duration::from_millis(15));
    }
}

fn wait_session_created(client: &DaemonClient, expected_tab: u16, timeout: Duration) -> String {
    let deadline = Instant::now() + timeout;
    loop {
        if let Some(CtrlResponse::SessionCreated { tab, session_id }) = client.poll_ctrl() {
            assert_eq!(tab, expected_tab);
            return session_id;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting SessionCreated for tab {expected_tab}"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn wait_for_frame_containing(client: &DaemonClient, needle: &str, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    let mut screen_lines: BTreeMap<u16, String> = BTreeMap::new();
    while Instant::now() < deadline {
        match client.poll() {
            PipePoll::Message(FromHelper::Frame { tab, frame }) => {
                if frame.full {
                    screen_lines.clear();
                }
                for (row, line) in frame.lines {
                    screen_lines.insert(row, line.text);
                }
                let _ = client.send(&ToHelper::Credit { tab });
                if screen_lines.values().any(|l| l.contains(needle)) {
                    return true;
                }
            }
            PipePoll::Message(_) => {}
            PipePoll::Empty => std::thread::sleep(Duration::from_millis(10)),
            PipePoll::Closed => return false,
        }
    }
    false
}

fn wait_detached_state(
    client: &DaemonClient,
    session_id: &str,
    expected_attached: bool,
    timeout: Duration,
) {
    let deadline = Instant::now() + timeout;
    loop {
        let sessions = client
            .list_sessions(Duration::from_secs(2))
            .expect("list_sessions");
        if let Some(info) = sessions.iter().find(|s| s.session_id == session_id)
            && info.attached == expected_attached
        {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "session {session_id} did not reach attached={expected_attached}; last={sessions:?}"
        );
        std::thread::sleep(Duration::from_millis(15));
    }
}

#[test]
fn daemon_spawn_io_release_reattach_and_idle_exit() {
    let tmp = TempDirGuard::new("reattach");
    let sock = tmp.path().join("daemon.sock");
    let daemon = ChildGuard::spawn_daemon(&sock, 1);

    let c1 = connect_with_retry(&sock, Duration::from_secs(4));
    let (daemon_pid, initial_count) = c1.hello(Duration::from_secs(2)).expect("c1 hello");
    assert!(daemon_pid > 0);
    assert_eq!(initial_count, 0);

    let size = default_size();
    c1.send(&spawn_sh_msg(1, tmp.path(), size))
        .expect("spawn sh");
    let sid = wait_session_created(&c1, 1, Duration::from_secs(3));

    c1.send(&ToHelper::Input {
        tab: 1,
        bytes: b"echo TINC_INT_BEFORE_DETACH\n".to_vec(),
        rest: 0,
    })
    .expect("input before release");
    assert!(
        wait_for_frame_containing(&c1, "TINC_INT_BEFORE_DETACH", Duration::from_secs(4)),
        "expected output before release"
    );

    c1.release_client(vec![sid.clone()], Duration::from_secs(2))
        .expect("release_client");
    drop(c1);

    let c2 = connect_with_retry(&sock, Duration::from_secs(3));
    let (_, count2) = c2.hello(Duration::from_secs(2)).expect("c2 hello");
    assert_eq!(count2, 1);
    wait_detached_state(&c2, &sid, false, Duration::from_secs(2));

    c2.attach(&sid, 2, size, Duration::from_secs(2))
        .expect("c2 attach");
    assert!(
        wait_for_frame_containing(&c2, "TINC_INT_BEFORE_DETACH", Duration::from_secs(4)),
        "reattached replay must contain previous output"
    );

    c2.send(&ToHelper::Input {
        tab: 2,
        bytes: b"echo TINC_INT_AFTER_REATTACH\n".to_vec(),
        rest: 0,
    })
    .expect("input after reattach");
    assert!(
        wait_for_frame_containing(&c2, "TINC_INT_AFTER_REATTACH", Duration::from_secs(4)),
        "reattached shell must remain interactive"
    );

    c2.kill(&sid, Duration::from_secs(2)).expect("kill session");
    let empty_deadline = Instant::now() + Duration::from_secs(3);
    loop {
        let sessions = c2.list_sessions(Duration::from_secs(2)).expect("list after kill");
        if sessions.is_empty() {
            break;
        }
        assert!(
            Instant::now() < empty_deadline,
            "session did not disappear after kill: {sessions:?}"
        );
        std::thread::sleep(Duration::from_millis(15));
    }
    drop(c2);

    let status = daemon.wait_exit(Duration::from_secs(6));
    assert!(status.success(), "daemon exited with {status:?}");
}

#[test]
fn daemon_reconcile_detached_prunes_unlisted_sessions() {
    let tmp = TempDirGuard::new("reconcile");
    let sock = tmp.path().join("daemon.sock");
    let daemon = ChildGuard::spawn_daemon(&sock, 1);

    let c1 = connect_with_retry(&sock, Duration::from_secs(4));
    c1.hello(Duration::from_secs(2)).expect("c1 hello");

    let size = default_size();
    c1.send(&spawn_sh_msg(1, tmp.path(), size)).expect("spawn s1");
    let s1 = wait_session_created(&c1, 1, Duration::from_secs(3));
    c1.send(&spawn_sh_msg(2, tmp.path(), size)).expect("spawn s2");
    let s2 = wait_session_created(&c1, 2, Duration::from_secs(3));
    assert_ne!(s1, s2);

    c1.release_client(vec![s1.clone(), s2.clone()], Duration::from_secs(2))
        .expect("release_client keep both");
    drop(c1);

    let c2 = connect_with_retry(&sock, Duration::from_secs(3));
    let (_, count) = c2.hello(Duration::from_secs(2)).expect("c2 hello");
    assert_eq!(count, 2);
    wait_detached_state(&c2, &s1, false, Duration::from_secs(2));
    wait_detached_state(&c2, &s2, false, Duration::from_secs(2));

    c2.reconcile_detached(vec![s1.clone()], true, Duration::from_secs(2))
        .expect("reconcile_detached");
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        let sessions = c2.list_sessions(Duration::from_secs(2)).expect("list_sessions");
        if sessions.len() == 1 && sessions[0].session_id == s1 {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "reconcile_detached did not prune unlisted session s2: {sessions:?}"
        );
        std::thread::sleep(Duration::from_millis(15));
    }

    c2.kill(&s1, Duration::from_secs(2)).expect("kill s1");
    drop(c2);

    let status = daemon.wait_exit(Duration::from_secs(6));
    assert!(status.success(), "daemon exited with {status:?}");
}

#[test]
fn daemon_invalid_cli_args_fail_fast() {
    let missing_sock = Command::new(BIN_PATH)
        .args(["--daemon", "--socket"])
        .stdin(Stdio::null())
        .output()
        .expect("run tinc-pty --daemon --socket");
    assert!(!missing_sock.status.success());
    assert!(!missing_sock.stderr.is_empty());

    let bad_timeout = Command::new(BIN_PATH)
        .args(["--daemon", "--idle-timeout", "invalid"])
        .stdin(Stdio::null())
        .output()
        .expect("run tinc-pty --daemon --idle-timeout invalid");
    assert!(!bad_timeout.status.success());
    assert!(!bad_timeout.stderr.is_empty());
}

#[test]
fn stdio_pipe_mode_spawn_and_exit() {
    let tmp = TempDirGuard::new("pipe");
    let client = PipeClient::start(Path::new(BIN_PATH), || {}).expect("start stdio tinc-pty");
    client.send(&spawn_sh_msg(1, tmp.path(), default_size()));
    client.send(&ToHelper::Input {
        tab: 1,
        bytes: b"echo TINC_PIPE_OK; exit 0\n".to_vec(),
        rest: 0,
    });

    let deadline = Instant::now() + Duration::from_secs(5);
    let mut screen_lines: BTreeMap<u16, String> = BTreeMap::new();
    let mut saw_marker = false;
    let mut exit_code: Option<i32> = None;

    while Instant::now() < deadline && (!saw_marker || exit_code.is_none()) {
        match client.poll() {
            PipePoll::Message(FromHelper::Frame { tab, frame }) => {
                if frame.full {
                    screen_lines.clear();
                }
                for (row, line) in frame.lines {
                    screen_lines.insert(row, line.text);
                }
                client.send(&ToHelper::Credit { tab });
                if screen_lines.values().any(|l| l.contains("TINC_PIPE_OK")) {
                    saw_marker = true;
                }
            }
            PipePoll::Message(FromHelper::Exited { tab: 1, code, .. }) => {
                exit_code = Some(code);
            }
            PipePoll::Message(_) => {}
            PipePoll::Empty => std::thread::sleep(Duration::from_millis(10)),
            PipePoll::Closed => break,
        }
    }

    assert!(saw_marker, "expected TINC_PIPE_OK in pipe mode frames");
    assert_eq!(exit_code, Some(0), "expected clean exit code 0");
    client.send(&ToHelper::Close { tab: 1 });
    drop(client);
}

#[test]
fn daemon_multi_client_concurrent_attach_and_release_isolation() {
    use tinc_pty::protocol::AttachRole;

    let tmp = TempDirGuard::new("multi");
    let sock = tmp.path().join("daemon.sock");
    let daemon = ChildGuard::spawn_daemon(&sock, 0);

    let desktop = connect_with_retry(&sock, Duration::from_secs(3));
    desktop.hello(Duration::from_secs(2)).expect("desktop hello");
    let size = Size {
        cols: 100,
        rows: 30,
        width: 0,
        height: 0,
    };
    desktop
        .send(&spawn_sh_msg(1, tmp.path(), size))
        .expect("spawn sh");
    let sid = wait_session_created(&desktop, 1, Duration::from_secs(3));

    // Web (Secondary) 并发附着同一会话（尝试缩小尺寸不得覆盖桌面 100x30）。
    let web = connect_with_retry(&sock, Duration::from_secs(3));
    web.hello(Duration::from_secs(2)).expect("web hello");
    web.attach_with_role(
        &sid,
        9,
        Size {
            cols: 60,
            rows: 20,
            width: 0,
            height: 0,
        },
        AttachRole::Secondary,
        Duration::from_secs(2),
    )
    .expect("secondary attach must succeed concurrently");

    let list = web.list_sessions(Duration::from_secs(2)).expect("list");
    assert_eq!(list.len(), 1);
    assert_eq!((list[0].cols, list[0].rows), (100, 30));

    // 从 Web 端发送输入，桌面端和 Web 端都收到实时输出。
    web.send(&ToHelper::Credit { tab: 9 }).expect("web credit");
    web.send(&ToHelper::Input {
        tab: 9,
        bytes: b"echo TINC_MULTI_SYNC_OK\n".to_vec(),
        rest: 0,
    })
    .expect("web input");
    assert!(
        wait_for_frame_containing(&desktop, "TINC_MULTI_SYNC_OK", Duration::from_secs(4)),
        "desktop client must receive output triggered by web client"
    );
    assert!(
        wait_for_frame_containing(&web, "TINC_MULTI_SYNC_OK", Duration::from_secs(4)),
        "web client must receive output"
    );

    // 桌面端退出并发送空 keep_sessions：因 Web 仍在线，会话绝不被杀。
    desktop
        .release_client(Vec::new(), Duration::from_secs(2))
        .expect("desktop release");
    drop(desktop);

    web.send(&ToHelper::Input {
        tab: 9,
        bytes: b"echo TINC_WEB_STILL_ALIVE\n".to_vec(),
        rest: 0,
    })
    .expect("web input after desktop exit");
    assert!(
        wait_for_frame_containing(&web, "TINC_WEB_STILL_ALIVE", Duration::from_secs(4)),
        "session must stay alive for web client after desktop release"
    );

    web.kill(&sid, Duration::from_secs(2)).expect("kill");
    drop(web);

    let status = daemon.wait_exit(Duration::from_secs(6));
    assert!(status.success(), "daemon exited with {status:?}");
}
