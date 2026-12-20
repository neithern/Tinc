//! `~/.ssh/config` 主机别名解析与 `ssh://` URL 拆解。

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

const SSH_HOSTS_CACHE_TTL: Duration = Duration::from_secs(30);

struct SshHostsCache {
    hosts: Vec<String>,
    updated_at: Instant,
}

static SSH_HOSTS_CACHE: OnceLock<Mutex<Option<SshHostsCache>>> = OnceLock::new();
static SSH_HOSTS_REFRESHING: AtomicBool = AtomicBool::new(false);

fn ssh_hosts_cache() -> &'static Mutex<Option<SshHostsCache>> {
    SSH_HOSTS_CACHE.get_or_init(|| Mutex::new(None))
}

/// 查询进程级 SSH 主机缓存是否已至少填充过一次。
pub(crate) fn is_ssh_hosts_cached() -> bool {
    ssh_hosts_cache()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .is_some()
}

/// 在后台线程同步扫描 `~/.ssh/config` 并写入进程级缓存（供按需「连接到…」探测复用）。
pub(crate) fn refresh_ssh_hosts_blocking() {
    let hosts = local_ssh_hosts();
    *ssh_hosts_cache().lock().unwrap_or_else(|e| e.into_inner()) = Some(SshHostsCache {
        hosts,
        updated_at: Instant::now(),
    });
}

/// 进程级带 TTL 缓存的 SSH 主机列表：缓存命中直接返回，过期或冷启动时后台异步刷新，避免阻塞 UI。
pub(super) fn local_ssh_hosts_cached() -> Vec<String> {
    let guard = ssh_hosts_cache().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(cached) = guard.as_ref() {
        let hosts = cached.hosts.clone();
        let stale = cached.updated_at.elapsed() >= SSH_HOSTS_CACHE_TTL;
        drop(guard);
        if stale {
            spawn_refresh_ssh_hosts();
        }
        return hosts;
    }
    drop(guard);
    spawn_refresh_ssh_hosts();
    Vec::new()
}

/// 在后台线程扫描 `~/.ssh/config` 并更新缓存（带并发去重）。
pub(crate) fn spawn_refresh_ssh_hosts() {
    if SSH_HOSTS_REFRESHING
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return;
    }
    let spawned = std::thread::Builder::new()
        .name("tinc-ssh-hosts".to_owned())
        .spawn(|| {
            refresh_ssh_hosts_blocking();
            SSH_HOSTS_REFRESHING.store(false, Ordering::Release);
        });
    if spawned.is_err() {
        SSH_HOSTS_REFRESHING.store(false, Ordering::Release);
    }
}

/// 读取本机 `~/.ssh/config` 及其 `Include` 引入文件中列出的 SSH 主机别名（跳过通配符，按出现顺序去重）。
pub(super) fn local_ssh_hosts() -> Vec<String> {
    let mut hosts = Vec::new();
    if let Some(path) = ssh_config_path() {
        ssh_hosts_in(&path, 0, &mut hosts);
    }
    hosts
}

fn ssh_config_path() -> Option<PathBuf> {
    #[cfg(windows)]
    let home = std::env::var_os("USERPROFILE").map(PathBuf::from)?;
    #[cfg(not(windows))]
    let home = crate::paths::cached_home().map(PathBuf::from)?;
    Some(home.join(".ssh").join("config"))
}

const SSH_INCLUDE_DEPTH: usize = 16;

fn ssh_hosts_in(path: &Path, depth: usize, hosts: &mut Vec<String>) {
    let Ok(text) = std::fs::read_to_string(path) else {
        return;
    };
    for host in ssh_config_hosts(&text) {
        if !hosts.contains(&host) {
            hosts.push(host);
        }
    }
    if depth == SSH_INCLUDE_DEPTH {
        return;
    }
    let base = ssh_config_path().and_then(|config| config.parent().map(Path::to_path_buf));
    let home = base.as_deref().and_then(Path::parent);
    for included in ssh_arguments(&text, "include") {
        let pattern = match (included.strip_prefix("~/"), home, &base) {
            (Some(rest), Some(home), _) => home.join(rest),
            (None, _, Some(base)) => base.join(&included),
            _ => PathBuf::from(&included),
        };
        for file in ssh_matching_files(&pattern) {
            ssh_hosts_in(&file, depth + 1, hosts);
        }
    }
}

fn ssh_matching_files(pattern: &Path) -> Vec<PathBuf> {
    let name = pattern.file_name().and_then(|name| name.to_str());
    let (Some(name), Some(dir)) = (name, pattern.parent()) else {
        return Vec::new();
    };
    if !name.contains(['*', '?']) {
        return vec![pattern.to_path_buf()];
    }
    let entries = std::fs::read_dir(dir).into_iter().flatten().flatten();
    let mut files: Vec<PathBuf> = entries
        .filter(|entry| {
            entry
                .file_name()
                .to_str()
                .is_some_and(|found| ssh_wild(name, found))
        })
        .map(|entry| entry.path())
        .collect();
    files.sort();
    files
}

fn ssh_wild(pattern: &str, name: &str) -> bool {
    let (pattern, name): (Vec<char>, Vec<char>) = (pattern.chars().collect(), name.chars().collect());
    let mut reach = vec![false; name.len() + 1];
    reach[0] = true;
    for symbol in pattern {
        let mut next = vec![false; name.len() + 1];
        next[0] = reach[0] && symbol == '*';
        for i in 1..=name.len() {
            next[i] = match symbol {
                '*' => reach[i] || next[i - 1],
                '?' => reach[i - 1],
                other => reach[i - 1] && other == name[i - 1],
            };
        }
        reach = next;
    }
    reach[name.len()]
}

fn ssh_arguments(text: &str, keyword: &str) -> Vec<String> {
    let mut found = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let split = line.find(|c: char| c.is_whitespace() || c == '=');
        let (word, rest) = line.split_at(split.unwrap_or(line.len()));
        if !word.eq_ignore_ascii_case(keyword) {
            continue;
        }
        let rest = rest.trim_start().strip_prefix('=').unwrap_or(rest);
        let mut quoted = false;
        let words = rest.split(|c: char| {
            quoted ^= c == '"';
            !quoted && c.is_whitespace()
        });
        found.extend(
            words
                .map(|word| word.trim_matches('"'))
                .filter(|word| !word.is_empty())
                .map(str::to_owned),
        );
    }
    found
}

fn ssh_config_hosts(text: &str) -> Vec<String> {
    let mut hosts = Vec::new();
    for name in ssh_arguments(text, "host") {
        if !name.contains(['*', '?', '!'])
            && !name.chars().any(|c| c.is_whitespace() || c.is_control())
            && !hosts.contains(&name)
        {
            hosts.push(name);
        }
    }
    hosts
}

/// 将 `ssh://` 链接解析为 `ssh` 命令行参数（支持用户名、IPv4/IPv6 主机与端口）。
pub(super) struct SshUrlSpec {
    pub(super) target: String,
    pub(super) host_name: String,
    pub(super) cwd: String,
    pub(super) ssh_args: Vec<String>,
}

pub(super) fn parse_ssh_url_spec(url: &str) -> Option<SshUrlSpec> {
    let prefix = url.get(..6)?;
    if !prefix.eq_ignore_ascii_case("ssh://") {
        return None;
    }
    let rest = &url[6..];
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("").trim();
    if authority.is_empty() || authority.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return None;
    }
    let after_auth = &rest[authority.len()..];
    let raw_path = after_auth
        .split(['?', '#'])
        .next()
        .unwrap_or("")
        .trim();
    let cwd = if raw_path.len() > 1
        && raw_path.starts_with('/')
        && !raw_path.chars().any(char::is_control)
    {
        raw_path.trim_end_matches('/').to_owned()
    } else {
        String::new()
    };

    let (user, host_port) = match authority.rsplit_once('@') {
        Some((userinfo, hp)) => {
            let user = userinfo.split(':').next().unwrap_or("");
            if user.is_empty()
                || user.starts_with('-')
                || user
                    .chars()
                    .any(|c| c.is_whitespace() || c.is_control() || matches!(c, '/' | '\\' | '='))
            {
                return None;
            }
            (Some(user), hp)
        }
        None => (None, authority),
    };
    let (host, port) = if let Some(inner) = host_port.strip_prefix('[') {
        let (addr, tail) = inner.split_once(']')?;
        let port = if let Some(p) = tail.strip_prefix(':') {
            Some(p.parse::<u16>().ok().filter(|&n| n > 0)?)
        } else if tail.is_empty() {
            None
        } else {
            return None;
        };
        (addr, port)
    } else if let Some((h, p)) = host_port.rsplit_once(':') {
        let port = p.parse::<u16>().ok().filter(|&n| n > 0)?;
        (h, Some(port))
    } else {
        (host_port, None)
    };
    if host.is_empty()
        || host.starts_with('-')
        || host
            .chars()
            .any(|c| c.is_whitespace() || c.is_control() || matches!(c, '/' | '\\' | '='))
    {
        return None;
    }

    let mut ssh_args = Vec::new();
    if let Some(port) = port {
        ssh_args.push("-p".to_owned());
        ssh_args.push(port.to_string());
    }
    ssh_args.push("--".to_owned());
    match user {
        Some(user) => ssh_args.push(format!("{user}@{host}")),
        None => ssh_args.push(host.to_owned()),
    }

    let target = match (user, port) {
        (Some(u), Some(p)) => format!("{u}@{host}:{p}"),
        (Some(u), None) => format!("{u}@{host}"),
        (None, Some(p)) => format!("{host}:{p}"),
        (None, None) => host.to_owned(),
    };

    Some(SshUrlSpec {
        target,
        host_name: host.to_owned(),
        cwd,
        ssh_args,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ssh_config_hosts_skips_wildcards_and_deduplicates() {
        let cfg = "\
Host prod staging *.internal !bad
    User deploy
Host prod
    Port 2222
Host dev-box
";
        assert_eq!(ssh_config_hosts(cfg), vec!["prod", "staging", "dev-box"]);
    }

    #[test]
    fn parse_ssh_url_spec_handles_user_port_and_ipv6() {
        let s = parse_ssh_url_spec("ssh://admin@10.0.0.8:2222/home").unwrap();
        assert_eq!(s.host_name, "10.0.0.8");
        assert_eq!(s.ssh_args, vec!["-p", "2222", "--", "admin@10.0.0.8"]);

        let v6 = parse_ssh_url_spec("ssh://[::1]:2200").unwrap();
        assert_eq!(v6.host_name, "::1");
        assert_eq!(v6.ssh_args, vec!["-p", "2200", "--", "::1"]);
    }
}
