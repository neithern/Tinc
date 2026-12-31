//! 终端「转到最近使用的目录」：按会话环境（本机 / 各远端主机）记录并隔离最近访问过的目录，
//! 并提供 UTF-8 安全的路径规范化、展示拆分与 POSIX `cd` 命令转义。

use std::collections::HashMap;

use super::TermTab;
use crate::app::{TincApp, ipc_ops, state};

/// 每个会话环境最多保留的最近目录数量。
pub(crate) const MAX_RECENT_DIRS: usize = 64;

/// 终端目录历史的隔离范围：本机与各个远端/容器环境互不串扰。
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) enum DirScope {
    Local,
    Remote(String),
}

/// 规范化终端报告的目录字符串（UTF-8 安全）；空值或含控制字符时返回 `None`。
pub(crate) fn normalize_dir(raw: &str) -> Option<String> {
    if raw.is_empty() || raw.contains(['\r', '\n', '\0']) {
        return None;
    }
    let trimmed = raw.trim_end_matches('/');
    if trimmed.is_empty() {
        return raw.starts_with('/').then(|| "/".to_owned());
    }
    Some(trimmed.to_owned())
}

/// 将目录路径拆分为 `(末级目录名, 父路径展示)`；UTF-8 安全（正确处理 `"/é"`、中文路径与根目录）。
pub(crate) fn dir_label(path: &str, remote: bool) -> (String, String) {
    let display = if remote {
        path.to_owned()
    } else {
        crate::paths::shorten_home(path)
    };
    let trimmed = display.trim_end_matches('/');
    if trimmed.is_empty() {
        return ("/".to_owned(), String::new());
    }
    match trimmed.rsplit_once('/') {
        Some(("", leaf)) => (leaf.to_owned(), "/".to_owned()),
        Some((parent, leaf)) => (leaf.to_owned(), parent.to_owned()),
        None => (trimmed.to_owned(), String::new()),
    }
}

/// 生成可在空闲 POSIX Shell 中安全执行的 `cd` 命令字节序列。
pub(crate) fn cd_command_bytes(dir: &str) -> Vec<u8> {
    format!("cd {}\r", crate::paths::shell_quote_single(dir)).into_bytes()
}

/// 计算指定窗格所属的目录历史隔离范围（按 SSH 主机名或容器/环境名隔离）。
pub(crate) fn pane_dir_scope(
    tab: &TermTab,
    ssh_display_host: Option<&str>,
) -> DirScope {
    if let Some(host) = ssh_display_host.map(str::trim).filter(|s| !s.is_empty()) {
        return DirScope::Remote(format!("ssh:{host}"));
    }
    if let Some(target) = tab.remote_target.as_ref() {
        let host = target.as_str().trim();
        if !host.is_empty() {
            return DirScope::Remote(format!("remote:{host}"));
        }
    }
    if let Some(env) = ipc_ops::remote_or_container_env_name(&tab.process) {
        return DirScope::Remote(format!("env:{env}"));
    }
    DirScope::Local
}

/// 将归一化目录记入指定环境的内存 MRU 列表。
pub(crate) fn record_remote_dir(
    store: &mut HashMap<String, Vec<String>>,
    scope_key: &str,
    dir: &str,
) -> bool {
    let list = store.entry(scope_key.to_owned()).or_default();
    state::remember_recent_in(list, dir, MAX_RECENT_DIRS)
}

impl TincApp {
    /// 返回指定窗格当前的目录历史隔离范围。
    pub(crate) fn dir_scope_for_pane(&self, tab: &TermTab) -> DirScope {
        let ssh_host = self
            .transport_state
            .paste_state
            .pane_ssh
            .get(&tab.id)
            .map(|s| s.display_host.as_str());
        pane_dir_scope(tab, ssh_host)
    }

    /// 仅记录本机窗格的恢复工作目录；远端窗格恢复时承载的是本地启动目录，等待 OSC 7 上报远端目录。
    pub(in crate::app) fn record_restored_pane_recent_dir(&mut self, pane_id: u16, raw_cwd: &[u8]) {
        if self
            .pane_by_id(pane_id)
            .is_some_and(|tab| matches!(self.dir_scope_for_pane(tab), DirScope::Local))
        {
            self.record_pane_recent_dir(pane_id, raw_cwd);
        }
    }

    /// 将窗格新报告或恢复的工作目录记入对应会话环境的最近目录历史。
    pub(in crate::app) fn record_pane_recent_dir(&mut self, pane_id: u16, raw_cwd: &[u8]) {
        if raw_cwd.is_empty() {
            return;
        }
        let lossy = String::from_utf8_lossy(raw_cwd);
        let Some(dir) = normalize_dir(&lossy) else {
            return;
        };
        let Some(scope) = self
            .pane_by_id(pane_id)
            .map(|tab| self.dir_scope_for_pane(tab))
        else {
            return;
        };
        match scope {
            DirScope::Local => {
                if state::remember_recent_in(
                    &mut self.tabs_state.search_state.shared_history.recent_local_dirs,
                    &dir,
                    MAX_RECENT_DIRS,
                ) {
                    self.notify_settings_changed();
                }
            }
            DirScope::Remote(key) => {
                record_remote_dir(
                    &mut self.tabs_state.session_lifecycle.remote_recent_dirs,
                    &key,
                    &dir,
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_dir_handles_utf8_trailing_slash_and_controls() {
        assert_eq!(normalize_dir("/"), Some("/".to_owned()));
        assert_eq!(normalize_dir("///"), Some("/".to_owned()));
        assert_eq!(normalize_dir("/Users/测试/"), Some("/Users/测试".to_owned()));
        assert_eq!(normalize_dir("/é/"), Some("/é".to_owned()));
        assert_eq!(normalize_dir(""), None);
        assert_eq!(normalize_dir("/tmp/bad\nline"), None);
        assert_eq!(normalize_dir("/tmp/bad\0nul"), None);
    }

    #[test]
    fn dir_label_preserves_utf8_and_root() {
        assert_eq!(dir_label("/é", true), ("é".to_owned(), "/".to_owned()));
        assert_eq!(
            dir_label("/用户/代码", true),
            ("代码".to_owned(), "/用户".to_owned())
        );
        assert_eq!(dir_label("/", true), ("/".to_owned(), String::new()));
        assert_eq!(dir_label("~", true), ("~".to_owned(), String::new()));
    }

    #[test]
    fn remote_dirs_are_scoped_deduped_and_capped() {
        let mut store = HashMap::new();
        assert!(record_remote_dir(&mut store, "ssh:prod", "/srv/app"));
        assert!(record_remote_dir(&mut store, "ssh:prod", "/var/log"));
        assert!(record_remote_dir(&mut store, "ssh:staging", "/opt/data"));
        assert!(record_remote_dir(&mut store, "ssh:prod", "/srv/app"));
        assert!(!record_remote_dir(&mut store, "ssh:prod", "/srv/app"));
        assert_eq!(
            store.get("ssh:prod").map(Vec::as_slice),
            Some(["/srv/app".to_owned(), "/var/log".to_owned()].as_slice())
        );
        assert_eq!(
            store.get("ssh:staging").map(Vec::as_slice),
            Some(["/opt/data".to_owned()].as_slice())
        );
        for i in 0..80 {
            record_remote_dir(&mut store, "ssh:prod", &format!("/dir/{i}"));
        }
        assert_eq!(store["ssh:prod"].len(), MAX_RECENT_DIRS);
        assert_eq!(store["ssh:prod"][0], "/dir/79");
    }

    #[test]
    fn cd_command_bytes_single_quotes_spaces_and_quotes() {
        assert_eq!(
            String::from_utf8(cd_command_bytes("/tmp/my dir's/代码")).unwrap(),
            "cd '/tmp/my dir'\\''s/代码'\r"
        );
    }
}
