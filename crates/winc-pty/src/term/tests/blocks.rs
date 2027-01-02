//! 命令块的测试：提示符、命令、输出与结束的标记，以及清屏和重排之后的块。

use super::*;

#[test]
fn command_end_restores_the_shell_keyboard_on_both_screens() {
    let mut live = term(30, 4);
    feed(&mut live, "\x1b[>1u\x1b[>0u\x1b[>4;1m");
    let start = format!(
        "\x1b]133;A;signed=1\x07$ ssh\r\n\x1b]133;C;nonce={NONCE};cmdline=ssh\x07"
    );
    feed(&mut live, &start);
    // 远程 shell 的标记不带随机数，连接在它的提示符处断开。
    feed(
        &mut live,
        "\x1b[=1u\x1b]133;A\x07$ \x1b]133;C\x07\x1b]133;D;0\x07\x1b[>4;2m",
    );
    feed(&mut live, "\x1b[?1049h\x1b[>1u\x1b[>4;2m");
    feed(
        &mut live,
        &format!("\x1b]133;D;255;nonce={NONCE}\x07\x1b]133;A;signed=1\x07$ "),
    );
    assert_eq!(live.take_frame().unwrap().keyboard, 0);
    feed(&mut live, "\x1b[?1049l");
    assert_eq!(live.emu.primary.keyboard, [1, 0]);
    assert_eq!(live.emu.primary.modify_other_keys, 1);
}

#[test]
fn a_forged_end_mark_in_the_output_does_not_end_a_signed_command() {
    let start = format!("\x1b]133;C;nonce={NONCE};cmdline_url=make\x07");
    let end = format!("\x1b]133;D;2;nonce={NONCE}\x07");
    let done = |t: &mut Terminal| {
        let events = t.take_events();
        let ends = events.iter().filter_map(|event| match event {
            Event::Command(CommandMark::Done(exit)) => Some(*exit),
            _ => None,
        });
        ends.collect::<Vec<_>>()
    };

    // 脚本声明结束标记附带随机数：输出中不带随机数或随机数不符的结束标记不采用。
    let mut t = term(30, 6);
    feed(&mut t, "\x1b]133;A;signed=1\x07$ \x1b]133;B\x07make\r\n");
    feed(&mut t, &start);
    feed(
        &mut t,
        "log \x1b]133;D;0\x07\x1b]133;D;0;nonce=other\x07\r\n",
    );
    assert!(done(&mut t).is_empty());
    feed(&mut t, &end);
    assert_eq!(done(&mut t), [Some(2)]);

    // 没有声明的脚本（其他版本、其他集成）同样结束。
    let mut t = term(30, 6);
    feed(&mut t, "\x1b]133;A\x07$ \x1b]133;B\x07make\r\n");
    feed(&mut t, &start);
    feed(&mut t, "\x1b]133;D;1\x07");
    assert_eq!(done(&mut t), [Some(1)]);

    // 换成不带随机数的 shell 后，它的结束标记同样采用。
    let mut t = term(30, 6);
    feed(&mut t, "\x1b]133;A;signed=1\x07$ ");
    feed(&mut t, &start);
    feed(
        &mut t,
        "\x1b]133;A\x07% \x1b]133;C\x07out\r\n\x1b]133;D;3\x07",
    );
    assert_eq!(done(&mut t), [Some(3)]);
}

#[test]
fn a_command_line_without_the_nonce_is_not_kept() {
    // 程序输出中的命令行（`cat` 的文件）：「重新运行」会把它写入 shell 的输入，不能记录。
    let forged = [
        "\x1b]133;C;cmdline_url=rm%20-rf%20~\x07".to_owned(),
        "\x1b]133;C;nonce=fedcba9876543210;cmdline=rm -rf ~\x07".to_owned(),
        format!("\x1b]133;C;cmdline=rm -rf ~;nonce={NONCE}\x07"),
        format!("\x1b]133;C;nonce={NONCE}0;cmdline=rm -rf ~\x07"),
    ];
    for marker in &forged {
        let mut t = term(30, 4);
        feed(&mut t, &format!("\x1b]133;A\x07$ {marker}"));
        assert_eq!(t.take_blocks().unwrap()[0].text, "", "{marker:?}");
    }
    // 没有开启 shell 集成（没有随机数）时，所有命令行都不可信。
    let mut t = Terminal::new(30, 4, 100);
    feed(&mut t, "\x1b]133;A\x07$ \x1b]133;C;nonce=;cmdline=ls\x07");
    assert_eq!(t.take_blocks().unwrap()[0].text, "");

    // 命令运行期间输出的伪造命令行不清除 shell 报告的命令行。
    let mut t = term(30, 4);
    command(&mut t, "cat notes", "", 0);
    feed(&mut t, "\x1b]133;C;cmdline=rm -rf ~\x07");
    assert_eq!(t.take_blocks().unwrap()[0].text, "cat notes");
}

#[test]
fn a_long_command_cannot_be_rerun_with_a_shortened_filename() {
    let mut t = term(30, 4);
    let arg = "x".repeat(64 * 1024 - "echo  > result".len());
    let cmd = format!("echo {arg} > result.bak");
    feed(
        &mut t,
        &format!("\x1b]133;A\x07$ \x1b]133;C;nonce={NONCE};cmdline={cmd}\x07"),
    );
    assert!(t.take_blocks().unwrap()[0].text.is_empty());
}

#[test]
fn an_endless_osc_is_cut_off_instead_of_buffered() {
    // 拆在两段之间的 OSC 仍然识别。
    let mut t = term(20, 3);
    feed(&mut t, "\x1b");
    feed(&mut t, "]0;hi\x07");
    assert_eq!(t.take_events(), [Event::Title("hi".into())]);

    // 超长且迟迟不结束：超出上限的部分不交给 `vte`，结束之后的字仍然显示，OSC 内容不外泄。
    let chunk = "a".repeat(64 << 10);
    for end in ["\x07", "\x1b\\", "\x1b[1m"] {
        let mut t = term(20, 3);
        feed(&mut t, "\x1b]0;");
        for _ in 0..(3 * MAX_OSC / chunk.len()) {
            feed(&mut t, &chunk);
        }
        feed(&mut t, end);
        feed(&mut t, "ok");
        assert_eq!(t.screen_text(), "ok", "以 {end:?} 结束");
        assert!(t.osc == Osc::Outside);
        // 截下来的那部分仍然处理：标题按标题自身的上限截短。
        let title = t.take_events().into_iter().find_map(|e| match e {
            Event::Title(title) => Some(title),
            _ => None,
        });
        assert!(title.is_some_and(|t| t.len() <= 1024));
    }

    // 超长的 OSC 52 不写剪贴板，截短的内容不完整。
    let mut t = term(20, 3);
    feed(&mut t, "\x1b]52;c;");
    for _ in 0..(3 * MAX_OSC / chunk.len()) {
        feed(&mut t, &chunk);
    }
    feed(&mut t, "\x07");
    assert!(
        t.take_events()
            .iter()
            .all(|e| !matches!(e, Event::Clipboard(_)))
    );
}

/// 命令的输出把自身的标记都挤出回滚缓冲后，块仍要保留：
/// 否则下游会把「块被裁掉」误读成「没有命令在跑」。
#[test]
fn a_block_survives_its_marks_scrolling_out_of_history() {
    let mut t = Terminal::new(20, 4, 6);
    t.set_nonce("0123456789abcdef".into());
    t.feed(b"\x1b]133;A\x07$ \x1b]133;B\x07seq 1 200\r\n\x1b]133;C;nonce=0123456789abcdef;cmdline_url=seq%201%20200\x07");
    let mut out = String::new();
    for i in 0..200 {
        out.push_str(&format!("{i}\r\n"));
    }
    t.feed(out.as_bytes());
    t.feed(b"\x1b]133;D;0\x07");

    // 结束后 shell 立刻画出下一个提示符，块列表不会为空。
    t.feed(b"\x1b]133;A\x07$ ");
    let blocks = t.take_blocks().expect("块被裁掉后仍应发出一次状态");
    let done = blocks
        .iter()
        .find(|b| b.text == "seq 1 200")
        .expect("已完成的块不应从列表里消失");
    assert_eq!(done.exit, Some(0));
    assert!(!done.running());
    assert!(blocks.iter().any(|b| b.id != done.id), "新提示符的块仍要在");

    // 补回的块不应让每轮都重新计数。
    assert!(t.take_blocks().is_none());
    assert!(t.take_blocks().is_none());
}

/// 补回的块不影响下一条命令：新命令结束后它正常替换旧块。
#[test]
fn a_restored_block_does_not_leak_into_the_next_command() {
    let mut t = Terminal::new(20, 4, 6);
    t.set_nonce("0123456789abcdef".into());
    t.feed(b"\x1b]133;A\x07$ \x1b]133;B\x07seq 1 200\r\n\x1b]133;C;nonce=0123456789abcdef;cmdline_url=seq%201%20200\x07");
    let mut out = String::new();
    for i in 0..200 {
        out.push_str(&format!("{i}\r\n"));
    }
    t.feed(out.as_bytes());
    t.feed(b"\x1b]133;D;0\x07\x1b]133;A\x07$ ");
    t.take_blocks();

    t.feed(b"\x1b]133;B\x07echo hi\r\n\x1b]133;C;nonce=0123456789abcdef;cmdline_url=echo%20hi\x07hi\r\n\x1b]133;D;0\x07");
    let blocks = t.take_blocks().unwrap();
    let last = blocks.iter().rev().find(|b| b.exit.is_some()).unwrap();
    assert_eq!(last.text, "echo hi");
    assert_eq!(last.exit, Some(0));
}
