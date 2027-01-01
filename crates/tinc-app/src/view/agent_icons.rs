//! 6 套核心内置 AI Agent 官方图标解码、高质量降采样、缓存绘制，以及自定义 Agent 双字母徽标绘制。
//!
//! 图标数据由 `cargo xtask agent-icons` 显式以 64×64 预光栅化并无损压缩后入库
//! （纯单色图标用 RLE Alpha 掩码，官方彩色/渐变/滤镜图标用无头 QOI），
//! 普通构建与运行时零 `resvg` / 矢量引擎依赖。

use std::cell::RefCell;
use std::collections::HashMap;

use cpui_render::{Color, Frame, Rect};

use crate::agent::AgentKind;

include!("agent_icons_data.rs");

/// 解码缩放后 RGBA 图标缓存容量上限（防止主题/DPI 频繁切换导致内存无限增长）。
const RGBA_CACHE_CAP: usize = 256;

type RgbaIconCache = HashMap<(AgentKind, u32, [u8; 4]), Box<[u8]>>;

thread_local! {
    static RGBA_CACHE: RefCell<RgbaIconCache> = RefCell::new(HashMap::new());
}

/// 释放线程局部解码缩放后的 Agent RGBA 图标缓存（全部窗口进入隐藏/遮挡态时回收）。
pub(crate) fn clear_rgba_cache() {
    RGBA_CACHE.with(|cell| {
        let mut cache = cell.borrow_mut();
        cache.clear();
        cache.shrink_to_fit();
    });
}

/// 为原生菜单项光栅化指定 `AgentKind` 的预乘 RGBA 图标像素，返回 `(premultiplied_rgba, is_template)`。
///
/// 纯单色图标以黑色输出并标记 `is_template = true`，交由 macOS `AppKit` 在浅色/深色及高亮选中态自动着色；
/// 官方彩色与混合图标保留原色，`currentColor` 槽按当前菜单深浅色着色。
#[cfg(target_os = "macos")]
pub(crate) fn rasterize_menu_icon(kind: AgentKind, size: u32, dark: bool) -> (Vec<u8>, bool) {
    let is_template = matches!(icon_asset(kind), IconAsset::Mono(_));
    let rgba_color = if is_template {
        [0, 0, 0, 255]
    } else if dark {
        [242, 242, 247, 255]
    } else {
        [28, 28, 30, 255]
    };
    let mut rgba = render_icon_rgba(kind, size, rgba_color);
    let (pixels, _) = rgba.as_chunks_mut::<4>();
    for px in pixels {
        let a = u16::from(px[3]);
        px[0] = ((u16::from(px[0]) * a + 127) / 255) as u8;
        px[1] = ((u16::from(px[1]) * a + 127) / 255) as u8;
        px[2] = ((u16::from(px[2]) * a + 127) / 255) as u8;
    }
    (rgba, is_template)
}

/// 在零堆分配栈缓冲中提取自定义 Agent 名称的缩略徽标文字：
/// - 中文/非 ASCII 名称取首个字符（如 `代码助手` → `代`）；
/// - 多词 / 连字符 / 下划线 / 驼峰名称取前两段首字母大写（如 `My Agent` / `my-agent` / `MyAgent` → `MA`）；
/// - 单词英文取前两个字母（首大写次小写，如 `Forge` → `Fo`）；空或无字母数字时兜底 `AG`。
pub(crate) fn custom_agent_monogram<'a>(name: &str, buf: &'a mut [u8; 8]) -> &'a str {
    let mut chars = name
        .trim()
        .chars()
        .skip_while(|c| !c.is_alphanumeric());
    let Some(first) = chars.next() else {
        buf[..2].copy_from_slice(b"AG");
        return std::str::from_utf8(&buf[..2]).unwrap_or("AG");
    };
    if !first.is_ascii() {
        let len = first.encode_utf8(buf).len();
        return std::str::from_utf8(&buf[..len]).unwrap_or("AG");
    }

    let c0 = first.to_ascii_uppercase() as u8;
    let mut second_in_word: Option<u8> = None;
    let mut second_segment: Option<u8> = None;
    let mut saw_sep = false;
    let mut prev_lower = first.is_ascii_lowercase();

    for ch in chars {
        if !ch.is_ascii_alphanumeric() {
            saw_sep = true;
            prev_lower = false;
            continue;
        }
        if saw_sep {
            second_segment = Some(ch.to_ascii_uppercase() as u8);
            break;
        }
        if prev_lower && ch.is_ascii_uppercase() {
            second_segment = Some(ch as u8);
            break;
        }
        if second_in_word.is_none() {
            second_in_word = Some(ch.to_ascii_lowercase() as u8);
        }
        prev_lower = ch.is_ascii_lowercase();
    }

    buf[0] = c0;
    if let Some(c1) = second_segment.or(second_in_word) {
        buf[1] = c1;
        std::str::from_utf8(&buf[..2]).unwrap_or("AG")
    } else {
        std::str::from_utf8(&buf[..1]).unwrap_or("A")
    }
}

/// 为自定义 Agent 名称确定性选取适合白字反白的浓郁底色（对齐 `winc-theme::BADGES_LIGHT` 的 9 个彩色槽位）。
pub(crate) fn custom_agent_badge_rgb(name: &str) -> (u8, u8, u8) {
    const COLORS: [(u8, u8, u8); 9] = [
        (0xD9, 0x47, 0x5D),
        (0xDE, 0x73, 0x33),
        (0xB9, 0x86, 0x18),
        (0x3E, 0x9C, 0x58),
        (0x1F, 0x94, 0x8C),
        (0x2E, 0x86, 0xC7),
        (0x47, 0x67, 0xDB),
        (0x84, 0x54, 0xD4),
        (0xC1, 0x45, 0x96),
    ];
    let idx = crate::view::session_env_tint_index(name, COLORS.len());
    COLORS[idx]
}

/// 在 `rect` 内绘制自定义 Agent 的浓郁底色 + 白色双字母（中文单字）圆角徽标（零堆分配）。
pub(in crate::view) fn draw_custom_badge(
    frame: &mut Frame<'_>,
    app: &crate::app::TincApp,
    name: &str,
    rect: Rect,
    alpha: f32,
    clip: Rect,
) {
    let a = alpha.clamp(0.0, 1.0);
    let radius = (rect.w.min(rect.h) * 0.25).clamp(3.0, 4.5);
    let (r, g, b) = custom_agent_badge_rgb(name);
    let bg = Color {
        r: f32::from(r) / 255.0,
        g: f32::from(g) / 255.0,
        b: f32::from(b) / 255.0,
        a: 0.94 * a,
    };
    frame.rect_clipped(rect, radius, bg, clip);

    let mut buf = [0u8; 8];
    let monogram = custom_agent_monogram(name, &mut buf);
    let font_size = (rect.h * 0.56).clamp(7.5, 10.5);
    let tw = frame.measure(cpui_render::Font::ui(font_size), monogram);
    let tx = (rect.x + (rect.w - tw) * 0.5).round();
    super::label(
        frame,
        app,
        font_size,
        (tx, rect),
        monogram,
        Color::hex(0xFFFFFF).alpha(a),
        clip,
    );
}

/// 在 `rect` 内绘制指定 `AgentKind` 的图标（带像素尺寸与主题色级线程局部缓存）。
///
/// 对于包含 `currentColor` 的单色/混合图标，使用 `color` 的 RGB 动态着色；
/// 对于官方固定彩色/多色图标，保留原版色彩并统一应用 `color.a` 透明度。
pub(in crate::view) fn draw(
    frame: &mut Frame<'_>,
    kind: AgentKind,
    rect: Rect,
    color: Color,
    clip: Rect,
) {
    if rect
        .intersect(clip)
        .intersect(crate::view::damage_clip_rect(frame))
        .w
        <= 0.0
    {
        return;
    }
    let px = (rect.w.min(rect.h) * frame.scale()).round().max(1.0) as u32;
    let rgba_color = [
        (color.r * 255.0).round().clamp(0.0, 255.0) as u8,
        (color.g * 255.0).round().clamp(0.0, 255.0) as u8,
        (color.b * 255.0).round().clamp(0.0, 255.0) as u8,
        (color.a.clamp(0.0, 1.0) * 255.0).round().clamp(0.0, 255.0) as u8,
    ];
    let x = (rect.x + (rect.w - px as f32 / frame.scale()) / 2.0).round();
    let y = (rect.y + (rect.h - px as f32 / frame.scale()) / 2.0).round();
    with_cached_rgba(kind, px, rgba_color, |rgba| {
        frame.pixels((x, y), px, px, rgba, clip);
    });
}

fn with_cached_rgba<R>(
    kind: AgentKind,
    size: u32,
    rgba_color: [u8; 4],
    f: impl FnOnce(&[u8]) -> R,
) -> R {
    let asset = icon_asset(kind);
    let cache_color = match asset {
        IconAsset::Color(_) => [0, 0, 0, rgba_color[3]],
        IconAsset::Mono(_) | IconAsset::Hybrid { .. } => rgba_color,
    };
    let key = (kind, size, cache_color);
    RGBA_CACHE.with(|cell| {
        let mut cache = cell.borrow_mut();
        if !cache.contains_key(&key) {
            if cache.len() >= RGBA_CACHE_CAP {
                let mut drop_n = cache.len() / 2;
                cache.retain(|_, _| {
                    if drop_n > 0 {
                        drop_n -= 1;
                        false
                    } else {
                        true
                    }
                });
            }
            let rgba = render_icon_rgba(kind, size, rgba_color).into_boxed_slice();
            cache.insert(key, rgba);
        }
        f(&cache[&key])
    })
}

/// 将预光栅化资产解码并按预乘面积滤波缩放到 `size × size` 的直通 RGBA 像素缓冲。
fn render_icon_rgba(kind: AgentKind, size: u32, rgba_color: [u8; 4]) -> Vec<u8> {
    let src_n = (ICON_RASTER_SIZE * ICON_RASTER_SIZE) as usize;
    let [r, g, b, base_a_u8] = rgba_color;
    let src_rgba = match icon_asset(kind) {
        IconAsset::Mono(mono_rle) => {
            let alpha = decode_rle_alpha(mono_rle, src_n);
            let mut buf = vec![0u8; src_n * 4];
            for (i, &a) in alpha.iter().enumerate() {
                if a == 0 {
                    continue;
                }
                let off = i * 4;
                buf[off] = r;
                buf[off + 1] = g;
                buf[off + 2] = b;
                buf[off + 3] = a;
            }
            buf
        }
        IconAsset::Color(qoi) => decode_qoi_rgba(qoi, src_n),
        IconAsset::Hybrid { mono, color } => {
            let alpha = decode_rle_alpha(mono, src_n);
            let mut buf = decode_qoi_rgba(color, src_n);
            for (i, &ma) in alpha.iter().enumerate() {
                if ma == 0 {
                    continue;
                }
                let off = i * 4;
                if buf[off + 3] == 0 {
                    buf[off] = r;
                    buf[off + 1] = g;
                    buf[off + 2] = b;
                    buf[off + 3] = ma;
                } else {
                    // 极少数重叠边缘像素按源覆盖混合
                    let fa = f32::from(buf[off + 3]) / 255.0;
                    let ba = f32::from(ma) / 255.0;
                    let oa = fa + ba * (1.0 - fa);
                    if oa > 0.0 {
                        buf[off] = ((f32::from(buf[off]) * fa + f32::from(r) * ba * (1.0 - fa)) / oa)
                            .round()
                            .clamp(0.0, 255.0) as u8;
                        buf[off + 1] =
                            ((f32::from(buf[off + 1]) * fa + f32::from(g) * ba * (1.0 - fa)) / oa)
                                .round()
                                .clamp(0.0, 255.0) as u8;
                        buf[off + 2] =
                            ((f32::from(buf[off + 2]) * fa + f32::from(b) * ba * (1.0 - fa)) / oa)
                                .round()
                                .clamp(0.0, 255.0) as u8;
                        buf[off + 3] = (oa * 255.0).round().clamp(0.0, 255.0) as u8;
                    }
                }
            }
            buf
        }
    };

    resample_rgba_area(&src_rgba, ICON_RASTER_SIZE, size, base_a_u8)
}

fn decode_rle_alpha(data: &[u8], expected_len: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(expected_len);
    for pair in data.as_chunks::<2>().0 {
        let count = usize::from(pair[0]).min(expected_len.saturating_sub(out.len()));
        out.resize(out.len() + count, pair[1]);
        if out.len() >= expected_len {
            break;
        }
    }
    out.resize(expected_len, 0);
    out
}

fn qoi_hash(px: [u8; 4]) -> usize {
    (usize::from(px[0]) * 3
        + usize::from(px[1]) * 5
        + usize::from(px[2]) * 7
        + usize::from(px[3]) * 11)
        % 64
}

fn decode_qoi_rgba(data: &[u8], pixel_count: usize) -> Vec<u8> {
    let mut out = vec![0u8; pixel_count * 4];
    let mut index = [[0u8; 4]; 64];
    let mut px = [0u8, 0, 0, 255];
    let mut pos = 0usize;
    let mut out_px = 0usize;

    while out_px < pixel_count && pos < data.len() {
        let b1 = data[pos];
        pos += 1;
        if b1 == 0xFF {
            if pos + 4 > data.len() {
                break;
            }
            px = [data[pos], data[pos + 1], data[pos + 2], data[pos + 3]];
            pos += 4;
            index[qoi_hash(px)] = px;
            out[out_px * 4..out_px * 4 + 4].copy_from_slice(&px);
            out_px += 1;
        } else if b1 == 0xFE {
            if pos + 3 > data.len() {
                break;
            }
            px[0] = data[pos];
            px[1] = data[pos + 1];
            px[2] = data[pos + 2];
            pos += 3;
            index[qoi_hash(px)] = px;
            out[out_px * 4..out_px * 4 + 4].copy_from_slice(&px);
            out_px += 1;
        } else if b1 >= 0xC0 {
            let run = usize::from((b1 & 0x3F) + 1);
            for _ in 0..run {
                if out_px >= pixel_count {
                    break;
                }
                out[out_px * 4..out_px * 4 + 4].copy_from_slice(&px);
                out_px += 1;
            }
        } else if b1 < 0x40 {
            px = index[usize::from(b1)];
            out[out_px * 4..out_px * 4 + 4].copy_from_slice(&px);
            out_px += 1;
        } else if b1 < 0x80 {
            let dr = ((b1 >> 4) & 0x03).wrapping_sub(2);
            let dg = ((b1 >> 2) & 0x03).wrapping_sub(2);
            let db = (b1 & 0x03).wrapping_sub(2);
            px[0] = px[0].wrapping_add(dr);
            px[1] = px[1].wrapping_add(dg);
            px[2] = px[2].wrapping_add(db);
            index[qoi_hash(px)] = px;
            out[out_px * 4..out_px * 4 + 4].copy_from_slice(&px);
            out_px += 1;
        } else {
            if pos >= data.len() {
                break;
            }
            let b2 = data[pos];
            pos += 1;
            let vg = (b1 & 0x3F).wrapping_sub(32);
            let dr = vg.wrapping_add(((b2 >> 4) & 0x0F).wrapping_sub(8));
            let db = vg.wrapping_add((b2 & 0x0F).wrapping_sub(8));
            px[0] = px[0].wrapping_add(dr);
            px[1] = px[1].wrapping_add(vg);
            px[2] = px[2].wrapping_add(db);
            index[qoi_hash(px)] = px;
            out[out_px * 4..out_px * 4 + 4].copy_from_slice(&px);
            out_px += 1;
        }
    }
    out
}

/// 预乘 Alpha 面积滤波缩放（降采样无暗边锯齿，输出直通 RGBA 供 `Frame::pixels` 使用）。
fn resample_rgba_area(src: &[u8], src_size: u32, dst_size: u32, base_a_u8: u8) -> Vec<u8> {
    let dst_n = dst_size as usize;
    let src_n = src_size as usize;
    let base_a = f32::from(base_a_u8) / 255.0;

    if dst_size == src_size {
        if base_a_u8 == 255 {
            return src.to_vec();
        }
        let mut out = src.to_vec();
        for px in out.as_chunks_mut::<4>().0 {
            px[3] = (f32::from(px[3]) * base_a).round().clamp(0.0, 255.0) as u8;
        }
        return out;
    }

    let mut out = vec![0u8; dst_n * dst_n * 4];
    let scale = src_size as f32 / dst_size as f32;

    for dy in 0..dst_n {
        let sy0 = dy as f32 * scale;
        let sy1 = ((dy + 1) as f32 * scale).min(src_size as f32);
        let y_start = sy0.floor() as usize;
        let y_end = (sy1.ceil() as usize).min(src_n);

        for dx in 0..dst_n {
            let sx0 = dx as f32 * scale;
            let sx1 = ((dx + 1) as f32 * scale).min(src_size as f32);
            let x_start = sx0.floor() as usize;
            let x_end = (sx1.ceil() as usize).min(src_n);

            let mut sum_r = 0.0f32;
            let mut sum_g = 0.0f32;
            let mut sum_b = 0.0f32;
            let mut sum_a = 0.0f32;
            let mut sum_w = 0.0f32;

            for sy in y_start..y_end {
                let wy = ((sy + 1) as f32).min(sy1) - (sy as f32).max(sy0);
                if wy <= 0.0 {
                    continue;
                }
                let row_off = sy * src_n;
                for sx in x_start..x_end {
                    let wx = ((sx + 1) as f32).min(sx1) - (sx as f32).max(sx0);
                    let w = wx * wy;
                    if w <= 0.0 {
                        continue;
                    }
                    sum_w += w;
                    let off = (row_off + sx) * 4;
                    let a = f32::from(src[off + 3]) / 255.0;
                    if a > 0.0 {
                        let wa = w * a;
                        sum_r += f32::from(src[off]) * wa;
                        sum_g += f32::from(src[off + 1]) * wa;
                        sum_b += f32::from(src[off + 2]) * wa;
                        sum_a += wa;
                    }
                }
            }

            if sum_a > 1e-6 && sum_w > 0.0 {
                let off = (dy * dst_n + dx) * 4;
                out[off] = (sum_r / sum_a).round().clamp(0.0, 255.0) as u8;
                out[off + 1] = (sum_g / sum_a).round().clamp(0.0, 255.0) as u8;
                out[off + 2] = (sum_b / sum_a).round().clamp(0.0, 255.0) as u8;
                out[off + 3] =
                    ((sum_a / sum_w) * 255.0 * base_a).round().clamp(0.0, 255.0) as u8;
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_agent_svgs_rasterize_cleanly() {
        let size = 28u32;
        let total = (size * size) as usize;
        let theme_fg = [0x33, 0x41, 0x55, 0xFF];
        for kind in AgentKind::ALL {
            let rgba = render_icon_rgba(kind, size, theme_fg);
            assert_eq!(rgba.len(), total * 4, "{kind:?} rgba size mismatch");
            let lit = rgba.as_chunks::<4>().0.iter().filter(|px| px[3] > 0).count();
            assert!(
                lit >= total / 20 && lit <= total,
                "{kind:?} unexpected coverage: {lit}/{total}"
            );
            // 确保圆角底图标（如 Kiro / Aider）不是纯单色实心块
            if lit > total * 9 / 10 {
                let first = &rgba[0..4];
                let has_contrast = rgba.as_chunks::<4>().0.iter().any(|px| {
                    px[3] > 128 && (px[0] != first[0] || px[1] != first[1] || px[2] != first[2])
                });
                assert!(has_contrast, "{kind:?} expected interior detail");
            }
        }
    }

    #[test]
    fn multicolor_svgs_preserve_official_colors() {
        let size = 32u32;
        let theme_fg = [0x11, 0x11, 0x11, 0xFF];
        for kind in [AgentKind::Claude, AgentKind::Agy, AgentKind::Kimi] {
            let rgba = render_icon_rgba(kind, size, theme_fg);
            let has_chroma = rgba
                .as_chunks::<4>()
                .0
                .iter()
                .any(|px| px[3] > 64 && (px[0] != px[1] || px[1] != px[2]));
            assert!(has_chroma, "{kind:?} expected chromatic official pixels");
        }
    }

    #[test]
    fn thread_local_rgba_cache_reuses_buffer_and_dedupes_color_icon_rgb() {
        let first_ptr =
            with_cached_rgba(AgentKind::Claude, 24, [0x11, 0x22, 0x33, 0xFF], |buf| {
                assert_eq!(buf.len(), 24 * 24 * 4);
                buf.as_ptr()
            });
        // 官方彩色图标不依赖主题 RGB，不同 RGB 但相同 Alpha 应命中同一份缓存缓冲。
        let second_ptr =
            with_cached_rgba(AgentKind::Claude, 24, [0xAA, 0xBB, 0xCC, 0xFF], |buf| {
                buf.as_ptr()
            });
        assert_eq!(first_ptr, second_ptr);
    }

    #[test]
    fn custom_agent_monogram_extracts_two_letters_or_single_cjk() {
        let mut buf = [0u8; 8];
        assert_eq!(custom_agent_monogram("Forge", &mut buf), "Fo");
        assert_eq!(custom_agent_monogram("My Agent", &mut buf), "MA");
        assert_eq!(custom_agent_monogram("my-agent", &mut buf), "MA");
        assert_eq!(custom_agent_monogram("MyAgent", &mut buf), "MA");
        assert_eq!(custom_agent_monogram("x", &mut buf), "X");
        assert_eq!(custom_agent_monogram("代码助手", &mut buf), "代");
        assert_eq!(custom_agent_monogram("   ", &mut buf), "AG");
    }

    #[test]
    fn custom_agent_badge_rgb_is_deterministic_and_case_insensitive() {
        assert_eq!(custom_agent_badge_rgb("Killi"), custom_agent_badge_rgb("killi"));
        assert_eq!(custom_agent_badge_rgb("Forge"), custom_agent_badge_rgb("FORGE"));
    }
}
