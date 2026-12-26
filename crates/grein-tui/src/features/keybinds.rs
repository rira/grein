use std::fmt;

use crate::keymap::{BindableAction, KeyChord, Keymap, KeymapPreset};

use super::spi::{FeatureDescriptor, KeyScope};

const GLOBAL_BINDABLE_ACTIONS: &[BindableAction] = &[
    BindableAction::EnterManageMode,
    BindableAction::CommandPalette,
    BindableAction::QuickSwitch,
    BindableAction::ToggleTrace,
    BindableAction::ToggleTower,
    BindableAction::FocusPaneLeft,
    BindableAction::FocusPaneRight,
    BindableAction::FocusPaneUp,
    BindableAction::FocusPaneDown,
    BindableAction::ResizePaneLeft,
    BindableAction::ResizePaneRight,
    BindableAction::ResizePaneUp,
    BindableAction::ResizePaneDown,
    BindableAction::ResetPaneSizes,
];

const MANAGE_RESERVED_CHORDS: &[(&str, &str)] = &[
    ("tab", "core:manage:toggle_worktrees_view"),
    ("?", "core:manage:open_help"),
    (":", "core:manage:open_palette"),
    ("o", "core:manage:quick_switch"),
    ("m", "core:manage:toggle_mouse_capture"),
    ("p", "core:manage:pin_or_palette"),
    ("w", "core:manage:cycle_split_pane"),
    ("t", "core:manage:toggle_trace"),
    ("c", "core:manage:toggle_tower"),
    ("1", "core:manage:select_root_1"),
    ("2", "core:manage:select_root_2"),
    ("3", "core:manage:select_root_3"),
    ("4", "core:manage:select_root_4"),
    ("5", "core:manage:select_root_5"),
    ("6", "core:manage:select_root_6"),
    ("7", "core:manage:select_root_7"),
    ("8", "core:manage:select_root_8"),
    ("9", "core:manage:select_root_9"),
    ("ctrl+u", "core:manage:scroll_half_page_up"),
    ("pageup", "core:manage:page_up"),
    ("ctrl+d", "core:manage:scroll_half_page_down"),
    ("pagedown", "core:manage:page_down"),
    ("ctrl+b", "core:manage:scroll_full_page_up"),
    ("ctrl+f", "core:manage:scroll_full_page_down"),
    ("z", "core:manage:toggle_zoom"),
    ("Z", "core:manage:toggle_zoom_upper"),
    ("/", "core:manage:search_or_filter"),
    ("esc", "core:manage:escape"),
    ("ctrl+p", "core:manage:prev_sibling_ctrl"),
    ("[", "core:manage:prev_sibling_bracket"),
    ("ctrl+n", "core:manage:next_sibling_ctrl"),
    ("]", "core:manage:next_sibling_bracket"),
    ("down", "core:manage:tree_down_arrow"),
    ("j", "core:manage:tree_down_vim"),
    ("up", "core:manage:tree_up_arrow"),
    ("k", "core:manage:tree_up_vim"),
    ("J", "core:manage:next_root"),
    ("K", "core:manage:prev_root"),
    ("home", "core:manage:tree_top_home"),
    ("g", "core:manage:tree_top_leader"),
    ("end", "core:manage:tree_bottom_end"),
    ("G", "core:manage:tree_bottom_vim"),
    ("f", "core:manage:fork_branch"),
    ("a", "core:manage:new_agent"),
    ("s", "core:manage:new_terminal"),
    ("r", "core:manage:rename_thread"),
    ("d", "core:manage:delete_thread"),
    ("H", "core:manage:collapse_all"),
    ("L", "core:manage:expand_all"),
    ("space", "core:manage:toggle_fold"),
    ("left", "core:manage:tree_left_arrow"),
    ("h", "core:manage:tree_left_vim"),
    ("right", "core:manage:tree_right_arrow"),
    ("l", "core:manage:tree_right_vim"),
    ("enter", "core:manage:activate_node"),
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CoreReservedChord {
    pub scope: KeyScope,
    pub chord: String,
    pub owner: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScopedKeybindConflict {
    pub chord: String,
    pub normalized_chord: String,
    pub first_scope: KeyScope,
    pub first_owner: String,
    pub second_scope: KeyScope,
    pub second_owner: String,
}

impl fmt::Display for ScopedKeybindConflict {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "chord '{}' ({}) conflicts between {:?} [{}] and {:?} [{}]",
            self.chord,
            self.normalized_chord,
            self.first_scope,
            self.first_owner,
            self.second_scope,
            self.second_owner
        )
    }
}

pub fn normalize_chord(raw: &str) -> String {
    KeyChord::parse(raw)
        .map(|chord| chord.canonical_string())
        .unwrap_or_else(|_| raw.trim().to_ascii_lowercase())
}

pub fn core_reserved_chords() -> Vec<CoreReservedChord> {
    let mut reserved = Vec::new();
    let standard = Keymap::with_preset(KeymapPreset::Standard);

    for &action in BindableAction::all() {
        let is_global = GLOBAL_BINDABLE_ACTIONS.contains(&action);
        let scope = if is_global {
            KeyScope::Global
        } else {
            KeyScope::Write
        };
        let scope_label = if is_global { "global" } else { "write" };
        for chord in standard.chords_for(action) {
            reserved.push(CoreReservedChord {
                scope,
                chord: chord.canonical_string(),
                owner: format!("core:{scope_label}:{}", action.as_str()),
            });
        }
    }

    reserved.push(CoreReservedChord {
        scope: KeyScope::Global,
        chord: "ctrl+c".to_string(),
        owner: "core:global:interrupt_or_copy".to_string(),
    });
    reserved.push(CoreReservedChord {
        scope: KeyScope::Global,
        chord: "ctrl+shift+c".to_string(),
        owner: "core:global:copy_selection".to_string(),
    });

    for &(chord, owner) in MANAGE_RESERVED_CHORDS {
        reserved.push(CoreReservedChord {
            scope: KeyScope::Manage,
            chord: normalize_chord(chord),
            owner: owner.to_string(),
        });
    }

    reserved
}

pub fn detect_scoped_conflicts(entries: &[(KeyScope, &str, &str)]) -> Vec<ScopedKeybindConflict> {
    let normalized: Vec<(KeyScope, &str, String, &str)> = entries
        .iter()
        .map(|&(scope, chord, owner)| (scope, chord, normalize_chord(chord), owner))
        .collect();

    let mut conflicts = Vec::new();
    for (i, (first_scope, first_chord, first_norm, first_owner)) in normalized.iter().enumerate() {
        if first_norm.is_empty() {
            continue;
        }
        for (second_scope, _second_chord, second_norm, second_owner) in &normalized[(i + 1)..] {
            if first_norm == second_norm && first_scope.conflicts_with(*second_scope) {
                conflicts.push(ScopedKeybindConflict {
                    chord: (*first_chord).to_string(),
                    normalized_chord: first_norm.clone(),
                    first_scope: *first_scope,
                    first_owner: (*first_owner).to_string(),
                    second_scope: *second_scope,
                    second_owner: (*second_owner).to_string(),
                });
            }
        }
    }
    conflicts
}

pub fn verify_no_default_collisions(
    entries: &[(KeyScope, &str, &str)],
) -> Result<(), Vec<ScopedKeybindConflict>> {
    let conflicts = detect_scoped_conflicts(entries);
    if conflicts.is_empty() {
        Ok(())
    } else {
        Err(conflicts)
    }
}

pub fn verify_descriptor_collisions(
    descriptors: &[&FeatureDescriptor],
) -> Result<(), Vec<ScopedKeybindConflict>> {
    let core = core_reserved_chords();
    let mut owned: Vec<(KeyScope, String, String)> = core
        .into_iter()
        .map(|item| (item.scope, item.chord, item.owner))
        .collect();

    for desc in descriptors {
        for kb in desc.keybinds {
            let owner = format!("feature:{}:{}", desc.slug, kb.action_id);
            for &chord in kb.default_chords {
                owned.push((kb.scope, chord.to_string(), owner.clone()));
            }
        }
    }

    let borrowed: Vec<(KeyScope, &str, &str)> = owned
        .iter()
        .map(|(scope, chord, owner)| (*scope, chord.as_str(), owner.as_str()))
        .collect();
    verify_no_default_collisions(&borrowed)
}

pub fn log_descriptor_collisions(descriptors: &[&FeatureDescriptor]) {
    if let Err(conflicts) = verify_descriptor_collisions(descriptors) {
        let lines: Vec<String> = conflicts.iter().map(ToString::to_string).collect();
        tracing::error!(
            conflicts = %lines.join("\n"),
            "Scoped default keybinding collisions detected"
        );
    }
}

#[cfg(test)]
pub fn assert_clean_defaults(descriptors: &[&FeatureDescriptor]) {
    if let Err(conflicts) = verify_descriptor_collisions(descriptors) {
        let lines: Vec<String> = conflicts.iter().map(ToString::to_string).collect();
        panic!(
            "Scoped default keybinding collisions detected:\n{}",
            lines.join("\n")
        );
    }
}
