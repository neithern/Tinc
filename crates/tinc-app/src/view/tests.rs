//! `view` 基础原语（文本缓存、会话染色、脏区换算、窗口边框）单元测试。

use super::text::{MAX_TEXT_FIT_CACHE, TextLayoutCache};
use std::borrow::Cow;

#[test]
fn text_layout_cache_hits_evicts_at_capacity_and_clears() {
    let mut cache = TextLayoutCache::default();
    let mut measure_calls = 0usize;
    let w1 = cache.measure_with(13.0, "tab-title", || {
        measure_calls += 1;
        42.5
    });
    let w2 = cache.measure_with(13.0, "tab-title", || {
        measure_calls += 1;
        99.0
    });
    assert_eq!(w1, 42.5);
    assert_eq!(w2, 42.5);
    assert_eq!(measure_calls, 1);

    let mut fit_calls = 0usize;
    let f1 = cache.fit_with(13.0, 80.2, false, "very-long-tab-name", || {
        fit_calls += 1;
        Cow::Owned("very-lon…".to_owned())
    });
    let f2 = cache.fit_with(13.0, 80.24, false, "very-long-tab-name", || {
        fit_calls += 1;
        Cow::Owned("other".to_owned())
    });
    assert_eq!(f1, "very-lon…");
    assert_eq!(f2, "very-lon…");
    assert_eq!(fit_calls, 1);

    // 加上先前的 "tab-title" 共占满 MAX_TEXT_FIT_CACHE，再插入新键触发清空重建，保持有界容量。
    for i in 0..(MAX_TEXT_FIT_CACHE - 1) {
        let key = format!("k-{i}");
        let _ = cache.measure_with(13.0, &key, || i as f32);
    }
    assert_eq!(cache.measure_cache.len(), MAX_TEXT_FIT_CACHE);
    let _ = cache.measure_with(13.0, "overflow-key", || 1.0);
    assert_eq!(cache.measure_cache.len(), 1);

    cache.clear();
    assert!(cache.measure_cache.is_empty());
    assert!(cache.fit_cache.is_empty());
}

#[test]
fn fit_cached_returns_borrowed_cache_without_recomputing_or_cloning() {
    let mut cache = TextLayoutCache::default();
    let mut compute_calls = 0usize;
    let first = cache.fit_cached_impl(13.0, 80.2, false, "long name", || {
        compute_calls += 1;
        "long…".to_owned()
    });
    assert_eq!(first, "long…");
    let second = cache.fit_cached_impl(13.0, 80.24, false, "long name", || {
        compute_calls += 1;
        "changed".to_owned()
    });
    assert_eq!(second, "long…");
    assert_eq!(compute_calls, 1);
    // 空文案不进入缓存、直接借用静态空串。
    let empty = cache.fit_cached_impl(13.0, 80.0, false, "", || {
        compute_calls += 1;
        "unused".to_owned()
    });
    assert!(empty.is_empty());
    assert_eq!(compute_calls, 1);
}

#[test]
fn session_env_tint_hash_is_deterministic_and_separates_core_envs() {
    let ssh = super::session_env_tint_index("SSH", 9);
    let docker = super::session_env_tint_index("Docker", 9);
    let herdr = super::session_env_tint_index("Herdr", 9);
    assert_eq!(ssh, super::session_env_tint_index("ssh", 9));
    assert_eq!(docker, super::session_env_tint_index("DOCKER", 9));
    assert_eq!(herdr, super::session_env_tint_index("herdr", 9));
    assert_ne!(ssh, docker);
    assert_ne!(ssh, herdr);
    assert_ne!(docker, herdr);
}

#[test]
fn session_env_tab_and_pane_border_share_base_and_scale_alpha() {
    let themes = crate::theme::Themes::built_in();
    let dark = &themes.list(true)[0].palette;
    let light = &themes.list(false)[0].palette;
    for env in ["SSH", "Docker", "Herdr", "Root"] {
        for p in [dark, light] {
            let tab_on = super::session_env_tab_tint(p, env, true);
            let tab_off = super::session_env_tab_tint(p, env, false);
            let border_on = super::session_env_pane_border(p, env, true);
            let border_off = super::session_env_pane_border(p, env, false);
            assert_eq!((tab_on.r, tab_on.g, tab_on.b), (border_on.r, border_on.g, border_on.b));
            assert_eq!((tab_off.r, tab_off.g, tab_off.b), (border_off.r, border_off.g, border_off.b));
            if env == "Root" {
                assert_eq!((tab_on.r, tab_on.g, tab_on.b), (p.error.r, p.error.g, p.error.b));
            }
            assert!((tab_on.a - 0.25).abs() < 1e-6);
            assert!((tab_off.a - 0.15).abs() < 1e-6);
            assert!((border_on.a - 0.55).abs() < 1e-6);
            assert!((border_off.a - 0.30).abs() < 1e-6);
        }
    }
}

#[test]
fn damage_rect_in_logical_expands_physical_clip_conservatively() {
    use cpui_render::{PixelRect, Rect};
    let dirty = PixelRect {
        x: 100,
        y: 50,
        width: 200,
        height: 100,
    };
    assert_eq!(
        super::damage_rect_in_logical(dirty, 2.0),
        Rect::new(48.0, 23.0, 104.0, 54.0)
    );
    assert_eq!(
        super::damage_rect_in_logical(
            PixelRect {
                x: 0,
                y: 0,
                width: 0,
                height: 10,
            },
            2.0,
        ),
        Rect::new(0.0, 0.0, 0.0, 0.0)
    );
}

#[test]
fn window_border_rects_skip_interior_and_cover_edges_and_corners() {
    use cpui_render::Rect;
    let full = Rect::new(0.0, 0.0, 1000.0, 700.0);
    let hits = |r: Rect, probe: Rect| {
        let i = r.intersect(probe);
        i.w > 0.0 && i.h > 0.0
    };

    let (edges, corners) = super::window_border_rects(full, 12.0);
    let corners = corners.expect("rounded corners produce corner rects");

    // 窗体内部局部脏区（如光标闪烁或单行 PTY）不触碰边或圆角。
    let interior = Rect::new(40.0, 80.0, 120.0, 20.0);
    assert!(!edges.iter().any(|&r| hits(r, interior)));
    assert!(!corners.iter().any(|&r| hits(r, interior)));

    // 顶栏局部脏区命中顶边与顶部圆角。
    let header = Rect::new(0.0, 0.0, 1000.0, 46.0);
    assert!(edges.iter().any(|&r| hits(r, header)));
    assert!(hits(corners[0], header) && hits(corners[1], header));

    // 靠近右下角内侧的脏区：圆角模式命中右下角块，直角模式不命中边条。
    let near_br = Rect::new(988.0, 688.0, 6.0, 6.0);
    assert!(hits(corners[3], near_br));
    let (sq_edges, sq_corners) = super::window_border_rects(full, 0.0);
    assert!(sq_corners.is_none());
    assert!(!sq_edges.iter().any(|&r| hits(r, near_br)));
}
