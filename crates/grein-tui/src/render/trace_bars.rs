pub fn format_duration_ms(ms: u64) -> String {
    if ms < 1_000 {
        return format!("{ms}ms");
    }
    if ms < 60_000 {
        return format!("{:.1}s", ms as f64 / 1_000.0);
    }
    let total_secs = ms / 1_000;
    let mins = total_secs / 60;
    let secs = total_secs % 60;
    format!("{mins}m {secs:02}s")
}

pub fn format_tokens_compact(tokens: u64) -> String {
    if tokens < 1_000 {
        return tokens.to_string();
    }
    if tokens < 1_000_000 {
        return format!("{:.1}k", tokens as f64 / 1_000.0);
    }
    format!("{:.1}M", tokens as f64 / 1_000_000.0)
}

pub fn render_waterfall_bar(
    turn_start_ms: u64,
    turn_span_ms: u64,
    span_start_ms: u64,
    span_end_ms: u64,
    width: usize,
    active: bool,
) -> (usize, usize, String) {
    if width == 0 {
        return (0, 0, String::new());
    }

    let total = turn_span_ms.max(1) as f64;
    let rel_start = span_start_ms.saturating_sub(turn_start_ms) as f64;
    let rel_end = span_end_ms.max(span_start_ms).saturating_sub(turn_start_ms) as f64;

    let start_frac = (rel_start / total).clamp(0.0, 1.0);
    let end_frac = (rel_end / total).clamp(start_frac, 1.0);

    let start_col = ((start_frac * width as f64).floor() as usize).min(width - 1);
    let end_col = ((end_frac * width as f64).ceil() as usize).clamp(start_col + 1, width);
    let bar_len = end_col - start_col;

    let fill = if active { '▒' } else { '█' };
    let mut rendered = String::with_capacity(width * fill.len_utf8());
    for _ in 0..start_col {
        rendered.push(' ');
    }
    for _ in 0..bar_len {
        rendered.push(fill);
    }
    for _ in end_col..width {
        rendered.push(' ');
    }

    (start_col, bar_len, rendered)
}

pub fn truncate_detail_lines(raw: &str, max_lines: usize) -> (Vec<String>, usize) {
    let mut lines: Vec<String> = raw.lines().map(str::to_string).collect();
    while lines.last().is_some_and(String::is_empty) {
        lines.pop();
    }
    if max_lines == 0 {
        let omitted = lines.len();
        return (Vec::new(), omitted);
    }
    if lines.len() <= max_lines {
        return (lines, 0);
    }
    let omitted = lines.len() - max_lines;
    lines.truncate(max_lines);
    (lines, omitted)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_duration_ms_formats_milliseconds_seconds_and_minutes() {
        assert_eq!(format_duration_ms(0), "0ms");
        assert_eq!(format_duration_ms(320), "320ms");
        assert_eq!(format_duration_ms(999), "999ms");
        assert_eq!(format_duration_ms(1_000), "1.0s");
        assert_eq!(format_duration_ms(42_100), "42.1s");
        assert_eq!(format_duration_ms(60_000), "1m 00s");
        assert_eq!(format_duration_ms(65_000), "1m 05s");
        assert_eq!(format_duration_ms(72_000), "1m 12s");
    }

    #[test]
    fn format_tokens_compact_formats_raw_thousands_and_millions() {
        assert_eq!(format_tokens_compact(0), "0");
        assert_eq!(format_tokens_compact(850), "850");
        assert_eq!(format_tokens_compact(999), "999");
        assert_eq!(format_tokens_compact(1_000), "1.0k");
        assert_eq!(format_tokens_compact(18_400), "18.4k");
        assert_eq!(format_tokens_compact(1_000_000), "1.0M");
        assert_eq!(format_tokens_compact(1_200_000), "1.2M");
    }

    #[test]
    fn render_waterfall_bar_handles_zero_and_single_width() {
        assert_eq!(
            render_waterfall_bar(100, 1000, 100, 500, 0, false),
            (0, 0, String::new())
        );
        assert_eq!(
            render_waterfall_bar(100, 1000, 200, 500, 1, false),
            (0, 1, "█".to_string())
        );
        assert_eq!(
            render_waterfall_bar(100, 1000, 200, 500, 1, true),
            (0, 1, "▒".to_string())
        );
    }

    #[test]
    fn render_waterfall_bar_renders_full_mid_and_clamped_spans() {
        let full = render_waterfall_bar(1_000, 2_000, 1_000, 3_000, 10, false);
        assert_eq!(full, (0, 10, "██████████".to_string()));
        assert_eq!(full.2.chars().count(), 10);

        let mid = render_waterfall_bar(1_000, 1_000, 1_200, 1_500, 10, false);
        assert_eq!(mid, (2, 3, "  ███     ".to_string()));
        assert_eq!(mid.2.chars().count(), 10);

        let active_mid = render_waterfall_bar(1_000, 1_000, 1_200, 1_500, 10, true);
        assert_eq!(active_mid, (2, 3, "  ▒▒▒     ".to_string()));

        let sub_ms = render_waterfall_bar(1_000, 10_000, 1_000, 1_000, 20, false);
        assert_eq!(sub_ms, (0, 1, "█                   ".to_string()));

        let tail_clamped = render_waterfall_bar(1_000, 10_000, 12_000, 11_000, 10, false);
        assert_eq!(tail_clamped, (9, 1, "         █".to_string()));
    }

    #[test]
    fn truncate_detail_lines_handles_truncation_and_zero_omitted() {
        assert_eq!(
            truncate_detail_lines("line 1\nline 2", 5),
            (vec!["line 1".to_string(), "line 2".to_string()], 0)
        );
        assert_eq!(
            truncate_detail_lines("line 1\n\nline 3\nline 4\n", 3),
            (
                vec!["line 1".to_string(), String::new(), "line 3".to_string()],
                1
            )
        );
        assert_eq!(
            truncate_detail_lines("a\nb\n\n", 5),
            (vec!["a".to_string(), "b".to_string()], 0)
        );
        assert_eq!(
            truncate_detail_lines("a\nb\nc", 0),
            (Vec::<String>::new(), 3)
        );
        assert_eq!(truncate_detail_lines("", 4), (Vec::<String>::new(), 0));
    }
}
