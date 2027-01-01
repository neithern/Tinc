//! 多 AI Coding Agent 的统一标准 Skill（`~/.agents/skills/tinc/SKILL.md`）探测及安装包装。
//!
//! Skill/MCP 文档与路径安装实现位于 `tinc-support`，与 `tinc` CLI 共用单一来源。

pub use tinc_support::agent::{
    install_skill, is_skill_installed, mcp_json_snippet, uninstall_skill,
};

use super::{AgentKind, home_dir, is_agent_installed_in, search_path_dirs};

/// 仅探测并返回本机已安装的 AI Agent 列表（整批复用一次 `search_path_dirs`）。
pub fn detect_installed_agents() -> Vec<AgentKind> {
    let home = home_dir().ok();
    let dirs = search_path_dirs(home.as_deref());
    AgentKind::ALL
        .into_iter()
        .filter(|&kind| is_agent_installed_in(kind, &dirs))
        .collect()
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    #[test]
    fn skill_path_uses_unified_agents_dir() {
        let home = Path::new("/tmp/tinc-test-home");
        assert_eq!(
            tinc_support::agent::skill_path(home),
            home.join(".agents")
                .join("skills")
                .join("tinc")
                .join("SKILL.md")
        );
    }
}
