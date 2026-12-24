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

    /// 非 macOS 平台使用 `png` crate 解码 PNG 并按需等比缩放到 `KEEP_MAX` 以内。
    ///
    /// # Errors
    ///
    /// 数据不是有效 PNG、图片尺寸超限或解码失败时返回错误。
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
    mod non_macos {
        use std::io::Cursor;

        use super::{KEEP_MAX, PIXELS_MAX, Pixels};

        pub(super) fn decode_bytes(bytes: &[u8]) -> Result<Pixels, String> {
            let pixels = if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
                decode_png(bytes)?
            } else if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
                decode_jpeg(bytes)?
            } else if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
                decode_webp(bytes)?
            } else {
                return Err("image: unsupported format (expected PNG, JPEG or WebP)".to_owned());
            };
            let long = pixels.width.max(pixels.height);
            if long > KEEP_MAX {
                let scale = f64::from(KEEP_MAX) / f64::from(long);
                let dst_w = (f64::from(pixels.width) * scale).round().max(1.0) as u32;
                let dst_h = (f64::from(pixels.height) * scale).round().max(1.0) as u32;
                Ok(resize(&pixels, dst_w, dst_h))
            } else {
                Ok(pixels)
            }
        }

        fn validate_dimensions(tag: &str, w: u32, h: u32) -> Result<(), String> {
            if w == 0 || h == 0 {
                return Err(format!("{tag}: empty image dimensions"));
            }
            if u64::from(w).saturating_mul(u64::from(h)) > PIXELS_MAX {
                return Err(format!("{tag}: image exceeds pixel limit"));
            }
            Ok(())
        }

        fn rgb_to_rgba(raw: &[u8], w: u32, h: u32) -> Vec<u8> {
            let mut out = Vec::with_capacity((w as usize).saturating_mul(h as usize).saturating_mul(4));
            for chunk in raw.chunks_exact(3) {
                out.extend_from_slice(&[chunk[0], chunk[1], chunk[2], 255]);
            }
            out
        }

        fn decode_png(bytes: &[u8]) -> Result<Pixels, String> {
            let mut decoder = png::Decoder::new(Cursor::new(bytes));
            decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
            let mut reader = decoder
                .read_info()
                .map_err(|e| format!("png: failed to read header: {e}"))?;
            let info = reader.info();
            validate_dimensions("png", info.width, info.height)?;
            let buf_size = reader
                .output_buffer_size()
                .ok_or_else(|| "png: output buffer size overflow".to_owned())?;
            let mut buf = vec![0u8; buf_size];
            let frame = reader
                .next_frame(&mut buf)
                .map_err(|e| format!("png: failed to decode frame: {e}"))?;
            let raw = &buf[..frame.buffer_size()];
            let rgba = match frame.color_type {
                png::ColorType::Rgba => raw.to_vec(),
                png::ColorType::Rgb => rgb_to_rgba(raw, frame.width, frame.height),
                png::ColorType::GrayscaleAlpha => {
                    let mut out = Vec::with_capacity((frame.width as usize).saturating_mul(frame.height as usize).saturating_mul(4));
                    for chunk in raw.chunks_exact(2) {
                        out.extend_from_slice(&[chunk[0], chunk[0], chunk[0], chunk[1]]);
                    }
                    out
                }
                png::ColorType::Grayscale => {
                    let mut out = Vec::with_capacity((frame.width as usize).saturating_mul(frame.height as usize).saturating_mul(4));
                    for &g in raw {
                        out.extend_from_slice(&[g, g, g, 255]);
                    }
                    out
                }
                other => return Err(format!("png: unsupported color type {other:?}")),
            };
            Ok(Pixels {
                width: frame.width,
                height: frame.height,
                rgba,
            })
        }

        fn decode_jpeg(bytes: &[u8]) -> Result<Pixels, String> {
            use zune_jpeg::zune_core::colorspace::ColorSpace;
            use zune_jpeg::zune_core::options::DecoderOptions;

            let opts = DecoderOptions::default().jpeg_set_out_colorspace(ColorSpace::RGBA);
            let mut decoder = zune_jpeg::JpegDecoder::new_with_options(Cursor::new(bytes), opts);
            decoder
                .decode_headers()
                .map_err(|e| format!("jpeg: failed to read header: {e:?}"))?;
            let info = decoder
                .info()
                .ok_or_else(|| "jpeg: missing header info".to_owned())?;
            let w = u32::from(info.width);
            let h = u32::from(info.height);
            validate_dimensions("jpeg", w, h)?;
            let rgba = decoder
                .decode()
                .map_err(|e| format!("jpeg: failed to decode frame: {e:?}"))?;
            Ok(Pixels {
                width: w,
                height: h,
                rgba,
            })
        }

        fn decode_webp(bytes: &[u8]) -> Result<Pixels, String> {
            let mut decoder = image_webp::WebPDecoder::new(Cursor::new(bytes))
                .map_err(|e| format!("webp: failed to read header: {e:?}"))?;
            let (w, h) = decoder.dimensions();
            validate_dimensions("webp", w, h)?;
            let buf_size = decoder
                .output_buffer_size()
                .ok_or_else(|| "webp: output buffer size overflow".to_owned())?;
            let mut raw = vec![0u8; buf_size];
            decoder
                .read_image(&mut raw)
                .map_err(|e| format!("webp: failed to decode frame: {e:?}"))?;
            let rgba = if decoder.has_alpha() {
                raw
            } else {
                rgb_to_rgba(&raw, w, h)
            };
            Ok(Pixels {
                width: w,
                height: h,
                rgba,
            })
        }

        pub(super) fn resize(src: &Pixels, dst_w: u32, dst_h: u32) -> Pixels {
            let dst_w = dst_w.max(1);
            let dst_h = dst_h.max(1);
            if src.width == 0 || src.height == 0 || (src.width == dst_w && src.height == dst_h) {
                return src.clone();
            }
            let sw = src.width as usize;
            let sh = src.height as usize;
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
    }
}
