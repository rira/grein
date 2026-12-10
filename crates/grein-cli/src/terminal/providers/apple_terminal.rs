use std::io::Cursor;
use std::path::{Path, PathBuf};

use grein_tui::terminal::{TerminalEnv, TerminalKind};
use plist::{Dictionary, Value};

use crate::terminal::port::{
    ChangeAction, ConfigFsPort, InstallStatus, OsFamily, PlannedChange, RevertReceipt, SetupPlan,
    SetupReceipt, TerminalSetupError, TerminalSetupProvider, TerminalStatusEntry,
};
use crate::terminal::providers::{
    backup_path_for, ensure_backup_if_needed, home_dir, xdg_config_dir,
};

#[derive(Debug, Clone, Copy, Default)]
pub struct AppleTerminalSetupProvider;

const TERMINAL_DOMAIN: &str = "com.apple.Terminal";
const PROCESS_RUNNING_GUIDANCE: &str = "Quit Terminal.app (Cmd+Q) before running --apply/--revert, or run from another terminal/SSH so Terminal.app does not overwrite profile caches on exit.";
const LEGACY_ESCAPED_SHIFT_PREFIX: &str = "\\033[1;2";
const BARE_STALE_KEYS: [&str; 4] = ["F700", "F701", "F702", "F703"];
const LEGACY_ALT_SHIFT_BINDINGS: [(&str, &str); 4] = [
    ("~$F700", "\x1b[1;4A"),
    ("~$F701", "\x1b[1;4B"),
    ("~$F702", "\x1b[1;4D"),
    ("~$F703", "\x1b[1;4C"),
];

// Optional human-importable `.terminal` XML snippet (uses `\033` because raw 0x1B is invalid in XML 1.0).
const GREIN_TERMINAL_XML: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>name</key>
	<string>Grein</string>
	<key>type</key>
	<string>Window Settings</string>
	<key>keyMapBoundKeys</key>
	<dict>
		<key>$F700</key>
		<string>\033[1;2A</string>
		<key>$F701</key>
		<string>\033[1;2B</string>
		<key>$F702</key>
		<string>\033[1;2D</string>
		<key>$F703</key>
		<string>\033[1;2C</string>
		<key>^$F700</key>
		<string>\033[1;6A</string>
		<key>^$F701</key>
		<string>\033[1;6B</string>
		<key>^$F702</key>
		<string>\033[1;6D</string>
		<key>^$F703</key>
		<string>\033[1;6C</string>
	</dict>
</dict>
</plist>
"#;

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

fn snippet_path(fs: &dyn ConfigFsPort) -> Result<PathBuf, TerminalSetupError> {
    Ok(xdg_config_dir(fs)?.join("grein/apple-terminal/grein.terminal"))
}

fn plist_path(fs: &dyn ConfigFsPort) -> Result<PathBuf, TerminalSetupError> {
    Ok(home_dir(fs)?.join("Library/Preferences/com.apple.Terminal.plist"))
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

fn parse_plist_root(bytes: Option<&[u8]>) -> Option<Value> {
    let raw = bytes.filter(|b| !b.is_empty())?;
    Value::from_reader(Cursor::new(raw)).ok()
}

fn resolve_target_profiles(fs: &dyn ConfigFsPort, root: Option<&Dictionary>) -> Vec<String> {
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

fn read_live_plist_bytes(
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

fn commit_plist_via_defaults(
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

fn parse_plist_value(bytes: &[u8], path: &Path) -> Result<Value, TerminalSetupError> {
    Value::from_reader(Cursor::new(bytes)).map_err(|err| TerminalSetupError::InvalidConfig {
        path: path.to_path_buf(),
        message: err.to_string(),
    })
}

fn serialize_plist_binary(value: &Value, path: &Path) -> Result<Vec<u8>, TerminalSetupError> {
    let mut buf = Vec::new();
    plist::to_writer_binary(&mut buf, value).map_err(|err| TerminalSetupError::InvalidConfig {
        path: path.to_path_buf(),
        message: err.to_string(),
    })?;
    Ok(buf)
}

struct PlistInspection {
    all_ok: bool,
    any_partial: bool,
    missing_profiles: Vec<String>,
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

fn inspect_plist_status(root: Option<&Dictionary>, profiles: &[String]) -> PlistInspection {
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

fn patch_plist(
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

fn unpatch_plist(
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

fn running_terminal_warning(fs: &dyn ConfigFsPort) -> Option<String> {
    if fs.is_process_running("Terminal") {
        Some(format!(
            "Terminal.app is currently running (cfprefsd cache active). {PROCESS_RUNNING_GUIDANCE}"
        ))
    } else {
        None
    }
}

impl TerminalSetupProvider for AppleTerminalSetupProvider {
    fn kind(&self) -> TerminalKind {
        TerminalKind::AppleTerminal
    }

    fn display_name(&self) -> &'static str {
        "Apple Terminal"
    }

    fn detect_status(
        &self,
        env: &TerminalEnv,
        fs: &dyn ConfigFsPort,
    ) -> Result<TerminalStatusEntry, TerminalSetupError> {
        let active_detected = env
            .term_program
            .as_deref()
            .is_some_and(|tp| tp.eq_ignore_ascii_case("Apple_Terminal"));

        if fs.os_family() != OsFamily::MacOs {
            return Ok(TerminalStatusEntry {
                kind: self.kind(),
                display_name: self.display_name().to_string(),
                active_detected,
                install_status: InstallStatus::NotApplicable,
                config_paths: Vec::new(),
                notes: vec!["Apple Terminal is only available on macOS".to_string()],
            });
        }

        let snippet = snippet_path(fs)?;
        let plist = plist_path(fs)?;
        let snippet_content = fs.read_to_string(&snippet)?;
        let snippet_ok = snippet_content.as_deref() == Some(GREIN_TERMINAL_XML);

        let plist_bytes = read_live_plist_bytes(fs, &plist)?;
        let plist_value = parse_plist_root(plist_bytes.as_deref());
        let root_dict = plist_value.as_ref().and_then(Value::as_dictionary);
        let profiles = resolve_target_profiles(fs, root_dict);
        let inspection = inspect_plist_status(root_dict, &profiles);

        let install_status = if snippet_ok && inspection.all_ok {
            InstallStatus::Configured
        } else if snippet_ok
            || inspection.all_ok
            || snippet_content.is_some()
            || inspection.any_partial
        {
            InstallStatus::Partial
        } else {
            InstallStatus::NotConfigured
        };

        let mut notes = Vec::new();
        if let Some(warn) = running_terminal_warning(fs) {
            notes.push(warn);
        }
        if install_status == InstallStatus::Partial && !inspection.missing_profiles.is_empty() {
            notes.push(format!(
                "Unconfigured Apple Terminal profile(s): {}",
                inspection.missing_profiles.join(", ")
            ));
        }

        Ok(TerminalStatusEntry {
            kind: self.kind(),
            display_name: self.display_name().to_string(),
            active_detected,
            install_status,
            config_paths: vec![snippet, plist],
            notes,
        })
    }

    fn plan_setup(
        &self,
        env: &TerminalEnv,
        fs: &dyn ConfigFsPort,
    ) -> Result<SetupPlan, TerminalSetupError> {
        if fs.os_family() != OsFamily::MacOs {
            return Ok(SetupPlan {
                terminal: self.kind(),
                dry_run: true,
                status_before: InstallStatus::NotApplicable,
                changes: Vec::new(),
                warnings: vec!["Apple Terminal setup is only applicable on macOS".to_string()],
                manual_steps: Vec::new(),
            });
        }

        let status = self.detect_status(env, fs)?;
        let snippet = snippet_path(fs)?;
        let plist = plist_path(fs)?;
        let plist_bytes = read_live_plist_bytes(fs, &plist)?;
        let plist_value = parse_plist_root(plist_bytes.as_deref());
        let root_dict = plist_value.as_ref().and_then(Value::as_dictionary);
        let profiles = resolve_target_profiles(fs, root_dict);
        let profiles_label = profiles.join(", ");
        let mut changes = Vec::new();

        let existing_snippet = fs.read_to_string(&snippet)?;
        if existing_snippet.as_deref() != Some(GREIN_TERMINAL_XML) {
            changes.push(PlannedChange {
                path: snippet,
                action: if existing_snippet.is_none() {
                    ChangeAction::Create
                } else {
                    ChangeAction::Update
                },
                summary: "Write Grein Apple Terminal XML profile snippet".to_string(),
                snippet: GREIN_TERMINAL_XML.to_string(),
            });
        }

        let inspection = inspect_plist_status(root_dict, &profiles);
        if !inspection.all_ok {
            changes.push(PlannedChange {
                path: plist,
                action: ChangeAction::Command,
                summary: format!(
                    "Bind Shift+Arrows ($F700-$F703 -> ESC[1;2A..D) and Ctrl+Shift+Arrows (^$F700-^$F703 -> ESC[1;6A..D) for Terminal.app profile(s): {profiles_label}"
                ),
                snippet: format!(
                    "profiles=[{profiles_label}]; $F700=\\x1b[1;2A; $F701=\\x1b[1;2B; $F702=\\x1b[1;2D; $F703=\\x1b[1;2C; ^$F700=\\x1b[1;6A; ^$F701=\\x1b[1;6B; ^$F702=\\x1b[1;6D; ^$F703=\\x1b[1;6C"
                ),
            });
        }

        let mut warnings = Vec::new();
        if let Some(warn) = running_terminal_warning(fs) {
            warnings.push(warn);
        }
        warnings.push(format!(
            "Target Apple Terminal profile(s): {profiles_label}"
        ));

        Ok(SetupPlan {
            terminal: self.kind(),
            dry_run: true,
            status_before: status.install_status,
            changes,
            warnings,
            manual_steps: vec![
                "Quit and reopen Terminal.app after applying so cfprefsd reloads the updated key bindings."
                    .to_string(),
            ],
        })
    }

    fn apply_setup(
        &self,
        env: &TerminalEnv,
        fs: &dyn ConfigFsPort,
    ) -> Result<SetupReceipt, TerminalSetupError> {
        if fs.os_family() != OsFamily::MacOs {
            return Ok(SetupReceipt {
                terminal: self.kind(),
                applied: false,
                status_after: InstallStatus::NotApplicable,
                changed_paths: Vec::new(),
                backup_paths: Vec::new(),
                warnings: vec!["Apple Terminal setup is only applicable on macOS".to_string()],
                manual_steps: Vec::new(),
            });
        }

        if fs.is_process_running("Terminal") {
            return Err(TerminalSetupError::ProcessRunning {
                process: "Terminal".to_string(),
                guidance: PROCESS_RUNNING_GUIDANCE.to_string(),
            });
        }

        let current = self.detect_status(env, fs)?;
        if current.install_status == InstallStatus::Configured {
            return Ok(SetupReceipt {
                terminal: self.kind(),
                applied: false,
                status_after: InstallStatus::Configured,
                changed_paths: Vec::new(),
                backup_paths: Vec::new(),
                warnings: Vec::new(),
                manual_steps: Vec::new(),
            });
        }

        let snippet = snippet_path(fs)?;
        let plist = plist_path(fs)?;
        let mut changed_paths = Vec::new();
        let mut backup_paths = Vec::new();

        if fs.read_to_string(&snippet)?.as_deref() != Some(GREIN_TERMINAL_XML) {
            ensure_backup_if_needed(fs, &snippet, &mut backup_paths)?;
            fs.write_atomic(&snippet, GREIN_TERMINAL_XML)?;
            changed_paths.push(snippet);
        }

        let live_bytes = read_live_plist_bytes(fs, &plist)?;
        let mut value = match live_bytes.as_deref() {
            Some(bytes) if !bytes.is_empty() => parse_plist_value(bytes, &plist)?,
            _ => Value::Dictionary(Dictionary::new()),
        };
        let profiles = resolve_target_profiles(fs, value.as_dictionary());

        if patch_plist(&mut value, &profiles, &plist)? {
            let plist_backup = backup_path_for(&plist);
            if fs.exists(&plist) && !fs.exists(&plist_backup) {
                if let Some(orig_bytes) = fs.read_bytes(&plist)? {
                    fs.write_bytes_atomic(&plist_backup, &orig_bytes)?;
                    backup_paths.push(plist_backup);
                }
            }

            let encoded = serialize_plist_binary(&value, &plist)?;
            commit_plist_via_defaults(fs, &encoded)?;
            changed_paths.push(plist);
        }

        let status_after = self.detect_status(env, fs)?.install_status;
        Ok(SetupReceipt {
            terminal: self.kind(),
            applied: !changed_paths.is_empty(),
            status_after,
            changed_paths,
            backup_paths,
            warnings: Vec::new(),
            manual_steps: vec![
                "Reopen Terminal.app to activate the updated keyboard bindings.".to_string(),
            ],
        })
    }

    fn revert_setup(
        &self,
        _env: &TerminalEnv,
        fs: &dyn ConfigFsPort,
    ) -> Result<RevertReceipt, TerminalSetupError> {
        if fs.os_family() != OsFamily::MacOs {
            return Ok(RevertReceipt {
                terminal: self.kind(),
                reverted: false,
                restored_paths: Vec::new(),
                removed_paths: Vec::new(),
                warnings: vec!["Apple Terminal setup is only applicable on macOS".to_string()],
            });
        }

        if fs.is_process_running("Terminal") {
            return Err(TerminalSetupError::ProcessRunning {
                process: "Terminal".to_string(),
                guidance: PROCESS_RUNNING_GUIDANCE.to_string(),
            });
        }

        let snippet = snippet_path(fs)?;
        let plist = plist_path(fs)?;
        let plist_backup = backup_path_for(&plist);

        let mut restored_paths = Vec::new();
        let mut removed_paths = Vec::new();

        if fs.exists(&plist_backup) {
            let backup_str = plist_backup.to_string_lossy().to_string();
            fs.run_command("defaults", &["import", TERMINAL_DOMAIN, &backup_str])?;
            fs.remove_file(&plist_backup)?;
            restored_paths.push(plist);
            removed_paths.push(plist_backup);
        } else if let Some(live_bytes) = read_live_plist_bytes(fs, &plist)? {
            if !live_bytes.is_empty() {
                let mut value = parse_plist_value(&live_bytes, &plist)?;
                let profiles = resolve_target_profiles(fs, value.as_dictionary());
                if unpatch_plist(&mut value, &profiles, &plist)? {
                    let encoded = serialize_plist_binary(&value, &plist)?;
                    commit_plist_via_defaults(fs, &encoded)?;
                    restored_paths.push(plist);
                }
            }
        }

        let snippet_backup = backup_path_for(&snippet);
        if fs.exists(&snippet_backup) {
            fs.copy_file(&snippet_backup, &snippet)?;
            fs.remove_file(&snippet_backup)?;
            restored_paths.push(snippet);
            removed_paths.push(snippet_backup);
        } else if fs.exists(&snippet) {
            fs.remove_file(&snippet)?;
            removed_paths.push(snippet);
        }

        Ok(RevertReceipt {
            terminal: self.kind(),
            reverted: !restored_paths.is_empty() || !removed_paths.is_empty(),
            restored_paths,
            removed_paths,
            warnings: Vec::new(),
        })
    }
}
