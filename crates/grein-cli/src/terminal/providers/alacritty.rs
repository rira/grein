use std::path::{Path, PathBuf};

use grein_tui::terminal::{TerminalEnv, TerminalKind};

use crate::terminal::port::{
    ChangeAction, ConfigFsPort, InstallStatus, PlannedChange, RevertReceipt, SetupPlan,
    SetupReceipt, TerminalSetupError, TerminalSetupProvider, TerminalStatusEntry,
};
use crate::terminal::providers::{
    ensure_backup_if_needed, revert_main_file_and_snippet, xdg_config_dir,
};

#[derive(Debug, Clone, Copy, Default)]
pub struct AlacrittySetupProvider;

const ALACRITTY_SNIPPET: &str = "\
[window]
option_as_alt = \"Both\"
";

fn resolve_paths(fs: &dyn ConfigFsPort) -> Result<(PathBuf, PathBuf), TerminalSetupError> {
    let dir = xdg_config_dir(fs)?.join("alacritty");
    Ok((dir.join("alacritty.toml"), dir.join("grein.toml")))
}

fn target_import_entries(home_dir: Option<&Path>, snippet_path: &Path) -> Vec<String> {
    let mut entries = vec![snippet_path.to_string_lossy().into_owned()];
    if let Some(home) = home_dir {
        if let Ok(rel) = snippet_path.strip_prefix(home) {
            let tilde = PathBuf::from("~").join(rel);
            entries.push(tilde.to_string_lossy().into_owned());
        }
    }
    entries.push("grein.toml".to_string());
    entries
}

trait TomlImportEditor {
    fn has_import(&self, content: &str, targets: &[String]) -> bool;
    fn add_import(
        &self,
        existing: Option<&str>,
        main_path: &Path,
        targets: &[String],
        preferred: &str,
    ) -> Result<String, TerminalSetupError>;
    fn remove_import(&self, content: &str, targets: &[String]) -> String;
}

struct TomlEditImportEditor;

impl TomlImportEditor for TomlEditImportEditor {
    fn has_import(&self, content: &str, targets: &[String]) -> bool {
        let Ok(doc) = content.parse::<toml_edit::DocumentMut>() else {
            return false;
        };
        let Some(general) = doc.get("general").and_then(|item| item.as_table_like()) else {
            return false;
        };
        let Some(import_item) = general.get("import") else {
            return false;
        };
        if let Some(arr) = import_item.as_array() {
            return arr
                .iter()
                .any(|val| val.as_str().is_some_and(|s| targets.iter().any(|t| t == s)));
        }
        import_item
            .as_str()
            .is_some_and(|s| targets.iter().any(|t| t == s))
    }

    fn add_import(
        &self,
        existing: Option<&str>,
        main_path: &Path,
        targets: &[String],
        preferred: &str,
    ) -> Result<String, TerminalSetupError> {
        let Some(prev) = existing else {
            let mut doc = toml_edit::DocumentMut::new();
            let mut arr = toml_edit::Array::new();
            arr.push(preferred);
            let mut general = toml_edit::Table::new();
            general.insert("import", toml_edit::value(arr));
            doc.insert("general", toml_edit::Item::Table(general));
            return Ok(doc.to_string());
        };

        if self.has_import(prev, targets) {
            return Ok(prev.to_string());
        }

        let mut doc = prev.parse::<toml_edit::DocumentMut>().map_err(|err| {
            TerminalSetupError::InvalidConfig {
                path: main_path.to_path_buf(),
                message: err.to_string(),
            }
        })?;

        if let Some(general_item) = doc.get_mut("general") {
            let general = general_item.as_table_like_mut().ok_or_else(|| {
                TerminalSetupError::InvalidConfig {
                    path: main_path.to_path_buf(),
                    message: "`general` must be a TOML table".to_string(),
                }
            })?;
            match general.get_mut("import") {
                Some(import_item) => {
                    let arr = import_item.as_array_mut().ok_or_else(|| {
                        TerminalSetupError::InvalidConfig {
                            path: main_path.to_path_buf(),
                            message: "`general.import` must be a TOML array".to_string(),
                        }
                    })?;
                    arr.push(preferred);
                }
                None => {
                    let mut arr = toml_edit::Array::new();
                    arr.push(preferred);
                    general.insert("import", toml_edit::value(arr));
                }
            }
        } else {
            let mut arr = toml_edit::Array::new();
            arr.push(preferred);
            let mut general = toml_edit::Table::new();
            general.insert("import", toml_edit::value(arr));
            if !doc.is_empty() {
                general.decor_mut().set_prefix("\n");
            }
            doc.insert("general", toml_edit::Item::Table(general));
        }

        Ok(doc.to_string())
    }

    fn remove_import(&self, content: &str, targets: &[String]) -> String {
        let Ok(mut doc) = content.parse::<toml_edit::DocumentMut>() else {
            return content.to_string();
        };

        let mut changed = false;
        let mut remove_general = false;
        if let Some(general) = doc
            .get_mut("general")
            .and_then(|item| item.as_table_like_mut())
        {
            if let Some(import_item) = general.get_mut("import") {
                if let Some(arr) = import_item.as_array_mut() {
                    let orig_len = arr.len();
                    arr.retain(|val| {
                        !val.as_str()
                            .is_some_and(|s| targets.iter().any(|t| t == s))
                    });
                    if arr.len() != orig_len {
                        changed = true;
                        if let Some(first) = arr.get_mut(0) {
                            if first
                                .decor()
                                .prefix()
                                .and_then(|p| p.as_str())
                                .is_some_and(|s| s.chars().all(|c| c == ' '))
                            {
                                first.decor_mut().set_prefix("");
                            }
                        }
                    }
                    if arr.is_empty() {
                        general.remove("import");
                    }
                }
            }
            if changed && general.is_empty() {
                remove_general = true;
            }
        }
        if remove_general {
            doc.remove("general");
        }
        if !changed {
            return content.to_string();
        }
        doc.to_string()
    }
}

fn has_import_entry(content: &str, home_dir: Option<&Path>, snippet_path: &Path) -> bool {
    let targets = target_import_entries(home_dir, snippet_path);
    TomlEditImportEditor.has_import(content, &targets)
}

fn add_import_to_alacritty_toml(
    existing: Option<&str>,
    main_path: &Path,
    home_dir: Option<&Path>,
    snippet_path: &Path,
) -> Result<String, TerminalSetupError> {
    let targets = target_import_entries(home_dir, snippet_path);
    let preferred = snippet_path.to_string_lossy();
    TomlEditImportEditor.add_import(existing, main_path, &targets, &preferred)
}

fn remove_import_from_alacritty_toml(
    content: &str,
    home_dir: Option<&Path>,
    snippet_path: &Path,
) -> String {
    let targets = target_import_entries(home_dir, snippet_path);
    TomlEditImportEditor.remove_import(content, &targets)
}

impl TerminalSetupProvider for AlacrittySetupProvider {
    fn kind(&self) -> TerminalKind {
        TerminalKind::Alacritty
    }

    fn display_name(&self) -> &'static str {
        "Alacritty"
    }

    fn detect_status(
        &self,
        env: &TerminalEnv,
        fs: &dyn ConfigFsPort,
    ) -> Result<TerminalStatusEntry, TerminalSetupError> {
        let (main_path, snippet_path) = resolve_paths(fs)?;
        let home = fs.home_dir();
        let snippet_ok = fs
            .read_to_string(&snippet_path)?
            .is_some_and(|c| c == ALACRITTY_SNIPPET);
        let main_ok = fs
            .read_to_string(&main_path)?
            .is_some_and(|c| has_import_entry(&c, home.as_deref(), &snippet_path));

        let install_status = if snippet_ok && main_ok {
            InstallStatus::Configured
        } else if snippet_ok || main_ok || fs.exists(&snippet_path) {
            InstallStatus::Partial
        } else {
            InstallStatus::NotConfigured
        };

        let active_detected = env
            .term_program
            .as_deref()
            .is_some_and(|tp| tp.eq_ignore_ascii_case("Alacritty"))
            || env
                .term
                .as_deref()
                .is_some_and(|t| t.to_ascii_lowercase().contains("alacritty"));

        Ok(TerminalStatusEntry {
            kind: self.kind(),
            display_name: self.display_name().to_string(),
            active_detected,
            install_status,
            config_paths: vec![main_path, snippet_path],
            notes: Vec::new(),
        })
    }

    fn plan_setup(
        &self,
        env: &TerminalEnv,
        fs: &dyn ConfigFsPort,
    ) -> Result<SetupPlan, TerminalSetupError> {
        let status = self.detect_status(env, fs)?;
        let (main_path, snippet_path) = resolve_paths(fs)?;
        let mut changes = Vec::new();

        let existing_snippet = fs.read_to_string(&snippet_path)?;
        if existing_snippet.as_deref() != Some(ALACRITTY_SNIPPET) {
            changes.push(PlannedChange {
                path: snippet_path.clone(),
                action: if existing_snippet.is_some() {
                    ChangeAction::Update
                } else {
                    ChangeAction::Create
                },
                summary: "Write Alacritty TOML snippet with option_as_alt = \"Both\"".to_string(),
                snippet: ALACRITTY_SNIPPET.to_string(),
            });
        }

        let existing_main = fs.read_to_string(&main_path)?;
        let home = fs.home_dir();
        if !existing_main
            .as_deref()
            .is_some_and(|c| has_import_entry(c, home.as_deref(), &snippet_path))
        {
            let updated = add_import_to_alacritty_toml(
                existing_main.as_deref(),
                &main_path,
                home.as_deref(),
                &snippet_path,
            )?;
            changes.push(PlannedChange {
                path: main_path,
                action: if existing_main.is_some() {
                    ChangeAction::Update
                } else {
                    ChangeAction::Create
                },
                summary: "Add grein.toml import under [general] in alacritty.toml".to_string(),
                snippet: updated,
            });
        }

        Ok(SetupPlan {
            terminal: self.kind(),
            dry_run: true,
            status_before: status.install_status,
            changes,
            warnings: Vec::new(),
            manual_steps: vec!["Alacritty reloads configuration automatically when live_config_reload is enabled.".to_string()],
        })
    }

    fn apply_setup(
        &self,
        env: &TerminalEnv,
        fs: &dyn ConfigFsPort,
    ) -> Result<SetupReceipt, TerminalSetupError> {
        let (main_path, snippet_path) = resolve_paths(fs)?;
        let mut changed_paths = Vec::new();
        let mut backup_paths = Vec::new();

        let existing_snippet = fs.read_to_string(&snippet_path)?;
        if existing_snippet.as_deref() != Some(ALACRITTY_SNIPPET) {
            ensure_backup_if_needed(fs, &snippet_path, &mut backup_paths)?;
            fs.write_atomic(&snippet_path, ALACRITTY_SNIPPET)?;
            changed_paths.push(snippet_path.clone());
        }

        let existing_main = fs.read_to_string(&main_path)?;
        let home = fs.home_dir();
        if !existing_main
            .as_deref()
            .is_some_and(|c| has_import_entry(c, home.as_deref(), &snippet_path))
        {
            ensure_backup_if_needed(fs, &main_path, &mut backup_paths)?;
            let updated = add_import_to_alacritty_toml(
                existing_main.as_deref(),
                &main_path,
                home.as_deref(),
                &snippet_path,
            )?;
            fs.write_atomic(&main_path, &updated)?;
            changed_paths.push(main_path);
        }

        Ok(SetupReceipt {
            terminal: self.kind(),
            applied: !changed_paths.is_empty(),
            status_after: self.detect_status(env, fs)?.install_status,
            changed_paths,
            backup_paths,
            warnings: Vec::new(),
            manual_steps: vec!["Restart or reload Alacritty if live_config_reload is disabled.".to_string()],
        })
    }

    fn revert_setup(
        &self,
        _env: &TerminalEnv,
        fs: &dyn ConfigFsPort,
    ) -> Result<RevertReceipt, TerminalSetupError> {
        let (main_path, snippet_path) = resolve_paths(fs)?;
        let home = fs.home_dir();
        revert_main_file_and_snippet(
            self.kind(),
            &main_path,
            &snippet_path,
            fs,
            |content| remove_import_from_alacritty_toml(content, home.as_deref(), &snippet_path),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn toml_import_editor_preserves_comments_and_formatting_on_add_and_remove() {
        let initial = "# User Alacritty config\n[general]\n# keep theme first\nimport = [\"~/.config/alacritty/theme.toml\"]\n\n[window]\n# keep opacity\nopacity = 0.95\n";
        let home = Path::new("/home/alice");
        let main_path = Path::new("/home/alice/.config/alacritty/alacritty.toml");
        let snippet_path = Path::new("/home/alice/.config/alacritty/grein.toml");

        let added = add_import_to_alacritty_toml(Some(initial), main_path, Some(home), snippet_path)
            .expect("add import");
        assert!(added.contains("# User Alacritty config"));
        assert!(added.contains("# keep theme first"));
        assert!(added.contains("# keep opacity"));
        assert!(has_import_entry(&added, Some(home), snippet_path));

        let reverted = remove_import_from_alacritty_toml(&added, Some(home), snippet_path);
        assert_eq!(reverted, initial);
    }
}
