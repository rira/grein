use std::sync::Arc;

use ratatui::style::Style;
use ratatui::text::{Line, Span};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use crate::markdown::table_meta::{
    push_or_extend_inline_code_range, push_or_extend_link_range, InlineCodeRange, LinkRange,
};

use super::{MetaTracker, SpanChunk};

pub(super) fn detect_list_hanging_indent(line: &Line<'_>) -> Option<usize> {
    let mut chars = line.spans.iter().flat_map(|s| s.content.chars()).peekable();
    let mut cols = 0usize;

    if chars.peek() == Some(&'✦') {
        chars.next();
        if chars.next() != Some(' ') {
            return None;
        }
        cols += 2;
    }

    while chars.peek() == Some(&' ') {
        chars.next();
        cols += 1;
    }

    match chars.peek().copied() {
        Some('•') => {
            chars.next();
            (chars.next() == Some(' ')).then_some(cols + 2)
        }
        Some(ch) if ch.is_ascii_digit() => {
            let mut digits = 0usize;
            while chars.peek().is_some_and(|c| c.is_ascii_digit()) {
                chars.next();
                digits += 1;
                cols += 1;
                if digits > 9 {
                    return None;
                }
            }
            if matches!(chars.next(), Some('.' | ')')) && chars.next() == Some(' ') {
                Some(cols + 2)
            } else {
                None
            }
        }
        _ => None,
    }
}

pub(super) fn begin_continuation_row(
    cur_line: &mut Vec<Span<'static>>,
    cur_w: &mut usize,
    indent_cols: usize,
) {
    if indent_cols > 0 {
        cur_line.push(Span::raw(" ".repeat(indent_cols)));
        *cur_w = indent_cols;
    } else {
        *cur_w = 0;
    }
}

pub(crate) fn char_display_width(ch: char) -> usize {
    ch.width().unwrap_or(0)
}

pub(crate) fn str_display_width(s: &str) -> usize {
    s.width()
}

fn is_regional_indicator(ch: char) -> bool {
    ('\u{1f1e6}'..='\u{1f1ff}').contains(&ch)
}

fn is_grapheme_extend_char(ch: char) -> bool {
    !ch.is_control()
        && (ch.width() == Some(0)
            || ('\u{fe00}'..='\u{fe0f}').contains(&ch)
            || ('\u{e0100}'..='\u{e01ef}').contains(&ch)
            || ('\u{1f3fb}'..='\u{1f3ff}').contains(&ch)
            || ('\u{e0020}'..='\u{e007f}').contains(&ch))
}

pub(crate) fn next_grapheme_len(s: &str) -> usize {
    let mut chars = s.chars();
    let Some(first) = chars.next() else {
        return 0;
    };
    let mut len = first.len_utf8();
    if first == '\r' && s[len..].starts_with('\n') {
        return len + 1;
    }
    if is_regional_indicator(first) {
        if let Some(next) = chars.next() {
            if is_regional_indicator(next) {
                len += next.len_utf8();
            }
        }
        return len;
    }
    while let Some(ch) = s[len..].chars().next() {
        if ch == '\u{200d}' {
            len += ch.len_utf8();
            if let Some(joined) = s[len..].chars().next() {
                if !joined.is_control() {
                    len += joined.len_utf8();
                }
            }
        } else if is_grapheme_extend_char(ch) {
            len += ch.len_utf8();
        } else {
            break;
        }
    }
    len
}

pub(in crate::markdown) fn spans_display_width(spans: &[Span<'_>]) -> usize {
    spans
        .iter()
        .map(|s| str_display_width(s.content.as_ref()))
        .sum()
}

pub(in crate::markdown) fn push_merged_span(
    target: &mut Vec<Span<'static>>,
    text: &str,
    style: Style,
) {
    if text.is_empty() {
        return;
    }
    if let Some(last) = target.last_mut() {
        if last.style == style {
            last.content.to_mut().push_str(text);
            return;
        }
    }
    target.push(Span::styled(text.to_string(), style));
}

pub(super) fn push_chunk(
    target: &mut Vec<SpanChunk>,
    text: &str,
    style: Style,
    code_id: Option<u32>,
    link: Option<(u32, Arc<str>)>,
) {
    if text.is_empty() {
        return;
    }
    if let Some(last) = target.last_mut() {
        if last.span.style == style && last.code_id == code_id && last.link == link {
            last.span.content.to_mut().push_str(text);
            return;
        }
    }
    target.push(SpanChunk {
        span: Span::styled(text.to_string(), style),
        code_id,
        link,
    });
}

pub(super) fn append_chunks_to_line(
    cur_line: &mut Vec<Span<'static>>,
    mut tracker: Option<&mut MetaTracker<'_>>,
    cur_w: &mut usize,
    chunks: Vec<SpanChunk>,
) {
    for chunk in chunks {
        let w = str_display_width(chunk.span.content.as_ref());
        if w > 0 {
            if let Some(t) = tracker.as_deref_mut() {
                if let Some(id) = chunk.code_id {
                    push_or_extend_inline_code_range(
                        &mut t.cur_code_ranges,
                        id,
                        *cur_w,
                        *cur_w + w - 1,
                    );
                }
                if let Some((id, url)) = &chunk.link {
                    push_or_extend_link_range(
                        &mut t.cur_link_ranges,
                        *id,
                        url,
                        *cur_w,
                        *cur_w + w - 1,
                    );
                }
            }
            *cur_w += w;
        }
        push_merged_span(cur_line, chunk.span.content.as_ref(), chunk.span.style);
    }
}

pub(super) fn tag_spans_with_ranges(
    spans: Vec<Span<'static>>,
    code_ranges: &[InlineCodeRange],
    link_ranges: &[LinkRange],
) -> Vec<SpanChunk> {
    if code_ranges.is_empty() && link_ranges.is_empty() {
        return spans
            .into_iter()
            .map(|span| SpanChunk {
                span,
                code_id: None,
                link: None,
            })
            .collect();
    }
    let mut out = Vec::new();
    let mut col = 0usize;
    for sp in spans {
        let style = sp.style;
        let mut buf = String::new();
        let mut active_code_id: Option<u32> = None;
        let mut active_link: Option<(u32, Arc<str>)> = None;
        let mut rest = sp.content.as_ref();
        while !rest.is_empty() {
            let g_len = next_grapheme_len(rest);
            let grapheme = &rest[..g_len];
            let gw = str_display_width(grapheme);
            let g_code_id = if gw > 0 {
                code_ranges
                    .iter()
                    .find(|r| col >= r.col_start && col <= r.col_end)
                    .map(|r| r.id)
            } else {
                active_code_id
            };
            let found_link = if gw > 0 {
                link_ranges
                    .iter()
                    .find(|r| col >= r.col_start && col <= r.col_end)
            } else {
                None
            };
            let link_changed = if gw > 0 {
                found_link.map(|r| (r.id, r.url.as_ref()))
                    != active_link.as_ref().map(|(id, u)| (*id, u.as_ref()))
            } else {
                false
            };

            if (g_code_id != active_code_id || link_changed) && !buf.is_empty() {
                push_chunk(&mut out, &buf, style, active_code_id, active_link.clone());
                buf.clear();
            }
            active_code_id = g_code_id;
            if link_changed {
                active_link = found_link.map(|r| (r.id, Arc::clone(&r.url)));
            }
            buf.push_str(grapheme);
            col += gw;
            rest = &rest[g_len..];
        }
        if !buf.is_empty() {
            push_chunk(&mut out, &buf, style, active_code_id, active_link);
        }
    }
    out
}
