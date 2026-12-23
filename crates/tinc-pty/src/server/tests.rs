use std::collections::{BTreeMap, VecDeque};
use std::os::unix::ffi::OsStrExt;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use winc_pty::Terminal;
use winc_pty::client::Poll;
use winc_pty::protocol::{FromHelper, Size, ToHelper};

use super::session::{MAX_RECORD_BYTES, Session, admit};
use super::spawn::resolve_spawn_cwd;
use super::{DaemonServer, ServerConfig, run_server};
use crate::client::DaemonClient;
use crate::protocol::CtrlResponse;

fn make_test_session(
    sid: &str,
    attached: Option<(u64, u16)>,
    exited_code: Option<i32>,
    record_path: Option<PathBuf>,
) -> Session {
    let record_save = record_path.is_some();
    Session {
        session_id: sid.to_owned(),
        term: Terminal::new(80, 24, 100),
        master: None,
        child_pid: None,
        attached,
        credit: true,
        eof: exited_code.is_some(),
        input: VecDeque::new(),
        pasting: None,
        title: String::new(),
        cwd: String::new(),
        last_status: None,
        last_blocks: Vec::new(),
        last_history: (0, 0),
        last_cleared: 0,
        cols: 80,
        rows: 24,
        closing: None,
        exited_code,
        record_path,
        record_save,
        record_buf: VecDeque::new(),
        last_process: None,
        md_filter: crate::md_filter::MdFilter::default(),
    }
}

fn connect_with_retry(sock: &std::path::Path) -> DaemonClient {
    let start = Instant::now();
    loop {
        if let Ok(c) = DaemonClient::connect_socket(sock) {
            return c;
        }
        assert!(start.elapsed() < Duration::from_secs(3), "daemon failed to bind");
        std::thread::sleep(Duration::from_millis(15));
    }
}

fn spawn_sh_msg(tab: u16, cwd: &std::path::Path, scrollback: u32, size: Size) -> ToHelper {
    ToHelper::Spawn {
        tab,
        program: Some(b"/bin/sh".to_vec()),
        args: Vec::new(),
        login: false,
        cwd: cwd.as_os_str().as_bytes().to_vec(),
        env: Vec::new(),
        scrollback,
        size,
        integration: None,
        banner: Vec::new(),
        replay: Vec::new(),
        record: None,
    }
}

fn wait_for_frame_containing(client: &DaemonClient, needle: &str, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    let mut screen_lines: BTreeMap<u16, String> = BTreeMap::new();
    while Instant::now() < deadline {
        match client.poll() {
            Poll::Message(FromHelper::Frame { tab, frame }) => {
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
            Poll::Message(_) => {}
            Poll::Empty => std::thread::sleep(Duration::from_millis(10)),
            Poll::Closed => return false,
        }
    }
    false
}

#[test]
fn pty_daemon_persists_session_across_detach_reattach_and_kill() {
    let tmp_dir = std::env::temp_dir().join(format!(
        "tinc-pty-daemon-e2e-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&tmp_dir);
    std::fs::create_dir_all(&tmp_dir).unwrap();
    let sock = tmp_dir.join("test-daemon.sock");

    let stop = Arc::new(AtomicBool::new(false));
    let srv_stop = Arc::clone(&stop);
    let srv_sock = sock.clone();
    let srv_handle = std::thread::spawn(move || {
        let cfg = ServerConfig {
            socket_path: Some(srv_sock),
            foreground: true,
            idle_timeout: Duration::from_secs(30),
        };
        run_server(cfg, Some(srv_stop)).expect("daemon server ok");
    });

    let c1 = connect_with_retry(&sock);

    // 1. 握手 + 新建会话
    let (pid, count) = c1.hello(Duration::from_secs(2)).expect("hello");
    assert!(pid > 0);
    assert_eq!(count, 0);

    let size = Size {
        cols: 80,
        rows: 24,
        width: 720,
        height: 432,
    };
    c1.send(&spawn_sh_msg(1, &tmp_dir, 1000, size))
        .expect("spawn");

    let session_id = {
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            if let Some(CtrlResponse::SessionCreated { tab, session_id }) = c1.poll_ctrl() {
                assert_eq!(tab, 1);
                break session_id;
            }
            assert!(Instant::now() < deadline, "timed out waiting SessionCreated");
            std::thread::sleep(Duration::from_millis(10));
        }
    };

    // 2. 执行命令并验证输出出现在屏幕帧中
    c1.send(&ToHelper::Input {
        tab: 1,
        bytes: b"echo TINC_PERSIST_OK\n".to_vec(),
        rest: 0,
    })
    .expect("input");
    assert!(
        wait_for_frame_containing(&c1, "TINC_PERSIST_OK", Duration::from_secs(3)),
        "initial output should arrive"
    );

    // 3. Detach 并断开客户端 1
    c1.detach(&session_id, Duration::from_secs(2))
        .expect("detach");
    drop(c1);
    std::thread::sleep(Duration::from_millis(50));

    // 4. 新客户端重连，确认会话存活且 attached == false
    let c2 = DaemonClient::connect_socket(&sock).expect("connect c2");
    let (_, count2) = c2.hello(Duration::from_secs(2)).expect("hello c2");
    assert_eq!(count2, 1);
    let sessions = c2.list_sessions(Duration::from_secs(2)).expect("list");
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0].session_id, session_id);
    assert!(!sessions[0].attached);

    // 5. Attach 到原会话，验证全屏快照保留原输出且 shell 仍可交互
    c2.attach(&session_id, 2, size, Duration::from_secs(2))
        .expect("attach");
    assert!(
        wait_for_frame_containing(&c2, "TINC_PERSIST_OK", Duration::from_secs(3)),
        "reattached snapshot must preserve TINC_PERSIST_OK"
    );
    c2.send(&ToHelper::Input {
        tab: 2,
        bytes: b"echo AFTER_REATTACH_OK\n".to_vec(),
        rest: 0,
    })
    .expect("input after reattach");
    assert!(
        wait_for_frame_containing(&c2, "AFTER_REATTACH_OK", Duration::from_secs(3)),
        "reattached shell must remain interactive"
    );

    // 6. Kill 会话并验证清空
    c2.kill(&session_id, Duration::from_secs(2)).expect("kill");
    let kill_deadline = Instant::now() + Duration::from_secs(3);
    loop {
        let list = c2.list_sessions(Duration::from_secs(2)).expect("list");
        if list.is_empty() {
            break;
        }
        assert!(Instant::now() < kill_deadline, "session did not terminate");
        std::thread::sleep(Duration::from_millis(25));
    }

    drop(c2);
    stop.store(true, Ordering::SeqCst);
    srv_handle.join().expect("server join");
    let _ = std::fs::remove_dir_all(&tmp_dir);
}

#[test]
fn settle_closing_reaps_exited_detached_husks_only() {
    let mut srv = DaemonServer::new(Duration::from_secs(60));
    srv.sessions.insert(
        "exited-detached".to_owned(),
        make_test_session("exited-detached", None, Some(0), None),
    );
    srv.sessions.insert(
        "exited-attached".to_owned(),
        make_test_session("exited-attached", Some((1, 1)), Some(1), None),
    );
    srv.sessions.insert(
        "alive-detached".to_owned(),
        make_test_session("alive-detached", None, None, None),
    );

    srv.settle_closing();

    assert!(!srv.sessions.contains_key("exited-detached"));
    assert!(srv.sessions.contains_key("exited-attached"));
    assert!(srv.sessions.contains_key("alive-detached"));
}

#[test]
fn daemon_exits_immediately_after_last_session_killed_and_client_dropped() {
    let tmp_dir = std::env::temp_dir().join(format!(
        "tinc-pty-auto-exit-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&tmp_dir);
    std::fs::create_dir_all(&tmp_dir).unwrap();
    let sock = tmp_dir.join("test-auto-exit.sock");

    let srv_sock = sock.clone();
    let srv_handle = std::thread::spawn(move || {
        let cfg = ServerConfig {
            socket_path: Some(srv_sock),
            foreground: true,
            ..ServerConfig::default()
        };
        run_server(cfg, None).expect("daemon server ok");
    });

    let start = Instant::now();
    let client = connect_with_retry(&sock);
    let _ = client.hello(Duration::from_secs(2)).expect("hello");
    client
        .send(&spawn_sh_msg(
            1,
            &tmp_dir,
            100,
            Size {
                cols: 80,
                rows: 24,
                width: 0,
                height: 0,
            },
        ))
        .expect("spawn");

    let sid = loop {
        if let Some(CtrlResponse::SessionCreated { session_id, .. }) = client.poll_ctrl() {
            break session_id;
        }
        assert!(start.elapsed() < Duration::from_secs(3), "missing SessionCreated");
        std::thread::sleep(Duration::from_millis(10));
    };

    client.kill(&sid, Duration::from_secs(2)).expect("kill");
    drop(client);

    let wait_start = Instant::now();
    srv_handle.join().expect("daemon should exit immediately");
    assert!(
        wait_start.elapsed() < Duration::from_secs(3),
        "daemon should exit immediately once empty and disconnected"
    );
    assert!(!sock.exists(), "daemon socket should be removed on exit");
    let _ = std::fs::remove_dir_all(&tmp_dir);
}

#[test]
fn resolve_spawn_cwd_falls_back_to_home_when_empty_or_missing() {
    let tmp = std::env::temp_dir();
    let mut env_map = BTreeMap::new();
    env_map.insert(b"HOME".to_vec(), tmp.as_os_str().as_bytes().to_vec());

    // 空 cwd 时回退到 $HOME。
    let resolved_empty = resolve_spawn_cwd(b"", &env_map).expect("fallback to HOME");
    assert_eq!(resolved_empty.as_bytes(), tmp.as_os_str().as_bytes());

    // 不存在的目录也回退到 $HOME。
    let resolved_missing =
        resolve_spawn_cwd(b"/nonexistent/tinc-dir-xyz", &env_map).expect("fallback to HOME");
    assert_eq!(resolved_missing.as_bytes(), tmp.as_os_str().as_bytes());

    // 合法目录按原样保留。
    let resolved_valid = resolve_spawn_cwd(b"/", &env_map).expect("explicit valid dir");
    assert_eq!(resolved_valid.as_bytes(), b"/");
}

#[test]
fn record_ring_buffer_trims_to_latest_1mib_and_flushes_atomically() {
    let dir = std::env::temp_dir().join(format!(
        "tinc-pty-record-ring-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    let target = dir.join("nested/output.bin");

    let mut sess = make_test_session("rec-1", Some((1, 1)), None, Some(target.clone()));

    let head = vec![b'A'; 600 * 1024];
    let tail = vec![b'B'; 600 * 1024];
    sess.append_record(&head);
    sess.append_record(&tail);
    assert_eq!(sess.record_buf.len(), MAX_RECORD_BYTES);

    sess.flush_record();
    let disk = std::fs::read(&target).expect("recorded file should exist");
    assert_eq!(disk.len(), MAX_RECORD_BYTES);
    let expected_a = MAX_RECORD_BYTES - tail.len();
    assert!(disk[..expected_a].iter().all(|&b| b == b'A'));
    assert!(disk[expected_a..].iter().all(|&b| b == b'B'));

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn record_save_false_clears_buffer_and_removes_existing_file() {
    let dir = std::env::temp_dir().join(format!(
        "tinc-pty-record-clear-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    let target = dir.join("pane.out");
    std::fs::create_dir_all(&dir).expect("create dir");
    std::fs::write(&target, b"stale output").expect("seed file");

    let mut srv = DaemonServer::new(Duration::from_secs(60));
    let mut sess = make_test_session("rec-2", Some((1, 9)), None, Some(target.clone()));
    sess.append_record(b"fresh bytes");
    srv.sessions.insert("rec-2".to_owned(), sess);

    srv.handle_pty_message(1, ToHelper::Record { tab: 9, save: false });

    let s = srv.sessions.get("rec-2").expect("session remains");
    assert!(!s.record_save);
    assert!(s.record_buf.is_empty());
    assert!(!target.exists(), "existing record file must be deleted");

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn pty_daemon_reports_foreground_process_changes() {
    let tmp_dir = std::env::temp_dir().join(format!(
        "tinc-pty-daemon-proc-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&tmp_dir);
    std::fs::create_dir_all(&tmp_dir).unwrap();
    let sock = tmp_dir.join("proc-daemon.sock");

    let stop = Arc::new(AtomicBool::new(false));
    let srv_stop = Arc::clone(&stop);
    let srv_sock = sock.clone();
    let srv_handle = std::thread::spawn(move || {
        let cfg = ServerConfig {
            socket_path: Some(srv_sock),
            foreground: true,
            idle_timeout: Duration::from_secs(30),
        };
        run_server(cfg, Some(srv_stop)).expect("daemon server ok");
    });

    let client = connect_with_retry(&sock);

    let _ = client.hello(Duration::from_secs(2)).expect("hello");
    let size = Size {
        cols: 80,
        rows: 24,
        width: 720,
        height: 432,
    };
    client
        .send(&spawn_sh_msg(1, &tmp_dir, 200, size))
        .expect("spawn");

    let mut saw_initial = false;
    let deadline = Instant::now() + Duration::from_secs(2);
    while Instant::now() < deadline {
        match client.poll() {
            Poll::Message(FromHelper::Process { tab: 1, name }) if !name.is_empty() => {
                saw_initial = true;
                break;
            }
            Poll::Message(_) => {}
            Poll::Empty => std::thread::sleep(Duration::from_millis(20)),
            Poll::Closed => panic!("daemon closed early"),
        }
    }
    assert!(saw_initial, "must emit initial foreground process name");

    let _ = client.send(&ToHelper::Input {
        tab: 1,
        bytes: b"sleep 1.2\r".to_vec(),
        rest: 0,
    });
    let mut saw_sleep = false;
    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline {
        match client.poll() {
            Poll::Message(FromHelper::Process { tab: 1, name }) if name.contains("sleep") => {
                saw_sleep = true;
                break;
            }
            Poll::Message(_) => {}
            Poll::Empty => std::thread::sleep(Duration::from_millis(25)),
            Poll::Closed => panic!("daemon closed early"),
        }
    }
    assert!(saw_sleep, "must report running foreground command (sleep)");

    stop.store(true, Ordering::SeqCst);
    drop(client);
    let _ = srv_handle.join();
    let _ = std::fs::remove_dir_all(&tmp_dir);
}

#[test]
fn batch_kill_four_sessions_and_immediate_drop_leaves_zero_orphans() {
    let tmp_dir = std::env::temp_dir().join(format!(
        "tinc-pty-batch-kill-{}-{}",
        std::process::id(),
        Instant::now().elapsed().as_nanos()
    ));
    std::fs::create_dir_all(&tmp_dir).expect("mkdir");
    let sock = tmp_dir.join("daemon.sock");

    let stop = Arc::new(AtomicBool::new(false));
    let srv_stop = Arc::clone(&stop);
    let srv_sock = sock.clone();
    let srv_handle = std::thread::spawn(move || {
        let cfg = ServerConfig {
            socket_path: Some(srv_sock),
            foreground: true,
            idle_timeout: Duration::from_secs(30),
        };
        run_server(cfg, Some(srv_stop)).expect("daemon server ok");
    });

    let client = connect_with_retry(&sock);
    let _ = client.hello(Duration::from_secs(2)).expect("hello");
    let size = Size {
        cols: 80,
        rows: 24,
        width: 0,
        height: 0,
    };

    let mut session_ids = Vec::new();
    for tab in 1..=4_u16 {
        client
            .send(&spawn_sh_msg(tab, &tmp_dir, 200, size))
            .expect("spawn");
    }
    let deadline = Instant::now() + Duration::from_secs(3);
    while session_ids.len() < 4 && Instant::now() < deadline {
        if let Some(CtrlResponse::SessionCreated { session_id, .. }) = client.poll_ctrl() {
            session_ids.push(session_id);
        } else {
            std::thread::sleep(Duration::from_millis(10));
        }
    }
    assert_eq!(session_ids.len(), 4, "expected 4 created sessions");

    // 模拟关闭 4 窗格标签：前 3 条非阻塞 Kill，最后 1 条同步等待 Ack 屏障后立刻断开连接。
    for sid in &session_ids[..3] {
        client
            .send_ctrl(&crate::protocol::CtrlRequest::Kill {
                session_id: sid.clone(),
                request_id: crate::client::next_ctrl_request_id(),
            })
            .expect("send non-blocking kill");
    }
    client
        .kill(&session_ids[3], Duration::from_secs(2))
        .expect("barrier kill on last session");
    drop(client);

    // 重新探测守护进程：必须 0 个会话残留（全部进入 closing 并被回收）。
    let probe = connect_with_retry(&sock);
    let remaining = probe
        .list_sessions(Duration::from_secs(2))
        .expect("list_sessions");
    assert!(
        remaining.is_empty(),
        "expected 0 orphan sessions after batch kill + immediate drop, got {remaining:?}"
    );

    stop.store(true, Ordering::SeqCst);
    drop(probe);
    let _ = srv_handle.join();
    let _ = std::fs::remove_dir_all(&tmp_dir);
}

#[test]
fn input_admission_accepts_or_rejects_whole_batch() {
    let max = super::MAX_PENDING_INPUT as u64;
    let mut pasting = None;
    // 本批总共放不下：整批拒绝，中间分块不会漏进来。
    assert!(!admit(&mut pasting, (max - 1) as usize, 2, 1));
    assert_eq!(pasting, Some(false));
    assert!(!admit(&mut pasting, 0, 2, 0));
    assert_eq!(pasting, None, "rest=0 closes the batch");

    // 新的一批超出上限：拒绝；恰好放下：接受。
    assert!(!admit(&mut pasting, 0, 0, max + 1));
    assert_eq!(pasting, Some(false));
    assert!(!admit(&mut pasting, 0, 0, 0));
    assert!(admit(&mut pasting, 10, 10, max - 20));
    assert_eq!(pasting, Some(true));
    assert!(admit(&mut pasting, 0, max as usize, 0), "already-admitted batch keeps all chunks");
    assert_eq!(pasting, None);
}
