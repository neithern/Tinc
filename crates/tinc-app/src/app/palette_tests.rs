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
fn tinc_app_size_stays_compact() {
    let size = std::mem::size_of::<TincApp>();
    println!("TincApp inline size = {size} B");
    assert!(
        size <= 4096,
        "TincApp inline size bloated to {size} B (budget <= 4096 B); box cold/heavy fields"
    );
}
