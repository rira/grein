use std::sync::Arc;

use ratatui::layout::Rect;

use crate::markdown::LineMeta;
use crate::terminal::{sanitize_osc8_url, ScreenLinkOverlay, ScreenLinkRun};

#[allow(dead_code)]
struct PlaceholderLinkRange {
    col_start: usize,
    col_end: usize,
    url: Arc<str>,
}

fn line_link_ranges(_line_meta: &LineMeta) -> &[PlaceholderLinkRange] {
    // Integration hook: replace with `&line_meta.link_ranges` once `LineMeta.link_ranges` lands.
    &[]
}

pub(crate) fn project_link_run(
    area: Rect,
    screen_row: u16,
    col_start: usize,
    col_end: usize,
    url: &str,
) -> Option<ScreenLinkRun> {
    if area.width == 0 || col_start > col_end {
        return None;
    }
    let max_col = area.width.saturating_sub(1) as usize;
    if col_start > max_col {
        return None;
    }
    let clean = sanitize_osc8_url(url)?;
    let abs_start = area.x.saturating_add(col_start as u16);
    let abs_end = area.x.saturating_add(col_end.min(max_col) as u16);
    Some(ScreenLinkRun::new(
        screen_row,
        abs_start,
        abs_end,
        Arc::<str>::from(clean),
    ))
}

pub fn collect_screen_link_runs_from_meta(
    area: Rect,
    scroll_y: usize,
    meta: &[LineMeta],
) -> Vec<ScreenLinkRun> {
    if area.width == 0 || area.height == 0 || scroll_y >= meta.len() {
        return Vec::new();
    }
    let mut out = Vec::new();
    for row_offset in 0..area.height {
        let line_idx = scroll_y + row_offset as usize;
        let Some(line_meta) = meta.get(line_idx) else {
            break;
        };
        let screen_row = area.y.saturating_add(row_offset);
        for r in line_link_ranges(line_meta) {
            if let Some(run) = project_link_run(area, screen_row, r.col_start, r.col_end, &r.url) {
                out.push(run);
            }
        }
    }
    out
}

pub(crate) fn clip_runs_against_rect(runs: &mut Vec<ScreenLinkRun>, occluded: Rect) {
    if runs.is_empty() || occluded.width == 0 || occluded.height == 0 {
        return;
    }
    let occ_top = occluded.y;
    let occ_bottom = occluded.y.saturating_add(occluded.height);
    let occ_start = occluded.x;
    let occ_end = occluded.x.saturating_add(occluded.width).saturating_sub(1);

    let prev = std::mem::take(runs);
    runs.reserve(prev.len());
    for run in prev {
        if run.row < occ_top || run.row >= occ_bottom || run.col_end < occ_start || run.col_start > occ_end {
            runs.push(run);
            continue;
        }
        if run.col_start < occ_start {
            runs.push(ScreenLinkRun::new(
                run.row,
                run.col_start,
                occ_start.saturating_sub(1),
                Arc::clone(&run.url),
            ));
        }
        if run.col_end > occ_end {
            runs.push(ScreenLinkRun::new(
                run.row,
                occ_end.saturating_add(1),
                run.col_end,
                run.url,
            ));
        }
    }
}

pub(crate) fn sync_screen_link_overlay(
    overlay: Option<&ScreenLinkOverlay>,
    runs: Vec<ScreenLinkRun>,
) {
    if let Some(overlay) = overlay {
        overlay.sync(runs);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn project_link_run_clamps_to_area_and_sanitizes() {
        let area = Rect::new(10, 4, 20, 5);
        let run = project_link_run(area, 4, 2, 25, "https://grein.dev").expect("valid run");
        assert_eq!(run.row, 4);
        assert_eq!(run.col_start, 12);
        assert_eq!(run.col_end, 29);
        assert_eq!(run.url.as_ref(), "https://grein.dev");

        assert!(project_link_run(area, 4, 20, 25, "https://grein.dev").is_none());
        assert!(project_link_run(area, 4, 5, 3, "https://grein.dev").is_none());
        assert!(project_link_run(area, 4, 1, 5, "javascript:alert(1)").is_none());
        assert!(project_link_run(Rect::new(0, 0, 0, 5), 0, 0, 1, "https://grein.dev").is_none());
    }

    #[test]
    fn clip_runs_against_rect_trims_and_splits_occluded_segments() {
        let mut runs = vec![
            ScreenLinkRun::new(1, 2, 8, "https://above.example"),
            ScreenLinkRun::new(3, 2, 15, "https://wide.example"),
            ScreenLinkRun::new(4, 6, 10, "https://covered.example"),
            ScreenLinkRun::new(5, 1, 4, "https://left.example"),
        ];
        clip_runs_against_rect(&mut runs, Rect::new(5, 3, 6, 3));
        assert_eq!(
            runs,
            vec![
                ScreenLinkRun::new(1, 2, 8, "https://above.example"),
                ScreenLinkRun::new(3, 2, 4, "https://wide.example"),
                ScreenLinkRun::new(3, 11, 15, "https://wide.example"),
                ScreenLinkRun::new(5, 1, 4, "https://left.example"),
            ]
        );
    }

    #[test]
    fn collect_screen_link_runs_from_meta_handles_empty_and_out_of_bounds_scroll() {
        let meta = vec![LineMeta::default(), LineMeta::default()];
        let area = Rect::new(1, 1, 40, 10);
        assert!(collect_screen_link_runs_from_meta(area, 0, &meta).is_empty());
        assert!(collect_screen_link_runs_from_meta(area, 10, &meta).is_empty());
        assert!(collect_screen_link_runs_from_meta(Rect::new(0, 0, 10, 0), 0, &meta).is_empty());
    }
}
