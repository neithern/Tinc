//! `winc-config` 的 `Json` 模块零拷贝挂载，供独立 `acp-tty` 使用；不引入完整配置/主题依赖链。
//!
//! 上游模块内部有几个仅 Config 使用的 `pub(crate)` 辅助项，独立挂载时按依赖最小化需要忽略死代码告警。
#![allow(dead_code, missing_docs)]

mod json;
mod writer;

pub use json::Json;
pub use writer::{JsonWriter, json_string, write_json_str};
