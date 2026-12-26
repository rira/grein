mod plist;

use std::path::PathBuf;

use grein_tui::terminal::{TerminalEnv, TerminalKind};
use ::plist::{Dictionary, Value};

use crate::terminal::port::{
    ChangeAction, ConfigFsPort, InstallStatus, OsFamily, PlannedChange, RevertReceipt, SetupPlan,
    SetupReceipt, TerminalSetupError, TerminalSetupProvider, TerminalStatusEntry,
};
use crate::terminal::providers::{
    backup_path_for, ensure_single_backup, home_dir, rollback_snippet_write, xdg_config_dir,
};

use self::plist::{
    commit_plist_via_defaults, inspect_plist_status, parse_plist_root, parse_plist_value,
    patch_plist, read_live_plist_bytes, resolve_target_profiles, serialize_plist_binary,
    unpatch_plist, TERMINAL_DOMAIN,
};

#[derive(Debug, Clone, Copy, Default)]
pub struct AppleTerminalSetupProvider;

const PROCESS_RUNNING_GUIDANCE: &str = "Quit Terminal.app (Cmd+Q) before running --apply/--revert, or run from another terminal/SSH so Terminal.app does not overwrite profile caches on exit.";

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

fn snippet_path(fs: &dyn ConfigFsPort) -> Result<PathBuf, TerminalSetupError> {
    Ok(xdg_config_dir(fs)?.join("grein/apple-terminal/grein.terminal"))
}

fn plist_path(fs: &dyn ConfigFsPort) -> Result<PathBuf, TerminalSetupError> {
    Ok(home_dir(fs)?.join("Library/Preferences/com.apple.Terminal.plist"))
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

    fn matches_active(&self, env: &TerminalEnv) -> Option<u8> {
        env.term_program
            .as_deref()
            .is_some_and(|tp| tp.eq_ignore_ascii_case("Apple_Terminal"))
            .then_some(75)
    }

    fn detect_status(
        &self,
        env: &TerminalEnv,
        fs: &dyn ConfigFsPort,
    ) -> Result<TerminalStatusEntry, TerminalSetupError> {
        let active_detected = self.matches_active(env).is_some();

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

        let existing_snippet = fs.read_to_string(&snippet)?;
        let live_bytes = read_live_plist_bytes(fs, &plist)?;
        let mut value = match live_bytes.as_deref() {
            Some(bytes) if !bytes.is_empty() => parse_plist_value(bytes, &plist)?,
            _ => Value::Dictionary(Dictionary::new()),
        };
        let profiles = resolve_target_profiles(fs, value.as_dictionary());
        let plist_update = if patch_plist(&mut value, &profiles, &plist)? {
            let encoded = serialize_plist_binary(&value, &plist)?;
            Some((live_bytes, encoded))
        } else {
            None
        };

        let mut snippet_written = false;
        let mut snippet_backup_created = None;
        if existing_snippet.as_deref() != Some(GREIN_TERMINAL_XML) {
            snippet_backup_created = ensure_single_backup(fs, &snippet)?;
            if let Some(ref backup) = snippet_backup_created {
                backup_paths.push(backup.clone());
            }
            fs.write_atomic(&snippet, GREIN_TERMINAL_XML)?;
            snippet_written = true;
            changed_paths.push(snippet.clone());
        }

        if let Some((orig_live_bytes, encoded)) = plist_update {
            let plist_backup = backup_path_for(&plist);
            let mut plist_backup_created = None;
            if !fs.exists(&plist_backup) {
                if let Some(orig_bytes) = orig_live_bytes.as_deref().filter(|b| !b.is_empty()) {
                    if let Err(err) = fs.write_bytes_atomic(&plist_backup, orig_bytes) {
                        if snippet_written {
                            rollback_snippet_write(
                                fs,
                                &snippet,
                                existing_snippet.as_deref(),
                                snippet_backup_created.as_deref(),
                            );
                        }
                        return Err(err);
                    }
                    plist_backup_created = Some(plist_backup);
                }
            }

            if let Err(err) = commit_plist_via_defaults(fs, &encoded) {
                if let Some(ref created_backup) = plist_backup_created {
                    let _ = fs.remove_file(created_backup);
                }
                if snippet_written {
                    rollback_snippet_write(
                        fs,
                        &snippet,
                        existing_snippet.as_deref(),
                        snippet_backup_created.as_deref(),
                    );
                }
                return Err(err);
            }
            if let Some(created_backup) = plist_backup_created {
                backup_paths.push(created_backup);
            }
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
            let backup_bytes = fs
                .read_bytes(&plist_backup)?
                .filter(|b| !b.is_empty())
                .ok_or_else(|| TerminalSetupError::InvalidConfig {
                    path: plist_backup.clone(),
                    message: "Apple Terminal backup plist is missing or empty; refusing to overwrite live plist".to_string(),
                })?;
            let live_bytes = read_live_plist_bytes(fs, &plist)?
                .filter(|b| !b.is_empty())
                .ok_or_else(|| TerminalSetupError::InvalidConfig {
                    path: plist.clone(),
                    message: format!(
                        "com.apple.Terminal plist is missing or empty after --apply; refusing to overwrite with backup at {}",
                        plist_backup.display()
                    ),
                })?;
            let backup_value = parse_plist_value(&backup_bytes, &plist_backup)?;
            let live_value = parse_plist_value(&live_bytes, &plist)?;
            let profiles = resolve_target_profiles(fs, backup_value.as_dictionary());
            let mut expected_applied = backup_value.clone();
            patch_plist(&mut expected_applied, &profiles, &plist_backup)?;
            if live_value != expected_applied && live_value != backup_value {
                return Err(TerminalSetupError::InvalidConfig {
                    path: plist,
                    message: format!(
                        "com.apple.Terminal plist was modified after --apply; refusing to overwrite with backup at {} to preserve user changes",
                        plist_backup.display()
                    ),
                });
            }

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
