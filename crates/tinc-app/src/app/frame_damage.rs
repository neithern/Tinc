//! 单帧脏区聚合器与安全合并规则。
//!
//! 将光标闪烁、滚动条动画、顶栏转菊花、Toast 进度与设置浮层卡片等局部动画的
//! 脏区统一收口到 [`FrameDamage`]，在每帧绘制前按窗口边界裁剪并判定是否升级为整帧。
//! 合并仅允许包含、重复以及同水平/垂直带的相邻或重叠矩形，避免“顶栏 + 左侧边栏”这类
//! L 形脏区被外包盒错误放大为整窗重绘。
//!
//! 固定容量内联数组与 `cpui-render` 内部 `Region` 一致，局部帧热路径零堆分配；
//! 矩形上限对齐 `cpui-render` 的 `Renderer::MAX_CHANGED_RECTS`（16），避免提交后又被渲染器二次合并。

use cpui_render::Rect;

/// 单个渲染帧允许保留的最大独立脏区矩形数量；超过后升级为整帧重绘。
pub(crate) const MAX_PARTIAL_RECTS: usize = cpui_render::Renderer::MAX_CHANGED_RECTS;
/// 局部脏区总面积占窗口面积的比例上限；与 `cpui-render` 的 `PARTIAL_LIMIT`（60%）一致。
const MAX_PARTIAL_AREA_RATIO: f32 = 0.60;
/// 同水平/垂直带判定容差（逻辑像素）。
const BAND_EPS: f32 = 0.5;
/// 相邻矩形合并间距容差（逻辑像素）。
const ADJACENT_EPS: f32 = 1.0;

/// 固定容量脏区矩形集合（最多 [`MAX_PARTIAL_RECTS`] 个）。
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(crate) struct DamageRects {
    rects: [Rect; MAX_PARTIAL_RECTS],
    len: usize,
}

impl DamageRects {
    /// 当前矩形数量。
    pub(crate) fn len(&self) -> usize {
        self.len
    }

    /// 是否为空。
    pub(crate) fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// 有效矩形切片。
    pub(crate) fn as_slice(&self) -> &[Rect] {
        &self.rects[..self.len]
    }

    /// 迭代有效矩形。
    pub(crate) fn iter(&self) -> impl Iterator<Item = &Rect> {
        self.rects[..self.len].iter()
    }

    pub(crate) fn push_if_room(&mut self, rect: Rect) -> bool {
        if self.len < MAX_PARTIAL_RECTS {
            self.rects[self.len] = rect;
            self.len += 1;
            true
        } else {
            false
        }
    }

    fn push(&mut self, rect: Rect) {
        debug_assert!(self.len < MAX_PARTIAL_RECTS);
        let _ = self.push_if_room(rect);
    }

    fn remove(&mut self, i: usize) {
        if i < self.len {
            self.rects.copy_within(i + 1..self.len, i);
            self.len -= 1;
        }
    }
}

/// 尚未提交到渲染器的待处理帧脏区。
// 固定容量内联数组避免局部帧热路径临时堆分配，故保留枚举内嵌 DamageRects。
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) enum FrameDamage {
    /// 尚未收集到脏区提示（默认按整帧处理）。
    #[default]
    None,
    /// 一个或多个可局部重绘的矩形区域（已做安全合并）。
    Partial(DamageRects),
    /// 整帧重绘（吞并后续所有局部脏区）。
    Full,
}

/// 经窗口裁剪与面积阈值判定后的最终帧脏区。
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum ResolvedDamage {
    /// 提交局部矩形列表并启用 `view` 区域守门。
    Partial(DamageRects),
    /// 整帧绘制并重建命中表。
    Full,
}

impl FrameDamage {
    /// 强制升级为整帧重绘。
    pub(crate) fn mark_full(&mut self) {
        *self = Self::Full;
    }

    /// 返回当前是否未记录任何脏区提示。
    pub(crate) fn is_none(&self) -> bool {
        matches!(self, Self::None)
    }

    /// 加入一个局部脏区矩形并执行安全合并；非正宽高矩形直接忽略。
    pub(crate) fn add_rect(&mut self, rect: Rect) {
        if !(rect.w > 0.0 && rect.h > 0.0) {
            return;
        }
        match self {
            Self::Full => {}
            Self::None => {
                let mut rects = DamageRects::default();
                rects.push(rect);
                *self = Self::Partial(rects);
            }
            Self::Partial(rects) => {
                if !merge_safe(rects, rect) {
                    if rects.len() >= MAX_PARTIAL_RECTS {
                        *self = Self::Full;
                    } else {
                        rects.push(rect);
                    }
                }
            }
        }
    }

    /// 按窗口矩形裁剪并判定最终是否走局部重绘路径。
    pub(crate) fn resolve(self, window: Rect) -> ResolvedDamage {
        let Self::Partial(rects) = self else {
            return ResolvedDamage::Full;
        };
        let window_area = window.w.max(0.0) * window.h.max(0.0);
        if window_area <= 0.0 {
            return ResolvedDamage::Full;
        }
        let mut clipped = DamageRects::default();
        let mut area = 0.0_f32;
        for &rect in rects.iter() {
            let c = rect.intersect(window);
            if c.w > 0.0 && c.h > 0.0 {
                area += c.w * c.h;
                clipped.push(c);
            }
        }
        if clipped.is_empty() || area / window_area > MAX_PARTIAL_AREA_RATIO {
            ResolvedDamage::Full
        } else {
            ResolvedDamage::Partial(clipped)
        }
    }
}

/// 尝试将 `incoming` 安全合并进 `rects`；若能合并则递归吸收可能连锁相邻的已有矩形。
fn merge_safe(rects: &mut DamageRects, mut incoming: Rect) -> bool {
    let mut merged_any = false;
    loop {
        let mut idx = None;
        for (i, &existing) in rects.iter().enumerate() {
            if can_safe_merge(existing, incoming) {
                idx = Some(i);
                break;
            }
        }
        let Some(i) = idx else {
            break;
        };
        let existing = rects.as_slice()[i];
        rects.remove(i);
        incoming = union_rect(existing, incoming);
        merged_any = true;
    }
    if merged_any {
        rects.push(incoming);
    }
    merged_any
}

fn contains_rect(outer: Rect, inner: Rect) -> bool {
    inner.x >= outer.x - BAND_EPS
        && inner.y >= outer.y - BAND_EPS
        && inner.right() <= outer.right() + BAND_EPS
        && inner.bottom() <= outer.bottom() + BAND_EPS
}

/// 两个矩形的外包并集（任意一方为空时返回另一方）。
#[inline]
pub(crate) fn union_rect(a: Rect, b: Rect) -> Rect {
    if a.w <= 0.0 || a.h <= 0.0 {
        return b;
    }
    if b.w <= 0.0 || b.h <= 0.0 {
        return a;
    }
    let x = a.x.min(b.x);
    let y = a.y.min(b.y);
    let r = a.right().max(b.right());
    let bot = a.bottom().max(b.bottom());
    Rect::new(x, y, (r - x).max(0.0), (bot - y).max(0.0))
}

fn can_safe_merge(a: Rect, b: Rect) -> bool {
    if contains_rect(a, b) || contains_rect(b, a) {
        return true;
    }
    let same_h_band = (a.y - b.y).abs() <= BAND_EPS && (a.h - b.h).abs() <= BAND_EPS;
    if same_h_band && b.x <= a.right() + ADJACENT_EPS && a.x <= b.right() + ADJACENT_EPS {
        return true;
    }
    let same_v_band = (a.x - b.x).abs() <= BAND_EPS && (a.w - b.w).abs() <= BAND_EPS;
    same_v_band && b.y <= a.bottom() + ADJACENT_EPS && a.y <= b.bottom() + ADJACENT_EPS
}

#[cfg(test)]
mod tests {
    use super::{DamageRects, FrameDamage, MAX_PARTIAL_RECTS, ResolvedDamage};
    use cpui_render::Rect;

    fn partial(rects: &[Rect]) -> DamageRects {
        let mut out = DamageRects::default();
        for &rect in rects {
            out.push(rect);
        }
        out
    }

    #[test]
    fn ignores_empty_and_full_absorbs_later_rects() {
        let mut d = FrameDamage::None;
        d.add_rect(Rect::new(0.0, 0.0, 0.0, 10.0));
        d.add_rect(Rect::new(0.0, 0.0, 10.0, -2.0));
        assert!(d.is_none());

        d.mark_full();
        d.add_rect(Rect::new(0.0, 0.0, 20.0, 20.0));
        assert_eq!(d.resolve(Rect::new(0.0, 0.0, 100.0, 100.0)), ResolvedDamage::Full);
    }

    #[test]
    fn merges_contained_and_same_band_adjacent_rects() {
        let mut d = FrameDamage::None;
        d.add_rect(Rect::new(10.0, 0.0, 50.0, 36.0));
        // 被包含
        d.add_rect(Rect::new(20.0, 4.0, 10.0, 10.0));
        // 同水平带相邻
        d.add_rect(Rect::new(60.5, 0.0, 40.0, 36.0));
        assert_eq!(
            d,
            FrameDamage::Partial(partial(&[Rect::new(10.0, 0.0, 90.5, 36.0)]))
        );

        let mut v = FrameDamage::None;
        v.add_rect(Rect::new(0.0, 40.0, 200.0, 20.0));
        // 同垂直带相邻
        v.add_rect(Rect::new(0.0, 60.0, 200.0, 20.0));
        assert_eq!(
            v,
            FrameDamage::Partial(partial(&[Rect::new(0.0, 40.0, 200.0, 40.0)]))
        );
    }

    #[test]
    fn keeps_l_shape_header_and_sidebar_separate() {
        let window = Rect::new(0.0, 0.0, 1000.0, 800.0);
        let header = Rect::new(0.0, 0.0, 1000.0, 44.0);
        let sidebar = Rect::new(0.0, 44.0, 220.0, 756.0);
        let mut d = FrameDamage::None;
        d.add_rect(header);
        d.add_rect(sidebar);
        assert_eq!(
            d.resolve(window),
            ResolvedDamage::Partial(partial(&[header, sidebar]))
        );
    }

    #[test]
    fn upgrades_to_full_on_area_threshold_or_rect_limit() {
        let window = Rect::new(0.0, 0.0, 1000.0, 1000.0);
        let mut big = FrameDamage::None;
        big.add_rect(Rect::new(0.0, 0.0, 1000.0, 650.0));
        assert_eq!(big.resolve(window), ResolvedDamage::Full);

        let mut max = FrameDamage::None;
        for i in 0..MAX_PARTIAL_RECTS {
            let off = i as f32 * 30.0;
            max.add_rect(Rect::new(off, off, 10.0, 10.0));
        }
        assert!(matches!(max, FrameDamage::Partial(_)));

        let mut many = max;
        many.add_rect(Rect::new(
            MAX_PARTIAL_RECTS as f32 * 30.0,
            MAX_PARTIAL_RECTS as f32 * 30.0,
            10.0,
            10.0,
        ));
        assert_eq!(many, FrameDamage::Full);
    }
}
