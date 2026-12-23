//! Agent 面板摘要/标签头快照缓存的纯辅助函数；从 `agent_panel.rs` 拆出。

use super::*;

/// 懒构造窗格摘要：仅在面板或浮窗可见（`need_summary == true`）时拼接原生 OSC 7501 `title`/`msg`，
/// 平时置空且零堆分配。
pub(super) fn extract_pane_summary(
    status: Option<&winc_pty::protocol::ProgramStatus>,
    need_summary: bool,
) -> String {
    if !need_summary {
        return String::new();
    }
    let Some(s) = status else {
        return String::new();
    };
    let title = s.title.as_deref().map(str::trim).filter(|v| !v.is_empty());
    let msg = s.msg.as_deref().map(str::trim).filter(|v| !v.is_empty());
    match (title, msg) {
        (Some(t), Some(m)) => format!("{t} · {m}"),
        (Some(t), None) => t.to_owned(),
        (None, Some(m)) => m.to_owned(),
        (None, None) => String::new(),
    }
}

/// 原地插入或更新单个窗格快照，返回该条目是否发生实质变更。
pub(super) fn upsert_snapshot_in_place(
    cache: &mut HashMap<u16, PaneAgentSnapshot>,
    snap: PaneAgentSnapshot,
) -> bool {
    match cache.get_mut(&snap.pane_id) {
        Some(existing) if *existing == snap => false,
        Some(existing) => {
            *existing = snap;
            true
        }
        None => {
            cache.insert(snap.pane_id, snap);
            true
        }
    }
}

/// 清理已关闭窗格的快照缓存，返回是否移除了旧条目。
pub(super) fn retain_live_snapshots(cache: &mut HashMap<u16, PaneAgentSnapshot>, live_ids: &[u16]) -> bool {
    let before = cache.len();
    cache.retain(|id, _| live_ids.contains(id));
    cache.len() != before
}

/// 原地同步标签头元数据缓存（复用 `live_ids` 缓冲并清理已关闭标签），返回是否有实质变化。
pub(super) fn refresh_tab_header_map_in_place(
    cache: &mut HashMap<u16, TabHeaderMeta>,
    live_ids: &mut Vec<u16>,
    entries: impl IntoIterator<Item = (u16, TabHeaderMeta)>,
) -> bool {
    live_ids.clear();
    let mut changed = false;
    for (id, meta) in entries {
        live_ids.push(id);
        match cache.get_mut(&id) {
            Some(existing) if *existing == meta => {}
            Some(existing) => {
                *existing = meta;
                changed = true;
            }
            None => {
                cache.insert(id, meta);
                changed = true;
            }
        }
    }
    let before = cache.len();
    cache.retain(|id, _| live_ids.contains(id));
    if cache.len() != before {
        changed = true;
    }
    changed
}

/// 将新快照同步到 `cache`（移除已关闭标签），并返回是否有任何标签的图标或聚合视觉状态发生实质变化。
#[cfg(test)]
pub(super) fn refresh_tab_header_map(
    cache: &mut HashMap<u16, TabHeaderMeta>,
    entries: impl IntoIterator<Item = (u16, TabHeaderMeta)>,
) -> bool {
    let mut live_ids = Vec::new();
    refresh_tab_header_map_in_place(cache, &mut live_ids, entries)
}
