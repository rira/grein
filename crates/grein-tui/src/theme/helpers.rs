use super::{ColorCategory, ThemeTone, ORDERED_COLOR_CATEGORIES, ORDERED_COLOR_FIELDS};

const SWATCH_SURFACE_DARK: &[&str] = &[
    "default", "#16161e", "#1a1b26", "#1e1e2e", "#242933", "#282c34", "#2d353b", "#0d1117",
    "#283457", "#313244", "black", "blue",
];
const SWATCH_SURFACE_LIGHT: &[&str] = &[
    "default", "#faf4ed", "#eff1f5", "#fbf1c7", "#e6e9ef", "#dce0e8", "#ebdbb2", "#f2e9e1",
    "#d8dce6", "#e4d7b8", "white", "gray",
];
const SWATCH_SURFACE_TERM: &[&str] = &[
    "default",
    "black",
    "blue",
    "dark_gray",
    "cyan",
    "magenta",
    "gray",
    "white",
];

const SWATCH_TEXT_DARK: &[&str] = &[
    "default", "#c0caf5", "#cdd6f4", "#eceff4", "#ebdbb2", "#e0def4", "#f8f8f2", "#e6edf3",
    "white", "gray",
];
const SWATCH_TEXT_LIGHT: &[&str] = &[
    "default",
    "#282828",
    "#3c3836",
    "#4c4f69",
    "#575279",
    "#1f2328",
    "#2c2f42",
    "black",
    "dark_gray",
];
const SWATCH_TEXT_TERM: &[&str] = &[
    "default",
    "white",
    "black",
    "cyan",
    "magenta",
    "green",
    "gray",
    "dark_gray",
];

const SWATCH_SUBTLE_DARK: &[&str] = &[
    "default",
    "#7f89b8",
    "#8b929e",
    "#908caa",
    "#a89984",
    "#6c7086",
    "#5c6370",
    "#616e88",
    "gray",
    "dark_gray",
];
const SWATCH_SUBTLE_LIGHT: &[&str] = &[
    "default",
    "#5c5f77",
    "#665c54",
    "#6e6a86",
    "#7c6f64",
    "#797593",
    "#4c4f69",
    "dark_gray",
    "black",
];
const SWATCH_SUBTLE_TERM: &[&str] = &["default", "dark_gray", "gray", "cyan", "blue", "magenta"];

const SWATCH_STATUS_DARK: &[&str] = &[
    "default", "#9ece6a", "#a6e3a1", "#50fa7b", "#e0af68", "#f9e2af", "#fab387", "#f7768e",
    "#f38ba8", "#ff6e6e", "green", "yellow", "red",
];
const SWATCH_STATUS_LIGHT: &[&str] = &[
    "default", "#1e6e24", "#2e7d6b", "#407814", "#9a5504", "#9c4e00", "#b42336", "#9d0006",
    "#a82848", "green", "yellow", "red",
];
const SWATCH_STATUS_TERM: &[&str] = &[
    "default",
    "green",
    "yellow",
    "red",
    "light_green",
    "light_yellow",
    "light_red",
];

const SWATCH_ACCENT_DARK: &[&str] = &[
    "default", "#7dcfff", "#7aa2f7", "#89b4fa", "#89dceb", "#cba6f7", "#bb9af7", "#9ece6a",
    "#a6e3a1", "#88c0d0", "#66d9ef", "#9ccfd8", "#c4a7e7", "cyan", "blue", "magenta",
];
const SWATCH_ACCENT_LIGHT: &[&str] = &[
    "default", "#0f52ba", "#1b4fba", "#076678", "#6c2bd9", "#7239b3", "#286983", "#1e6e24",
    "#79740e", "#8f3f71", "blue", "cyan", "magenta", "green",
];
const SWATCH_ACCENT_TERM: &[&str] = &[
    "default",
    "cyan",
    "magenta",
    "green",
    "blue",
    "yellow",
    "light_cyan",
    "light_magenta",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TokenSwatchRole {
    Surface,
    Text,
    Subtle,
    Status,
    Accent,
}

fn token_swatch_role(key: &str) -> TokenSwatchRole {
    match key.trim().to_ascii_lowercase().as_str() {
        "bg" | "panel_bg" | "status_bar_bg" | "selection_bg" | "inline_code_bg" => {
            TokenSwatchRole::Surface
        }
        "text" | "selection_fg" | "inline_code" | "pill_write_fg" | "pill_manage_fg" => {
            TokenSwatchRole::Text
        }
        "muted" | "code_comment" | "ghost_text" | "border_unfocused" | "table_border" => {
            TokenSwatchRole::Subtle
        }
        "success" | "warning" | "error" | "dirty" | "diff_add" | "diff_del" => {
            TokenSwatchRole::Status
        }
        _ => TokenSwatchRole::Accent,
    }
}

pub fn color_swatches_for(key: &str, tone: ThemeTone) -> &'static [&'static str] {
    match (token_swatch_role(key), tone) {
        (TokenSwatchRole::Surface, ThemeTone::Dark) => SWATCH_SURFACE_DARK,
        (TokenSwatchRole::Surface, ThemeTone::Light) => SWATCH_SURFACE_LIGHT,
        (TokenSwatchRole::Surface, ThemeTone::Terminal) => SWATCH_SURFACE_TERM,
        (TokenSwatchRole::Text, ThemeTone::Dark) => SWATCH_TEXT_DARK,
        (TokenSwatchRole::Text, ThemeTone::Light) => SWATCH_TEXT_LIGHT,
        (TokenSwatchRole::Text, ThemeTone::Terminal) => SWATCH_TEXT_TERM,
        (TokenSwatchRole::Subtle, ThemeTone::Dark) => SWATCH_SUBTLE_DARK,
        (TokenSwatchRole::Subtle, ThemeTone::Light) => SWATCH_SUBTLE_LIGHT,
        (TokenSwatchRole::Subtle, ThemeTone::Terminal) => SWATCH_SUBTLE_TERM,
        (TokenSwatchRole::Status, ThemeTone::Dark) => SWATCH_STATUS_DARK,
        (TokenSwatchRole::Status, ThemeTone::Light) => SWATCH_STATUS_LIGHT,
        (TokenSwatchRole::Status, ThemeTone::Terminal) => SWATCH_STATUS_TERM,
        (TokenSwatchRole::Accent, ThemeTone::Dark) => SWATCH_ACCENT_DARK,
        (TokenSwatchRole::Accent, ThemeTone::Light) => SWATCH_ACCENT_LIGHT,
        (TokenSwatchRole::Accent, ThemeTone::Terminal) => SWATCH_ACCENT_TERM,
    }
}

pub fn color_swatches() -> &'static [&'static str] {
    SWATCH_ACCENT_DARK
}

pub fn ordered_color_fields() -> &'static [(&'static str, &'static str)] {
    ORDERED_COLOR_FIELDS
}

pub fn color_category_for_index(idx: usize) -> Option<ColorCategory> {
    ORDERED_COLOR_CATEGORIES.get(idx).copied()
}

pub fn color_total_visual_rows() -> usize {
    let mut rows = 0usize;
    let mut prev_cat: Option<ColorCategory> = None;
    for &cat in ORDERED_COLOR_CATEGORIES {
        if prev_cat != Some(cat) {
            rows += 1;
            prev_cat = Some(cat);
        }
        rows += 1;
    }
    rows
}

pub fn color_row_token_index(visual_row: usize) -> Option<usize> {
    let mut row = 0usize;
    let mut prev_cat: Option<ColorCategory> = None;
    for (token_idx, &cat) in ORDERED_COLOR_CATEGORIES.iter().enumerate() {
        if prev_cat != Some(cat) {
            if row == visual_row {
                return None;
            }
            row += 1;
            prev_cat = Some(cat);
        }
        if row == visual_row {
            return Some(token_idx);
        }
        row += 1;
    }
    None
}

pub fn color_token_visual_row(token_idx: usize) -> usize {
    let mut row = 0usize;
    let mut prev_cat: Option<ColorCategory> = None;
    for (idx, &cat) in ORDERED_COLOR_CATEGORIES.iter().enumerate() {
        if prev_cat != Some(cat) {
            row += 1;
            prev_cat = Some(cat);
        }
        if idx == token_idx {
            return row;
        }
        row += 1;
    }
    row
}
