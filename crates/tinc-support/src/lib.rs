//! Tinc 轻量共享数据与平台辅助：中英双语辅助、CLI 手册源、Agent Skill/MCP 文档与安全路径工具。
//!
//! 仅依赖 `winc-config` / `winc-i18n` 与标准库，供 `tinc-cli` 与 `tinc-app` 共用，不引入 GUI 依赖。

#![allow(missing_docs, clippy::missing_errors_doc, clippy::missing_panics_doc)]
#![allow(unsafe_code)]

pub mod agent;
pub mod i18n;
pub mod lock;
pub mod manual;
pub mod paths;
pub mod theme_tokens;
