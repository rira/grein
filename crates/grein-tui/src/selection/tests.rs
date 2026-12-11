use super::*;
use crate::markdown::wrap_styled_lines_with_meta;

#[test]
fn test_extract_lines_selection_strips_bullet_hanging_indent_multi_row() {
    let raw = vec![
        Line::raw("• alpha beta gamma delta"),
        Line::raw("1. first second third"),
    ];
    let (wrapped, meta) = wrap_styled_lines_with_meta(raw, 14);

    assert_eq!(
        extract_lines_selection(&wrapped, &meta, (0, 0), (1, 20)),
        "• alpha beta gamma delta"
    );
    assert_eq!(
        extract_lines_selection(&wrapped, &meta, (0, 0), (5, 20)),
        "• alpha beta gamma delta\n\n1. first second third"
    );

    let url_raw = vec![Line::raw("• https://example.com/very/long/path")];
    let (url_wrapped, url_meta) = wrap_styled_lines_with_meta(url_raw, 14);
    assert_eq!(
        extract_lines_selection(&url_wrapped, &url_meta, (0, 0), (3, 20)),
        "• https://example.com/very/long/path"
    );
}

#[test]
fn test_extract_lines_selection_single_continuation_row_with_hanging_indent() {
    let raw = vec![Line::raw("• alpha beta gamma delta")];
    let (wrapped, meta) = wrap_styled_lines_with_meta(raw, 14);

    assert_eq!(
        extract_lines_selection(&wrapped, &meta, (1, 0), (1, 13)),
        "gamma delta"
    );
    assert_eq!(
        extract_lines_selection(&wrapped, &meta, (1, 4), (1, 6)),
        "mma"
    );
    assert_eq!(
        extract_lines_selection(&wrapped, &meta, (1, 0), (1, 1)),
        ""
    );
    assert_eq!(
        extract_lines_selection(&wrapped, &meta, (0, 0), (1, 1)),
        "• alpha beta"
    );
}
