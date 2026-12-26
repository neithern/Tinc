//! 复用上游 `vendor/winc/crates/winc-config/plugin.schema.json`，压缩写出 `plugin.schema.json.deflate`。

use std::path::PathBuf;

fn main() {
    const FILE: &str = "../../vendor/winc/crates/winc-config/plugin.schema.json";
    println!("cargo:rerun-if-changed={FILE}");
    let schema = std::fs::read_to_string(FILE).unwrap();
    let compact: String = schema.lines().map(str::trim_ascii).collect();
    let compressed = miniz_oxide::deflate::compress_to_vec(compact.as_bytes(), 9);
    let out = PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
    std::fs::write(out.join("plugin.schema.json.deflate"), compressed).unwrap();
}
