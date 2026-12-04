use ratatui::style::{Color, Modifier, Style};
use ratatui::text::Span;

use super::wrap::{push_merged_char, push_merged_span};

pub fn parse_inline_spans(text: &str) -> Vec<Span<'static>> {
    parse_inline_spans_with_theme_and_arrow(
        text,
        Style::default(),
        Color::Yellow,
        Color::Cyan,
        None,
    )
}

pub(crate) fn parse_inline_spans_with_theme_and_arrow(
    text: &str,
    base: Style,
    inline_code_color: Color,
    link_color: Color,
    arrow_color: Option<Color>,
) -> Vec<Span<'static>> {
    let mut out = Vec::new();
    parse_inline_into(
        text,
        base,
        inline_code_color,
        link_color,
        arrow_color,
        &mut out,
    );
    out
}

fn match_directional_arrow(text: &str, i: usize, ch: char) -> Option<&'static str> {
    match ch {
        '→' => Some("→"),
        '←' => Some("←"),
        '↔' => Some("↔"),
        '-' if text[i..].starts_with("->")
            && !text[..i].ends_with('-')
            && !text[i + 2..].starts_with('>') =>
        {
            Some("->")
        }
        '=' if text[i..].starts_with("=>")
            && !text[..i].ends_with('=')
            && !text[..i].ends_with('<')
            && !text[i + 2..].starts_with('=') =>
        {
            Some("=>")
        }
        _ => None,
    }
}

fn parse_inline_into(
    text: &str,
    base: Style,
    inline_code_color: Color,
    link_color: Color,
    arrow_color: Option<Color>,
    out: &mut Vec<Span<'static>>,
) {
    let mut plain_start = 0usize;
    let mut i = 0usize;

    while i < text.len() {
        let ch = text[i..].chars().next().unwrap();
        let next_i = i + ch.len_utf8();

        match ch {
            '\\' => {
                if let Some(escaped) = text[next_i..].chars().next() {
                    if matches!(escaped, '*' | '_' | '`' | '\\' | '|' | '~' | '[' | ']') {
                        push_merged_span(out, &text[plain_start..i], base);
                        push_merged_char(out, escaped, base);
                        i = next_i + escaped.len_utf8();
                        plain_start = i;
                        continue;
                    }
                }
                i = next_i;
            }
            '`' => {
                if let Some((open_len, close_start, next_pos)) =
                    find_closing_backtick_run(text, i)
                {
                    let raw = &text[i + open_len..close_start];
                    let code = if raw.len() >= 2
                        && raw.starts_with(' ')
                        && raw.ends_with(' ')
                        && raw.bytes().any(|b| b != b' ')
                    {
                        &raw[1..raw.len() - 1]
                    } else {
                        raw
                    };
                    if !code.is_empty() {
                        push_merged_span(out, &text[plain_start..i], base);
                        push_merged_span(out, code, base.fg(inline_code_color));
                        i = next_pos;
                        plain_start = i;
                        continue;
                    }
                }
                let run = text[i..].bytes().take_while(|&b| b == b'`').count();
                i += run;
            }
            '!' => {
                if text[next_i..].starts_with('[') {
                    if let Some((label_end, next_pos)) = parse_markdown_link(text, next_i, true) {
                        push_merged_span(out, &text[plain_start..i], base);
                        let alt = text[next_i + 1..label_end].trim();
                        if alt.is_empty() {
                            push_merged_span(out, "[img]", base);
                        } else {
                            push_merged_span(out, &format!("[img: {alt}]"), base);
                        }
                        i = next_pos;
                        plain_start = i;
                        continue;
                    }
                }
                i = next_i;
            }
            '[' => {
                if let Some((label_end, next_pos)) = parse_markdown_link(text, i, false) {
                    push_merged_span(out, &text[plain_start..i], base);
                    let link_style = base.fg(link_color).add_modifier(Modifier::UNDERLINED);
                    parse_inline_into(
                        &text[i + 1..label_end],
                        link_style,
                        inline_code_color,
                        link_color,
                        arrow_color,
                        out,
                    );
                    i = next_pos;
                    plain_start = i;
                    continue;
                }
                i = next_i;
            }
            '*' => {
                if text[i..].starts_with("***") {
                    let rest = &text[i + 3..];
                    if !rest.is_empty() && !rest.starts_with(char::is_whitespace) {
                        if let Some(rel_end) = find_closing_star_run(rest, 3) {
                            push_merged_span(out, &text[plain_start..i], base);
                            parse_inline_into(
                                &rest[..rel_end],
                                base.add_modifier(Modifier::BOLD | Modifier::ITALIC),
                                inline_code_color,
                                link_color,
                                arrow_color,
                                out,
                            );
                            i = i + 3 + rel_end + 3;
                            plain_start = i;
                            continue;
                        }
                    }
                }

                if text[i..].starts_with("**") {
                    let rest = &text[i + 2..];
                    if !rest.is_empty() && !rest.starts_with(char::is_whitespace) {
                        if let Some(rel_end) = find_closing_star_run(rest, 2) {
                            push_merged_span(out, &text[plain_start..i], base);
                            parse_inline_into(
                                &rest[..rel_end],
                                base.add_modifier(Modifier::BOLD),
                                inline_code_color,
                                link_color,
                                arrow_color,
                                out,
                            );
                            i = i + 2 + rel_end + 2;
                            plain_start = i;
                            continue;
                        }
                    }
                    let star_run = text[i..].bytes().take_while(|&b| b == b'*').count();
                    i += star_run;
                    continue;
                }

                let rest = &text[next_i..];
                if !rest.is_empty() && !rest.starts_with(char::is_whitespace) {
                    if let Some(rel_end) = find_closing_single_star(rest) {
                        push_merged_span(out, &text[plain_start..i], base);
                        parse_inline_into(
                            &rest[..rel_end],
                            base.add_modifier(Modifier::ITALIC),
                            inline_code_color,
                            link_color,
                            arrow_color,
                            out,
                        );
                        i = next_i + rel_end + 1;
                        plain_start = i;
                        continue;
                    }
                }
                i = next_i;
            }
            '_' => {
                let prev_char = text[..i].chars().next_back();
                let valid_prev = prev_char.is_none_or(|c| !c.is_alphanumeric() && c != '_');
                let next_char = text[next_i..].chars().next();
                let valid_next = next_char.is_some_and(|c| !c.is_whitespace() && c != '_');

                if valid_prev && valid_next {
                    let rest = &text[next_i..];
                    if let Some(rel_end) = find_closing_underscore(rest) {
                        push_merged_span(out, &text[plain_start..i], base);
                        parse_inline_into(
                            &rest[..rel_end],
                            base.add_modifier(Modifier::ITALIC),
                            inline_code_color,
                            link_color,
                            arrow_color,
                            out,
                        );
                        i = next_i + rel_end + 1;
                        plain_start = i;
                        continue;
                    }
                }
                i = next_i;
            }
            '~' => {
                if text[i..].starts_with("~~") {
                    let rest = &text[i + 2..];
                    if !rest.is_empty() && !rest.starts_with(char::is_whitespace) {
                        if let Some(rel_end) = find_closing_tilde_run(rest) {
                            push_merged_span(out, &text[plain_start..i], base);
                            parse_inline_into(
                                &rest[..rel_end],
                                base.add_modifier(Modifier::CROSSED_OUT),
                                inline_code_color,
                                link_color,
                                arrow_color,
                                out,
                            );
                            i = i + 2 + rel_end + 2;
                            plain_start = i;
                            continue;
                        }
                    }
                    let tilde_run = text[i..].bytes().take_while(|&b| b == b'~').count();
                    i += tilde_run;
                    continue;
                }
                i = next_i;
            }
            _ => {
                if let Some(ac) = arrow_color {
                    if let Some(arrow) = match_directional_arrow(text, i, ch) {
                        push_merged_span(out, &text[plain_start..i], base);
                        push_merged_span(out, arrow, base.fg(ac));
                        i += arrow.len();
                        plain_start = i;
                        continue;
                    }
                }
                i = next_i;
            }
        }
    }

    push_merged_span(out, &text[plain_start..], base);
}

pub(crate) fn find_closing_backtick_run(text: &str, start: usize) -> Option<(usize, usize, usize)> {
    let open_len = text[start..].bytes().take_while(|&b| b == b'`').count();
    if open_len == 0 {
        return None;
    }
    let mut j = start + open_len;
    while j < text.len() {
        if text.as_bytes()[j] == b'`' {
            let close_len = text[j..].bytes().take_while(|&b| b == b'`').count();
            if close_len == open_len {
                return Some((open_len, j, j + close_len));
            }
            j += close_len;
        } else {
            let ch = text[j..].chars().next().unwrap();
            j += ch.len_utf8();
        }
    }
    None
}

fn skip_backtick_span(text: &str, tick_pos: usize) -> Option<usize> {
    find_closing_backtick_run(text, tick_pos).map(|(_, _, next_pos)| next_pos)
}

fn parse_markdown_link(
    text: &str,
    open_bracket: usize,
    allow_empty_label: bool,
) -> Option<(usize, usize)> {
    if !text[open_bracket..].starts_with('[') {
        return None;
    }
    let label_start = open_bracket + 1;
    let mut j = label_start;
    let mut bracket_depth = 0usize;
    let mut label_end = None;

    while j < text.len() {
        let ch = text[j..].chars().next().unwrap();
        match ch {
            '\n' | '\r' => return None,
            '\\' => {
                let next_j = j + 1;
                if let Some(escaped) = text[next_j..].chars().next() {
                    if matches!(escaped, '*' | '_' | '`' | '\\' | '|' | '~' | '[' | ']') {
                        j = next_j + escaped.len_utf8();
                        continue;
                    }
                }
                j = next_j;
            }
            '`' => {
                let run = text[j..].bytes().take_while(|&b| b == b'`').count();
                j = skip_backtick_span(text, j).unwrap_or(j + run);
            }
            '[' => {
                bracket_depth += 1;
                j += 1;
            }
            ']' => {
                if bracket_depth == 0 {
                    label_end = Some(j);
                    break;
                }
                bracket_depth -= 1;
                j += 1;
            }
            _ => {
                j += ch.len_utf8();
            }
        }
    }

    let label_end = label_end?;
    if !allow_empty_label && label_end == label_start {
        return None;
    }
    if !text[label_end + 1..].starts_with('(') {
        return None;
    }

    let url_start = label_end + 2;
    let mut k = url_start;
    let mut paren_depth = 0usize;
    while k < text.len() {
        let ch = text[k..].chars().next().unwrap();
        if ch.is_whitespace() {
            return None;
        }
        match ch {
            '\\' => {
                let next_k = k + 1;
                if let Some(escaped) = text[next_k..].chars().next() {
                    if matches!(escaped, '(' | ')' | '\\') {
                        k = next_k + escaped.len_utf8();
                        continue;
                    }
                }
                k = next_k;
            }
            '(' => {
                paren_depth += 1;
                k += 1;
            }
            ')' => {
                if paren_depth == 0 {
                    if k == url_start {
                        return None;
                    }
                    return Some((label_end, k + 1));
                }
                paren_depth -= 1;
                k += 1;
            }
            _ => {
                k += ch.len_utf8();
            }
        }
    }
    None
}

fn skip_escaped_or_backtick(text: &str, i: usize, ch: char) -> Option<usize> {
    match ch {
        '\\' => {
            let next_i = i + 1;
            if let Some(escaped) = text[next_i..].chars().next() {
                if matches!(escaped, '*' | '_' | '`' | '\\' | '|' | '~' | '[' | ']') {
                    return Some(next_i + escaped.len_utf8());
                }
            }
            Some(next_i)
        }
        '`' => {
            let run = text[i..].bytes().take_while(|&b| b == b'`').count();
            Some(skip_backtick_span(text, i).unwrap_or(i + run))
        }
        '!' if text[i + 1..].starts_with('[') => {
            parse_markdown_link(text, i + 1, true).map(|(_, next_pos)| next_pos)
        }
        '[' => parse_markdown_link(text, i, false).map(|(_, next_pos)| next_pos),
        _ => None,
    }
}

pub(crate) fn find_closing_star_run(rest: &str, count: usize) -> Option<usize> {
    let mut i = 0usize;
    while i < rest.len() {
        let ch = rest[i..].chars().next().unwrap();
        if let Some(next_i) = skip_escaped_or_backtick(rest, i, ch) {
            i = next_i;
            continue;
        }
        if ch == '*' {
            let run = rest[i..].bytes().take_while(|&b| b == b'*').count();
            if run >= count && i > 0 {
                let before_run = rest[..i].chars().next_back();
                if before_run.is_some_and(|c| !c.is_whitespace()) {
                    return Some(i + (run - count));
                }
            }
            i += run;
        } else {
            i += ch.len_utf8();
        }
    }
    None
}

pub(crate) fn find_closing_single_star(rest: &str) -> Option<usize> {
    let mut i = 0usize;
    while i < rest.len() {
        let ch = rest[i..].chars().next().unwrap();
        if let Some(next_i) = skip_escaped_or_backtick(rest, i, ch) {
            i = next_i;
            continue;
        }
        if ch == '*' {
            let run = rest[i..].bytes().take_while(|&b| b == b'*').count();
            if run == 1 && i > 0 {
                let before = rest[..i].chars().next_back();
                if before.is_some_and(|c| !c.is_whitespace()) {
                    return Some(i);
                }
            } else if run >= 2
                && rest[i + 2..]
                    .chars()
                    .next()
                    .is_some_and(|c| !c.is_whitespace())
            {
                if let Some(inner_close) = find_closing_star_run(&rest[i + 2..], 2) {
                    i = i + 2 + inner_close + 2;
                    continue;
                }
            }
            i += run;
        } else {
            i += ch.len_utf8();
        }
    }
    None
}

fn find_closing_underscore(rest: &str) -> Option<usize> {
    let mut i = 0usize;
    while i < rest.len() {
        let ch = rest[i..].chars().next().unwrap();
        if let Some(next_i) = skip_escaped_or_backtick(rest, i, ch) {
            i = next_i;
            continue;
        }
        if ch == '_' {
            if i > 0 {
                let before = rest[..i].chars().next_back();
                let after = rest[i + 1..].chars().next();
                let valid_before = before.is_some_and(|c| !c.is_whitespace() && c != '_');
                let valid_after = after.is_none_or(|c| !c.is_alphanumeric() && c != '_');
                if valid_before && valid_after {
                    return Some(i);
                }
            }
            i += 1;
        } else {
            i += ch.len_utf8();
        }
    }
    None
}

pub(crate) fn find_closing_tilde_run(rest: &str) -> Option<usize> {
    let mut i = 0usize;
    while i < rest.len() {
        let ch = rest[i..].chars().next().unwrap();
        if let Some(next_i) = skip_escaped_or_backtick(rest, i, ch) {
            i = next_i;
            continue;
        }
        if ch == '~' {
            let run = rest[i..].bytes().take_while(|&b| b == b'~').count();
            if run >= 2 && i > 0 {
                let before_run = rest[..i].chars().next_back();
                if before_run.is_some_and(|c| !c.is_whitespace()) {
                    return Some(i + (run - 2));
                }
            }
            i += run;
        } else {
            i += ch.len_utf8();
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn joined(spans: &[Span<'_>]) -> String {
        spans.iter().map(|s| s.content.as_ref()).collect()
    }

    #[test]
    fn test_markdown_inline_links_and_image_rendering() {
        let spans = parse_inline_spans(
            "See [README.md](file:///home/richard/projects/grein/README.md) for details.",
        );
        assert_eq!(joined(&spans), "See README.md for details.");
        let link_span = spans
            .iter()
            .find(|s| s.content == "README.md")
            .expect("link label span missing");
        assert_eq!(link_span.style.fg, Some(Color::Cyan));
        assert!(link_span.style.add_modifier.contains(Modifier::UNDERLINED));

        let parens = parse_inline_spans("[Rust](https://en.wikipedia.org/wiki/Rust_(lang))");
        assert_eq!(joined(&parens), "Rust");
        assert!(parens[0].style.add_modifier.contains(Modifier::UNDERLINED));

        let nested = parse_inline_spans(
            "_wrap [**bold** `code` café 🚀](https://example.com/a_b_)_",
        );
        assert_eq!(joined(&nested), "wrap bold code café 🚀");
        assert!(nested.iter().any(|s| {
            s.content == "bold"
                && s.style.fg == Some(Color::Cyan)
                && s.style.add_modifier.contains(Modifier::BOLD)
                && s.style.add_modifier.contains(Modifier::ITALIC)
                && s.style.add_modifier.contains(Modifier::UNDERLINED)
        }));
        assert!(nested.iter().any(|s| {
            s.content == "code"
                && s.style.fg == Some(Color::Yellow)
                && s.style.add_modifier.contains(Modifier::UNDERLINED)
        }));

        let img = parse_inline_spans("Pic: ![arch diagram](https://example.com/a.png) ![](x.png)");
        assert_eq!(joined(&img), "Pic: [img: arch diagram] [img]");
    }

    #[test]
    fn test_markdown_inline_links_preserve_backticks_arrays_and_malformed_text() {
        let code = parse_inline_spans("Keep `[a](b)` literal and plain [array] too.");
        assert_eq!(joined(&code), "Keep [a](b) literal and plain [array] too.");
        assert!(code
            .iter()
            .any(|s| s.content == "[a](b)" && s.style.fg == Some(Color::Yellow)));

        for raw in [
            "[empty]()",
            "[](https://example.com)",
            "[space](https://example.com/a b)",
            "[newline](https://example.com/a\nb)",
            "[unclosed](https://example.com/a",
            "[sep] (https://example.com)",
        ] {
            let spans = parse_inline_spans(raw);
            assert_eq!(joined(&spans), raw, "expected literal fallback for {raw:?}");
            assert!(
                spans
                    .iter()
                    .all(|s| !s.style.add_modifier.contains(Modifier::UNDERLINED)),
                "malformed link must not be underlined: {raw:?}"
            );
        }
    }
}
