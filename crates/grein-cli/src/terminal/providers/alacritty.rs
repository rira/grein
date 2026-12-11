use std::path::{Path, PathBuf};

use grein_tui::terminal::{TerminalEnv, TerminalKind};

use crate::terminal::port::{
    ConfigFsPort, RevertReceipt, SetupPlan, SetupReceipt, TerminalSetupError,
    TerminalSetupProvider, TerminalStatusEntry,
};
use crate::terminal::providers::{
    apply_two_file_setup, detect_two_file_status, plan_two_file_setup, revert_two_file_setup,
    xdg_config_dir, MainConfigHook, MainPlanChange, MainUpdateResult, TwoFileIncludeSpec,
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
    fn remove_import(
        &self,
        content: &str,
        main_path: &Path,
        targets: &[String],
    ) -> Result<String, TerminalSetupError>;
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
                    if let Some(existing_str) = import_item.as_str().map(str::to_string) {
                        let mut arr = toml_edit::Array::new();
                        arr.push(existing_str);
                        arr.push(preferred);
                        *import_item = toml_edit::value(arr);
                    } else if let Some(arr) = import_item.as_array_mut() {
                        arr.push(preferred);
                    } else {
                        return Err(TerminalSetupError::InvalidConfig {
                            path: main_path.to_path_buf(),
                            message: "`general.import` must be a TOML array or string".to_string(),
                        });
                    }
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

    fn remove_import(
        &self,
        content: &str,
        main_path: &Path,
        targets: &[String],
    ) -> Result<String, TerminalSetupError> {
        let mut doc = content.parse::<toml_edit::DocumentMut>().map_err(|err| {
            TerminalSetupError::InvalidConfig {
                path: main_path.to_path_buf(),
                message: err.to_string(),
            }
        })?;

        let mut changed = false;
        let mut remove_general = false;
        if let Some(general) = doc
            .get_mut("general")
            .and_then(|item| item.as_table_like_mut())
        {
            if let Some(import_item) = general.get_mut("import") {
                if import_item
                    .as_str()
                    .is_some_and(|s| targets.iter().any(|t| t == s))
                {
                    general.remove("import");
                    changed = true;
                } else if let Some(arr) = import_item.as_array_mut() {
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
            return Ok(content.to_string());
        }
        Ok(doc.to_string())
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
    main_path: &Path,
    home_dir: Option<&Path>,
    snippet_path: &Path,
) -> Result<String, TerminalSetupError> {
    let targets = target_import_entries(home_dir, snippet_path);
    TomlEditImportEditor.remove_import(content, main_path, &targets)
}

struct AlacrittyImportHook {
    main_path: PathBuf,
    snippet_path: PathBuf,
    home_dir: Option<PathBuf>,
}

impl MainConfigHook for AlacrittyImportHook {
    fn is_configured(&self, content: &str) -> bool {
        has_import_entry(content, self.home_dir.as_deref(), &self.snippet_path)
    }

    fn plan_change(&self, existing: Option<&str>) -> Result<MainPlanChange, TerminalSetupError> {
        let updated = add_import_to_alacritty_toml(
            existing,
            &self.main_path,
            self.home_dir.as_deref(),
            &self.snippet_path,
        )?;
        Ok(MainPlanChange {
            summary: "Add grein.toml import under [general] in alacritty.toml".to_string(),
            snippet: updated,
            warning: None,
        })
    }

    fn apply_update(&self, existing: Option<&str>) -> Result<MainUpdateResult, TerminalSetupError> {
        let updated = add_import_to_alacritty_toml(
            existing,
            &self.main_path,
            self.home_dir.as_deref(),
            &self.snippet_path,
        )?;
        Ok(MainUpdateResult {
            content: updated,
            warning: None,
        })
    }

    fn strip(&self, content: &str) -> Result<String, TerminalSetupError> {
        remove_import_from_alacritty_toml(
            content,
            &self.main_path,
            self.home_dir.as_deref(),
            &self.snippet_path,
        )
    }
}

fn build_spec(fs: &dyn ConfigFsPort) -> Result<TwoFileIncludeSpec, TerminalSetupError> {
    let (main_config_path, snippet_path) = resolve_paths(fs)?;
    let home_dir = fs.home_dir();
    let hook = AlacrittyImportHook {
        main_path: main_config_path.clone(),
        snippet_path: snippet_path.clone(),
        home_dir,
    };
    Ok(TwoFileIncludeSpec {
        kind: TerminalKind::Alacritty,
        display_name: "Alacritty",
        main_config_path,
        snippet_path,
        snippet_content: ALACRITTY_SNIPPET.to_string(),
        snippet_plan_summary: "Write Alacritty TOML snippet with option_as_alt = \"Both\""
            .to_string(),
        plan_manual_steps: vec![
            "Alacritty reloads configuration automatically when live_config_reload is enabled."
                .to_string(),
        ],
        apply_manual_steps: vec![
            "Restart or reload Alacritty if live_config_reload is disabled.".to_string(),
        ],
        main_hook: Box::new(hook),
    })
}

impl TerminalSetupProvider for AlacrittySetupProvider {
    fn kind(&self) -> TerminalKind {
        TerminalKind::Alacritty
    }

    fn display_name(&self) -> &'static str {
        "Alacritty"
    }

    fn matches_active(&self, env: &TerminalEnv) -> Option<u8> {
        if env
            .term_program
            .as_deref()
            .is_some_and(|tp| tp.eq_ignore_ascii_case("Alacritty"))
        {
            Some(67)
        } else if env
            .term
            .as_deref()
            .is_some_and(|t| t.to_ascii_lowercase().contains("alacritty"))
        {
            Some(50)
        } else {
            None
        }
    }

    fn detect_status(
        &self,
        env: &TerminalEnv,
        fs: &dyn ConfigFsPort,
    ) -> Result<TerminalStatusEntry, TerminalSetupError> {
        let spec = build_spec(fs)?;
        detect_two_file_status(&spec, self.matches_active(env).is_some(), fs)
    }

    fn plan_setup(
        &self,
        _env: &TerminalEnv,
        fs: &dyn ConfigFsPort,
    ) -> Result<SetupPlan, TerminalSetupError> {
        let spec = build_spec(fs)?;
        plan_two_file_setup(&spec, fs)
    }

    fn apply_setup(
        &self,
        _env: &TerminalEnv,
        fs: &dyn ConfigFsPort,
    ) -> Result<SetupReceipt, TerminalSetupError> {
        let spec = build_spec(fs)?;
        apply_two_file_setup(&spec, fs)
    }

    fn revert_setup(
        &self,
        _env: &TerminalEnv,
        fs: &dyn ConfigFsPort,
    ) -> Result<RevertReceipt, TerminalSetupError> {
        let spec = build_spec(fs)?;
        revert_two_file_setup(&spec, fs)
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

        let reverted = remove_import_from_alacritty_toml(&added, main_path, Some(home), snippet_path)
            .expect("remove import");
        assert_eq!(reverted, initial);
    }
}
