use std::sync::Arc;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InlineCodeRange {
    pub id: u32,
    pub col_start: usize,
    pub col_end: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkRange {
    pub id: u32,
    pub col_start: usize,
    pub col_end: usize,
    pub url: Arc<str>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct InlineRanges {
    pub code: Vec<InlineCodeRange>,
    pub links: Vec<LinkRange>,
}

pub(crate) fn shift_inline_code_ranges(ranges: &mut [InlineCodeRange], delta: usize) {
    if delta == 0 {
        return;
    }
    for r in ranges {
        r.col_start += delta;
        r.col_end += delta;
    }
}

pub(crate) fn shift_link_ranges(ranges: &mut [LinkRange], delta: usize) {
    if delta == 0 {
        return;
    }
    for r in ranges {
        r.col_start += delta;
        r.col_end += delta;
    }
}

pub(crate) fn push_or_extend_inline_code_range(
    ranges: &mut Vec<InlineCodeRange>,
    id: u32,
    col_start: usize,
    col_end: usize,
) {
    if col_start > col_end {
        return;
    }
    if let Some(last) = ranges.last_mut() {
        if last.id == id && col_start <= last.col_end.saturating_add(1) {
            last.col_end = last.col_end.max(col_end);
            return;
        }
    }
    ranges.push(InlineCodeRange {
        id,
        col_start,
        col_end,
    });
}

pub(crate) fn push_or_extend_link_range(
    ranges: &mut Vec<LinkRange>,
    id: u32,
    url: &Arc<str>,
    col_start: usize,
    col_end: usize,
) {
    if col_start > col_end {
        return;
    }
    if let Some(last) = ranges.last_mut() {
        if last.id == id && last.url == *url && col_start <= last.col_end.saturating_add(1) {
            last.col_end = last.col_end.max(col_end);
            return;
        }
    }
    ranges.push(LinkRange {
        id,
        col_start,
        col_end,
        url: Arc::clone(url),
    });
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TableCellMeta {
    pub col_start: usize,
    pub col_end: usize,
    pub content_cols: Option<(usize, usize)>,
    pub joined_by_space: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TableRowMeta {
    pub is_continuation: bool,
    pub cells: Vec<TableCellMeta>,
}
