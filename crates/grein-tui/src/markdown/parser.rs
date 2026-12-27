use std::borrow::Cow;
use std::ops::Range;
use std::sync::Arc;

use pulldown_cmark::{CodeBlockKind, Event, Options, Parser, Tag};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};

use crate::syntax::{CodeSyntaxHighlighter, SyntaxPalette};
use crate::theme::ThemePalette;

use super::ansi::AnsiLineRenderer;
use super::inline::parse_inline_spans_with_ranges;
use super::table::{render_table, try_parse_table};
use super::table_meta::{shift_inline_code_ranges, shift_link_ranges, InlineRanges};
use super::wrap::{str_display_width, CodeCopyTarget, WrappableLine};
use super::{
    fence_header_prefix, is_closing_fence_for, normalize_fence_tag, open_fence_header,
    parse_opening_fence, parse_shell_header_line, render_plain_fence_line, strip_blockquote_prefix,
    strip_heading_prefix, MarkdownDocumentParser,
};

pub(super) struct PulldownMarkdownParser;

struct RenderCtx<'a> {
    src: &'a str,
    max_width: Option<usize>,
    theme: &'a ThemePalette,
    base_style: Style,
    allow_role_markers: bool,
    highlighter: &'a dyn CodeSyntaxHighlighter,
    ansi_renderer: &'a dyn AnsiLineRenderer,
    out: Vec<WrappableLine>,
    in_user_block: bool,
    pending_assistant_accent: bool,
    suppress_next_gap: bool,
    last_emitted_end: Option<usize>,
    accent_style: Style,
    arrow_color: Option<Color>,
}

impl<'a> RenderCtx<'a> {
    fn emit_gap_if_blank(&mut self, next_start: usize) {
        let suppress = std::mem::take(&mut self.suppress_next_gap);
        let Some(prev_end) = self.last_emitted_end else {
            return;
        };
        let trimmed_prev = prev_end
            - self.src[..prev_end]
                .bytes()
                .rev()
                .take_while(|&b| b == b'\n' || b == b'\r')
                .count();
        if next_start <= trimmed_prev {
            return;
        }
        let gap = &self.src[trimmed_prev..next_start];
        let has_blank = gap.bytes().filter(|&b| b == b'\n').count() >= 2;
        if has_blank {
            self.in_user_block = false;
            if !suppress && !self.pending_assistant_accent {
                push_plain(&mut self.out, Line::raw(""));
            }
        }
    }

    fn flush_accent(&mut self) {
        if std::mem::take(&mut self.pending_assistant_accent) {
            push_plain(
                &mut self.out,
                Line::from(Span::styled("✦", self.accent_style)),
            );
        }
    }

    fn push_with_accent(&mut self, line: Line<'static>, is_list_item: bool) {
        self.push_tagged_with_accent(line, InlineRanges::default(), is_list_item);
    }

    fn push_tagged_with_accent(
        &mut self,
        line: Line<'static>,
        ranges: InlineRanges,
        is_list_item: bool,
    ) {
        self.push_tagged_with_accent_and_gutter(line, ranges, is_list_item, 0);
    }

    fn push_tagged_with_accent_and_gutter(
        &mut self,
        mut line: Line<'static>,
        mut ranges: InlineRanges,
        is_list_item: bool,
        mut gutter_prefix_cols: usize,
    ) {
        if std::mem::take(&mut self.pending_assistant_accent) {
            let mut spans = Vec::with_capacity(line.spans.len() + 1);
            spans.push(Span::styled("✦ ", self.accent_style));
            spans.extend(line.spans);
            line.spans = spans;
            shift_inline_code_ranges(&mut ranges.code, 2);
            shift_link_ranges(&mut ranges.links, 2);
            if gutter_prefix_cols > 0 {
                gutter_prefix_cols += 2;
            }
        }
        let mut w = WrappableLine::plain(line);
        w.is_list_item = is_list_item;
        w.inline_code_ranges = ranges.code;
        w.link_ranges = ranges.links;
        w.gutter_prefix_cols = gutter_prefix_cols;
        self.out.push(w);
    }

    fn mark_end(&mut self, end: usize) {
        self.last_emitted_end = Some(end);
        self.suppress_next_gap = false;
    }

    fn render_inline_tagged(&self, text: &str, style: Style) -> (Vec<Span<'static>>, InlineRanges) {
        parse_inline_spans_with_ranges(
            text,
            style,
            self.theme.inline_code,
            self.theme.inline_code_bg,
            self.theme.accent,
            self.arrow_color,
        )
    }
}

impl MarkdownDocumentParser for PulldownMarkdownParser {
    fn render_document(
        &self,
        markdown: &str,
        max_width: Option<usize>,
        theme: &ThemePalette,
        base_style: Style,
        allow_role_markers: bool,
        highlighter: &dyn CodeSyntaxHighlighter,
        ansi_renderer: &dyn AnsiLineRenderer,
    ) -> Vec<WrappableLine> {
        if markdown.is_empty() {
            return Vec::new();
        }

        let normalized = if allow_role_markers {
            normalize_inline_user_fence(markdown)
        } else {
            Cow::Borrowed(markdown)
        };
        let src = normalized.as_ref();

        let mut options = Options::empty();
        options.insert(Options::ENABLE_TABLES);
        options.insert(Options::ENABLE_STRIKETHROUGH);

        let mut ctx = RenderCtx {
            src,
            max_width,
            theme,
            base_style,
            allow_role_markers,
            highlighter,
            ansi_renderer,
            out: Vec::new(),
            in_user_block: false,
            pending_assistant_accent: false,
            suppress_next_gap: false,
            last_emitted_end: None,
            accent_style: Style::default()
                .fg(theme.accent)
                .add_modifier(Modifier::BOLD),
            arrow_color: Some(theme.accent_secondary),
        };

        let events: Vec<(Event<'_>, Range<usize>)> =
            Parser::new_ext(src, options).into_offset_iter().collect();
        let mut i = 0usize;
        while i < events.len() {
            i = process_block_event(&events, i, &mut ctx);
        }

        ctx.flush_accent();

        if ctx.out.is_empty() && !markdown.is_empty() {
            push_plain(
                &mut ctx.out,
                Line::from(Span::styled(markdown.to_string(), base_style)),
            );
        }
        ctx.out
    }

    fn parse_inline_spans(
        &self,
        text: &str,
        base: Style,
        inline_code_color: Color,
        link_color: Color,
        arrow_color: Option<Color>,
    ) -> Vec<Span<'static>> {
        parse_inline_spans_with_ranges(
            text,
            base,
            inline_code_color,
            Color::Reset,
            link_color,
            arrow_color,
        )
        .0
    }
}

fn process_block_event(
    events: &[(Event<'_>, Range<usize>)],
    start_idx: usize,
    ctx: &mut RenderCtx<'_>,
) -> usize {
    let (ev, range) = &events[start_idx];
    let range = range.clone();

    match ev {
        Event::Start(Tag::CodeBlock(kind)) => {
            let end_idx = find_matching_end(events, start_idx);
            match kind {
                CodeBlockKind::Fenced(info) => {
                    ctx.emit_gap_if_blank(range.start);
                    ctx.flush_accent();
                    render_fenced_block(info.as_ref(), range.clone(), ctx);
                    ctx.mark_end(range.end);
                }
                CodeBlockKind::Indented => {
                    ctx.emit_gap_if_blank(range.start);
                    render_raw_paragraph_slice(&ctx.src[range.clone()], ctx);
                    ctx.mark_end(range.end);
                }
            }
            end_idx + 1
        }
        Event::Start(Tag::Table(_)) => {
            let end_idx = find_matching_end(events, start_idx);
            ctx.emit_gap_if_blank(range.start);
            ctx.in_user_block = false;
            ctx.flush_accent();
            let raw_lines: Vec<&str> = ctx.src[range.clone()].lines().collect();
            if let Some((table, _)) = try_parse_table(&raw_lines, 0) {
                ctx.out.extend(render_table(
                    &table,
                    ctx.max_width,
                    ctx.theme,
                    ctx.base_style,
                ));
            } else {
                render_raw_paragraph_slice(&ctx.src[range.clone()], ctx);
            }
            ctx.mark_end(range.end);
            end_idx + 1
        }
        Event::Start(Tag::Heading { .. }) => {
            let end_idx = find_matching_end(events, start_idx);
            let raw = ctx.src[range.clone()].trim();
            if ctx.allow_role_markers {
                if let Some(user_prompt) = raw
                    .strip_prefix("# User: ")
                    .or_else(|| (raw == "# User:").then_some(""))
                {
                    ctx.emit_gap_if_blank(range.start);
                    ctx.flush_accent();
                    ctx.in_user_block = true;
                    let user_text_style = Style::default().fg(ctx.theme.user_text);
                    let user_accent_style = Style::default()
                        .fg(ctx.theme.user_accent)
                        .add_modifier(Modifier::BOLD);
                    let next_is_fence = matches!(
                        events.get(end_idx + 1),
                        Some((Event::Start(Tag::CodeBlock(CodeBlockKind::Fenced(_))), _))
                    );
                    if user_prompt.is_empty() && next_is_fence {
                        push_plain(
                            &mut ctx.out,
                            Line::from(Span::styled("❯", user_accent_style)),
                        );
                    } else {
                        let mut spans = vec![Span::styled("❯ ", user_accent_style)];
                        let mut ranges = InlineRanges::default();
                        if !user_prompt.is_empty() {
                            let (inline_spans, mut inline_ranges) =
                                ctx.render_inline_tagged(user_prompt, user_text_style);
                            shift_inline_code_ranges(&mut inline_ranges.code, 2);
                            shift_link_ranges(&mut inline_ranges.links, 2);
                            spans.extend(inline_spans);
                            ranges = inline_ranges;
                        }
                        let mut w = WrappableLine::plain(Line::from(spans));
                        w.inline_code_ranges = ranges.code;
                        w.link_ranges = ranges.links;
                        ctx.out.push(w);
                    }
                    ctx.mark_end(range.end);
                    return end_idx + 1;
                }
                if raw == "## Assistant" || raw == "## Agent (agy)" {
                    ctx.emit_gap_if_blank(range.start);
                    ctx.in_user_block = false;
                    ctx.flush_accent();
                    ctx.pending_assistant_accent = true;
                    ctx.suppress_next_gap = true;
                    ctx.last_emitted_end = Some(range.end);
                    return end_idx + 1;
                }
            }

            ctx.emit_gap_if_blank(range.start);
            ctx.in_user_block = false;
            let heading_text = strip_heading_prefix(raw)
                .unwrap_or_else(|| raw.lines().next().unwrap_or("").trim());
            let heading_style = Style::default()
                .fg(ctx.theme.heading)
                .add_modifier(Modifier::BOLD);
            let (spans, ranges) = ctx.render_inline_tagged(heading_text, heading_style);
            let rendered_line = Line::from(if spans.is_empty() {
                vec![Span::styled(String::new(), heading_style)]
            } else {
                spans
            });
            ctx.push_tagged_with_accent(rendered_line, ranges, false);
            ctx.mark_end(range.end);
            end_idx + 1
        }
        Event::Rule => {
            ctx.emit_gap_if_blank(range.start);
            ctx.in_user_block = false;
            ctx.flush_accent();
            let rule_len = match ctx.max_width {
                Some(w) => w.clamp(3, 60),
                None => 32,
            };
            push_plain(
                &mut ctx.out,
                Line::from(Span::styled(
                    "─".repeat(rule_len),
                    Style::default().fg(ctx.theme.table_border),
                )),
            );
            ctx.mark_end(range.end);
            start_idx + 1
        }
        Event::Start(Tag::BlockQuote(_)) => {
            let end_idx = find_matching_end(events, start_idx);
            ctx.emit_gap_if_blank(range.start);
            ctx.in_user_block = false;
            render_blockquote_slice(&ctx.src[range.clone()], ctx);
            ctx.mark_end(range.end);
            end_idx + 1
        }
        Event::Start(Tag::List(_)) => {
            let end_idx = find_matching_end(events, start_idx);
            ctx.emit_gap_if_blank(range.start);
            ctx.in_user_block = false;
            render_list_events(&events[start_idx + 1..end_idx], ctx);
            ctx.mark_end(range.end);
            end_idx + 1
        }
        Event::Start(Tag::Paragraph) => {
            let end_idx = find_matching_end(events, start_idx);
            ctx.emit_gap_if_blank(range.start);
            render_raw_paragraph_slice(&ctx.src[range.clone()], ctx);
            ctx.mark_end(range.end);
            end_idx + 1
        }
        Event::Start(Tag::HtmlBlock) => {
            let end_idx = find_matching_end(events, start_idx);
            ctx.emit_gap_if_blank(range.start);
            render_raw_paragraph_slice(&ctx.src[range.clone()], ctx);
            ctx.mark_end(range.end);
            end_idx + 1
        }
        _ => start_idx + 1,
    }
}

fn find_matching_end(events: &[(Event<'_>, Range<usize>)], start_idx: usize) -> usize {
    let mut depth = 0usize;
    for (idx, (ev, _)) in events.iter().enumerate().skip(start_idx) {
        match ev {
            Event::Start(_) => depth += 1,
            Event::End(_) => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return idx;
                }
            }
            _ => {}
        }
    }
    events.len().saturating_sub(1)
}

fn leading_indent_cols(line: &str) -> usize {
    let mut cols = 0usize;
    for ch in line.chars() {
        match ch {
            ' ' => cols += 1,
            '\t' => cols += 4 - (cols % 4),
            _ => break,
        }
    }
    cols
}

fn strip_leading_indent(line: &str, max_cols: usize) -> &str {
    if max_cols == 0 {
        return line;
    }
    let mut cols = 0usize;
    let mut idx = 0usize;
    for (i, ch) in line.char_indices() {
        let w = match ch {
            ' ' => 1,
            '\t' => 4 - (cols % 4),
            _ => break,
        };
        if cols + w > max_cols {
            break;
        }
        cols += w;
        idx = i + ch.len_utf8();
        if cols == max_cols {
            break;
        }
    }
    &line[idx..]
}

fn fenced_block_indent(
    src: &str,
    block_start: usize,
    first_line: &str,
    closing_line: Option<&str>,
    body_lines: &[&str],
) -> usize {
    let first_indent = leading_indent_cols(first_line);
    if first_indent > 0 {
        return first_indent;
    }
    let line_start = src[..block_start].rfind('\n').map_or(0, |p| p + 1);
    let prefix = &src[line_start..block_start];
    if prefix.is_empty() {
        return 0;
    }
    if let Some(close) = closing_line {
        let close_indent = leading_indent_cols(close);
        if close_indent > 0 {
            return close_indent;
        }
    }
    let common_body_indent = body_lines
        .iter()
        .map(|l| l.strip_suffix('\r').unwrap_or(l))
        .filter(|l| !l.trim().is_empty())
        .map(leading_indent_cols)
        .min()
        .unwrap_or(0);
    if prefix.trim().is_empty() {
        leading_indent_cols(prefix)
    } else {
        str_display_width(prefix).min(common_body_indent)
    }
}

fn render_fenced_block(info: &str, range: Range<usize>, ctx: &mut RenderCtx<'_>) {
    let block_slice = &ctx.src[range.clone()];
    let mut lines: Vec<&str> = block_slice.split('\n').collect();
    if lines.last().is_some_and(|l| l.is_empty()) && block_slice.ends_with('\n') {
        lines.pop();
    }
    let Some(first_line) = lines.first().copied() else {
        return;
    };
    let (fence_char, fence_len, parsed_tag) = parse_opening_fence(first_line)
        .unwrap_or_else(|| ('`', 3, normalize_fence_tag(info).to_string()));
    let lang = if !parsed_tag.is_empty() {
        parsed_tag
    } else {
        normalize_fence_tag(info).to_string()
    };

    let mut body_end = lines.len();
    let mut is_closed = false;
    if body_end > 1 && is_closing_fence_for(lines[body_end - 1].trim(), fence_char, fence_len) {
        body_end -= 1;
        is_closed = true;
    }
    let body_lines = &lines[1..body_end];
    let indent_cols = fenced_block_indent(
        ctx.src,
        range.start,
        first_line,
        is_closed.then(|| lines[body_end]),
        body_lines,
    );

    let is_ansi = lang.eq_ignore_ascii_case("ansi");
    if is_ansi {
        let mut ansi_style = Style::default();
        for &line in body_lines {
            let line = strip_leading_indent(line.strip_suffix('\r').unwrap_or(line), indent_cols);
            push_plain(
                &mut ctx.out,
                ctx.ansi_renderer.render_ansi_line_with_stderr_color(
                    line,
                    &mut ansi_style,
                    ctx.theme.error,
                ),
            );
        }
        return;
    }

    let body_joined = body_lines
        .iter()
        .map(|l| strip_leading_indent(l.strip_suffix('\r').unwrap_or(l), indent_cols))
        .collect::<Vec<_>>()
        .join("\n");
    let has_copy = !body_joined.trim().is_empty();
    let prefix_w = str_display_width(&fence_header_prefix(&lang));
    let mut header = WrappableLine::plain(open_fence_header(&lang, ctx.theme, has_copy));
    header.is_fence_chrome = true;
    header.no_wrap = true;
    header.code_copy = has_copy.then(|| CodeCopyTarget {
        start_col: prefix_w,
        end_col: prefix_w + str_display_width(" ⧉"),
        text: Arc::from(body_joined.as_str()),
    });
    ctx.out.push(header);

    if !ctx.highlighter.supports_language(&lang) {
        for &line in body_lines {
            let line = strip_leading_indent(line.strip_suffix('\r').unwrap_or(line), indent_cols);
            push_plain(&mut ctx.out, render_plain_fence_line(line, ctx.theme));
        }
    } else if !body_lines.is_empty() {
        let syntax_palette = SyntaxPalette::from_theme(ctx.theme);
        let highlighted = if is_closed {
            ctx.highlighter
                .highlight_block_with_palette(&lang, &body_joined, &syntax_palette)
        } else {
            ctx.highlighter.highlight_streaming_block_with_palette(
                &lang,
                &body_joined,
                &syntax_palette,
            )
        };
        for mut code_line in highlighted {
            if let Some(base_fg) = ctx.base_style.fg {
                for span in &mut code_line.spans {
                    if span.style.fg.is_none() || span.style.fg == Some(Color::Reset) {
                        span.style.fg = Some(base_fg);
                    }
                }
            }
            push_plain(&mut ctx.out, code_line);
        }
        if body_lines.last().is_some_and(|l| {
            strip_leading_indent(l.strip_suffix('\r').unwrap_or(l), indent_cols).is_empty()
        }) {
            push_plain(
                &mut ctx.out,
                Line::from(Span::styled(String::new(), ctx.base_style)),
            );
        }
    }

    if is_closed {
        let mut footer = WrappableLine::plain(Line::from(Span::styled(
            "╰───".to_string(),
            Style::default().fg(ctx.theme.muted),
        )));
        footer.is_fence_chrome = true;
        footer.no_wrap = true;
        ctx.out.push(footer);
    }
}

fn render_blockquote_slice(slice: &str, ctx: &mut RenderCtx<'_>) {
    let quote_base = Style::default()
        .fg(ctx.theme.muted)
        .add_modifier(Modifier::ITALIC);
    let mut lines: Vec<&str> = slice.split('\n').collect();
    if lines.last().is_some_and(|l| l.is_empty()) && slice.ends_with('\n') {
        lines.pop();
    }
    for raw in lines {
        let trimmed = raw.strip_suffix('\r').unwrap_or(raw).trim();
        let quote = strip_blockquote_prefix(trimmed).unwrap_or(trimmed);
        let mut spans = vec![Span::styled("│ ", Style::default().fg(ctx.theme.muted))];
        let (inline_spans, mut ranges) = ctx.render_inline_tagged(quote, quote_base);
        shift_inline_code_ranges(&mut ranges.code, 2);
        shift_link_ranges(&mut ranges.links, 2);
        spans.extend(inline_spans);
        ctx.push_tagged_with_accent_and_gutter(Line::from(spans), ranges, false, 2);
    }
}

fn render_list_events(events: &[(Event<'_>, Range<usize>)], ctx: &mut RenderCtx<'_>) {
    let mut idx = 0usize;
    while idx < events.len() {
        match &events[idx] {
            (Event::Start(Tag::Item), item_range) => {
                let end_idx = find_matching_end(events, idx);
                render_list_item(&events[idx + 1..end_idx], item_range.clone(), ctx);
                idx = end_idx + 1;
            }
            _ => idx += 1,
        }
    }
}

fn is_list_item_block_event(ev: &Event<'_>) -> bool {
    matches!(
        ev,
        Event::Start(
            Tag::Paragraph
                | Tag::List(_)
                | Tag::CodeBlock(_)
                | Tag::BlockQuote(_)
                | Tag::Table(_)
                | Tag::Heading { .. }
                | Tag::HtmlBlock
        ) | Event::Rule
    )
}

fn render_list_item(
    inner: &[(Event<'_>, Range<usize>)],
    item_range: Range<usize>,
    ctx: &mut RenderCtx<'_>,
) {
    let mut line_start = ctx.src[..item_range.start]
        .rfind('\n')
        .map_or(0, |pos| pos + 1);
    if !ctx.src[line_start..item_range.start].trim().is_empty() {
        line_start = item_range.start;
    }
    let first_line_end = ctx.src[line_start..]
        .find('\n')
        .map_or(ctx.src.len(), |rel| line_start + rel);
    let first_line = ctx.src[line_start..first_line_end]
        .strip_suffix('\r')
        .unwrap_or(&ctx.src[line_start..first_line_end]);
    let block_starts_on_first_line = inner.first().is_some_and(|(ev, r)| {
        is_list_item_block_event(ev)
            && !matches!(ev, Event::Start(Tag::Paragraph))
            && r.start <= first_line_end
    });

    if let Some((indent, marker, body)) = split_list_prefix(first_line) {
        ctx.emit_gap_if_blank(line_start);
        if block_starts_on_first_line {
            let prefix = format!("{indent}{}", marker.trim_end());
            ctx.push_with_accent(
                Line::from(Span::styled(
                    prefix,
                    Style::default().fg(ctx.theme.accent_secondary),
                )),
                true,
            );
            ctx.mark_end(first_line_end);
        } else {
            let prefix = format!("{indent}{marker}");
            let prefix_w = str_display_width(&prefix);
            let mut spans = vec![Span::styled(
                prefix,
                Style::default().fg(ctx.theme.accent_secondary),
            )];
            let (inline_spans, mut ranges) = ctx.render_inline_tagged(body, ctx.base_style);
            shift_inline_code_ranges(&mut ranges.code, prefix_w);
            shift_link_ranges(&mut ranges.links, prefix_w);
            spans.extend(inline_spans);
            ctx.push_tagged_with_accent(Line::from(spans), ranges, true);
            ctx.mark_end(first_line_end);
        }
    }

    let mut idx = 0usize;
    let mut skipped_first_block = false;
    while idx < inner.len() {
        let (ev, range) = &inner[idx];
        match ev {
            Event::Start(Tag::Paragraph) => {
                let end_idx = find_matching_end(inner, idx);
                if !skipped_first_block && range.start <= first_line_end {
                    skipped_first_block = true;
                    if range.end > first_line_end + 1 {
                        let rest = &ctx.src[first_line_end + 1..range.end];
                        render_raw_paragraph_slice(rest, ctx);
                        ctx.mark_end(range.end);
                    }
                } else {
                    ctx.emit_gap_if_blank(range.start);
                    render_raw_paragraph_slice(&ctx.src[range.clone()], ctx);
                    ctx.mark_end(range.end);
                }
                idx = end_idx + 1;
            }
            Event::Start(Tag::List(_)) => {
                let end_idx = find_matching_end(inner, idx);
                render_list_events(&inner[idx + 1..end_idx], ctx);
                idx = end_idx + 1;
            }
            Event::Start(
                Tag::CodeBlock(_)
                | Tag::BlockQuote(_)
                | Tag::Table(_)
                | Tag::Heading { .. }
                | Tag::HtmlBlock,
            )
            | Event::Rule => {
                skipped_first_block = true;
                idx = process_block_event(inner, idx, ctx);
            }
            _ => {
                let mut run_end = idx + 1;
                while run_end < inner.len() && !is_list_item_block_event(&inner[run_end].0) {
                    run_end += 1;
                }
                let run_start = inner[idx..run_end]
                    .iter()
                    .map(|(_, r)| r.start)
                    .min()
                    .unwrap_or(range.start);
                let run_end_byte = inner[idx..run_end]
                    .iter()
                    .map(|(_, r)| r.end)
                    .max()
                    .unwrap_or(range.end);
                if !skipped_first_block && run_start <= first_line_end {
                    skipped_first_block = true;
                    if run_end_byte > first_line_end + 1 {
                        let rest = &ctx.src[first_line_end + 1..run_end_byte];
                        render_raw_paragraph_slice(rest, ctx);
                        ctx.mark_end(run_end_byte);
                    }
                } else {
                    ctx.emit_gap_if_blank(run_start);
                    render_raw_paragraph_slice(&ctx.src[run_start..run_end_byte], ctx);
                    ctx.mark_end(run_end_byte);
                }
                idx = run_end;
            }
        }
    }
}

fn render_raw_paragraph_slice(slice: &str, ctx: &mut RenderCtx<'_>) {
    let raw_lines: Vec<&str> = slice.lines().collect();
    let mut idx = 0usize;
    while idx < raw_lines.len() {
        let line = raw_lines[idx];
        let trimmed = line.trim();

        if idx + 1 < raw_lines.len() {
            if let Some((table, next_idx)) = try_parse_table(&raw_lines, idx) {
                ctx.flush_accent();
                ctx.out.extend(render_table(
                    &table,
                    ctx.max_width,
                    ctx.theme,
                    ctx.base_style,
                ));
                idx = next_idx;
                continue;
            }
        }

        if ctx.in_user_block {
            let user_text_style = Style::default().fg(ctx.theme.user_text);
            let mut spans = vec![Span::styled("  ", user_text_style)];
            let (inline_spans, mut ranges) = ctx.render_inline_tagged(line, user_text_style);
            shift_inline_code_ranges(&mut ranges.code, 2);
            shift_link_ranges(&mut ranges.links, 2);
            spans.extend(inline_spans);
            let mut w = WrappableLine::plain(Line::from(spans));
            w.inline_code_ranges = ranges.code;
            w.link_ranges = ranges.links;
            ctx.out.push(w);
        } else if let Some((cmd, exit_code)) = parse_shell_header_line(trimmed) {
            let exit_color = if exit_code == 0 {
                ctx.theme.success
            } else {
                ctx.theme.error
            };
            let rendered_line = Line::from(vec![
                Span::styled(
                    format!("$ {cmd} "),
                    ctx.base_style.add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    format!("(exit {exit_code})"),
                    Style::default().fg(exit_color),
                ),
            ]);
            ctx.push_with_accent(rendered_line, false);
        } else if trimmed.is_empty() {
            push_plain(&mut ctx.out, Line::raw(""));
        } else {
            let (spans, ranges) = ctx.render_inline_tagged(line, ctx.base_style);
            ctx.push_tagged_with_accent(Line::from(spans), ranges, false);
        }
        idx += 1;
    }
}

fn normalize_inline_user_fence(markdown: &str) -> Cow<'_, str> {
    if !markdown.contains("# User:") {
        return Cow::Borrowed(markdown);
    }
    let mut active_fence: Option<(char, usize)> = None;
    let mut changed = false;
    let mut out = String::new();
    let total_lines = markdown.split('\n').count();

    for (idx, line) in markdown.split('\n').enumerate() {
        let clean = line.strip_suffix('\r').unwrap_or(line);
        let trimmed = clean.trim();
        let mut rewritten = None;

        if let Some((fc, fl)) = active_fence {
            if is_closing_fence_for(trimmed, fc, fl) {
                active_fence = None;
            }
        } else if let Some(rest) = trimmed.strip_prefix("# User: ") {
            if let Some((fc, fl, _)) = parse_opening_fence(rest) {
                active_fence = Some((fc, fl));
                rewritten = Some(format!("# User:\n{rest}"));
            }
        } else if let Some((fc, fl, _)) = parse_opening_fence(clean) {
            active_fence = Some((fc, fl));
        }

        if let Some(new_text) = rewritten {
            if !changed {
                let prefix_len = markdown
                    .split('\n')
                    .take(idx)
                    .map(|l| l.len() + 1)
                    .sum::<usize>();
                out.reserve(markdown.len() + 4);
                out.push_str(&markdown[..prefix_len]);
                changed = true;
            }
            out.push_str(&new_text);
            if line.ends_with('\r') {
                out.push('\r');
            }
        } else if changed {
            out.push_str(line);
        }

        if changed && idx + 1 < total_lines {
            out.push('\n');
        }
    }

    if changed {
        Cow::Owned(out)
    } else {
        Cow::Borrowed(markdown)
    }
}

fn split_list_prefix(line: &str) -> Option<(String, Cow<'_, str>, &str)> {
    let indent_len = line.len() - line.trim_start().len();
    let indent = line[..indent_len].replace('\t', "  ");
    let rest = &line[indent_len..];
    for marker in ["-", "*", "+"] {
        if let Some(after) = rest.strip_prefix(marker) {
            if after.is_empty() {
                return Some((indent, Cow::Borrowed("• "), ""));
            }
            if let Some(body) = after.strip_prefix(' ').or_else(|| after.strip_prefix('\t')) {
                return Some((indent, Cow::Borrowed("• "), body));
            }
        }
    }
    let digits_len = rest.bytes().take_while(|b| b.is_ascii_digit()).count();
    if (1..=9).contains(&digits_len) {
        let after_digits = &rest[digits_len..];
        if let Some(sep) = after_digits
            .chars()
            .next()
            .filter(|&c| c == '.' || c == ')')
        {
            let after_sep = &after_digits[1..];
            if after_sep.is_empty() {
                return Some((
                    indent,
                    Cow::Owned(format!("{}{} ", &rest[..digits_len], sep)),
                    "",
                ));
            }
            if let Some(body) = after_sep.strip_prefix(' ') {
                return Some((indent, Cow::Borrowed(&rest[..digits_len + 2]), body));
            }
            if let Some(body) = after_sep.strip_prefix('\t') {
                return Some((
                    indent,
                    Cow::Owned(format!("{}{} ", &rest[..digits_len], sep)),
                    body,
                ));
            }
        }
    }
    None
}

fn push_plain(out: &mut Vec<WrappableLine>, line: Line<'static>) {
    out.push(WrappableLine::plain(line));
}
