//! 界面文本测量、缓存、省略截断、渐隐与波浪下划线绘制原语。

use std::borrow::Cow;
use std::collections::HashMap;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};

use cpui_render::{Color, Font, Frame, Rect, Stroke};
use unicode_segmentation::UnicodeSegmentation;

use crate::app::App;

/// 返回文本在 `rect` 内垂直居中时的基线 y 坐标（逻辑像素，按当前 `scale` 对齐到物理像素，
/// 确保 `scroll_next_frame` 搬移后的旧行与新绘行的亚像素基线完全一致）。
pub(in crate::view) fn baseline_in(rect: Rect, ascent: f32, descent: f32, scale: f32) -> f32 {
    crate::app::scroll_blit::snap_to_pixel(
        rect.y + (rect.h - (ascent + descent)) / 2.0 + ascent,
        scale,
    )
}

/// 返回字号为 `size` 的界面文本的视觉中心在基线上方的高度（逻辑像素）。
fn optical_center(app: &App, size: f32) -> f32 {
    let k = size / app.theme_state.fonts.ui;
    (app.theme_state.metrics.ui.x_height + app.theme_state.metrics.ui.cap_height) * k / 4.0
}

/// 返回字号为 `size` 的界面文本在 `row` 内垂直居中时的基线 y 坐标（逻辑像素，取整）。
pub(in crate::view) fn ui_baseline(app: &App, row: Rect, size: f32) -> f32 {
    (row.y + row.h / 2.0 + optical_center(app, size)).round()
}

/// 在 `row` 内垂直居中绘制一段字号为 `size` 的界面文本，返回文本末尾的 x 坐标。
pub(in crate::view) fn label(
    frame: &mut Frame<'_>,
    app: &App,
    size: f32,
    (x, row): (f32, Rect),
    text: &str,
    color: Color,
    clip: Rect,
) -> f32 {
    let baseline = ui_baseline(app, row, size);
    frame.text(Font::ui(size), (x, baseline), text, color, clip)
}

/// 在 `rect` 内垂直居中绘制没有小写字母的界面文本（快捷键、数字等）。
pub(in crate::view) fn caps_label(
    frame: &mut Frame<'_>,
    app: &App,
    size: f32,
    (x, rect): (f32, Rect),
    text: &str,
    color: Color,
    clip: Rect,
) -> f32 {
    let baseline = if text.chars().any(|c| c >= '\u{2E80}') {
        ui_baseline(app, rect, size)
    } else {
        let cap = app.theme_state.metrics.ui.cap_height * size / app.theme_state.fonts.ui;
        (rect.y + rect.h / 2.0 + cap / 2.0).round()
    };
    frame.text(Font::ui(size), (x, baseline), text, color, clip)
}

/// 在 `row` 内按正文字号垂直居中绘制一段界面文本，返回文本末尾的 x 坐标。
pub(in crate::view) fn ui_text(
    frame: &mut Frame<'_>,
    app: &App,
    x: f32,
    row: Rect,
    text: &str,
    color: Color,
    clip: Rect,
) -> f32 {
    label(frame, app, app.theme_state.fonts.ui, (x, row), text, color, clip)
}

/// 在 `row` 内按小字号垂直居中绘制一段界面文本，返回文本末尾的 x 坐标。
pub(in crate::view) fn ui_text_small(
    frame: &mut Frame<'_>,
    app: &App,
    x: f32,
    row: Rect,
    text: &str,
    color: Color,
    clip: Rect,
) -> f32 {
    label(frame, app, app.theme_state.fonts.ui_small, (x, row), text, color, clip)
}

pub(in crate::view) fn center(rect: Rect) -> (f32, f32) {
    (rect.x + rect.w / 2.0, rect.y + rect.h / 2.0)
}

/// 文本测量与截断缓存容量上限（超出后整表清空重建，保证 O(1) 有界内存）。
pub(in crate::view) const MAX_TEXT_FIT_CACHE: usize = 256;

/// 顶栏与侧边栏高频文本测量与截断结果缓存（字号/缩放变更时清空）。
#[derive(Default)]
pub(crate) struct TextLayoutCache {
    pub(in crate::view) measure_cache: HashMap<u64, (u32, String, f32)>,
    pub(in crate::view) fit_cache: HashMap<u64, (u32, i32, bool, String, String)>,
}

impl TextLayoutCache {
    /// 清空全部缓存条目（字体、字号或屏幕缩放变化时调用）。
    pub(crate) fn clear(&mut self) {
        self.measure_cache.clear();
        self.fit_cache.clear();
    }

    /// 清空并收缩哈希表容量（窗口隐藏、最小化或完全遮挡时回收堆内存）。
    pub(crate) fn release(&mut self) {
        self.measure_cache.clear();
        self.measure_cache.shrink_to_fit();
        self.fit_cache.clear();
        self.fit_cache.shrink_to_fit();
    }

    fn quantize_max(max: f32) -> i32 {
        (max * 4.0).round() as i32
    }

    fn hash_measure(bits: u32, text: &str) -> u64 {
        let mut h = DefaultHasher::new();
        bits.hash(&mut h);
        text.hash(&mut h);
        h.finish()
    }

    fn hash_fit(bits: u32, q_max: i32, middle: bool, text: &str) -> u64 {
        let mut h = DefaultHasher::new();
        bits.hash(&mut h);
        q_max.hash(&mut h);
        middle.hash(&mut h);
        text.hash(&mut h);
        h.finish()
    }

    pub(crate) fn measure_with(&mut self, size: f32, text: &str, measure: impl FnOnce() -> f32) -> f32 {
        if text.is_empty() {
            return 0.0;
        }
        let bits = size.to_bits();
        let key = Self::hash_measure(bits, text);
        if let Some((k_bits, k_text, w)) = self.measure_cache.get(&key)
            && *k_bits == bits
            && k_text == text
        {
            return *w;
        }
        let w = measure();
        if self.measure_cache.len() >= MAX_TEXT_FIT_CACHE && !self.measure_cache.contains_key(&key) {
            self.measure_cache.clear();
        }
        self.measure_cache.insert(key, (bits, text.to_owned(), w));
        w
    }

    pub(crate) fn fit_with<'a>(
        &mut self,
        size: f32,
        max: f32,
        middle: bool,
        text: &'a str,
        compute: impl FnOnce() -> Cow<'a, str>,
    ) -> Cow<'a, str> {
        if text.is_empty() {
            return Cow::Borrowed(text);
        }
        let bits = size.to_bits();
        let q_max = Self::quantize_max(max);
        let key = Self::hash_fit(bits, q_max, middle, text);
        if let Some((k_bits, k_max, k_mid, k_text, v)) = self.fit_cache.get(&key)
            && *k_bits == bits
            && *k_max == q_max
            && *k_mid == middle
            && k_text == text
        {
            return Cow::Owned(v.clone());
        }
        let out = compute();
        if self.fit_cache.len() >= MAX_TEXT_FIT_CACHE && !self.fit_cache.contains_key(&key) {
            self.fit_cache.clear();
        }
        self.fit_cache.insert(
            key,
            (bits, q_max, middle, text.to_owned(), out.as_ref().to_owned()),
        );
        out
    }

    /// 命中/计算截断结果并直接返回缓存内的 `&str`（不 clone `String`，避免逐帧分配）。
    ///
    /// 调用方持有返回切片期间，不得再次借用同一个 `TextLayoutCache`（`RefCell` 运行时借用）；
    /// 适合在 `ui_text` 等不触碰缓存的立即绘制调用中使用。
    pub(crate) fn fit_cached<'a>(
        &'a mut self,
        frame: &mut Frame<'_>,
        size: f32,
        max: f32,
        middle: bool,
        text: &str,
    ) -> &'a str {
        self.fit_cached_impl(size, max, middle, text, || {
            let out = if middle {
                ellipsize(frame, text, size, max)
            } else {
                truncate_end(frame, text, size, max)
            };
            out.into_owned()
        })
    }

    /// [`Self::fit_cached`] 的纯缓存实现（`compute` 可注入，便于单测缓存命中不重复计算）。
    pub(in crate::view) fn fit_cached_impl<'a>(
        &'a mut self,
        size: f32,
        max: f32,
        middle: bool,
        text: &str,
        compute: impl FnOnce() -> String,
    ) -> &'a str {
        if text.is_empty() {
            return "";
        }
        let bits = size.to_bits();
        let q_max = Self::quantize_max(max);
        let key = Self::hash_fit(bits, q_max, middle, text);
        let hit = self.fit_cache.get(&key).is_some_and(
            |(k_bits, k_max, k_mid, k_text, _)| {
                *k_bits == bits && *k_max == q_max && *k_mid == middle && k_text == text
            },
        );
        if !hit {
            let out = compute();
            if self.fit_cache.len() >= MAX_TEXT_FIT_CACHE && !self.fit_cache.contains_key(&key) {
                self.fit_cache.clear();
            }
            self.fit_cache.insert(
                key,
                (bits, q_max, middle, text.to_owned(), out),
            );
        }
        self.fit_cache.get(&key).map_or("", |entry| entry.4.as_str())
    }
}

/// 缓存测量界面字体宽度（相同字号与文案复用结果，避免每帧 `harfrust` 整形）。
pub(in crate::view) fn measure_cached(
    app: &App,
    frame: &mut Frame<'_>,
    size: f32,
    text: &str,
) -> f32 {
    app.runtime_caches.render_cache.text_cache
        .borrow_mut()
        .measure_with(size, text, || frame.measure(Font::ui(size), text))
}

/// 缓存版末尾截断：超出 `max` 时截断末尾并接「…」。
pub(in crate::view) fn truncate_end_cached<'a>(
    app: &App,
    frame: &mut Frame<'_>,
    text: &'a str,
    size: f32,
    max: f32,
) -> Cow<'a, str> {
    app.runtime_caches.render_cache.text_cache
        .borrow_mut()
        .fit_with(size, max, false, text, || truncate_end(frame, text, size, max))
}

/// 缓存版中间省略：超出 `max` 时从中间省略并保留首尾。
pub(in crate::view) fn ellipsize_cached<'a>(
    app: &App,
    frame: &mut Frame<'_>,
    text: &'a str,
    size: f32,
    max: f32,
) -> Cow<'a, str> {
    app.runtime_caches.render_cache.text_cache
        .borrow_mut()
        .fit_with(size, max, true, text, || ellipsize(frame, text, size, max))
}

/// 把字号为 `size` 的界面文本截短到 `max`（逻辑像素）以内，超出时从末尾截断并接上「…」。
pub(in crate::view) fn truncate_end<'a>(
    frame: &mut Frame<'_>,
    text: &'a str,
    size: f32,
    max: f32,
) -> Cow<'a, str> {
    fit(frame, text, size, max, false)
}

/// 把字号为 `size` 的界面文本截短到 `max`（逻辑像素）以内，超出时从中间截断。
pub(in crate::view) fn ellipsize<'a>(
    frame: &mut Frame<'_>,
    text: &'a str,
    size: f32,
    max: f32,
) -> Cow<'a, str> {
    fit(frame, text, size, max, true)
}

pub(in crate::view) fn fit<'a>(
    frame: &mut Frame<'_>,
    text: &'a str,
    size: f32,
    max: f32,
    middle: bool,
) -> Cow<'a, str> {
    let font = Font::ui(size);
    if text.is_empty() || frame.measure(font, text) <= max {
        return Cow::Borrowed(text);
    }
    let offsets: Vec<usize> = text.grapheme_indices(true).map(|(i, _)| i).collect();
    let n = offsets.len();
    let limit = if middle { n.saturating_sub(1) } else { n };
    let byte = |i: usize| offsets.get(i).copied().unwrap_or(text.len());
    let mut buf = String::with_capacity(text.len().min(128) + 3);
    let build = |keep: usize, buf: &mut String| {
        buf.clear();
        let (head, tail) = if middle {
            (keep - keep / 2, keep / 2)
        } else {
            (keep, 0)
        };
        buf.push_str(text[..byte(head)].trim_end());
        buf.push('…');
        buf.push_str(&text[byte(n - tail)..]);
    };

    let (mut lo, mut hi) = (0usize, limit);
    while lo < hi {
        let mid = lo + (hi - lo).div_ceil(2);
        build(mid, &mut buf);
        if frame.measure(font, &buf) <= max {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    build(lo, &mut buf);
    Cow::Owned(buf)
}

/// 绘制横向渐隐：从 `rect` 一端的 `color` 渐变到另一端的透明。
pub(in crate::view) fn fade(frame: &mut Frame<'_>, rect: Rect, color: Color, opaque_left: bool) {
    let steps = rect.w.round().max(1.0) as usize;
    for i in 0..steps {
        let t = (i as f32 + 0.5) / steps as f32;
        let a = if opaque_left { 1.0 - t } else { t };
        let strip = Rect::new(rect.x + i as f32, rect.y, 1.0, rect.h);
        frame.rect(strip, color.alpha(color.a * a * a));
    }
}

/// 在 `x0..x1`（逻辑像素）、上沿为 `y` 处绘制波浪下划线（与 Winc `draw_curly_underline` 一致）。
pub(in crate::view) fn draw_curly_underline(
    frame: &mut Frame<'_>,
    (x0, x1): (f32, f32),
    y: f32,
    color: Color,
    clip: Rect,
) {
    const TEXT_LINE_WIDTH: f32 = 1.0;
    const CURLY_STEP: f32 = 2.0;
    let start = x0.max(clip.x);
    let end = x1.min(clip.right());
    let first = x0 + ((start - x0) / CURLY_STEP).floor() * CURLY_STEP;
    let wave: Vec<Stroke> = (0..)
        .map(|i| first + i as f32 * CURLY_STEP)
        .take_while(|&x| x < end)
        .map(|x| {
            let up = ((x - x0) / CURLY_STEP).round() as i64 % 2 == 0;
            let (a, b) = if up {
                (y + 1.5, y - 0.5)
            } else {
                (y - 0.5, y + 1.5)
            };
            Stroke::Line(x, a, (x + CURLY_STEP).min(x1), b)
        })
        .collect();
    frame.stroke(&wave, TEXT_LINE_WIDTH, color, clip);
}
