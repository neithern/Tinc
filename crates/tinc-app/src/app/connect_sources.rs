//! 轻量动态连接源（Docker 运行中容器与 `herdr-core` `hc` 运行中终端 / 远程机器）。
//!
//! 设计原则：
//! - 零冷启动开销：仅在打开顶栏「连接到…」或命令面板 `~` 时按需后台探测；
//! - 零架构侵入：不写 `config.json` / `state.json`，无独立后端状态机，选中后直接走
//!   `TincApp::new_tab_with_shell` 在普通终端标签中执行 `docker exec -it` / `hc attach` / `hc start`；
//! - 严格超时保护（1.5s）：Docker 未启动或未安装 `docker` / `hc` 时静默跳过，绝不阻塞主线程。

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use winc_config::Json;

/// 动态连接源缓存有效期（15 秒：容器与 `hc` 会话变化比 `~/.ssh/config` 更频繁）。
const CONNECT_SOURCES_TTL: Duration = Duration::from_secs(15);
/// 外部 CLI 列表探测单次超时上限（1.5 秒）。
const PROBE_TIMEOUT: Duration = Duration::from_millis(1500);
/// Docker Engine HTTP 响应读取上限（2 MiB）。
const MAX_DOCKER_HTTP_BYTES: u64 = 2 * 1024 * 1024;
/// 列表展示上限，避免极端环境下菜单或面板过长。
const MAX_ITEMS: usize = 32;

/// 运行中的本地 Docker 容器摘要。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DockerContainer {
    pub(crate) name: String,
    pub(crate) image: String,
}

/// 运行中的 `herdr-core`（`hc`）终端摘要。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct HcLiveItem {
    pub(crate) address: String,
    pub(crate) cwd: String,
}

/// 已配置的 `herdr-core`（`hc`）远程机器摘要。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct HcMachine {
    pub(crate) name: String,
    pub(crate) target: String,
}

/// 进程内缓存的动态连接源快照。
#[derive(Debug, Clone, Default)]
pub(crate) struct ConnectSourcesSnapshot {
    pub(crate) docker_bin: Option<PathBuf>,
    pub(crate) docker_containers: Vec<DockerContainer>,
    pub(crate) hc_bin: Option<PathBuf>,
    pub(crate) hc_live: Vec<HcLiveItem>,
    pub(crate) hc_machines: Vec<HcMachine>,
}

struct CacheState {
    snapshot: ConnectSourcesSnapshot,
    refreshed_at: Option<Instant>,
}

fn cache() -> &'static Mutex<CacheState> {
    static CACHE: OnceLock<Mutex<CacheState>> = OnceLock::new();
    CACHE.get_or_init(|| {
        Mutex::new(CacheState {
            snapshot: ConnectSourcesSnapshot::default(),
            refreshed_at: None,
        })
    })
}

/// 当前缓存是否已在 TTL 内完成过探测。
pub(crate) fn is_cached_fresh() -> bool {
    let guard = cache().lock().unwrap_or_else(|e| e.into_inner());
    guard
        .refreshed_at
        .is_some_and(|at| at.elapsed() < CONNECT_SOURCES_TTL)
}

/// 读取当前进程内缓存快照（纯内存、零 I/O）。
pub(crate) fn cached_snapshot() -> ConnectSourcesSnapshot {
    cache()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .snapshot
        .clone()
}

/// 在后台线程阻塞探测一次 Docker 运行中容器与 `hc` 会话/机器，并更新进程内缓存。
pub(crate) fn refresh_blocking() -> ConnectSourcesSnapshot {
    let docker_bin = find_cli_binary("docker");
    let docker_containers = docker_bin
        .as_deref()
        .and_then(probe_docker_containers)
        .unwrap_or_default();

    let hc_bin = find_cli_binary("hc").or_else(|| find_cli_binary("herdr-core"));
    let (hc_live, hc_machines) = match hc_bin.as_deref() {
        Some(bin) => (
            probe_hc_live(bin).unwrap_or_default(),
            probe_hc_machines(bin).unwrap_or_default(),
        ),
        None => (Vec::new(), Vec::new()),
    };

    let snapshot = ConnectSourcesSnapshot {
        docker_bin,
        docker_containers,
        hc_bin,
        hc_live,
        hc_machines,
    };
    let mut guard = cache().lock().unwrap_or_else(|e| e.into_inner());
    guard.snapshot = snapshot.clone();
    guard.refreshed_at = Some(Instant::now());
    snapshot
}

fn resolve_prog(bin: Option<&Path>, fallback: &str) -> String {
    bin.map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|| fallback.to_owned())
}

/// 构造进入指定 Docker 容器交互式 Shell 的 `(program, args)`。
pub(crate) fn docker_exec_command(
    docker_bin: Option<&Path>,
    container_name: &str,
) -> (String, Vec<String>) {
    (
        resolve_prog(docker_bin, "docker"),
        vec![
            "exec".to_owned(),
            "-it".to_owned(),
            container_name.to_owned(),
            "sh".to_owned(),
            "-c".to_owned(),
            "s=$(command -v zsh || command -v bash || echo sh); exec \"$s\" -l".to_owned(),
        ],
    )
}

/// 在普通终端标签中新建 `hc` 后台终端并立即 `exec hc attach` 接入交互式 Shell 的 POSIX 脚本。
/// `$1` 为 `hc` 路径，后续参数透传给 `hc run`（如 `--on <machine>`）。
const HC_RUN_AND_ATTACH_SH: &str = concat!(
    "bin=\"$1\"; shift; ",
    "out=$(\"$bin\" run --bg --no-parent --rm --json \"$@\") || { printf '%s\\n' \"$out\" >&2; exit 1; }; ",
    "addr=$(printf '%s\\n' \"$out\" | sed -n 's/.*\"address\"[[:space:]]*:[[:space:]]*\"\\([^\"]*\\)\".*/\\1/p'); ",
    "[ -n \"$addr\" ] || { printf '%s\\n' \"$out\" >&2; exit 1; }; ",
    "exec \"$bin\" attach \"$addr\"",
);

fn hc_run_and_attach_command(
    hc_bin: Option<&Path>,
    machine: Option<&str>,
) -> (String, Vec<String>) {
    let mut args = vec![
        "-c".to_owned(),
        HC_RUN_AND_ATTACH_SH.to_owned(),
        "_".to_owned(),
        resolve_prog(hc_bin, "hc"),
    ];
    if let Some(m) = machine {
        args.push("--on".to_owned());
        args.push(m.to_owned());
    }
    ("/bin/sh".to_owned(), args)
}

/// 构造新建本地 `hc` 终端并立即附加的 `(program, args)`。
pub(crate) fn hc_new_command(hc_bin: Option<&Path>) -> (String, Vec<String>) {
    hc_run_and_attach_command(hc_bin, None)
}

/// 构造附加到指定 `hc` 运行中终端地址的 `(program, args)`。
pub(crate) fn hc_attach_command(hc_bin: Option<&Path>, address: &str) -> (String, Vec<String>) {
    (
        resolve_prog(hc_bin, "hc"),
        vec![
            "attach".to_owned(),
            "--history".to_owned(),
            "1000".to_owned(),
            address.to_owned(),
        ],
    )
}

/// 构造在指定 `hc` 远程机器上新建终端并附加的 `(program, args)`。
pub(crate) fn hc_machine_command(hc_bin: Option<&Path>, machine: &str) -> (String, Vec<String>) {
    hc_run_and_attach_command(hc_bin, Some(machine))
}

fn find_cli_binary(name: &str) -> Option<PathBuf> {
    let mut dirs: Vec<PathBuf> = Vec::new();
    if let Some(path_os) = std::env::var_os("PATH") {
        dirs.extend(std::env::split_paths(&path_os));
    }
    for extra in ["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin"] {
        let p = PathBuf::from(extra);
        if !dirs.contains(&p) {
            dirs.push(p);
        }
    }
    if let Some(home) = crate::paths::cached_home() {
        let home_path = Path::new(home);
        for rel in [
            ".local/bin",
            ".cargo/bin",
            ".docker/bin",
            ".orbstack/bin",
            ".rd/bin",
        ] {
            let p = home_path.join(rel);
            if !dirs.contains(&p) {
                dirs.push(p);
            }
        }
    }
    crate::paths::find_in_dirs(name, dirs.iter().map(PathBuf::as_path))
}

fn run_cmd_capture(bin: &Path, args: &[&str], timeout: Duration) -> Option<String> {
    let mut child = Command::new(bin)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let mut stdout = child.stdout.take()?;
    let reader = std::thread::Builder::new()
        .name("tinc-connect-read".to_owned())
        .spawn(move || {
            use std::io::Read as _;
            let mut buf = Vec::new();
            let _ = stdout.read_to_end(&mut buf);
            buf
        })
        .ok()?;

    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break Some(st),
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    break None;
                }
                std::thread::sleep(Duration::from_millis(15));
            }
            Err(_) => break None,
        }
    };
    let bytes = reader.join().ok()?;
    if status.is_some_and(|s| s.success()) {
        Some(String::from_utf8_lossy(&bytes).into_owned())
    } else {
        None
    }
}

fn probe_docker_containers(bin: &Path) -> Option<Vec<DockerContainer>> {
    #[cfg(unix)]
    if let Some(items) = probe_docker_containers_socket() {
        return Some(items);
    }
    let out = run_cmd_capture(
        bin,
        &["ps", "--format", "{{.Names}}\t{{.Image}}"],
        PROBE_TIMEOUT,
    )?;
    Some(parse_docker_ps_output(&out))
}

/// 枚举本机 Docker Engine Unix Socket 候选路径（若设置了非 `unix://` 的 `DOCKER_HOST` 则返回空，交由 `docker ps` 回退）。
#[cfg(unix)]
fn docker_socket_candidates() -> Vec<PathBuf> {
    if let Ok(host) = std::env::var("DOCKER_HOST") {
        let trimmed = host.trim();
        if !trimmed.is_empty() {
            return trimmed
                .strip_prefix("unix://")
                .filter(|p| !p.is_empty())
                .map(|p| vec![PathBuf::from(p)])
                .unwrap_or_default();
        }
    }
    let mut out = Vec::with_capacity(4);
    if let Some(home) = crate::paths::cached_home() {
        let h = Path::new(home);
        out.push(h.join(".orbstack/run/docker.sock"));
        out.push(h.join(".docker/run/docker.sock"));
        out.push(h.join(".rd/docker.sock"));
    }
    out.push(PathBuf::from("/var/run/docker.sock"));
    out
}

/// 通过本机 Docker Engine Unix Socket 直接请求 `GET /containers/json`（毫秒级、零子进程）；
/// 若本机无可用已知 Socket（如自定义 `docker context`），返回 `None` 交由 `docker ps` 兜底。
#[cfg(unix)]
fn probe_docker_containers_socket() -> Option<Vec<DockerContainer>> {
    use std::io::{Read as _, Write as _};
    use std::os::unix::net::UnixStream;

    for sock in docker_socket_candidates() {
        if !sock.exists() {
            continue;
        }
        let Ok(mut stream) = UnixStream::connect(&sock) else {
            continue;
        };
        let _ = stream.set_read_timeout(Some(PROBE_TIMEOUT));
        let _ = stream.set_write_timeout(Some(PROBE_TIMEOUT));
        if stream
            .write_all(b"GET /containers/json HTTP/1.0\r\nHost: localhost\r\nConnection: close\r\n\r\n")
            .is_err()
        {
            continue;
        }
        let mut buf = Vec::new();
        if stream
            .take(MAX_DOCKER_HTTP_BYTES)
            .read_to_end(&mut buf)
            .is_err()
        {
            continue;
        }
        let text = String::from_utf8_lossy(&buf);
        if let Some(body) = extract_http_ok_body(&text)
            && let Some(items) = parse_docker_api_containers_json(body)
        {
            return Some(items);
        }
    }
    None
}

/// 校验 HTTP/1.x 200 响应头并返回正文切片。
pub(crate) fn extract_http_ok_body(raw: &str) -> Option<&str> {
    let (head, body) = raw.split_once("\r\n\r\n")?;
    let status_line = head.lines().next()?;
    let mut parts = status_line.split_whitespace();
    let proto = parts.next()?;
    let code = parts.next()?;
    if proto.starts_with("HTTP/1.") && code == "200" {
        Some(body)
    } else {
        None
    }
}

/// 解析 Docker Engine API `GET /containers/json` 返回的 JSON 数组。
pub(crate) fn parse_docker_api_containers_json(text: &str) -> Option<Vec<DockerContainer>> {
    let json = Json::parse(text)?;
    let arr = json.as_array()?;
    let mut out = Vec::new();
    for item in arr {
        let Some(obj) = item.as_object() else {
            continue;
        };
        let name = obj
            .get("Names")
            .and_then(Json::as_array)
            .and_then(|names| names.first())
            .and_then(Json::as_str)
            .map(|s| s.trim().trim_start_matches('/'))
            .unwrap_or("");
        if name.is_empty() {
            continue;
        }
        let image = obj
            .get("Image")
            .and_then(Json::as_str)
            .map(str::trim)
            .unwrap_or("")
            .to_owned();
        out.push(DockerContainer {
            name: name.to_owned(),
            image,
        });
        if out.len() >= MAX_ITEMS {
            break;
        }
    }
    Some(out)
}

fn probe_hc_live(bin: &Path) -> Option<Vec<HcLiveItem>> {
    let out = run_cmd_capture(bin, &["ls", "--json"], PROBE_TIMEOUT)?;
    Some(parse_hc_ls_json(&out))
}

fn probe_hc_machines(bin: &Path) -> Option<Vec<HcMachine>> {
    let out = run_cmd_capture(bin, &["machine", "ls", "--json"], PROBE_TIMEOUT)?;
    Some(parse_hc_machines_json(&out))
}

pub(crate) fn parse_docker_ps_output(text: &str) -> Vec<DockerContainer> {
    let mut out = Vec::new();
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let mut parts = trimmed.splitn(2, '\t');
        let name = parts.next().unwrap_or("").trim();
        let image = parts.next().unwrap_or("").trim();
        if name.is_empty() {
            continue;
        }
        out.push(DockerContainer {
            name: name.to_owned(),
            image: image.to_owned(),
        });
        if out.len() >= MAX_ITEMS {
            break;
        }
    }
    out
}

fn json_array_or_field<'a>(json: &'a Json, field: &str) -> Option<&'a [Json]> {
    json.as_array().or_else(|| {
        json.as_object()
            .and_then(|o| o.get(field))
            .and_then(Json::as_array)
    })
}

pub(crate) fn parse_hc_ls_json(text: &str) -> Vec<HcLiveItem> {
    let Some(json) = Json::parse(text) else {
        return Vec::new();
    };
    let Some(arr) = json_array_or_field(&json, "terminals") else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for item in arr {
        let Some(obj) = item.as_object() else {
            continue;
        };
        if let Some(state) = obj.get("state").and_then(Json::as_str)
            && state != "live"
        {
            continue;
        }
        let address = obj
            .get("address")
            .or_else(|| obj.get("id"))
            .and_then(Json::as_str)
            .map(str::trim)
            .unwrap_or("");
        if address.is_empty() {
            continue;
        }
        let cwd = obj
            .get("foreground")
            .and_then(Json::as_object)
            .and_then(|fg| fg.get("cwd"))
            .and_then(Json::as_str)
            .or_else(|| obj.get("cwd").and_then(Json::as_str))
            .map(str::trim)
            .unwrap_or("")
            .to_owned();
        out.push(HcLiveItem {
            address: address.to_owned(),
            cwd,
        });
        if out.len() >= MAX_ITEMS {
            break;
        }
    }
    out
}

pub(crate) fn parse_hc_machines_json(text: &str) -> Vec<HcMachine> {
    let Some(json) = Json::parse(text) else {
        return Vec::new();
    };
    let Some(arr) = json_array_or_field(&json, "machines") else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for item in arr {
        let Some(obj) = item.as_object() else {
            continue;
        };
        let name = obj
            .get("name")
            .or_else(|| obj.get("id"))
            .and_then(Json::as_str)
            .map(str::trim)
            .unwrap_or("");
        if name.is_empty() {
            continue;
        }
        let target = obj
            .get("target")
            .or_else(|| obj.get("ssh_target"))
            .or_else(|| obj.get("ssh"))
            .or_else(|| obj.get("host"))
            .and_then(Json::as_str)
            .map(str::trim)
            .unwrap_or("")
            .to_owned();
        out.push(HcMachine {
            name: name.to_owned(),
            target,
        });
        if out.len() >= MAX_ITEMS {
            break;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_docker_ps_output_extracts_containers_and_skips_blank_lines() {
        let raw = "dev-api\tgolang:1.24\n\npostgres-local\tpostgres:16-alpine\n";
        let items = parse_docker_ps_output(raw);
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].name, "dev-api");
        assert_eq!(items[0].image, "golang:1.24");
        assert_eq!(items[1].name, "postgres-local");
    }

    #[test]
    fn parse_hc_ls_and_machines_json_handle_valid_wrapped_and_invalid_input() {
        let live = parse_hc_ls_json(
            r#"{"terminals":[{"address":"local/1","state":"live","foreground":{"cwd":"/tmp/app"}},{"address":"local/dead","state":"exited","cwd":"/old"},{"id":"prod/2","cwd":"/srv"}]}"#,
        );
        assert_eq!(live.len(), 2);
        assert_eq!(live[0].address, "local/1");
        assert_eq!(live[0].cwd, "/tmp/app");
        assert_eq!(live[1].address, "prod/2");
        assert_eq!(live[1].cwd, "/srv");

        let machines = parse_hc_machines_json(
            r#"{"machines":[{"name":"gpu-1","ssh_target":"ubuntu@10.0.0.8"},{"id":"dev","host":"dev.internal"}]}"#,
        );
        assert_eq!(machines.len(), 2);
        assert_eq!(machines[0].name, "gpu-1");
        assert_eq!(machines[0].target, "ubuntu@10.0.0.8");
        assert_eq!(machines[1].name, "dev");
        assert_eq!(machines[1].target, "dev.internal");

        assert!(parse_hc_ls_json("not json").is_empty());
        assert!(parse_hc_machines_json("{}").is_empty());
    }

    #[test]
    fn parse_docker_api_http_and_json_extract_running_containers() {
        let http = "HTTP/1.0 200 OK\r\nContent-Type: application/json\r\n\r\n\
            [{\"Names\":[\"/dev-api\",\"/alias\"],\"Image\":\"golang:1.24\"},\
             {\"Names\":[\"postgres-local\"],\"Image\":\"postgres:16-alpine\"}]";
        let body = extract_http_ok_body(http).expect("valid HTTP 200 body");
        let items = parse_docker_api_containers_json(body).expect("valid JSON array");
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].name, "dev-api");
        assert_eq!(items[0].image, "golang:1.24");
        assert_eq!(items[1].name, "postgres-local");
        assert_eq!(items[1].image, "postgres:16-alpine");

        assert!(extract_http_ok_body("HTTP/1.0 500 Internal Server Error\r\n\r\n{}").is_none());
        assert!(parse_docker_api_containers_json("not json").is_none());
    }

    #[test]
    fn command_builders_produce_expected_argv() {
        let (prog, args) = docker_exec_command(Some(Path::new("/usr/local/bin/docker")), "dev-api");
        assert_eq!(prog, "/usr/local/bin/docker");
        assert_eq!(&args[..4], &["exec", "-it", "dev-api", "sh"]);

        let (new_prog, new_args) = hc_new_command(None);
        assert_eq!(new_prog, "/bin/sh");
        assert_eq!(new_args[0], "-c");
        assert_eq!(new_args[2], "_");
        assert_eq!(new_args[3], "hc");
        assert_eq!(new_args.len(), 4);

        let (hc_prog, hc_args) = hc_attach_command(None, "prod/3");
        assert_eq!(hc_prog, "hc");
        assert_eq!(hc_args, vec!["attach", "--history", "1000", "prod/3"]);

        let (mach_prog, mach_args) = hc_machine_command(None, "gpu-1");
        assert_eq!(mach_prog, "/bin/sh");
        assert_eq!(&mach_args[3..], &["hc", "--on", "gpu-1"]);
    }
}
