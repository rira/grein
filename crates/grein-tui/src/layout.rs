use ratatui::layout::{Constraint, Direction, Layout, Rect};

pub use crate::app::FocusedPane as PaneFocus;

pub struct LayoutManager;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AppLayout {
    pub tree_area: Rect,
    pub transcript_area: Rect,
    pub composer_area: Rect,
}

pub type WorkspaceLayout = AppLayout;

/// Layout partitioning the workspace panes plus optional docked plan strip, bottom subagent strip, and 1-line status bar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChromeLayout {
    pub tree_area: Rect,
    pub transcript_area: Rect,
    pub plan_strip_area: Option<Rect>,
    pub composer_area: Rect,
    pub subagent_strip_area: Option<Rect>,
    pub status_bar_area: Rect,
}

/// Computes total vertical rows (including border frame) for the auto-hiding subagent strip.
pub fn subagent_strip_height(subagent_count: usize) -> u16 {
    if subagent_count == 0 {
        0
    } else if subagent_count <= 5 {
        subagent_count as u16 + 2
    } else {
        8
    }
}

fn split_top_panes(top_area: Rect) -> (Rect, Rect) {
    let horizontal = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Percentage(34), Constraint::Percentage(66)])
        .split(top_area);
    (horizontal[0], horizontal[1])
}

pub fn compute_layout(area: Rect) -> AppLayout {
    let vertical = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Min(3), Constraint::Length(3)])
        .split(area);

    let (tree_area, transcript_area) = split_top_panes(vertical[0]);
    AppLayout {
        tree_area,
        transcript_area,
        composer_area: vertical[1],
    }
}

/// Computes the vertical chrome layout placing the optional subagent strip and status bar below Composer.
pub fn compute_layout_with_chrome(area: Rect, subagent_rows: u16) -> ChromeLayout {
    compute_layout_with_chrome_and_sidebar(area, subagent_rows, false)
}

/// Computes the vertical chrome layout with optional sidebar collapse (`sidebar_hidden` gives Transcript 100% width).
pub fn compute_layout_with_chrome_and_sidebar(
    area: Rect,
    subagent_rows: u16,
    sidebar_hidden: bool,
) -> ChromeLayout {
    compute_layout_with_options(area, subagent_rows, sidebar_hidden, false)
}

/// Computes the chrome layout, optionally hiding the Composer when a Terminal thread is active.
pub fn compute_layout_with_options(
    area: Rect,
    subagent_rows: u16,
    sidebar_hidden: bool,
    composer_hidden: bool,
) -> ChromeLayout {
    compute_layout_with_plan_options(area, subagent_rows, 0, sidebar_hidden, composer_hidden)
}

/// Computes the chrome layout with optional docked plan strip above Composer.
pub fn compute_layout_with_plan_options(
    area: Rect,
    subagent_rows: u16,
    plan_rows: u16,
    sidebar_hidden: bool,
    composer_hidden: bool,
) -> ChromeLayout {
    compute_layout_with_plan_and_composer_options(
        area,
        subagent_rows,
        plan_rows,
        0,
        sidebar_hidden,
        composer_hidden,
    )
}

/// Computes the chrome layout with optional docked plan strip and extra Composer rows.
pub fn compute_layout_with_plan_and_composer_options(
    area: Rect,
    subagent_rows: u16,
    plan_rows: u16,
    composer_extra_rows: u16,
    sidebar_hidden: bool,
    composer_hidden: bool,
) -> ChromeLayout {
    let status_h = u16::from(area.height > 0);
    let (top_area, plan_strip_area, composer_area, subagent_strip_area, status_bar_area) =
        if composer_hidden {
            if subagent_rows == 0 {
                let vertical = Layout::default()
                    .direction(Direction::Vertical)
                    .constraints([Constraint::Min(0), Constraint::Length(status_h)])
                    .split(area);
                (
                    vertical[0],
                    None,
                    Rect::new(area.x, vertical[1].y, area.width, 0),
                    None,
                    vertical[1],
                )
            } else {
                let max_strip = area.height.saturating_sub(4).max(1);
                let strip_h = subagent_rows.min(max_strip);
                let vertical = Layout::default()
                    .direction(Direction::Vertical)
                    .constraints([
                        Constraint::Min(0),
                        Constraint::Length(strip_h),
                        Constraint::Length(status_h),
                    ])
                    .split(area);
                (
                    vertical[0],
                    None,
                    Rect::new(area.x, vertical[1].y, area.width, 0),
                    Some(vertical[1]),
                    vertical[2],
                )
            }
        } else {
            let strip_h = if subagent_rows == 0 {
                0
            } else {
                let max_strip = area.height.saturating_sub(7).max(1);
                subagent_rows.min(max_strip)
            };
            let avail_extra = area.height.saturating_sub(3 + 3 + strip_h + status_h);
            let composer_h = 3 + composer_extra_rows.min(avail_extra);
            let plan_h = if plan_rows == 0 {
                0
            } else {
                let avail_for_plan = area.height.saturating_sub(3 + composer_h + strip_h + status_h);
                plan_rows.min(avail_for_plan)
            };
            match (plan_h > 0, strip_h > 0) {
                (false, false) => {
                    let vertical = Layout::default()
                        .direction(Direction::Vertical)
                        .constraints([
                            Constraint::Min(3),
                            Constraint::Length(composer_h),
                            Constraint::Length(status_h),
                        ])
                        .split(area);
                    (vertical[0], None, vertical[1], None, vertical[2])
                }
                (true, false) => {
                    let vertical = Layout::default()
                        .direction(Direction::Vertical)
                        .constraints([
                            Constraint::Min(3),
                            Constraint::Length(plan_h),
                            Constraint::Length(composer_h),
                            Constraint::Length(status_h),
                        ])
                        .split(area);
                    (
                        vertical[0],
                        Some(vertical[1]),
                        vertical[2],
                        None,
                        vertical[3],
                    )
                }
                (false, true) => {
                    let vertical = Layout::default()
                        .direction(Direction::Vertical)
                        .constraints([
                            Constraint::Min(3),
                            Constraint::Length(composer_h),
                            Constraint::Length(strip_h),
                            Constraint::Length(status_h),
                        ])
                        .split(area);
                    (
                        vertical[0],
                        None,
                        vertical[1],
                        Some(vertical[2]),
                        vertical[3],
                    )
                }
                (true, true) => {
                    let vertical = Layout::default()
                        .direction(Direction::Vertical)
                        .constraints([
                            Constraint::Min(3),
                            Constraint::Length(plan_h),
                            Constraint::Length(composer_h),
                            Constraint::Length(strip_h),
                            Constraint::Length(status_h),
                        ])
                        .split(area);
                    (
                        vertical[0],
                        Some(vertical[1]),
                        vertical[2],
                        Some(vertical[3]),
                        vertical[4],
                    )
                }
            }
        };

    let (tree_area, transcript_area) = if sidebar_hidden {
        (
            Rect::new(top_area.x, top_area.y, 0, top_area.height),
            top_area,
        )
    } else {
        split_top_panes(top_area)
    };

    ChromeLayout {
        tree_area,
        transcript_area,
        plan_strip_area,
        composer_area,
        subagent_strip_area,
        status_bar_area,
    }
}

/// Computes the inner `(rows, cols)` of the Terminal pane for a given outer terminal frame area.
pub fn terminal_inner_size(area: Rect, subagent_rows: u16, sidebar_hidden: bool) -> (u16, u16) {
    let layout = compute_layout_with_options(area, subagent_rows, sidebar_hidden, true);
    let term = layout.transcript_area;
    let inner_cols = if sidebar_hidden {
        term.width
    } else {
        term.width.saturating_sub(2)
    };
    let inner_rows = term.height.saturating_sub(2);
    (inner_rows, inner_cols)
}
