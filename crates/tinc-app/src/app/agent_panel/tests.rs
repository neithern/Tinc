//! `app/agent_panel.rs` 内联测试模块，按模块治理要求独立成文件。

use super::{
    AgentBadgeIcon, AgentVisualState, PaneAgentSnapshot, PaneStatusTracker, TabAgentBadge,
    TabHeaderMeta, agent_state_dot_color, aggregate_attention_level,
    aggregate_tab_header_from_panes, refresh_tab_header_map, resolve_pane_visual_state,
};
use crate::agent::AgentKind;
use std::collections::HashMap;
use std::time::Duration;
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
                icon: AgentBadgeIcon::Builtin(AgentKind::Codex),
                visual_state: AgentVisualState::Working,
            },
            TabAgentBadge {
                icon: AgentBadgeIcon::Builtin(AgentKind::Claude),
                visual_state: AgentVisualState::DoneUnread,
            },
        ]
    );

    // 全部已读（Idle）后标签与角标状态同步熄灭。
    map.get_mut(&1).unwrap().visual_state = AgentVisualState::Idle;
    map.get_mut(&2).unwrap().visual_state = AgentVisualState::Idle;
    map.get_mut(&2).unwrap().progress = None;
    assert_eq!(aggregate_attention_level(map.values()), None);
    let idle_meta = aggregate_tab_header_from_panes(&[(0, 1, true), (1, 2, false)], &map);
    assert_eq!(idle_meta.visual_state, None);
}

#[test]
fn native_status_seen_clears_done_and_error_but_keeps_blocked() {
    let mut tracker = PaneStatusTracker::default();

    // Done 未读 -> DoneUnread，查看后 -> Idle。
    let r1 = resolve_pane_visual_state(
        false,
        Some(StatusState::Done),
        false,
        false,
        &mut tracker,
    );
    assert_eq!(r1.visual_state, AgentVisualState::DoneUnread);
    let r2 = resolve_pane_visual_state(
        false,
        Some(StatusState::Done),
        true,
        true,
        &mut tracker,
    );
    assert_eq!(r2.visual_state, AgentVisualState::Idle);

    // Error 未读 -> Error，查看后 -> Idle。
    let r3 = resolve_pane_visual_state(
        false,
        Some(StatusState::Error),
        false,
        false,
        &mut tracker,
    );
    assert_eq!(r3.visual_state, AgentVisualState::Error);
    let r4 = resolve_pane_visual_state(
        false,
        Some(StatusState::Error),
        true,
        true,
        &mut tracker,
    );
    assert_eq!(r4.visual_state, AgentVisualState::Idle);

    // Blocked 即使已查看仍保持 Blocked。
    let r5 = resolve_pane_visual_state(
        false,
        Some(StatusState::Blocked),
        true,
        true,
        &mut tracker,
    );
    assert_eq!(r5.visual_state, AgentVisualState::Blocked);
}

#[test]
fn native_working_then_cleared_or_idle_transitions_to_done_unread() {
    let mut tracker = PaneStatusTracker::default();

    // 1) 原生 OSC 7501 Working -> state=clear (None) 后台窗格应跃迁为 DoneUnread。
    let w = resolve_pane_visual_state(
        false,
        Some(StatusState::Working),
        false,
        false,
        &mut tracker,
    );
    assert_eq!(w.visual_state, AgentVisualState::Working);
    let done = resolve_pane_visual_state(false, None, false, false, &mut tracker);
    assert_eq!(done.visual_state, AgentVisualState::DoneUnread);
    assert!(done.became_done_unread);

    let still_done = resolve_pane_visual_state(false, None, false, false, &mut tracker);
    assert_eq!(still_done.visual_state, AgentVisualState::DoneUnread);
    assert!(!still_done.became_done_unread);

    let seen = resolve_pane_visual_state(false, None, true, true, &mut tracker);
    assert_eq!(seen.visual_state, AgentVisualState::Idle);
    assert!(!tracker.unread_done);

    // 2) 原生 Working -> 原生 Idle（后台窗格）也应跃迁为 DoneUnread，查看后熄灭。
    let mut tracker2 = PaneStatusTracker::default();
    let _ = resolve_pane_visual_state(
        false,
        Some(StatusState::Working),
        false,
        false,
        &mut tracker2,
    );
    let done2 = resolve_pane_visual_state(
        false,
        Some(StatusState::Idle),
        false,
        false,
        &mut tracker2,
    );
    assert_eq!(done2.visual_state, AgentVisualState::DoneUnread);
    assert!(done2.became_done_unread);
    let seen2 = resolve_pane_visual_state(
        false,
        Some(StatusState::Idle),
        true,
        true,
        &mut tracker2,
    );
    assert_eq!(seen2.visual_state, AgentVisualState::Idle);
    assert!(!tracker2.unread_done);
}

#[test]
fn tab_header_cache_returns_false_when_unchanged_and_true_on_icon_or_status_change() {
    let mut cache = HashMap::new();
    let initial = TabHeaderMeta {
        agent_badges: vec![TabAgentBadge {
            icon: AgentBadgeIcon::Builtin(AgentKind::Claude),
            visual_state: AgentVisualState::Working,
        }],
        visual_state: Some(AgentVisualState::Working),
    };
    assert!(refresh_tab_header_map(&mut cache, [(1, initial.clone())]));
    assert_eq!(cache.get(&1), Some(&initial));

    // 相同内容再次刷新不应触发变更。
    assert!(!refresh_tab_header_map(&mut cache, [(1, initial.clone())]));

    // Agent 徽标列表变化应返回 true 并更新缓存。
    let icon_changed = TabHeaderMeta {
        agent_badges: vec![
            TabAgentBadge {
                icon: AgentBadgeIcon::Builtin(AgentKind::Claude),
                visual_state: AgentVisualState::Working,
            },
            TabAgentBadge {
                icon: AgentBadgeIcon::Builtin(AgentKind::Codex),
                visual_state: AgentVisualState::Idle,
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
        Duration::from_millis(83)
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
        icon: AgentBadgeIcon::Builtin(AgentKind::Claude),
        visual_state: AgentVisualState::Error,
    });
    assert!(!super::header_meta_has_animated_badge(&meta));
    meta.agent_badges[0].visual_state = AgentVisualState::Blocked;
    assert!(super::header_meta_has_animated_badge(&meta));
}

#[test]
fn agent_setup_prompt_text_covers_missing_combinations() {
    use super::{AgentSetupNeeded, agent_setup_prompt_text};

    let both = AgentSetupNeeded {
        install_cli: true,
        install_skill: true,
    };
    let cli = AgentSetupNeeded {
        install_cli: true,
        install_skill: false,
    };
    let skill = AgentSetupNeeded {
        install_cli: false,
        install_skill: true,
    };
    let none = AgentSetupNeeded {
        install_cli: false,
        install_skill: false,
    };
    assert!(both.any() && cli.any() && skill.any() && !none.any());
    assert!(!agent_setup_prompt_text(both).is_empty());
    assert!(!agent_setup_prompt_text(cli).is_empty());
    assert!(!agent_setup_prompt_text(skill).is_empty());
    assert!(agent_setup_prompt_text(none).is_empty());
    assert_ne!(agent_setup_prompt_text(both), agent_setup_prompt_text(cli));
    assert_ne!(agent_setup_prompt_text(cli), agent_setup_prompt_text(skill));
}

#[test]
fn custom_agent_produces_tab_header_badge() {
    let mut map = HashMap::new();
    let mut custom = snapshot(7, None, AgentVisualState::Working, Some(30));
    custom.agent_name = Some("Killi".to_owned());
    map.insert(7, custom);

    let meta = aggregate_tab_header_from_panes(&[(0, 7, true)], &map);
    assert_eq!(
        meta.agent_badges,
        vec![TabAgentBadge {
            icon: AgentBadgeIcon::Custom("Killi".to_owned()),
            visual_state: AgentVisualState::Working,
        }]
    );
}

#[test]
fn discovered_agent_results_defer_under_high_priority_toasts_and_drop_when_invalid() {
    use super::{
        DiscoveredAgentDisposition::{Defer, Drop, Show},
        classify_discovered_agent,
    };
    use crate::app::settings::AgentAutoDetectMode;

    assert_eq!(
        classify_discovered_agent(AgentAutoDetectMode::Osc7501, false, false, true, false),
        Show
    );
    // 高优先级 Toast 只延后展示，不丢弃结果
    assert_eq!(
        classify_discovered_agent(AgentAutoDetectMode::Osc7501, false, true, true, false),
        Defer
    );
    // 模式禁止、设置窗口、重复或满额时直接丢弃
    for args in [
        (AgentAutoDetectMode::Off, false, false, true, false),
        (AgentAutoDetectMode::Osc7501, true, false, true, false),
        (AgentAutoDetectMode::Osc7501, false, false, false, false),
        (AgentAutoDetectMode::Osc7501, false, false, true, true),
        // Drop 优先级高于 Defer：模式已关闭时即使有高优先级 Toast 也直接丢弃
        (AgentAutoDetectMode::Off, false, true, true, false),
    ] {
        assert_eq!(
            classify_discovered_agent(args.0, args.1, args.2, args.3, args.4),
            Drop
        );
    }
}
