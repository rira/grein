use std::io::Cursor;
use std::path::Path;

use plist::{Dictionary, Value};

use crate::terminal::port::{ConfigFsPort, TerminalSetupError};

pub(super) const TERMINAL_DOMAIN: &str = "com.apple.Terminal";
const LEGACY_ESCAPED_SHIFT_PREFIX: &str = "\\033[1;2";
const BARE_STALE_KEYS: [&str; 4] = ["F700", "F701", "F702", "F703"];
const LEGACY_ALT_SHIFT_BINDINGS: [(&str, &str); 4] = [
    ("~$F700", "\x1b[1;4A"),
    ("~$F701", "\x1b[1;4B"),
    ("~$F702", "\x1b[1;4D"),
    ("~$F703", "\x1b[1;4C"),
];

// Binary plist Shift+Arrow and Ctrl+Shift+Arrow bindings require real raw 0x1B ESC bytes.
const KEY_BINDINGS: [(&str, &str); 8] = [
    ("$F700", "\x1b[1;2A"),
    ("$F701", "\x1b[1;2B"),
    ("$F702", "\x1b[1;2D"),
    ("$F703", "\x1b[1;2C"),
    ("^$F700", "\x1b[1;6A"),
    ("^$F701", "\x1b[1;6B"),
    ("^$F702", "\x1b[1;6D"),
    ("^$F703", "\x1b[1;6C"),
];

pub(super) struct PlistInspection {
    pub all_ok: bool,
    pub any_partial: bool,
    pub missing_profiles: Vec<String>,
}

fn create_temp_plist_dir(label: &str) -> Result<tempfile::TempDir, TerminalSetupError> {
    tempfile::Builder::new()
        .prefix(&format!("grein-apple-terminal-{label}-"))
        .tempdir()
        .map_err(|err| TerminalSetupError::Io {
            path: std::env::temp_dir(),
            message: err.to_string(),
        })
}

fn push_unique_profile(profiles: &mut Vec<String>, candidate: &str) {
    let name = candidate.trim();
    if !name.is_empty() && !profiles.iter().any(|existing| existing == name) {
        profiles.push(name.to_string());
    }
}

pub(super) fn parse_plist_root(bytes: Option<&[u8]>) -> Option<Value> {
    let raw = bytes.filter(|b| !b.is_empty())?;
    Value::from_reader(Cursor::new(raw)).ok()
}

pub(super) fn resolve_target_profiles(
    fs: &dyn ConfigFsPort,
    root: Option<&Dictionary>,
) -> Vec<String> {
    let mut profiles = Vec::new();
    for key in ["Default Window Settings", "Startup Window Settings"] {
        if let Ok(out) = fs.run_command("defaults", &["read", TERMINAL_DOMAIN, key]) {
            push_unique_profile(&mut profiles, &out);
        }
        if let Some(name) = root.and_then(|d| d.get(key)).and_then(Value::as_string) {
            push_unique_profile(&mut profiles, name);
        }
    }

    if let Some(ws) = root
        .and_then(|d| d.get("Window Settings"))
        .and_then(Value::as_dictionary)
    {
        let mut ws_names: Vec<&str> = ws.keys().map(String::as_str).collect();
        ws_names.sort_unstable();
        for name in ws_names {
            push_unique_profile(&mut profiles, name);
        }
    }

    if profiles.is_empty() {
        profiles.push("Basic".to_string());
    }
    profiles
}

pub(super) fn read_live_plist_bytes(
    fs: &dyn ConfigFsPort,
    plist: &Path,
) -> Result<Option<Vec<u8>>, TerminalSetupError> {
    let tmp_dir = create_temp_plist_dir("export")?;
    let tmp_export = tmp_dir.path().join("export.plist");
    let tmp_export_str = tmp_export.to_string_lossy().to_string();
    let export_ok = fs
        .run_command("defaults", &["export", TERMINAL_DOMAIN, &tmp_export_str])
        .is_ok();
    let exported = if export_ok {
        fs.read_bytes(&tmp_export)?
    } else {
        None
    };
    let _ = fs.remove_file(&tmp_export);

    if let Some(bytes) = exported.filter(|b| !b.is_empty()) {
        return Ok(Some(bytes));
    }
    fs.read_bytes(plist)
}

pub(super) fn commit_plist_via_defaults(
    fs: &dyn ConfigFsPort,
    bytes: &[u8],
) -> Result<(), TerminalSetupError> {
    let tmp_dir = create_temp_plist_dir("import")?;
    let tmp_import = tmp_dir.path().join("import.plist");
    let tmp_import_str = tmp_import.to_string_lossy().to_string();
    fs.write_bytes_atomic(&tmp_import, bytes)?;
    let res = fs.run_command("defaults", &["import", TERMINAL_DOMAIN, &tmp_import_str]);
    let _ = fs.remove_file(&tmp_import);
    res?;
    Ok(())
}

pub(super) fn parse_plist_value(bytes: &[u8], path: &Path) -> Result<Value, TerminalSetupError> {
    Value::from_reader(Cursor::new(bytes)).map_err(|err| TerminalSetupError::InvalidConfig {
        path: path.to_path_buf(),
        message: err.to_string(),
    })
}

pub(super) fn serialize_plist_binary(
    value: &Value,
    path: &Path,
) -> Result<Vec<u8>, TerminalSetupError> {
    let mut buf = Vec::new();
    plist::to_writer_binary(&mut buf, value).map_err(|err| TerminalSetupError::InvalidConfig {
        path: path.to_path_buf(),
        message: err.to_string(),
    })?;
    Ok(buf)
}

fn is_stale_bare_grein_entry(keymap: &Dictionary, bare_key: &str) -> bool {
    keymap
        .get(bare_key)
        .and_then(Value::as_string)
        .is_some_and(|val| val.starts_with(LEGACY_ESCAPED_SHIFT_PREFIX))
}

fn profile_has_stale_keys(keymap: &Dictionary) -> bool {
    BARE_STALE_KEYS
        .iter()
        .any(|key| is_stale_bare_grein_entry(keymap, key))
        || LEGACY_ALT_SHIFT_BINDINGS
            .iter()
            .any(|(key, seq)| keymap.get(key).and_then(Value::as_string) == Some(*seq))
}

fn remove_stale_keys(keymap: &mut Dictionary) -> bool {
    let mut changed = false;
    for key in BARE_STALE_KEYS {
        if is_stale_bare_grein_entry(keymap, key) && keymap.remove(key).is_some() {
            changed = true;
        }
    }
    for (key, seq) in LEGACY_ALT_SHIFT_BINDINGS {
        if keymap.get(key).and_then(Value::as_string) == Some(seq)
            && keymap.remove(key).is_some()
        {
            changed = true;
        }
    }
    changed
}

fn profile_is_configured(root: &Dictionary, profile: &str) -> bool {
    let Some(profile_dict) = root
        .get("Window Settings")
        .and_then(Value::as_dictionary)
        .and_then(|ws| ws.get(profile))
        .and_then(Value::as_dictionary)
    else {
        return false;
    };

    let Some(keymap) = profile_dict
        .get("keyMapBoundKeys")
        .and_then(Value::as_dictionary)
    else {
        return false;
    };

    !profile_has_stale_keys(keymap)
        && KEY_BINDINGS
            .iter()
            .all(|(key, expected)| keymap.get(key).and_then(Value::as_string) == Some(*expected))
}

fn profile_has_any_grein_binding(root: &Dictionary, profile: &str) -> bool {
    let Some(keymap) = root
        .get("Window Settings")
        .and_then(Value::as_dictionary)
        .and_then(|ws| ws.get(profile))
        .and_then(Value::as_dictionary)
        .and_then(|p| p.get("keyMapBoundKeys"))
        .and_then(Value::as_dictionary)
    else {
        return false;
    };

    profile_has_stale_keys(keymap)
        || KEY_BINDINGS
            .iter()
            .any(|(key, expected)| keymap.get(key).and_then(Value::as_string) == Some(*expected))
}

pub(super) fn inspect_plist_status(
    root: Option<&Dictionary>,
    profiles: &[String],
) -> PlistInspection {
    let Some(root) = root else {
        return PlistInspection {
            all_ok: false,
            any_partial: false,
            missing_profiles: profiles.to_vec(),
        };
    };

    let missing_profiles: Vec<String> = profiles
        .iter()
        .filter(|profile| !profile_is_configured(root, profile))
        .cloned()
        .collect();
    let all_ok = !profiles.is_empty() && missing_profiles.is_empty();
    let any_partial = all_ok
        || profiles
            .iter()
            .any(|profile| profile_has_any_grein_binding(root, profile));
    PlistInspection {
        all_ok,
        any_partial,
        missing_profiles,
    }
}

fn ensure_child_dict<'a>(
    parent: &'a mut Dictionary,
    key: &str,
    path: &Path,
    changed: &mut bool,
) -> Result<&'a mut Dictionary, TerminalSetupError> {
    if !parent.contains_key(key) {
        parent.insert(key.to_string(), Value::Dictionary(Dictionary::new()));
        *changed = true;
    }
    parent
        .get_mut(key)
        .and_then(Value::as_dictionary_mut)
        .ok_or_else(|| TerminalSetupError::InvalidConfig {
            path: path.to_path_buf(),
            message: format!("expected dictionary for `{key}`"),
        })
}

pub(super) fn patch_plist(
    value: &mut Value,
    profiles: &[String],
    path: &Path,
) -> Result<bool, TerminalSetupError> {
    let root = value
        .as_dictionary_mut()
        .ok_or_else(|| TerminalSetupError::InvalidConfig {
            path: path.to_path_buf(),
            message: "expected top-level plist dictionary".to_string(),
        })?;

    let mut changed = false;
    let window_settings = ensure_child_dict(root, "Window Settings", path, &mut changed)?;

    for profile in profiles {
        let profile_dict = ensure_child_dict(window_settings, profile, path, &mut changed)?;

        let keymap = ensure_child_dict(profile_dict, "keyMapBoundKeys", path, &mut changed)?;
        if remove_stale_keys(keymap) {
            changed = true;
        }
        for (key, seq) in KEY_BINDINGS {
            if keymap.get(key).and_then(Value::as_string) != Some(seq) {
                keymap.insert(key.to_string(), Value::String(seq.to_string()));
                changed = true;
            }
        }
    }

    Ok(changed)
}

pub(super) fn unpatch_plist(
    value: &mut Value,
    profiles: &[String],
    path: &Path,
) -> Result<bool, TerminalSetupError> {
    let root = value
        .as_dictionary_mut()
        .ok_or_else(|| TerminalSetupError::InvalidConfig {
            path: path.to_path_buf(),
            message: "expected top-level plist dictionary".to_string(),
        })?;

    let Some(window_settings) = root
        .get_mut("Window Settings")
        .and_then(Value::as_dictionary_mut)
    else {
        return Ok(false);
    };

    let mut changed = false;
    for profile in profiles {
        let Some(profile_dict) = window_settings
            .get_mut(profile)
            .and_then(Value::as_dictionary_mut)
        else {
            continue;
        };
        let Some(keymap) = profile_dict
            .get_mut("keyMapBoundKeys")
            .and_then(Value::as_dictionary_mut)
        else {
            continue;
        };
        if remove_stale_keys(keymap) {
            changed = true;
        }
        for (key, _) in KEY_BINDINGS {
            if keymap.remove(key).is_some() {
                changed = true;
            }
        }
    }

    Ok(changed)
}
