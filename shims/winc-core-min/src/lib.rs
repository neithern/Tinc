//! `winc-core` 的 Markdown 围栏切词最小子集，供不依赖完整核心的 `acp-tty` 使用。
//!
//! 实现通过符号链接零拷贝挂载上游 `winc-core::text::fence`，不复制切词规则。

pub mod text;
