use grein_tui::clipboard::{copy_to_clipboard, encode_osc52};
use grein_tui::theme::{ThemePalette, ThemePreset};
use grein_tui::transcript::{
    MessageRole, ThreadTranscript, TranscriptBlock, TranscriptMessage, TranscriptPane,
    TranscriptViewport,
};
use ratatui::style::{Color, Modifier};
use ratatui::text::Line;

fn line_text(line: &Line<'_>) -> String {
    line.spans.iter().map(|s| s.content.as_ref()).collect()
}

fn lines_text(lines: &[Line<'_>]) -> Vec<String> {
    lines.iter().map(line_text).collect()
}

#[test]
fn test_viewport_keeps_auto_scroll_when_max_scroll_is_zero() {
    let mut vp = TranscriptViewport::new();
    assert!(vp.auto_scroll());
    assert_eq!(vp.max_scroll(), 0);

    vp.scroll_up(5);
    assert!(
        vp.auto_scroll(),
        "scroll_up with max_scroll == 0 must preserve auto_scroll"
    );
    assert_eq!(vp.scroll_offset(), 0);

    vp.scroll_to_top();
    assert!(
        vp.auto_scroll(),
        "scroll_to_top with max_scroll == 0 must preserve auto_scroll"
    );
    assert_eq!(vp.scroll_offset(), 0);

    // Subsequent growth should still auto-scroll to bottom
    vp.set_max_scroll(25);
    assert!(vp.auto_scroll());
    assert_eq!(vp.scroll_offset(), 25);

    // Once max_scroll > 0, scrolling up or to top disables auto_scroll
    vp.scroll_up(3);
    assert!(!vp.auto_scroll());
    assert_eq!(vp.scroll_offset(), 22);

    vp.scroll_to_top();
    assert!(!vp.auto_scroll());
    assert_eq!(vp.scroll_offset(), 0);

    // Backward-compat types remain usable
    let mut pane = TranscriptPane::new();
    let msg = TranscriptMessage::system("sys");
    assert_eq!(*msg.role(), MessageRole::System);
    pane.add_message(msg);
    assert_eq!(pane.message_count(), 1);
}

#[test]
fn test_thread_transcript_lifecycle_matching_and_auto_collapse() {
    let mut t = ThreadTranscript::new();
    assert!(t.is_empty());

    t.push_user("Explain\nthe diff");
    assert!(!t.is_empty());

    t.append_assistant_chunk("Checking ");
    t.append_assistant_chunk("files now.");
    assert_eq!(t.blocks.len(), 2);
    assert_eq!(
        t.blocks[1],
        TranscriptBlock::AssistantMarkdown {
            content: "Checking files now.".to_string(),
        }
    );

    // Two concurrent tool calls with same tool_name distinguished by id
    t.start_tool_call(
        Some("call-1".into()),
        "read_file",
        Some("a.rs".into()),
        None,
    );
    t.start_tool_call(
        Some("call-2".into()),
        "read_file",
        Some("b.rs".into()),
        None,
    );
    t.start_tool_call(None, "grep", Some("TODO".into()), None);

    // Complete call-1 (completed non-error tool calls default to collapsed: true)
    t.complete_tool_call(
        Some("call-1"),
        "read_file",
        "line1\nline2\nline3\nline4",
        false,
        None,
    );
    match &t.blocks[2] {
        TranscriptBlock::ToolCall {
            id,
            summary,
            completed,
            is_error,
            collapsed,
            ..
        } => {
            assert_eq!(id.as_deref(), Some("call-1"));
            assert_eq!(summary.as_deref(), Some("a.rs"));
            assert!(*completed);
            assert!(!*is_error);
            assert!(*collapsed);
        }
        other => panic!("expected ToolCall, got {other:?}"),
    }

    // Complete call-2 (is_error: true stays visible -> collapsed: false)
    t.complete_tool_call(Some("call-2"), "read_file", "1\n2\n3\n4\n5", true, None);
    match &t.blocks[3] {
        TranscriptBlock::ToolCall {
            completed,
            is_error,
            collapsed,
            ..
        } => {
            assert!(*completed);
            assert!(*is_error);
            assert!(!*collapsed);
        }
        other => panic!("expected ToolCall, got {other:?}"),
    }

    // Complete grep by tool_name (1 long line > 320 bytes -> collapsed)
    let long_line = "x".repeat(321);
    t.complete_tool_call(None, "grep", long_line, false, None);
    match &t.blocks[4] {
        TranscriptBlock::ToolCall {
            tool_name,
            completed,
            collapsed,
            ..
        } => {
            assert_eq!(tool_name, "grep");
            assert!(*completed);
            assert!(*collapsed);
        }
        other => panic!("expected ToolCall, got {other:?}"),
    }

    // Unmatched completion pushes new completed ToolCall
    t.complete_tool_call(Some("missing"), "stat", "ok", false, None);
    assert_eq!(t.blocks.len(), 6);

    // Shell pending + complete
    t.push_shell_pending("echo hi");
    let twenty_four = (1..=24)
        .map(|i| format!("l{i}"))
        .collect::<Vec<_>>()
        .join("\n");
    t.complete_shell("echo hi", twenty_four, String::new(), 0);
    match &t.blocks[6] {
        TranscriptBlock::ShellExecution {
            exit_code,
            collapsed,
            ..
        } => {
            assert_eq!(*exit_code, Some(0));
            assert!(!*collapsed, "24 lines should not auto-collapse");
        }
        other => panic!("expected ShellExecution, got {other:?}"),
    }

    // Unmatched shell > 24 lines auto-collapses
    let twenty_five = (1..=25)
        .map(|i| format!("l{i}"))
        .collect::<Vec<_>>()
        .join("\n");
    t.complete_shell("ls -la", twenty_five, "warn".into(), 1);
    match &t.blocks[7] {
        TranscriptBlock::ShellExecution {
            exit_code,
            collapsed,
            ..
        } => {
            assert_eq!(*exit_code, Some(1));
            assert!(*collapsed, "> 24 lines should auto-collapse");
        }
        other => panic!("expected ShellExecution, got {other:?}"),
    }

    t.push_join_note("Merged branch foo");
    t.push_error("Stream disconnected");
    assert_eq!(t.blocks.len(), 10);

    t.clear();
    assert!(t.is_empty());
}

#[test]
fn test_toggle_all_collapsible_behavior() {
    let mut t = ThreadTranscript::new();
    // 1-line tool call (expanded)
    t.complete_tool_call(None, "ping", "pong", false, None);
    // Multi-line tool call (6 lines -> collapsed)
    t.complete_tool_call(None, "read", "a\nb\nc\nd\ne\nf", false, None);
    // 2-line shell (initially expanded since <= 24)
    t.complete_shell("pwd", "/tmp\n/var".into(), String::new(), 0);
    // Empty completed tool call (even if marked collapsed, has empty output)
    t.blocks.push(TranscriptBlock::ToolCall {
        id: None,
        tool_name: "noop".into(),
        summary: None,
        output: String::new(),
        completed: true,
        is_error: false,
        collapsed: true,
        started_at_ms: None,
        completed_at_ms: None,
        live_status: None,
    });

    // Since "read" (non-empty) is collapsed, toggle_all_collapsible expands all & returns true
    assert!(t.toggle_all_collapsible());
    for block in &t.blocks {
        match block {
            TranscriptBlock::ToolCall { collapsed, .. }
            | TranscriptBlock::ShellExecution { collapsed, .. } => assert!(!*collapsed),
            _ => {}
        }
    }

    // Now none with non-empty output is collapsed -> collapses completed tool calls & multi-line shell & returns false
    assert!(!t.toggle_all_collapsible());
    match &t.blocks[0] {
        TranscriptBlock::ToolCall { collapsed, .. } => {
            assert!(*collapsed, "completed non-error tool call re-collapses");
        }
        _ => unreachable!(),
    }
    match &t.blocks[1] {
        TranscriptBlock::ToolCall { collapsed, .. } => {
            assert!(*collapsed, "multi-line tool output collapses");
        }
        _ => unreachable!(),
    }
    match &t.blocks[2] {
        TranscriptBlock::ShellExecution { collapsed, .. } => {
            assert!(*collapsed, "multi-line shell output collapses");
        }
        _ => unreachable!(),
    }

    // With only empty-output blocks, toggle should not report collapsed non-empty blocks
    let mut empty_only = ThreadTranscript::new();
    empty_only.blocks.push(TranscriptBlock::ToolCall {
        id: None,
        tool_name: "noop".into(),
        summary: None,
        output: String::new(),
        completed: true,
        is_error: false,
        collapsed: true,
        started_at_ms: None,
        completed_at_ms: None,
        live_status: None,
    });
    assert!(!empty_only.toggle_all_collapsible());
}

#[test]
fn test_latest_assistant_text_latest_code_block_and_plain_text() {
    let mut t = ThreadTranscript::new();
    assert_eq!(t.latest_assistant_text(), None);
    assert_eq!(t.latest_code_block(), None);

    t.push_user("Show examples");
    t.append_assistant_chunk("Here is Python:\n~~~python\nprint('hi')\n~~~\n");
    t.complete_tool_call(None, "bash", "ok", false, None);
    t.append_assistant_chunk(
        "And nested markdown:\n````markdown\n```rust\nfn main() {}\n```\n````\nDone.",
    );

    assert_eq!(
        t.latest_assistant_text().as_deref(),
        Some("And nested markdown:\n````markdown\n```rust\nfn main() {}\n```\n````\nDone.")
    );
    assert_eq!(
        t.latest_code_block().as_deref(),
        Some("```rust\nfn main() {}\n```")
    );

    t.complete_shell(
        "echo color",
        "\x1b[32mgreen_out\x1b[0m\n".into(),
        "err_line\n".into(),
        0,
    );
    t.push_join_note("Joined branch alpha");
    t.push_error("Something failed");

    let plain = t.full_plain_text();
    assert!(plain.contains("Show examples"));
    assert!(plain.contains("✦ Here is Python:\n~~~python\nprint('hi')\n~~~"));
    assert!(plain
        .contains("✦ And nested markdown:\n````markdown\n```rust\nfn main() {}\n```\n````\nDone."));
    assert!(!plain.contains("Assistant"));
    assert!(plain.contains("green_out"));
    assert!(!plain.contains("\x1b[32m"));
    assert!(plain.contains("err_line"));
    assert!(plain.contains("Joined branch alpha"));
    assert!(plain.contains("Something failed"));
    assert!(!t.latest_assistant_text().unwrap().contains('✦'));
    assert!(!t.latest_code_block().unwrap().contains('✦'));
}

#[test]
fn test_render_lines_user_assistant_join_error_and_tool_cards() {
    let mut t = ThreadTranscript::new();
    t.push_user("First line\nSecond line");
    t.append_assistant_chunk("Hello **world**");
    t.start_tool_call(Some("1".into()), "grep", Some("pattern".into()), None);
    t.complete_tool_call(Some("2"), "read_file", "1\n2\n3\n4\n5\n6", false, None);
    if let TranscriptBlock::ToolCall { summary, .. } = &mut t.blocks[3] {
        *summary = Some("src/lib.rs".into());
    }
    t.complete_tool_call(Some("3"), "write_file", "", true, None);
    t.push_join_note("Joined worker-1");
    t.push_error("Disk full");

    let rendered = t.render_lines(80);
    let texts = lines_text(&rendered);

    // UserTurn: green bold ❯ + green continuation
    let user_line0 = rendered
        .iter()
        .find(|l| line_text(l) == "❯ First line")
        .expect("user first line missing");
    assert_eq!(user_line0.spans[0].content, "❯ ");
    assert_eq!(user_line0.spans[0].style.fg, Some(Color::Green));
    assert!(user_line0.spans[0]
        .style
        .add_modifier
        .contains(Modifier::BOLD));
    assert_eq!(user_line0.spans[1].style.fg, Some(Color::Green));

    let user_line1 = rendered
        .iter()
        .find(|l| line_text(l) == "  Second line")
        .expect("user continuation line missing");
    assert_eq!(user_line1.spans[0].content, "  ");
    assert_eq!(user_line1.spans[0].style.fg, Some(Color::Green));
    assert_eq!(user_line1.spans[1].style.fg, Some(Color::Green));

    // AssistantMarkdown: inline cyan bold ✦ accent on prose, zero "Assistant" header
    assert!(
        texts.iter().all(|l| !l.contains("Assistant")),
        "Transcript must not render Assistant header: {texts:?}"
    );
    let asst_line = rendered
        .iter()
        .find(|l| line_text(l) == "✦ Hello world")
        .expect("Inline ✦ Assistant prose line missing");
    assert_eq!(asst_line.spans[0].content, "✦ ");
    assert_eq!(asst_line.spans[0].style.fg, Some(Color::Cyan));
    assert!(asst_line.spans[0]
        .style
        .add_modifier
        .contains(Modifier::BOLD));
    assert_eq!(asst_line.spans[1].content, "Hello ");
    assert_eq!(asst_line.spans[1].style.fg, None);
    assert_eq!(asst_line.spans[2].content, "world");
    assert!(asst_line.spans[2]
        .style
        .add_modifier
        .contains(Modifier::BOLD));

    // Running ToolCall: cyan ⚙ grep + DarkGray (pattern)
    let running_line = rendered
        .iter()
        .find(|l| line_text(l) == "⚙ grep (pattern)")
        .expect("running tool call missing");
    assert_eq!(running_line.spans[0].style.fg, Some(Color::Cyan));
    assert_eq!(running_line.spans[1].style.fg, Some(Color::DarkGray));

    // Collapsed completed ToolCall: ▶ ✓ read_file (src/lib.rs) · 6 lines  [Ctrl+O]
    let collapsed_line = rendered
        .iter()
        .find(|l| line_text(l) == "▶ ✓ read_file (src/lib.rs) · 6 lines  [Ctrl+O]")
        .expect("collapsed tool call card missing");
    assert!(collapsed_line
        .spans
        .iter()
        .any(|s| s.content == "✓" && s.style.fg == Some(Color::Green)));

    // Empty error tool call omits 0 lines and empty summary
    let empty_err_line = rendered
        .iter()
        .find(|l| line_text(l).contains("write_file"))
        .expect("empty error tool call missing");
    let empty_err_txt = line_text(empty_err_line);
    assert!(!empty_err_txt.contains("0 lines"));
    assert!(!empty_err_txt.contains("()"));
    assert!(empty_err_line
        .spans
        .iter()
        .any(|s| s.content == "✗" && s.style.fg == Some(Color::Red)));

    // JoinNote: DarkGray italic ↳ ...
    let join_line = rendered
        .iter()
        .find(|l| line_text(l) == "↳ Joined worker-1")
        .expect("join note missing");
    assert_eq!(join_line.spans[0].style.fg, Some(Color::DarkGray));
    assert!(join_line.spans[0]
        .style
        .add_modifier
        .contains(Modifier::ITALIC));

    // ErrorNotice: Red bold ✗ Error: ...
    let err_line = rendered
        .iter()
        .find(|l| line_text(l) == "✗ Error: Disk full")
        .expect("error notice missing");
    assert_eq!(err_line.spans[0].style.fg, Some(Color::Red));
    assert!(err_line.spans[0]
        .style
        .add_modifier
        .contains(Modifier::BOLD));
}

#[test]
fn test_render_lines_expanded_tool_diff_and_backtick_safety_and_shell_cards() {
    let mut t = ThreadTranscript::new();

    // Expanded tool call with backticks in output (must not be wrapped in 3-backtick markdown fences)
    t.blocks.push(TranscriptBlock::ToolCall {
        id: None,
        tool_name: "read_file".into(),
        summary: None,
        output: "```rust\nlet x = 1;\n```".into(),
        completed: true,
        is_error: false,
        collapsed: false,
        started_at_ms: None,
        completed_at_ms: None,
        live_status: None,
    });

    // Expanded tool call with unified diff output
    t.blocks.push(TranscriptBlock::ToolCall {
        id: None,
        tool_name: "apply_patch".into(),
        summary: Some("src/main.rs".into()),
        output: "--- a/src/main.rs\n+++ b/src/main.rs\n@@ -1,2 +1,2 @@\n-old\n+new\n ctx".into(),
        completed: true,
        is_error: false,
        collapsed: false,
        started_at_ms: None,
        completed_at_ms: None,
        live_status: None,
    });

    // Shell pending, collapsed, and expanded with backticks + ansi + stderr
    t.push_shell_pending("cargo build");
    t.blocks.push(TranscriptBlock::ShellExecution {
        command: "seq 30".into(),
        stdout: (1..=30)
            .map(|i| format!("{i}"))
            .collect::<Vec<_>>()
            .join("\n"),
        stderr: String::new(),
        exit_code: Some(0),
        collapsed: true,
    });
    t.complete_shell(
        "cat snippet.md",
        "\x1b[32mheader\x1b[0m\n```\ncode\n```".into(),
        "warn\n".into(),
        2,
    );

    let rendered = t.render_lines(80);
    let texts = lines_text(&rendered);

    // Expanded read_file shows ▼ ✓ read_file and gutter lines preserving literal ```rust
    assert!(texts.iter().any(|l| l == "▼ ✓ read_file"));
    assert!(texts.iter().any(|l| l == "│ ```rust"));
    assert!(texts.iter().any(|l| l == "│ let x = 1;"));
    assert!(texts.iter().any(|l| l == "│ ```"));

    // Diff lines get colorized inside │ gutter
    assert!(texts.iter().any(|l| l == "▼ ✓ apply_patch (src/main.rs)"));
    let hunk_line = rendered
        .iter()
        .find(|l| line_text(l) == "│ @@ -1,2 +1,2 @@")
        .expect("diff hunk missing");
    assert!(hunk_line
        .spans
        .iter()
        .any(|s| s.content.contains("@@") && s.style.fg == Some(Color::Cyan)));

    let del_line = rendered
        .iter()
        .find(|l| line_text(l) == "│ -old")
        .expect("diff deletion missing");
    assert!(del_line
        .spans
        .iter()
        .any(|s| s.content == "-old" && s.style.fg == Some(Color::Red)));

    let add_line = rendered
        .iter()
        .find(|l| line_text(l) == "│ +new")
        .expect("diff addition missing");
    assert!(add_line
        .spans
        .iter()
        .any(|s| s.content == "+new" && s.style.fg == Some(Color::Green)));

    // Shell pending
    assert!(texts.iter().any(|l| l == "$ cargo build"));

    // Shell collapsed
    let seq_hdr = rendered
        .iter()
        .find(|l| line_text(l) == "$ seq 30 (exit 0)")
        .expect("seq header missing");
    assert!(seq_hdr
        .spans
        .iter()
        .any(|s| s.content == "(exit 0)" && s.style.fg == Some(Color::Green)));
    assert!(texts.iter().any(|l| l == "▶ 30 lines  [Ctrl+O]"));

    // Shell expanded with backticks + ANSI + stderr
    let cat_hdr = rendered
        .iter()
        .find(|l| line_text(l) == "$ cat snippet.md (exit 2)")
        .expect("cat header missing");
    assert!(cat_hdr
        .spans
        .iter()
        .any(|s| s.content == "(exit 2)" && s.style.fg == Some(Color::Red)));
    let green_header = rendered
        .iter()
        .find(|l| line_text(l) == "header")
        .expect("shell ansi green line missing");
    assert_eq!(green_header.spans[0].style.fg, Some(Color::Green));
    assert!(texts.iter().any(|l| l == "code"));
    let stderr_hdr = rendered
        .iter()
        .find(|l| line_text(l) == "[stderr]")
        .expect("stderr header missing");
    assert_eq!(stderr_hdr.spans[0].style.fg, Some(Color::Red));
    assert!(texts.iter().any(|l| l == "warn"));
}

#[test]
fn test_clipboard_osc52_and_tmux_passthrough_and_headless_safety() {
    assert_eq!(encode_osc52("", false), "\x1b]52;c;\x07");
    assert_eq!(encode_osc52("f", false), "\x1b]52;c;Zg==\x07");
    assert_eq!(encode_osc52("fo", false), "\x1b]52;c;Zm8=\x07");
    assert_eq!(encode_osc52("foo", false), "\x1b]52;c;Zm9v\x07");
    assert_eq!(encode_osc52("🦀", false), "\x1b]52;c;8J+mgA==\x07");

    assert_eq!(
        encode_osc52("hello", true),
        "\x1bPtmux;\x1b\x1b]52;c;aGVsbG8=\x07\x1b\\"
    );

    // Must not panic in headless test environments
    let _ = copy_to_clipboard("hello clipboard");
}

#[test]
fn test_assistant_markdown_inline_accent_and_exact_width_wrapping() {
    // 18-char prose fits with 2-col "✦ " at width 20 on one line
    let mut fits = ThreadTranscript::new();
    fits.append_assistant_chunk("Alpha beta gamma12");
    let fits_lines = fits.render_lines(20);
    assert_eq!(lines_text(&fits_lines), vec!["✦ Alpha beta gamma12"]);
    assert_eq!(fits_lines[0].spans[0].content, "✦ ");
    assert_eq!(fits_lines[0].spans[0].style.fg, Some(Color::Cyan));
    assert!(fits_lines[0].spans[0]
        .style
        .add_modifier
        .contains(Modifier::BOLD));

    // 19-char prose overflows width 20 once "✦ " is prepended; authoritative wrap in wrap_styled_lines wraps without clipping
    let mut wraps = ThreadTranscript::new();
    wraps.append_assistant_chunk("Alpha beta gamma123\nSecond line");
    let wrapped_lines = grein_tui::markdown::wrap_styled_lines(wraps.render_lines(20), 20);
    let wrapped_texts = lines_text(&wrapped_lines);
    assert_eq!(
        wrapped_texts,
        vec!["✦ Alpha beta", "gamma123", "Second line"]
    );
    for line in &wrapped_lines {
        assert!(
            line.width() <= 20,
            "line exceeded width 20: {:?}",
            line_text(line)
        );
    }
    assert_eq!(wrapped_lines[0].spans[0].content, "✦ ");
    assert_eq!(wrapped_lines[0].spans[0].style.fg, Some(Color::Cyan));
    assert!(wrapped_lines[0].spans[0]
        .style
        .add_modifier
        .contains(Modifier::BOLD));

    // Single 19-char token wraps cleanly without clipping trailing characters
    let mut long_word = ThreadTranscript::new();
    long_word.append_assistant_chunk("1234567890123456789");
    let long_word_lines = grein_tui::markdown::wrap_styled_lines(long_word.render_lines(20), 20);
    assert_eq!(
        lines_text(&long_word_lines),
        vec!["✦", "1234567890123456789"]
    );
    for line in &long_word_lines {
        assert!(line.width() <= 20);
    }

    // Heading on first line keeps heading bold styling alongside cyan bold ✦
    let mut heading = ThreadTranscript::new();
    heading.append_assistant_chunk("# Auth Overview");
    let heading_lines = heading.render_lines(40);
    assert_eq!(lines_text(&heading_lines), vec!["✦ Auth Overview"]);
    assert_eq!(heading_lines[0].spans[0].style.fg, Some(Color::Cyan));
    assert!(heading_lines[0].spans[0]
        .style
        .add_modifier
        .contains(Modifier::BOLD));
    assert!(heading_lines[0]
        .spans
        .iter()
        .find(|s| s.content.contains("Auth Overview"))
        .unwrap()
        .style
        .add_modifier
        .contains(Modifier::BOLD));

    // Width 0 renders without wrapping or panic
    let zero_w = fits.render_lines(0);
    assert_eq!(lines_text(&zero_w), vec!["✦ Alpha beta gamma12"]);
}

#[test]
fn test_assistant_markdown_code_fence_empty_and_plain_text_contracts() {
    // Code block starting with ```rust puts standalone ✦ above flush column-0 code block
    let mut backtick = ThreadTranscript::new();
    backtick.append_assistant_chunk("```rust\nfn main() {}\n```");
    let bt_lines = backtick.render_lines(80);
    let bt_texts = lines_text(&bt_lines);
    assert_eq!(bt_texts[0], "✦");
    assert_eq!(bt_lines[0].spans[0].style.fg, Some(Color::Cyan));
    assert!(bt_lines[0].spans[0]
        .style
        .add_modifier
        .contains(Modifier::BOLD));
    assert_eq!(bt_texts[1], "╭─ rust ─ ⧉");
    assert_eq!(bt_texts[2], "fn main() {}");
    assert_eq!(bt_texts[3], "╰───");
    assert_eq!(backtick.full_plain_text(), "✦\n```rust\nfn main() {}\n```");
    assert_eq!(
        backtick.latest_assistant_text().as_deref(),
        Some("```rust\nfn main() {}\n```")
    );
    assert_eq!(
        backtick.latest_code_block().as_deref(),
        Some("fn main() {}")
    );

    // Code block starting at byte 0 with ~~~ puts standalone ✦ directly above flush code block
    let mut tilde_byte0 = ThreadTranscript::new();
    tilde_byte0.append_assistant_chunk("~~~sh\necho hi\n~~~");
    let tb0_lines = tilde_byte0.render_lines(80);
    let tb0_texts = lines_text(&tb0_lines);
    assert_eq!(tb0_texts, vec!["✦", "╭─ sh ─ ⧉", "echo hi", "╰───"]);
    assert_eq!(tb0_lines[0].spans[0].style.fg, Some(Color::Cyan));
    assert!(tb0_lines[0].spans[0]
        .style
        .add_modifier
        .contains(Modifier::BOLD));
    assert_eq!(tilde_byte0.full_plain_text(), "✦\n~~~sh\necho hi\n~~~");
    assert_eq!(tilde_byte0.latest_code_block().as_deref(), Some("echo hi"));

    // Code block starting after leading whitespace with ~~~ puts standalone ✦ above block
    let mut tilde = ThreadTranscript::new();
    tilde.append_assistant_chunk("  \n~~~python\nprint('ok')\n~~~");
    let tilde_lines = tilde.render_lines(80);
    let tilde_texts = lines_text(&tilde_lines);
    assert_eq!(tilde_texts[0], "✦");
    assert_eq!(tilde_lines[0].spans[0].style.fg, Some(Color::Cyan));
    assert!(tilde_lines[0].spans[0]
        .style
        .add_modifier
        .contains(Modifier::BOLD));
    assert!(tilde_texts.iter().any(|l| l == "╭─ python ─ ⧉"));
    assert!(tilde_texts.iter().any(|l| l == "print('ok')"));
    assert_eq!(
        tilde.full_plain_text(),
        "✦\n  \n~~~python\nprint('ok')\n~~~"
    );
    assert_eq!(tilde.latest_code_block().as_deref(), Some("print('ok')"));

    // Empty and whitespace-only AssistantMarkdown blocks render standalone ✦
    let mut empty_block = ThreadTranscript::new();
    empty_block.blocks.push(TranscriptBlock::AssistantMarkdown {
        content: String::new(),
    });
    let empty_lines = empty_block.render_lines(80);
    assert_eq!(lines_text(&empty_lines), vec!["✦"]);
    assert_eq!(empty_lines[0].spans[0].style.fg, Some(Color::Cyan));
    assert!(empty_lines[0].spans[0]
        .style
        .add_modifier
        .contains(Modifier::BOLD));
    assert_eq!(empty_block.full_plain_text(), "✦");
    assert_eq!(empty_block.latest_assistant_text(), None);

    let mut ws_block = ThreadTranscript::new();
    ws_block.append_assistant_chunk("   \n  ");
    let ws_lines = ws_block.render_lines(80);
    assert_eq!(lines_text(&ws_lines), vec!["✦"]);
    assert_eq!(ws_lines[0].spans[0].style.fg, Some(Color::Cyan));
    assert!(ws_lines[0].spans[0]
        .style
        .add_modifier
        .contains(Modifier::BOLD));
    assert_eq!(ws_block.full_plain_text(), "✦");
}

#[test]
fn test_user_turn_renders_full_markdown_and_fences_with_theme() {
    let palette = ThemePalette::from_preset(ThemePreset::CatppuccinLatte);

    let mut empty = ThreadTranscript::new();
    empty.push_user("");
    let empty_lines = empty.render_lines_with_theme(40, &palette);
    assert_eq!(lines_text(&empty_lines), vec!["❯ "]);
    assert_eq!(empty_lines[0].spans[0].style.fg, Some(palette.user_accent));
    assert!(empty_lines[0].spans[0]
        .style
        .add_modifier
        .contains(Modifier::BOLD));

    let mut t = ThreadTranscript::new();
    t.push_user("Check `inline` **bold** *ital* ~~gone~~\n```rust\n// comment\nlet n = 7;\n```\nWrap this long user sentence cleanly");
    let lines = t.render_lines_with_theme(26, &palette);
    let texts = lines_text(&lines);

    assert!(texts[0].starts_with("❯ "));
    for line_txt in &texts[1..] {
        assert!(
            line_txt.starts_with("  "),
            "continuation line must start with 2 spaces: {line_txt:?}"
        );
    }
    for line in &lines {
        assert!(
            line.width() <= 26,
            "user turn wrapped line exceeded 26 cols: {:?}",
            line_text(line)
        );
    }

    let has_inline_code = lines.iter().any(|l| {
        l.spans
            .iter()
            .any(|s| s.content == "inline" && s.style.fg == Some(palette.inline_code))
    });
    assert!(has_inline_code, "expected themed inline code in UserTurn");

    let has_bold = lines.iter().any(|l| {
        l.spans.iter().any(|s| {
            s.content == "bold"
                && s.style.fg == Some(palette.user_text)
                && s.style.add_modifier.contains(Modifier::BOLD)
        })
    });
    assert!(has_bold, "expected bold user_text in UserTurn");

    let has_italic = lines.iter().any(|l| {
        l.spans.iter().any(|s| {
            s.content == "ital"
                && s.style.fg == Some(palette.user_text)
                && s.style.add_modifier.contains(Modifier::ITALIC)
        })
    });
    assert!(has_italic, "expected italic user_text in UserTurn");

    let has_strike = lines.iter().any(|l| {
        l.spans.iter().any(|s| {
            s.content == "gone"
                && s.style.fg == Some(palette.user_text)
                && s.style.add_modifier.contains(Modifier::CROSSED_OUT)
        })
    });
    assert!(has_strike, "expected strikethrough user_text in UserTurn");

    let has_comment = lines.iter().any(|l| {
        l.spans
            .iter()
            .any(|s| s.content.contains("// comment") && s.style.fg == Some(palette.code_comment))
    });
    assert!(
        has_comment,
        "expected themed code comment in UserTurn fence"
    );
}

#[test]
fn test_assistant_markdown_leading_table_and_hr_emit_standalone_accent() {
    let palette = ThemePalette::default();

    for table_md in [
        "| A | B |\n| --- | --- |\n| 1 | 2 |",
        "A | B\n--- | ---\n1 | 2",
    ] {
        let mut tr = ThreadTranscript::new();
        tr.append_assistant_chunk(table_md);
        let lines = tr.render_lines_with_theme(40, &palette);
        let texts = lines_text(&lines);
        assert_eq!(texts[0], "✦", "for table {table_md:?}: {texts:?}");
        assert!(
            texts[1].starts_with('┌'),
            "expected table top border on line 1 for {table_md:?}: {texts:?}"
        );
    }

    for hr_md in ["---\nNext", "***"] {
        let mut tr = ThreadTranscript::new();
        tr.append_assistant_chunk(hr_md);
        let lines = tr.render_lines_with_theme(24, &palette);
        let texts = lines_text(&lines);
        assert_eq!(texts[0], "✦", "for hr {hr_md:?}: {texts:?}");
        assert!(
            texts[1].starts_with("───"),
            "expected HR rule on line 1 for {hr_md:?}: {texts:?}"
        );
    }

    let mut quote_tr = ThreadTranscript::new();
    quote_tr.append_assistant_chunk("> quoted line");
    let quote_texts = lines_text(&quote_tr.render_lines_with_theme(40, &palette));
    assert_eq!(quote_texts, vec!["✦ │ quoted line"]);
}

#[test]
fn test_assistant_markdown_line_zero_prose_preserves_soft_wrap_meta_and_selection() {
    let mut app = grein_tui::app::App::default();
    app.thread_store.active_thread_id = "t1".to_string();
    let mut tr = ThreadTranscript::new();
    tr.append_assistant_chunk("Alpha beta gamma delta epsilon");
    app.thread_store.thread_blocks.insert("t1".to_string(), tr);
    grein_tui::runner::sync_thread_blocks_md(&mut app, "t1");

    let (wrapped, meta) =
        grein_tui::render::build_transcript_wrapped_lines_with_meta(&app, "t1", 18);
    assert_eq!(
        lines_text(&wrapped),
        vec!["✦ Alpha beta gamma", "delta epsilon"]
    );
    assert_eq!(
        meta,
        vec![
            grein_tui::markdown::LineMeta {
                soft_wrapped: false,
                joined_by_space: false,
                hanging_indent_cols: 0,
                ..grein_tui::markdown::LineMeta::default()
            },
            grein_tui::markdown::LineMeta {
                soft_wrapped: true,
                joined_by_space: true,
                hanging_indent_cols: 0,
                ..grein_tui::markdown::LineMeta::default()
            },
        ]
    );
    assert_eq!(
        grein_tui::selection::extract_lines_selection(&wrapped, &meta, (0, 0), (1, 18)),
        "✦ Alpha beta gamma delta epsilon"
    );
}

#[test]
fn test_code_fence_ansi_fence_and_shell_execution_never_trigger_list_hanging_indent() {
    let mut app = grein_tui::app::App::default();
    app.thread_store.active_thread_id = "t1".to_string();
    let mut tr = ThreadTranscript::new();
    tr.append_assistant_chunk(
        "- real bullet item wraps cleanly\n\n```rust\n1. code item wraps cleanly here\n• code bullet wraps cleanly here\n```\n\n```ansi\n1. ansi line wraps cleanly here\n2. ansi second wraps cleanly here\n```",
    );
    tr.complete_shell(
        "cat list.txt",
        "1. shell line wraps cleanly here\n2. second shell line wraps cleanly\n• bullet shell line wraps cleanly\n".to_string(),
        String::new(),
        0,
    );
    app.thread_store.thread_blocks.insert("t1".to_string(), tr);
    grein_tui::runner::sync_thread_blocks_md(&mut app, "t1");

    let (wrapped, meta) =
        grein_tui::render::build_transcript_wrapped_lines_with_meta(&app, "t1", 20);
    let texts = lines_text(&wrapped);

    for (idx, text) in texts.iter().enumerate() {
        if text.contains("code item")
            || text.contains("code bullet")
            || text.contains("ansi line")
            || text.contains("ansi second")
            || text.contains("shell line")
            || text.contains("bullet shell")
        {
            assert_eq!(
                meta[idx].hanging_indent_cols, 0,
                "unexpected hanging indent on non-list row {idx} ({text:?})"
            );
            if idx + 1 < meta.len() && meta[idx + 1].soft_wrapped {
                assert_eq!(
                    meta[idx + 1].hanging_indent_cols,
                    0,
                    "unexpected hanging indent on continuation of row {idx} ({:?})",
                    texts[idx + 1]
                );
            }
        }
    }
    assert!(
        meta.iter().any(|m| m.hanging_indent_cols == 4),
        "expected real markdown bullet to retain hanging indent: {meta:?}"
    );
    assert!(
        !texts
            .windows(2)
            .any(|w| w[0].contains("ansi") && w[1].is_empty()),
        "unexpected Option 1 blank line inside ansi fence: {texts:?}"
    );
    assert!(
        !texts
            .windows(2)
            .any(|w| w[0].contains("shell") && w[1].is_empty()),
        "unexpected Option 1 blank line inside shell output: {texts:?}"
    );
}

#[test]
fn test_assistant_markdown_leading_blank_lines_do_not_orphan_star() {
    let mut tr = ThreadTranscript::new();
    tr.append_assistant_chunk("\n\nLocal inspection finished:");
    let rendered = tr.render_lines(80);
    let texts = lines_text(&rendered);
    assert_eq!(texts, vec!["✦ Local inspection finished:"]);
    assert_eq!(rendered[0].spans[0].content, "✦ ");
    assert_eq!(rendered[0].spans[0].style.fg, Some(Color::Cyan));
    assert!(rendered[0].spans[0]
        .style
        .add_modifier
        .contains(Modifier::BOLD));

    let mut ws_bullets = ThreadTranscript::new();
    ws_bullets.append_assistant_chunk("  \n\n- first bullet\n- second bullet");
    let bullet_texts = lines_text(&ws_bullets.render_lines(80));
    assert_eq!(bullet_texts, vec!["✦ • first bullet", "• second bullet"]);

    let mut only_ws = ThreadTranscript::new();
    only_ws.append_assistant_chunk("\n\n   \n");
    assert_eq!(lines_text(&only_ws.render_lines(80)), vec!["✦"]);
}

#[test]
fn test_user_turn_code_fence_preserves_link_and_inline_code_meta() {
    let mut app = grein_tui::app::App::default();
    app.thread_store.active_thread_id = "t-user-fence".to_string();
    let mut tr = ThreadTranscript::new();
    tr.push_user("```rust\nlet x = 1;\n```\nSee `cargo test` at [docs](https://example.com/fence)");
    app.thread_store
        .thread_blocks
        .insert("t-user-fence".to_string(), tr);
    grein_tui::runner::sync_thread_blocks_md(&mut app, "t-user-fence");

    let (wrapped, meta) =
        grein_tui::render::build_transcript_wrapped_lines_with_meta(&app, "t-user-fence", 60);
    let texts = lines_text(&wrapped);
    let prose_row = texts
        .iter()
        .position(|l| l.contains("See cargo test at docs"))
        .unwrap_or_else(|| panic!("missing prose row after user code fence: {texts:?}"));
    assert_eq!(meta[prose_row].inline_code_ranges.len(), 1);
    assert_eq!(
        (
            meta[prose_row].inline_code_ranges[0].col_start,
            meta[prose_row].inline_code_ranges[0].col_end
        ),
        (4, 13)
    );
    assert_eq!(
        meta[prose_row].link_at(18),
        Some("https://example.com/fence")
    );
    assert_eq!(
        meta[prose_row].link_at(21),
        Some("https://example.com/fence")
    );
    assert_eq!(meta[prose_row].link_at(22), None);
}

#[test]
fn test_user_turn_wrapped_bullet_preserves_full_hanging_indent() {
    let mut app = grein_tui::app::App::default();
    app.thread_store.active_thread_id = "t-user-bullet".to_string();
    let mut tr = ThreadTranscript::new();
    tr.push_user("- alpha beta gamma");
    app.thread_store
        .thread_blocks
        .insert("t-user-bullet".to_string(), tr);
    grein_tui::runner::sync_thread_blocks_md(&mut app, "t-user-bullet");

    let (wrapped, meta) =
        grein_tui::render::build_transcript_wrapped_lines_with_meta(&app, "t-user-bullet", 16);
    assert_eq!(lines_text(&wrapped), vec!["❯ • alpha beta", "    gamma"]);
    assert_eq!(meta[1].hanging_indent_cols, 4);
    assert_eq!(
        grein_tui::selection::extract_lines_selection(&wrapped, &meta, (0, 0), (1, 16)),
        "❯ • alpha beta gamma"
    );
}
