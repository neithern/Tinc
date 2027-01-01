//! `TincApp` 主题与体积守卫测试（独立文件，保持 `app.rs` 主实现精简）。

use super::*;

#[test]
fn terminal_theme_follows_app_or_overrides_independently() {
    let (themes, _) = Themes::load(None);
    let mut cfg = Config::default();

    // 默认 Auto：跟随应用明暗模式。
    assert_eq!(
        terminal_palette_for(&cfg, &themes, true),
        palette_for(&cfg, &themes, true)
    );
    assert_eq!(
        terminal_palette_for(&cfg, &themes, false),
        palette_for(&cfg, &themes, false)
    );

    // 强制深色终端：应用为浅色时仍返回深色主题。
    cfg.terminal_theme = Some(ThemeChoice::Dark);
    let forced_dark = terminal_palette_for(&cfg, &themes, false);
    assert_eq!(forced_dark, palette_for(&cfg, &themes, true));
    assert_ne!(forced_dark, palette_for(&cfg, &themes, false));

    // 强制浅色终端：应用为深色时仍返回浅色主题。
    cfg.terminal_theme = Some(ThemeChoice::Light);
    let forced_light = terminal_palette_for(&cfg, &themes, true);
    assert_eq!(forced_light, palette_for(&cfg, &themes, false));
    assert_ne!(forced_light, palette_for(&cfg, &themes, true));
}

#[test]
fn shared_config_snapshots_share_storage_and_mutate_copy_on_write() {
    let original = SharedConfig::new(Config::default());
    let snapshot = original.clone();
    assert!(original.shares_snapshot(&snapshot));

    let mut edited = original.clone();
    edited.terminal_size = Some(20.0);
    assert!(original.shares_snapshot(&snapshot));
    assert!(!original.shares_snapshot(&edited));
    assert_eq!(original.terminal_size, None);
    assert_eq!(snapshot.terminal_size, None);
    assert_eq!(edited.terminal_size, Some(20.0));
    assert_ne!(original, edited);
}

#[test]
fn tinc_app_size_stays_compact() {
    let size = std::mem::size_of::<TincApp>();
    println!("TincApp inline size = {size} B");
    assert!(
        size <= 4096,
        "TincApp inline size bloated to {size} B (budget <= 4096 B); box cold/heavy fields"
    );
}

#[test]
fn visible_theme_entries_curates_four_per_mode_and_keeps_legacy_active() {
    let themes = Themes::built_in();
    let dark_ids: Vec<&str> = appearance::visible_theme_entries(&themes, true, None)
        .map(|(_, e)| e.id.as_ref())
        .collect();
    assert_eq!(
        dark_ids,
        vec!["winc-night", "ember", "veil-night", "veil-umber"]
    );

    let light_ids: Vec<&str> = appearance::visible_theme_entries(&themes, false, None)
        .map(|(_, e)| e.id.as_ref())
        .collect();
    assert_eq!(
        light_ids,
        vec!["winc-day", "winc-paper", "vermilion", "veil-snow"]
    );

    // 旧配置仍选中未入选内置主题时，保留当前选中项不丢失高亮
    let legacy_dark: Vec<&str> = appearance::visible_theme_entries(&themes, true, Some("dusk"))
        .map(|(_, e)| e.id.as_ref())
        .collect();
    assert!(legacy_dark.contains(&"dusk"));
    assert_eq!(legacy_dark.len(), 5);
}

#[cfg(target_os = "macos")]
#[test]
fn published_selection_distinguishes_rect_and_range_bounds() {
    let from = Point { line: 2, col: 4 };
    let to = Point { line: 5, col: 8 };
    let linear = PublishedSelection::Terminal {
        id: 1,
        bounds: geometry::TermSelectionBounds::Range(from, to),
    };
    let rect = PublishedSelection::Terminal {
        id: 1,
        bounds: geometry::TermSelectionBounds::Rect {
            top: 2,
            bottom: 5,
            left: 4,
            right: 8,
        },
    };
    assert_ne!(linear, rect);
}
