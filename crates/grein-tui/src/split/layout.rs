use ratatui::layout::{Constraint, Direction, Layout, Rect};

use super::{
    SplitDividerHit, SplitDividerKind, SplitLayout, SplitRatios, MAGNETIC_SNAP_ROWS,
    MIN_SPLIT_PANE_HEIGHT, MIN_SPLIT_PANE_WIDTH,
};

pub fn clamp_split_ratio(ratio_permille: u16, total_cells: u16, min_cells: u16) -> u16 {
    let clamped = ratio_permille.clamp(100, 900);
    if total_cells == 0 || total_cells < min_cells.saturating_mul(2) {
        return clamped;
    }
    let min_permille = ((u32::from(min_cells) * 1000).div_ceil(u32::from(total_cells))) as u16;
    let max_permille = 1000u16.saturating_sub(min_permille);
    clamped.clamp(min_permille.min(max_permille), max_permille.max(min_permille))
}

pub fn ratio_from_offset(offset: u16, total_cells: u16, min_cells: u16) -> u16 {
    if total_cells == 0 {
        return 500;
    }
    let raw = ((u32::from(offset) * 1000) / u32::from(total_cells)) as u16;
    clamp_split_ratio(raw, total_cells, min_cells)
}

pub fn snap_row_ratio_to_neighbor(target: u16, neighbor: u16, total_height: u16) -> u16 {
    if total_height == 0 {
        return target;
    }
    let snap_permille =
        ((u32::from(MAGNETIC_SNAP_ROWS) * 1000) / u32::from(total_height)) as u16;
    if target.abs_diff(neighbor) <= snap_permille.max(1) {
        neighbor
    } else {
        target
    }
}

pub fn split_rects_for_layout_with_ratios(
    layout: SplitLayout,
    area: Rect,
    _ratios: SplitRatios,
) -> Vec<Rect> {
    split_rects_for_layout(layout, area)
}

pub fn split_dividers_for_layout(
    layout: SplitLayout,
    area: Rect,
    ratios: SplitRatios,
) -> Vec<SplitDividerHit> {
    let rects = split_rects_for_layout_with_ratios(layout, area, ratios);
    match layout {
        SplitLayout::Single => Vec::new(),
        SplitLayout::TwoEqual if rects.len() == 2 && rects[0].width > 0 && rects[1].width > 0 => {
            vec![SplitDividerHit {
                kind: SplitDividerKind::Vertical,
                rect: Rect::new(rects[1].x.saturating_sub(1), area.y, 2, area.height),
            }]
        }
        _ => Vec::new(),
    }
}

pub(super) fn split_rects_for_layout(layout: SplitLayout, area: Rect) -> Vec<Rect> {
    match layout {
        SplitLayout::Single => vec![area],
        SplitLayout::TwoEqual => {
            let cols = Layout::default()
                .direction(Direction::Horizontal)
                .constraints([Constraint::Percentage(50), Constraint::Percentage(50)])
                .split(area);
            vec![cols[0], cols[1]]
        }
        SplitLayout::ThreeLeftOneRightTwo => {
            let cols = Layout::default()
                .direction(Direction::Horizontal)
                .constraints([Constraint::Percentage(50), Constraint::Percentage(50)])
                .split(area);
            let right = Layout::default()
                .direction(Direction::Vertical)
                .constraints([Constraint::Percentage(50), Constraint::Percentage(50)])
                .split(cols[1]);
            vec![cols[0], right[0], right[1]]
        }
        SplitLayout::ThreeLeftTwoRightOne => {
            let cols = Layout::default()
                .direction(Direction::Horizontal)
                .constraints([Constraint::Percentage(50), Constraint::Percentage(50)])
                .split(area);
            let left = Layout::default()
                .direction(Direction::Vertical)
                .constraints([Constraint::Percentage(50), Constraint::Percentage(50)])
                .split(cols[0]);
            vec![left[0], left[1], cols[1]]
        }
        SplitLayout::FourGrid => {
            let rows = Layout::default()
                .direction(Direction::Vertical)
                .constraints([Constraint::Percentage(50), Constraint::Percentage(50)])
                .split(area);
            let top = Layout::default()
                .direction(Direction::Horizontal)
                .constraints([Constraint::Percentage(50), Constraint::Percentage(50)])
                .split(rows[0]);
            let bot = Layout::default()
                .direction(Direction::Horizontal)
                .constraints([Constraint::Percentage(50), Constraint::Percentage(50)])
                .split(rows[1]);
            vec![top[0], top[1], bot[0], bot[1]]
        }
    }
}
