//! `app/agent_panel.rs` 内联测试模块，按模块治理要求独立成文件。

use super::{
    AgentVisualState, HEURISTIC_HYSTERESIS, HeuristicPaneState, MANUAL_SUBMIT_BLOCKED_SUPPRESS,
    PaneAgentSnapshot, TabAgentBadge, TabHeaderMeta, agent_state_dot_color,
    aggregate_attention_level, aggregate_tab_header_from_panes, refresh_tab_header_map,
    resolve_pane_visual_state,
};
use crate::agent::AgentKind;
use std::collections::HashMap;
use std::time::{Duration, Instant};
use winc_pty::protocol::StatusState;

fn snapshot(
    pane_id: u16,
    agent_kind: Option<AgentKind>,
    visual_state: AgentVisualState,
    progress: Option<u8>,
) -> PaneAgentSnapshot {
    PaneAgentSnapshot {
        pane_id,
        agent_kind,
        agent_name: agent_kind.map(|k| k.display_name().to_owned()),
        visual_state,
        raw_state: None,
        status_kind: None,
        progress,
        inferred: false,
        approve_enter_only: false,
        summary: String::new(),
    }
}

#[test]
fn unified_dot_colors_and_priority_aggregation() {
    let (themes, _) = crate::theme::Themes::load(None);
    let palette = crate::app::palette_for(&winc_config::Config::default(), &themes, true);
    assert_eq!(
        agent_state_dot_color(&palette, AgentVisualState::Blocked),
        Some(palette.warning)
    );
    assert_eq!(
        agent_state_dot_color(&palette, AgentVisualState::Error),
        Some(palette.error)
    );
    assert_eq!(
        agent_state_dot_color(&palette, AgentVisualState::Working),
        Some(palette.accent)
    );
    assert_eq!(
        agent_state_dot_color(&palette, AgentVisualState::DoneUnread),
        Some(palette.git_added)
    );
    assert_eq!(agent_state_dot_color(&palette, AgentVisualState::Idle), None);
    assert_eq!(agent_state_dot_color(&palette, AgentVisualState::Ended), None);

    let mut map = HashMap::new();
    map.insert(
        1,
        snapshot(1, Some(AgentKind::Claude), AgentVisualState::DoneUnread, None),
    );
    map.insert(
        2,
        snapshot(2, Some(AgentKind::Codex), AgentVisualState::Working, Some(65)),
    );
    assert_eq!(
        aggregate_attention_level(map.values()),
        Some(AgentVisualState::Working)
    );
    let meta = aggregate_tab_header_from_panes(&[(0, 1, true), (1, 2, false)], &map);
    assert_eq!(meta.visual_state, Some(AgentVisualState::Working));
    assert_eq!(
        meta.agent_badges,
        vec![
            TabAgentBadge {
                kind: AgentKind::Codex,
                visual_state: AgentVisualState::Working,
                progress: Some(65),
            },
            TabAgentBadge {
                kind: AgentKind::Claude,
                visual_state: AgentVisualState::DoneUnread,
                progress: None,
            },
        ]
    );
    assert_eq!(meta.progress, Some(65));
    assert_eq!(meta.progress_state, Some(AgentVisualState::Working));

    // 全部已读（Idle）后标签与角标状态同步熄灭。
    map.get_mut(&1).unwrap().visual_state = AgentVisualState::Idle;
    map.get_mut(&2).unwrap().visual_state = AgentVisualState::Idle;
    map.get_mut(&2).unwrap().progress = None;
    assert_eq!(aggregate_attention_level(map.values()), None);
    let idle_meta = aggregate_tab_header_from_panes(&[(0, 1, true), (1, 2, false)], &map);
    assert_eq!(idle_meta.visual_state, None);
    assert_eq!(idle_meta.progress, None);
}

#[test]
fn native_status_seen_clears_done_and_error_but_keeps_blocked() {
    let now = Instant::now();
    let mut tracker = HeuristicPaneState::default();

    // Done 未读 -> DoneUnread，查看后 -> Idle。
    let r1 = resolve_pane_visual_state(
        false,
        Some((StatusState::Done, false)),
        false,
        false,
        now,
        &mut tracker,
    );
    assert_eq!(r1.visual_state, AgentVisualState::DoneUnread);
    let r2 = resolve_pane_visual_state(
        false,
        Some((StatusState::Done, false)),
        true,
        true,
        now,
        &mut tracker,
    );
    assert_eq!(r2.visual_state, AgentVisualState::Idle);

    // Error 未读 -> Error，查看后 -> Idle。
    let r3 = resolve_pane_visual_state(
        false,
        Some((StatusState::Error, false)),
        false,
        false,
        now,
        &mut tracker,
    );
    assert_eq!(r3.visual_state, AgentVisualState::Error);
    let r4 = resolve_pane_visual_state(
        false,
        Some((StatusState::Error, false)),
        true,
        true,
        now,
        &mut tracker,
    );
    assert_eq!(r4.visual_state, AgentVisualState::Idle);

    // Blocked 即使已查看仍保持 Blocked。
    let r5 = resolve_pane_visual_state(
        false,
        Some((StatusState::Blocked, false)),
        true,
        true,
        now,
        &mut tracker,
    );
    assert_eq!(r5.visual_state, AgentVisualState::Blocked);
}

#[test]
fn native_working_then_cleared_or_idle_transitions_to_done_unread() {
    let t0 = Instant::now();
    let mut tracker = HeuristicPaneState::default();

    // 1) OpenCode 默认配置：原生 OSC 7501 Working -> 完成后 state=clear 退回启发式 Idle。
    let w = resolve_pane_visual_state(
        false,
        Some((StatusState::Working, false)),
        false,
        false,
        t0,
        &mut tracker,
    );
    assert_eq!(w.visual_state, AgentVisualState::Working);
    let done = resolve_pane_visual_state(
        false,
        Some((StatusState::Idle, true)),
        false,
        false,
        t0 + HEURISTIC_HYSTERESIS,
        &mut tracker,
    );
    assert_eq!(done.visual_state, AgentVisualState::DoneUnread);
    assert!(done.became_done_unread);

    let seen = resolve_pane_visual_state(
        false,
        Some((StatusState::Idle, true)),
        true,
        true,
        t0 + HEURISTIC_HYSTERESIS + Duration::from_millis(50),
        &mut tracker,
    );
    assert_eq!(seen.visual_state, AgentVisualState::Idle);

    // 2) 原生 Working -> 原生 Idle（后台窗格）也应跃迁为 DoneUnread，查看后熄灭。
    let mut tracker2 = HeuristicPaneState::default();
    let _ = resolve_pane_visual_state(
        false,
        Some((StatusState::Working, false)),
        false,
        false,
        t0,
        &mut tracker2,
    );
    let done2 = resolve_pane_visual_state(
        false,
        Some((StatusState::Idle, false)),
        false,
        false,
        t0 + Duration::from_millis(200),
        &mut tracker2,
    );
    assert_eq!(done2.visual_state, AgentVisualState::DoneUnread);
    assert!(done2.became_done_unread);
    let seen2 = resolve_pane_visual_state(
        false,
        Some((StatusState::Idle, false)),
        true,
        true,
        t0 + Duration::from_millis(300),
        &mut tracker2,
    );
    assert_eq!(seen2.visual_state, AgentVisualState::Idle);
}

#[test]
fn heuristic_hysteresis_debounces_and_transitions_to_done_unread() {
    let t0 = Instant::now();
    let mut tracker = HeuristicPaneState::default();

    // 1) 启发式命中 Working。
    let w = resolve_pane_visual_state(
        false,
        Some((StatusState::Working, true)),
        false,
        false,
        t0,
        &mut tracker,
    );
    assert_eq!(w.visual_state, AgentVisualState::Working);
    assert!(!w.became_done_unread);
    assert!(tracker.hysteresis_until.is_none());

    // 2) 500ms 后短暂落回 Idle（仍在 1.5s 滞回内）：保持 Working 并挂一次性唤醒。
    let t1 = t0 + Duration::from_millis(500);
    let hold = resolve_pane_visual_state(
        false,
        Some((StatusState::Idle, true)),
        false,
        false,
        t1,
        &mut tracker,
    );
    assert_eq!(hold.visual_state, AgentVisualState::Working);
    assert!(!hold.became_done_unread);
    assert_eq!(tracker.hysteresis_until, Some(t0 + HEURISTIC_HYSTERESIS));

    // 3) 达到 1.5s 静默且窗格不在视野内：跃迁为 DoneUnread 并首次触发通知标记。
    let t2 = t0 + HEURISTIC_HYSTERESIS;
    let done = resolve_pane_visual_state(
        false,
        Some((StatusState::Idle, true)),
        false,
        false,
        t2,
        &mut tracker,
    );
    assert_eq!(done.visual_state, AgentVisualState::DoneUnread);
    assert!(done.became_done_unread);
    assert!(tracker.hysteresis_until.is_none());

    // 4) 再次刷新不重复触发通知标记。
    let still_done = resolve_pane_visual_state(
        false,
        Some((StatusState::Idle, true)),
        false,
        false,
        t2 + Duration::from_millis(100),
        &mut tracker,
    );
    assert_eq!(still_done.visual_state, AgentVisualState::DoneUnread);
    assert!(!still_done.became_done_unread);

    // 5) 窗格切入视野（已读）后立即熄灭为 Idle。
    let seen = resolve_pane_visual_state(
        false,
        Some((StatusState::Idle, true)),
        true,
        true,
        t2 + Duration::from_millis(200),
        &mut tracker,
    );
    assert_eq!(seen.visual_state, AgentVisualState::Idle);
    assert!(!tracker.inferred_done_unread);

    // 6) 若未读完成后 Agent 退出回到普通 Shell（raw = None），应清空残留的 inferred_done_unread。
    tracker.inferred_done_unread = true;
    let back_to_shell = resolve_pane_visual_state(
        false,
        None,
        false,
        false,
        t2 + Duration::from_millis(300),
        &mut tracker,
    );
    assert_eq!(back_to_shell.visual_state, AgentVisualState::Idle);
    assert!(!tracker.inferred_done_unread);
}

#[test]
fn manual_submit_suppresses_stale_heuristic_blocked_briefly() {
    let t0 = Instant::now();
    let mut tracker = HeuristicPaneState {
        suppressed_blocked_until: Some(t0 + MANUAL_SUBMIT_BLOCKED_SUPPRESS),
        ..HeuristicPaneState::default()
    };

    // 抑制窗口内，残留屏幕上的 Blocked 提示被压制为 Idle。
    let suppressed = resolve_pane_visual_state(
        false,
        Some((StatusState::Blocked, true)),
        true,
        true,
        t0 + Duration::from_millis(400),
        &mut tracker,
    );
    assert_eq!(suppressed.visual_state, AgentVisualState::Idle);

    // 超过 1.2s 后若屏幕仍为 Blocked，恢复显示 Blocked。
    let resumed = resolve_pane_visual_state(
        false,
        Some((StatusState::Blocked, true)),
        true,
        true,
        t0 + MANUAL_SUBMIT_BLOCKED_SUPPRESS,
        &mut tracker,
    );
    assert_eq!(resumed.visual_state, AgentVisualState::Blocked);
    assert!(tracker.suppressed_blocked_until.is_none());
}

#[test]
fn tab_header_cache_returns_false_when_unchanged_and_true_on_icon_or_status_change() {
    let mut cache = HashMap::new();
    let initial = TabHeaderMeta {
        agent_badges: vec![TabAgentBadge {
            kind: AgentKind::Claude,
            visual_state: AgentVisualState::Working,
            progress: Some(40),
        }],
        visual_state: Some(AgentVisualState::Working),
        progress: Some(40),
        progress_state: Some(AgentVisualState::Working),
    };
    assert!(refresh_tab_header_map(&mut cache, [(1, initial.clone())]));
    assert_eq!(cache.get(&1), Some(&initial));

    // 相同内容再次刷新不应触发变更。
    assert!(!refresh_tab_header_map(&mut cache, [(1, initial.clone())]));

    // Agent 徽标列表变化应返回 true 并更新缓存。
    let icon_changed = TabHeaderMeta {
        agent_badges: vec![
            TabAgentBadge {
                kind: AgentKind::Claude,
                visual_state: AgentVisualState::Working,
                progress: Some(40),
            },
            TabAgentBadge {
                kind: AgentKind::Codex,
                visual_state: AgentVisualState::Idle,
                progress: None,
            },
        ],
        ..initial.clone()
    };
    assert!(refresh_tab_header_map(&mut cache, [(1, icon_changed.clone())]));
    assert_eq!(cache.get(&1), Some(&icon_changed));
    assert!(!refresh_tab_header_map(&mut cache, [(1, icon_changed.clone())]));

    // 聚合视觉状态变化应返回 true 并更新缓存。
    let status_changed = TabHeaderMeta {
        agent_badges: icon_changed.agent_badges.clone(),
        visual_state: Some(AgentVisualState::Blocked),
        progress: None,
        progress_state: None,
    };
    assert!(refresh_tab_header_map(&mut cache, [(1, status_changed.clone())]));
    assert_eq!(cache.get(&1), Some(&status_changed));

    // 关闭标签后应返回 true 并清理旧键。
    assert!(refresh_tab_header_map(&mut cache, std::iter::empty()));
    assert!(cache.is_empty());
}

#[test]
fn animated_status_stays_active_when_error_and_working_coexist() {
    let mut map = HashMap::new();
    map.insert(
        1,
        snapshot(1, Some(AgentKind::Claude), AgentVisualState::Error, None),
    );
    map.insert(
        2,
        snapshot(2, Some(AgentKind::Codex), AgentVisualState::Working, None),
    );
    assert_eq!(
        aggregate_attention_level(map.values()),
        Some(AgentVisualState::Error)
    );
    assert!(super::has_animated_snapshot(map.values()));

    map.get_mut(&2).unwrap().visual_state = AgentVisualState::DoneUnread;
    assert!(!super::has_animated_snapshot(map.values()));
}

#[test]
fn agent_status_anim_interval_relaxes_when_unfocused() {
    assert_eq!(
        super::agent_status_anim_interval(true),
        Duration::from_millis(50)
    );
    assert_eq!(
        super::agent_status_anim_interval(false),
        Duration::from_millis(100)
    );
}

#[test]
fn lazy_summary_and_in_place_snapshot_sync_avoid_redundant_updates() {
    let status = winc_pty::protocol::ProgramStatus {
        state: StatusState::Working,
        kind: None,
        progress: Some(50),
        app: Some("Claude".to_owned()),
        title: Some("  Build  ".to_owned()),
        msg: Some("cargo test".to_owned()),
    };
    assert!(super::extract_pane_summary(Some(&status), false).is_empty());
    assert_eq!(
        super::extract_pane_summary(Some(&status), true),
        "Build · cargo test"
    );

    let mut cache = HashMap::new();
    let s1 = snapshot(1, Some(AgentKind::Claude), AgentVisualState::Working, Some(50));
    let s2 = snapshot(2, Some(AgentKind::Codex), AgentVisualState::Idle, None);
    assert!(super::upsert_snapshot_in_place(&mut cache, s1.clone()));
    assert!(super::upsert_snapshot_in_place(&mut cache, s2.clone()));
    // 相同内容原地同步不应标记变更。
    assert!(!super::upsert_snapshot_in_place(&mut cache, s1.clone()));
    // 仅保留存活窗格 1，应清理已关闭窗格 2 并报告变更。
    assert!(super::retain_live_snapshots(&mut cache, &[1]));
    assert_eq!(cache.len(), 1);
    assert!(cache.contains_key(&1));
    assert!(!super::retain_live_snapshots(&mut cache, &[1]));
}

#[test]
fn header_animation_gate_uses_only_visible_badges() {
    let mut meta = TabHeaderMeta::default();
    assert!(!super::header_meta_has_animated_badge(&meta));

    // 无 Agent 徽标时，标签左侧的领先状态点由 aggregate visual_state 决定。
    meta.visual_state = Some(AgentVisualState::Working);
    assert!(super::header_meta_has_animated_badge(&meta));

    // 有徽标时只认真正绘制的前三个徽标，不看聚合的静态最高优先级。
    meta.agent_badges.push(TabAgentBadge {
        kind: AgentKind::Claude,
        visual_state: AgentVisualState::Error,
        progress: None,
    });
    assert!(!super::header_meta_has_animated_badge(&meta));
    meta.agent_badges[0].visual_state = AgentVisualState::Blocked;
    assert!(super::header_meta_has_animated_badge(&meta));
}
