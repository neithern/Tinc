use std::collections::{BTreeMap, VecDeque};
use std::io::Read;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use winc_pty::Terminal;
use winc_pty::client::Poll;
use winc_pty::protocol::{FromHelper, Size, ToHelper};

use super::session::{MAX_RECORD_BYTES, PasteBatch, Session, Subscriber, admit};
use super::spawn::resolve_spawn_cwd;
use super::{DaemonServer, ServerConfig, run_server};
use crate::client::DaemonClient;
use crate::protocol::{
    AttachRole, CtrlRequest, CtrlResponse, FrameDecoder, RawFrame, decode_ctrl_response,
    decode_pty_message,
};

fn make_test_session(
    sid: &str,
    attached: Option<(u64, u16)>,
    exited_code: Option<i32>,
    record_path: Option<PathBuf>,
) -> Session {
    let record_save = record_path.is_some();
    let subscribers = attached
        .map(|(client_id, tab)| Subscriber {
            client_id,
            tab,
            role: AttachRole::Desktop,
            credit: true,
            needs_full: false,
        })
        .into_iter()
        .collect();
    Session {
        session_id: sid.to_owned(),
        term: Terminal::new(80, 24, 100),
        master: None,
        child_pid: None,
        subscribers,
        eof: exited_code.is_some(),
        input: VecDeque::new(),
        pasting: None,
        pasting_owner: None,
        title: String::new(),
        cwd: String::new(),
        last_status: None,
        last_blocks: Vec::new(),
        cols: 80,
        rows: 24,
        closing: None,
        exited_code,
        record_path,
        record_save,
        record_buf: VecDeque::new(),
        last_process: None,
        md_filter: crate::md_filter::MdFilter::new(),
    }
}

fn connect_with_retry(sock: &std::path::Path) -> DaemonClient {
    let start = Instant::now();
    loop {
        if let Ok(c) = DaemonClient::connect_socket(sock) {
            return c;
        }
        assert!(
            start.elapsed() < Duration::from_secs(3),
            "daemon failed to bind"
        );
        std::thread::sleep(Duration::from_millis(15));
    }
}

/// 读取非阻塞 socket 上当前所有可读帧，按原始收发顺序返回 PTY 消息与 Ctrl 响应。
fn read_from_peer(peer: &mut UnixStream) -> (Vec<FromHelper>, Vec<CtrlResponse>) {
    let mut bytes = Vec::new();
    let mut buf = [0u8; 16 * 1024];
    loop {
        match peer.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => bytes.extend_from_slice(&buf[..n]),
            Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => break,
            Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
    }
    let mut decoder = FrameDecoder::default();
    decoder.push(&bytes);
    let mut pty = Vec::new();
    let mut ctrl = Vec::new();
    while let Ok(Some(frame)) = decoder.next_frame() {
        match frame {
            RawFrame::Pty(payload) => {
                pty.push(decode_pty_message::<FromHelper>(&payload).expect("valid pty frame"));
            }
            RawFrame::Ctrl(payload) => {
                ctrl.push(decode_ctrl_response(&payload).expect("valid ctrl frame"));
            }
        }
    }
    (pty, ctrl)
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
    let tmp_dir = std::env::temp_dir().join(format!("tinc-pty-daemon-e2e-{}", std::process::id()));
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
            assert!(
                Instant::now() < deadline,
                "timed out waiting SessionCreated"
            );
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
    let tmp_dir = std::env::temp_dir().join(format!("tinc-pty-auto-exit-{}", std::process::id()));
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
        assert!(
            start.elapsed() < Duration::from_secs(3),
            "missing SessionCreated"
        );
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
    let dir = std::env::temp_dir().join(format!("tinc-pty-record-ring-{}", std::process::id()));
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
    let dir = std::env::temp_dir().join(format!("tinc-pty-record-clear-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let target = dir.join("pane.out");
    std::fs::create_dir_all(&dir).expect("create dir");
    std::fs::write(&target, b"stale output").expect("seed file");

    let mut srv = DaemonServer::new(Duration::from_secs(60));
    let mut sess = make_test_session("rec-2", Some((1, 9)), None, Some(target.clone()));
    sess.append_record(b"fresh bytes");
    srv.sessions.insert("rec-2".to_owned(), sess);

    srv.handle_pty_message(
        1,
        ToHelper::Record {
            tab: 9,
            save: false,
        },
    );

    let s = srv.sessions.get("rec-2").expect("session remains");
    assert!(!s.record_save);
    assert!(s.record_buf.is_empty());
    assert!(!target.exists(), "existing record file must be deleted");

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn pty_daemon_reports_foreground_process_changes() {
    let tmp_dir = std::env::temp_dir().join(format!("tinc-pty-daemon-proc-{}", std::process::id()));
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
    assert_eq!(
        pasting,
        Some(PasteBatch {
            admitted: false,
            remaining: 1
        })
    );
    assert!(!admit(&mut pasting, 0, 2, 0));
    assert_eq!(pasting, None, "rest=0 closes the batch");

    // 新的一批超出上限：拒绝；恰好放下：接受。
    assert!(!admit(&mut pasting, 0, 0, max + 1));
    assert_eq!(
        pasting,
        Some(PasteBatch {
            admitted: false,
            remaining: max + 1
        })
    );
    assert!(!admit(&mut pasting, 0, 0, 0));
    assert!(admit(&mut pasting, 10, 10, max - 20));
    assert_eq!(
        pasting,
        Some(PasteBatch {
            admitted: true,
            remaining: max - 20
        })
    );
    // 后续分块只消耗预留额度；即使客户端谎报新的 rest，也不能扩大已预留容量。
    assert!(admit(&mut pasting, 0, 100, 1));
    assert_eq!(
        pasting,
        Some(PasteBatch {
            admitted: true,
            remaining: max - 120
        })
    );
    // 超出剩余预留额度的块被拒绝，后续分块保持 false 直到该批结束（rest=0）。
    assert!(!admit(&mut pasting, 0, max as usize, 1));
    assert!(!admit(&mut pasting, 0, 0, 0));
    assert_eq!(pasting, None);

    // 被中断后残留的 Some(admitted=true) 也不能接纳超出剩余额度的新块。
    assert!(admit(&mut pasting, 0, 10, 5));
    assert_eq!(
        pasting,
        Some(PasteBatch {
            admitted: true,
            remaining: 5
        })
    );
    assert!(!admit(&mut pasting, 0, 100, 0));
    assert_eq!(pasting, None);

    // 残留 Some(admitted=true) 且队列已接近上限时，后续大块也会被 reject（防御性双重校验）。
    let mut stale = Some(PasteBatch {
        admitted: true,
        remaining: 100,
    });
    assert!(!admit(&mut stale, (max - 10) as usize, 50, 0));
    assert_eq!(stale, None);
}

#[test]
// 子进程故意留给 DaemonServer::reap_children 的 waitpid 回收，验证真实退出路径。
#[allow(clippy::zombie_processes)]
fn exited_is_queued_after_final_frame_for_short_lived_child() {
    use super::conn::ClientConn;

    let (srv_stream, mut peer) = UnixStream::pair().expect("socket pair");
    srv_stream
        .set_nonblocking(true)
        .expect("server nonblocking");
    peer.set_nonblocking(true).expect("peer nonblocking");

    let mut srv = DaemonServer::new(Duration::from_secs(60));
    srv.clients.insert(1, ClientConn::new(srv_stream));
    let child = std::process::Command::new("/bin/sh")
        .args(["-c", "exit 0"])
        .spawn()
        .expect("spawn short lived child");
    let mut sess = make_test_session("exit-order", Some((1, 1)), None, None);
    sess.child_pid = Some(child.id() as libc::pid_t);
    // 模拟尚未被 Credit 取走的最后一批终端输出：退出末帧也必须先于 Exited 下发。
    sess.subscriber_mut(1).unwrap().credit = false;
    sess.term.feed(b"FINAL_MARKER\r\n");
    srv.sessions.insert("exit-order".to_owned(), sess);

    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        srv.tick_after_poll();
        if srv.sessions["exit-order"].exited_code.is_some() {
            break;
        }
        assert!(Instant::now() < deadline, "test child did not exit");
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(
        !srv.clients[&1].has_pending_write(),
        "tick must flush the client outbox"
    );
    let (pty, _ctrl) = read_from_peer(&mut peer);
    let frame_idx = pty.iter().position(|msg| {
        matches!(msg, FromHelper::Frame { tab: 1, frame } if frame.lines.iter().any(|(_, line)| line.text.contains("FINAL_MARKER")))
    });
    let exited_idx = pty
        .iter()
        .position(|msg| matches!(msg, FromHelper::Exited { tab: 1, code: 0, .. }));
    assert!(frame_idx.is_some(), "final output frame missing: {pty:?}");
    assert!(exited_idx.is_some(), "Exited notification missing: {pty:?}");
    assert!(
        frame_idx < exited_idx,
        "final Frame must be queued before Exited: {pty:?}"
    );
}

#[test]
fn short_lived_pty_final_output_precedes_exited() {
    let tmp_dir =
        std::env::temp_dir().join(format!("tinc-pty-exit-order-e2e-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp_dir);
    std::fs::create_dir_all(&tmp_dir).unwrap();
    let sock = tmp_dir.join("exit-order.sock");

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
    let mut spawn = spawn_sh_msg(1, &tmp_dir, 200, size);
    if let ToHelper::Spawn { args, .. } = &mut spawn {
        *args = vec![b"-c".to_vec(), b"printf TINC_EXIT_FINAL; exit 0".to_vec()];
    }
    client.send(&spawn).expect("spawn short lived command");

    let mut saw_before = false;
    let mut saw_after = false;
    let mut exited = false;
    let deadline = Instant::now() + Duration::from_secs(4);
    while !exited && Instant::now() < deadline {
        match client.poll() {
            Poll::Message(FromHelper::Frame { tab: 1, frame }) => {
                if frame
                    .lines
                    .iter()
                    .any(|(_, line)| line.text.contains("TINC_EXIT_FINAL"))
                {
                    if exited {
                        saw_after = true;
                    } else {
                        saw_before = true;
                    }
                }
                let _ = client.send(&ToHelper::Credit { tab: 1 });
            }
            Poll::Message(FromHelper::Exited { tab: 1, .. }) => exited = true,
            Poll::Message(_) => {}
            Poll::Empty => std::thread::sleep(Duration::from_millis(5)),
            Poll::Closed => panic!("daemon closed early"),
        }
    }
    assert!(exited, "short lived command should emit Exited");
    // `Exited` 之后短暂排空，确保没有末帧被排到通知之后。
    let drain_deadline = Instant::now() + Duration::from_millis(150);
    while Instant::now() < drain_deadline {
        match client.poll() {
            Poll::Message(FromHelper::Frame { tab: 1, frame }) => {
                if frame
                    .lines
                    .iter()
                    .any(|(_, line)| line.text.contains("TINC_EXIT_FINAL"))
                {
                    saw_after = true;
                }
                let _ = client.send(&ToHelper::Credit { tab: 1 });
            }
            Poll::Message(_) => {}
            Poll::Empty => std::thread::sleep(Duration::from_millis(5)),
            Poll::Closed => break,
        }
    }
    assert!(
        saw_before,
        "final output Frame must be delivered before Exited"
    );
    assert!(!saw_after, "no final output Frame may arrive after Exited");

    stop.store(true, Ordering::SeqCst);
    drop(client);
    let _ = srv_handle.join();
    let _ = std::fs::remove_dir_all(&tmp_dir);
}

#[test]
fn bare_probe_connect_does_not_trigger_idle_exit() {
    let tmp_dir =
        std::env::temp_dir().join(format!("tinc-pty-probe-idle-e2e-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp_dir);
    std::fs::create_dir_all(&tmp_dir).unwrap();
    let sock = tmp_dir.join("probe-idle.sock");

    let stop = Arc::new(AtomicBool::new(false));
    let srv_stop = Arc::clone(&stop);
    let srv_sock = sock.clone();
    let srv_handle = std::thread::spawn(move || {
        let cfg = ServerConfig {
            socket_path: Some(srv_sock),
            foreground: true,
            idle_timeout: Duration::ZERO,
        };
        run_server(cfg, Some(srv_stop)).expect("daemon server ok");
    });

    // 模拟 `cleanup_stale_sockets` 的零字节探活连接并立刻断开。
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        if let Ok(probe) = UnixStream::connect(&sock) {
            drop(probe);
            break;
        }
        assert!(Instant::now() < deadline, "daemon socket did not appear");
        std::thread::sleep(Duration::from_millis(5));
    }
    // 给服务端留出处理探活 EOF 的时间窗口，确认不会误判 `had_client = true` 而提前退出。
    std::thread::sleep(Duration::from_millis(80));

    let client = DaemonClient::connect_socket(&sock).expect("daemon must stay alive after bare probe");
    let (_, sessions) = client
        .hello(Duration::from_secs(1))
        .expect("real client hello must succeed after bare probe");
    assert_eq!(sessions, 0);

    // 真实客户端握手后断开，空闲超时为 0 时守护进程应迅速退出。
    drop(client);
    let exit_deadline = Instant::now() + Duration::from_secs(2);
    while !srv_handle.is_finished() && Instant::now() < exit_deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(
        srv_handle.is_finished(),
        "daemon should exit promptly after real client disconnects"
    );
    stop.store(true, Ordering::SeqCst);
    let _ = srv_handle.join();
    let _ = std::fs::remove_dir_all(&tmp_dir);
}

#[test]
fn attach_and_detach_respect_session_ownership() {
    use super::conn::ClientConn;

    let (s1, mut p1) = UnixStream::pair().expect("client 1 socket pair");
    let (s2, mut p2) = UnixStream::pair().expect("client 2 socket pair");
    s1.set_nonblocking(true).expect("s1 nonblocking");
    s2.set_nonblocking(true).expect("s2 nonblocking");
    p1.set_nonblocking(true).expect("p1 nonblocking");
    p2.set_nonblocking(true).expect("p2 nonblocking");

    let mut srv = DaemonServer::new(Duration::from_secs(60));
    srv.sessions.insert(
        "own-1".to_owned(),
        make_test_session("own-1", None, None, None),
    );
    srv.clients.insert(1, ClientConn::new(s1));
    srv.clients.insert(2, ClientConn::new(s2));

    let attach = |tab: u16, role: AttachRole| CtrlRequest::Attach {
        request_id: 100,
        session_id: "own-1".to_owned(),
        tab,
        cols: 80,
        rows: 24,
        pixel_w: 0,
        pixel_h: 0,
        role,
    };

    // 客户端 1 先附加会话。
    srv.handle_ctrl_request(1, attach(1, AttachRole::Desktop));
    srv.flush_all_clients();
    let (_pty1, ctrl1) = read_from_peer(&mut p1);
    assert!(
        matches!(
            ctrl1.as_slice(),
            [CtrlResponse::AttachResult { result: Ok(()), .. }, ..]
        ),
        "owner attach should succeed: {ctrl1:?}"
    );
    assert_eq!(srv.sessions["own-1"].subscribers.len(), 1);
    assert!(srv.sessions["own-1"].has_subscriber_tab(1, 1));

    // v6 多客户端并发订阅：客户端 2 可直接以 Secondary 附着，不踢掉客户端 1。
    srv.handle_ctrl_request(2, attach(2, AttachRole::Secondary));
    srv.flush_all_clients();
    let (_pty2, ctrl2) = read_from_peer(&mut p2);
    assert!(
        matches!(
            ctrl2.as_slice(),
            [CtrlResponse::AttachResult { result: Ok(()), .. }, ..]
        ),
        "secondary concurrent attach should succeed: {ctrl2:?}"
    );
    assert_eq!(srv.sessions["own-1"].subscribers.len(), 2);
    assert!(srv.sessions["own-1"].has_subscriber_tab(1, 1));
    assert!(srv.sessions["own-1"].has_subscriber_tab(2, 2));

    // 客户端 2 的 Detach 仅解绑自身，绝不影响客户端 1。
    srv.handle_ctrl_request(
        2,
        CtrlRequest::Detach {
            session_id: "own-1".to_owned(),
            request_id: 41,
        },
    );
    srv.flush_all_clients();
    let (_pty2, ctrl2) = read_from_peer(&mut p2);
    assert!(
        matches!(
            ctrl2.as_slice(),
            [CtrlResponse::Ack {
                request_id: 41,
                ok: true,
                ..
            }]
        ),
        "subscribed client detach should succeed: {ctrl2:?}"
    );
    assert_eq!(srv.sessions["own-1"].subscribers.len(), 1);
    assert!(srv.sessions["own-1"].has_subscriber_tab(1, 1));

    // 未订阅客户端再次 Detach 不得清掉客户端 1。
    srv.handle_ctrl_request(
        2,
        CtrlRequest::Detach {
            session_id: "own-1".to_owned(),
            request_id: 410,
        },
    );
    srv.flush_all_clients();
    let (_pty2, ctrl2) = read_from_peer(&mut p2);
    assert!(
        matches!(ctrl2.as_slice(), [CtrlResponse::Ack { request_id: 410, ok: false, reason: Some(reason) }] if reason.contains("another client")),
        "non-subscriber detach should be rejected: {ctrl2:?}"
    );
    assert!(srv.sessions["own-1"].has_subscriber_tab(1, 1));

    // 客户端 1 Detach 后会话变为未附加状态。
    srv.handle_ctrl_request(
        1,
        CtrlRequest::Detach {
            session_id: "own-1".to_owned(),
            request_id: 42,
        },
    );
    srv.flush_all_clients();
    let (_pty1, ctrl1) = read_from_peer(&mut p1);
    assert!(
        matches!(
            ctrl1.as_slice(),
            [CtrlResponse::Ack {
                request_id: 42,
                ok: true,
                ..
            }]
        ),
        "owner detach should succeed: {ctrl1:?}"
    );
    assert!(!srv.sessions["own-1"].is_attached());

    // 粘贴批次属主校验：旧客户端 Detach 不得清除新客户端的活跃粘贴批次。
    srv.handle_ctrl_request(2, attach(2, AttachRole::Desktop));
    srv.flush_all_clients();
    let _ = read_from_peer(&mut p2);
    {
        let sess = srv.sessions.get_mut("own-1").unwrap();
        sess.pasting = Some(PasteBatch {
            admitted: true,
            remaining: 7,
        });
        sess.pasting_owner = Some(2);
    }
    srv.handle_ctrl_request(
        1,
        CtrlRequest::Detach {
            session_id: "own-1".to_owned(),
            request_id: 43,
        },
    );
    srv.flush_all_clients();
    let (_pty1, ctrl1) = read_from_peer(&mut p1);
    assert!(
        matches!(ctrl1.as_slice(), [CtrlResponse::Ack { request_id: 43, ok: false, reason: Some(reason) }] if reason.contains("another client")),
        "stale owner detach should be rejected: {ctrl1:?}"
    );
    assert!(srv.sessions["own-1"].has_subscriber_tab(2, 2));
    assert!(
        srv.sessions["own-1"].pasting.is_some(),
        "non-owner detach must not reset the owner's active paste batch"
    );

    // 当前订阅者 Detach 成功时清除其粘贴批次状态。
    srv.handle_ctrl_request(
        2,
        CtrlRequest::Detach {
            session_id: "own-1".to_owned(),
            request_id: 44,
        },
    );
    srv.flush_all_clients();
    let (_pty2, ctrl2) = read_from_peer(&mut p2);
    assert!(
        matches!(
            ctrl2.as_slice(),
            [CtrlResponse::Ack {
                request_id: 44,
                ok: true,
                ..
            }]
        ),
        "owner detach should succeed: {ctrl2:?}"
    );
    assert!(!srv.sessions["own-1"].is_attached());
    assert_eq!(srv.sessions["own-1"].pasting, None);

    // 客户端断开连接同样会清除其粘贴批次状态。
    srv.handle_ctrl_request(2, attach(2, AttachRole::Desktop));
    srv.flush_all_clients();
    let _ = read_from_peer(&mut p2);
    {
        let sess = srv.sessions.get_mut("own-1").unwrap();
        sess.pasting = Some(PasteBatch {
            admitted: false,
            remaining: 9,
        });
        sess.pasting_owner = Some(2);
    }
    srv.clients.get_mut(&2).unwrap().closed = true;
    srv.drop_closed_clients();
    assert!(!srv.sessions["own-1"].is_attached());
    assert_eq!(srv.sessions["own-1"].pasting, None);
}

#[test]
fn attach_and_resize_clamp_unreasonable_terminal_sizes() {
    use super::conn::ClientConn;

    let (s1, mut p1) = UnixStream::pair().expect("client socket pair");
    s1.set_nonblocking(true).expect("server nonblocking");
    p1.set_nonblocking(true).expect("peer nonblocking");
    let mut srv = DaemonServer::new(Duration::from_secs(60));
    srv.sessions.insert(
        "size-1".to_owned(),
        make_test_session("size-1", None, None, None),
    );
    srv.clients.insert(1, ClientConn::new(s1));

    srv.handle_ctrl_request(
        1,
        CtrlRequest::Attach {
            request_id: 1,
            session_id: "size-1".to_owned(),
            tab: 1,
            cols: u16::MAX,
            rows: u16::MAX,
            pixel_w: 0,
            pixel_h: 0,
            role: AttachRole::Desktop,
        },
    );
    srv.flush_all_clients();
    let (_pty, ctrl) = read_from_peer(&mut p1);
    assert!(
        matches!(
            ctrl.as_slice(),
            [CtrlResponse::AttachResult { result: Ok(()), .. }, ..]
        ),
        "oversized Attach should be clamped and succeed: {ctrl:?}"
    );
    {
        let sess = &srv.sessions["size-1"];
        assert_eq!(
            (sess.cols, sess.rows),
            (super::MAX_TERMINAL_COLS, super::MAX_TERMINAL_ROWS)
        );
        assert_eq!(
            (sess.term.cols(), sess.term.rows()),
            (
                usize::from(super::MAX_TERMINAL_COLS),
                usize::from(super::MAX_TERMINAL_ROWS)
            )
        );
    }

    // 直接 Resize 路径同样不能绕过安全上限。
    srv.handle_pty_message(
        1,
        ToHelper::Resize {
            tab: 1,
            size: Size {
                cols: u16::MAX,
                rows: u16::MAX,
                width: 0,
                height: 0,
            },
        },
    );
    {
        let sess = &srv.sessions["size-1"];
        assert_eq!(
            (sess.term.cols(), sess.term.rows()),
            (
                usize::from(super::MAX_TERMINAL_COLS),
                usize::from(super::MAX_TERMINAL_ROWS)
            )
        );
    }

    // 合法尺寸保持原样。
    srv.handle_pty_message(
        1,
        ToHelper::Resize {
            tab: 1,
            size: Size {
                cols: 120,
                rows: 40,
                width: 960,
                height: 640,
            },
        },
    );
    {
        let sess = &srv.sessions["size-1"];
        assert_eq!((sess.cols, sess.rows), (120, 40));
        assert_eq!((sess.term.cols(), sess.term.rows()), (120, 40));
    }

    // Spawn 的初始终端尺寸走同一钳制函数，0 也归一到 1x1。
    let clamped = super::clamp_terminal_size(Size {
        cols: u16::MAX,
        rows: u16::MAX,
        width: 0,
        height: 0,
    });
    assert_eq!(
        (clamped.cols, clamped.rows),
        (super::MAX_TERMINAL_COLS, super::MAX_TERMINAL_ROWS)
    );
    let tiny = super::clamp_terminal_size(Size {
        cols: 0,
        rows: 0,
        width: 0,
        height: 0,
    });
    assert_eq!((tiny.cols, tiny.rows), (1, 1));
}

#[test]
fn accept_error_backoff_classifies_transient_and_persistent_errors() {
    let would_block = std::io::Error::from(std::io::ErrorKind::WouldBlock);
    assert!(super::accept_backoff_delay(&would_block).is_none());
    let interrupted = std::io::Error::from(std::io::ErrorKind::Interrupted);
    assert!(super::accept_backoff_delay(&interrupted).is_none());
    for errno in [libc::EMFILE, libc::ENFILE] {
        let err = std::io::Error::from_raw_os_error(errno);
        assert_eq!(
            super::accept_backoff_delay(&err),
            Some(super::ACCEPT_ERROR_BACKOFF),
            "EMFILE/ENFILE must back off instead of busy-spinning"
        );
    }
    let conn_aborted = std::io::Error::from_raw_os_error(libc::ECONNABORTED);
    assert_eq!(
        super::accept_backoff_delay(&conn_aborted),
        Some(super::ACCEPT_ERROR_BACKOFF)
    );

    // 退避期限计入 poll 超时，保证到点重试而不是等满 200ms 的常规轮询周期。
    let mut srv = DaemonServer::new(Duration::from_secs(60));
    srv.accept_backoff_until = Some(Instant::now() + Duration::from_millis(40));
    let ms = srv.poll_timeout_ms();
    assert!(
        (1..=60).contains(&ms),
        "poll timeout should wake for accept backoff, got {ms}"
    );
}

#[test]
fn replay_discards_only_historical_query_responses() {
    let mut term = Terminal::new(80, 24, 100);
    super::feed_initial_output(&mut term, b"old\x1b[6n\x1b[c\x1b[?u", b"\x1b[5n");
    assert_eq!(term.take_responses(), b"\x1b[0n");
    term.feed(b"\x1b[6n");
    assert_eq!(term.take_responses(), b"\x1b[1;4R");
}

#[test]
fn attach_snapshot_requires_credit_before_delta() {
    use super::conn::ClientConn;

    let (s1, mut p1) = UnixStream::pair().expect("client socket pair");
    s1.set_nonblocking(true).expect("server nonblocking");
    p1.set_nonblocking(true).expect("peer nonblocking");
    let mut srv = DaemonServer::new(Duration::from_secs(60));
    let mut session = make_test_session("credit-1", None, None, None);
    session.term.feed(
        b"\x1b[?1003;1004;1006;2004h\x1b[5 q\x1b[?12h\x1b[?25l\x1b[>3u\x1b[>4;2m",
    );
    let live_modes = session.term.modes();
    srv.sessions.insert("credit-1".to_owned(), session);
    srv.clients.insert(1, ClientConn::new(s1));

    srv.handle_ctrl_request(
        1,
        CtrlRequest::Attach {
            request_id: 1,
            session_id: "credit-1".to_owned(),
            tab: 1,
            cols: 80,
            rows: 24,
            pixel_w: 0,
            pixel_h: 0,
            role: AttachRole::Desktop,
        },
    );
    srv.flush_all_clients();
    let (pty, ctrl) = read_from_peer(&mut p1);
    assert!(
        matches!(
            ctrl.as_slice(),
            [CtrlResponse::AttachResult { result: Ok(()), .. }, ..]
        ),
        "attach should succeed: {ctrl:?}"
    );
    let initial_frames = pty
        .iter()
        .filter(|msg| matches!(msg, FromHelper::Frame { tab: 1, .. }))
        .count();
    assert_eq!(
        initial_frames, 1,
        "attach should emit exactly one initial full snapshot: {pty:?}"
    );
    assert!(pty.iter().any(|msg| matches!(
        msg,
        FromHelper::Frame { tab: 1, frame }
            if frame.modes == live_modes
                && frame.cursor.shape == Some(winc_pty::protocol::CursorShape::Bar)
                && frame.cursor.blink == Some(true)
                && !frame.cursor.visible
                && frame.keyboard == 1 | (2 << winc_pty::input::MODIFY_OTHER_KEYS_SHIFT)
    )));

    // 客户端尚未处理快照并回发 Credit：之后的终端变化必须留在会话里，不能提前发增量帧。
    srv.sessions
        .get_mut("credit-1")
        .unwrap()
        .term
        .feed(b"AFTER_SNAPSHOT\r\n");
    srv.tick_after_poll();
    let (pty, _ctrl) = read_from_peer(&mut p1);
    assert!(
        pty.is_empty(),
        "no delta frame may be emitted before client Credit: {pty:?}"
    );

    // 客户端处理快照后回发 Credit，被暂存的增量帧才应下发。
    srv.handle_pty_message(1, ToHelper::Credit { tab: 1 });
    srv.tick_after_poll();
    let (pty, _ctrl) = read_from_peer(&mut p1);
    let got_marker = pty.iter().any(|msg| {
        matches!(msg, FromHelper::Frame { tab: 1, frame } if frame.lines.iter().any(|(_, line)| line.text.contains("AFTER_SNAPSHOT")))
    });
    assert!(
        got_marker,
        "delta frame should follow client Credit: {pty:?}"
    );
}

#[test]
fn release_client_detaches_kept_sessions_and_kills_rest_without_touching_other_clients() {
    use super::conn::ClientConn;

    let (s1, mut p1) = UnixStream::pair().expect("client 1 pair");
    let (s2, _p2) = UnixStream::pair().expect("client 2 pair");
    s1.set_nonblocking(true).unwrap();
    s2.set_nonblocking(true).unwrap();
    p1.set_nonblocking(true).unwrap();

    let mut srv = DaemonServer::new(Duration::from_secs(60));
    srv.clients.insert(1, ClientConn::new(s1));
    srv.clients.insert(2, ClientConn::new(s2));

    srv.sessions.insert(
        "c1-keep".to_owned(),
        make_test_session("c1-keep", Some((1, 1)), None, None),
    );
    srv.sessions.insert(
        "c1-idle".to_owned(),
        make_test_session("c1-idle", Some((1, 2)), None, None),
    );
    srv.sessions.insert(
        "c2-live".to_owned(),
        make_test_session("c2-live", Some((2, 1)), None, None),
    );

    srv.handle_ctrl_request(
        1,
        CtrlRequest::ReleaseClient {
            request_id: 77,
            keep_sessions: vec!["c1-keep".to_owned()],
        },
    );
    srv.flush_all_clients();
    let (_pty, ctrl) = read_from_peer(&mut p1);
    assert!(matches!(
        ctrl.as_slice(),
        [CtrlResponse::Ack {
            request_id: 77,
            ok: true,
            ..
        }]
    ));

    // 保活清单中的会话已干净分离，未在清单中的同客户端会话已进入 closing，其他客户端会话完全不受影响。
    assert!(!srv.sessions["c1-keep"].is_attached());
    assert!(srv.sessions["c1-keep"].closing.is_none());
    assert!(srv.sessions["c1-idle"].closing.is_some());
    assert!(srv.sessions["c2-live"].has_subscriber_tab(2, 1));
    assert!(srv.sessions["c2-live"].closing.is_none());
}

#[test]
fn multi_client_fanout_backpressure_catchup_and_desktop_resize_priority() {
    use super::conn::ClientConn;

    let (s1, mut p1) = UnixStream::pair().expect("desktop pair");
    let (s2, mut p2) = UnixStream::pair().expect("web pair");
    s1.set_nonblocking(true).unwrap();
    s2.set_nonblocking(true).unwrap();
    p1.set_nonblocking(true).unwrap();
    p2.set_nonblocking(true).unwrap();

    let mut srv = DaemonServer::new(Duration::from_secs(60));
    srv.sessions.insert(
        "shared-1".to_owned(),
        make_test_session("shared-1", None, None, None),
    );
    srv.clients.insert(1, ClientConn::new(s1));
    srv.clients.insert(2, ClientConn::new(s2));

    // 1. Desktop (client 1, tab 1) 以 100x30 附着。
    srv.handle_ctrl_request(
        1,
        CtrlRequest::Attach {
            request_id: 1,
            session_id: "shared-1".to_owned(),
            tab: 1,
            cols: 100,
            rows: 30,
            pixel_w: 0,
            pixel_h: 0,
            role: AttachRole::Desktop,
        },
    );
    srv.flush_all_clients();
    let _ = read_from_peer(&mut p1);
    assert_eq!((srv.sessions["shared-1"].cols, srv.sessions["shared-1"].rows), (100, 30));

    // 2. Secondary (client 2, tab 7) 以 60x20 并发附着：桌面窗口尺寸优先，不改写 PTY 尺寸！
    srv.handle_ctrl_request(
        2,
        CtrlRequest::Attach {
            request_id: 2,
            session_id: "shared-1".to_owned(),
            tab: 7,
            cols: 60,
            rows: 20,
            pixel_w: 0,
            pixel_h: 0,
            role: AttachRole::Secondary,
        },
    );
    srv.flush_all_clients();
    let _ = read_from_peer(&mut p2);
    assert_eq!(
        (srv.sessions["shared-1"].cols, srv.sessions["shared-1"].rows),
        (100, 30),
        "secondary attach must not resize while desktop subscriber is present"
    );

    // Secondary 主动发 Resize 也被桌面优先策略拦截。
    srv.handle_pty_message(
        2,
        ToHelper::Resize {
            tab: 7,
            size: Size {
                cols: 50,
                rows: 15,
                width: 0,
                height: 0,
            },
        },
    );
    assert_eq!((srv.sessions["shared-1"].cols, srv.sessions["shared-1"].rows), (100, 30));

    // 3. 仅客户端 1 归还 Credit（客户端 2 背压未归还）：终端输出后客户端 1 收到增量帧，客户端 2 标记 needs_full。
    srv.handle_pty_message(1, ToHelper::Credit { tab: 1 });
    srv.sessions
        .get_mut("shared-1")
        .unwrap()
        .term
        .feed(b"FAST_DELTA_LINE\r\n");
    srv.dispatch_session_outputs();
    srv.flush_all_clients();

    let (pty1, _) = read_from_peer(&mut p1);
    assert!(
        pty1.iter().any(|m| matches!(
            m,
            FromHelper::Frame { tab: 1, frame }
                if frame.lines.iter().any(|(_, l)| l.text.contains("FAST_DELTA_LINE"))
        )),
        "desktop fast client must receive delta frame: {pty1:?}"
    );
    let (pty2_before, _) = read_from_peer(&mut p2);
    assert!(
        pty2_before.is_empty(),
        "backpressured secondary client must not receive frame before Credit"
    );
    assert!(srv.sessions["shared-1"].subscriber(2).unwrap().needs_full);

    // 4. 客户端 2 随后归还 Credit（即使此时无新 PTY 输出），立即收到全屏追平快照！
    srv.handle_pty_message(2, ToHelper::Credit { tab: 7 });
    srv.dispatch_session_outputs();
    srv.flush_all_clients();
    let (pty2_after, _) = read_from_peer(&mut p2);
    assert!(
        pty2_after.iter().any(|m| matches!(
            m,
            FromHelper::Frame { tab: 7, frame }
                if frame.full && frame.lines.iter().any(|(_, l)| l.text.contains("FAST_DELTA_LINE"))
        )),
        "secondary client must catch up with full snapshot on Credit: {pty2_after:?}"
    );
    assert!(!srv.sessions["shared-1"].subscriber(2).unwrap().needs_full);

    // 5. Desktop 客户端退出并发送 ReleaseClient(keep=[])：因 Secondary 仍在订阅，绝不误杀会话！
    srv.handle_ctrl_request(
        1,
        CtrlRequest::ReleaseClient {
            request_id: 99,
            keep_sessions: Vec::new(),
        },
    );
    assert!(srv.sessions["shared-1"].closing.is_none());
    assert!(!srv.sessions["shared-1"].has_subscriber_tab(1, 1));
    assert!(srv.sessions["shared-1"].has_subscriber_tab(2, 7));

    // 6. Desktop 离场后，Secondary 获得尺寸控制权，Resize 立即生效！
    srv.handle_pty_message(
        2,
        ToHelper::Resize {
            tab: 7,
            size: Size {
                cols: 72,
                rows: 22,
                width: 0,
                height: 0,
            },
        },
    );
    assert_eq!((srv.sessions["shared-1"].cols, srv.sessions["shared-1"].rows), (72, 22));

    // 7. Observer 只读角色附着后不得关闭会话；显式 Kill 必须向其他订阅者下发 Disconnected。
    let (s3, mut p3) = UnixStream::pair().expect("observer pair");
    s3.set_nonblocking(true).unwrap();
    p3.set_nonblocking(true).unwrap();
    srv.clients.insert(3, ClientConn::new(s3));
    srv.handle_ctrl_request(
        3,
        CtrlRequest::Attach {
            request_id: 103,
            session_id: "shared-1".to_owned(),
            tab: 9,
            cols: 40,
            rows: 10,
            pixel_w: 0,
            pixel_h: 0,
            role: AttachRole::Observer,
        },
    );
    srv.flush_all_clients();
    let _ = read_from_peer(&mut p3);
    assert_eq!((srv.sessions["shared-1"].cols, srv.sessions["shared-1"].rows), (72, 22));

    srv.handle_pty_message(3, ToHelper::Close { tab: 9 });
    assert!(
        srv.sessions["shared-1"].closing.is_none(),
        "observer Close must be ignored"
    );

    srv.handle_ctrl_request(
        2,
        CtrlRequest::Kill {
            session_id: "shared-1".to_owned(),
            request_id: 104,
        },
    );
    srv.flush_all_clients();
    let (pty3, _) = read_from_peer(&mut p3);
    assert!(
        pty3.iter()
            .any(|m| matches!(m, FromHelper::Disconnected { tab: 9 })),
        "peer subscriber must receive Disconnected on Kill: {pty3:?}"
    );
}

#[test]
fn reconcile_detached_reaps_unclaimed_idle_orphans_and_protects_kept_busy_and_attached() {
    use super::conn::ClientConn;
    use winc_pty::protocol::{ProgramStatus, StatusState};

    let (s1, mut p1) = UnixStream::pair().expect("client pair");
    s1.set_nonblocking(true).unwrap();
    p1.set_nonblocking(true).unwrap();

    let mut srv = DaemonServer::new(Duration::from_secs(60));
    srv.clients.insert(1, ClientConn::new(s1));

    // 1. 待恢复清单中的 detached 空闲会话：必须保留。
    srv.sessions.insert(
        "kept-idle".to_owned(),
        make_test_session("kept-idle", None, None, None),
    );
    // 2. 未在恢复清单中的 detached 空闲会话（含残留的 OSC 7501 `Done` 状态）：应被自动回收。
    let mut done_orphan = make_test_session("orphan-idle", None, None, None);
    done_orphan.last_status = Some(ProgramStatus {
        state: StatusState::Done,
        kind: None,
        progress: None,
        app: Some("Claude".to_owned()),
        title: Some("Done".to_owned()),
        msg: None,
    });
    srv.sessions.insert("orphan-idle".to_owned(), done_orphan);
    // 3. 未在恢复清单中但正在运行活跃任务（如 OSC 7501 状态）的 detached 会话：默认保护不误杀。
    let master_fd = {
        use std::os::fd::FromRawFd as _;
        let mut m = 0;
        let mut s = 0;
        // SAFETY: `m` 与 `s` 为有效栈上整数指针，其余可选参数传空指针；成功后关闭从端并将主端交给 `OwnedFd` 唯一接管。
        unsafe {
            let rc = libc::openpty(
                &mut m,
                &mut s,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            );
            assert_eq!(rc, 0, "openpty");
            libc::close(s);
            std::os::fd::OwnedFd::from_raw_fd(m)
        }
    };
    let mut busy_orphan = make_test_session("orphan-busy", None, None, None);
    busy_orphan.master = Some(master_fd);
    busy_orphan.last_status = Some(ProgramStatus {
        state: StatusState::Working,
        kind: None,
        progress: None,
        app: Some("Claude".to_owned()),
        title: Some("Running".to_owned()),
        msg: None,
    });
    srv.sessions.insert("orphan-busy".to_owned(), busy_orphan);

    // 4. 已附加到当前窗口的新会话：即使不在恢复清单中也绝不受影响。
    srv.sessions.insert(
        "attached-new".to_owned(),
        make_test_session("attached-new", Some((1, 1)), None, None),
    );

    srv.handle_ctrl_request(
        1,
        CtrlRequest::ReconcileDetached {
            request_id: 88,
            keep_sessions: vec!["kept-idle".to_owned()],
            kill_busy_unclaimed: false,
        },
    );
    srv.flush_all_clients();
    let (_pty, ctrl) = read_from_peer(&mut p1);
    assert!(matches!(
        ctrl.as_slice(),
        [CtrlResponse::Ack {
            request_id: 88,
            ok: true,
            ..
        }]
    ));

    assert!(srv.sessions["kept-idle"].closing.is_none());
    assert!(srv.sessions["orphan-idle"].closing.is_some());
    assert!(srv.sessions["orphan-busy"].closing.is_none());
    assert!(srv.sessions["attached-new"].closing.is_none());

    // 当用户显式设置 LocalKeepAlive::Off（`kill_busy_unclaimed = true`）时，未认领的活跃会话也一并清理。
    srv.handle_ctrl_request(
        1,
        CtrlRequest::ReconcileDetached {
            request_id: 89,
            keep_sessions: vec!["kept-idle".to_owned()],
            kill_busy_unclaimed: true,
        },
    );
    assert!(srv.sessions["orphan-busy"].closing.is_some());
    assert!(srv.sessions["kept-idle"].closing.is_none());
}

#[test]
fn pty_daemon_replies_to_osc11_and_dsr996_end_to_end() {
    use winc_pty::protocol::Theme;

    let tmp_dir = std::env::temp_dir().join(format!("tinc-pty-osc11-e2e-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp_dir);
    std::fs::create_dir_all(&tmp_dir).unwrap();
    let sock = tmp_dir.join("test-osc11.sock");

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

    let light = Theme {
        fg: [0x11, 0x22, 0x33],
        bg: [0xfa, 0xfb, 0xfc],
        cursor: [0x44, 0x55, 0x66],
        palette: [[0xaa, 0xbb, 0xcc]; 16],
    };
    client.send(&ToHelper::Theme(light)).expect("send theme");

    let size = Size {
        cols: 240,
        rows: 24,
        width: 1920,
        height: 432,
    };
    client
        .send(&spawn_sh_msg(1, &tmp_dir, 1000, size))
        .expect("spawn");

    let session_id = {
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            if let Some(CtrlResponse::SessionCreated { tab, session_id }) = client.poll_ctrl() {
                assert_eq!(tab, 1);
                break session_id;
            }
            assert!(Instant::now() < deadline, "timed out waiting SessionCreated");
            std::thread::sleep(Duration::from_millis(10));
        }
    };

    // 子进程在真实 PTY 上以 raw 模式发 OSC 11 (BEL / ST) 与 CSI ? 996 n，并将读回的应答转义后打印。
    let probe = concat!(
        "old=$(stty -g); stty raw -echo min 0 time 2; ",
        "printf '\\033]11;?\\007\\033]11;?\\033\\\\\\033[?996n'; ",
        "resp=$(cat | od -An -tx1 | tr -d ' \\n'); ",
        "stty \"$old\"; echo \"PROBE:$resp:END\"\n"
    );
    client
        .send(&ToHelper::Input {
            tab: 1,
            bytes: probe.as_bytes().to_vec(),
            rest: 0,
        })
        .expect("input");

    let expected_hex: String = b"\x1b]11;rgb:fafa/fbfb/fcfc\x07\x1b]11;rgb:fafa/fbfb/fcfc\x1b\\\x1b[?997;2n"
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    let expected_marker = format!("PROBE:{expected_hex}:END");
    let deadline = Instant::now() + Duration::from_secs(4);
    let mut screen_lines: BTreeMap<u16, String> = BTreeMap::new();
    let mut matched = false;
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
                if screen_lines.values().any(|l| l.contains(&expected_marker)) {
                    matched = true;
                    break;
                }
            }
            Poll::Message(_) => {}
            Poll::Empty => std::thread::sleep(Duration::from_millis(10)),
            Poll::Closed => break,
        }
    }
    assert!(
        matched,
        "expected {expected_marker}, got screen: {screen_lines:?}"
    );

    let _ = client.kill(&session_id, Duration::from_secs(2));
    drop(client);
    stop.store(true, Ordering::SeqCst);
    srv_handle.join().expect("server join");
    let _ = std::fs::remove_dir_all(&tmp_dir);
}
