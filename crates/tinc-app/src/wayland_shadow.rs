//! Wayland 客户端外阴影子表面（`wl_subsurface` + `wl_shm` `ARGB8888`）。
//!
//! 在 GNOME/Mutter 等不提供服务端装饰阴影的 Wayland 合成器下，关闭系统标题栏后窗口会失去外阴影。
//! 本模块在主 `wl_surface` 下方（`place_below`）挂载 4 条互不重叠的同步（`sync`）透明子表面，
//! 分别覆盖窗口上/下/左/右外缘及四角圆角下方，并设置空 `input_region` 使鼠标点击完全穿透；
//! 最大化或全屏时自动卸载缓冲隐藏阴影，窗口缩放/焦点切换时随主表面原子提交，无撕裂或坐标偏移。

// 范围：本模块；每个 `unsafe` 块均附有 `// SAFETY:` 说明。
#![allow(unsafe_code)]

use std::fs::File;
use std::io::Write;
use std::os::fd::{AsFd, FromRawFd};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use wayland_backend::client::{Backend, ObjectId};
use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::wl_buffer::{self, WlBuffer};
use wayland_client::protocol::wl_compositor::{self, WlCompositor};
use wayland_client::protocol::wl_region::{self, WlRegion};
use wayland_client::protocol::wl_registry::{self, WlRegistry};
use wayland_client::protocol::wl_shm::{self, WlShm};
use wayland_client::protocol::wl_shm_pool::{self, WlShmPool};
use wayland_client::protocol::wl_subcompositor::{self, WlSubcompositor};
use wayland_client::protocol::wl_subsurface::{self, WlSubsurface};
use wayland_client::protocol::wl_surface::{self, WlSurface};
use wayland_client::{Connection, Dispatch, EventQueue, Proxy, QueueHandle};
use winit::raw_window_handle::{
    HasDisplayHandle, HasWindowHandle, RawDisplayHandle, RawWindowHandle,
};
use winit::window::Window;

/// Wayland 浮动窗口统一圆角半径（逻辑像素，对齐 GNOME Adwaita `12px`）。
pub(crate) const WAYLAND_CORNER_RADIUS: f32 = 12.0;

/// 阴影向窗口四周外扩的逻辑像素宽度（下方更深以模拟顶部光源，对齐 GTK4/Adwaita 观感）。
const SHADOW_LEFT: i32 = 22;
const SHADOW_RIGHT: i32 = 22;
const SHADOW_TOP: i32 = 14;
const SHADOW_BOTTOM: i32 = 30;
/// 外边缘平滑衰减宽度（逻辑像素），避免子表面边界出现硬切线。
const EDGE_FADE: f32 = 6.0;

/// 阴影外观与尺寸快照，用于跳过稳态帧的重复重绘。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ShadowParams {
    width: i32,
    height: i32,
    radius: i32,
    dark: bool,
    visible: bool,
}

/// 单条阴影子表面的位置与逻辑像素尺寸（相对主 `wl_surface` 左上角）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct StripGeom {
    x: i32,
    y: i32,
    w: i32,
    h: i32,
}

/// 计算 4 条互不重叠阴影子表面（上、下、左、右）的几何布局。
///
/// 上/下条向内延伸 `r` 逻辑像素，刚好衬在主窗口四个抗锯齿圆角下方，避免圆角外缘与阴影间出现接缝；
/// 左/右条仅覆盖中间直边段 `[r, h - r)`，与上/下条零重叠，避免半透明叠加发黑。
fn strip_geometries(width: i32, height: i32, radius: i32) -> [Option<StripGeom>; 4] {
    if width <= 0 || height <= 0 {
        return [None; 4];
    }
    let r = radius.clamp(0, (width / 2).min(height / 2));
    let full_w = width + SHADOW_LEFT + SHADOW_RIGHT;
    let top = Some(StripGeom {
        x: -SHADOW_LEFT,
        y: -SHADOW_TOP,
        w: full_w,
        h: SHADOW_TOP + r,
    });
    let bottom = Some(StripGeom {
        x: -SHADOW_LEFT,
        y: height - r,
        w: full_w,
        h: r + SHADOW_BOTTOM,
    });
    let mid_h = height - 2 * r;
    let left = (mid_h > 0).then_some(StripGeom {
        x: -SHADOW_LEFT,
        y: r,
        w: SHADOW_LEFT,
        h: mid_h,
    });
    let right = (mid_h > 0).then_some(StripGeom {
        x: width,
        y: r,
        w: SHADOW_RIGHT,
        h: mid_h,
    });
    [top, bottom, left, right]
}

/// 圆角矩形 `[0, w] × [0, h]`（圆角 `r`）在 `(px, py)` 处的有符号距离（外正内负）。
#[inline]
fn rounded_box_sdf(px: f32, py: f32, w: f32, h: f32, r: f32) -> f32 {
    let hx = w * 0.5;
    let hy = h * 0.5;
    let rr = r.min(hx).min(hy);
    let qx = (px - hx).abs() - (hx - rr);
    let qy = (py - hy).abs() - (hy - rr);
    let outside = (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt();
    let inside = qx.max(qy).min(0.0);
    outside + inside - rr
}

/// 平滑过渡函数（`t` 夹紧在 `0..=1`）。
#[inline]
fn smoothstep(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// 计算父表面局部逻辑坐标 `(px, py)` 处的预乘黑色阴影不透明度（`0..=255`）。
fn shadow_alpha(px: f32, py: f32, width: f32, height: f32, radius: f32, dark: bool) -> u8 {
    // 窗口实心内部（向内缩 1.5px 以外）保持全透明，避免窗口半透明时阴影透出。
    let d_win = rounded_box_sdf(px, py, width, height, radius);
    if d_win <= -1.5 {
        return 0;
    }

    // 外边缘柔和衰减，确保子表面最外圈 1px 严格为 0，无硬边界。
    let fade_l = smoothstep((px + SHADOW_LEFT as f32) / EDGE_FADE);
    let fade_r = smoothstep((width + SHADOW_RIGHT as f32 - px) / EDGE_FADE);
    let fade_t = smoothstep((py + SHADOW_TOP as f32) / EDGE_FADE);
    let fade_b = smoothstep((height + SHADOW_BOTTOM as f32 - py) / EDGE_FADE);
    let edge_fade = fade_l.min(fade_r).min(fade_t).min(fade_b);
    if edge_fade <= 0.0 {
        return 0;
    }

    // 统一使用柔和低强度双层阴影（主投影 + 接触阴影），避免拖拽顶栏时焦点态切换引起阴影闪烁。
    let (key_dy, key_sigma, key_alpha, contact_dy, contact_sigma, contact_alpha) = if dark {
        (3.0_f32, 6.5_f32, 0.20_f32, 1.0_f32, 2.0_f32, 0.14_f32)
    } else {
        (3.0_f32, 6.5_f32, 0.12_f32, 1.0_f32, 2.0_f32, 0.08_f32)
    };

    let d_key = rounded_box_sdf(px, py - key_dy, width, height, radius).max(0.0);
    let d_contact = rounded_box_sdf(px, py - contact_dy, width, height, radius).max(0.0);
    let g_key = (-(d_key * d_key) / (2.0 * key_sigma * key_sigma)).exp() * key_alpha;
    let g_contact = (-(d_contact * d_contact) / (2.0 * contact_sigma * contact_sigma)).exp() * contact_alpha;

    // 合并双层阴影并按外缘衰减，转为 0..=255。
    let combined = (1.0 - (1.0 - g_key) * (1.0 - g_contact)) * edge_fade;
    (combined * 255.0 + 0.5).clamp(0.0, 255.0) as u8
}

#[inline]
fn write_shadow_range(
    row: &mut [u8],
    cols: std::ops::Range<usize>,
    x_origin: f32,
    py: f32,
    wf: f32,
    hf: f32,
    rf: f32,
    dark: bool,
) {
    for col in cols {
        let px = x_origin + col as f32 + 0.5;
        let a = shadow_alpha(px, py, wf, hf, rf, dark);
        let px_bytes = (u32::from(a) << 24).to_ne_bytes();
        row[col * 4..col * 4 + 4].copy_from_slice(&px_bytes);
    }
}

/// 渲染单条阴影子表面的 `ARGB8888` 字节缓冲（纯黑预乘：`0xAA000000`）。
///
/// 针对直边区域利用平移不变性做行/列复用，单次 resize 仅需计算四角小块，耗时低于 0.1ms。
fn render_strip_bytes(
    geom: StripGeom,
    strip_index: usize,
    width: i32,
    height: i32,
    radius: i32,
    dark: bool,
) -> Vec<u8> {
    let w = geom.w as usize;
    let h = geom.h as usize;
    let wf = width as f32;
    let hf = height as f32;
    let rf = radius as f32;
    let x0 = geom.x as f32;
    let mut bytes = vec![0u8; w * h * 4];

    // 左/右条：因主投影下移 `key_dy <= 3.0`，顶部前 6 行仍处于左上/右上圆弧过渡区，
    // 需按实际 `py` 逐行计算以保证与上条在 `y = r` 处无缝衔接；其余中段直边完全平移不变，算一行直接复用。
    if strip_index == 2 || strip_index == 3 {
        let top_curve = 6usize.min(h);
        for row_idx in 0..top_curve {
            let py = geom.y as f32 + row_idx as f32 + 0.5;
            let row_slice = &mut bytes[row_idx * w * 4..(row_idx + 1) * w * 4];
            write_shadow_range(row_slice, 0..w, x0, py, wf, hf, rf, dark);
        }
        if top_curve < h {
            let sample_y = geom.y as f32 + top_curve as f32 + ((h - top_curve) as f32 * 0.5);
            let mut row = vec![0u8; w * 4];
            write_shadow_range(&mut row, 0..w, x0, sample_y, wf, hf, rf, dark);
            for r in top_curve..h {
                bytes[r * w * 4..(r + 1) * w * 4].copy_from_slice(&row);
            }
        }
        return bytes;
    }

    // 上/下条：中间水平直边段 `[left_span, right_span)` 每列一致，算一次填充整段。
    let corner_span = ((SHADOW_LEFT + radius) as usize).min(w);
    let right_start = w.saturating_sub((SHADOW_RIGHT + radius) as usize).max(corner_span);
    for row_idx in 0..h {
        let py = geom.y as f32 + row_idx as f32 + 0.5;
        let row_slice = &mut bytes[row_idx * w * 4..(row_idx + 1) * w * 4];
        write_shadow_range(row_slice, 0..corner_span, x0, py, wf, hf, rf, dark);
        if corner_span < right_start {
            let a = shadow_alpha(wf * 0.5, py, wf, hf, rf, dark);
            let px_bytes = (u32::from(a) << 24).to_ne_bytes();
            for col in corner_span..right_start {
                row_slice[col * 4..col * 4 + 4].copy_from_slice(&px_bytes);
            }
        }
        write_shadow_range(row_slice, right_start..w, x0, py, wf, hf, rf, dark);
    }
    bytes
}

/// 创建一个供 `wl_shm.create_pool` 使用的匿名共享内存文件并写入 `data`。
fn create_shm_file(data: &[u8]) -> Option<File> {
    #[cfg(target_os = "linux")]
    let mut file = {
        // SAFETY: `memfd_create` 仅接收静态 NUL 结尾名称与 `MFD_CLOEXEC` 标志；返回 >= 0 时为有效新建 fd。
        let fd = unsafe {
            libc::memfd_create(c"tinc-wl-shadow".as_ptr(), libc::MFD_CLOEXEC)
        };
        if fd >= 0 {
            // SAFETY: `fd` 刚由 `memfd_create` 创建，归本函数独占。
            Some(unsafe { File::from_raw_fd(fd) })
        } else {
            None
        }
    };
    #[cfg(not(target_os = "linux"))]
    let mut file: Option<File> = None;

    if file.is_none() {
        let dir = std::env::var_os("XDG_RUNTIME_DIR")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(std::env::temp_dir);
        let pid = std::process::id();
        static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let seq = COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = dir.join(format!("tinc-wl-shadow-{pid}-{seq}.shm"));
        let created = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .open(&path)
            .ok()?;
        let _ = std::fs::remove_file(&path);
        file = Some(created);
    }

    let mut file = file?;
    file.write_all(data).ok()?;
    Some(file)
}

/// 单个 `wl_shm` 缓冲及其释放追踪标志。
struct ShmBuf {
    buffer: WlBuffer,
    pool: WlShmPool,
    _file: File,
    busy: Arc<AtomicBool>,
}

impl Drop for ShmBuf {
    fn drop(&mut self) {
        self.buffer.destroy();
        self.pool.destroy();
    }
}

/// 单条阴影子表面。
struct ShadowStrip {
    surface: WlSurface,
    subsurface: WlSubsurface,
    active: Option<ShmBuf>,
    retired: Vec<ShmBuf>,
    visible: bool,
}

impl ShadowStrip {
    fn reclaim(&mut self) {
        self.retired.retain(|buf| buf.busy.load(Ordering::Acquire));
    }

    fn hide(&mut self) {
        if !self.visible {
            return;
        }
        self.surface.attach(None, 0, 0);
        self.surface.commit();
        if let Some(prev) = self.active.take() {
            if prev.busy.load(Ordering::Acquire) {
                self.retired.push(prev);
            }
        }
        self.visible = false;
    }

    fn update(
        &mut self,
        shm: &WlShm,
        qh: &QueueHandle<ShadowState>,
        geom: StripGeom,
        bytes: &[u8],
    ) {
        let Ok(len_i32) = i32::try_from(bytes.len()) else {
            return;
        };
        let stride = geom.w.saturating_mul(4);
        let Some(file) = create_shm_file(bytes) else {
            return;
        };
        let pool = shm.create_pool(file.as_fd(), len_i32, qh, ());
        let busy = Arc::new(AtomicBool::new(true));
        let buffer = pool.create_buffer(
            0,
            geom.w,
            geom.h,
            stride,
            wl_shm::Format::Argb8888,
            qh,
            Arc::clone(&busy),
        );

        self.subsurface.set_position(geom.x, geom.y);
        self.surface.attach(Some(&buffer), 0, 0);
        if self.surface.version() >= 4 {
            self.surface.damage_buffer(0, 0, geom.w, geom.h);
        } else {
            self.surface.damage(0, 0, geom.w, geom.h);
        }
        self.surface.commit();

        if let Some(prev) = self.active.replace(ShmBuf {
            buffer,
            pool,
            _file: file,
            busy,
        }) && prev.busy.load(Ordering::Acquire)
        {
            self.retired.push(prev);
        }
        self.visible = true;
    }

    fn destroy(&mut self) {
        self.active = None;
        self.retired.clear();
        self.subsurface.destroy();
        self.surface.destroy();
    }
}

/// Wayland 事件队列状态（仅用于处理 `wl_buffer.release`）。
struct ShadowState;

impl Dispatch<WlRegistry, GlobalListContents> for ShadowState {
    fn event(
        _: &mut Self,
        _: &WlRegistry,
        _: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<WlCompositor, ()> for ShadowState {
    fn event(
        _: &mut Self,
        _: &WlCompositor,
        _: wl_compositor::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<WlSubcompositor, ()> for ShadowState {
    fn event(
        _: &mut Self,
        _: &WlSubcompositor,
        _: wl_subcompositor::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<WlShm, ()> for ShadowState {
    fn event(
        _: &mut Self,
        _: &WlShm,
        _: wl_shm::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<WlShmPool, ()> for ShadowState {
    fn event(
        _: &mut Self,
        _: &WlShmPool,
        _: wl_shm_pool::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<WlSurface, ()> for ShadowState {
    fn event(
        _: &mut Self,
        _: &WlSurface,
        _: wl_surface::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<WlSubsurface, ()> for ShadowState {
    fn event(
        _: &mut Self,
        _: &WlSubsurface,
        _: wl_subsurface::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<WlRegion, ()> for ShadowState {
    fn event(
        _: &mut Self,
        _: &WlRegion,
        _: wl_region::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<WlBuffer, Arc<AtomicBool>> for ShadowState {
    fn event(
        _: &mut Self,
        _: &WlBuffer,
        event: wl_buffer::Event,
        busy: &Arc<AtomicBool>,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if matches!(event, wl_buffer::Event::Release) {
            busy.store(false, Ordering::Release);
        }
    }
}

/// 绑定到单个 Wayland 窗口的四边同步外阴影管理器。
pub(crate) struct WaylandShadow {
    connection: Connection,
    queue: EventQueue<ShadowState>,
    shm: WlShm,
    strips: [ShadowStrip; 4],
    last_state: Option<ShadowParams>,
    /// 放在最后，确保所有 Wayland 代理在父窗口 `wl_display` / `wl_surface` 存活期间释放。
    _window: Arc<Window>,
}

impl WaylandShadow {
    /// 为 Wayland 窗口挂载 4 条同步外阴影子表面；非 Wayland 窗口或合成器缺少必要协议时返回 `None`。
    pub(crate) fn new(window: &Arc<Window>) -> Option<Self> {
        let (Ok(RawDisplayHandle::Wayland(display)), Ok(RawWindowHandle::Wayland(surface))) = (
            window.display_handle().map(|h| h.as_raw()),
            window.window_handle().map(|h| h.as_raw()),
        ) else {
            return None;
        };

        // SAFETY: `self._window` 持有 `Arc<Window>` 并置于结构体末尾，确保 `wl_display` 在连接释放前一直有效。
        let backend = unsafe { Backend::from_foreign_display(display.display.as_ptr().cast()) };
        let connection = Connection::from_backend(backend);
        let (globals, queue) = registry_queue_init::<ShadowState>(&connection).ok()?;
        let qh = queue.handle();
        let compositor: WlCompositor = globals.bind(&qh, 1..=6, ()).ok()?;
        let subcompositor: WlSubcompositor = globals.bind(&qh, 1..=1, ()).ok()?;
        let shm: WlShm = globals.bind(&qh, 1..=2, ()).ok()?;

        // SAFETY: `surface.surface` 取自存活窗口的 `wl_surface`，与 `display` 属于同一 Wayland 连接。
        let parent_id =
            unsafe { ObjectId::from_ptr(WlSurface::interface(), surface.surface.as_ptr().cast()) }
                .ok()?;
        let parent_surface = WlSurface::from_id(&connection, parent_id).ok()?;

        // 空输入区域：点击阴影区域完全穿透到下层窗口，不拦截鼠标事件。
        let empty_region = compositor.create_region(&qh, ());
        let mut strips_vec = Vec::with_capacity(4);
        for _ in 0..4 {
            let child_surface = compositor.create_surface(&qh, ());
            child_surface.set_input_region(Some(&empty_region));
            let subsurface = subcompositor.get_subsurface(&child_surface, &parent_surface, &qh, ());
            subsurface.place_below(&parent_surface);
            subsurface.set_sync();
            strips_vec.push(ShadowStrip {
                surface: child_surface,
                subsurface,
                active: None,
                retired: Vec::new(),
                visible: false,
            });
        }
        empty_region.destroy();
        let _ = connection.flush();

        let strips: [ShadowStrip; 4] = strips_vec.try_into().ok()?;
        Some(Self {
            connection,
            queue,
            shm,
            strips,
            last_state: None,
            _window: Arc::clone(window),
        })
    }

    /// 同步阴影尺寸、可见性与深浅色外观；须在主表面 `renderer.draw()` 之前调用以实现原子提交。
    pub(crate) fn sync(&mut self, window: &Window, dark: bool, visible: bool) {
        let _ = self.queue.dispatch_pending(&mut ShadowState);
        for strip in &mut self.strips {
            strip.reclaim();
        }

        let phys = window.inner_size();
        let scale = window.scale_factor().max(0.25);
        let width = (f64::from(phys.width) / scale).round() as i32;
        let height = (f64::from(phys.height) / scale).round() as i32;
        let radius = WAYLAND_CORNER_RADIUS.round() as i32;
        let params = ShadowParams {
            width,
            height,
            radius,
            dark,
            visible: visible && width > 0 && height > 0,
        };
        if self.last_state == Some(params) {
            return;
        }
        self.last_state = Some(params);

        if !params.visible {
            for strip in &mut self.strips {
                strip.hide();
            }
            let _ = self.connection.flush();
            return;
        }

        let geoms = strip_geometries(params.width, params.height, params.radius);
        let qh = self.queue.handle();
        for (idx, (strip, geom)) in self.strips.iter_mut().zip(geoms).enumerate() {
            match geom {
                Some(geom) if geom.w > 0 && geom.h > 0 => {
                    let bytes = render_strip_bytes(
                        geom,
                        idx,
                        params.width,
                        params.height,
                        params.radius,
                        params.dark,
                    );
                    strip.update(&self.shm, &qh, geom, &bytes);
                }
                _ => strip.hide(),
            }
        }
        let _ = self.connection.flush();
    }
}

impl Drop for WaylandShadow {
    fn drop(&mut self) {
        for strip in &mut self.strips {
            strip.destroy();
        }
        let _ = self.connection.flush();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strip_geometries_cover_margins_without_overlap() {
        let geoms = strip_geometries(800, 600, 12);
        let [Some(top), Some(bottom), Some(left), Some(right)] = geoms else {
            panic!("expected 4 strips");
        };
        // 上/下条完全覆盖左右边距与四角圆角区，左/右条仅覆盖中间直边段。
        assert_eq!(top, StripGeom { x: -SHADOW_LEFT, y: -SHADOW_TOP, w: 800 + SHADOW_LEFT + SHADOW_RIGHT, h: SHADOW_TOP + 12 });
        assert_eq!(bottom, StripGeom { x: -SHADOW_LEFT, y: 600 - 12, w: 800 + SHADOW_LEFT + SHADOW_RIGHT, h: 12 + SHADOW_BOTTOM });
        assert_eq!(left, StripGeom { x: -SHADOW_LEFT, y: 12, w: SHADOW_LEFT, h: 600 - 24 });
        assert_eq!(right, StripGeom { x: 800, y: 12, w: SHADOW_RIGHT, h: 600 - 24 });
        // 垂直方向无重叠：top 底边 == left/right 顶边，left/right 底边 == bottom 顶边。
        assert_eq!(top.y + top.h, left.y);
        assert_eq!(left.y + left.h, bottom.y);
        assert_eq!(top.y + top.h, right.y);
        assert_eq!(right.y + right.h, bottom.y);
    }

    #[test]
    fn shadow_alpha_is_hollow_inside_and_fades_to_zero_at_outer_edge() {
        // 窗口中心严格透明
        assert_eq!(shadow_alpha(400.0, 300.0, 800.0, 600.0, 12.0, true), 0);
        // 窗口下缘外 4px 有柔和阴影，深色主题强度略高于浅色主题
        let dark_a = shadow_alpha(400.0, 604.0, 800.0, 600.0, 12.0, true);
        let light_a = shadow_alpha(400.0, 604.0, 800.0, 600.0, 12.0, false);
        assert!(dark_a > light_a && light_a > 0);
        // 外边界严格衰减到 0（无硬切线）
        assert_eq!(shadow_alpha(-SHADOW_LEFT as f32, 300.0, 800.0, 600.0, 12.0, true), 0);
        assert_eq!(shadow_alpha(400.0, 600.0 + SHADOW_BOTTOM as f32, 800.0, 600.0, 12.0, true), 0);
    }

    #[test]
    fn left_strip_matches_top_strip_at_corner_seam() {
        let geoms = strip_geometries(800, 600, 12);
        let top = geoms[0].unwrap();
        let left = geoms[2].unwrap();
        let top_bytes = render_strip_bytes(top, 0, 800, 600, 12, true);
        let left_bytes = render_strip_bytes(left, 2, 800, 600, 12, true);
        // 上条最底行（y = 11.5）与左条最顶行（y = 12.5）在同一 x = -4.5 处应平滑连续，无明显阶跃。
        let col = (SHADOW_LEFT - 5) as usize;
        let top_last_row = (top.h as usize - 1) * top.w as usize;
        let a_top = u32::from_ne_bytes(
            top_bytes[(top_last_row + col) * 4..(top_last_row + col) * 4 + 4]
                .try_into()
                .unwrap(),
        ) >> 24;
        let a_left = u32::from_ne_bytes(
            left_bytes[col * 4..col * 4 + 4].try_into().unwrap(),
        ) >> 24;
        assert!(
            a_top.abs_diff(a_left) <= 12,
            "seam jump too large: top={a_top}, left={a_left}"
        );
    }
}
