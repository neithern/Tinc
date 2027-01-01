//! 流式 Markdown 渲染库：供 `tinc-pty` 的 `md_filter` 与测试复用，不包含 GUI/PTY 服务端逻辑。

#![allow(missing_docs, dead_code, unused_imports, clippy::missing_errors_doc)]

mod md_render;
mod upstream_md;

pub use md_render::{AutoMarkdownStream, StreamAnsiRenderer, TableWidthMode};
pub(crate) use upstream_md::{convert, markdown, svg};
