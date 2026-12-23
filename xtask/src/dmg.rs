//! Tinc 打包共用的 macOS DMG 辅助模块：Finder 布局、卷背景、应用图标与版本/大小工具。
//!
//! 仅保留 `tinc_dmg` 实际复用的部分；完整 Winc 打包逻辑已移除。

use std::fs::File;
use std::io::BufWriter;
use std::path::Path;
use std::process::Command;
use std::time::Duration;

use crate::{root, run};

#[cfg(unix)]
pub(crate) mod finder;

/// dmg 窗口内容区的宽和高（点）。
///
/// 取自调参：640 点宽的内容区里并排放两个图标及其名字，400 点高容纳图标、名字和箭头。
pub(crate) const WINDOW: (u32, u32) = (640, 400);
/// 标题栏的高度（点）。
///
/// 窗口大小记录含标题栏，所以写进去的高度要加上标题栏高度。该值随系统版本变化，
/// 这里按 macOS 11+ 系统的标准窗口标题栏高度取 28 点。
#[cfg(unix)]
pub(crate) const TITLE_BAR: u32 = 28;
/// 背景图的高度（点）：内容区高度加上 80 点余量。各版本系统的标题栏高度不同，
/// 内容区以外的部分也需要背景，因此比 `WINDOW` 高。
const BACKGROUND_HEIGHT: u32 = 480;
/// 窗口左上角在屏幕上的位置（横、纵坐标，点）；超出屏幕时会被移回可见范围。
#[cfg(unix)]
pub(crate) const WINDOW_AT: (u32, u32) = (200, 120);
/// 图标的大小（点）；两个图标中心相距 320 点，图标加上名字的宽度小于该间距。
#[cfg(unix)]
pub(crate) const ICON_SIZE: f64 = 128.0;
/// 图标下面名字的字号（点）。
#[cfg(unix)]
pub(crate) const TEXT_SIZE: f64 = 12.0;
/// 应用图标的中心（内容区坐标，点）。
///
/// 比内容区的正中稍高，连同下面的名字整体在视觉上居中。
pub(crate) const APP_AT: (u32, u32) = (160, 186);
/// 「应用程序」替身的图标中心；背景上的箭头画在两个图标正中间。
pub(crate) const APPLICATIONS_AT: (u32, u32) = (480, 186);
/// 返回应用 `app` 的版本号（`Info.plist` 里的 `CFBundleShortVersionString`）。
///
/// # Errors
///
/// `PlistBuddy` 无法运行、读不到这一项时返回错误描述。
pub(crate) fn bundle_version(app: &Path) -> Result<String, String> {
    let output = Command::new("/usr/libexec/PlistBuddy")
        .args(["-c", "Print :CFBundleShortVersionString"])
        .arg(app.join("Contents/Info.plist"))
        .output()
        .map_err(|e| format!("无法运行 PlistBuddy：{e}"))?;
    let version = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    if !output.status.success() || version.is_empty() {
        return Err(format!("读不到 {} 的版本号", app.display()));
    }
    Ok(version)
}

/// `FinderInfo` 中的「带自定义图标」标志位（位 10）。
///
/// 置位后卷使用 `.VolumeIcon.icns` 作为图标。
#[cfg(unix)]
pub(crate) const HAS_CUSTOM_ICON: u16 = 0x0400;

/// 把 `path` 的文件信息（扩展属性 `com.apple.FinderInfo`，32 字节）的标志设为 `flags`。
///
/// # Errors
///
/// `xattr` 执行失败时返回原因。
#[cfg(unix)]
pub(crate) fn set_finder_flags(path: &Path, flags: u16) -> Result<(), String> {
    let mut info = [0u8; 32];
    // 文件和目录的标志都在第 8、9 字节。
    info[8..10].copy_from_slice(&flags.to_be_bytes());
    let hex: String = info.iter().map(|b| format!("{b:02x}")).collect();
    run(Command::new("xattr")
        .args(["-wx", "com.apple.FinderInfo", &hex])
        .arg(path))
}

/// 卸载挂在 `volume` 上的镜像。
///
/// 刚写完文件时系统可能还占着卷，等待后重试，最后强制卸载。
///
/// # Errors
///
/// 强制卸载也失败时返回原因。
pub(crate) fn detach(volume: &Path) -> Result<(), String> {
    for _ in 0..5 {
        let status = Command::new("hdiutil")
            .args(["detach", "-quiet"])
            .arg(volume)
            .status()
            .map_err(|e| format!("无法运行 hdiutil：{e}"))?;
        if status.success() {
            return Ok(());
        }
        std::thread::sleep(Duration::from_secs(1));
    }
    run(Command::new("hdiutil")
        .args(["detach", "-quiet", "-force"])
        .arg(volume))
}

/// 返回目录 `dir` 下所有文件的总字节数（不跟随符号链接）。
pub(crate) fn dir_size(dir: &Path) -> std::io::Result<u64> {
    let mut total = 0;
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        if kind.is_dir() {
            total += dir_size(&entry.path())?;
        } else if kind.is_file() {
            total += entry.metadata()?.len();
        }
    }
    Ok(total)
}

/// 画 dmg 窗口的背景：浅色的竖向渐变，两个图标正中间一个箭头。
///
/// 窗口有背景图时，系统不论外观总用深色文字绘制图标名称，所以背景用浅色。按 1 倍和 2 倍各画一张，
/// 用 `tiffutil` 合成一个 TIFF 写到 `output`，中间文件放在 `work` 下，完成后删除。
///
/// # Errors
///
/// 渲染、写文件、`tiffutil` 失败时返回原因。
pub(crate) fn dmg_background(work: &Path, output: &Path) -> Result<(), String> {
    let (w, h) = (WINDOW.0, BACKGROUND_HEIGHT);
    let fade = WINDOW.1;
    let (left, y) = APP_AT;
    let right = APPLICATIONS_AT.0;
    let x = (left + right) / 2;
    // 箭头长 64 点：杆从 x−32 到 x+32，头是两条 45° 的斜线，各伸出 12 点。
    let svg = format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="{w}" height="{h}" viewBox="0 0 {w} {h}">
  <defs>
    <linearGradient id="bg" x1="0" y1="0" x2="0" y2="{fade}" gradientUnits="userSpaceOnUse">
      <stop offset="0" stop-color="#FCFCFD"/>
      <stop offset="1" stop-color="#ECEEF2"/>
    </linearGradient>
  </defs>
  <rect width="{w}" height="{h}" fill="url(#bg)"/>
  <path d="M {x0} {y} H {x1} M {x2} {y0} L {x1} {y} L {x2} {y1}" fill="none"
        stroke="#9EA5B2" stroke-width="4" stroke-linecap="round" stroke-linejoin="round"/>
</svg>"##,
        x0 = x - 32,
        x1 = x + 32,
        x2 = x + 20,
        y0 = y - 12,
        y1 = y + 12,
    );
    let picture = winc_preview::svg::load(&svg, None, None)?;
    let one = work.join("background.png");
    let two = work.join("background@2x.png");
    write_png(&one, &picture.render(w, h))?;
    write_png(&two, &picture.render(w * 2, h * 2))?;
    // `tiffutil` 成功时也会报告写了几张图，只在失败时显示它的输出。
    let tiff = Command::new("tiffutil")
        .arg("-cathidpicheck")
        .arg(&one)
        .arg(&two)
        .arg("-out")
        .arg(output)
        .output()
        .map_err(|e| format!("无法运行 tiffutil：{e}"))?;
    if !tiff.status.success() {
        return Err(format!(
            "tiffutil 失败（{}）：{}",
            tiff.status,
            String::from_utf8_lossy(&tiff.stderr).trim()
        ));
    }
    let _ = std::fs::remove_file(&one);
    let _ = std::fs::remove_file(&two);
    Ok(())
}

/// `ICON_SOURCE` 中图标底板的宽度（像素），以 1024 × 1024 的画布计，即底板 `<rect>` 的 `width`。
///
/// 底板接近铺满画布，Windows、Linux 的图标按原样使用；macOS 的图标缩小到 [`MACOS_ICON_TILE`]。
pub(crate) const ICON_TILE: f32 = 920.0;

/// macOS 应用图标中底板的边长（像素），以 1024 × 1024 的画布计。
///
/// 依据 Apple Design Resources 中的 macOS 应用图标模板：底板 824 × 824，四周各留 100，留白用于
/// 系统绘制的阴影。macOS 15 及更早的版本按原样显示图标，底板超出该尺寸时，程序坞中的显示尺寸
/// 大于按模板制作的图标。
pub(crate) const MACOS_ICON_TILE: f32 = 824.0;

/// 读取并解析 workspace 根目录下的 SVG 文件 `path`。
pub(crate) fn load_svg(path: &str) -> Result<winc_preview::image::Picture, String> {
    let source = root().join(path);
    let text = std::fs::read_to_string(&source)
        .map_err(|e| format!("读不到 {}：{e}", source.display()))?;
    winc_preview::svg::load(&text, None, None)
}

/// 将应用图标渲染为边长 `size`（像素）的 macOS 图标。
///
/// 整个图标按 [`MACOS_ICON_TILE`] 与 [`ICON_TILE`] 之比缩小后居中放在透明画布上，底板因此位于
/// 模板规定的位置。
pub(crate) fn macos_icon(
    picture: &winc_preview::image::Picture,
    size: u32,
) -> winc_preview::image::Pixels {
    let inner = ((size as f32) * MACOS_ICON_TILE / ICON_TILE).round() as u32;
    let art = picture.render(inner, inner);
    let offset = (size - inner) / 2;
    let row = 4 * size as usize;
    let mut rgba = vec![0; row * size as usize];
    for y in 0..inner as usize {
        let from = &art.rgba[y * 4 * inner as usize..(y + 1) * 4 * inner as usize];
        let at = (y + offset as usize) * row + 4 * offset as usize;
        rgba[at..at + from.len()].copy_from_slice(from);
    }
    winc_preview::image::Pixels {
        width: size,
        height: size,
        rgba,
    }
}

/// 把 RGBA 像素（未预乘）写成 PNG。
fn write_png(path: &Path, pixels: &winc_preview::image::Pixels) -> Result<(), String> {
    let file = File::create(path).map_err(|e| format!("{}：{e}", path.display()))?;
    let mut encoder = png::Encoder::new(BufWriter::new(file), pixels.width, pixels.height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    encoder
        .write_header()
        .and_then(|mut writer| writer.write_image_data(&pixels.rgba))
        .map_err(|e| format!("{}：{e}", path.display()))
}
