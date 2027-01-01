//! `app/inline_agent.rs` 内联测试模块，按模块治理要求独立成文件。

use super::*;

#[test]
fn should_trigger_guard_rejects_alt_screen_active_agent_and_non_empty_line() {
    // 全部条件满足：允许触发
    assert!(should_trigger_inline_agent(
        true,
        false,
        Focus::Terminal,
        false,
        false,
        true,
        false,
        false,
        false,
        true,
        false
    ));
    // 禁用快捷指令总开关
    assert!(!should_trigger_inline_agent(
        false,
        false,
        Focus::Terminal,
        false,
        false,
        true,
        false,
        false,
        false,
        true,
        false
    ));
    // 已绑定自定义快捷键时，行首 `?` 自动失效
    assert!(!should_trigger_inline_agent(
        true,
        true,
        Focus::Terminal,
        false,
        false,
        true,
        false,
        false,
        false,
        true,
        false
    ));
    // 焦点不在终端
    assert!(!should_trigger_inline_agent(
        true,
        false,
        Focus::Find,
        false,
        false,
        true,
        false,
        false,
        false,
        true,
        false
    ));
    // 替代屏幕（vim / less / htop / TUI）禁止触发
    assert!(!should_trigger_inline_agent(
        true,
        false,
        Focus::Terminal,
        false,
        false,
        true,
        true,
        false,
        false,
        true,
        false
    ));
    // 前台命令正在运行（如 python3 REPL / cat）禁止触发
    assert!(!should_trigger_inline_agent(
        true,
        false,
        Focus::Terminal,
        false,
        false,
        true,
        false,
        true,
        false,
        true,
        false
    ));
    // 活跃 Agent 窗格（如 Claude Code）禁止劫持内置 `!`
    assert!(!should_trigger_inline_agent(
        true,
        false,
        Focus::Terminal,
        false,
        false,
        true,
        false,
        false,
        true,
        true,
        false
    ));
    // 非空命令行中间禁止误触发
    assert!(!should_trigger_inline_agent(
        true,
        false,
        Focus::Terminal,
        false,
        false,
        true,
        false,
        false,
        false,
        false,
        false
    ));
    // Shell Vi 模式刚按过 Esc（抑制态）禁止单字符 `?` 触发，透传给 Shell 执行 `Esc -> ?` 反向搜索
    assert!(!should_trigger_inline_agent(
        true,
        false,
        Focus::Terminal,
        false,
        false,
        true,
        false,
        false,
        false,
        true,
        true
    ));
}

#[test]
fn vi_esc_suppression_state_machine_handles_esc_reset_and_alt_screen() {
    use winit::keyboard::{Key, NamedKey};
    let mut state = InlineAgentState::default();
    let pane_id = 7u16;

    // 1. 替代屏幕下按 Esc 绝不置位抑制态
    let esc_action =
        classify_vi_esc_key(&Key::Named(NamedKey::Escape), None, false, false, false, false);
    assert_eq!(esc_action, ViEscAction::Suppress);
    state.apply_vi_esc_action(pane_id, true, esc_action);
    assert!(!state.is_vi_esc_suppressed(pane_id));

    // 2. 普通终端下按裸 Esc 置位，屏蔽 `?` 触发
    state.apply_vi_esc_action(pane_id, false, esc_action);
    assert!(state.is_vi_esc_suppressed(pane_id));
    assert!(!should_trigger_inline_agent(
        true,
        false,
        Focus::Terminal,
        false,
        false,
        true,
        false,
        false,
        false,
        true,
        state.is_vi_esc_suppressed(pane_id),
    ));

    // 3. 在 Vi Normal 下按 `?` 或 `j`/`k` 保持抑制态不误清
    let q_action = classify_vi_esc_key(
        &Key::Character("?".into()),
        Some('/'),
        false,
        false,
        false,
        true,
    );
    assert_eq!(q_action, ViEscAction::Keep);
    state.apply_vi_esc_action(pane_id, false, q_action);
    assert!(state.is_vi_esc_suppressed(pane_id));

    // 4. 按 `i` / `a` / `Enter` / `Ctrl+C` / `Ctrl+D` / `Ctrl+U` 均正确复位并恢复 `?`
    for (key, base, ctrl, shift) in [
        (Key::Character("i".into()), Some('i'), false, false),
        (Key::Character("a".into()), Some('a'), false, false),
        (Key::Character("I".into()), Some('i'), false, true),
        (Key::Named(NamedKey::Enter), None, false, false),
        (Key::Character("c".into()), Some('c'), true, false),
        (Key::Character("d".into()), Some('d'), true, false),
        (Key::Character("u".into()), Some('u'), true, false),
    ] {
        state.mark_vi_esc(pane_id);
        let act = classify_vi_esc_key(&key, base, ctrl, false, false, shift);
        assert_eq!(act, ViEscAction::Clear);
        state.apply_vi_esc_action(pane_id, false, act);
        assert!(!state.is_vi_esc_suppressed(pane_id));
        assert!(should_trigger_inline_agent(
            true,
            false,
            Focus::Terminal,
            false,
            false,
            true,
            false,
            false,
            false,
            true,
            state.is_vi_esc_suppressed(pane_id),
        ));
    }

    // 5. Ctrl+Shift+C 不应误判为裸 Ctrl+C 复位
    assert_eq!(
        classify_vi_esc_key(
            &Key::Character("C".into()),
            Some('c'),
            true,
            false,
            false,
            true
        ),
        ViEscAction::Keep
    );

    // 6. IME 单字符提交安全复位（`i`/`a`/`o`/`s`/`c` 及大写），多字符或不相关字符不误清
    assert!(is_vi_insert_trigger_text("i"));
    assert!(is_vi_insert_trigger_text("A"));
    assert!(!is_vi_insert_trigger_text("?"));
    assert!(!is_vi_insert_trigger_text("in"));
}

#[test]
fn shortcut_open_guard_respects_master_switch_and_bypasses_empty_prompt_and_vi_esc() {
    // 总开关开启时，即使不在空行或处于 vi_esc 抑制态，自定义快捷键仍可唤起
    assert!(should_open_inline_agent_via_shortcut(
        true,
        Focus::Terminal,
        false,
        false,
        true,
        false,
        false,
        false
    ));
    // 总开关关闭时，自定义快捷键同步停用
    assert!(!should_open_inline_agent_via_shortcut(
        false,
        Focus::Terminal,
        false,
        false,
        true,
        false,
        false,
        false
    ));
    // 替代屏幕、前台命令运行中、活跃 Agent 窗格、设置页/确认弹窗打开时仍禁止唤起
    assert!(!should_open_inline_agent_via_shortcut(
        true,
        Focus::Terminal,
        false,
        false,
        true,
        true,
        false,
        false
    ));
    assert!(!should_open_inline_agent_via_shortcut(
        true,
        Focus::Terminal,
        false,
        false,
        true,
        false,
        true,
        false
    ));
    assert!(!should_open_inline_agent_via_shortcut(
        true,
        Focus::Terminal,
        false,
        false,
        true,
        false,
        false,
        true
    ));
    assert!(!should_open_inline_agent_via_shortcut(
        true,
        Focus::Terminal,
        true,
        false,
        true,
        false,
        false,
        false
    ));
    assert!(!should_open_inline_agent_via_shortcut(
        true,
        Focus::Find,
        false,
        false,
        true,
        false,
        false,
        false
    ));
}

#[test]
fn empty_prompt_line_detects_prompts_and_rejects_mid_command_bang() {
    assert!(is_empty_prompt_line("", 0, false));
    assert!(is_empty_prompt_line("user@mac ~/Tinc % ", 18, true));
    // `Line::trimmed()` 裁掉行尾空格后 `cursor_col > before_cols` 仍应识别为空提示符
    assert!(is_empty_prompt_line("user@mac ~/Tinc %", 18, false));
    assert!(is_empty_prompt_line("$", 2, false));
    assert!(is_empty_prompt_line("~/Tinc ❯ ", 9, false));
    // 带右侧 RPROMPT（如时间/Git 分支）时，光标与右侧提示符间隔 ≥2 空格仍应识别为空提示符
    assert!(is_empty_prompt_line(
        "nanling ~/Projects/git/Tinc ❯                    17:59:35",
        30,
        true
    ));
    assert!(is_empty_prompt_line("$ ", 2, false));
    assert!(is_empty_prompt_line("PS C:\\Users\\dev> ", 17, false));

    // 普通命令中间绝不误触发
    assert!(!is_empty_prompt_line("user@mac ~/Tinc % echo foo", 26, true));
    assert!(!is_empty_prompt_line("user@mac ~/Tinc % git commit -m ", 32, true));
    // 重定向 `echo > ` 不应被误判为提示符
    assert!(!is_empty_prompt_line("user@mac ~/Tinc % echo > ", 25, false));
    // `echo $` 末尾无空格不应被误判为提示符
    assert!(!is_empty_prompt_line("user@mac ~/Tinc % echo $", 24, false));
    // Powerline / Nerd Font / Oh-My-Zsh 常见结尾符号兼容
    assert!(is_empty_prompt_line("➜  Tinc git:(main) ✗ ", 21, false));
    assert!(is_empty_prompt_line("ubuntu@box ~/Tinc  ", 20, false));

    // 光标退回提示符后但右侧已有命令文本，不触发
    assert!(!is_empty_prompt_line("user@mac ~/Tinc % ls -la", 18, true));
}

#[test]
fn prompt_idle_col_tracks_async_redraw_and_freezes_on_input() {
    let mut state = InlineAgentState::default();
    let pane_id = 3u16;

    // 首次提示符渲染，记录空闲列 6
    state.record_prompt_idle_col(pane_id, 10, 42, 6);
    assert!(state.is_at_osc133_idle_col(pane_id, 10, 42, 6));

    // 用户尚未输入时，异步提示符重绘（如 git 分支就绪）可更新空闲列
    state.record_prompt_idle_col(pane_id, 10, 42, 20);
    assert!(!state.is_at_osc133_idle_col(pane_id, 10, 42, 6));
    assert!(state.is_at_osc133_idle_col(pane_id, 10, 42, 20));

    // 用户开始输入后冻结，回显推进的光标列不得覆盖空闲列
    state.mark_prompt_user_typed(pane_id);
    state.record_prompt_idle_col(pane_id, 10, 42, 21);
    assert!(state.is_at_osc133_idle_col(pane_id, 10, 42, 20));
    assert!(!state.is_at_osc133_idle_col(pane_id, 10, 42, 21));

    // 切换到新提示符块时自动重置并重新允许更新
    state.record_prompt_idle_col(pane_id, 11, 45, 5);
    assert!(!state.is_at_osc133_idle_col(pane_id, 10, 42, 20));
    assert!(state.is_at_osc133_idle_col(pane_id, 11, 45, 5));
    state.record_prompt_idle_col(pane_id, 11, 45, 12);
    assert!(state.is_at_osc133_idle_col(pane_id, 11, 45, 12));

    // 清除窗格记录
    state.clear_pane(pane_id);
    assert!(!state.is_at_osc133_idle_col(pane_id, 11, 45, 12));
}

#[test]
fn duplicate_question_ime_guard_suppresses_once_and_clears_on_other_text() {
    let mut state = InlineAgentState::default();

    // 记录后首次 "?" 被抑制且消费守卫，紧随的二次 "?" 不再被抑制
    state.note_question_key_handled();
    assert!(state.consume_duplicate_question_ime("?"));
    assert!(!state.consume_duplicate_question_ime("?"));

    // 全角 "？" 同样在窗口内被抑制一次
    state.note_question_key_handled();
    assert!(state.consume_duplicate_question_ime("？"));
    assert!(!state.consume_duplicate_question_ime("？"));

    // 非问号文本返回 false 且同时清空守卫
    state.note_question_key_handled();
    assert!(!state.consume_duplicate_question_ime("a"));
    assert!(!state.consume_duplicate_question_ime("?"));
}

#[test]
fn trigger_text_and_double_question_escape_match_only_question_marks() {
    assert!(is_inline_agent_trigger_text("?"));
    assert!(is_inline_agent_trigger_text("？"));
    // 未按 Shift 的 `/` 与旧触发符 `!` 绝不触发
    assert!(!is_inline_agent_trigger_text("/"));
    assert!(!is_inline_agent_trigger_text("!"));
    assert!(!is_inline_agent_trigger_text("！"));

    assert!(should_escape_with_question(true, true, "?"));
    assert!(should_escape_with_question(true, true, "？"));
    assert!(!should_escape_with_question(true, true, "/"));
    assert!(!should_escape_with_question(true, true, "!"));
    assert!(!should_escape_with_question(false, true, "?"));
    assert!(!should_escape_with_question(true, false, "?"));
    assert!(!should_escape_with_question(true, true, "a"));
}

#[test]
fn next_installed_agent_cycles_and_wraps_around() {
    let mask = AgentKind::Claude.bit() | AgentKind::Codex.bit() | AgentKind::OpenCode.bit();
    assert_eq!(next_installed_agent(0, None), None);
    assert_eq!(next_installed_agent(mask, None), Some(AgentKind::Claude));
    assert_eq!(
        next_installed_agent(mask, Some(AgentKind::Claude)),
        Some(AgentKind::Codex)
    );
    assert_eq!(
        next_installed_agent(mask, Some(AgentKind::Codex)),
        Some(AgentKind::OpenCode)
    );
    assert_eq!(
        next_installed_agent(mask, Some(AgentKind::OpenCode)),
        Some(AgentKind::Claude)
    );
}

#[test]
fn resolve_initial_target_agent_falls_back_when_preferred_missing() {
    let mask = AgentKind::Codex.bit() | AgentKind::Agy.bit();
    assert_eq!(
        resolve_initial_target_agent(Some(AgentKind::Agy), mask),
        Some(AgentKind::Agy)
    );
    assert_eq!(
        resolve_initial_target_agent(Some(AgentKind::Claude), mask),
        Some(AgentKind::Codex)
    );
    assert_eq!(resolve_initial_target_agent(None, mask), Some(AgentKind::Codex));
    assert_eq!(resolve_initial_target_agent(Some(AgentKind::Claude), 0), None);
}

#[test]
fn resolve_remote_target_agent_honors_preferred_even_when_local_differs() {
    let local_only_claude = AgentKind::Claude.bit();
    // 远端窗格优先尊重优先目标 Agent，不受本机安装集合限制
    assert_eq!(
        resolve_remote_target_agent(Some(AgentKind::Codex), local_only_claude),
        AgentKind::Codex
    );
    // 未指定优先目标 Agent 时回退到本机首个已安装，再兜底 Claude
    assert_eq!(
        resolve_remote_target_agent(None, AgentKind::OpenCode.bit()),
        AgentKind::OpenCode
    );
    assert_eq!(resolve_remote_target_agent(None, 0), AgentKind::Claude);
    // 远端 Tab 循环使用全量内置 CLI Agent 掩码
    assert_eq!(
        next_installed_agent(REMOTE_AGENTS_MASK, Some(AgentKind::Claude)),
        Some(AgentKind::Codex)
    );
    // 已完成远端探测时：严格只选择远端实际已安装的 Agent，绝不呼出远端未安装的默认/本地 Agent
    let local_mask = AgentKind::Claude.bit();
    let remote_mask = AgentKind::Codex.bit() | AgentKind::OpenCode.bit();
    assert_eq!(
        resolve_remote_target_agent_with_probe(Some(AgentKind::Claude), Some(remote_mask), local_mask),
        Some(AgentKind::Codex)
    );
    assert_eq!(
        resolve_remote_target_agent_with_probe(Some(AgentKind::OpenCode), Some(remote_mask), local_mask),
        Some(AgentKind::OpenCode)
    );
    // 远端探测确认未安装任何 Agent 时返回 None，避免误呼出本机 Agent
    assert_eq!(
        resolve_remote_target_agent_with_probe(Some(AgentKind::Claude), Some(0), local_mask),
        None
    );
    // 尚未探测时（None）回退既有兜底策略
    assert_eq!(
        resolve_remote_target_agent_with_probe(Some(AgentKind::Codex), None, local_mask),
        Some(AgentKind::Codex)
    );
}

#[test]
fn wrap_inline_md_render_uses_helper_or_osc7502_markers_and_skips_acp_tty_and_json() {
    let helper = std::path::Path::new("/Applications/Tinc.app/Contents/MacOS/tinc-pty");
    let (local, wrapped) = wrap_inline_md_render("claude -p 'hi'", false, "", Some(helper));
    assert!(wrapped);
    assert_eq!(
        local,
        "/Applications/Tinc.app/Contents/MacOS/tinc-pty md-run -- claude -p 'hi'"
    );
    assert!(!local.contains("mktemp"));

    let (remote, wrapped) =
        wrap_inline_md_render("claude -p 'hi'", true, "", Some(helper));
    assert!(wrapped);
    assert!(remote.contains("md=start"));
    assert!(remote.contains("| cat"));
    assert!(!remote.contains("acp-tty"));

    let (dsh, wrapped) = wrap_inline_md_render(
        "/Applications/Tinc.app/Contents/MacOS/acp-tty --agent dsh --once --quiet -- 'hi'",
        false,
        "",
        Some(helper),
    );
    assert!(!wrapped);
    assert!(!dsh.contains("md=start"));
    assert!(!dsh.contains("md-run"));

    let (quoted_dsh, wrapped) = wrap_inline_md_render(
        "'/Users/My User/Tinc.app/Contents/MacOS/acp-tty' --agent dsh --once --quiet -- 'hi'",
        false,
        "",
        Some(helper),
    );
    assert!(!wrapped);
    assert!(!quoted_dsh.contains("md=start"));

    let (json_out, wrapped) = wrap_inline_md_render(
        "claude --output-format json -p 'hi'",
        false,
        "--output-format json",
        Some(helper),
    );
    assert!(!wrapped);
    assert!(!json_out.contains("md-run"));
}

#[test]
fn push_inline_agent_history_dedups_and_caps_at_20() {
    let mut hist = Vec::new();
    for i in 0..25 {
        push_inline_agent_history(&mut hist, &format!("cmd-{i}"));
    }
    assert_eq!(hist.len(), INLINE_AGENT_HISTORY_LIMIT);
    assert_eq!(hist.first().map(String::as_str), Some("cmd-5"));
    assert_eq!(hist.last().map(String::as_str), Some("cmd-24"));

    // 重复条目去重并移至最新
    push_inline_agent_history(&mut hist, "cmd-10");
    assert_eq!(hist.len(), INLINE_AGENT_HISTORY_LIMIT);
    assert_eq!(hist.last().map(String::as_str), Some("cmd-10"));
}

#[test]
fn pane_session_continue_tracks_agent_and_cwd() {
    let mut state = InlineAgentState::default();
    let claude = InlineAgentTarget::Builtin(AgentKind::Claude);
    let codex = InlineAgentTarget::Builtin(AgentKind::Codex);
    let dsh = InlineAgentTarget::Builtin(AgentKind::Dsh);
    let forge = InlineAgentTarget::Custom("Forge".to_owned());

    assert!(!state.can_continue_pane(1, &claude, b"/tmp/a"));

    state.record_pane_session(1, claude.clone(), b"/tmp/a".to_vec());
    assert!(state.can_continue_pane(1, &claude, b"/tmp/a"));
    // 切换目录、Agent 或窗格后不续接
    assert!(!state.can_continue_pane(1, &claude, b"/tmp/b"));
    assert!(!state.can_continue_pane(1, &codex, b"/tmp/a"));
    assert!(!state.can_continue_pane(2, &claude, b"/tmp/a"));

    // 不支持无交互续接的内置 Agent 即使记录也不返回可续接
    state.record_pane_session(1, dsh.clone(), b"/tmp/a".to_vec());
    assert!(!state.can_continue_pane(1, &dsh, b"/tmp/a"));

    // 自定义 Agent 支持按名称忽略大小写续接
    state.record_pane_session(1, forge.clone(), b"/tmp/a".to_vec());
    assert!(state.can_continue_pane(
        1,
        &InlineAgentTarget::Custom("forge".to_owned()),
        b"/tmp/a"
    ));
    assert!(!state.can_continue_pane(1, &forge, b"/tmp/b"));

    // 清除窗格后失效
    state.record_pane_session(1, codex.clone(), b"/tmp/b".to_vec());
    assert!(state.can_continue_pane(1, &codex, b"/tmp/b"));
    state.clear_pane(1);
    assert!(!state.can_continue_pane(1, &codex, b"/tmp/b"));
}

#[test]
fn pane_agent_remembered_per_pane_and_cleared_on_close() {
    let mut state = InlineAgentState::default();
    assert_eq!(state.pane_agent(1), None);
    state.record_pane_agent(1, InlineAgentTarget::Builtin(AgentKind::OpenCode));
    state.record_pane_agent(2, InlineAgentTarget::Builtin(AgentKind::Dsh));
    assert_eq!(
        state.pane_agent(1),
        Some(InlineAgentTarget::Builtin(AgentKind::OpenCode))
    );
    assert_eq!(
        state.pane_agent(2),
        Some(InlineAgentTarget::Builtin(AgentKind::Dsh))
    );

    // 同一窗格切换后覆盖为最新选择（支持自定义 Agent 目标）
    state.record_pane_agent(1, InlineAgentTarget::Custom("Forge".to_owned()));
    assert_eq!(
        state.pane_agent(1),
        Some(InlineAgentTarget::Custom("Forge".to_owned()))
    );
    assert_eq!(
        state.pane_agent(2),
        Some(InlineAgentTarget::Builtin(AgentKind::Dsh))
    );

    // 关闭窗格后仅清除对应窗格记录
    state.clear_pane(1);
    assert_eq!(state.pane_agent(1), None);
    assert_eq!(
        state.pane_agent(2),
        Some(InlineAgentTarget::Builtin(AgentKind::Dsh))
    );
}

#[test]
fn sync_continue_state_preserves_manual_choice_and_clears_when_unavailable() {
    let mut prompt = InlineAgentPrompt {
        pane_id: 1,
        field: TextField::default(),
        target_agent: Some(InlineAgentTarget::Builtin(AgentKind::Claude)),
        attach_error_ctx: false,
        continue_available: true,
        continue_session: false,
        is_remote: false,
    };
    // 手动从 ✨ 切换到 🔗 后，在持续可用时同步不应覆盖用户的选择
    prompt.continue_session = true;
    prompt.sync_continue_state(true, false);
    assert!(prompt.continue_available);
    assert!(prompt.continue_session);

    // 不可用（例如 extra_args 出现冲突参数）时双清
    prompt.sync_continue_state(false, false);
    assert!(!prompt.continue_available);
    assert!(!prompt.continue_session);

    // 重新变为可用时采用 default_on
    prompt.sync_continue_state(true, true);
    assert!(prompt.continue_available);
    assert!(prompt.continue_session);
}

#[test]
fn format_failed_command_context_truncates_long_output_and_strips_controls() {
    let mut lines = Vec::new();
    for i in 0..30 {
        lines.push(format!("line-{i:02}: {}", "x".repeat(90)));
    }
    lines.push("fatal:\x07 error\r\x1b[31m boom".to_owned());
    let ctx = format_failed_command_context("cargo\x07 test\r", 101, &lines);
    assert!(ctx.contains("Previous command failed (exit code 101):"));
    assert!(ctx.contains("$ cargo test"));
    assert!(ctx.contains("Output (tail, truncated):"));
    assert!(ctx.contains("fatal: error[31m boom"));
    // 控制字符已被清除
    assert!(!ctx.contains('\x07'));
    assert!(!ctx.contains('\r'));
    // 截断后总长度受控在 ~1.5 KiB 附近
    assert!(ctx.len() <= FAILED_CTX_MAX_BYTES + 160);
}

#[test]
fn compose_inline_prompt_attaches_context_only_when_present() {
    assert_eq!(
        compose_inline_prompt("  explain this\r\x07 ", None),
        "explain this"
    );
    let with_ctx = compose_inline_prompt(
        "fix it",
        Some("Previous command failed (exit code 1):\n$ make"),
    );
    assert!(with_ctx.starts_with("Previous command failed (exit code 1):"));
    assert!(with_ctx.ends_with("\n\nUser request:\nfix it"));
    // Tab 应被替换为空格，防止触发交互式 Shell 补全
    assert_eq!(compose_inline_prompt("a\tb", None), "a b");
}

#[test]
fn encode_inline_submit_bytes_protects_multiline_commands() {
    assert_eq!(
        encode_inline_submit_bytes("claude -p 'hi'", true),
        b"claude -p 'hi'\r"
    );
    assert_eq!(
        encode_inline_submit_bytes("claude -p 'a\nb'", true),
        b"\x1b[200~claude -p 'a\nb'\x1b[201~\r"
    );
    assert_eq!(
        encode_inline_submit_bytes("claude -p 'a\nb'", false),
        b"claude -p 'a b'\r"
    );
}
