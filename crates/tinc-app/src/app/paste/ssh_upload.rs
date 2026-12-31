//! SSH 远端文件/截图批量上传引擎与取消清理（从 `paste.rs` 拆出）。

use super::*;

/// 校验并组装待上传条目列表（不整文件读入内存）。
fn build_upload_items(payload: UploadPayload) -> Result<(Vec<UploadItem>, u64), String> {
    match payload {
        UploadPayload::Image(img) => {
            let Some(png) = img.into_png()? else {
                return Ok((Vec::new(), 0));
            };
            let size = png.len() as u64;
            if size > MAX_UPLOAD {
                return Err(crate::i18n::tr_fmt!("图片大小（{}）超过上传上限（{}）", "Image size ({}) exceeds upload limit ({})"; format_size(size),
                        format_size(MAX_UPLOAD)));
            }
            Ok((
                vec![UploadItem {
                    remote_name: "paste.png".to_owned(),
                    display_name: "paste.png".to_owned(),
                    size,
                    source: UploadSource::Bytes(png),
                }],
                size,
            ))
        }
        UploadPayload::Files(files) => {
            let mut total = 0u64;
            let mut out = Vec::with_capacity(files.len());
            for file in files {
                let meta = std::fs::metadata(&file).map_err(|e| {
                    crate::i18n::tr_fmt!("无法读取 {}：{e}", "Failed to read {}: {e}"; file.display())
                })?;
                if meta.is_dir() {
                    let name = file
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or(crate::i18n::tr("文件夹", "folder"));
                    return Err(crate::i18n::tr_fmt!("暂不支持自动上传文件夹「{name}」到远程", "Automatic upload of folder \"{name}\" to remote is not supported yet"));
                }
                let size = meta.len();
                total = total.saturating_add(size);
                if total > MAX_UPLOAD {
                    return Err(crate::i18n::tr_fmt!("文件总大小（{}）超过上传上限（{}）", "Total file size ({}) exceeds upload limit ({})"; format_size(total),
                            format_size(MAX_UPLOAD)));
                }
                let raw_name = file
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("file");
                out.push(UploadItem {
                    remote_name: safe_name(raw_name),
                    display_name: raw_name.to_owned(),
                    size,
                    source: UploadSource::File(file),
                });
            }
            if out.is_empty() {
                return Err(crate::i18n::tr("没有可上传的文件", "No files to upload").to_owned());
            }
            Ok((out, total))
        }
    }
}

/// 构造 SSH 上传/取消清理共用的 `ssh` 命令（ControlMaster 参数选择保持一致）。
fn ssh_upload_command(
    session: &SshSession,
    batch_control: Option<&str>,
    remote_cmd: &str,
) -> Command {
    let mut cmd = Command::new("ssh");
    cmd.args(["-o", "BatchMode=yes", "-o", "ConnectTimeout=10", "-T"]);
    if let Some(cp) = &session.control_path {
        cmd.args(["-o", "ControlMaster=auto"]);
        cmd.args(["-o", &format!("ControlPath={cp}")]);
        cmd.args(["-o", "ControlPersist=no"]);
    } else if let Some(cp) = batch_control {
        cmd.args(["-o", "ControlMaster=auto"]);
        cmd.args(["-o", &format!("ControlPath={cp}")]);
        cmd.args(["-o", "ControlPersist=30"]);
    }
    cmd.args(&session.ssh_args);
    cmd.arg(remote_cmd);
    cmd
}

/// 取消上传时先关闭 stdin，让远端脚本按既有字节数校验路径自清理半截文件；
/// 宽限期内未退出才强杀本地 `ssh`（随后仍会尝试一次远端 `rm -f` 兜底）。
fn reap_cancelled_upload(child: &mut std::process::Child, grace: Duration) {
    let deadline = Instant::now() + grace;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => return,
            Ok(None) if Instant::now() >= deadline => {
                let _ = child.kill();
                let _ = child.wait();
                return;
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(10)),
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                return;
            }
        }
    }
}

/// 构造远端清理命令：删除本次上传在 `.../tinc/paste` 下生成的指定文件名。
/// 与上传脚本共用同一条 POSIX `sh` 与 `${XDG_CACHE_HOME:-$HOME/.cache}` 约定，不引入新的远端依赖。
fn remote_upload_cleanup_command(files: &[String]) -> String {
    let mut quoted = String::new();
    for file in files {
        quoted.push(' ');
        quoted.push_str(&crate::paths::shell_quote_single(file));
    }
    format!(
        concat!(
            r#"sh -c 'd="${{XDG_CACHE_HOME:-$HOME/.cache}}/tinc/paste"; "#,
            r#"for f in "$@"; do rm -f -- "$d/$f" 2>/dev/null; done; exit 0' _"#,
            "{}"
        ),
        quoted
    )
}

/// 取消/中断上传后尽力在远端删除本次已写入的半截或已完整的目标文件（失败静默，best-effort）。
fn cleanup_remote_upload_files(session: &SshSession, batch_control: Option<&str>, files: &[String]) {
    if files.is_empty() {
        return;
    }
    let remote_cmd = remote_upload_cleanup_command(files);
    let mut cmd = ssh_upload_command(session, batch_control, &remote_cmd);
    cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    let Ok(mut child) = cmd.spawn() else {
        return;
    };
    let deadline = Instant::now() + CANCEL_REMOTE_CLEANUP_TIMEOUT;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => return,
            Ok(None) if Instant::now() >= deadline => {
                let _ = child.kill();
                let _ = child.wait();
                return;
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(20)),
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                return;
            }
        }
    }
}

/// 取消当前文件上传的统一收尾：宽限等待远端自清理 → 兜底远端删除（含本批已完成文件与当前目标）→ 返回 Cancelled。
fn abort_upload_for_cancel(
    child: &mut std::process::Child,
    session: &SshSession,
    batch_control: Option<&str>,
    uploaded_names: &[String],
    current: &str,
    host: &str,
) -> (String, Option<UploadOutcome>) {
    reap_cancelled_upload(child, CANCEL_CLEANUP_GRACE);
    let mut files = uploaded_names.to_vec();
    files.push(current.to_owned());
    cleanup_remote_upload_files(session, batch_control, &files);
    (host.to_owned(), Some(UploadOutcome::Cancelled))
}
/// 在后台线程按 64 KiB 分块将本地文件或截图 PNG 流式上传到 SSH 远端主机，支持实时进度上报与取消。
/// 返回 `(解析后的主机名, 上传结果)`；当 `DetectFromPs` 探测失败且为图片时，已直接落盘本地并发送
/// `PasteEvent::LocalImageSaved`，此时返回 `None`。
pub(super) fn upload_to_remote(
    target: SshTarget,
    payload: UploadPayload,
    local_png_dir: Option<PathBuf>,
    pane_id: u16,
    ctx: UploadCtx,
) -> (String, Option<UploadOutcome>) {
    if ctx.cancel.load(Ordering::Relaxed) {
        return (target.initial_host(), Some(UploadOutcome::Cancelled));
    }

    let session = match target {
        SshTarget::Session(s) => s,
        SshTarget::DetectFromPs => match detect_ssh_from_ps() {
            Some(s) => s,
            None => match payload {
                UploadPayload::Files(files) => {
                    return ("SSH".to_owned(), Some(UploadOutcome::FallbackLocalFiles(files)));
                }
                UploadPayload::Image(img) => {
                    let result = match img.into_png() {
                        Ok(None) => return ("SSH".to_owned(), Some(UploadOutcome::Cancelled)),
                        Ok(Some(png)) => match local_png_dir.as_deref() {
                            Some(dir) => save_local_png(dir, &png).map_err(|e| e.to_string()),
                            None => Err(crate::i18n::tr(
                                "无法创建私有的粘贴缓存目录",
                                "Could not create a private paste cache directory",
                            )
                            .to_owned()),
                        },
                        Err(err) => Err(err),
                    };
                    let _ = ctx.tx.send(PasteEvent::LocalImageSaved {
                        upload_id: Some(ctx.id),
                        pane: pane_id,
                        result,
                    });
                    (ctx.wake)();
                    return ("SSH".to_owned(), None);
                }
            },
        },
    };
    let host = session.display_host.clone();

    if ctx.cancel.load(Ordering::Relaxed) {
        return (host, Some(UploadOutcome::Cancelled));
    }

    let (items, total_bytes) = match build_upload_items(payload) {
        Ok(v) if v.0.is_empty() => return (host, Some(UploadOutcome::Cancelled)),
        Ok(v) => v,
        Err(e) => return (host, Some(UploadOutcome::Failed(e))),
    };

    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis());
    // 多文件且没有既有 ControlPath 时，为本次批量上传临时复用连接，并在退出本函数时立即关闭。
    #[cfg(unix)]
    let _batch_guard = BatchControlGuard::new(
        if session.control_path.is_none() && items.len() > 1 {
            crate::paths::ssh_control_dir().map(|d| {
                d.join(format!(
                    "b-{}-{}-{}",
                    std::process::id(),
                    ctx.id,
                    stamp % 100_000
                ))
            })
        } else {
            None
        },
    );
    #[cfg(unix)]
    let batch_control = _batch_guard
        .0
        .as_ref()
        .map(|p| p.to_string_lossy().into_owned());
    #[cfg(not(unix))]
    let batch_control: Option<String> = None;

    let file_count = items.len();
    let started = Instant::now();
    let mut last_emit: Option<Instant> = None;
    let mut sent_total: u64 = 0;
    let mut chunk_buf = vec![0u8; UPLOAD_CHUNK_SIZE];
    let mut uploaded = Vec::with_capacity(file_count);
    // 本批已成功写入的远端文件名（取消时连同当前目标一并 best-effort 清理，避免留下无主文件）。
    let mut uploaded_names: Vec<String> = Vec::with_capacity(file_count);

    let emit_progress = |sent: u64,
                         file_name: &str,
                         file_index: usize,
                         force: bool,
                         last_emit: &mut Option<Instant>| {
        if !force && last_emit.is_some_and(|t| t.elapsed() < PROGRESS_INTERVAL) {
            return;
        }
        *last_emit = Some(Instant::now());
        let elapsed = started.elapsed().as_secs_f64();
        let bytes_per_sec = if elapsed >= 0.05 && sent > 0 {
            sent as f64 / elapsed
        } else {
            0.0
        };
        let _ = ctx.tx.send(PasteEvent::RemoteProgress {
            id: ctx.id,
            host: host.clone(),
            sent,
            total: total_bytes,
            bytes_per_sec,
            file_name: file_name.to_owned(),
            file_index,
            file_count,
        });
        (ctx.wake)();
    };

    // 同步实际解析出的主机名与总大小，大文件（≥ 1 MiB）由此立即展示右上角进度条。
    if let Some(first) = items.first() {
        emit_progress(0, &first.display_name, 0, true, &mut last_emit);
    }

    for (idx, item) in items.into_iter().enumerate() {
        if ctx.cancel.load(Ordering::Relaxed) {
            cleanup_remote_upload_files(&session, batch_control.as_deref(), &uploaded_names);
            return (host, Some(UploadOutcome::Cancelled));
        }
        if idx > 0 {
            emit_progress(sent_total, &item.display_name, idx, true, &mut last_emit);
        }

        let remote_file = if idx == 0 {
            format!("{stamp}-{}", item.remote_name)
        } else {
            format!("{stamp}-{idx}-{}", item.remote_name)
        };
        let cleanup = if idx == 0 {
            r#"find "$d" -type f -mtime +7 -exec rm -f {} + 2>/dev/null; "#
        } else {
            ""
        };
        // 远端写入完成后校验字节数，若中断或大小不符自动删除半截文件。
        let remote_cmd = format!(
            concat!(
                r#"sh -c 'd="${{XDG_CACHE_HOME:-$HOME/.cache}}/tinc/paste"; "#,
                r#"mkdir -p "$d" && chmod 700 "$d" || exit 1; "#,
                r#"{cleanup}"#,
                r#"f="$d/$1"; n="$2"; "#,
                r#"cat > "$f" || {{ rm -f "$f"; exit 1; }}; "#,
                r#"got=$(wc -c < "$f" | tr -d " \t\n"); "#,
                r#"if [ "$got" != "$n" ]; then rm -f "$f"; exit 1; fi; "#,
                r#"printf "%s" "$f"' _ {file} {size}"#
            ),
            cleanup = cleanup,
            file = crate::paths::shell_quote_single(&remote_file),
            size = item.size,
        );

        let mut cmd = ssh_upload_command(&session, batch_control.as_deref(), &remote_cmd);
        cmd.stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        let mut child = match cmd.spawn() {
            Ok(c) => c,
            Err(e) => {
                let msg = crate::i18n::tr_fmt!("启动 ssh 上传失败：{e}", "Failed to start ssh upload: {e}");
                return (host, Some(UploadOutcome::Failed(msg)));
            }
        };

        let mut write_err: Option<io::Error> = None;
        if let Some(mut stdin) = child.stdin.take() {
            match item.source {
                UploadSource::File(path) => {
                    let mut file = match std::fs::File::open(&path) {
                        Ok(f) => f,
                        Err(e) => {
                            drop(stdin);
                            reap_cancelled_upload(&mut child, CANCEL_CLEANUP_GRACE);
                            cleanup_remote_upload_files(&session, batch_control.as_deref(), std::slice::from_ref(&remote_file));
                            let msg = crate::i18n::tr_fmt!("读取 {} 失败：{e}", "Failed to read {}: {e}"; path.display());
                            return (host, Some(UploadOutcome::Failed(msg)));
                        }
                    };
                    loop {
                        if ctx.cancel.load(Ordering::Relaxed) {
                            drop(stdin);
                            return abort_upload_for_cancel(&mut child, &session, batch_control.as_deref(), &uploaded_names, &remote_file, &host);
                        }
                        let n = match file.read(&mut chunk_buf) {
                            Ok(0) => break,
                            Ok(n) => n,
                            Err(e) => {
                                drop(stdin);
                                reap_cancelled_upload(&mut child, CANCEL_CLEANUP_GRACE);
                                cleanup_remote_upload_files(&session, batch_control.as_deref(), std::slice::from_ref(&remote_file));
                                let msg = crate::i18n::tr_fmt!("读取 {} 失败：{e}", "Failed to read {}: {e}"; path.display());
                                return (host, Some(UploadOutcome::Failed(msg)));
                            }
                        };
                        if let Err(e) = stdin.write_all(&chunk_buf[..n]) {
                            write_err = Some(e);
                            break;
                        }
                        sent_total = sent_total.saturating_add(n as u64);
                        emit_progress(sent_total, &item.display_name, idx, false, &mut last_emit);
                    }
                }
                UploadSource::Bytes(bytes) => {
                    for chunk in bytes.chunks(UPLOAD_CHUNK_SIZE) {
                        if ctx.cancel.load(Ordering::Relaxed) {
                            drop(stdin);
                            return abort_upload_for_cancel(&mut child, &session, batch_control.as_deref(), &uploaded_names, &remote_file, &host);
                        }
                        if let Err(e) = stdin.write_all(chunk) {
                            write_err = Some(e);
                            break;
                        }
                        sent_total = sent_total.saturating_add(chunk.len() as u64);
                        emit_progress(sent_total, &item.display_name, idx, false, &mut last_emit);
                    }
                }
            }
        }

        if ctx.cancel.load(Ordering::Relaxed) {
            return abort_upload_for_cancel(&mut child, &session, batch_control.as_deref(), &uploaded_names, &remote_file, &host);
        }

        let stdout_handle = child.stdout.take().map(|mut out| {
            std::thread::spawn(move || {
                let mut buf = Vec::new();
                let _ = io::Read::read_to_end(&mut out, &mut buf);
                buf
            })
        });
        let stderr_handle = child.stderr.take().map(|mut err| {
            std::thread::spawn(move || {
                let mut buf = Vec::new();
                let _ = io::Read::read_to_end(&mut err, &mut buf);
                buf
            })
        });
        let status = loop {
            if ctx.cancel.load(Ordering::Relaxed) {
                return abort_upload_for_cancel(&mut child, &session, batch_control.as_deref(), &uploaded_names, &remote_file, &host);
            }
            match child.try_wait() {
                Ok(Some(st)) => break st,
                Ok(None) => std::thread::sleep(Duration::from_millis(25)),
                Err(e) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    let msg = crate::i18n::tr_fmt!("等待 ssh 上传完成失败：{e}", "Failed waiting for ssh upload: {e}");
                    return (host, Some(UploadOutcome::Failed(msg)));
                }
            }
        };
        if ctx.cancel.load(Ordering::Relaxed) {
            return abort_upload_for_cancel(&mut child, &session, batch_control.as_deref(), &uploaded_names, &remote_file, &host);
        }
        let stdout_bytes = stdout_handle
            .and_then(|h| h.join().ok())
            .unwrap_or_default();
        let stderr_bytes = stderr_handle
            .and_then(|h| h.join().ok())
            .unwrap_or_default();
        if !status.success() {
            let stderr = String::from_utf8_lossy(&stderr_bytes).trim().to_owned();
            let reason = if stderr.lines().any(|l| l.trim() == "hostname contains invalid characters") {
                crate::i18n::tr(
                    "当前 OpenSSH 客户端不支持该主机名，请在 ~/.ssh/config 中为其设置 ASCII 别名",
                    "The installed OpenSSH client rejected this host name; define an ASCII Host alias in ~/.ssh/config",
                )
                .to_owned()
            } else if !stderr.is_empty() {
                stderr
                    .lines()
                    .last()
                    .unwrap_or(&stderr)
                    .trim()
                    .to_owned()
            } else if let Some(e) = write_err {
                crate::i18n::tr_fmt!("向远程写入数据失败：{e}", "Failed to write data to remote: {e}")
            } else {
                let code = status.code().unwrap_or(-1);
                crate::i18n::tr_fmt!("ssh 退出码 {code}", "ssh exited with code {code}")
            };
            return (host, Some(UploadOutcome::Failed(reason)));
        }
        if let Some(e) = write_err {
            let msg = crate::i18n::tr_fmt!("向远程写入数据失败：{e}", "Failed to write data to remote: {e}");
            return (host, Some(UploadOutcome::Failed(msg)));
        }
        let remote_path = String::from_utf8_lossy(&stdout_bytes).trim().to_owned();
        if remote_path.is_empty() {
            return (
                host,
                Some(UploadOutcome::Failed(
                    crate::i18n::tr("远程未返回保存路径", "Remote did not return a saved path")
                        .to_owned(),
                )),
            );
        }
        uploaded.push(remote_path);
        uploaded_names.push(remote_file);
    }

    (host, Some(UploadOutcome::Done(uploaded)))
}

pub(crate) fn format_size(bytes: u64) -> String {
    const MIB: f64 = (1 << 20) as f64;
    const KIB: f64 = (1 << 10) as f64;
    if bytes >= (1 << 20) {
        format!("{:.1} MB", bytes as f64 / MIB)
    } else if bytes >= (1 << 10) {
        format!("{:.1} KB", bytes as f64 / KIB)
    } else {
        format!("{bytes} B")
    }
}

/// 读取系统剪贴板里的本地文件列表与原始图片数据（主线程不执行 macOS TIFF→PNG 转码）。

#[cfg(all(test, unix))]
mod upload_cancel_tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("tinc-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn remote_upload_cleanup_command_removes_quoted_names_under_paste_dir() {
        let base = temp_dir("upload-cleanup-test");
        let paste = base.join("tinc").join("paste");
        std::fs::create_dir_all(&paste).unwrap();
        let names = vec![
            "123-abc.txt".to_owned(),
            "name with space.txt".to_owned(),
            "quote's.png".to_owned(),
        ];
        for name in &names {
            std::fs::write(paste.join(name), b"x").unwrap();
        }
        std::fs::write(paste.join("keep.txt"), b"x").unwrap();

        let cmd = remote_upload_cleanup_command(&names);
        let status = Command::new("sh")
            .arg("-c")
            .arg(&cmd)
            .env("XDG_CACHE_HOME", &base)
            .status()
            .expect("run cleanup script");
        assert!(status.success());
        for name in &names {
            assert!(
                !paste.join(name).exists(),
                "{name} should be removed by cleanup command"
            );
        }
        assert!(paste.join("keep.txt").exists(), "unrelated file must remain");
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn reap_cancelled_upload_waits_for_grace_then_kills_stuck_child() {
        let mut quick = Command::new("sh")
            .args(["-c", "exit 0"])
            .stdin(Stdio::null())
            .spawn()
            .unwrap();
        let started = Instant::now();
        reap_cancelled_upload(&mut quick, Duration::from_secs(2));
        assert!(
            started.elapsed() < Duration::from_secs(1),
            "exited child should be reaped immediately"
        );
        assert!(quick.try_wait().unwrap().is_some());

        let mut stuck = Command::new("sh")
            .args(["-c", "exec sleep 5"])
            .stdin(Stdio::null())
            .spawn()
            .unwrap();
        let started = Instant::now();
        reap_cancelled_upload(&mut stuck, Duration::from_millis(150));
        let elapsed = started.elapsed();
        assert!(
            elapsed >= Duration::from_millis(100),
            "should wait grace before killing: {elapsed:?}"
        );
        assert!(
            elapsed < Duration::from_secs(3),
            "should not wait for full sleep: {elapsed:?}"
        );
        assert!(
            stuck.try_wait().unwrap().is_some(),
            "stuck child must be killed and reaped"
        );
    }
}
