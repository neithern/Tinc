//! 将 `web/dist/{index.html,app.js,app.css}` 拷贝到 `OUT_DIR/dist` 供 `include_bytes!` 内嵌；
//! 在无 Node.js 或未构建前端产物的普通 `cargo clippy` / `cargo test` 环境中自动写入占位资产，
//! 仅在 `--profile gateway` 或显式设置 `TINC_WEB_REQUIRE_DIST=1` 时强制要求真实构建产物。

use std::path::PathBuf;

const FILES: &[(&str, &str)] = &[
    (
        "index.html",
        "<!doctype html><html lang=\"zh-CN\"><head><meta charset=\"utf-8\" /><meta name=\"viewport\" content=\"width=device-width, initial-scale=1\" /><title>Tinc Web</title><script type=\"module\" crossorigin src=\"/app.js\"></script><link rel=\"stylesheet\" crossorigin href=\"/app.css\"></head><body><div id=\"app\">Frontend assets not built. Run `npm ci && npm run build` in crates/tinc-web/web.</div></body></html>",
    ),
    ("app.js", ""),
    ("app.css", ""),
];

fn main() {
    let manifest_dir =
        PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR missing"));
    let out_dir = PathBuf::from(std::env::var_os("OUT_DIR").expect("OUT_DIR missing"));
    let src_dist = manifest_dir.join("web").join("dist");
    let dst_dist = out_dir.join("dist");

    println!("cargo::rerun-if-changed=web/dist");
    println!("cargo::rerun-if-env-changed=TINC_WEB_REQUIRE_DIST");

    std::fs::create_dir_all(&dst_dist).expect("failed to create OUT_DIR/dist");

    let all_present = FILES.iter().all(|(name, _)| src_dist.join(name).is_file());
    if all_present {
        for (name, _) in FILES {
            std::fs::copy(src_dist.join(name), dst_dist.join(name))
                .unwrap_or_else(|e| panic!("failed to copy web/dist/{name}: {e}"));
        }
        return;
    }

    let profile = std::env::var("PROFILE").unwrap_or_default();
    let require_dist = std::env::var("TINC_WEB_REQUIRE_DIST").as_deref() == Ok("1");
    if profile == "gateway" || require_dist {
        panic!(
            "crates/tinc-web/web/dist is incomplete; run `cd crates/tinc-web/web && npm ci && npm run build` before building with --profile gateway"
        );
    }

    for (name, fallback) in FILES {
        std::fs::write(dst_dist.join(name), fallback)
            .unwrap_or_else(|e| panic!("failed to write fallback {name}: {e}"));
    }
}
