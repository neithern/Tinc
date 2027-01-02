//! 终端内联图片（Kitty 图形协议）的解码、LRU 缓存与放置状态。
//!
//! 像素解码复用 `winc_preview::image`，单个终端标签的图片位图总内存受 [`MAX_TAB_IMAGE_BYTES`]
//! 限制；滚出回滚缓冲、收到 `a=d` 或清屏时立即释放不再被引用的位图。缩小绘制时惰性生成的
//! 缩略图、`cpui-render` 预准备位图与 Kitty 裁剪缓存均计入同一上限，超限时优先释放派生缓存。

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use cpui_render::Bitmap;
use winc_preview::image::Pixels;
use winc_pty::protocol::{GraphicsEvent, ImageDelete, ImageFormat, ImagePlacement};
use winc_pty::term::placeholder::{ImageRun, MAX_PLACEMENTS, VirtualPlacements};

/// 单个终端标签最多保留的解码后位图字节数（16 MiB，含缩略图）。
const MAX_TAB_IMAGE_BYTES: usize = 16 << 20;
/// 单张图片解压后的最大原始字节数（64 MiB）。
const MAX_INFLATED_BYTES: usize = 64 << 20;
/// 终端内联图片解码后保留的最大边长（像素）：终端面板尺寸远小于整屏图片预览，1600 可将 4K 图峰值内存降约 60%。
const MAX_EDGE: u32 = 1600;
/// 单个预准备 Bitmap 缓存项（crop 或放大绘制源）的最大字节数；超过时回退临时数据路径，避免单图缓存峰值过大。
const MAX_CACHED_BITMAP_BYTES: usize = 4 << 20;

/// 裁剪区域键（基于当前缩略/解码后的像素坐标）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct CropKey {
    cx: u32,
    cy: u32,
    cw: u32,
    ch: u32,
}

/// 解码后缓存的终端图片。
pub(crate) struct TermImage {
    /// RGBA8 位图（不预乘 alpha）。
    pub pixels: Pixels,
    /// 原始图片像素宽高（解码时可能按 [`MAX_EDGE`] 等比缩小）。
    pub original: (u32, u32),
    /// 缩小绘制时按面积平均缓存的一份位图（仅当目标尺寸小于原图时填充，避免最近邻锯齿）。
    scaled: RefCell<Option<Pixels>>,
    /// 放大/非整尺寸绘制时预准备的原始位图，复用 cpui 的行覆盖缓存。
    prepared_original: RefCell<Option<Bitmap>>,
    /// Kitty placement 裁剪子图的预准备 Bitmap 缓存，避免每帧重建裁剪缓冲。
    crop: RefCell<Option<(CropKey, Bitmap)>>,
    /// 最近使用计数，用于 LRU 淘汰。
    used: u64,
    /// 所属标签页的图片总内存计数（原始位图 + 派生缓存，缓存准入与淘汰共用）。
    memory: Rc<Cell<usize>>,
}

impl TermImage {
    /// 返回适配物理像素尺寸的绘制源：两边都不大于原图时按面积平均缓存缩略图，
    /// 否则直接使用原图；原图需要非整尺寸/放大绘制时附带预准备的 [`Bitmap`]。
    pub(crate) fn blit_scaled<R>(
        &self,
        phys_w: u32,
        phys_h: u32,
        draw: impl FnOnce(&Pixels, Option<&Bitmap>) -> R,
    ) -> R {
        let (w, h) = (self.pixels.width, self.pixels.height);
        if phys_w <= w && phys_h <= h && (phys_w, phys_h) != (w, h) {
            let mut slot = self.scaled.borrow_mut();
            let hit = slot
                .as_ref()
                .is_some_and(|p| p.width == phys_w && p.height == phys_h);
            if hit && let Some(cached) = slot.as_ref() {
                return draw(cached, None);
            }
            let resized = winc_preview::image::resize(&self.pixels, phys_w, phys_h);
            let old_bytes = slot.as_ref().map_or(0, |p| p.rgba.len());
            let new_bytes = resized.rgba.len();
            if self.cache_fits(old_bytes, new_bytes) {
                *slot = Some(resized);
                self.memory.set(
                    self.memory
                        .get()
                        .saturating_sub(old_bytes)
                        .saturating_add(new_bytes),
                );
                let cached = slot.as_ref().expect("just cached scaled bitmap");
                return draw(cached, None);
            }
            drop(slot);
            return draw(&resized, None);
        }
        if phys_w == w && phys_h == h {
            return draw(&self.pixels, None);
        }
        let mut slot = self.prepared_original.borrow_mut();
        if slot.is_none() && self.pixels.rgba.len() <= MAX_CACHED_BITMAP_BYTES {
            let new_bytes = self.pixels.rgba.len();
            if self.cache_fits(0, new_bytes)
                && let Some(bitmap) = Bitmap::from_rgba(w, h, &self.pixels.rgba)
            {
                *slot = Some(bitmap);
                self.memory
                    .set(self.memory.get().saturating_add(new_bytes));
            }
        }
        draw(&self.pixels, slot.as_ref())
    }

    /// 使用/创建裁剪区域的预准备 Bitmap 绘制；裁剪过大或无效时返回 `false`，调用方回退临时裁剪缓冲。
    pub(crate) fn draw_crop(
        &self,
        cx: u32,
        cy: u32,
        cw: u32,
        ch: u32,
        draw: impl FnOnce(&Bitmap),
    ) -> bool {
        let Some(pixels_bytes) = (cw as usize)
            .checked_mul(ch as usize)
            .and_then(|n| n.checked_mul(4))
        else {
            return false;
        };
        if pixels_bytes == 0 || pixels_bytes > MAX_CACHED_BITMAP_BYTES {
            return false;
        }
        if cx.saturating_add(cw) > self.pixels.width
            || cy.saturating_add(ch) > self.pixels.height
        {
            return false;
        }
        let key = CropKey { cx, cy, cw, ch };
        let mut slot = self.crop.borrow_mut();
        if slot.as_ref().map(|(k, _)| *k) != Some(key) {
            let mut old_bytes = slot.as_ref().map_or(0, |(_, bitmap)| bitmap_bytes(bitmap));
            if !self.cache_fits(old_bytes, pixels_bytes) {
                if !self.cache_fits(0, pixels_bytes) {
                    return false;
                }
                *slot = None;
                self.memory
                    .set(self.memory.get().saturating_sub(old_bytes));
                old_bytes = 0;
            }
            let stride = self.pixels.width as usize * 4;
            let row_bytes = cw as usize * 4;
            let mut buffer = Vec::with_capacity(pixels_bytes);
            for row in cy..cy + ch {
                let start = row as usize * stride + cx as usize * 4;
                buffer.extend_from_slice(&self.pixels.rgba[start..start + row_bytes]);
            }
            let Some(bitmap) = Bitmap::from_rgba(cw, ch, &buffer) else {
                return false;
            };
            *slot = Some((key, bitmap));
            self.memory.set(
                self.memory
                    .get()
                    .saturating_sub(old_bytes)
                    .saturating_add(pixels_bytes),
            );
        }
        if let Some((_, bitmap)) = slot.as_ref() {
            draw(bitmap);
            true
        } else {
            false
        }
    }

    /// 当前总内存预算是否容许以 `new_bytes` 替换当前这项的 `old_bytes` 缓存。
    fn cache_fits(&self, old_bytes: usize, new_bytes: usize) -> bool {
        self.memory
            .get()
            .saturating_sub(old_bytes)
            .saturating_add(new_bytes)
            <= MAX_TAB_IMAGE_BYTES
    }

    /// 当前所有派生位图缓存占用的字节数（缩略图、裁剪 Bitmap、放大绘制源）。
    fn cache_bytes(&self) -> usize {
        let scaled = self.scaled.borrow().as_ref().map_or(0, |p| p.rgba.len());
        let prepared = self
            .prepared_original
            .borrow()
            .as_ref()
            .map_or(0, bitmap_bytes);
        let crop = self
            .crop
            .borrow()
            .as_ref()
            .map_or(0, |(_, bitmap)| bitmap_bytes(bitmap));
        scaled + prepared + crop
    }

    /// 释放缩略图、裁剪和放大绘制源缓存，返回释放的字节数。
    fn drop_caches(&self) -> usize {
        let freed = self.cache_bytes();
        *self.scaled.borrow_mut() = None;
        *self.prepared_original.borrow_mut() = None;
        *self.crop.borrow_mut() = None;
        self.memory.set(self.memory.get().saturating_sub(freed));
        freed
    }
}

impl Drop for TermImage {
    fn drop(&mut self) {
        let total = self.pixels.rgba.len() + self.cache_bytes();
        self.memory.set(self.memory.get().saturating_sub(total));
    }
}

fn bitmap_bytes(bitmap: &Bitmap) -> usize {
    let (w, h) = bitmap.size();
    (w as usize)
        .saturating_mul(h as usize)
        .saturating_mul(4)
}

/// 一个终端标签的图片与放置状态。
#[derive(Default)]
pub(crate) struct TermImages {
    images: HashMap<u32, TermImage>,
    placements: Vec<ImagePlacement>,
    virtuals: VirtualPlacements,
    /// `images` 中原始解码位图占用的字节总数（用于原图 LRU 淘汰；含缓存的总额由 `memory` 维护）。
    bytes: usize,
    clock: u64,
    /// 单标签图片总内存（原始位图 + 派生缓存），由所有 [`TermImage`] 共享更新。
    memory: Rc<Cell<usize>>,
}

impl TermImages {
    /// 是否有锚定到行号的普通放置。
    pub(crate) fn has_anchored(&self) -> bool {
        !self.placements.is_empty()
    }

    /// 当前是否没有任何放置（普通或虚拟）。
    pub(crate) fn is_empty(&self) -> bool {
        self.placements.is_empty() && self.virtuals.is_empty()
    }

    /// 按占位格查找图片，未登记虚拟放置时不读取行内容。
    pub(crate) fn image_runs(
        &self,
        line: &winc_pty::Line,
        mut draw: impl FnMut(ImageRun, &ImagePlacement, &TermImage),
    ) {
        if self.virtuals.is_empty() {
            return;
        }
        line.image_runs(|run| {
            if let Some(p) = run.placement(&self.virtuals)
                && let Some(img) = self.images.get(&p.image_id)
            {
                draw(run, p, img);
            }
        });
    }

    /// 处理一条来自 `winc-pty` 的图形协议事件。
    pub(crate) fn apply(&mut self, event: GraphicsEvent) {
        match event {
            GraphicsEvent::Transmit {
                id,
                format,
                compressed,
                width,
                height,
                data,
                placement,
            } => {
                if let Some((pixels, original)) =
                    decode_image(format, compressed, width, height, &data)
                {
                    self.insert_image(id, pixels, original);
                    if let Some(p) = placement {
                        self.insert_placement(p, false);
                    }
                }
            }
            GraphicsEvent::Place(p) => self.insert_placement(p, false),
            GraphicsEvent::Virtual(p) => self.insert_placement(p, true),
            GraphicsEvent::Delete(del) => self.delete(del),
        }
        self.enforce_cache_budget();
    }

    /// 回滚缓冲头部前进到 `oldest_line` 后，淘汰已完全滚出历史的主屏放置和因此不再被引用的
    /// 位图。
    pub(crate) fn prune_history(&mut self, oldest_line: u64) {
        if self.placements.is_empty() {
            return;
        }
        let removed: Vec<_> = self
            .placements
            .extract_if(.., |p| {
                !p.alt && p.line.saturating_add(u64::from(p.rows.max(1))) <= oldest_line
            })
            .map(|p| p.image_id)
            .collect();
        self.prune_ids(&removed);
        self.enforce_cache_budget();
    }

    /// 按 `z` 升序遍历当前屏幕（`alt`）且匹配 `below_text` 层级的有效放置，零堆分配。
    pub(crate) fn iter_visible(
        &self,
        alt: bool,
        below_text: bool,
    ) -> impl Iterator<Item = (&ImagePlacement, &TermImage)> {
        self.placements
            .iter()
            .filter(move |p| p.alt == alt && (p.z < 0) == below_text)
            .filter_map(|p| self.images.get(&p.image_id).map(|img| (p, img)))
    }

    fn tick(&mut self) -> u64 {
        self.clock = self.clock.wrapping_add(1);
        self.clock
    }

    /// 当前单标签图片总内存：原始位图 + 缩略图/裁剪/放大预准备位图。
    fn total_bytes(&self) -> usize {
        self.memory.get()
    }

    fn insert_image(&mut self, id: u32, pixels: Pixels, original: (u32, u32)) {
        let used = self.tick();
        let added = pixels.rgba.len();
        if let Some(old) = self.images.remove(&id) {
            self.bytes = self.bytes.saturating_sub(old.pixels.rgba.len());
            self.virtuals.retain(|&(i, _), _| i != id);
            // old 在作用域结束时 Drop，会同时扣减其原图与派生缓存占用。
        }
        self.bytes = self.bytes.saturating_add(added);
        self.memory.set(self.memory.get().saturating_add(added));
        self.images.insert(
            id,
            TermImage {
                pixels,
                original,
                scaled: RefCell::new(None),
                prepared_original: RefCell::new(None),
                crop: RefCell::new(None),
                used,
                memory: Rc::clone(&self.memory),
            },
        );
        self.evict_lru(id);
    }

    fn insert_placement(&mut self, placement: ImagePlacement, virtual_placement: bool) {
        let used = self.tick();
        let Some(img) = self.images.get_mut(&placement.image_id) else {
            return;
        };
        img.used = used;
        let pair = (placement.image_id, placement.placement_id);
        if placement.placement_id != 0 {
            self.placements.retain(|p| {
                !(p.image_id == placement.image_id && p.placement_id == placement.placement_id)
            });
        }
        if virtual_placement {
            self.virtuals.insert(pair, placement);
        } else {
            if placement.placement_id != 0 {
                self.virtuals.remove(&pair);
            }
            let pos = self.placements.partition_point(|p| p.z <= placement.z);
            self.placements.insert(pos, placement);
        }
        if self.placements.len() + self.virtuals.len() > MAX_PLACEMENTS {
            let removed = if self.placements.is_empty() || !virtual_placement && !self.virtuals.is_empty() {
                self.virtuals.pop_first().map(|(_, p)| p)
            } else {
                (!self.placements.is_empty()).then(|| self.placements.remove(0))
            };
            if let Some(p) = removed {
                self.prune_ids(&[p.image_id]);
            }
        }
    }

    fn delete(&mut self, del: ImageDelete) {
        let mut affected = Vec::new();
        let mut retain = |keep: &mut dyn FnMut(&ImagePlacement) -> bool| {
            self.placements.retain(|p| {
                let ok = keep(p);
                if !ok {
                    affected.push(p.image_id);
                }
                ok
            });
        };
        match del {
            ImageDelete::Virtual {
                id,
                placement_id,
                free,
            } => {
                self.virtuals.remove(&(id, placement_id));
                if free {
                    self.prune_ids(&[id]);
                }
            }
            ImageDelete::All { alt, free } => {
                self.virtuals.clear();
                retain(&mut |p| p.alt != alt);
                if free {
                    // 按 Kitty 规范，`d=A` 释放全部已无放置引用的图片数据。
                    self.prune_unreferenced();
                }
            }
            ImageDelete::ById {
                id,
                placement_id,
                free,
            } => {
                self.virtuals
                    .retain(|&(i, p), _| i != id || (placement_id != 0 && placement_id != p));
                retain(&mut |p| {
                    !(p.image_id == id && (placement_id == 0 || p.placement_id == placement_id))
                });
                if free {
                    affected.push(id);
                    self.prune_ids(&affected);
                }
            }
            ImageDelete::AtCursor {
                alt,
                line,
                col,
                free,
            } => {
                retain(&mut |p| !covers_cell(p, alt, line, col));
                if free {
                    self.prune_ids(&affected);
                }
            }
            ImageDelete::AtCell {
                alt,
                line,
                col,
                z,
                free,
            } => {
                retain(&mut |p| {
                    !(covers_cell(p, alt, line, col) && z.is_none_or(|target| p.z == target))
                });
                if free {
                    self.prune_ids(&affected);
                }
            }
            ImageDelete::ByCol { alt, col, free } => {
                retain(&mut |p| !covers_col(p, alt, col));
                if free {
                    self.prune_ids(&affected);
                }
            }
            ImageDelete::ByRow { alt, line, free } => {
                retain(&mut |p| !covers_row(p, alt, line));
                if free {
                    self.prune_ids(&affected);
                }
            }
            ImageDelete::ByZ { alt, z, free } => {
                retain(&mut |p| !(p.alt == alt && p.z == z));
                if free {
                    self.prune_ids(&affected);
                }
            }
            ImageDelete::ClearScreen { alt } => {
                retain(&mut |p| p.alt != alt);
                self.prune_ids(&affected);
            }
        }
    }

    /// 只回收 `ids` 中已经没有任何放置引用的图片，不影响其他通过 `a=t` 预加载的图片。
    fn prune_ids(&mut self, ids: &[u32]) {
        for &id in ids {
            if self
                .virtuals
                .range((id, 0)..=(id, u32::MAX))
                .next()
                .is_none()
                && !self.placements.iter().any(|p| p.image_id == id)
                && let Some(removed) = self.images.remove(&id)
            {
                self.bytes = self.bytes.saturating_sub(removed.pixels.rgba.len());
            }
        }
    }

    /// 派生缓存超出预算时按最近最少使用顺序清理派生缓存，优先保留原始位图与放置。
    fn enforce_cache_budget(&mut self) {
        while self.total_bytes() > MAX_TAB_IMAGE_BYTES {
            let Some(oldest_id) = self
                .images
                .iter()
                .filter(|(_, img)| img.cache_bytes() > 0)
                .min_by_key(|(_, img)| img.used)
                .map(|(&id, _)| id)
            else {
                break;
            };
            if let Some(img) = self.images.get(&oldest_id) {
                let _ = img.drop_caches();
            }
        }
    }

    fn evict_lru(&mut self, keep: u32) {
        self.enforce_cache_budget();
        while self.bytes > MAX_TAB_IMAGE_BYTES && self.images.len() > 1 {
            let Some((&oldest_id, _)) = self
                .images
                .iter()
                .filter(|&(&id, _)| id != keep)
                .min_by_key(|(_, img)| img.used)
            else {
                break;
            };
            if let Some(removed) = self.images.remove(&oldest_id) {
                self.bytes = self.bytes.saturating_sub(removed.pixels.rgba.len());
                self.placements.retain(|p| p.image_id != oldest_id);
                self.virtuals.retain(|&(id, _), _| id != oldest_id);
            }
        }
        // 原始位图本身超限时，释放所有图片的派生缓存（不影响原图显示，下次绘制时按需重建）。
        self.enforce_cache_budget();
    }

    fn prune_unreferenced(&mut self) {
        let mut live = std::collections::HashSet::with_capacity(self.placements.len());
        for p in self.placements.iter().chain(self.virtuals.values()) {
            live.insert(p.image_id);
        }
        self.images.retain(|id, img| {
            let keep = live.contains(id);
            if !keep {
                self.bytes = self.bytes.saturating_sub(img.pixels.rgba.len());
            }
            keep
        });
    }
}

fn covers_row(p: &ImagePlacement, alt: bool, line: u64) -> bool {
    p.alt == alt && line >= p.line && line < p.line.saturating_add(u64::from(p.rows.max(1)))
}

fn covers_col(p: &ImagePlacement, alt: bool, col: u16) -> bool {
    p.alt == alt && col >= p.col && col < p.col.saturating_add(p.cols.max(1))
}

fn covers_cell(p: &ImagePlacement, alt: bool, line: u64, col: u16) -> bool {
    covers_row(p, alt, line) && covers_col(p, alt, col)
}

fn decode_image(
    format: ImageFormat,
    compressed: bool,
    width: u32,
    height: u32,
    data: &[u8],
) -> Option<(Pixels, (u32, u32))> {
    let owned;
    let raw = if compressed {
        owned = winc_preview::image::inflate_zlib(data, MAX_INFLATED_BYTES).ok()?;
        &owned[..]
    } else {
        data
    };

    match format {
        ImageFormat::Png => {
            let pixels = winc_preview::image::decode_bytes(raw).ok()?;
            let orig = (pixels.width, pixels.height);
            Some((shrink_if_needed(pixels), orig))
        }
        ImageFormat::Rgba => {
            let count = usize::try_from(u64::from(width).checked_mul(u64::from(height))?).ok()?;
            let expected = count.checked_mul(4)?;
            if count == 0 || expected > MAX_INFLATED_BYTES || raw.len() < expected {
                return None;
            }
            let pixels = Pixels {
                width,
                height,
                rgba: raw[..expected].to_vec(),
            };
            Some((shrink_if_needed(pixels), (width, height)))
        }
        ImageFormat::Rgb => {
            let count = usize::try_from(u64::from(width).checked_mul(u64::from(height))?).ok()?;
            let expected = count.checked_mul(3)?;
            if count == 0 || count.checked_mul(4)? > MAX_INFLATED_BYTES || raw.len() < expected {
                return None;
            }
            let mut rgba = Vec::with_capacity(count * 4);
            for &[r, g, b] in raw[..expected].as_chunks::<3>().0 {
                rgba.extend_from_slice(&[r, g, b, 255]);
            }
            let pixels = Pixels {
                width,
                height,
                rgba,
            };
            Some((shrink_if_needed(pixels), (width, height)))
        }
    }
}

fn shrink_if_needed(pixels: Pixels) -> Pixels {
    let long = pixels.width.max(pixels.height);
    if long <= MAX_EDGE {
        return pixels;
    }
    let scale = f64::from(MAX_EDGE) / f64::from(long);
    let w = (f64::from(pixels.width) * scale).round().max(1.0) as u32;
    let h = (f64::from(pixels.height) * scale).round().max(1.0) as u32;
    winc_preview::image::resize(&pixels, w, h)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_pixels(width: u32, height: u32) -> Pixels {
        Pixels {
            width,
            height,
            rgba: vec![255; width as usize * height as usize * 4],
        }
    }

    fn test_image(width: u32, height: u32) -> TermImage {
        let pixels = test_pixels(width, height);
        let bytes = pixels.rgba.len();
        TermImage {
            pixels,
            original: (width, height),
            scaled: RefCell::new(None),
            prepared_original: RefCell::new(None),
            crop: RefCell::new(None),
            used: 0,
            memory: Rc::new(Cell::new(bytes)),
        }
    }

    #[test]
    fn virtual_placements_are_looked_up_from_placeholder_cells() {
        use winc_pty::protocol::{Color, Line, Run, Style};
        use winc_pty::term::placeholder::PLACEHOLDER;

        let mut images = TermImages::default();
        images.insert_image(1, test_pixels(4, 4), (4, 4));
        images.insert_placement(
            ImagePlacement {
                image_id: 1,
                placement_id: 2,
                alt: false,
                line: 0,
                col: 0,
                cols: 2,
                rows: 2,
                fit_cells: true,
                src_x: 0,
                src_y: 0,
                src_w: 0,
                src_h: 0,
                cell_x: 0,
                cell_y: 0,
                z: 0,
            },
            true,
        );
        assert!(!images.has_anchored());
        assert!(!images.is_empty());
        let line = Line {
            text: PLACEHOLDER.to_string(),
            runs: vec![Run {
                start: 0,
                style: Style {
                    fg: Color::Indexed(1),
                    underline_color: Color::Indexed(2),
                    ..Style::default()
                },
            }],
            ..Line::default()
        };
        let mut seen = Vec::new();
        images.image_runs(&line, |run, p, _| {
            seen.push((run.start, run.len, p.image_id, p.placement_id));
        });
        assert_eq!(seen, [(0, 1, 1, 2)]);
    }

    #[test]
    fn crop_bitmap_cache_reuses_same_rect_and_invalidates_on_change() {
        let img = test_image(4, 4);
        assert_eq!(img.cache_bytes(), 0);

        let mut drawn = 0;
        assert!(img.draw_crop(1, 1, 2, 2, |bitmap| {
            assert_eq!(bitmap.size(), (2, 2));
            drawn += 1;
        }));
        assert_eq!(drawn, 1);
        assert_eq!(img.cache_bytes(), 2 * 2 * 4);

        assert!(img.draw_crop(1, 1, 2, 2, |bitmap| {
            assert_eq!(bitmap.size(), (2, 2));
            drawn += 1;
        }));
        assert_eq!(drawn, 2);
        assert_eq!(img.cache_bytes(), 2 * 2 * 4);

        assert!(img.draw_crop(0, 0, 3, 3, |bitmap| {
            assert_eq!(bitmap.size(), (3, 3));
        }));
        assert_eq!(img.cache_bytes(), 3 * 3 * 4);

        // 越界裁剪不缓存，交由调用方回退临时缓冲路径
        assert!(!img.draw_crop(3, 3, 2, 2, |_| {}));
        assert_eq!(img.cache_bytes(), 3 * 3 * 4);

        assert!(img.drop_caches() > 0);
        assert_eq!(img.cache_bytes(), 0);
    }

    #[test]
    fn scaled_draw_caches_prepared_bitmap_only_when_scaling_original() {
        let img = test_image(2, 2);
        let mut saw_prepared = false;
        let mut size = (0, 0);
        img.blit_scaled(4, 4, |src, bitmap| {
            assert_eq!(src.width, 2);
            saw_prepared = bitmap.is_some();
            size = bitmap.map(Bitmap::size).unwrap_or_default();
        });
        assert!(saw_prepared);
        assert_eq!(size, (2, 2));
        assert_eq!(img.cache_bytes(), 2 * 2 * 4);

        // 向下缩小走面积平均缩略图路径，不创建 bitmap
        let mut scaled_size = (0, 0);
        img.blit_scaled(1, 1, |src, bitmap| {
            assert!(bitmap.is_none());
            scaled_size = (src.width, src.height);
        });
        assert_eq!(scaled_size, (1, 1));
        assert_eq!(img.cache_bytes(), 2 * 2 * 4 + 1 * 1 * 4);

        assert!(img.drop_caches() > 0);
        assert_eq!(img.cache_bytes(), 0);
    }


    #[test]
    fn scaled_draw_falls_back_without_caching_when_budget_is_full() {
        let img = test_image(4, 4);
        let full = MAX_TAB_IMAGE_BYTES - 8;
        img.memory.set(full);
        let mut size = (0, 0);
        img.blit_scaled(2, 2, |src, bitmap| {
            assert!(bitmap.is_none());
            size = (src.width, src.height);
        });
        assert_eq!(size, (2, 2));
        assert_eq!(img.cache_bytes(), 0);
        assert_eq!(img.memory.get(), full);
    }

    #[test]
    fn replacing_and_pruning_image_releases_shared_memory_counter() {
        let mut images = TermImages::default();
        images.insert_image(1, test_pixels(4, 4), (4, 4));
        {
            let img = images.images.get(&1).expect("image inserted");
            assert!(img.draw_crop(0, 0, 4, 4, |_| {}));
        }
        assert_eq!(images.total_bytes(), 4 * 4 * 4 * 2);

        // 同 id 替换会丢弃旧原图与旧派生缓存
        images.insert_image(1, test_pixels(2, 2), (2, 2));
        assert_eq!(images.total_bytes(), 2 * 2 * 4);

        // 无放置引用时回收图片，Drop 扣减其原图与派生缓存
        images.prune_ids(&[1]);
        assert_eq!(images.total_bytes(), 0);
        assert!(images.images.is_empty());
    }

    #[test]
    fn cache_budget_counts_admission_and_eviction() {
        let mut images = TermImages::default();
        images.insert_image(1, test_pixels(4, 4), (4, 4));
        assert_eq!(images.total_bytes(), 4 * 4 * 4);
        {
            let img = images.images.get(&1).expect("image inserted");
            // 剩余预算不足时拒绝新增缓存，绘制由调用方回退
            let before = images.total_bytes();
            images.memory.set(MAX_TAB_IMAGE_BYTES - 8);
            assert!(!img.draw_crop(0, 0, 4, 4, |_| {}));
            assert_eq!(img.cache_bytes(), 0);
            images.memory.set(before);
            assert!(img.draw_crop(0, 0, 4, 4, |_| {}));
            assert!(img.cache_bytes() > 0);
        }
        assert_eq!(images.total_bytes(), 4 * 4 * 4 * 2);

        // 人工把总内存推到上限之外，验证清缓存不会删除唯一原图
        images.memory.set(MAX_TAB_IMAGE_BYTES + 1);
        images.enforce_cache_budget();
        let img = images.images.get(&1).expect("image kept");
        assert_eq!(img.cache_bytes(), 0);
        assert!(images.images.contains_key(&1));
    }
}
