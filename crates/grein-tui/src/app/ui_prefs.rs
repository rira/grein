use std::collections::BTreeMap;

use crate::engine_port::{AgentProviderInfo, ProfileSummary};
use crate::keymap::Keymap;
use crate::theme::{ThemePalette, ThemePreset};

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
            min_pct: 18,
            max_pct: 32,
            fixed_cols: 30,
            fixed_pct: None,
            overflow: true,
        }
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
                self.min_pct = v.clamp(10, 50);
            }
        }
        if let Some(max_str) = ui.get("sidebar_max_pct") {
            if let Ok(v) = max_str.trim().trim_end_matches('%').parse::<u16>() {
                self.max_pct = v.clamp(self.min_pct, 60);
            }
        }
        if self.max_pct < self.min_pct {
            self.max_pct = self.min_pct;
        }
        if let Some(cols_str) = ui.get("sidebar_fixed_cols") {
            if let Ok(v) = cols_str.trim().parse::<u16>() {
                self.fixed_cols = v.clamp(16, 80);
            }
        }
        if let Some(pct_str) = ui.get("sidebar_fixed_pct") {
            let trimmed = pct_str.trim().trim_end_matches('%');
            if trimmed.is_empty() {
                self.fixed_pct = None;
            } else if let Ok(v) = trimmed.parse::<u16>() {
                self.fixed_pct = Some(v.clamp(10, 60));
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
