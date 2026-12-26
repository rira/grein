use std::collections::BTreeMap;

use crate::engine_port::{AgentProviderInfo, ProfileSummary};
use crate::keymap::Keymap;
use crate::theme::{ThemePalette, ThemePreset};

use super::stream_reveal::{StreamRevealQueue, StreamStyle};

pub const SIDEBAR_MIN_PCT_RANGE: std::ops::RangeInclusive<u16> = 10..=50;
pub const SIDEBAR_MAX_PCT_RANGE: std::ops::RangeInclusive<u16> = 10..=60;
pub const SIDEBAR_FIXED_PCT_RANGE: std::ops::RangeInclusive<u16> = 10..=60;
pub const SIDEBAR_FIXED_COLS_RANGE: std::ops::RangeInclusive<u16> = 16..=80;
pub const SIDEBAR_DEFAULT_MIN_PCT: u16 = 18;
pub const SIDEBAR_DEFAULT_MAX_PCT: u16 = 32;
pub const SIDEBAR_DEFAULT_FIXED_PCT: u16 = 25;
pub const SIDEBAR_DEFAULT_FIXED_COLS: u16 = 30;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SidebarMode {
    Fixed,
    #[default]
    Dynamic,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SidebarLayoutConfig {
    pub mode: SidebarMode,
    pub min_pct: u16,
    pub max_pct: u16,
    pub fixed_cols: u16,
    pub fixed_pct: Option<u16>,
    pub overflow: bool,
}

impl Default for SidebarLayoutConfig {
    fn default() -> Self {
        Self {
            mode: SidebarMode::Dynamic,
            min_pct: SIDEBAR_DEFAULT_MIN_PCT,
            max_pct: SIDEBAR_DEFAULT_MAX_PCT,
            fixed_cols: SIDEBAR_DEFAULT_FIXED_COLS,
            fixed_pct: None,
            overflow: true,
        }
    }
}

fn clamp_pct_in_range(value: u16, range: std::ops::RangeInclusive<u16>) -> u16 {
    value.clamp(*range.start(), *range.end())
}

fn step_pct_in_range(current: u16, delta: i16, range: std::ops::RangeInclusive<u16>) -> u16 {
    (current as i32)
        .saturating_add(delta as i32)
        .clamp(*range.start() as i32, *range.end() as i32) as u16
}

fn cycle_pct_in_range(current: u16, range: std::ops::RangeInclusive<u16>) -> u16 {
    let next = current.saturating_add(5);
    if next > *range.end() {
        *range.start()
    } else {
        next
    }
}

impl SidebarLayoutConfig {
    pub fn apply_ui_prefs(&mut self, ui: &BTreeMap<String, String>) {
        if let Some(mode) = ui.get("sidebar_mode") {
            match mode.trim().to_ascii_lowercase().as_str() {
                "fixed" => self.mode = SidebarMode::Fixed,
                "dynamic" => self.mode = SidebarMode::Dynamic,
                _ => {}
            }
        }
        if let Some(min_str) = ui.get("sidebar_min_pct") {
            if let Ok(v) = min_str.trim().trim_end_matches('%').parse::<u16>() {
                self.min_pct = clamp_pct_in_range(v, SIDEBAR_MIN_PCT_RANGE);
            }
        }
        if let Some(max_str) = ui.get("sidebar_max_pct") {
            if let Ok(v) = max_str.trim().trim_end_matches('%').parse::<u16>() {
                self.max_pct = v.clamp(self.min_pct, *SIDEBAR_MAX_PCT_RANGE.end());
            }
        }
        if self.max_pct < self.min_pct {
            self.max_pct = self.min_pct;
        }
        if let Some(cols_str) = ui.get("sidebar_fixed_cols") {
            if let Ok(v) = cols_str.trim().parse::<u16>() {
                self.fixed_cols = clamp_pct_in_range(v, SIDEBAR_FIXED_COLS_RANGE);
            }
        }
        if let Some(pct_str) = ui.get("sidebar_fixed_pct") {
            let trimmed = pct_str.trim().trim_end_matches('%');
            if trimmed.is_empty() {
                self.fixed_pct = None;
            } else if let Ok(v) = trimmed.parse::<u16>() {
                self.fixed_pct = Some(clamp_pct_in_range(v, SIDEBAR_FIXED_PCT_RANGE));
            }
        }
        if let Some(ov_str) = ui.get("sidebar_overflow") {
            match ov_str.trim().to_ascii_lowercase().as_str() {
                "on" | "true" | "1" | "yes" => self.overflow = true,
                "off" | "false" | "0" | "no" => self.overflow = false,
                _ => {}
            }
        }
    }

    pub fn step_fixed_pct(&mut self, delta: i16) -> u16 {
        let base = self.fixed_pct.unwrap_or(SIDEBAR_DEFAULT_FIXED_PCT);
        let next = step_pct_in_range(base, delta, SIDEBAR_FIXED_PCT_RANGE);
        self.fixed_pct = Some(next);
        next
    }

    pub fn cycle_fixed_pct(&mut self) -> u16 {
        let next = match self.fixed_pct {
            None => SIDEBAR_DEFAULT_FIXED_PCT,
            Some(cur) => cycle_pct_in_range(cur, SIDEBAR_FIXED_PCT_RANGE),
        };
        self.fixed_pct = Some(next);
        next
    }

    pub fn reset_fixed_pct(&mut self) -> u16 {
        self.fixed_pct = Some(SIDEBAR_DEFAULT_FIXED_PCT);
        SIDEBAR_DEFAULT_FIXED_PCT
    }

    fn set_min_pct_sync(&mut self, value: u16) -> (u16, bool) {
        self.min_pct = clamp_pct_in_range(value, SIDEBAR_MIN_PCT_RANGE);
        if self.max_pct < self.min_pct {
            self.max_pct = self.min_pct;
            (self.min_pct, true)
        } else {
            (self.min_pct, false)
        }
    }

    fn set_max_pct_sync(&mut self, value: u16) -> (u16, bool) {
        self.max_pct = clamp_pct_in_range(value, SIDEBAR_MAX_PCT_RANGE);
        if self.min_pct > self.max_pct {
            self.min_pct = clamp_pct_in_range(self.max_pct, SIDEBAR_MIN_PCT_RANGE);
            (self.max_pct, true)
        } else {
            (self.max_pct, false)
        }
    }

    pub fn step_min_pct(&mut self, delta: i16) -> (u16, bool) {
        let next = step_pct_in_range(self.min_pct, delta, SIDEBAR_MIN_PCT_RANGE);
        self.set_min_pct_sync(next)
    }

    pub fn cycle_min_pct(&mut self) -> (u16, bool) {
        let next = cycle_pct_in_range(self.min_pct, SIDEBAR_MIN_PCT_RANGE);
        self.set_min_pct_sync(next)
    }

    pub fn reset_min_pct(&mut self) -> (u16, bool) {
        self.set_min_pct_sync(SIDEBAR_DEFAULT_MIN_PCT)
    }

    pub fn step_max_pct(&mut self, delta: i16) -> (u16, bool) {
        let next = step_pct_in_range(self.max_pct, delta, SIDEBAR_MAX_PCT_RANGE);
        self.set_max_pct_sync(next)
    }

    pub fn cycle_max_pct(&mut self) -> (u16, bool) {
        let next = cycle_pct_in_range(self.max_pct, SIDEBAR_MAX_PCT_RANGE);
        self.set_max_pct_sync(next)
    }

    pub fn reset_max_pct(&mut self) -> (u16, bool) {
        self.set_max_pct_sync(SIDEBAR_DEFAULT_MAX_PCT)
    }

    pub fn summary(&self) -> String {
        let ov = if self.overflow { "on" } else { "off" };
        match self.mode {
            SidebarMode::Dynamic => {
                format!(
                    "Sidebar: dynamic {}%..{}% (overflow {ov})",
                    self.min_pct, self.max_pct
                )
            }
            SidebarMode::Fixed => {
                if let Some(pct) = self.fixed_pct {
                    format!("Sidebar: fixed {pct}% (overflow {ov})")
                } else {
                    format!("Sidebar: fixed {} cols (overflow {ov})", self.fixed_cols)
                }
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UiPrefsState {
    pub theme_preset: ThemePreset,
    pub theme_overrides: BTreeMap<String, String>,
    pub theme_palette: ThemePalette,
    pub agent_providers: Vec<AgentProviderInfo>,
    pub default_agent_provider: Option<String>,
    pub profiles: Vec<ProfileSummary>,
    pub default_profile: String,
    pub keymap: Keymap,
    pub chrome_visibility: grein_core::ChromeVisibilityPrefs,
    pub tool_approval_policy: String,
    pub keymap_profile: Option<String>,
    pub bang_interactive_shell: bool,
    pub mouse_capture: bool,
    pub sandbox_mode: bool,
    pub sidebar_hidden: bool,
    pub(crate) sidebar_unhidden_by_manage: bool,
    pub sidebar_layout: SidebarLayoutConfig,
    pub stream_style: StreamStyle,
    pub stream_reveal: StreamRevealQueue,
    pub async_clipboard: bool,
    pub(crate) cached_home_dir: Option<String>,
    pub(crate) cached_shell_label: String,
    pub(crate) cached_initial_cwd: Option<String>,
}

impl Default for UiPrefsState {
    fn default() -> Self {
        Self {
            theme_preset: ThemePreset::TokyoNight,
            theme_overrides: BTreeMap::new(),
            theme_palette: ThemePalette::from_preset(ThemePreset::TokyoNight),
            agent_providers: Vec::new(),
            default_agent_provider: None,
            profiles: Vec::new(),
            default_profile: "default".to_string(),
            keymap: Keymap::default(),
            chrome_visibility: grein_core::ChromeVisibilityPrefs::default(),
            tool_approval_policy: "safe".to_string(),
            keymap_profile: None,
            bang_interactive_shell: false,
            mouse_capture: true,
            sandbox_mode: false,
            sidebar_hidden: false,
            sidebar_unhidden_by_manage: false,
            sidebar_layout: SidebarLayoutConfig::default(),
            stream_style: StreamStyle::default(),
            stream_reveal: StreamRevealQueue::default(),
            async_clipboard: false,
            cached_home_dir: std::env::var_os("HOME")
                .filter(|v| !v.is_empty())
                .and_then(|v| v.into_string().ok()),
            cached_shell_label: super::threads::active_shell_label(),
            cached_initial_cwd: std::env::current_dir()
                .ok()
                .map(|p| p.to_string_lossy().into_owned()),
        }
    }
}

impl UiPrefsState {
    pub fn apply_stream_style_ui_prefs(&mut self, ui: &BTreeMap<String, String>) {
        if let Some(raw) = ui.get("stream_style") {
            if let Some(style) = StreamStyle::from_str_lossy(raw) {
                self.stream_style = style;
            }
        }
    }
}

impl super::types::App {
    pub fn apply_stage_view_prefs(&mut self, prefs: &grein_core::prefs::StageViewPrefs) {
        self.interaction.stage_views =
            crate::stage_views::StageViewRegistry::from_disabled_slugs(&prefs.disabled_stage_views);
        if !self
            .interaction
            .stage_views
            .is_enabled(crate::stage_views::StageViewId::ControlTower)
            && self.is_control_tower_visible()
        {
            self.exit_control_tower();
        }
        if !self
            .interaction
            .stage_views
            .is_enabled(crate::stage_views::StageViewId::RaceScorecard)
            && self.is_race_scorecard_visible()
        {
            self.exit_race_scorecard();
        }
        if !self
            .interaction
            .stage_views
            .is_enabled(crate::stage_views::StageViewId::Snapshots)
            && self.is_snapshots_visible()
        {
            self.exit_snapshots_timeline();
        }
    }

    pub fn sync_stage_views_from_ui_prefs(&mut self, ui: &BTreeMap<String, String>) {
        let prefs = grein_core::prefs::StageViewPrefs::from_entries(ui);
        self.apply_stage_view_prefs(&prefs);
    }
}
