pub mod color_caps;
mod helpers;
mod presets;

pub use color_caps::{detect_terminal_truecolor, rgb_to_xterm256, supports_truecolor_from_env};
pub use helpers::{
    color_category_for_index, color_row_token_index, color_swatches, color_swatches_for,
    color_token_visual_row, color_total_visual_rows, ordered_color_fields,
};

use std::collections::BTreeMap;
use std::str::FromStr;

use ratatui::style::Color;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThemeTone {
    Dark,
    Light,
    Terminal,
}

impl ThemeTone {
    pub fn label(&self) -> &'static str {
        match self {
            Self::Dark => "dark",
            Self::Light => "light",
            Self::Terminal => "term",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum ThemePreset {
    #[default]
    TokyoNight,
    CatppuccinMocha,
    Nord,
    Ansi,
    GruvboxDark,
    RosePine,
    Kanagawa,
    Dracula,
    Everforest,
    OneDark,
    SolarizedDark,
    GitHubDark,
    Monokai,
    CappuccinoDark,
    MochaDark,
    CatppuccinLatte,
    GruvboxLight,
    RosePineDawn,
    Matrix,
}

impl ThemePreset {
    pub fn all() -> &'static [ThemePreset] {
        &[
            ThemePreset::TokyoNight,
            ThemePreset::CatppuccinMocha,
            ThemePreset::Nord,
            ThemePreset::Ansi,
            ThemePreset::GruvboxDark,
            ThemePreset::RosePine,
            ThemePreset::Kanagawa,
            ThemePreset::Dracula,
            ThemePreset::Everforest,
            ThemePreset::OneDark,
            ThemePreset::SolarizedDark,
            ThemePreset::GitHubDark,
            ThemePreset::Monokai,
            ThemePreset::CappuccinoDark,
            ThemePreset::MochaDark,
            ThemePreset::CatppuccinLatte,
            ThemePreset::GruvboxLight,
            ThemePreset::RosePineDawn,
            ThemePreset::Matrix,
        ]
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::TokyoNight => "tokyo-night",
            Self::CatppuccinMocha => "catppuccin-mocha",
            Self::Nord => "nord",
            Self::Ansi => "ansi",
            Self::GruvboxDark => "gruvbox-dark",
            Self::RosePine => "rose-pine",
            Self::Kanagawa => "kanagawa",
            Self::Dracula => "dracula",
            Self::Everforest => "everforest",
            Self::OneDark => "one-dark",
            Self::SolarizedDark => "solarized-dark",
            Self::GitHubDark => "github-dark",
            Self::Monokai => "monokai",
            Self::CappuccinoDark => "cappuccino-dark",
            Self::MochaDark => "mocha-dark",
            Self::CatppuccinLatte => "catppuccin-latte",
            Self::GruvboxLight => "gruvbox-light",
            Self::RosePineDawn => "rose-pine-dawn",
            Self::Matrix => "matrix",
        }
    }

    pub fn display_name(&self) -> &'static str {
        match self {
            Self::TokyoNight => "Tokyo Night",
            Self::CatppuccinMocha => "Catppuccin Mocha",
            Self::Nord => "Nord",
            Self::Ansi => "ANSI",
            Self::GruvboxDark => "Gruvbox Dark",
            Self::RosePine => "Rose Pine",
            Self::Kanagawa => "Kanagawa",
            Self::Dracula => "Dracula",
            Self::Everforest => "Everforest",
            Self::OneDark => "One Dark",
            Self::SolarizedDark => "Solarized Dark",
            Self::GitHubDark => "GitHub Dark",
            Self::Monokai => "Monokai",
            Self::CappuccinoDark => "Cappuccino Dark",
            Self::MochaDark => "Mocha Dark",
            Self::CatppuccinLatte => "Catppuccin Latte",
            Self::GruvboxLight => "Gruvbox Light",
            Self::RosePineDawn => "Rose Pine Dawn",
            Self::Matrix => "Matrix",
        }
    }

    pub fn tone(&self) -> ThemeTone {
        match self {
            Self::Ansi => ThemeTone::Terminal,
            Self::CatppuccinLatte | Self::GruvboxLight | Self::RosePineDawn => ThemeTone::Light,
            Self::TokyoNight
            | Self::CatppuccinMocha
            | Self::Nord
            | Self::GruvboxDark
            | Self::RosePine
            | Self::Kanagawa
            | Self::Dracula
            | Self::Everforest
            | Self::OneDark
            | Self::SolarizedDark
            | Self::GitHubDark
            | Self::Monokai
            | Self::CappuccinoDark
            | Self::MochaDark
            | Self::Matrix => ThemeTone::Dark,
        }
    }

    #[allow(clippy::should_implement_trait)]
    pub fn from_str(s: &str) -> Option<Self> {
        match s.trim().to_lowercase().as_str() {
            "tokyo-night" | "tokyonight" | "tokyo_night" | "tokyo" => Some(Self::TokyoNight),
            "catppuccin-mocha" | "catppuccin_mocha" | "catppuccin" | "mocha" => {
                Some(Self::CatppuccinMocha)
            }
            "nord" => Some(Self::Nord),
            "ansi" | "default" | "terminal" => Some(Self::Ansi),
            "gruvbox-dark" | "gruvbox" | "gruvbox_dark" => Some(Self::GruvboxDark),
            "rose-pine" | "rose_pine" | "rosepine" | "rosé-pine" => Some(Self::RosePine),
            "kanagawa" | "kanagawa-wave" => Some(Self::Kanagawa),
            "dracula" => Some(Self::Dracula),
            "everforest" | "everforest-dark" => Some(Self::Everforest),
            "one-dark" | "onedark" | "one_dark" => Some(Self::OneDark),
            "solarized-dark" | "solarized" | "solarized_dark" => Some(Self::SolarizedDark),
            "github-dark" | "github" | "github_dark" => Some(Self::GitHubDark),
            "monokai" | "monokai-pro" => Some(Self::Monokai),
            "cappuccino-dark" | "cappuccino_dark" | "cappuccino" | "cappucino-dark"
            | "cappucino_dark" | "cappucino" => Some(Self::CappuccinoDark),
            "mocha-dark" | "mocha_dark" | "mocca-dark" | "mocca_dark" | "mocca" => {
                Some(Self::MochaDark)
            }
            "catppuccin-latte" | "latte" | "catppuccin_latte" => Some(Self::CatppuccinLatte),
            "gruvbox-light" | "gruvbox_light" => Some(Self::GruvboxLight),
            "rose-pine-dawn" | "rose_pine_dawn" | "dawn" => Some(Self::RosePineDawn),
            "matrix" | "crt-matrix" | "phosphor" => Some(Self::Matrix),
            _ => None,
        }
    }
}

impl FromStr for ThemePreset {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::from_str(s).ok_or_else(|| format!("Unknown theme preset '{s}'"))
    }
}

type ColorGetter = fn(&ThemePalette) -> Color;
type ColorMutGetter = fn(&mut ThemePalette) -> &mut Color;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ColorCategory {
    SyntaxMarkdown,
    SurfaceText,
    BordersSelection,
    AccentSemantic,
    PillsStatus,
}

impl ColorCategory {
    pub fn label(self) -> &'static str {
        match self {
            Self::SyntaxMarkdown => "Syntax & Markdown",
            Self::SurfaceText => "Surface & Text",
            Self::BordersSelection => "Borders & Selection",
            Self::AccentSemantic => "Accent & Semantic",
            Self::PillsStatus => "Pills & Status",
        }
    }
}

pub(crate) struct ThemeTokenSpec {
    pub key: &'static str,
    pub get: ColorGetter,
    pub get_mut: ColorMutGetter,
}

macro_rules! define_theme_tokens {
    ($(($field:ident, $key:expr, $label:expr, $cat:expr)),+ $(,)?) => {
        #[derive(Debug, Clone, PartialEq, Eq)]
        pub struct ThemePalette {
            $(pub $field: Color,)+
        }

        pub(crate) const THEME_TOKEN_SPECS: &[ThemeTokenSpec] = &[
            $(
                ThemeTokenSpec {
                    key: $key,
                    get: |p| p.$field,
                    get_mut: |p| &mut p.$field,
                },
            )+
        ];

        const ORDERED_COLOR_FIELDS: &[(&str, &str)] = &[
            $(($key, $label),)+
        ];

        const ORDERED_COLOR_CATEGORIES: &[ColorCategory] = &[
            $($cat,)+
        ];
    };
}

define_theme_tokens!(
    (
        user_text,
        "user_text",
        "User text",
        ColorCategory::SyntaxMarkdown
    ),
    (
        inline_code,
        "inline_code",
        "Inline code (`code`)",
        ColorCategory::SyntaxMarkdown
    ),
    (
        code_comment,
        "code_comment",
        "Code comments",
        ColorCategory::SyntaxMarkdown
    ),
    (
        inline_code_bg,
        "inline_code_bg",
        "Inline code (`code`) bg",
        ColorCategory::SyntaxMarkdown
    ),
    (
        heading,
        "heading",
        "Markdown headings",
        ColorCategory::SyntaxMarkdown
    ),
    (
        table_header,
        "table_header",
        "Table header text",
        ColorCategory::SyntaxMarkdown
    ),
    (
        table_border,
        "table_border",
        "Table borders / rules",
        ColorCategory::SyntaxMarkdown
    ),
    (bg, "bg", "Main background", ColorCategory::SurfaceText),
    (
        panel_bg,
        "panel_bg",
        "Panel background",
        ColorCategory::SurfaceText
    ),
    (
        status_bar_bg,
        "status_bar_bg",
        "Status bar background",
        ColorCategory::SurfaceText
    ),
    (
        text,
        "text",
        "Primary body text",
        ColorCategory::SurfaceText
    ),
    (
        muted,
        "muted",
        "Muted / secondary text",
        ColorCategory::SurfaceText
    ),
    (
        ghost_text,
        "ghost_text",
        "Inline ghost completion",
        ColorCategory::SurfaceText
    ),
    (
        border_focused,
        "border_focused",
        "Focused pane border",
        ColorCategory::BordersSelection
    ),
    (
        border_unfocused,
        "border_unfocused",
        "Unfocused pane border",
        ColorCategory::BordersSelection
    ),
    (
        selection_bg,
        "selection_bg",
        "Selection highlight bg",
        ColorCategory::BordersSelection
    ),
    (
        selection_fg,
        "selection_fg",
        "Selection highlight text",
        ColorCategory::BordersSelection
    ),
    (
        selection_bar,
        "selection_bar",
        "Selection indicator bar",
        ColorCategory::BordersSelection
    ),
    (
        accent,
        "accent",
        "Primary accent",
        ColorCategory::AccentSemantic
    ),
    (
        accent_secondary,
        "accent_secondary",
        "Secondary accent",
        ColorCategory::AccentSemantic
    ),
    (
        user_accent,
        "user_accent",
        "User prompt accent",
        ColorCategory::AccentSemantic
    ),
    (
        success,
        "success",
        "Success / ready indicator",
        ColorCategory::AccentSemantic
    ),
    (
        warning,
        "warning",
        "Warning / caution indicator",
        ColorCategory::AccentSemantic
    ),
    (
        error,
        "error",
        "Error / failure indicator",
        ColorCategory::AccentSemantic
    ),
    (
        dirty,
        "dirty",
        "Dirty git status",
        ColorCategory::AccentSemantic
    ),
    (
        diff_add,
        "diff_add",
        "Diff added line",
        ColorCategory::AccentSemantic
    ),
    (
        diff_del,
        "diff_del",
        "Diff deleted line",
        ColorCategory::AccentSemantic
    ),
    (
        diff_hunk,
        "diff_hunk",
        "Diff hunk header",
        ColorCategory::AccentSemantic
    ),
    (
        pill_write_bg,
        "pill_write_bg",
        "WRITE badge background",
        ColorCategory::PillsStatus
    ),
    (
        pill_write_fg,
        "pill_write_fg",
        "WRITE badge text",
        ColorCategory::PillsStatus
    ),
    (
        pill_manage_bg,
        "pill_manage_bg",
        "MANAGE badge background",
        ColorCategory::PillsStatus
    ),
    (
        pill_manage_fg,
        "pill_manage_fg",
        "MANAGE badge text",
        ColorCategory::PillsStatus
    ),
);

impl Default for ThemePalette {
    fn default() -> Self {
        Self::from_preset(ThemePreset::TokyoNight)
    }
}

impl ThemePalette {
    pub fn from_preset(preset: ThemePreset) -> Self {
        presets::palette_for_preset(preset)
    }

    pub fn has_rgb_colors(&self) -> bool {
        THEME_TOKEN_SPECS
            .iter()
            .any(|spec| matches!((spec.get)(self), Color::Rgb(..)))
    }

    pub fn adapt_for_color_support(&self, truecolor: bool) -> Self {
        let mut adapted = self.clone();
        if truecolor {
            return adapted;
        }
        for spec in THEME_TOKEN_SPECS {
            let slot = (spec.get_mut)(&mut adapted);
            if let Color::Rgb(r, g, b) = *slot {
                *slot = Color::Indexed(color_caps::rgb_to_xterm256(r, g, b));
            }
        }

        fn nudge_if_collides(orig: Color, slot: &mut Color, avoid: &[Color]) {
            let Color::Rgb(r, g, b) = orig else {
                return;
            };
            if !avoid.contains(slot) {
                return;
            }
            let excluded: Vec<u8> = avoid
                .iter()
                .filter_map(|c| match c {
                    Color::Indexed(idx) => Some(*idx),
                    _ => None,
                })
                .collect();
            *slot = Color::Indexed(color_caps::rgb_to_xterm256_excluding(r, g, b, &excluded));
        }

        nudge_if_collides(
            self.status_bar_bg,
            &mut adapted.status_bar_bg,
            &[adapted.panel_bg],
        );
        nudge_if_collides(
            self.selection_bg,
            &mut adapted.selection_bg,
            &[adapted.panel_bg, adapted.status_bar_bg],
        );
        if self.inline_code_bg != Color::Reset {
            nudge_if_collides(
                self.inline_code_bg,
                &mut adapted.inline_code_bg,
                &[
                    adapted.panel_bg,
                    adapted.status_bar_bg,
                    adapted.selection_bg,
                ],
            );
        }
        nudge_if_collides(
            self.text,
            &mut adapted.text,
            &[adapted.panel_bg, adapted.bg],
        );
        nudge_if_collides(
            self.muted,
            &mut adapted.muted,
            &[adapted.text, adapted.panel_bg, adapted.status_bar_bg],
        );
        nudge_if_collides(
            self.ghost_text,
            &mut adapted.ghost_text,
            &[adapted.text, adapted.panel_bg],
        );
        if self.inline_code_bg == Color::Reset {
            nudge_if_collides(
                self.inline_code,
                &mut adapted.inline_code,
                &[adapted.text, adapted.panel_bg, adapted.bg],
            );
        } else {
            nudge_if_collides(
                self.inline_code,
                &mut adapted.inline_code,
                &[
                    adapted.text,
                    adapted.panel_bg,
                    adapted.bg,
                    adapted.inline_code_bg,
                ],
            );
        }
        nudge_if_collides(self.user_text, &mut adapted.user_text, &[adapted.panel_bg]);
        nudge_if_collides(
            self.code_comment,
            &mut adapted.code_comment,
            &[adapted.panel_bg],
        );
        nudge_if_collides(
            self.table_header,
            &mut adapted.table_header,
            &[adapted.panel_bg],
        );
        nudge_if_collides(
            self.table_border,
            &mut adapted.table_border,
            &[adapted.panel_bg, adapted.bg],
        );
        nudge_if_collides(self.heading, &mut adapted.heading, &[adapted.panel_bg]);
        nudge_if_collides(
            self.selection_fg,
            &mut adapted.selection_fg,
            &[adapted.selection_bg],
        );
        nudge_if_collides(
            self.pill_write_fg,
            &mut adapted.pill_write_fg,
            &[adapted.pill_write_bg],
        );
        nudge_if_collides(
            self.pill_manage_fg,
            &mut adapted.pill_manage_fg,
            &[adapted.pill_manage_bg],
        );

        adapted
    }

    pub fn swatch_colors(&self) -> [Color; 5] {
        [
            self.accent,
            self.accent_secondary,
            self.success,
            self.warning,
            self.error,
        ]
    }

    pub fn resolve_preset(
        theme_name: Option<&str>,
        overrides: &BTreeMap<String, String>,
    ) -> ThemePreset {
        theme_name
            .and_then(ThemePreset::from_str)
            .or_else(|| overrides.get("name").and_then(|n| ThemePreset::from_str(n)))
            .unwrap_or(ThemePreset::TokyoNight)
    }

    pub fn from_prefs(theme_name: Option<&str>, overrides: &BTreeMap<String, String>) -> Self {
        let preset = Self::resolve_preset(theme_name, overrides);
        let mut palette = Self::from_preset(preset);
        for (key, value) in overrides {
            if key == "name" {
                continue;
            }
            let Some(color) = Self::parse_color(value) else {
                continue;
            };
            let normalized = key.trim().to_ascii_lowercase();
            if let Some(spec) = THEME_TOKEN_SPECS.iter().find(|spec| spec.key == normalized) {
                *(spec.get_mut)(&mut palette) = color;
            }
        }
        palette
    }

    pub fn to_color_map(&self, preset_name: &str) -> BTreeMap<String, String> {
        let mut map = BTreeMap::new();
        map.insert("name".to_string(), preset_name.to_string());
        for spec in THEME_TOKEN_SPECS {
            map.insert(spec.key.to_string(), Self::format_color((spec.get)(self)));
        }
        map
    }

    pub fn color_for_field(&self, field: &str) -> Option<Color> {
        let normalized = field.trim().to_ascii_lowercase();
        THEME_TOKEN_SPECS
            .iter()
            .find(|spec| spec.key == normalized)
            .map(|spec| (spec.get)(self))
    }

    pub fn hash_tokens<H: std::hash::Hasher>(&self, hasher: &mut H) {
        use std::hash::Hash;
        for spec in THEME_TOKEN_SPECS {
            (spec.get)(self).hash(hasher);
        }
    }

    pub fn parse_color(spec: &str) -> Option<Color> {
        let s = spec.trim();
        if let Some(hex) = s.strip_prefix('#') {
            if hex.len() == 6 && hex.is_ascii() {
                let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
                let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
                let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
                return Some(Color::Rgb(r, g, b));
            }
            if hex.len() == 3 && hex.is_ascii() {
                let r = u8::from_str_radix(&hex[0..1], 16).ok()? * 17;
                let g = u8::from_str_radix(&hex[1..2], 16).ok()? * 17;
                let b = u8::from_str_radix(&hex[2..3], 16).ok()? * 17;
                return Some(Color::Rgb(r, g, b));
            }
            return None;
        }
        let lower = s.to_ascii_lowercase();
        if let Some(inner) = lower
            .strip_prefix("indexed(")
            .and_then(|rest| rest.strip_suffix(')'))
        {
            let idx = inner.trim().parse::<u8>().ok()?;
            return Some(Color::Indexed(idx));
        }
        match lower.as_str() {
            "black" => Some(Color::Black),
            "red" => Some(Color::Red),
            "green" => Some(Color::Green),
            "yellow" => Some(Color::Yellow),
            "blue" => Some(Color::Blue),
            "magenta" => Some(Color::Magenta),
            "cyan" => Some(Color::Cyan),
            "white" => Some(Color::White),
            "gray" | "grey" => Some(Color::Gray),
            "dark_gray" | "darkgray" | "dark_grey" | "darkgrey" => Some(Color::DarkGray),
            "light_red" | "lightred" => Some(Color::LightRed),
            "light_green" | "lightgreen" => Some(Color::LightGreen),
            "light_yellow" | "lightyellow" => Some(Color::LightYellow),
            "light_blue" | "lightblue" => Some(Color::LightBlue),
            "light_magenta" | "lightmagenta" => Some(Color::LightMagenta),
            "light_cyan" | "lightcyan" => Some(Color::LightCyan),
            "reset" | "default" => Some(Color::Reset),
            _ => None,
        }
    }

    pub fn format_color(color: Color) -> String {
        match color {
            Color::Rgb(r, g, b) => format!("#{r:02x}{g:02x}{b:02x}"),
            Color::Black => "black".to_string(),
            Color::Red => "red".to_string(),
            Color::Green => "green".to_string(),
            Color::Yellow => "yellow".to_string(),
            Color::Blue => "blue".to_string(),
            Color::Magenta => "magenta".to_string(),
            Color::Cyan => "cyan".to_string(),
            Color::White => "white".to_string(),
            Color::Gray => "gray".to_string(),
            Color::DarkGray => "dark_gray".to_string(),
            Color::LightRed => "light_red".to_string(),
            Color::LightGreen => "light_green".to_string(),
            Color::LightYellow => "light_yellow".to_string(),
            Color::LightBlue => "light_blue".to_string(),
            Color::LightMagenta => "light_magenta".to_string(),
            Color::LightCyan => "light_cyan".to_string(),
            Color::Reset => "reset".to_string(),
            Color::Indexed(idx) => format!("indexed({idx})"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SettingsModalTab {
    #[default]
    Themes,
    Colors,
    Settings,
}

impl SettingsModalTab {
    pub fn all() -> &'static [Self] {
        &[Self::Themes, Self::Colors, Self::Settings]
    }

    pub fn next(self) -> Self {
        match self {
            Self::Themes => Self::Colors,
            Self::Colors => Self::Settings,
            Self::Settings => Self::Themes,
        }
    }

    pub fn prev(self) -> Self {
        match self {
            Self::Themes => Self::Settings,
            Self::Colors => Self::Themes,
            Self::Settings => Self::Colors,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Themes => "Themes",
            Self::Colors => "Colors",
            Self::Settings => "Settings",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ThemePickerModal {
    pub selected_idx: usize,
    pub original_preset: ThemePreset,
    pub original_overrides: BTreeMap<String, String>,
    pub active_tab: SettingsModalTab,
    pub color_selected: usize,
    pub color_input: Option<String>,
    pub color_error: Option<String>,
    pub settings_selected: usize,
}

impl ThemePickerModal {
    pub fn new(original_preset: ThemePreset, original_overrides: BTreeMap<String, String>) -> Self {
        let selected_idx = ThemePreset::all()
            .iter()
            .position(|&p| p == original_preset)
            .unwrap_or(0);
        Self {
            selected_idx,
            original_preset,
            original_overrides,
            active_tab: SettingsModalTab::Themes,
            color_selected: 0,
            color_input: None,
            color_error: None,
            settings_selected: 0,
        }
    }
}

#[cfg(test)]
#[path = "tests.rs"]
mod tests;
