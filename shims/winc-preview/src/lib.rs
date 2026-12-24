//! `tinc-app` 用的轻量 `winc-preview` 替代包。
//!
//! 仅实现零拷贝挂载的 `winc-app/src/app/terminal/images.rs` 所需的最小图片接口
//! （`Pixels`、`decode_bytes`、`inflate_zlib`、`resize`）；在 macOS 上直接使用系统
//! `ImageIO` 与 `CoreGraphics` 解码和缩放图片，避免引入 `winc-backend`、`winc-i18n`、
//! `pulldown-cmark`、`zeno` 等重型预览依赖。

/// 终端内联图片（Kitty 图形协议）所需的位图解码、解压与缩放接口。
pub mod image {
    /// 允许解码的最大像素数（宽 × 高，1 亿像素，与 `winc-preview` 对齐）。
    const PIXELS_MAX: u64 = 100_000_000;
    /// 解码后保留的最大边长（像素，与 `winc-preview` 对齐）。
    const KEEP_MAX: u32 = 2560;

    /// 解码后的位图：直通 RGBA8（不预乘 alpha）。
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct Pixels {
        /// 宽度（像素）。
        pub width: u32,
        /// 高度（像素）。
        pub height: u32,
        /// 像素数据，每 4 字节一个像素，按 R、G、B、A 排列，不预乘。
        pub rgba: Vec<u8>,
    }

    /// 解压 zlib 流，输出字节数不超过 `limit`。
    ///
    /// # Errors
    ///
    /// 数据损坏或解压结果超过 `limit` 时返回错误。
    pub fn inflate_zlib(bytes: &[u8], limit: usize) -> Result<Vec<u8>, String> {
        miniz_oxide::inflate::decompress_to_vec_zlib_with_limit(bytes, limit)
            .map_err(|e| format!("zlib: {e:?}"))
    }

    /// 按内容识别格式并解码一张图片为 sRGB 直通 RGBA8 位图。
    ///
    /// # Errors
    ///
    /// 无法识别格式、图片尺寸超限或解码失败时返回错误。
    #[cfg(target_os = "macos")]
    pub fn decode_bytes(bytes: &[u8]) -> Result<Pixels, String> {
        macos::decode_bytes(bytes)
    }

    /// 非 macOS 平台使用系统 `libgdk_pixbuf-2.0`（`dlopen` 按需加载）解码图片并按需缩放到 `KEEP_MAX` 以内。
    ///
    /// # Errors
    ///
    /// 缺少系统图片解码库、无法识别格式、图片尺寸超限或解码失败时返回错误。
    #[cfg(not(target_os = "macos"))]
    pub fn decode_bytes(bytes: &[u8]) -> Result<Pixels, String> {
        non_macos::decode_bytes(bytes)
    }

    /// 将位图缩放到目标像素尺寸 `(dst_w, dst_h)`（高质量插值，保留透明通道）。
    #[cfg(target_os = "macos")]
    pub fn resize(src: &Pixels, dst_w: u32, dst_h: u32) -> Pixels {
        macos::resize(src, dst_w, dst_h)
    }

    /// 非 macOS 平台使用双线性插值缩放到目标像素尺寸 `(dst_w, dst_h)`。
    #[cfg(not(target_os = "macos"))]
    pub fn resize(src: &Pixels, dst_w: u32, dst_h: u32) -> Pixels {
        non_macos::resize(src, dst_w, dst_h)
    }

    #[cfg(not(target_os = "macos"))]
    #[allow(unsafe_code)]
    mod non_macos {
        use super::{KEEP_MAX, PIXELS_MAX, Pixels};

        #[cfg(unix)]
        mod gdk_pixbuf {
            use std::ffi::{CStr, c_char, c_int, c_void};
            use std::sync::OnceLock;

            use super::{KEEP_MAX, PIXELS_MAX, Pixels};

            const GDK_INTERP_BILINEAR: c_int = 2;
            const MAX_INPUT_BYTES: usize = 64 * 1024 * 1024;

            #[repr(C)]
            struct GError {
                _domain: u32,
                _code: c_int,
                message: *const c_char,
            }

            struct GdkPixbufApi {
                loader_new: unsafe extern "C" fn() -> *mut c_void,
                loader_write: unsafe extern "C" fn(
                    *mut c_void,
                    *const u8,
                    usize,
                    *mut *mut GError,
                ) -> c_int,
                loader_close: unsafe extern "C" fn(*mut c_void, *mut *mut GError) -> c_int,
                loader_get_pixbuf: unsafe extern "C" fn(*mut c_void) -> *mut c_void,
                apply_orientation: Option<unsafe extern "C" fn(*mut c_void) -> *mut c_void>,
                scale_simple:
                    Option<unsafe extern "C" fn(*mut c_void, c_int, c_int, c_int) -> *mut c_void>,
                get_width: unsafe extern "C" fn(*mut c_void) -> c_int,
                get_height: unsafe extern "C" fn(*mut c_void) -> c_int,
                get_rowstride: unsafe extern "C" fn(*mut c_void) -> c_int,
                get_n_channels: unsafe extern "C" fn(*mut c_void) -> c_int,
                get_has_alpha: unsafe extern "C" fn(*mut c_void) -> c_int,
                get_bits_per_sample: unsafe extern "C" fn(*mut c_void) -> c_int,
                read_pixels: unsafe extern "C" fn(*mut c_void) -> *const u8,
                object_unref: unsafe extern "C" fn(*mut c_void),
                error_free: unsafe extern "C" fn(*mut GError),
            }

            // SAFETY: 所有成员均为只读 C 函数指针，初始化后永不修改也不卸载 `.so`。
            unsafe impl Send for GdkPixbufApi {}
            unsafe impl Sync for GdkPixbufApi {}

            static API: OnceLock<Option<GdkPixbufApi>> = OnceLock::new();

            unsafe fn load_sym<T>(handle: *mut c_void, name: &CStr) -> Option<T> {
                // SAFETY: 调用方保证 `handle` 为有效 `dlopen` 句柄，`name` 为 NUL 结尾 ASCII 符号名。
                let ptr = unsafe { libc::dlsym(handle, name.as_ptr()) };
                if ptr.is_null() {
                    return None;
                }
                // SAFETY: `T` 为函数指针类型，与 `dlsym` 返回的符号签名匹配。
                Some(unsafe { std::mem::transmute_copy(&ptr) })
            }

            fn api() -> Option<&'static GdkPixbufApi> {
                API.get_or_init(|| {
                    // SAFETY: `RTLD_NOW | RTLD_LOCAL` 加载系统已安装的 `libgdk_pixbuf-2.0.so.0`，
                    // 永不 `dlclose`，避免 GLib/GObject 静态类型注册卸载崩溃。
                    let handle = unsafe {
                        libc::dlopen(
                            c"libgdk_pixbuf-2.0.so.0".as_ptr(),
                            libc::RTLD_NOW | libc::RTLD_LOCAL,
                        )
                    };
                    if handle.is_null() {
                        return None;
                    }
                    // SAFETY: 从已加载的 `libgdk_pixbuf-2.0.so.0`（及其链接的 `libgobject`/`libglib`）解析标准公开 C API。
                    unsafe {
                        Some(GdkPixbufApi {
                            loader_new: load_sym(handle, c"gdk_pixbuf_loader_new")?,
                            loader_write: load_sym(handle, c"gdk_pixbuf_loader_write")?,
                            loader_close: load_sym(handle, c"gdk_pixbuf_loader_close")?,
                            loader_get_pixbuf: load_sym(handle, c"gdk_pixbuf_loader_get_pixbuf")?,
                            apply_orientation: load_sym(
                                handle,
                                c"gdk_pixbuf_apply_embedded_orientation",
                            ),
                            scale_simple: load_sym(handle, c"gdk_pixbuf_scale_simple"),
                            get_width: load_sym(handle, c"gdk_pixbuf_get_width")?,
                            get_height: load_sym(handle, c"gdk_pixbuf_get_height")?,
                            get_rowstride: load_sym(handle, c"gdk_pixbuf_get_rowstride")?,
                            get_n_channels: load_sym(handle, c"gdk_pixbuf_get_n_channels")?,
                            get_has_alpha: load_sym(handle, c"gdk_pixbuf_get_has_alpha")?,
                            get_bits_per_sample: load_sym(
                                handle,
                                c"gdk_pixbuf_get_bits_per_sample",
                            )?,
                            read_pixels: load_sym(handle, c"gdk_pixbuf_read_pixels")
                                .or_else(|| load_sym(handle, c"gdk_pixbuf_get_pixels"))?,
                            object_unref: load_sym(handle, c"g_object_unref")?,
                            error_free: load_sym(handle, c"g_error_free")?,
                        })
                    }
                })
                .as_ref()
            }

            struct GObjGuard {
                ptr: *mut c_void,
                unref: unsafe extern "C" fn(*mut c_void),
            }

            impl Drop for GObjGuard {
                fn drop(&mut self) {
                    if !self.ptr.is_null() {
                        // SAFETY: `ptr` 是由本模块持有的有效 GObject 引用。
                        unsafe { (self.unref)(self.ptr) };
                    }
                }
            }

            fn take_gerror(api: &GdkPixbufApi, err: *mut GError) -> String {
                if err.is_null() {
                    return "unknown error".to_owned();
                }
                // SAFETY: `err` 是 GLib 分配的 `GError`，读取后立即通过 `g_error_free` 释放。
                let msg = unsafe {
                    let msg_ptr = (*err).message;
                    let text = if msg_ptr.is_null() {
                        "unknown error".to_owned()
                    } else {
                        CStr::from_ptr(msg_ptr).to_string_lossy().into_owned()
                    };
                    (api.error_free)(err);
                    text
                };
                msg
            }

            pub(super) fn decode_bytes(bytes: &[u8]) -> Result<Pixels, String> {
                if bytes.is_empty() {
                    return Err("gdk-pixbuf: empty image data".to_owned());
                }
                if bytes.len() > MAX_INPUT_BYTES {
                    return Err("gdk-pixbuf: image exceeds input size limit".to_owned());
                }
                let api = api().ok_or_else(|| {
                    "gdk-pixbuf: libgdk_pixbuf-2.0.so.0 not available on this system".to_owned()
                })?;

                // SAFETY: `loader_new` 返回新引用，由 `GObjGuard` 保证释放。
                let loader = unsafe { (api.loader_new)() };
                if loader.is_null() {
                    return Err("gdk-pixbuf: failed to create loader".to_owned());
                }
                let _loader_guard = GObjGuard {
                    ptr: loader,
                    unref: api.object_unref,
                };

                let mut err: *mut GError = std::ptr::null_mut();
                // SAFETY: `loader` 与 `bytes` 均有效，`err` 为可写输出指针。
                let ok_write =
                    unsafe { (api.loader_write)(loader, bytes.as_ptr(), bytes.len(), &mut err) };
                if ok_write == 0 {
                    let msg = take_gerror(api, err);
                    let mut close_err: *mut GError = std::ptr::null_mut();
                    // SAFETY: 写入失败后仍需关闭 loader 释放内部状态。
                    unsafe { (api.loader_close)(loader, &mut close_err) };
                    if !close_err.is_null() {
                        let _ = take_gerror(api, close_err);
                    }
                    return Err(format!("gdk-pixbuf: {msg}"));
                }

                // SAFETY: 结束写入流并触发最终帧解码。
                let ok_close = unsafe { (api.loader_close)(loader, &mut err) };
                if ok_close == 0 {
                    let msg = take_gerror(api, err);
                    return Err(format!("gdk-pixbuf: {msg}"));
                }

                // SAFETY: 返回借用自 `loader` 的 `GdkPixbuf*`，在 `_loader_guard` 存活期间有效。
                let mut pixbuf = unsafe { (api.loader_get_pixbuf)(loader) };
                if pixbuf.is_null() {
                    return Err("gdk-pixbuf: loader produced no image".to_owned());
                }

                // 自动应用 EXIF 旋转方向（如手机竖拍照片）。
                let _oriented_guard = if let Some(apply) = api.apply_orientation {
                    // SAFETY: `apply_embedded_orientation` 返回新引用（或空指针）。
                    let oriented = unsafe { apply(pixbuf) };
                    if !oriented.is_null() {
                        pixbuf = oriented;
                        Some(GObjGuard {
                            ptr: oriented,
                            unref: api.object_unref,
                        })
                    } else {
                        None
                    }
                } else {
                    None
                };

                // SAFETY: `pixbuf` 有效。
                let (w_i, h_i) = unsafe { ((api.get_width)(pixbuf), (api.get_height)(pixbuf)) };
                if w_i <= 0 || h_i <= 0 {
                    return Err("gdk-pixbuf: empty image dimensions".to_owned());
                }
                let (mut w, mut h) = (w_i as u32, h_i as u32);
                if u64::from(w).saturating_mul(u64::from(h)) > PIXELS_MAX {
                    return Err("gdk-pixbuf: image exceeds pixel limit".to_owned());
                }

                // 超大图片在复制像素前直接由 `gdk_pixbuf_scale_simple` 缩放到 `KEEP_MAX` 以内。
                let long = w.max(h);
                let _scaled_guard = if long > KEEP_MAX
                    && let Some(scale_fn) = api.scale_simple
                {
                    let scale = f64::from(KEEP_MAX) / f64::from(long);
                    let dst_w = (f64::from(w) * scale).round().max(1.0) as u32;
                    let dst_h = (f64::from(h) * scale).round().max(1.0) as u32;
                    // SAFETY: `scale_simple` 返回新的 `GdkPixbuf*` 引用。
                    let scaled = unsafe {
                        scale_fn(pixbuf, dst_w as c_int, dst_h as c_int, GDK_INTERP_BILINEAR)
                    };
                    if !scaled.is_null() {
                        pixbuf = scaled;
                        w = dst_w;
                        h = dst_h;
                        Some(GObjGuard {
                            ptr: scaled,
                            unref: api.object_unref,
                        })
                    } else {
                        None
                    }
                } else {
                    None
                };

                // SAFETY: 查询最终 `pixbuf` 的像素布局。
                let (rowstride_i, channels_i, has_alpha, bps) = unsafe {
                    (
                        (api.get_rowstride)(pixbuf),
                        (api.get_n_channels)(pixbuf),
                        (api.get_has_alpha)(pixbuf) != 0,
                        (api.get_bits_per_sample)(pixbuf),
                    )
                };
                if bps != 8 || rowstride_i <= 0 || !(channels_i == 3 || channels_i == 4) {
                    return Err(format!(
                        "gdk-pixbuf: unsupported pixel format (bps={bps}, channels={channels_i})"
                    ));
                }
                let rowstride = rowstride_i as usize;
                let channels = channels_i as usize;
                let width = w as usize;
                let height = h as usize;
                let min_row_bytes = width
                    .checked_mul(channels)
                    .ok_or_else(|| "gdk-pixbuf: row size overflow".to_owned())?;
                if rowstride < min_row_bytes {
                    return Err("gdk-pixbuf: invalid rowstride".to_owned());
                }

                // SAFETY: `read_pixels` 返回长度为 `(height - 1) * rowstride + width * channels` 的只读缓冲区。
                let pixels_ptr = unsafe { (api.read_pixels)(pixbuf) };
                if pixels_ptr.is_null() {
                    return Err("gdk-pixbuf: null pixel buffer".to_owned());
                }
                let total_src = (height - 1)
                    .checked_mul(rowstride)
                    .and_then(|v| v.checked_add(min_row_bytes))
                    .ok_or_else(|| "gdk-pixbuf: buffer size overflow".to_owned())?;
                // SAFETY: 缓冲区由 `pixbuf` 持有，在所有 guard 释放前有效。
                let src = unsafe { std::slice::from_raw_parts(pixels_ptr, total_src) };

                let mut rgba = Vec::with_capacity(
                    width
                        .checked_mul(height)
                        .and_then(|v| v.checked_mul(4))
                        .ok_or_else(|| "gdk-pixbuf: output size overflow".to_owned())?,
                );
                for y in 0..height {
                    let row = &src[y * rowstride..y * rowstride + min_row_bytes];
                    if channels == 4 && has_alpha {
                        rgba.extend_from_slice(row);
                    } else if channels == 4 {
                        for px in row.chunks_exact(4) {
                            rgba.extend_from_slice(&[px[0], px[1], px[2], 255]);
                        }
                    } else {
                        for px in row.chunks_exact(3) {
                            rgba.extend_from_slice(&[px[0], px[1], px[2], 255]);
                        }
                    }
                }

                let decoded = Pixels {
                    width: w,
                    height: h,
                    rgba,
                };
                if decoded.width.max(decoded.height) > KEEP_MAX {
                    let scale = f64::from(KEEP_MAX) / f64::from(decoded.width.max(decoded.height));
                    let dst_w = (f64::from(decoded.width) * scale).round().max(1.0) as u32;
                    let dst_h = (f64::from(decoded.height) * scale).round().max(1.0) as u32;
                    Ok(super::resize(&decoded, dst_w, dst_h))
                } else {
                    Ok(decoded)
                }
            }
        }

        pub(super) fn decode_bytes(bytes: &[u8]) -> Result<Pixels, String> {
            #[cfg(unix)]
            {
                gdk_pixbuf::decode_bytes(bytes)
            }
            #[cfg(not(unix))]
            {
                let _ = bytes;
                Err("image: decoding unsupported on this platform".to_owned())
            }
        }

        pub(super) fn resize(src: &Pixels, dst_w: u32, dst_h: u32) -> Pixels {
            let dst_w = dst_w.max(1);
            let dst_h = dst_h.max(1);
            let sw = src.width as usize;
            let sh = src.height as usize;
            let expected = sw.saturating_mul(sh).saturating_mul(4);
            if src.width == 0
                || src.height == 0
                || (src.width == dst_w && src.height == dst_h)
                || src.rgba.len() < expected
            {
                return src.clone();
            }
            let dw = dst_w as usize;
            let dh = dst_h as usize;
            let mut out = vec![0u8; dw.saturating_mul(dh).saturating_mul(4)];
            let sx_ratio = sw as f32 / dw as f32;
            let sy_ratio = sh as f32 / dh as f32;
            for y in 0..dh {
                let fy = ((y as f32 + 0.5) * sy_ratio - 0.5).clamp(0.0, (sh - 1) as f32);
                let y0 = fy.floor() as usize;
                let y1 = (y0 + 1).min(sh - 1);
                let wy = fy - y0 as f32;
                for x in 0..dw {
                    let fx = ((x as f32 + 0.5) * sx_ratio - 0.5).clamp(0.0, (sw - 1) as f32);
                    let x0 = fx.floor() as usize;
                    let x1 = (x0 + 1).min(sw - 1);
                    let wx = fx - x0 as f32;
                    let p00 = (y0 * sw + x0) * 4;
                    let p10 = (y0 * sw + x1) * 4;
                    let p01 = (y1 * sw + x0) * 4;
                    let p11 = (y1 * sw + x1) * 4;
                    let dst = (y * dw + x) * 4;
                    for c in 0..4 {
                        let v00 = f32::from(src.rgba[p00 + c]);
                        let v10 = f32::from(src.rgba[p10 + c]);
                        let v01 = f32::from(src.rgba[p01 + c]);
                        let v11 = f32::from(src.rgba[p11 + c]);
                        let top = v00 + (v10 - v00) * wx;
                        let bot = v01 + (v11 - v01) * wx;
                        out[dst + c] = (top + (bot - top) * wy).round().clamp(0.0, 255.0) as u8;
                    }
                }
            }
            Pixels {
                width: dst_w,
                height: dst_h,
                rgba: out,
            }
        }
    }

    #[cfg(target_os = "macos")]
    #[allow(unsafe_code)]
    mod macos {
        use std::ptr::NonNull;

        use objc2_core_foundation::{
            CFData, CFDictionary, CFRetained, CFType, CGPoint, CGRect, CGSize,
        };
        use objc2_core_graphics::{
            CGBitmapContextCreate, CGBitmapContextCreateImage, CGColorSpace, CGContext, CGImage,
            CGImageAlphaInfo, CGInterpolationQuality, kCGColorSpaceSRGB,
        };

        use super::{KEEP_MAX, PIXELS_MAX, Pixels};

        #[link(name = "ImageIO", kind = "framework")]
        unsafe extern "C" {
            /// 返回 `CGImageSourceRef`（按 Create 规则持有），失败时为空。
            fn CGImageSourceCreateWithData(
                data: &CFData,
                options: Option<&CFDictionary>,
            ) -> Option<NonNull<CFType>>;
            /// 返回 `CGImageRef`（按 Create 规则持有），失败时为空。
            fn CGImageSourceCreateImageAtIndex(
                source: &CFType,
                index: usize,
                options: Option<&CFDictionary>,
            ) -> Option<NonNull<CGImage>>;
        }

        pub(super) fn decode_bytes(bytes: &[u8]) -> Result<Pixels, String> {
            let data = CFData::from_bytes(bytes);
            // SAFETY: `data` 是有效的 CFData；返回值按 Create 规则持有，交给 `CFRetained` 释放。
            let source = unsafe {
                CFRetained::from_raw(
                    CGImageSourceCreateWithData(&data, None)
                        .ok_or_else(|| "ImageIO: failed to create image source".to_owned())?,
                )
            };
            // SAFETY: `source` 是有效的 `CGImageSourceRef`；返回值按 Create 规则持有。
            let image = unsafe {
                CFRetained::from_raw(
                    CGImageSourceCreateImageAtIndex(&source, 0, None)
                        .ok_or_else(|| "ImageIO: failed to decode image".to_owned())?,
                )
            };

            let orig_w = CGImage::width(Some(&image));
            let orig_h = CGImage::height(Some(&image));
            if orig_w == 0 || orig_h == 0 {
                return Err("ImageIO: empty image dimensions".to_owned());
            }
            if (orig_w as u64).saturating_mul(orig_h as u64) > PIXELS_MAX {
                return Err("ImageIO: image exceeds pixel limit".to_owned());
            }

            let long = orig_w.max(orig_h);
            let (dst_w, dst_h) = if long > KEEP_MAX as usize {
                let scale = f64::from(KEEP_MAX) / long as f64;
                (
                    (orig_w as f64 * scale).round().max(1.0) as usize,
                    (orig_h as f64 * scale).round().max(1.0) as usize,
                )
            } else {
                (orig_w, orig_h)
            };

            draw_cg_image_to_rgba(&image, dst_w, dst_h)
                .ok_or_else(|| "CoreGraphics: failed to rasterize image".to_owned())
        }

        pub(super) fn resize(src: &Pixels, dst_w: u32, dst_h: u32) -> Pixels {
            let dst_w = dst_w.max(1);
            let dst_h = dst_h.max(1);
            if src.width == 0 || src.height == 0 {
                return Pixels {
                    width: dst_w,
                    height: dst_h,
                    rgba: vec![0; dst_w as usize * dst_h as usize * 4],
                };
            }
            if src.width == dst_w && src.height == dst_h {
                return src.clone();
            }
            resize_via_cg(src, dst_w as usize, dst_h as usize)
                .unwrap_or_else(|| resize_nearest(src, dst_w, dst_h))
        }

        fn resize_nearest(src: &Pixels, dst_w: u32, dst_h: u32) -> Pixels {
            let sw = src.width.max(1) as usize;
            let sh = src.height.max(1) as usize;
            let dw = dst_w.max(1) as usize;
            let dh = dst_h.max(1) as usize;
            let mut rgba = vec![0u8; dw * dh * 4];
            if src.rgba.len() >= sw * sh * 4 {
                for y in 0..dh {
                    let sy = y * sh / dh;
                    for x in 0..dw {
                        let sx = x * sw / dw;
                        let s_off = (sy * sw + sx) * 4;
                        let d_off = (y * dw + x) * 4;
                        rgba[d_off..d_off + 4].copy_from_slice(&src.rgba[s_off..s_off + 4]);
                    }
                }
            }
            Pixels {
                width: dst_w,
                height: dst_h,
                rgba,
            }
        }

        fn resize_via_cg(src: &Pixels, dst_w: usize, dst_h: usize) -> Option<Pixels> {
            let src_w = src.width as usize;
            let src_h = src.height as usize;
            let expected = src_w.checked_mul(src_h)?.checked_mul(4)?;
            if src.rgba.len() < expected {
                return None;
            }
            let mut premul = premultiply_rgba(&src.rgba[..expected]);
            // SAFETY: `kCGColorSpaceSRGB` 是 CoreGraphics 导出的常量字符串。
            let space = CGColorSpace::with_name(Some(unsafe { kCGColorSpaceSRGB }))?;
            // SAFETY: `premul` 长度为 `src_w * src_h * 4`，在 `src_ctx` 释放前一直有效且不移动。
            let src_ctx = unsafe {
                CGBitmapContextCreate(
                    premul.as_mut_ptr().cast(),
                    src_w,
                    src_h,
                    8,
                    src_w * 4,
                    Some(&space),
                    CGImageAlphaInfo::PremultipliedLast.0,
                )
            }?;
            let cg_image = CGBitmapContextCreateImage(Some(&src_ctx))?;
            drop(src_ctx);
            draw_cg_image_to_rgba(&cg_image, dst_w, dst_h)
        }

        fn draw_cg_image_to_rgba(image: &CGImage, width: usize, height: usize) -> Option<Pixels> {
            // SAFETY: `kCGColorSpaceSRGB` 是 CoreGraphics 导出的常量字符串。
            let space = CGColorSpace::with_name(Some(unsafe { kCGColorSpaceSRGB }))?;
            let byte_len = width.checked_mul(height)?.checked_mul(4)?;
            let mut rgba = vec![0u8; byte_len];
            // SAFETY: `rgba` 有 `width * height * 4` 字节，每行 `width * 4` 字节；
            // 使用 `PremultipliedLast`（CoreGraphics 支持的标准 RGBA8 格式），在 `context`
            // 释放前 `rgba` 一直存活且不移动。
            let context = unsafe {
                CGBitmapContextCreate(
                    rgba.as_mut_ptr().cast(),
                    width,
                    height,
                    8,
                    width * 4,
                    Some(&space),
                    CGImageAlphaInfo::PremultipliedLast.0,
                )
            }?;
            CGContext::set_interpolation_quality(Some(&context), CGInterpolationQuality::High);
            let rect = CGRect::new(
                CGPoint::new(0.0, 0.0),
                CGSize::new(width as f64, height as f64),
            );
            CGContext::draw_image(Some(&context), rect, Some(image));
            CGContext::flush(Some(&context));
            drop(context);

            unpremultiply_rgba_in_place(&mut rgba);
            Some(Pixels {
                width: u32::try_from(width).ok()?,
                height: u32::try_from(height).ok()?,
                rgba,
            })
        }

        fn premultiply_rgba(straight: &[u8]) -> Vec<u8> {
            let mut out = Vec::with_capacity(straight.len());
            for &[r, g, b, a] in straight.as_chunks::<4>().0 {
                if a == 255 {
                    out.extend_from_slice(&[r, g, b, 255]);
                } else if a == 0 {
                    out.extend_from_slice(&[0, 0, 0, 0]);
                } else {
                    let a16 = u16::from(a);
                    let pr = ((u16::from(r) * a16 + 127) / 255) as u8;
                    let pg = ((u16::from(g) * a16 + 127) / 255) as u8;
                    let pb = ((u16::from(b) * a16 + 127) / 255) as u8;
                    out.extend_from_slice(&[pr, pg, pb, a]);
                }
            }
            out
        }

        fn unpremultiply_rgba_in_place(rgba: &mut [u8]) {
            for pixel in rgba.as_chunks_mut::<4>().0 {
                let a = pixel[3];
                if a == 0 {
                    pixel[0] = 0;
                    pixel[1] = 0;
                    pixel[2] = 0;
                } else if a < 255 {
                    let inv = 255.0 / f32::from(a);
                    pixel[0] = (f32::from(pixel[0]) * inv).round().min(255.0) as u8;
                    pixel[1] = (f32::from(pixel[1]) * inv).round().min(255.0) as u8;
                    pixel[2] = (f32::from(pixel[2]) * inv).round().min(255.0) as u8;
                }
            }
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn inflate_zlib_enforces_limit() {
            let raw = b"hello kitty graphics protocol!";
            let compressed = miniz_oxide::deflate::compress_to_vec_zlib(raw, 6);
            assert_eq!(inflate_zlib(&compressed, 64).unwrap(), raw);
            assert!(inflate_zlib(&compressed, 8).is_err());
        }

        #[test]
        fn imageio_decodes_png_and_resizes() {
            // 1x1 红色不透明 PNG（标准 sRGB）。
            const RED_1X1_PNG: &[u8] = &[
                0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48,
                0x44, 0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00,
                0x00, 0x1F, 0x15, 0xC4, 0x89, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x44, 0x41, 0x54, 0x78,
                0x9C, 0x63, 0xF8, 0xCF, 0xC0, 0xF0, 0x1F, 0x00, 0x05, 0x00, 0x01, 0xFF, 0x89, 0x99,
                0x3D, 0x1D, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
            ];
            let px = decode_bytes(RED_1X1_PNG).expect("ImageIO should decode 1x1 PNG");
            assert_eq!((px.width, px.height), (1, 1));
            assert_eq!(px.rgba, vec![255, 0, 0, 255]);

            let scaled = resize(&px, 4, 2);
            assert_eq!((scaled.width, scaled.height), (4, 2));
            assert_eq!(scaled.rgba.len(), 4 * 2 * 4);
            assert_eq!(&scaled.rgba[..4], &[255, 0, 0, 255]);
        }

        #[cfg(target_os = "linux")]
        #[test]
        fn gdk_pixbuf_decodes_gif_and_svg() {
            // 1x1 红色 GIF89a
            const RED_1X1_GIF: &[u8] = &[
                0x47, 0x49, 0x46, 0x38, 0x39, 0x61, 0x01, 0x00, 0x01, 0x00, 0x80, 0x00, 0x00, 0xFF,
                0x00, 0x00, 0x00, 0x00, 0x00, 0x2C, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00, 0x01, 0x00,
                0x00, 0x02, 0x02, 0x44, 0x01, 0x00, 0x3B,
            ];
            let gif = decode_bytes(RED_1X1_GIF).expect("gdk-pixbuf should decode GIF");
            assert_eq!((gif.width, gif.height), (1, 1));
            assert_eq!(gif.rgba, vec![255, 0, 0, 255]);

            let svg = br##"<svg xmlns="http://www.w3.org/2000/svg" width="8" height="8"><rect width="8" height="8" fill="#00ff00"/></svg>"##;
            // 若系统已安装 `librsvg2-common`（SVG 加载器）则校验 SVG 解码；
            // 未安装时 `GError` 文案随系统语言本地化，跳过可选断言避免无头/非英文环境误报。
            if let Ok(svg_px) = decode_bytes(svg) {
                assert_eq!((svg_px.width, svg_px.height), (8, 8));
                assert_eq!(&svg_px.rgba[..4], &[0, 255, 0, 255]);
            }
        }
    }
}
