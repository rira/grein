use super::*;
use crate::markdown::{wrap_tagged_lines_with_meta, LineMeta};
use crate::selection::extract_lines_selection;
use crate::transcript::ThreadTranscript;

fn plain(lines: &[Line<'_>]) -> Vec<String> {
    lines
        .iter()
        .map(|l| l.spans.iter().map(|s| s.content.as_ref()).collect())
        .collect()
}

#[test]
fn test_assistant_markdown_first_line_bullet_preserves_meta_and_adaptive_spacing() {
    let mut tr = ThreadTranscript::new();
    tr.append_assistant_chunk("- alpha beta gamma delta\n- second item");
    let palette = ThemePalette::default();
    let raw_lines = tr.render_tagged_lines_with_options(18, &palette, true);
    let (wrapped, meta) = wrap_tagged_lines_with_meta(raw_lines, 18);

    assert_eq!(
        plain(&wrapped),
        vec!["✦ • alpha beta", "    gamma delta", "• second item"]
    );
    assert_eq!(
        meta,
        vec![
            LineMeta {
                soft_wrapped: false,
                joined_by_space: false,
                hanging_indent_cols: 0,
                table_row: None,
                inline_code_ranges: vec![],
                link_ranges: vec![],
            },
            LineMeta {
                soft_wrapped: true,
                joined_by_space: true,
                hanging_indent_cols: 4,
                table_row: None,
                inline_code_ranges: vec![],
                link_ranges: vec![],
            },
            LineMeta {
                soft_wrapped: false,
                joined_by_space: false,
                hanging_indent_cols: 0,
                table_row: None,
                inline_code_ranges: vec![],
                link_ranges: vec![],
            },
        ]
    );
    assert_eq!(
        extract_lines_selection(&wrapped, &meta, (0, 0), (1, 18)),
        "✦ • alpha beta gamma delta"
    );

    let mut tr3 = ThreadTranscript::new();
    tr3.append_assistant_chunk("- alpha beta gamma delta epsilon zeta\n- second item");
    let raw3 = tr3.render_tagged_lines_with_options(18, &palette, true);
    let (wrapped3, meta3) = wrap_tagged_lines_with_meta(raw3, 18);
    assert_eq!(
        plain(&wrapped3),
        vec![
            "✦ • alpha beta",
            "    gamma delta",
            "    epsilon zeta",
            "",
            "• second item",
        ]
    );
    assert_eq!(meta3[3], LineMeta::default());
}
