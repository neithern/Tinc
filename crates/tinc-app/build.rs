//! 构建期离线光栅化 19 个 Agent SVG 图标，运行时零 `resvg` 依赖。
//!
//! 每个图标按 64×64（满足 1x/2x/3x Retina 清晰缩放）预光栅化并无损压缩：
//! - 纯 `currentColor` 单色图标 → 单通道 RLE Alpha 掩码；
//! - 官方多色/渐变/滤镜图标 → 无头 QOI 压缩直通 RGBA；
//! - 混合图标（如 Kimi：`currentColor` 主体 + 固定蓝色圆点）→ 单色掩码 + 固定彩色层。

use std::env;
use std::fmt::Write as _;
use std::fs;
use std::path::Path;

const RASTER_SIZE: u32 = 64;

const AGENTS: &[(&str, &str)] = &[
    ("Claude", "claude"),
    ("Codex", "codex"),
    ("Agy", "agy"),
    ("OpenCode", "opencode"),
    ("Copilot", "copilot"),
    ("GrokBuild", "grok"),
    ("Qwen", "qwen"),
    ("Kimi", "kimi"),
    ("Aider", "aider"),
    ("Goose", "goose"),
    ("Amp", "amp"),
    ("Crush", "crush"),
    ("Droid", "droid"),
    ("Cline", "cline"),
    ("Kiro", "kiro"),
    ("OpenHands", "openhands"),
    ("Dsh | AgentKind::DshTty", "dsh"),
    ("Pi", "pi"),
    ("Pig", "pig"),
];

fn main() {
    let manifest_dir = env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR not set");
    let out_dir = env::var("OUT_DIR").expect("OUT_DIR not set");
    let assets_dir = Path::new(&manifest_dir).join("assets/agents");
    println!("cargo:rerun-if-changed={}", assets_dir.display());

    let mut code = String::with_capacity(64 * 1024);
    let _ = writeln!(
        code,
        "// 自动生成文件，请勿手动编辑（由 crates/tinc-app/build.rs 生成）。\n\
         const ICON_RASTER_SIZE: u32 = {RASTER_SIZE};\n\n\
         enum IconAsset {{\n\
             Mono(&'static [u8]),\n\
             Color(&'static [u8]),\n\
             Hybrid {{ mono: &'static [u8], color: &'static [u8] }},\n\
         }}\n"
    );

    let mut match_arms = String::new();
    for &(variant, stem) in AGENTS {
        let svg_path = assets_dir.join(format!("{stem}.svg"));
        println!("cargo:rerun-if-changed={}", svg_path.display());
        let svg = fs::read_to_string(&svg_path)
            .unwrap_or_else(|e| panic!("failed to read {}: {e}", svg_path.display()));

        let upper = stem.to_ascii_uppercase();
        if svg.contains("currentColor") {
            let rgba_a = rasterize_svg(&svg.replace("currentColor", "#ff0000"), RASTER_SIZE);
            let rgba_b = rasterize_svg(&svg.replace("currentColor", "#00ffff"), RASTER_SIZE);
            let n = (RASTER_SIZE * RASTER_SIZE) as usize;
            let mut mono_alpha = vec![0u8; n];
            let mut fixed_rgba = vec![0u8; n * 4];
            let mut has_fixed = false;

            for (i, alpha_slot) in mono_alpha.iter_mut().enumerate() {
                let off = i * 4;
                let pa = &rgba_a[off..off + 4];
                let pb = &rgba_b[off..off + 4];
                if pa[3] == 0 && pb[3] == 0 {
                    continue;
                }
                if pa == pb {
                    fixed_rgba[off..off + 4].copy_from_slice(pa);
                    has_fixed = true;
                } else {
                    *alpha_slot = pa[3].max(pb[3]);
                }
            }

            let mono_rle = encode_rle_alpha(&mono_alpha);
            write_byte_const(&mut code, &format!("ICON_{upper}_MONO"), &mono_rle);
            if has_fixed {
                let color_qoi = encode_qoi_rgba(&fixed_rgba);
                write_byte_const(&mut code, &format!("ICON_{upper}_COLOR"), &color_qoi);
                let _ = writeln!(
                    match_arms,
                    "        AgentKind::{variant} => IconAsset::Hybrid {{ mono: ICON_{upper}_MONO, color: ICON_{upper}_COLOR }},"
                );
            } else {
                let _ = writeln!(
                    match_arms,
                    "        AgentKind::{variant} => IconAsset::Mono(ICON_{upper}_MONO),"
                );
            }
        } else {
            let rgba = rasterize_svg(&svg, RASTER_SIZE);
            let color_qoi = encode_qoi_rgba(&rgba);
            write_byte_const(&mut code, &format!("ICON_{upper}_COLOR"), &color_qoi);
            let _ = writeln!(
                match_arms,
                "        AgentKind::{variant} => IconAsset::Color(ICON_{upper}_COLOR),"
            );
        }
    }

    let _ = writeln!(
        code,
        "fn icon_asset(kind: AgentKind) -> IconAsset {{\n    match kind {{\n{match_arms}    }}\n}}"
    );

    let out_path = Path::new(&out_dir).join("agent_icons_data.rs");
    fs::write(&out_path, code)
        .unwrap_or_else(|e| panic!("failed to write {}: {e}", out_path.display()));
}

fn write_byte_const(out: &mut String, name: &str, bytes: &[u8]) {
    let _ = write!(out, "const {name}: &[u8] = &[");
    for (i, b) in bytes.iter().enumerate() {
        if i % 24 == 0 {
            out.push_str("\n    ");
        }
        let _ = write!(out, "{b},");
    }
    out.push_str("\n];\n");
}

fn rasterize_svg(svg: &str, size: u32) -> Vec<u8> {
    let opts = resvg::usvg::Options::default();
    let resolvers = resvg::usvg::Resolvers::default();
    let tree = resvg::usvg::Tree::from_str(svg, &opts, &resolvers)
        .expect("bundled agent SVG must parse cleanly");
    let mut pixmap = resvg::tiny_skia::Pixmap::new(size, size).expect("pixmap allocation failed");

    let tree_size = tree.size();
    let tw = tree_size.width().max(1e-3);
    let th = tree_size.height().max(1e-3);
    let scale = size as f32 / tw.max(th);
    let tx = (size as f32 - tw * scale) * 0.5;
    let ty = (size as f32 - th * scale) * 0.5;
    let transform =
        resvg::tiny_skia::Transform::from_scale(scale, scale).post_translate(tx, ty);
    resvg::render(&tree, transform, &mut pixmap.as_mut());

    let n = (size * size) as usize;
    let mut out = vec![0u8; n * 4];
    for (i, p) in pixmap.pixels().iter().enumerate() {
        if p.alpha() == 0 {
            continue;
        }
        let c = p.demultiply();
        let off = i * 4;
        out[off] = c.red();
        out[off + 1] = c.green();
        out[off + 2] = c.blue();
        out[off + 3] = c.alpha();
    }
    out
}

fn encode_rle_alpha(alpha: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < alpha.len() {
        let val = alpha[i];
        let mut run = 1u8;
        while i + usize::from(run) < alpha.len() && alpha[i + usize::from(run)] == val && run < 255
        {
            run += 1;
        }
        out.push(run);
        out.push(val);
        i += usize::from(run);
    }
    out
}

fn qoi_hash(px: [u8; 4]) -> usize {
    (usize::from(px[0]) * 3
        + usize::from(px[1]) * 5
        + usize::from(px[2]) * 7
        + usize::from(px[3]) * 11)
        % 64
}

fn encode_qoi_rgba(rgba: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(rgba.len() / 4);
    let mut index = [[0u8; 4]; 64];
    let mut prev = [0u8, 0, 0, 255];
    let mut run = 0u8;
    let pixels = rgba.as_chunks::<4>().0;
    let last_idx = pixels.len().saturating_sub(1);

    for (i, &px) in pixels.iter().enumerate() {
        if px == prev {
            run += 1;
            if run == 62 || i == last_idx {
                out.push(0xC0 | (run - 1));
                run = 0;
            }
            continue;
        }
        if run > 0 {
            out.push(0xC0 | (run - 1));
            run = 0;
        }
        let h = qoi_hash(px);
        if index[h] == px {
            out.push(h as u8);
        } else {
            index[h] = px;
            if px[3] == prev[3] {
                let vr = px[0].wrapping_sub(prev[0]) as i8;
                let vg = px[1].wrapping_sub(prev[1]) as i8;
                let vb = px[2].wrapping_sub(prev[2]) as i8;
                let vg_r = vr.wrapping_sub(vg);
                let vg_b = vb.wrapping_sub(vg);
                if (-2..=1).contains(&vr) && (-2..=1).contains(&vg) && (-2..=1).contains(&vb) {
                    out.push(0x40 | (((vr + 2) as u8) << 4) | (((vg + 2) as u8) << 2) | ((vb + 2) as u8));
                } else if (-32..=31).contains(&vg)
                    && (-8..=7).contains(&vg_r)
                    && (-8..=7).contains(&vg_b)
                {
                    out.push(0x80 | ((vg + 32) as u8));
                    out.push((((vg_r + 8) as u8) << 4) | ((vg_b + 8) as u8));
                } else {
                    out.push(0xFE);
                    out.push(px[0]);
                    out.push(px[1]);
                    out.push(px[2]);
                }
            } else {
                out.push(0xFF);
                out.extend_from_slice(&px);
            }
        }
        prev = px;
    }
    out
}
