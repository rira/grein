use grein_tui::markdown::{
    parse_inline_spans, render_ansi_text, render_markdown_lines,
    render_markdown_lines_with_width_and_theme, wrap_styled_line, wrap_styled_lines,
};
use grein_tui::syntax::{
    highlight_code_line, highlight_code_line_with_comment_color, highlight_code_lines,
    safe_fence_for, Lang,
};
use grein_tui::theme::{ThemePalette, ThemePreset};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};

fn line_text(line: &Line<'_>) -> String {
    line.spans
        .iter()
        .map(|s| s.content.as_ref())
        .collect::<String>()
}

fn lines_text(lines: &[Line<'_>]) -> Vec<String> {
    lines.iter().map(line_text).collect()
}

fn find_span<'a>(line: &'a Line<'a>, needle: &str) -> &'a Span<'a> {
    line.spans
        .iter()
        .find(|s| s.content.contains(needle))
        .unwrap_or_else(|| panic!("expected span containing {needle:?} in {:?}", line.spans))
}

#[test]
fn test_safe_fence_for_backtick_runs() {
    assert_eq!(safe_fence_for(""), "```");
    assert_eq!(safe_fence_for("no backticks here"), "```");
    assert_eq!(safe_fence_for("single ` and double `` ticks"), "```");
    assert_eq!(safe_fence_for("embedded ```rust\ncode\n```"), "````");
    assert_eq!(safe_fence_for("five ````` ticks inside"), "``````");
}

#[test]
fn test_syntax_highlight_rust_tokens_and_multiline_block_comments() {
    let mut in_comment = false;

    let attr_line = highlight_code_line("  RS  ", "#[derive(Debug)]", &mut in_comment);
    assert!(!in_comment);
    assert_eq!(line_text(&attr_line), "#[derive(Debug)]");
    assert_eq!(
        find_span(&attr_line, "#[derive(Debug)]").style.fg,
        Some(Color::LightBlue)
    );

    let sig_line = highlight_code_line(
        "rust",
        "pub fn main() -> Result<usize, String> {",
        &mut in_comment,
    );
    let pub_span = find_span(&sig_line, "pub");
    assert_eq!(pub_span.style.fg, Some(Color::Magenta));
    assert!(pub_span.style.add_modifier.contains(Modifier::BOLD));
    assert_eq!(find_span(&sig_line, "Result").style.fg, Some(Color::Cyan));
    assert_eq!(find_span(&sig_line, "usize").style.fg, Some(Color::Cyan));
    assert_eq!(find_span(&sig_line, "String").style.fg, Some(Color::Cyan));

    let body_line = highlight_code_line(
        "rust",
        "println!(\"hi\", 42); let r = 0..10; // tail",
        &mut in_comment,
    );
    assert_eq!(
        find_span(&body_line, "println").style.fg,
        Some(Color::LightBlue)
    );
    assert_eq!(find_span(&body_line, "\"hi\"").style.fg, Some(Color::Green));
    assert_eq!(
        find_span(&body_line, "42").style.fg,
        Some(Color::LightYellow)
    );
    assert_eq!(
        find_span(&body_line, "0").style.fg,
        Some(Color::LightYellow)
    );
    assert_eq!(
        find_span(&body_line, "10").style.fg,
        Some(Color::LightYellow)
    );
    let comment_span = find_span(&body_line, "// tail");
    assert_eq!(comment_span.style.fg, Some(Color::DarkGray));
    assert!(comment_span.style.add_modifier.contains(Modifier::ITALIC));

    let lifetime_line = highlight_code_line(
        "rust",
        "fn borrow<'a, 'b>(x: &'a str, c: 'z') {}",
        &mut in_comment,
    );
    assert_ne!(find_span(&lifetime_line, "'a").style.fg, Some(Color::Green));
    assert_eq!(
        find_span(&lifetime_line, "'z'").style.fg,
        Some(Color::Green)
    );

    let block = "/* open\nstill comment\nclose */ let x = 7;\nlet /* inline */ y = 1;";
    let lines = highlight_code_lines("rust", block);
    assert_eq!(lines.len(), 4);
    assert_eq!(lines[0].spans[0].style.fg, Some(Color::DarkGray));
    assert!(lines[0].spans[0]
        .style
        .add_modifier
        .contains(Modifier::ITALIC));
    assert_eq!(lines[1].spans[0].style.fg, Some(Color::DarkGray));
    assert!(lines[1].spans[0]
        .style
        .add_modifier
        .contains(Modifier::ITALIC));
    assert_eq!(
        find_span(&lines[2], "close */").style.fg,
        Some(Color::DarkGray)
    );
    assert_eq!(find_span(&lines[2], "let").style.fg, Some(Color::Magenta));
    assert_eq!(find_span(&lines[2], "7").style.fg, Some(Color::LightYellow));
    assert_eq!(
        find_span(&lines[3], "/* inline */").style.fg,
        Some(Color::DarkGray)
    );
    assert_eq!(find_span(&lines[3], "1").style.fg, Some(Color::LightYellow));
}

#[test]
fn test_syntax_highlight_all_languages_and_neutral_plain() {
    let ts_lines = highlight_code_lines(
        "tsx",
        "@Injectable()\nexport async function get(id: string): Promise<number> { return 1; }",
    );
    assert_eq!(
        find_span(&ts_lines[0], "@Injectable").style.fg,
        Some(Color::LightBlue)
    );
    assert_eq!(
        find_span(&ts_lines[1], "export").style.fg,
        Some(Color::Magenta)
    );
    assert_eq!(
        find_span(&ts_lines[1], "string").style.fg,
        Some(Color::Cyan)
    );
    assert_eq!(
        find_span(&ts_lines[1], "1").style.fg,
        Some(Color::LightYellow)
    );

    let py_lines = highlight_code_lines(
        "python",
        "@dataclass\ndef greet(name: str) -> bool: # hi\n    return True",
    );
    assert_eq!(
        find_span(&py_lines[0], "@dataclass").style.fg,
        Some(Color::LightBlue)
    );
    assert_eq!(
        find_span(&py_lines[1], "def").style.fg,
        Some(Color::Magenta)
    );
    assert_eq!(find_span(&py_lines[1], "str").style.fg, Some(Color::Cyan));
    assert_eq!(
        find_span(&py_lines[1], "# hi").style.fg,
        Some(Color::DarkGray)
    );
    assert_eq!(
        find_span(&py_lines[2], "True").style.fg,
        Some(Color::Magenta)
    );

    let sh_lines = highlight_code_lines("bash", "if [ -n \"$HOME\" ]; then export N=3; fi # done");
    assert_eq!(find_span(&sh_lines[0], "if").style.fg, Some(Color::Magenta));
    assert_eq!(
        find_span(&sh_lines[0], "\"$HOME\"").style.fg,
        Some(Color::Green)
    );
    assert_eq!(
        find_span(&sh_lines[0], "# done").style.fg,
        Some(Color::DarkGray)
    );

    let json_lines = highlight_code_lines(
        "jsonc",
        "{\n  \"name\": \"grein\",\n  \"count\": 10,\n  \"ok\": true\n}",
    );
    assert_eq!(
        find_span(&json_lines[1], "\"name\"").style.fg,
        Some(Color::LightBlue)
    );
    assert_eq!(
        find_span(&json_lines[1], "\"grein\"").style.fg,
        Some(Color::Green)
    );
    assert_eq!(
        find_span(&json_lines[2], "10").style.fg,
        Some(Color::LightYellow)
    );
    assert_eq!(
        find_span(&json_lines[3], "true").style.fg,
        Some(Color::Magenta)
    );

    let toml_lines = highlight_code_lines("toml", "[package]\nname = \"grein\"\nport = 8080 # dev");
    assert_eq!(
        find_span(&toml_lines[0], "[package]").style.fg,
        Some(Color::LightBlue)
    );
    assert_eq!(
        find_span(&toml_lines[1], "name").style.fg,
        Some(Color::LightBlue)
    );
    assert_eq!(
        find_span(&toml_lines[1], "\"grein\"").style.fg,
        Some(Color::Green)
    );
    assert_eq!(
        find_span(&toml_lines[2], "8080").style.fg,
        Some(Color::LightYellow)
    );
    assert_eq!(
        find_span(&toml_lines[2], "# dev").style.fg,
        Some(Color::DarkGray)
    );

    let yaml_lines = highlight_code_lines("yml", "service: \"api\"\nenabled: true\nport: 9000");
    assert_eq!(
        find_span(&yaml_lines[0], "service").style.fg,
        Some(Color::LightBlue)
    );
    assert_eq!(
        find_span(&yaml_lines[0], "\"api\"").style.fg,
        Some(Color::Green)
    );
    assert_eq!(
        find_span(&yaml_lines[1], "true").style.fg,
        Some(Color::Magenta)
    );
    assert_eq!(
        find_span(&yaml_lines[2], "9000").style.fg,
        Some(Color::LightYellow)
    );

    let nix_lines = highlight_code_lines("nix", "let x = \"ok\"; in { inherit x; } # flake");
    assert_eq!(
        find_span(&nix_lines[0], "let").style.fg,
        Some(Color::Magenta)
    );
    assert_eq!(
        find_span(&nix_lines[0], "\"ok\"").style.fg,
        Some(Color::Green)
    );
    assert_eq!(
        find_span(&nix_lines[0], "# flake").style.fg,
        Some(Color::DarkGray)
    );

    let sql_lines = highlight_code_lines("sql", "select id from users where age > 18 -- adult");
    assert_eq!(
        find_span(&sql_lines[0], "select").style.fg,
        Some(Color::Magenta)
    );
    assert_eq!(
        find_span(&sql_lines[0], "18").style.fg,
        Some(Color::LightYellow)
    );
    assert_eq!(
        find_span(&sql_lines[0], "-- adult").style.fg,
        Some(Color::DarkGray)
    );

    let go_lines = highlight_code_lines("go", "func main() int { return 0 } // go");
    assert_eq!(
        find_span(&go_lines[0], "func").style.fg,
        Some(Color::Magenta)
    );
    assert_eq!(find_span(&go_lines[0], "int").style.fg, Some(Color::Cyan));
    assert_eq!(
        find_span(&go_lines[0], "0").style.fg,
        Some(Color::LightYellow)
    );

    let cpp_lines = highlight_code_lines("cpp", "#include <vector>\nint main() { return 0; }");
    assert_eq!(
        find_span(&cpp_lines[0], "#include").style.fg,
        Some(Color::LightBlue)
    );
    assert_eq!(find_span(&cpp_lines[1], "int").style.fg, Some(Color::Cyan));
    assert_eq!(
        find_span(&cpp_lines[1], "return").style.fg,
        Some(Color::Magenta)
    );

    let diff_lines = highlight_code_lines(
        "diff",
        "diff --git a/a.rs b/a.rs\nindex 111..222\n--- a/a.rs\n+++ b/a.rs\n@@ -1,2 +1,2 @@\n-old\n+new\n ctx",
    );
    for line in diff_lines.iter().take(4) {
        assert_eq!(line.spans[0].style.fg, Some(Color::Yellow));
        assert!(line.spans[0].style.add_modifier.contains(Modifier::BOLD));
    }
    assert_eq!(diff_lines[4].spans[0].style.fg, Some(Color::Cyan));
    assert!(diff_lines[4].spans[0]
        .style
        .add_modifier
        .contains(Modifier::BOLD));
    assert_eq!(diff_lines[5].spans[0].style.fg, Some(Color::Red));
    assert_eq!(diff_lines[6].spans[0].style.fg, Some(Color::Green));
    assert_eq!(diff_lines[7].spans[0].style.fg, Some(Color::Reset));

    for lang in ["text", "", "unknown_lang"] {
        let plain = highlight_code_lines(lang, "just plain text 123");
        assert_eq!(plain.len(), 1);
        assert!(plain[0]
            .spans
            .iter()
            .all(|s| s.style.fg == Some(Color::Reset)));
    }
}

#[test]
fn test_commonmark_fences_backticks_tildes_embedded_and_headers() {
    let md = "\
````markdown
```rust
let inside = 1;
```
````

~~~python
```
def hi():
    return 42
~~~

```
plain block
```

Inline ```ticks``` not fence.";

    let lines = render_markdown_lines(md);
    let texts = lines_text(&lines);

    assert_eq!(texts[0], "╭─ markdown ─ ⧉");
    assert_eq!(lines[0].spans[0].style.fg, Some(Color::DarkGray));
    assert_eq!(texts[1], "```rust");
    assert_eq!(lines[1].spans[0].style.fg, Some(Color::Magenta));
    assert_eq!(lines[1].spans[0].style.bg, None);
    assert!(!lines[1].spans[0].style.add_modifier.contains(Modifier::DIM));
    assert_eq!(texts[2], "let inside = 1;");
    assert_eq!(texts[3], "```");
    assert_eq!(texts[4], "╰───");
    assert_eq!(lines[4].spans[0].style.fg, Some(Color::DarkGray));

    assert_eq!(texts[6], "╭─ python ─ ⧉");
    assert_eq!(texts[7], "```");
    assert_eq!(texts[8], "def hi():");
    assert_eq!(find_span(&lines[8], "def").style.fg, Some(Color::Magenta));
    assert_eq!(texts[9], "    return 42");
    assert_eq!(texts[10], "╰───");

    assert_eq!(texts[12], "╭─── ⧉");
    assert_eq!(lines[12].spans[0].style.fg, Some(Color::DarkGray));
    assert_eq!(texts[13], "plain block");
    assert_eq!(lines[13].spans[0].content, "plain block");
    assert_eq!(lines[13].spans[0].style.fg, Some(Color::Magenta));
    assert_eq!(lines[13].spans[0].style.bg, None);
    assert!(!lines[13].spans[0]
        .style
        .add_modifier
        .contains(Modifier::DIM));
    assert_eq!(texts[14], "╰───");

    let last = lines.last().unwrap();
    assert_eq!(line_text(last), "Inline ticks not fence.");
    assert!(last.spans.iter().any(|s| s.content == "ticks"
        && s.style.fg == Some(Color::Magenta)
        && s.style.bg.is_none()));
}

#[test]
fn test_render_ansi_text_persists_style_across_lines() {
    let ansi = "\x1b[32mgreen_1\ngreen_2\x1b[0m\n[stderr]\n\x1b[31merr\x1b[0m";
    let lines = render_ansi_text(ansi);
    assert_eq!(
        lines_text(&lines),
        vec!["green_1", "green_2", "[stderr]", "err"]
    );
    assert_eq!(lines[0].spans[0].style.fg, Some(Color::Green));
    assert_eq!(lines[1].spans[0].style.fg, Some(Color::Green));
    assert_eq!(lines[2].spans[0].style.fg, Some(Color::Red));
    assert_eq!(lines[3].spans[0].style.fg, Some(Color::Red));
}

#[test]
fn test_multi_backtick_inline_code_spans() {
    let spans = parse_inline_spans("Use `` `foo` `` and **bold `` `bar` `` end**.");
    let joined: String = spans.iter().map(|s| s.content.as_ref()).collect();
    assert_eq!(joined, "Use `foo` and bold `bar` end.");

    assert!(spans
        .iter()
        .any(|s| s.content == "`foo`" && s.style.fg == Some(Color::White)));
    assert!(spans.iter().any(|s| {
        s.content == "`bar`"
            && s.style.fg == Some(Color::White)
            && s.style.add_modifier.contains(Modifier::BOLD)
    }));
}

#[test]
fn test_wrap_styled_line_and_lines_unicode_and_styles() {
    let s1 = Style::default().fg(Color::Cyan);
    let s2 = Style::default()
        .fg(Color::Magenta)
        .add_modifier(Modifier::BOLD);

    let line = Line::from(vec![
        Span::styled("hello ", s1),
        Span::styled("world_token_long", s2),
    ]);
    let wrapped = wrap_styled_line(line, 10);
    for l in &wrapped {
        assert!(l.width() <= 10, "line exceeded width 10: {:?}", l);
    }
    let joined_no_ws: String = lines_text(&wrapped)
        .concat()
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect();
    assert_eq!(joined_no_ws, "helloworld_token_long");
    assert!(wrapped.iter().any(|l| l
        .spans
        .iter()
        .any(|s| s.style == s1 && s.content.contains("hello"))));
    assert!(wrapped.iter().any(|l| l
        .spans
        .iter()
        .any(|s| s.style == s2 && s.content.contains("world"))));

    let wide = Line::from(Span::styled("🦀🦀🦀🦀 日本語テスト", s1));
    let wrapped_wide = wrap_styled_line(wide, 5);
    for l in &wrapped_wide {
        assert!(l.width() <= 5, "wide line width {} > 5: {:?}", l.width(), l);
    }
    let wide_rejoined: String = lines_text(&wrapped_wide)
        .concat()
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect();
    assert_eq!(wide_rejoined, "🦀🦀🦀🦀日本語テスト");

    let indented = Line::from(Span::raw("    alpha beta"));
    let wrapped_indent = wrap_styled_line(indented, 10);
    assert_eq!(lines_text(&wrapped_indent), vec!["    alpha", "beta"]);

    let empty = wrap_styled_line(Line::raw(""), 10);
    assert_eq!(empty.len(), 1);
    assert_eq!(line_text(&empty[0]), "");

    let batch = wrap_styled_lines(vec![Line::raw("one two three"), Line::raw("four five")], 7);
    assert!(batch.iter().all(|l| l.width() <= 7));
    assert_eq!(lines_text(&batch), vec!["one two", "three", "four", "five"]);
}

#[test]
fn test_assistant_accent_wrapping_and_fenced_headers() {
    let md = "## Assistant\nalpha beta gamma";
    let wrapped_11 = wrap_styled_lines(render_markdown_lines(md), 11);
    assert!(wrapped_11.iter().all(|l| l.width() <= 11));
    assert_eq!(lines_text(&wrapped_11), vec!["✦ alpha", "beta gamma"]);
    assert_eq!(wrapped_11[0].spans[0].style.fg, Some(Color::Cyan));
    assert!(wrapped_11[0].spans[0]
        .style
        .add_modifier
        .contains(Modifier::BOLD));

    let exact_12 = wrap_styled_lines(render_markdown_lines("## Agent (agy)\nalpha beta"), 12);
    assert_eq!(lines_text(&exact_12), vec!["✦ alpha beta"]);
    assert_eq!(exact_12[0].width(), 12);

    let fenced = "````markdown\n## Assistant\n## Agent (agy)\n````";
    assert_eq!(
        lines_text(&render_markdown_lines(fenced)),
        vec!["╭─ markdown ─ ⧉", "## Assistant", "## Agent (agy)", "╰───"]
    );
}

#[test]
fn test_themed_markdown_comment_color_inline_code_and_strikethrough() {
    let mut in_comment = false;
    let custom_comment = Color::Rgb(0xaa, 0xbb, 0xcc);
    let hl = highlight_code_line_with_comment_color(
        Lang::from_fence_tag("rust"),
        "let x = 1; // themed comment",
        &mut in_comment,
        custom_comment,
    );
    let comment_span = find_span(&hl, "// themed comment");
    assert_eq!(comment_span.style.fg, Some(custom_comment));
    assert!(comment_span.style.add_modifier.contains(Modifier::ITALIC));

    let strike_spans = parse_inline_spans("say ~~old~~ **new**");
    let strike_span = strike_spans
        .iter()
        .find(|s| s.content == "old")
        .expect("expected strikethrough span");
    assert!(strike_span
        .style
        .add_modifier
        .contains(Modifier::CROSSED_OUT));

    let palette = ThemePalette::from_preset(ThemePreset::TokyoNight);
    let md = "# User: check `code` here\n## Assistant\nUse `val`:\n```rust\n// note\nlet a = 1;\n```\n```\nplain fence\n```";
    let lines = render_markdown_lines_with_width_and_theme(md, 80, &palette);

    let user_line = lines
        .iter()
        .find(|l| line_text(l).contains("❯ check code here"))
        .expect("user line missing");
    assert_eq!(user_line.spans[0].style.fg, Some(palette.user_accent));
    assert_eq!(
        find_span(user_line, "check ").style.fg,
        Some(palette.user_text)
    );
    assert_eq!(
        find_span(user_line, "code").style.fg,
        Some(palette.inline_code)
    );
    assert_eq!(find_span(user_line, "code").style.bg, None);

    let asst_line = lines
        .iter()
        .find(|l| line_text(l).contains("Use val:"))
        .expect("assistant line missing");
    assert_eq!(
        find_span(asst_line, "val").style.fg,
        Some(palette.inline_code)
    );
    assert_eq!(find_span(asst_line, "val").style.bg, None);

    let plain_fence_line = lines
        .iter()
        .find(|l| line_text(l).contains("plain fence"))
        .expect("plain fence line missing");
    assert_eq!(
        find_span(plain_fence_line, "plain fence").style.fg,
        Some(palette.inline_code)
    );
    assert_eq!(find_span(plain_fence_line, "plain fence").style.bg, None);

    let fence_hdr = lines
        .iter()
        .find(|l| line_text(l) == "╭─ rust ─ ⧉")
        .expect("fence header missing");
    assert_eq!(fence_hdr.spans[0].style.fg, Some(palette.muted));

    let code_comment_line = lines
        .iter()
        .find(|l| line_text(l) == "// note")
        .expect("code comment line missing");
    assert_eq!(
        code_comment_line.spans[0].style.fg,
        Some(palette.code_comment)
    );
}

#[test]
fn test_themed_markdown_tables_headings_lists_rules_and_arrows() {
    let mut overrides = std::collections::BTreeMap::new();
    overrides.insert("table_border".to_string(), "#334455".to_string());
    overrides.insert("table_header".to_string(), "#8899aa".to_string());
    overrides.insert("heading".to_string(), "#ff88cc".to_string());
    let palette = ThemePalette::from_prefs(Some("tokyo-night"), &overrides);

    assert_eq!(palette.table_border, Color::Rgb(0x33, 0x44, 0x55));
    assert_eq!(palette.table_header, Color::Rgb(0x88, 0x99, 0xaa));
    assert_eq!(palette.heading, Color::Rgb(0xff, 0x88, 0xcc));

    let md = "\
# Main **Title**
## Sub `head_fn`

- bullet **item**
1. first **step**
  2. nested `cmd`

---
> quote line

Settings → Connections and A -> B or X => Y, keep `a -> b`.

| Col A | `Col B` |
| --- | --- |
| val1 | `code1` -> next |";

    let lines = render_markdown_lines_with_width_and_theme(md, 80, &palette);

    let h1 = lines
        .iter()
        .find(|l| line_text(l) == "Main Title")
        .expect("h1 missing");
    for span in &h1.spans {
        assert_eq!(span.style.fg, Some(palette.heading));
        assert!(span.style.add_modifier.contains(Modifier::BOLD));
    }

    let h2 = lines
        .iter()
        .find(|l| line_text(l) == "Sub head_fn")
        .expect("h2 missing");
    assert_eq!(find_span(h2, "Sub ").style.fg, Some(palette.heading));
    assert!(find_span(h2, "Sub ")
        .style
        .add_modifier
        .contains(Modifier::BOLD));
    assert_eq!(find_span(h2, "head_fn").style.fg, Some(palette.inline_code));
    assert!(find_span(h2, "head_fn")
        .style
        .add_modifier
        .contains(Modifier::BOLD));

    let bullet_line = lines
        .iter()
        .find(|l| line_text(l) == "• bullet item")
        .expect("bullet line missing");
    assert_eq!(bullet_line.spans[0].content, "• ");
    assert_eq!(
        bullet_line.spans[0].style.fg,
        Some(palette.accent_secondary)
    );
    assert_eq!(
        find_span(bullet_line, "bullet ").style.fg,
        Some(palette.text)
    );
    assert_eq!(find_span(bullet_line, "item").style.fg, Some(palette.text));
    assert!(find_span(bullet_line, "item")
        .style
        .add_modifier
        .contains(Modifier::BOLD));

    let num1_line = lines
        .iter()
        .find(|l| line_text(l) == "1. first step")
        .expect("numbered line 1 missing");
    assert_eq!(num1_line.spans[0].content, "1. ");
    assert_eq!(num1_line.spans[0].style.fg, Some(palette.accent_secondary));
    assert_eq!(find_span(num1_line, "first ").style.fg, Some(palette.text));
    assert!(find_span(num1_line, "step")
        .style
        .add_modifier
        .contains(Modifier::BOLD));

    let num2_line = lines
        .iter()
        .find(|l| line_text(l) == "  2. nested cmd")
        .expect("numbered line 2 missing");
    assert_eq!(num2_line.spans[0].content, "  2. ");
    assert_eq!(num2_line.spans[0].style.fg, Some(palette.accent_secondary));
    assert_eq!(find_span(num2_line, "nested ").style.fg, Some(palette.text));
    assert_eq!(
        find_span(num2_line, "cmd").style.fg,
        Some(palette.inline_code)
    );

    let rule_line = lines
        .iter()
        .find(|l| line_text(l).chars().all(|c| c == '─') && !line_text(l).is_empty())
        .expect("horizontal rule missing");
    assert_eq!(rule_line.spans[0].style.fg, Some(palette.table_border));

    let quote_line = lines
        .iter()
        .find(|l| line_text(l) == "│ quote line")
        .expect("blockquote missing");
    assert_eq!(quote_line.spans[0].style.fg, Some(palette.muted));

    let arrow_line = lines
        .iter()
        .find(|l| line_text(l).contains("Settings → Connections"))
        .expect("arrow line missing");
    assert_eq!(
        find_span(arrow_line, "→").style.fg,
        Some(palette.accent_secondary)
    );
    assert_eq!(
        find_span(arrow_line, "->").style.fg,
        Some(palette.accent_secondary)
    );
    assert_eq!(
        find_span(arrow_line, "=>").style.fg,
        Some(palette.accent_secondary)
    );
    assert_eq!(
        find_span(arrow_line, "a -> b").style.fg,
        Some(palette.inline_code)
    );

    let top_border = lines
        .iter()
        .find(|l| line_text(l).starts_with('┌'))
        .expect("table top border missing");
    assert_eq!(top_border.spans[0].style.fg, Some(palette.table_border));

    let header_row = lines
        .iter()
        .find(|l| line_text(l).contains("Col A"))
        .expect("table header missing");
    assert_eq!(header_row.spans[0].style.fg, Some(palette.table_border));
    assert_eq!(header_row.spans[0].style.bg, None);
    for span in header_row.spans.iter().filter(|s| s.content != "│") {
        assert_eq!(
            span.style.bg,
            Some(palette.status_bar_bg),
            "header cell span {span:?} must carry status_bar_bg"
        );
    }
    let col_a_span = find_span(header_row, "Col A");
    assert_eq!(col_a_span.style.fg, Some(palette.table_header));
    assert!(col_a_span.style.add_modifier.contains(Modifier::BOLD));
    assert_eq!(col_a_span.style.bg, Some(palette.status_bar_bg));
    let col_b_span = find_span(header_row, "Col B");
    assert_eq!(col_b_span.style.fg, Some(palette.inline_code));
    assert!(col_b_span.style.add_modifier.contains(Modifier::BOLD));
    assert_eq!(col_b_span.style.bg, Some(palette.status_bar_bg));

    let header_sep = lines
        .iter()
        .find(|l| line_text(l).starts_with('╞'))
        .expect("table header double-line separator missing");
    let header_sep_text = line_text(header_sep);
    assert!(
        header_sep_text.contains('═')
            && header_sep_text.contains('╪')
            && header_sep_text.ends_with('╡'),
        "unexpected header separator: {header_sep_text:?}"
    );
    assert_eq!(header_sep.spans[0].style.fg, Some(palette.table_border));

    let ansi_palette = ThemePalette::from_preset(ThemePreset::Ansi);
    let ansi_table_lines = render_markdown_lines_with_width_and_theme(
        "| H1 | H2 |\n| --- | --- |\n| v1 | v2 |",
        40,
        &ansi_palette,
    );
    let ansi_header = &ansi_table_lines[1];
    assert_eq!(find_span(ansi_header, "H1").style.fg, Some(Color::Magenta));
    assert!(find_span(ansi_header, "H1")
        .style
        .add_modifier
        .contains(Modifier::BOLD));
    assert!(
        ansi_header.spans.iter().all(|s| s.style.bg.is_none()),
        "Ansi preset must omit bg on table header when status_bar_bg == Color::Reset: {:?}",
        ansi_header.spans
    );
    assert!(line_text(&ansi_table_lines[2]).starts_with('╞'));

    let body_row = lines
        .iter()
        .find(|l| line_text(l).contains("val1"))
        .expect("table body row missing");
    assert_eq!(body_row.spans[0].style.fg, Some(palette.table_border));
    assert_eq!(
        find_span(body_row, "code1").style.fg,
        Some(palette.inline_code)
    );
    assert_eq!(find_span(body_row, "code1").style.bg, None);

    let mut chip_overrides = std::collections::BTreeMap::new();
    chip_overrides.insert("inline_code_bg".to_string(), "#292e42".to_string());
    let chip_palette = ThemePalette::from_prefs(Some("tokyo-night"), &chip_overrides);
    let chip_lines = render_markdown_lines_with_width_and_theme(
        "# User: check `code`\n## Assistant\nUse `val`",
        80,
        &chip_palette,
    );
    let chip_user = chip_lines
        .iter()
        .find(|l| line_text(l).contains("❯ check code"))
        .expect("chip user line missing");
    assert_eq!(
        find_span(chip_user, "code").style.bg,
        Some(Color::Rgb(0x29, 0x2e, 0x42))
    );
    let chip_asst = chip_lines
        .iter()
        .find(|l| line_text(l).contains("Use val"))
        .expect("chip assistant line missing");
    assert_eq!(
        find_span(chip_asst, "val").style.bg,
        Some(Color::Rgb(0x29, 0x2e, 0x42))
    );
    assert_eq!(
        find_span(body_row, "->").style.fg,
        Some(palette.accent_secondary)
    );
}

#[test]
fn tight_plus_paren_multiline_and_nested_block_list_items_are_preserved() {
    let md = "\
+ plus item
1) paren item
- tight line one
  tight line two
- # Nested heading
- ---
- ```rust
  let answer = 42;
  ```";

    let lines = render_markdown_lines_with_width_and_theme(md, 60, &ThemePalette::default());
    let plain: Vec<String> = lines.iter().map(line_text).collect();
    let joined = plain.join("\n");

    assert!(joined.contains("• plus item"), "missing + item:\n{joined}");
    assert!(
        joined.contains("1) paren item"),
        "missing 1) item:\n{joined}"
    );
    assert!(
        joined.contains("tight line one") && joined.contains("tight line two"),
        "missing tight multiline continuation:\n{joined}"
    );
    assert!(
        joined.contains("Nested heading"),
        "missing nested heading in list item:\n{joined}"
    );
    assert!(
        plain.iter().any(|l| l.contains("───")),
        "missing nested horizontal rule in list item:\n{joined}"
    );
    assert!(
        joined.contains("let answer = 42;") && joined.contains("╰───"),
        "missing nested code fence in list item:\n{joined}"
    );
    assert!(
        !joined.contains("```rust"),
        "nested fence opener leaked as plain list text:\n{joined}"
    );
}

#[test]
fn inline_parser_does_not_leak_x_sentinel_on_leading_spaces_before_newline() {
    let palette = ThemePalette::default();
    for input in ["  \nhello", "   \n**bold**", "\t \nworld"] {
        let lines = render_markdown_lines_with_width_and_theme(input, 40, &palette);
        let text: String = lines.iter().map(line_text).collect::<Vec<_>>().join("\n");
        assert!(
            !text.contains('x'),
            "sentinel 'x' leaked for input {input:?}: {text:?}"
        );
        let spans = parse_inline_spans(input);
        let span_text: String = spans.iter().map(|s| s.content.as_ref()).collect();
        assert!(
            !span_text.contains('x'),
            "inline spans leaked sentinel 'x' for {input:?}: {span_text:?}"
        );
    }
}

#[test]
fn table_respects_backtick_pipes_and_guards_wide_chars_in_col1() {
    use unicode_width::UnicodeWidthStr;

    let md_pipes = "| Expr | Note |\n| --- | --- |\n| `a | b` | ok |";
    let lines = render_markdown_lines_with_width_and_theme(md_pipes, 60, &ThemePalette::default());
    let plain = lines_text(&lines);
    let body = plain
        .iter()
        .find(|l| l.contains("ok"))
        .expect("missing table body row");
    assert_eq!(
        body.matches('│').count(),
        3,
        "backtick pipe must not split into 3 columns: {plain:?}"
    );
    assert!(
        body.contains("a | b"),
        "missing backtick pipe cell: {body:?}"
    );

    // Width-2 emoji/CJK in col_w == 1 cell (max_width = 9 -> 4*2+1 = 9 -> col_w = 1)
    let md_wide = "| A | B |\n| - | - |\n| 🦀 | 你 |";
    let wide_lines =
        render_markdown_lines_with_width_and_theme(md_wide, 9, &ThemePalette::default());
    let wide_plain = lines_text(&wide_lines);
    let top_w = wide_plain[0].width();
    for row in &wide_plain {
        assert_eq!(
            row.width(),
            top_w,
            "narrow table row overflowed border width: {wide_plain:?}"
        );
    }
}

#[test]
fn inline_nested_list_marker_does_not_leak_outer_dash() {
    let md = "- - nested\n- - - deep";
    let lines = render_markdown_lines_with_width_and_theme(md, 60, &ThemePalette::default());
    let plain = lines_text(&lines);
    let joined = plain.join("\n");
    assert!(
        plain.iter().any(|l| l.trim() == "• nested"),
        "nested list item should render `• nested` without leaking `- `:\n{joined}"
    );
    assert!(
        plain.iter().any(|l| l.trim() == "• deep"),
        "deeply nested list item should render `• deep` without leaking `- `:\n{joined}"
    );
    assert!(
        !joined.contains("• - "),
        "outer dash leaked into nested list item:\n{joined}"
    );
}

#[test]
fn table_truncation_does_not_split_zwj_emoji_sequence() {
    use unicode_width::UnicodeWidthStr;

    let md = "| A | B |\n| - | - |\n| \u{1f469}\u{200d}\u{1f52c} | x |";
    // max_width = 9 -> chrome = 7, budget = 2 -> col A = 1, col B = 1
    let lines = render_markdown_lines_with_width_and_theme(md, 9, &ThemePalette::default());
    let plain = lines_text(&lines);
    let joined = plain.join("\n");
    let top_w = plain[0].width();
    for row in &plain {
        assert_eq!(
            row.width(),
            top_w,
            "ZWJ table row overflowed border width:\n{joined}"
        );
    }
    assert!(
        !joined.contains('\u{200d}'),
        "ZWJ emoji sequence must not be split mid-grapheme:\n{joined}"
    );
    assert!(
        joined.contains('…'),
        "expected clean grapheme-aware truncation `…`:\n{joined}"
    );
}
