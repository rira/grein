use ratatui::style::Style;
use ratatui::text::{Line, Span};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct LineMeta {
    pub soft_wrapped: bool,
    pub joined_by_space: bool,
    pub hanging_indent_cols: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WrappableLine {
    pub line: Line<'static>,
    pub is_list_item: bool,
}

#[derive(Debug, Clone)]
enum CellSegment {
    Word(Vec<Span<'static>>, usize),
    Space(Vec<Span<'static>>, usize),
}

struct MetaTracker<'a> {
    out_meta: &'a mut Vec<LineMeta>,
    next_meta: LineMeta,
    hanging_indent_cols: usize,
}

fn detect_list_hanging_indent(line: &Line<'_>) -> Option<usize> {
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
            if chars.next() == Some('.') && chars.next() == Some(' ') {
                Some(cols + 2)
            } else {
                None
            }
        }
        _ => None,
    }
}

fn begin_continuation_row(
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
    if ch.is_ascii() {
        if ch.is_control() {
            0
        } else {
            1
        }
    } else {
        let mut buf = [0u8; 4];
        Span::raw(&*ch.encode_utf8(&mut buf)).width()
    }
}

fn str_display_width(s: &str) -> usize {
    if s.is_ascii() {
        s.bytes().filter(|b| !b.is_ascii_control()).count()
    } else {
        Span::raw(s).width()
    }
}

pub(super) fn spans_display_width(spans: &[Span<'_>]) -> usize {
    spans.iter().map(|s| str_display_width(s.content.as_ref())).sum()
}

pub(super) fn push_merged_span(target: &mut Vec<Span<'static>>, text: &str, style: Style) {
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

pub(super) fn push_merged_char(target: &mut Vec<Span<'static>>, ch: char, style: Style) {
    if let Some(last) = target.last_mut() {
        if last.style == style {
            last.content.to_mut().push(ch);
            return;
        }
    }
    target.push(Span::styled(ch.to_string(), style));
}

fn tokenize_spans(spans: Vec<Span<'static>>, normalize_ws: bool) -> Vec<CellSegment> {
    let mut segments: Vec<CellSegment> = Vec::new();
    for span in spans {
        let style = span.style;
        let text = span.content.as_ref();
        let mut cur_start = 0usize;
        let mut cur_is_ws: Option<bool> = None;

        for (byte_idx, ch) in text.char_indices() {
            let is_ws = ch.is_whitespace();
            match cur_is_ws {
                None => {
                    cur_is_ws = Some(is_ws);
                    cur_start = byte_idx;
                }
                Some(prev_ws) if prev_ws != is_ws => {
                    append_token_slice(
                        &mut segments,
                        &text[cur_start..byte_idx],
                        prev_ws,
                        style,
                        normalize_ws,
                    );
                    cur_is_ws = Some(is_ws);
                    cur_start = byte_idx;
                }
                Some(_) => {}
            }
        }
        if let Some(prev_ws) = cur_is_ws {
            append_token_slice(
                &mut segments,
                &text[cur_start..],
                prev_ws,
                style,
                normalize_ws,
            );
        }
    }
    segments
}

fn append_token_slice(
    segments: &mut Vec<CellSegment>,
    slice: &str,
    is_ws: bool,
    style: Style,
    normalize_ws: bool,
) {
    if slice.is_empty() {
        return;
    }
    if is_ws {
        let text = if normalize_ws {
            slice.replace(['\t', '\n', '\r'], " ")
        } else {
            slice.to_string()
        };
        let w = str_display_width(&text);
        if let Some(CellSegment::Space(spans, total_w)) = segments.last_mut() {
            push_merged_span(spans, &text, style);
            *total_w += w;
        } else {
            segments.push(CellSegment::Space(vec![Span::styled(text, style)], w));
        }
    } else {
        let w = str_display_width(slice);
        if let Some(CellSegment::Word(spans, total_w)) = segments.last_mut() {
            push_merged_span(spans, slice, style);
            *total_w += w;
        } else {
            segments.push(CellSegment::Word(
                vec![Span::styled(slice.to_string(), style)],
                w,
            ));
        }
    }
}

fn push_wrapped_line(
    out: &mut Vec<Vec<Span<'static>>>,
    tracker: Option<&mut MetaTracker<'_>>,
    spans: Vec<Span<'static>>,
    next_joined_by_space: bool,
) {
    out.push(spans);
    if let Some(t) = tracker {
        t.out_meta.push(t.next_meta);
        t.next_meta = LineMeta {
            soft_wrapped: true,
            joined_by_space: next_joined_by_space,
            hanging_indent_cols: t.hanging_indent_cols,
        };
    }
}

fn push_spans_char_wrapped(
    out: &mut Vec<Vec<Span<'static>>>,
    mut tracker: Option<&mut MetaTracker<'_>>,
    cur_line: &mut Vec<Span<'static>>,
    cur_w: &mut usize,
    spans: Vec<Span<'static>>,
    max_width: usize,
    hanging_indent_cols: usize,
) {
    for sp in spans {
        for ch in sp.content.chars() {
            let cw = char_display_width(ch);
            let row_base_w = if out.is_empty() { 0 } else { hanging_indent_cols };
            if *cur_w > row_base_w && *cur_w + cw > max_width {
                push_wrapped_line(
                    out,
                    tracker.as_deref_mut(),
                    std::mem::take(cur_line),
                    false,
                );
                begin_continuation_row(cur_line, cur_w, hanging_indent_cols);
            }
            push_merged_char(cur_line, ch, sp.style);
            *cur_w += cw;
        }
    }
}

pub(super) fn wrap_spans_to_width(
    spans: Vec<Span<'static>>,
    col_width: usize,
) -> Vec<Vec<Span<'static>>> {
    let max_w = col_width.max(1);
    let segments = tokenize_spans(spans, true);
    let mut lines: Vec<Vec<Span<'static>>> = Vec::new();
    let mut cur_line: Vec<Span<'static>> = Vec::new();
    let mut cur_w = 0usize;
    let mut pending_space: Option<(Vec<Span<'static>>, usize)> = None;

    for seg in segments {
        match seg {
            CellSegment::Space(sp_spans, sp_w) => {
                if cur_w > 0 {
                    match &mut pending_space {
                        Some((existing, existing_w)) => {
                            for sp in sp_spans {
                                push_merged_span(existing, sp.content.as_ref(), sp.style);
                            }
                            *existing_w += sp_w;
                        }
                        None => pending_space = Some((sp_spans, sp_w)),
                    }
                }
            }
            CellSegment::Word(word_spans, word_w) => {
                let space_w = if cur_w > 0 {
                    pending_space.as_ref().map_or(0, |(_, w)| *w)
                } else {
                    0
                };

                if cur_w > 0 && cur_w + space_w + word_w <= max_w {
                    if let Some((sp_spans, _)) = pending_space.take() {
                        for sp in sp_spans {
                            push_merged_span(&mut cur_line, sp.content.as_ref(), sp.style);
                        }
                    }
                    for sp in word_spans {
                        push_merged_span(&mut cur_line, sp.content.as_ref(), sp.style);
                    }
                    cur_w += space_w + word_w;
                } else {
                    if cur_w > 0 {
                        lines.push(std::mem::take(&mut cur_line));
                        cur_w = 0;
                    }
                    pending_space = None;

                    if word_w <= max_w {
                        for sp in word_spans {
                            push_merged_span(&mut cur_line, sp.content.as_ref(), sp.style);
                        }
                        cur_w = word_w;
                    } else {
                        push_spans_char_wrapped(
                            &mut lines,
                            None,
                            &mut cur_line,
                            &mut cur_w,
                            word_spans,
                            max_w,
                            0,
                        );
                    }
                }
            }
        }
    }

    if !cur_line.is_empty() || lines.is_empty() {
        lines.push(cur_line);
    }

    lines
}

pub fn wrap_tagged_lines_with_meta(
    lines: Vec<WrappableLine>,
    max_width: usize,
) -> (Vec<Line<'static>>, Vec<LineMeta>) {
    let mut wrapped_lines = Vec::new();
    let mut wrapped_meta = Vec::new();
    let mut prev_list_item_rows: Option<usize> = None;

    for item in lines {
        let is_list_item = item.is_list_item && detect_list_hanging_indent(&item.line).is_some();
        let (fragments, meta) =
            wrap_styled_line_with_meta_opt(item.line, max_width, is_list_item);
        let cur_rows = fragments.len();

        if is_list_item {
            if let Some(prev_rows) = prev_list_item_rows {
                if prev_rows >= 3 || cur_rows >= 3 {
                    wrapped_lines.push(Line::raw(""));
                    wrapped_meta.push(LineMeta::default());
                }
            }
            prev_list_item_rows = Some(cur_rows);
        } else {
            prev_list_item_rows = None;
        }

        wrapped_lines.extend(fragments);
        wrapped_meta.extend(meta);
    }
    debug_assert_eq!(wrapped_lines.len(), wrapped_meta.len());
    (wrapped_lines, wrapped_meta)
}

pub fn wrap_styled_lines_plain_with_meta(
    lines: Vec<Line<'static>>,
    max_width: usize,
) -> (Vec<Line<'static>>, Vec<LineMeta>) {
    wrap_tagged_lines_with_meta(
        lines
            .into_iter()
            .map(|line| WrappableLine {
                line,
                is_list_item: false,
            })
            .collect(),
        max_width,
    )
}

pub fn wrap_styled_lines_with_meta(
    lines: Vec<Line<'static>>,
    max_width: usize,
) -> (Vec<Line<'static>>, Vec<LineMeta>) {
    wrap_tagged_lines_with_meta(
        lines
            .into_iter()
            .map(|line| WrappableLine {
                line,
                is_list_item: true,
            })
            .collect(),
        max_width,
    )
}

pub fn wrap_styled_lines(lines: Vec<Line<'static>>, max_width: usize) -> Vec<Line<'static>> {
    wrap_styled_lines_with_meta(lines, max_width).0
}

pub fn wrap_styled_line(line: Line<'static>, max_width: usize) -> Vec<Line<'static>> {
    wrap_styled_line_with_meta(line, max_width).0
}

pub fn wrap_styled_line_with_meta(
    line: Line<'static>,
    max_width: usize,
) -> (Vec<Line<'static>>, Vec<LineMeta>) {
    wrap_styled_line_with_meta_opt(line, max_width, true)
}

fn can_fast_path_line(line: &Line<'_>, max_width: usize) -> bool {
    if line
        .spans
        .iter()
        .any(|s| s.content.bytes().any(|b| b < 0x20 || b == 0x7f))
    {
        return false;
    }
    spans_display_width(&line.spans) <= max_width
}

fn wrap_styled_line_with_meta_opt(
    line: Line<'static>,
    max_width: usize,
    allow_list_format: bool,
) -> (Vec<Line<'static>>, Vec<LineMeta>) {
    if max_width == 0 || can_fast_path_line(&line, max_width) {
        return (vec![line], vec![LineMeta::default()]);
    }

    let raw_indent = if allow_list_format {
        detect_list_hanging_indent(&line).unwrap_or(0)
    } else {
        0
    };
    let hanging_indent_cols = if raw_indent > 0 && max_width > raw_indent + 8 {
        raw_indent
    } else {
        0
    };

    let line_style = line.style;
    let line_alignment = line.alignment;
    let segments = tokenize_spans(line.spans, false);
    let mut out: Vec<Vec<Span<'static>>> = Vec::new();
    let mut out_meta: Vec<LineMeta> = Vec::new();
    let mut tracker = MetaTracker {
        out_meta: &mut out_meta,
        next_meta: LineMeta::default(),
        hanging_indent_cols,
    };
    let mut cur_line: Vec<Span<'static>> = Vec::new();
    let mut cur_w = 0usize;
    let mut has_word_on_line = false;
    let mut pending_ws: Option<(Vec<Span<'static>>, usize)> = None;

    for seg in segments {
        match seg {
            CellSegment::Space(sp_spans, sp_w) => {
                if has_word_on_line {
                    match &mut pending_ws {
                        Some((existing, existing_w)) => {
                            for sp in sp_spans {
                                push_merged_span(existing, sp.content.as_ref(), sp.style);
                            }
                            *existing_w += sp_w;
                        }
                        None => pending_ws = Some((sp_spans, sp_w)),
                    }
                } else {
                    push_spans_char_wrapped(
                        &mut out,
                        Some(&mut tracker),
                        &mut cur_line,
                        &mut cur_w,
                        sp_spans,
                        max_width,
                        hanging_indent_cols,
                    );
                }
            }
            CellSegment::Word(word_spans, word_w) => {
                let ws_w = if has_word_on_line {
                    pending_ws.as_ref().map_or(0, |(_, w)| *w)
                } else {
                    0
                };

                if cur_w + ws_w + word_w <= max_width {
                    if let Some((sp_spans, _)) = pending_ws.take() {
                        for sp in sp_spans {
                            push_merged_span(&mut cur_line, sp.content.as_ref(), sp.style);
                        }
                    }
                    for sp in word_spans {
                        push_merged_span(&mut cur_line, sp.content.as_ref(), sp.style);
                    }
                    cur_w += ws_w + word_w;
                } else {
                    let broke_on_ws = pending_ws.take().is_some();
                    let row_base_w = if out.is_empty() { 0 } else { hanging_indent_cols };
                    if cur_w > row_base_w && (has_word_on_line || word_w <= max_width) {
                        push_wrapped_line(
                            &mut out,
                            Some(&mut tracker),
                            std::mem::take(&mut cur_line),
                            broke_on_ws,
                        );
                        begin_continuation_row(&mut cur_line, &mut cur_w, hanging_indent_cols);
                    }

                    if cur_w + word_w <= max_width {
                        for sp in word_spans {
                            push_merged_span(&mut cur_line, sp.content.as_ref(), sp.style);
                        }
                        cur_w += word_w;
                    } else {
                        push_spans_char_wrapped(
                            &mut out,
                            Some(&mut tracker),
                            &mut cur_line,
                            &mut cur_w,
                            word_spans,
                            max_width,
                            hanging_indent_cols,
                        );
                    }
                }
                has_word_on_line = true;
            }
        }
    }

    if let Some((sp_spans, sp_w)) = pending_ws.take() {
        if cur_w + sp_w <= max_width {
            for sp in sp_spans {
                push_merged_span(&mut cur_line, sp.content.as_ref(), sp.style);
            }
        }
    }

    if !cur_line.is_empty() || out.is_empty() {
        push_wrapped_line(&mut out, Some(&mut tracker), cur_line, false);
    }

    let lines = out
        .into_iter()
        .map(|spans| {
            let mut l = Line::from(spans).style(line_style);
            l.alignment = line_alignment;
            l
        })
        .collect::<Vec<_>>();
    debug_assert_eq!(lines.len(), out_meta.len());
    (lines, out_meta)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plain(lines: &[Line<'_>]) -> Vec<String> {
        lines
            .iter()
            .map(|l| l.spans.iter().map(|s| s.content.as_ref()).collect())
            .collect()
    }

    #[test]
    fn test_wrap_styled_lines_with_meta_space_vs_hard_newline() {
        let input = vec![Line::raw("alpha beta gamma"), Line::raw("second line")];
        let (lines, meta) = wrap_styled_lines_with_meta(input.clone(), 11);
        assert_eq!(lines.len(), meta.len());
        assert_eq!(plain(&lines), vec!["alpha beta", "gamma", "second line"]);
        assert_eq!(
            meta,
            vec![
                LineMeta {
                    soft_wrapped: false,
                    joined_by_space: false,
                    hanging_indent_cols: 0,
                },
                LineMeta {
                    soft_wrapped: true,
                    joined_by_space: true,
                    hanging_indent_cols: 0,
                },
                LineMeta {
                    soft_wrapped: false,
                    joined_by_space: false,
                    hanging_indent_cols: 0,
                },
            ]
        );
        assert_eq!(wrap_styled_lines(input, 11), lines);
    }

    #[test]
    fn test_wrap_styled_lines_with_meta_mid_token_url_and_mixed() {
        let url = "https://example.com/very/long/path/token";
        let (lines, meta) = wrap_styled_lines_with_meta(vec![Line::raw(url)], 14);
        assert_eq!(lines.len(), meta.len());
        assert_eq!(
            plain(&lines),
            vec!["https://exampl", "e.com/very/lon", "g/path/token"]
        );
        assert_eq!(
            meta,
            vec![
                LineMeta {
                    soft_wrapped: false,
                    joined_by_space: false,
                    hanging_indent_cols: 0,
                },
                LineMeta {
                    soft_wrapped: true,
                    joined_by_space: false,
                    hanging_indent_cols: 0,
                },
                LineMeta {
                    soft_wrapped: true,
                    joined_by_space: false,
                    hanging_indent_cols: 0,
                },
            ]
        );

        let mixed = format!("See {url}");
        let (mixed_lines, mixed_meta) = wrap_styled_lines_with_meta(vec![Line::raw(mixed)], 14);
        assert_eq!(mixed_lines.len(), mixed_meta.len());
        assert_eq!(
            plain(&mixed_lines),
            vec!["See", "https://exampl", "e.com/very/lon", "g/path/token"]
        );
        assert_eq!(
            mixed_meta,
            vec![
                LineMeta {
                    soft_wrapped: false,
                    joined_by_space: false,
                    hanging_indent_cols: 0,
                },
                LineMeta {
                    soft_wrapped: true,
                    joined_by_space: true,
                    hanging_indent_cols: 0,
                },
                LineMeta {
                    soft_wrapped: true,
                    joined_by_space: false,
                    hanging_indent_cols: 0,
                },
                LineMeta {
                    soft_wrapped: true,
                    joined_by_space: false,
                    hanging_indent_cols: 0,
                },
            ]
        );
    }

    #[test]
    fn test_wrap_styled_lines_with_meta_edge_cases_preserve_length_invariant() {
        let (empty_lines, empty_meta) = wrap_styled_lines_with_meta(Vec::new(), 10);
        assert!(empty_lines.is_empty());
        assert!(empty_meta.is_empty());

        let (zero_w, zero_meta) = wrap_styled_lines_with_meta(vec![Line::raw("abc def")], 0);
        assert_eq!(zero_w.len(), zero_meta.len());
        assert_eq!(zero_meta, vec![LineMeta::default()]);

        let (blank, blank_meta) = wrap_styled_lines_with_meta(vec![Line::raw("")], 10);
        assert_eq!(blank.len(), blank_meta.len());
        assert_eq!(blank_meta, vec![LineMeta::default()]);

        let (wide, wide_meta) = wrap_styled_lines_with_meta(vec![Line::raw("🦀🦀🦀🦀")], 5);
        assert_eq!(wide.len(), wide_meta.len());
        assert_eq!(plain(&wide), vec!["🦀🦀", "🦀🦀"]);
        assert_eq!(
            wide_meta,
            vec![
                LineMeta {
                    soft_wrapped: false,
                    joined_by_space: false,
                    hanging_indent_cols: 0,
                },
                LineMeta {
                    soft_wrapped: true,
                    joined_by_space: false,
                    hanging_indent_cols: 0,
                },
            ]
        );
    }

    #[test]
    fn test_wrap_unordered_and_ordered_bullet_hanging_indent_and_meta() {
        let (lines, meta) =
            wrap_styled_lines_with_meta(vec![Line::raw("• alpha beta gamma")], 12);
        assert_eq!(plain(&lines), vec!["• alpha beta", "  gamma"]);
        assert_eq!(
            meta,
            vec![
                LineMeta {
                    soft_wrapped: false,
                    joined_by_space: false,
                    hanging_indent_cols: 0,
                },
                LineMeta {
                    soft_wrapped: true,
                    joined_by_space: true,
                    hanging_indent_cols: 2,
                },
            ]
        );

        let (accent_nested, accent_meta) =
            wrap_styled_lines_with_meta(vec![Line::raw("✦   • alpha beta gamma")], 16);
        assert_eq!(plain(&accent_nested), vec!["✦   • alpha beta", "      gamma"]);
        assert_eq!(
            accent_meta,
            vec![
                LineMeta {
                    soft_wrapped: false,
                    joined_by_space: false,
                    hanging_indent_cols: 0,
                },
                LineMeta {
                    soft_wrapped: true,
                    joined_by_space: true,
                    hanging_indent_cols: 6,
                },
            ]
        );

        let (ordered, ordered_meta) =
            wrap_styled_lines_with_meta(vec![Line::raw("10. alpha beta gamma")], 14);
        assert_eq!(plain(&ordered), vec!["10. alpha beta", "    gamma"]);
        assert_eq!(
            ordered_meta,
            vec![
                LineMeta {
                    soft_wrapped: false,
                    joined_by_space: false,
                    hanging_indent_cols: 0,
                },
                LineMeta {
                    soft_wrapped: true,
                    joined_by_space: true,
                    hanging_indent_cols: 4,
                },
            ]
        );
    }

    #[test]
    fn test_wrap_bullet_narrow_width_clamp_and_non_bullet_exclusions() {
        let (narrow, narrow_meta) =
            wrap_styled_lines_with_meta(vec![Line::raw("• alpha beta")], 10);
        assert!(narrow.iter().all(|l| l.width() <= 10));
        assert!(narrow_meta.iter().all(|m| m.hanging_indent_cols == 0));

        for non_bullet in [
            "│ • code bullet line wraps",
            "│ 1. code numbered line wraps",
            "✦ │ • quoted bullet inside assistant",
            "+ added diff line wraps here",
            "- removed diff line wraps here",
            "┃ • blockquote bullet line wraps",
            "1234567890. ten digits wraps here",
        ] {
            let (lines, meta) =
                wrap_styled_lines_with_meta(vec![Line::raw(non_bullet)], 18);
            assert!(lines.len() > 1);
            assert!(
                meta.iter().all(|m| m.hanging_indent_cols == 0),
                "unexpected hanging indent for {non_bullet:?}: {meta:?}"
            );
        }
    }

    #[test]
    fn test_wrap_bullet_adaptive_spacing_option_1a() {
        let short = vec![
            Line::raw("• one"),
            Line::raw("• two"),
            Line::raw("1. three"),
        ];
        let (short_lines, _) = wrap_styled_lines_with_meta(short, 20);
        assert_eq!(plain(&short_lines), vec!["• one", "• two", "1. three"]);

        // 2-line wrapped bullets retain hanging indent and stay tight together (0 blank rows)
        let two_line_bullets = vec![
            Line::raw("• first item wraps here"),
            Line::raw("• second item wraps too"),
            Line::raw("• third"),
        ];
        let (two_lines, two_meta) = wrap_styled_lines_with_meta(two_line_bullets, 16);
        assert_eq!(
            plain(&two_lines),
            vec![
                "• first item",
                "  wraps here",
                "• second item",
                "  wraps too",
                "• third",
            ]
        );
        assert_eq!(two_meta[1].hanging_indent_cols, 2);
        assert_eq!(two_meta[3].hanging_indent_cols, 2);

        // 3+ line prose bullets get a single blank row of breathing room
        let three_then_short = vec![
            Line::raw("• first item wraps into three rows"),
            Line::raw("• second"),
            Line::raw("• third"),
        ];
        let (tts_lines, tts_meta) = wrap_styled_lines_with_meta(three_then_short, 16);
        assert_eq!(
            plain(&tts_lines),
            vec![
                "• first item",
                "  wraps into",
                "  three rows",
                "",
                "• second",
                "• third",
            ]
        );
        assert_eq!(tts_meta[2].hanging_indent_cols, 2);
        assert_eq!(tts_meta[3], LineMeta::default());

        let short_then_three = vec![
            Line::raw("• first"),
            Line::raw("• second item wraps into three rows"),
        ];
        let (stt_lines, _) = wrap_styled_lines_with_meta(short_then_three, 16);
        assert_eq!(
            plain(&stt_lines),
            vec![
                "• first",
                "",
                "• second item",
                "  wraps into",
                "  three rows",
            ]
        );

        let already_spaced = vec![
            Line::raw("• first item wraps into three rows"),
            Line::raw(""),
            Line::raw("• second item wraps into three rows"),
        ];
        let (spaced_lines, _) = wrap_styled_lines_with_meta(already_spaced, 16);
        assert_eq!(
            plain(&spaced_lines),
            vec![
                "• first item",
                "  wraps into",
                "  three rows",
                "",
                "• second item",
                "  wraps into",
                "  three rows",
            ]
        );

        let bullet_then_prose = vec![
            Line::raw("• first item wraps into three rows"),
            Line::raw("Plain paragraph"),
        ];
        let (btp_lines, _) = wrap_styled_lines_with_meta(bullet_then_prose, 16);
        assert_eq!(
            plain(&btp_lines),
            vec![
                "• first item",
                "  wraps into",
                "  three rows",
                "Plain paragraph",
            ]
        );
    }

    #[test]
    fn test_wrap_bullet_char_wrapped_long_url() {
        let (lines, meta) = wrap_styled_lines_with_meta(
            vec![Line::raw("• https://example.com/very/long/path")],
            14,
        );
        assert!(lines.iter().all(|l| l.width() <= 14));
        assert_eq!(
            plain(&lines),
            vec![
                "•",
                "  https://exam",
                "  ple.com/very",
                "  /long/path",
            ]
        );
        assert_eq!(
            meta,
            vec![
                LineMeta {
                    soft_wrapped: false,
                    joined_by_space: false,
                    hanging_indent_cols: 0,
                },
                LineMeta {
                    soft_wrapped: true,
                    joined_by_space: true,
                    hanging_indent_cols: 2,
                },
                LineMeta {
                    soft_wrapped: true,
                    joined_by_space: false,
                    hanging_indent_cols: 2,
                },
                LineMeta {
                    soft_wrapped: true,
                    joined_by_space: false,
                    hanging_indent_cols: 2,
                },
            ]
        );
    }
}
