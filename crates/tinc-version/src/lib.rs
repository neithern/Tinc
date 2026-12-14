//! Tinc 产品版本号。
//!
//! 版本号写在仓库根目录的 `VERSION` 文件里，编译时嵌入。

/// 产品版本号，例如 `0.3.50`。
pub const VERSION: &str = include_str!("../../../VERSION").trim_ascii();
