use std::sync::Arc;

use pulldown_cmark::{Event, Options, Parser, Tag, TagEnd};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::Span;

use super::links::{sanitize_link_url, scan_bare_urls};
use super::table_meta::{
    push_or_extend_inline_code_range, push_or_extend_link_range, InlineRanges,
};
use super::wrap::{push_merged_span, str_display_width};

pub fn parse_inline_spans(text: &str) -> Vec<Span<'static>> {
    parse_inline_spans_with_theme_and_arrow(
        text,
        Style::default(),
        Color::White,
        Color::Reset,
        Color::Cyan,
        None,
    )
}

pub(crate) fn parse_inline_spans_with_theme_and_arrow(
    text: &str,
    base: Style,
    inline_code_color: Color,
    inline_code_bg: Color,
    link_color: Color,
    arrow_color: Option<Color>,
) -> Vec<Span<'static>> {
    parse_inline_spans_with_ranges(
        text,
        base,
        inline_code_color,
        inline_code_bg,
        link_color,
        arrow_color,
    )
    .0
}

pub(crate) fn parse_inline_spans_with_ranges(
    text: &str,
    base: Style,
    inline_code_color: Color,
    inline_code_bg: Color,
    link_color: Color,
    arrow_color: Option<Color>,
) -> (Vec<Span<'static>>, InlineRanges) {
    if text.is_empty() {
        return (Vec::new(), InlineRanges::default());
    }

    let trimmed_len = text.trim_end_matches([' ', '\t']).len();
    let core = &text[..trimmed_len];
    let trail = &text[trimmed_len..];

    let mut out = Vec::new();
    let mut ranges = InlineRanges::default();
    if !core.is_empty() {
        parse_core_inline_with_pulldown(
            core,
            base,
            InlineStyleColors {
                code_fg: inline_code_color,
                code_bg: inline_code_bg,
                link_fg: link_color,
                arrow_fg: arrow_color,
            },
            &mut out,
            &mut ranges,
        );
    }
    if !trail.is_empty() {
        push_merged_span(&mut out, trail, base);
    }
    (out, ranges)
}

#[derive(Clone, Default, PartialEq, Eq)]
struct SpanTag {
    code_id: Option<u32>,
    link: Option<(u32, Arc<str>)>,
}

type TaggedSpan = (Span<'static>, SpanTag);

fn push_tagged_span(target: &mut Vec<TaggedSpan>, text: &str, style: Style, tag: SpanTag) {
    if text.is_empty() {
        return;
    }
    if let Some((last, last_tag)) = target.last_mut() {
        if last.style == style && *last_tag == tag {
            last.content.to_mut().push_str(text);
            return;
        }
    }
    target.push((Span::styled(text.to_string(), style), tag));
}

struct StyleFrame {
    style: Style,
    kind: FrameKind,
}

enum FrameKind {
    Style,
    Strong { active: bool },
    Strikethrough { active: bool },
    Link {
        range_start: usize,
        range_end: usize,
        dest_empty: bool,
        valid_link: Option<(u32, Arc<str>)>,
        outer_style: Style,
        outer_spans: Vec<TaggedSpan>,
    },
    Image {
        outer_spans: Vec<TaggedSpan>,
        alt: String,
    },
}

#[derive(Clone, Copy)]
struct InlineStyleColors {
    code_fg: Color,
    code_bg: Color,
    link_fg: Color,
    arrow_fg: Option<Color>,
}

fn emit_plain_text_segment(
    text: &str,
    style: Style,
    colors: InlineStyleColors,
    allow_bare_links: bool,
    next_link_id: &mut u32,
    spans: &mut Vec<TaggedSpan>,
) {
    if text.is_empty() {
        return;
    }
    if !allow_bare_links {
        let mut tmp = Vec::new();
        emit_text_with_arrows(text, style, colors.arrow_fg, &mut tmp);
        for sp in tmp {
            push_tagged_span(spans, sp.content.as_ref(), sp.style, SpanTag::default());
        }
        return;
    }

    let matches = scan_bare_urls(text);
    if matches.is_empty() {
        let mut tmp = Vec::new();
        emit_text_with_arrows(text, style, colors.arrow_fg, &mut tmp);
        for sp in tmp {
            push_tagged_span(spans, sp.content.as_ref(), sp.style, SpanTag::default());
        }
        return;
    }

    let link_style = style.fg(colors.link_fg).add_modifier(Modifier::UNDERLINED);
    let mut cursor = 0usize;
    for m in matches {
        if m.start > cursor {
            let mut tmp = Vec::new();
            emit_text_with_arrows(&text[cursor..m.start], style, colors.arrow_fg, &mut tmp);
            for sp in tmp {
                push_tagged_span(spans, sp.content.as_ref(), sp.style, SpanTag::default());
            }
        }
        *next_link_id += 1;
        let url_slice = &text[m.start..m.end];
        let tag = SpanTag {
            code_id: None,
            link: Some((*next_link_id, Arc::from(url_slice))),
        };
        push_tagged_span(spans, url_slice, link_style, tag);
        cursor = m.end;
    }
    if cursor < text.len() {
        let mut tmp = Vec::new();
        emit_text_with_arrows(&text[cursor..], style, colors.arrow_fg, &mut tmp);
        for sp in tmp {
            push_tagged_span(spans, sp.content.as_ref(), sp.style, SpanTag::default());
        }
    }
}

fn flush_pending_text(
    pending: &mut String,
    style: Style,
    colors: InlineStyleColors,
    frames: &mut [StyleFrame],
    next_link_id: &mut u32,
    spans: &mut Vec<TaggedSpan>,
) {
    if pending.is_empty() {
        return;
    }
    if let Some(StyleFrame {
        kind: FrameKind::Image { alt, .. },
        ..
    }) = frames.last_mut()
    {
        alt.push_str(pending);
        pending.clear();
        return;
    }
    let in_link = frames
        .iter()
        .any(|f| matches!(f.kind, FrameKind::Link { .. }));
    emit_plain_text_segment(pending, style, colors, !in_link, next_link_id, spans);
    pending.clear();
}

fn parse_core_inline_with_pulldown(
    core: &str,
    base: Style,
    colors: InlineStyleColors,
    out: &mut Vec<Span<'static>>,
    ranges: &mut InlineRanges,
) {
    let prefix_len = core
        .char_indices()
        .find(|&(_, ch)| !ch.is_whitespace())
        .map_or(core.len(), |(idx, _)| idx);
    let (leading_ws_nl, rest_core) = core.split_at(prefix_len);
    if !leading_ws_nl.is_empty() {
        push_merged_span(out, leading_ws_nl, base);
    }
    if rest_core.is_empty() {
        return;
    }
    let wrapped = format!("x {rest_core}");
    let mut options = Options::empty();
    options.insert(Options::ENABLE_STRIKETHROUGH);

    let mut frames: Vec<StyleFrame> = vec![StyleFrame {
        style: base,
        kind: FrameKind::Style,
    }];
    let mut active_spans: Vec<TaggedSpan> = Vec::new();
    let mut pending_text = String::new();
    let mut stripped_sentinel = false;
    let mut next_code_id = 0u32;
    let mut next_link_id = 0u32;

    for (event, range) in Parser::new_ext(&wrapped, options).into_offset_iter() {
        let cur_style = frames.last().map_or(base, |f| f.style);
        match event {
            Event::Start(Tag::Paragraph) | Event::End(TagEnd::Paragraph) => {}
            Event::Start(Tag::Strong) => {
                flush_pending_text(
                    &mut pending_text,
                    cur_style,
                    colors,
                    &mut frames,
                    &mut next_link_id,
                    &mut active_spans,
                );
                let is_underscore = wrapped
                    .get(range.start..)
                    .is_some_and(|s| s.starts_with("__"));
                if is_underscore {
                    pending_text.push_str("__");
                    frames.push(StyleFrame {
                        style: cur_style,
                        kind: FrameKind::Strong { active: false },
                    });
                } else {
                    frames.push(StyleFrame {
                        style: cur_style.add_modifier(Modifier::BOLD),
                        kind: FrameKind::Strong { active: true },
                    });
                }
            }
            Event::End(TagEnd::Strong) => {
                flush_pending_text(
                    &mut pending_text,
                    cur_style,
                    colors,
                    &mut frames,
                    &mut next_link_id,
                    &mut active_spans,
                );
                if frames.len() > 1 {
                    if let Some(StyleFrame {
                        kind: FrameKind::Strong { active: false },
                        ..
                    }) = frames.pop()
                    {
                        pending_text.push_str("__");
                    }
                }
            }
            Event::Start(Tag::Emphasis) => {
                flush_pending_text(
                    &mut pending_text,
                    cur_style,
                    colors,
                    &mut frames,
                    &mut next_link_id,
                    &mut active_spans,
                );
                frames.push(StyleFrame {
                    style: cur_style.add_modifier(Modifier::ITALIC),
                    kind: FrameKind::Style,
                });
            }
            Event::End(TagEnd::Emphasis) => {
                flush_pending_text(
                    &mut pending_text,
                    cur_style,
                    colors,
                    &mut frames,
                    &mut next_link_id,
                    &mut active_spans,
                );
                if frames.len() > 1 {
                    frames.pop();
                }
            }
            Event::Start(Tag::Strikethrough) => {
                flush_pending_text(
                    &mut pending_text,
                    cur_style,
                    colors,
                    &mut frames,
                    &mut next_link_id,
                    &mut active_spans,
                );
                let is_double = wrapped
                    .get(range.start..)
                    .is_some_and(|s| s.starts_with("~~"));
                if is_double {
                    frames.push(StyleFrame {
                        style: cur_style.add_modifier(Modifier::CROSSED_OUT),
                        kind: FrameKind::Strikethrough { active: true },
                    });
                } else {
                    pending_text.push('~');
                    frames.push(StyleFrame {
                        style: cur_style,
                        kind: FrameKind::Strikethrough { active: false },
                    });
                }
            }
            Event::End(TagEnd::Strikethrough) => {
                flush_pending_text(
                    &mut pending_text,
                    cur_style,
                    colors,
                    &mut frames,
                    &mut next_link_id,
                    &mut active_spans,
                );
                if frames.len() > 1 {
                    if let Some(StyleFrame {
                        kind: FrameKind::Strikethrough { active: false },
                        ..
                    }) = frames.pop()
                    {
                        pending_text.push('~');
                    }
                }
            }
            Event::Start(Tag::Link { dest_url, .. }) => {
                flush_pending_text(
                    &mut pending_text,
                    cur_style,
                    colors,
                    &mut frames,
                    &mut next_link_id,
                    &mut active_spans,
                );
                let valid_link = sanitize_link_url(dest_url.as_ref()).map(|u| {
                    next_link_id += 1;
                    (next_link_id, Arc::from(u))
                });
                let link_style = if valid_link.is_some() {
                    cur_style.fg(colors.link_fg).add_modifier(Modifier::UNDERLINED)
                } else {
                    cur_style
                };
                let outer_spans = std::mem::take(&mut active_spans);
                frames.push(StyleFrame {
                    style: link_style,
                    kind: FrameKind::Link {
                        range_start: range.start,
                        range_end: range.end,
                        dest_empty: dest_url.is_empty(),
                        valid_link,
                        outer_style: cur_style,
                        outer_spans,
                    },
                });
            }
            Event::End(TagEnd::Link) => {
                flush_pending_text(
                    &mut pending_text,
                    cur_style,
                    colors,
                    &mut frames,
                    &mut next_link_id,
                    &mut active_spans,
                );
                if frames.len() > 1 {
                    if let Some(StyleFrame {
                        kind:
                            FrameKind::Link {
                                range_start,
                                range_end,
                                dest_empty,
                                valid_link,
                                outer_style,
                                mut outer_spans,
                            },
                        ..
                    }) = frames.pop()
                    {
                        let link_spans = std::mem::take(&mut active_spans);
                        let in_outer_link = frames
                            .iter()
                            .any(|f| matches!(f.kind, FrameKind::Link { .. }));
                        if dest_empty || link_spans.is_empty() {
                            if let Some(raw) = wrapped.get(range_start..range_end) {
                                emit_plain_text_segment(
                                    raw,
                                    outer_style,
                                    colors,
                                    !in_outer_link,
                                    &mut next_link_id,
                                    &mut outer_spans,
                                );
                            }
                        } else {
                            for (sp, mut tag) in link_spans {
                                if tag.link.is_none() {
                                    tag.link = valid_link.clone();
                                }
                                push_tagged_span(
                                    &mut outer_spans,
                                    sp.content.as_ref(),
                                    sp.style,
                                    tag,
                                );
                            }
                        }
                        active_spans = outer_spans;
                    }
                }
            }
            Event::Start(Tag::Image { .. }) => {
                flush_pending_text(
                    &mut pending_text,
                    cur_style,
                    colors,
                    &mut frames,
                    &mut next_link_id,
                    &mut active_spans,
                );
                let outer_spans = std::mem::take(&mut active_spans);
                frames.push(StyleFrame {
                    style: cur_style,
                    kind: FrameKind::Image {
                        outer_spans,
                        alt: String::new(),
                    },
                });
            }
            Event::End(TagEnd::Image) => {
                flush_pending_text(
                    &mut pending_text,
                    cur_style,
                    colors,
                    &mut frames,
                    &mut next_link_id,
                    &mut active_spans,
                );
                if frames.len() > 1 {
                    if let Some(StyleFrame {
                        style: img_style,
                        kind: FrameKind::Image { mut outer_spans, alt },
                    }) = frames.pop()
                    {
                        let trimmed = alt.trim();
                        let label = if trimmed.is_empty() {
                            "[img]".to_string()
                        } else {
                            format!("[img: {trimmed}]")
                        };
                        push_tagged_span(&mut outer_spans, &label, img_style, SpanTag::default());
                        active_spans = outer_spans;
                    }
                }
            }
            Event::Code(code) => {
                flush_pending_text(
                    &mut pending_text,
                    cur_style,
                    colors,
                    &mut frames,
                    &mut next_link_id,
                    &mut active_spans,
                );
                if let Some(StyleFrame {
                    kind: FrameKind::Image { alt, .. },
                    ..
                }) = frames.last_mut()
                {
                    alt.push_str(code.as_ref());
                } else {
                    next_code_id += 1;
                    let mut code_style = cur_style.fg(colors.code_fg);
                    if colors.code_bg != Color::Reset && cur_style.bg.is_none() {
                        code_style = code_style.bg(colors.code_bg);
                    }
                    push_tagged_span(
                        &mut active_spans,
                        code.as_ref(),
                        code_style,
                        SpanTag {
                            code_id: Some(next_code_id),
                            link: None,
                        },
                    );
                }
            }
            Event::Text(txt) => {
                let mut slice = txt.as_ref();
                if !stripped_sentinel {
                    stripped_sentinel = true;
                    slice = slice
                        .strip_prefix("x ")
                        .or_else(|| (slice == "x").then_some(""))
                        .unwrap_or(slice);
                }
                pending_text.push_str(slice);
            }
            Event::InlineHtml(html) | Event::Html(html) => {
                pending_text.push_str(html.as_ref());
            }
            Event::SoftBreak | Event::HardBreak => {
                pending_text.push('\n');
            }
            _ => {
                if let Some(raw) = wrapped.get(range) {
                    let mut slice = raw;
                    if !stripped_sentinel {
                        stripped_sentinel = true;
                        slice = slice
                            .strip_prefix("x ")
                            .or_else(|| (slice == "x").then_some(""))
                            .unwrap_or(slice);
                    }
                    pending_text.push_str(slice);
                }
            }
        }
    }

    let tail_style = frames.last().map_or(base, |f| f.style);
    flush_pending_text(
        &mut pending_text,
        tail_style,
        colors,
        &mut frames,
        &mut next_link_id,
        &mut active_spans,
    );
    let mut cur_col = 0usize;
    for (sp, tag) in active_spans {
        let w = str_display_width(sp.content.as_ref());
        if w > 0 {
            if let Some(id) = tag.code_id {
                push_or_extend_inline_code_range(&mut ranges.code, id, cur_col, cur_col + w - 1);
            }
            if let Some((id, url)) = &tag.link {
                push_or_extend_link_range(&mut ranges.links, *id, url, cur_col, cur_col + w - 1);
            }
            cur_col += w;
        }
        push_merged_span(out, sp.content.as_ref(), sp.style);
    }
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

fn emit_text_with_arrows(
    text: &str,
    base: Style,
    arrow_color: Option<Color>,
    out: &mut Vec<Span<'static>>,
) {
    let Some(ac) = arrow_color else {
        push_merged_span(out, text, base);
        return;
    };
    let mut plain_start = 0usize;
    let mut i = 0usize;
    while i < text.len() {
        let ch = text[i..].chars().next().unwrap();
        if let Some(arrow) = match_directional_arrow(text, i, ch) {
            push_merged_span(out, &text[plain_start..i], base);
            push_merged_span(out, arrow, base.fg(ac));
            i += arrow.len();
            plain_start = i;
        } else {
            i += ch.len_utf8();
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
                && s.style.fg == Some(Color::White)
                && s.style.bg.is_none()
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
            .any(|s| s.content == "[a](b)" && s.style.fg == Some(Color::White) && s.style.bg.is_none()));

        for raw in [
            "[empty]()",
            "[](example.com)",
            "[space](foo bar)",
            "[newline](foo\nbar)",
            "[unclosed](foo",
            "[sep] (example.com)",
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

        for raw in [
            "[](https://example.com)",
            "[space](https://example.com/a b)",
            "[newline](https://example.com/a\nb)",
            "[unclosed](https://example.com/a",
            "[sep] (https://example.com)",
        ] {
            let spans = parse_inline_spans(raw);
            assert_eq!(joined(&spans), raw, "expected literal fallback for {raw:?}");
            assert!(
                !spans[0].style.add_modifier.contains(Modifier::UNDERLINED),
                "malformed link bracket prefix must not be underlined: {raw:?}"
            );
        }
    }
}
