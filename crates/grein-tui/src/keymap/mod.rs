mod presets;
pub mod provider;
mod actions;
pub mod spi;

use std::collections::BTreeMap;
use std::fmt;
use std::str::FromStr;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

pub use presets::{KeymapPrefs, KeymapPreset, PRESET_PREF_KEY};
pub use provider::{available_providers, resolve_provider};
pub use actions::BindableAction;
pub use spi::KeymapProfileProvider;

pub(crate) const UNSUPPORTED_KEY_MODIFIERS: KeyModifiers = KeyModifiers::SUPER
    .union(KeyModifiers::HYPER)
    .union(KeyModifiers::META);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct KeyChord {
    pub code: KeyCode,
    pub modifiers: KeyModifiers,
}

impl KeyChord {
    pub fn new(code: KeyCode, modifiers: KeyModifiers) -> Self {
        Self::normalize(code, modifiers)
    }

    fn normalize(code: KeyCode, modifiers: KeyModifiers) -> Self {
        let ctrl = modifiers.contains(KeyModifiers::CONTROL);
        let alt = modifiers.contains(KeyModifiers::ALT);
        let shift = modifiers.contains(KeyModifiers::SHIFT);
        let extra = modifiers.intersection(UNSUPPORTED_KEY_MODIFIERS);
        let mut norm_mods = extra;
        if ctrl {
            norm_mods |= KeyModifiers::CONTROL;
        }
        if alt {
            norm_mods |= KeyModifiers::ALT;
        }
        match code {
            KeyCode::BackTab => Self {
                code: KeyCode::BackTab,
                modifiers: norm_mods,
            },
            KeyCode::Tab => {
                if shift {
                    Self {
                        code: KeyCode::BackTab,
                        modifiers: norm_mods,
                    }
                } else {
                    Self {
                        code: KeyCode::Tab,
                        modifiers: norm_mods,
                    }
                }
            }
            KeyCode::Char(c) => {
                if ctrl || alt || !extra.is_empty() {
                    if shift {
                        norm_mods |= KeyModifiers::SHIFT;
                        let ch = if c.is_ascii_alphabetic() {
                            c.to_ascii_uppercase()
                        } else {
                            c
                        };
                        Self {
                            code: KeyCode::Char(ch),
                            modifiers: norm_mods,
                        }
                    } else {
                        Self {
                            code: KeyCode::Char(c.to_ascii_lowercase()),
                            modifiers: norm_mods,
                        }
                    }
                } else if shift {
                    if c.is_ascii_alphabetic() {
                        Self {
                            code: KeyCode::Char(c.to_ascii_uppercase()),
                            modifiers: KeyModifiers::NONE,
                        }
                    } else if c.is_uppercase() || c.is_ascii_punctuation() {
                        Self {
                            code: KeyCode::Char(c),
                            modifiers: KeyModifiers::NONE,
                        }
                    } else {
                        Self {
                            code: KeyCode::Char(c),
                            modifiers: KeyModifiers::SHIFT,
                        }
                    }
                } else {
                    Self {
                        code: KeyCode::Char(c),
                        modifiers: KeyModifiers::NONE,
                    }
                }
            }
            other => {
                if shift {
                    norm_mods |= KeyModifiers::SHIFT;
                }
                Self {
                    code: other,
                    modifiers: norm_mods,
                }
            }
        }
    }

    pub fn from_event(key: KeyEvent) -> Option<Self> {
        if key.modifiers.intersects(UNSUPPORTED_KEY_MODIFIERS) {
            return None;
        }
        Some(Self::normalize(key.code, key.modifiers))
    }

    pub fn matches(&self, key: KeyEvent) -> bool {
        Self::from_event(key).is_some_and(|ev| *self == ev)
    }

    pub fn parse(spec: &str) -> Result<Self, String> {
        let trimmed = spec.trim();
        if trimmed.is_empty() {
            return Err("Empty key chord".to_string());
        }
        if trimmed == "+" {
            return Ok(Self::new(KeyCode::Char('+'), KeyModifiers::NONE));
        }

        let (mod_parts, key_part): (Vec<&str>, &str) =
            if let Some(prefix) = trimmed.strip_suffix("++") {
                let parts: Vec<&str> = prefix.split('+').collect();
                (parts, "+")
            } else {
                let mut parts: Vec<&str> = trimmed.split('+').collect();
                let last = parts.pop().unwrap_or("");
                (parts, last)
            };

        if key_part.is_empty() {
            return Err(format!("Missing key in chord '{spec}'"));
        }

        let mut mods = KeyModifiers::NONE;
        for m in mod_parts {
            if m.is_empty() {
                return Err(format!("Invalid '+' separator in chord '{spec}'"));
            }
            match m.trim().to_ascii_lowercase().as_str() {
                "ctrl" | "control" | "c" => mods |= KeyModifiers::CONTROL,
                "alt" | "meta" | "opt" | "option" | "m" => mods |= KeyModifiers::ALT,
                "shift" | "s" => mods |= KeyModifiers::SHIFT,
                other => return Err(format!("Unknown modifier '{other}' in chord '{spec}'")),
            }
        }

        let key_lower = key_part.trim().to_ascii_lowercase();
        let code = match key_lower.as_str() {
            "tab" => KeyCode::Tab,
            "backtab" => KeyCode::BackTab,
            "enter" | "return" | "ret" => KeyCode::Enter,
            "esc" | "escape" => KeyCode::Esc,
            "space" | "spc" => KeyCode::Char(' '),
            "backspace" | "bs" => KeyCode::Backspace,
            "delete" | "del" => KeyCode::Delete,
            "insert" | "ins" => KeyCode::Insert,
            "pageup" | "pgup" => KeyCode::PageUp,
            "pagedown" | "pgdn" | "pgdown" => KeyCode::PageDown,
            "home" => KeyCode::Home,
            "end" => KeyCode::End,
            "up" => KeyCode::Up,
            "down" => KeyCode::Down,
            "left" => KeyCode::Left,
            "right" => KeyCode::Right,
            _ if key_lower.starts_with('f')
                && key_lower.len() >= 2
                && key_lower[1..].bytes().all(|b| b.is_ascii_digit()) =>
            {
                let n: u8 = key_lower[1..]
                    .parse()
                    .map_err(|_| format!("Invalid function key '{key_part}' in '{spec}'"))?;
                if !(1..=12).contains(&n) {
                    return Err(format!("Function key out of range (F1..F12): '{key_part}'"));
                }
                KeyCode::F(n)
            }
            _ => {
                let mut chars = key_part.chars();
                let Some(ch) = chars.next() else {
                    return Err(format!("Empty key in chord '{spec}'"));
                };
                if chars.next().is_some() {
                    return Err(format!("Invalid key '{key_part}' in chord '{spec}'"));
                }
                KeyCode::Char(ch)
            }
        };

        Ok(Self::normalize(code, mods))
    }

    pub fn canonical_string(&self) -> String {
        let mut parts = Vec::new();
        if self.modifiers.contains(KeyModifiers::CONTROL) {
            parts.push("ctrl".to_string());
        }
        if self.modifiers.contains(KeyModifiers::ALT) {
            parts.push("alt".to_string());
        }
        if self.modifiers.contains(KeyModifiers::SHIFT) {
            parts.push("shift".to_string());
        }
        let key_str = match self.code {
            KeyCode::Tab => "tab".to_string(),
            KeyCode::BackTab => "backtab".to_string(),
            KeyCode::Enter => "enter".to_string(),
            KeyCode::Esc => "esc".to_string(),
            KeyCode::Char(' ') => "space".to_string(),
            KeyCode::Char(c) => {
                if self
                    .modifiers
                    .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
                {
                    c.to_ascii_lowercase().to_string()
                } else {
                    c.to_string()
                }
            }
            KeyCode::Backspace => "backspace".to_string(),
            KeyCode::Delete => "delete".to_string(),
            KeyCode::Insert => "insert".to_string(),
            KeyCode::PageUp => "pageup".to_string(),
            KeyCode::PageDown => "pagedown".to_string(),
            KeyCode::Home => "home".to_string(),
            KeyCode::End => "end".to_string(),
            KeyCode::Up => "up".to_string(),
            KeyCode::Down => "down".to_string(),
            KeyCode::Left => "left".to_string(),
            KeyCode::Right => "right".to_string(),
            KeyCode::F(n) => format!("f{n}"),
            other => format!("{other:?}").to_ascii_lowercase(),
        };
        parts.push(key_str);
        parts.join("+")
    }

    pub fn display_label(&self) -> String {
        let mut parts = Vec::new();
        if self.modifiers.contains(KeyModifiers::CONTROL) {
            parts.push("Ctrl".to_string());
        }
        if self.modifiers.contains(KeyModifiers::ALT) {
            parts.push("Alt".to_string());
        }
        if self.modifiers.contains(KeyModifiers::SHIFT) {
            parts.push("Shift".to_string());
        }
        let key_str = match self.code {
            KeyCode::Tab => "Tab".to_string(),
            KeyCode::BackTab => "Shift+Tab".to_string(),
            KeyCode::Enter => "Enter".to_string(),
            KeyCode::Esc => "Esc".to_string(),
            KeyCode::Char(' ') => "Space".to_string(),
            KeyCode::Char(c) => {
                if self
                    .modifiers
                    .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
                {
                    c.to_ascii_uppercase().to_string()
                } else {
                    c.to_string()
                }
            }
            KeyCode::Backspace => "Backspace".to_string(),
            KeyCode::Delete => "Del".to_string(),
            KeyCode::Insert => "Ins".to_string(),
            KeyCode::PageUp => "PgUp".to_string(),
            KeyCode::PageDown => "PgDn".to_string(),
            KeyCode::Home => "Home".to_string(),
            KeyCode::End => "End".to_string(),
            KeyCode::Up => "↑".to_string(),
            KeyCode::Down => "↓".to_string(),
            KeyCode::Left => "←".to_string(),
            KeyCode::Right => "→".to_string(),
            KeyCode::F(n) => format!("F{n}"),
            other => format!("{other:?}"),
        };
        parts.push(key_str);
        parts.join("+")
    }
}

impl fmt::Display for KeyChord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.display_label())
    }
}

impl FromStr for KeyChord {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse(s)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Keymap {
    pub preset: KeymapPreset,
    defaults: BTreeMap<BindableAction, Vec<KeyChord>>,
    bindings: BTreeMap<BindableAction, Vec<KeyChord>>,
}

impl Default for Keymap {
    fn default() -> Self {
        Self::with_preset(KeymapPreset::Standard)
    }
}

impl Keymap {
    pub fn from_provider(provider: &dyn KeymapProfileProvider) -> Self {
        let mut bindings = BTreeMap::new();
        for (action, chords) in provider.default_bindings() {
            if chords.is_empty() {
                bindings.remove(&action);
            } else {
                let mut deduped = Vec::with_capacity(chords.len());
                for chord in chords {
                    if !deduped.contains(&chord) {
                        deduped.push(chord);
                    }
                }
                bindings.insert(action, deduped);
            }
        }
        Self {
            preset: provider.preset_kind(),
            defaults: bindings.clone(),
            bindings,
        }
    }

    pub fn with_provider_preserving_custom(&self, provider: &dyn KeymapProfileProvider) -> Self {
        let mut next = Self::from_provider(provider);
        for &action in BindableAction::all() {
            if self.chords_for(action) != self.default_chords_for(action) {
                let spec = self.canonical_for(action);
                let _ = next.bind(action, &spec);
            }
        }
        next
    }

    pub fn with_preset(preset: KeymapPreset) -> Self {
        let resolved = provider::resolve_provider(Some(preset.as_str()));
        Self::from_provider(&*resolved)
    }

    pub fn set_preset(&mut self, preset: KeymapPreset) {
        let resolved = provider::resolve_provider(Some(preset.as_str()));
        *self = self.with_provider_preserving_custom(&*resolved);
    }

    pub fn from_prefs<P: KeymapPrefs + ?Sized>(prefs: &P) -> Self {
        Self::from_prefs_with_default(prefs, KeymapPreset::Standard)
    }

    pub fn from_prefs_with_default<P: KeymapPrefs + ?Sized>(
        prefs: &P,
        default_preset: KeymapPreset,
    ) -> Self {
        let entries = prefs.collect_prefs();
        let mut preset = default_preset;
        for &(key, val) in &entries {
            if key.eq_ignore_ascii_case(PRESET_PREF_KEY) {
                if let Ok(parsed) = KeymapPreset::from_str(val) {
                    preset = parsed;
                }
            }
        }
        let mut keymap = Self::with_preset(preset);
        for (action_name, spec) in entries {
            if let Some(action) = BindableAction::from_str(action_name) {
                let _ = keymap.bind(action, spec);
            }
        }
        keymap
    }

    pub fn apply_keymap_command(&mut self, rest: &str) -> Result<Option<KeymapPreset>, String> {
        let trimmed = rest.trim();
        if trimmed.is_empty() {
            return Ok(None);
        }
        let preset = KeymapPreset::from_str(trimmed)?;
        self.set_preset(preset);
        Ok(Some(preset))
    }

    fn default_chords_for(&self, action: BindableAction) -> &[KeyChord] {
        self.defaults
            .get(&action)
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    pub fn is_default_chords(&self, action: BindableAction) -> bool {
        self.chords_for(action) == self.default_chords_for(action)
    }

    pub fn parse_chord_list(spec: &str) -> Result<Vec<KeyChord>, String> {
        let trimmed = spec.trim();
        if trimmed.is_empty()
            || trimmed.eq_ignore_ascii_case("none")
            || trimmed.eq_ignore_ascii_case("unbound")
        {
            return Ok(Vec::new());
        }
        let mut chords = Vec::new();
        for part in trimmed.split(',') {
            let chord = KeyChord::parse(part)?;
            if !chords.contains(&chord) {
                chords.push(chord);
            }
        }
        Ok(chords)
    }

    pub fn bind(&mut self, action: BindableAction, spec: &str) -> Result<String, String> {
        let trimmed = spec.trim();
        if trimmed.eq_ignore_ascii_case("default") {
            self.unbind(action);
            return Ok(self.canonical_for(action));
        }
        let chords = Self::parse_chord_list(trimmed)?;
        if action == BindableAction::EnterManageMode && chords.is_empty() {
            return Err("enter_manage_mode must keep at least one binding".to_string());
        }
        for chord in &chords {
            if let Some(manage_chords) = self.bindings.get(&BindableAction::EnterManageMode) {
                if action != BindableAction::EnterManageMode
                    && manage_chords.contains(chord)
                    && manage_chords.len() == 1
                {
                    return Err("enter_manage_mode must keep at least one binding".to_string());
                }
            }
        }
        for chord in &chords {
            for (&other_action, other_chords) in &mut self.bindings {
                if other_action != action {
                    other_chords.retain(|c| c != chord);
                }
            }
        }
        self.bindings.retain(|_, list| !list.is_empty());
        if chords.is_empty() {
            self.bindings.remove(&action);
        } else {
            self.bindings.insert(action, chords);
        }
        Ok(self.canonical_for(action))
    }

    pub fn unbind(&mut self, action: BindableAction) {
        let defaults = self.default_chords_for(action).to_vec();
        if defaults.is_empty() {
            self.bindings.remove(&action);
        } else {
            self.bindings.insert(action, defaults);
        }
    }

    fn match_key_where<F>(&self, key: KeyEvent, predicate: F) -> Option<BindableAction>
    where
        F: Fn(BindableAction) -> bool,
    {
        let ev = KeyChord::from_event(key)?;
        for (&action, chords) in &self.bindings {
            if predicate(action) && chords.contains(&ev) {
                return Some(action);
            }
        }
        None
    }

    pub fn match_write_key(&self, key: KeyEvent) -> Option<BindableAction> {
        self.match_key_where(key, BindableAction::is_write_action)
    }

    pub fn match_composer_completion_key(&self, key: KeyEvent) -> Option<BindableAction> {
        self.match_key_where(key, BindableAction::is_composer_completion)
    }

    pub fn chords_for(&self, action: BindableAction) -> &[KeyChord] {
        self.bindings
            .get(&action)
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    pub fn display_for(&self, action: BindableAction) -> String {
        let chords = self.chords_for(action);
        if chords.is_empty() {
            return "unbound".to_string();
        }
        chords
            .iter()
            .map(KeyChord::display_label)
            .collect::<Vec<_>>()
            .join(" / ")
    }

    pub fn canonical_for(&self, action: BindableAction) -> String {
        let chords = self.chords_for(action);
        if chords.is_empty() {
            return "none".to_string();
        }
        chords
            .iter()
            .map(KeyChord::canonical_string)
            .collect::<Vec<_>>()
            .join(",")
    }

    pub fn all_entries(&self) -> Vec<(BindableAction, String)> {
        BindableAction::all()
            .iter()
            .filter_map(|&action| {
                let chords = self.chords_for(action);
                if chords.is_empty() {
                    None
                } else {
                    Some((action, self.display_for(action)))
                }
            })
            .collect()
    }

    pub fn custom_entries(&self) -> Vec<(BindableAction, String)> {
        BindableAction::all()
            .iter()
            .filter_map(|&action| {
                let current = self.chords_for(action);
                let defaults = self.default_chords_for(action);
                if current != defaults {
                    Some((action, self.display_for(action)))
                } else {
                    None
                }
            })
            .collect()
    }
}

#[cfg(test)]
#[path = "keymap_tests.rs"]
mod tests;
