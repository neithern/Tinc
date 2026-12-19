//! `tinc-app` 用的轻量 `winc-preview` 替代包。
//!
//! - 图片部分：仅实现零拷贝挂载的 `winc-app/src/app/terminal/images.rs` 所需的最小图片接口
//!   （`Pixels`、`decode_bytes`、`inflate_zlib`、`resize`）；在 macOS 上直接使用系统
//!   `ImageIO` 与 `CoreGraphics` 解码和缩放图片，避免引入 `winc-backend`、`winc-i18n`、
//!   `zeno` 等重型预览依赖；
//! - Markdown 部分：通过 `#[path]` 零拷贝直接挂载上游 `vendor/winc/crates/winc-preview/src/markdown.rs`
//!   与 `convert.rs`，完整复用 Winc 的 `CommonMark` + GFM 解析器与 `SourceMap`。

#[path = "../../../vendor/winc/crates/winc-preview/src"]
#[allow(unused_imports, clippy::needless_range_loop)]
mod upstream {
    #[allow(dead_code)]
    pub(crate) mod convert;
    /// 零拷贝挂载上游 `winc-preview::markdown` 解析模块。
    pub mod markdown;
}

#[allow(unused_imports)]
pub(crate) use upstream::convert;
pub use upstream::markdown;

/// 供上游 `markdown/html.rs` 解析内联 HTML 颜色属性使用的轻量颜色解析器（不引入 `zeno`）。
pub(crate) mod svg {
    pub(crate) mod syntax {
        /// 解析 `#rgb` / `#rgba` / `#rrggbb` / `#rrggbbaa` 与常见 CSS 色名为 RGBA8。
        pub(crate) fn color(text: &str) -> Option<[u8; 4]> {
            let s = text.trim();
            if let Some(hex) = s.strip_prefix('#') {
                let bytes = hex.as_bytes();
                let nibble = |b: u8| -> Option<u8> {
                    match b {
                        b'0'..=b'9' => Some(b - b'0'),
                        b'a'..=b'f' => Some(b - b'a' + 10),
                        b'A'..=b'F' => Some(b - b'A' + 10),
                        _ => None,
                    }
                };
                return match bytes.len() {
                    3 | 4 => {
                        let r = nibble(bytes[0])? * 17;
                        let g = nibble(bytes[1])? * 17;
                        let b = nibble(bytes[2])? * 17;
                        let a = if bytes.len() == 4 {
                            nibble(bytes[3])? * 17
                        } else {
                            255
                        };
                        Some([r, g, b, a])
                    }
                    6 | 8 => {
                        let byte = |i: usize| Some((nibble(bytes[i])? << 4) | nibble(bytes[i + 1])?);
                        let r = byte(0)?;
                        let g = byte(2)?;
                        let b = byte(4)?;
                        let a = if bytes.len() == 8 { byte(6)? } else { 255 };
                        Some([r, g, b, a])
                    }
                    _ => None,
                };
            }
            match s.to_ascii_lowercase().as_str() {
                "black" => Some([0, 0, 0, 255]),
                "white" => Some([255, 255, 255, 255]),
                "red" => Some([255, 0, 0, 255]),
                "green" => Some([0, 128, 0, 255]),
                "blue" => Some([0, 0, 255, 255]),
                "yellow" => Some([255, 255, 0, 255]),
                "cyan" | "aqua" => Some([0, 255, 255, 255]),
                "magenta" | "fuchsia" => Some([255, 0, 255, 255]),
                "orange" => Some([255, 165, 0, 255]),
                "purple" => Some([128, 0, 128, 255]),
                "gray" | "grey" => Some([128, 128, 128, 255]),
                _ => None,
            }
        }
    }
}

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

    /// 非 macOS 平台占位实现。
    ///
    /// # Errors
    ///
    /// 始终返回不支持错误。
    #[cfg(not(target_os = "macos"))]
    pub fn decode_bytes(_bytes: &[u8]) -> Result<Pixels, String> {
        Err("ImageIO decoding is only supported on macOS".to_owned())
    }

    /// 将位图缩放到目标像素尺寸 `(dst_w, dst_h)`（高质量插值，保留透明通道）。
    #[cfg(target_os = "macos")]
    pub fn resize(src: &Pixels, dst_w: u32, dst_h: u32) -> Pixels {
        macos::resize(src, dst_w, dst_h)
    }

    /// 非 macOS 平台占位实现。
    #[cfg(not(target_os = "macos"))]
    pub fn resize(src: &Pixels, dst_w: u32, dst_h: u32) -> Pixels {
        let _ = (dst_w, dst_h);
        src.clone()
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

        #[cfg(target_os = "macos")]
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
