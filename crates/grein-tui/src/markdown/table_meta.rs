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
