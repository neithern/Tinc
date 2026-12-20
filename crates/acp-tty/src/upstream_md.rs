//! 零拷贝挂载上游 `vendor/winc/crates/winc-preview/src/markdown.rs` 与 `convert.rs`，
//! 完整复用 Winc 的 `CommonMark` + GFM 解析器，不引入任何 GUI / `ImageIO` 依赖。

#[path = "../../../vendor/winc/crates/winc-preview/src"]
#[allow(unused_imports, dead_code, clippy::needless_range_loop)]
mod upstream {
    pub(crate) mod convert;
    pub(crate) mod markdown;
}

pub(crate) use upstream::convert;
pub(crate) use upstream::markdown;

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
            if let Some(inner) = s
                .strip_prefix("rgba(")
                .or_else(|| s.strip_prefix("rgb("))
                .and_then(|v| v.strip_suffix(')'))
            {
                let parts: Vec<&str> = inner.split(',').map(str::trim).collect();
                if parts.len() == 3 || parts.len() == 4 {
                    let r = parts[0].parse::<u8>().ok()?;
                    let g = parts[1].parse::<u8>().ok()?;
                    let b = parts[2].parse::<u8>().ok()?;
                    let a = if let Some(alpha_s) = parts.get(3) {
                        let f = alpha_s.parse::<f32>().ok()?.clamp(0.0, 1.0);
                        (f * 255.0).round() as u8
                    } else {
                        255
                    };
                    return Some([r, g, b, a]);
                }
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
