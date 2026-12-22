use ratatui::layout::Rect;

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
    let raw = ((u32::from(offset) * 1000) / u32::from(total_cells)).min(1000) as u16;
    clamp_split_ratio(raw, total_cells, min_cells)
}

fn split_first(total: u16, ratio_permille: u16, min_cells: u16) -> u16 {
    if total == 0 {
        return 0;
    }
    if total == 1 {
        return 1;
    }
    let ratio = clamp_split_ratio(ratio_permille, total, min_cells);
    let raw = ((u32::from(total) * u32::from(ratio) + 500) / 1000) as u16;
    if total >= min_cells.saturating_mul(2) {
        raw.clamp(min_cells, total - min_cells)
    } else {
        raw.clamp(1, total - 1)
    }
}

fn split_axis(
    total: u16,
    origin: u16,
    ratio_permille: u16,
    min_cells: u16,
) -> ((u16, u16), (u16, u16)) {
    let first = split_first(total, ratio_permille, min_cells);
    let second = total.saturating_sub(first);
    ((origin, first), (origin.saturating_add(first), second))
}

fn split_horizontal(area: Rect, ratio_permille: u16) -> (Rect, Rect) {
    let ((x1, w1), (x2, w2)) =
        split_axis(area.width, area.x, ratio_permille, MIN_SPLIT_PANE_WIDTH);
    (
        Rect::new(x1, area.y, w1, area.height),
        Rect::new(x2, area.y, w2, area.height),
    )
}

fn split_vertical(area: Rect, ratio_permille: u16) -> (Rect, Rect) {
    let ((y1, h1), (y2, h2)) =
        split_axis(area.height, area.y, ratio_permille, MIN_SPLIT_PANE_HEIGHT);
    (
        Rect::new(area.x, y1, area.width, h1),
        Rect::new(area.x, y2, area.width, h2),
    )
}

pub fn snap_row_ratio_to_neighbor(target: u16, neighbor: u16, total_height: u16) -> u16 {
    if total_height == 0 {
        return target;
    }
    let target_rows = split_first(total_height, target, MIN_SPLIT_PANE_HEIGHT);
    let neighbor_rows = split_first(total_height, neighbor, MIN_SPLIT_PANE_HEIGHT);
    if target_rows.abs_diff(neighbor_rows) <= MAGNETIC_SNAP_ROWS {
        neighbor
    } else {
        target
    }
}

pub fn split_rects_for_layout_with_ratios(
    layout: SplitLayout,
    area: Rect,
    ratios: SplitRatios,
) -> Vec<Rect> {
    match layout {
        SplitLayout::Single => vec![area],
        SplitLayout::TwoEqual => {
            let (left, right) = split_horizontal(area, ratios.col_x);
            vec![left, right]
        }
        SplitLayout::ThreeLeftOneRightTwo => {
            let (left, right) = split_horizontal(area, ratios.col_x);
            let (right_top, right_bot) = split_vertical(right, ratios.right_y);
            vec![left, right_top, right_bot]
        }
        SplitLayout::ThreeLeftTwoRightOne => {
            let (left, right) = split_horizontal(area, ratios.col_x);
            let (left_top, left_bot) = split_vertical(left, ratios.left_y);
            vec![left_top, left_bot, right]
        }
        SplitLayout::FourGrid => {
            let (left, right) = split_horizontal(area, ratios.col_x);
            let (tl, bl) = split_vertical(left, ratios.left_y);
            let (tr, br) = split_vertical(right, ratios.right_y);
            vec![tl, tr, bl, br]
        }
    }
}

fn seam_span(boundary: u16, start: u16, len: u16) -> Option<(u16, u16)> {
    if len == 0 {
        return None;
    }
    let end = start.saturating_add(len);
    let lo = boundary.saturating_sub(1).max(start);
    let hi = boundary.saturating_add(1).min(end);
    (hi > lo).then_some((lo, hi - lo))
}

fn vertical_seam_rect(left: Rect, right: Rect) -> Option<Rect> {
    if left.width == 0 || right.width == 0 || left.height == 0 {
        return None;
    }
    let (x, w) = seam_span(right.x, left.x, left.width.saturating_add(right.width))?;
    Some(Rect::new(x, left.y, w, left.height))
}

fn horizontal_seam_rect(top: Rect, bot: Rect) -> Option<Rect> {
    if top.height == 0 || bot.height == 0 || top.width == 0 {
        return None;
    }
    let (y, h) = seam_span(bot.y, top.y, top.height.saturating_add(bot.height))?;
    Some(Rect::new(top.x, y, top.width, h))
}

pub fn split_dividers_for_layout(
    layout: SplitLayout,
    area: Rect,
    ratios: SplitRatios,
) -> Vec<SplitDividerHit> {
    let rects = split_rects_for_layout_with_ratios(layout, area, ratios);
    let mut out = Vec::new();
    match layout {
        SplitLayout::Single => {}
        SplitLayout::TwoEqual => {
            if let [left, right] = rects.as_slice() {
                if let Some(rect) = vertical_seam_rect(*left, *right) {
                    out.push(SplitDividerHit {
                        kind: SplitDividerKind::Vertical,
                        rect,
                    });
                }
            }
        }
        SplitLayout::ThreeLeftOneRightTwo => {
            if let [left, right_top, right_bot] = rects.as_slice() {
                let right_col = Rect::new(
                    right_top.x,
                    area.y,
                    right_top.width,
                    right_top.height.saturating_add(right_bot.height),
                );
                if let Some(rect) = vertical_seam_rect(*left, right_col) {
                    out.push(SplitDividerHit {
                        kind: SplitDividerKind::Vertical,
                        rect,
                    });
                }
                if let Some(rect) = horizontal_seam_rect(*right_top, *right_bot) {
                    out.push(SplitDividerHit {
                        kind: SplitDividerKind::HorizontalRight,
                        rect,
                    });
                }
            }
        }
        SplitLayout::ThreeLeftTwoRightOne => {
            if let [left_top, left_bot, right] = rects.as_slice() {
                let left_col = Rect::new(
                    left_top.x,
                    area.y,
                    left_top.width,
                    left_top.height.saturating_add(left_bot.height),
                );
                if let Some(rect) = vertical_seam_rect(left_col, *right) {
                    out.push(SplitDividerHit {
                        kind: SplitDividerKind::Vertical,
                        rect,
                    });
                }
                if let Some(rect) = horizontal_seam_rect(*left_top, *left_bot) {
                    out.push(SplitDividerHit {
                        kind: SplitDividerKind::HorizontalLeft,
                        rect,
                    });
                }
            }
        }
        SplitLayout::FourGrid => {
            if let [tl, tr, bl, br] = rects.as_slice() {
                let left_col = Rect::new(
                    tl.x,
                    area.y,
                    tl.width,
                    tl.height.saturating_add(bl.height),
                );
                let right_col = Rect::new(
                    tr.x,
                    area.y,
                    tr.width,
                    tr.height.saturating_add(br.height),
                );
                let vert = vertical_seam_rect(left_col, right_col);
                let horiz_left = horizontal_seam_rect(*tl, *bl);
                let horiz_right = horizontal_seam_rect(*tr, *br);
                if tl.height == tr.height {
                    if let (Some(v), Some(hl)) = (vert, horiz_left) {
                        out.push(SplitDividerHit {
                            kind: SplitDividerKind::CrossSection,
                            rect: Rect::new(v.x, hl.y, v.width, hl.height),
                        });
                    }
                }
                if let Some(rect) = vert {
                    out.push(SplitDividerHit {
                        kind: SplitDividerKind::Vertical,
                        rect,
                    });
                }
                if let Some(rect) = horiz_left {
                    out.push(SplitDividerHit {
                        kind: SplitDividerKind::HorizontalLeft,
                        rect,
                    });
                }
                if let Some(rect) = horiz_right {
                    out.push(SplitDividerHit {
                        kind: SplitDividerKind::HorizontalRight,
                        rect,
                    });
                }
            }
        }
    }
    out
}
