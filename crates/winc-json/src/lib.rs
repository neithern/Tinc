//! 共享 JSON 解析与零分配序列化模块（供 `tinc-winc-config`、`tinc-app` 等模块单一来源复用）。
#![allow(dead_code, missing_docs)]

mod json;
mod writer;

pub use json::{Json, quote_into, write_block, write_object};
pub use writer::{JsonWriter, json_string, write_json_str};
