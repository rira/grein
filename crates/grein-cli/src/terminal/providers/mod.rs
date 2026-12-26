pub mod alacritty;
pub mod apple_terminal;
pub mod ghostty;
pub mod iterm2;
pub mod kitty;
pub mod tmux;
pub mod wezterm;
pub mod zellij;

use std::path::{Path, PathBuf};

use grein_tui::terminal::TerminalKind;

use crate::terminal::port::{
    ChangeAction, ConfigFsPort, InstallStatus, PlannedChange, RevertReceipt, SetupPlan,
    SetupReceipt, TerminalSetupError, TerminalSetupProvider, TerminalStatusEntry,
};

pub use alacritty::AlacrittySetupProvider;
pub use apple_terminal::AppleTerminalSetupProvider;
pub use ghostty::GhosttySetupProvider;
pub use iterm2::ITerm2SetupProvider;
pub use kitty::KittySetupProvider;
pub use tmux::TmuxSetupProvider;
pub use wezterm::WezTermSetupProvider;
pub use zellij::ZellijSetupProvider;

pub fn default_providers() -> Vec<Box<dyn TerminalSetupProvider>> {
    vec![
        Box::new(AppleTerminalSetupProvider),
        Box::new(ITerm2SetupProvider),
        Box::new(GhosttySetupProvider),
        Box::new(KittySetupProvider),
        Box::new(WezTermSetupProvider),
        Box::new(AlacrittySetupProvider),
        Box::new(TmuxSetupProvider),
        Box::new(ZellijSetupProvider),
    ]
}

pub(crate) fn home_dir(fs: &dyn ConfigFsPort) -> Result<PathBuf, TerminalSetupError> {
    fs.home_dir().ok_or(TerminalSetupError::MissingHomeDir)
}

pub(crate) fn xdg_config_dir(fs: &dyn ConfigFsPort) -> Result<PathBuf, TerminalSetupError> {
    fs.xdg_config_home()
        .or_else(|| fs.home_dir().map(|h| h.join(".config")))
        .ok_or(TerminalSetupError::MissingHomeDir)
}

pub(crate) fn backup_path_for(path: &Path) -> PathBuf {
    let mut os = path.as_os_str().to_os_string();
    os.push(".grein.bak");
    PathBuf::from(os)
}

pub(crate) fn ensure_single_backup(
    fs: &dyn ConfigFsPort,
    path: &Path,
) -> Result<Option<PathBuf>, TerminalSetupError> {
    if fs.exists(path) {
        let backup = backup_path_for(path);
        if !fs.exists(&backup) {
            fs.copy_file(path, &backup)?;
            return Ok(Some(backup));
        }
    }
    Ok(None)
}

pub(crate) fn ensure_backup_if_needed(
    fs: &dyn ConfigFsPort,
    path: &Path,
    backup_paths: &mut Vec<PathBuf>,
) -> Result<(), TerminalSetupError> {
    if let Some(backup) = ensure_single_backup(fs, path)? {
        backup_paths.push(backup);
    }
    Ok(())
}

pub(crate) fn write_snippet_with_backup(
    fs: &dyn ConfigFsPort,
    snippet_path: &Path,
    content: &str,
) -> Result<(Option<String>, Option<PathBuf>), TerminalSetupError> {
    let existing = fs.read_to_string(snippet_path)?;
    if existing.as_deref() == Some(content) {
        return Ok((existing, None));
    }
    let created_backup = ensure_single_backup(fs, snippet_path)?;
    match fs.write_atomic(snippet_path, content) {
        Ok(()) => Ok((existing, created_backup)),
        Err(err) => {
            if let Some(ref backup) = created_backup {
                if let Err(rm_err) = fs.remove_file(backup) {
                    tracing::warn!(
                        backup = %backup.display(),
                        error = %rm_err,
                        "failed to remove newly created snippet backup after write failure"
                    );
                }
            }
            Err(err)
        }
    }
}

pub(crate) fn rollback_snippet_write(
    fs: &dyn ConfigFsPort,
    snippet_path: &Path,
    previous_content: Option<&str>,
    created_backup: Option<&Path>,
) {
    let restore_res = match previous_content {
        Some(prev) => fs.write_atomic(snippet_path, prev),
        None => fs.remove_file(snippet_path),
    };
    match restore_res {
        Ok(()) => {
            if let Some(backup) = created_backup {
                if let Err(rm_err) = fs.remove_file(backup) {
                    tracing::warn!(
                        backup = %backup.display(),
                        error = %rm_err,
                        "failed to remove snippet backup after rollback"
                    );
                }
            }
        }
        Err(err) => {
            tracing::warn!(
                path = %snippet_path.display(),
                backup = ?created_backup,
                error = %err,
                "failed to roll back snippet write; preserving backup on disk"
            );
        }
    }
}

pub(crate) fn contains_line_trimmed(content: &str, needle: &str) -> bool {
    let target = needle.trim();
    content.lines().any(|line| line.trim() == target)
}

pub(crate) fn append_line_idempotent(existing: Option<&str>, line: &str) -> String {
    let trimmed_line = line.trim();
    match existing {
        None => format!("{trimmed_line}\n"),
        Some(prev) => {
            if contains_line_trimmed(prev, trimmed_line) {
                return prev.to_string();
            }
            let mut out = prev.to_string();
            if !out.is_empty() && !out.ends_with('\n') {
                out.push('\n');
            }
            out.push_str(trimmed_line);
            out.push('\n');
            out
        }
    }
}

pub(crate) fn remove_matching_line(content: &str, line: &str) -> String {
    let target = line.trim();
    let kept: Vec<&str> = content
        .lines()
        .filter(|l| l.trim() != target)
        .collect();
    if kept.is_empty() {
        String::new()
    } else {
        format!("{}\n", kept.join("\n"))
    }
}

fn parse_and_strip_marked_block(
    path: &Path,
    content: &str,
    begin_marker: &str,
    end_marker: &str,
) -> Result<(bool, String), TerminalSetupError> {
    let mut out: Vec<&str> = Vec::new();
    let mut inside = false;
    let mut removed_any = false;
    let mut skip_one_blank_after = false;
    for line in content.lines() {
        let trimmed = line.trim();
        if trimmed == begin_marker {
            if inside {
                return Err(TerminalSetupError::InvalidConfig {
                    path: path.to_path_buf(),
                    message: format!("unexpected nested `{begin_marker}` before `{end_marker}`"),
                });
            }
            if out.last() == Some(&"") {
                out.pop();
                skip_one_blank_after = false;
            } else {
                skip_one_blank_after = out.is_empty();
            }
            inside = true;
            removed_any = true;
            continue;
        }
        if trimmed == end_marker {
            if !inside {
                return Err(TerminalSetupError::InvalidConfig {
                    path: path.to_path_buf(),
                    message: format!(
                        "unexpected `{end_marker}` without matching `{begin_marker}`"
                    ),
                });
            }
            inside = false;
            continue;
        }
        if !inside {
            if skip_one_blank_after {
                skip_one_blank_after = false;
                if line.is_empty() {
                    continue;
                }
            }
            out.push(line);
        }
    }
    if inside {
        return Err(TerminalSetupError::InvalidConfig {
            path: path.to_path_buf(),
            message: format!("unterminated `{begin_marker}` block: missing `{end_marker}`"),
        });
    }
    if !removed_any {
        return Ok((false, content.to_string()));
    }
    let stripped = if out.is_empty() {
        String::new()
    } else {
        format!("{}\n", out.join("\n"))
    };
    Ok((true, stripped))
}

pub(crate) fn has_marked_block(content: &str, begin_marker: &str, end_marker: &str) -> bool {
    parse_and_strip_marked_block(Path::new(""), content, begin_marker, end_marker)
        .is_ok_and(|(found, _)| found)
}

pub(crate) fn strip_marked_block(
    path: &Path,
    content: &str,
    begin_marker: &str,
    end_marker: &str,
) -> Result<String, TerminalSetupError> {
    parse_and_strip_marked_block(path, content, begin_marker, end_marker)
        .map(|(_, stripped)| stripped)
}

pub(crate) fn upsert_marked_block(
    path: &Path,
    existing: Option<&str>,
    begin_marker: &str,
    end_marker: &str,
    block_body: &str,
) -> Result<String, TerminalSetupError> {
    let full_block = format!(
        "{begin_marker}\n{}\n{end_marker}",
        block_body.trim_end_matches('\n')
    );
    match existing {
        None => Ok(format!("{full_block}\n")),
        Some(prev) => {
            let cleaned = strip_marked_block(path, prev, begin_marker, end_marker)?;
            if cleaned.trim().is_empty() {
                Ok(format!("{full_block}\n"))
            } else {
                let mut out = cleaned.trim_end_matches('\n').to_string();
                out.push_str("\n\n");
                out.push_str(&full_block);
                out.push('\n');
                Ok(out)
            }
        }
    }
}

pub(crate) struct MainPlanChange {
    pub summary: String,
    pub snippet: String,
    pub warning: Option<String>,
}

pub(crate) struct MainUpdateResult {
    pub content: String,
    pub warning: Option<String>,
}

pub(crate) trait MainConfigHook {
    fn is_configured(&self, content: &str) -> bool;
    fn validate(&self, _content: &str) -> Result<(), TerminalSetupError> {
        Ok(())
    }
    fn plan_change(&self, existing: Option<&str>) -> Result<MainPlanChange, TerminalSetupError>;
    fn apply_update(&self, existing: Option<&str>) -> Result<MainUpdateResult, TerminalSetupError>;
    fn strip(&self, content: &str) -> Result<String, TerminalSetupError>;
}

pub(crate) struct LineIncludeHook {
    include_line: String,
    legacy_lines: Vec<String>,
}

impl LineIncludeHook {
    pub(crate) fn new(include_line: impl Into<String>) -> Self {
        Self {
            include_line: include_line.into(),
            legacy_lines: Vec::new(),
        }
    }

    pub(crate) fn with_legacy_line(mut self, line: impl Into<String>) -> Self {
        self.legacy_lines.push(line.into());
        self
    }
}

impl MainConfigHook for LineIncludeHook {
    fn is_configured(&self, content: &str) -> bool {
        contains_line_trimmed(content, &self.include_line)
            || self
                .legacy_lines
                .iter()
                .any(|legacy| contains_line_trimmed(content, legacy))
    }

    fn plan_change(&self, _existing: Option<&str>) -> Result<MainPlanChange, TerminalSetupError> {
        Ok(MainPlanChange {
            summary: format!("Add `{}` directive", self.include_line),
            snippet: self.include_line.clone(),
            warning: None,
        })
    }

    fn apply_update(&self, existing: Option<&str>) -> Result<MainUpdateResult, TerminalSetupError> {
        Ok(MainUpdateResult {
            content: append_line_idempotent(existing, &self.include_line),
            warning: None,
        })
    }

    fn strip(&self, content: &str) -> Result<String, TerminalSetupError> {
        let mut stripped = remove_matching_line(content, &self.include_line);
        for legacy in &self.legacy_lines {
            stripped = remove_matching_line(&stripped, legacy);
        }
        Ok(stripped)
    }
}

pub(crate) struct TwoFileIncludeSpec {
    pub kind: TerminalKind,
    pub display_name: &'static str,
    pub main_config_path: PathBuf,
    pub snippet_path: PathBuf,
    pub snippet_content: String,
    pub snippet_plan_summary: String,
    pub plan_manual_steps: Vec<String>,
    pub apply_manual_steps: Vec<String>,
    pub main_hook: Box<dyn MainConfigHook>,
}

pub(crate) fn detect_two_file_install_status(
    spec: &TwoFileIncludeSpec,
    fs: &dyn ConfigFsPort,
) -> Result<InstallStatus, TerminalSetupError> {
    let snippet_ok = fs
        .read_to_string(&spec.snippet_path)?
        .is_some_and(|c| c == spec.snippet_content);
    let main_content = fs.read_to_string(&spec.main_config_path)?;
    if let Some(ref c) = main_content {
        spec.main_hook.validate(c)?;
    }
    let main_ok = main_content.is_some_and(|c| spec.main_hook.is_configured(&c));

    if snippet_ok && main_ok {
        Ok(InstallStatus::Configured)
    } else if snippet_ok || main_ok || fs.exists(&spec.snippet_path) {
        Ok(InstallStatus::Partial)
    } else {
        Ok(InstallStatus::NotConfigured)
    }
}

pub(crate) fn detect_two_file_status(
    spec: &TwoFileIncludeSpec,
    active_detected: bool,
    fs: &dyn ConfigFsPort,
) -> Result<TerminalStatusEntry, TerminalSetupError> {
    let install_status = detect_two_file_install_status(spec, fs)?;
    Ok(TerminalStatusEntry {
        kind: spec.kind,
        display_name: spec.display_name.to_string(),
        active_detected,
        install_status,
        config_paths: vec![spec.main_config_path.clone(), spec.snippet_path.clone()],
        notes: Vec::new(),
    })
}

pub(crate) fn plan_two_file_setup(
    spec: &TwoFileIncludeSpec,
    fs: &dyn ConfigFsPort,
) -> Result<SetupPlan, TerminalSetupError> {
    let status_before = detect_two_file_install_status(spec, fs)?;
    let mut changes = Vec::new();
    let mut warnings = Vec::new();

    let existing_snippet = fs.read_to_string(&spec.snippet_path)?;
    if existing_snippet.as_deref() != Some(spec.snippet_content.as_str()) {
        changes.push(PlannedChange {
            path: spec.snippet_path.clone(),
            action: if existing_snippet.is_some() {
                ChangeAction::Update
            } else {
                ChangeAction::Create
            },
            summary: spec.snippet_plan_summary.clone(),
            snippet: spec.snippet_content.clone(),
        });
    }

    let existing_main = fs.read_to_string(&spec.main_config_path)?;
    let main_configured = existing_main
        .as_deref()
        .is_some_and(|c| spec.main_hook.is_configured(c));
    if !main_configured {
        let detail = spec.main_hook.plan_change(existing_main.as_deref())?;
        if let Some(warning) = detail.warning {
            warnings.push(warning);
        }
        changes.push(PlannedChange {
            path: spec.main_config_path.clone(),
            action: if existing_main.is_some() {
                ChangeAction::Update
            } else {
                ChangeAction::Create
            },
            summary: detail.summary,
            snippet: detail.snippet,
        });
    }

    Ok(SetupPlan {
        terminal: spec.kind,
        dry_run: true,
        status_before,
        changes,
        warnings,
        manual_steps: spec.plan_manual_steps.clone(),
    })
}

pub(crate) fn apply_two_file_setup(
    spec: &TwoFileIncludeSpec,
    fs: &dyn ConfigFsPort,
) -> Result<SetupReceipt, TerminalSetupError> {
    let mut changed_paths = Vec::new();
    let mut backup_paths = Vec::new();
    let mut warnings = Vec::new();

    let existing_main = fs.read_to_string(&spec.main_config_path)?;
    if let Some(ref c) = existing_main {
        spec.main_hook.validate(c)?;
    }
    let main_configured = existing_main
        .as_deref()
        .is_some_and(|c| spec.main_hook.is_configured(c));
    let planned_main_update = if !main_configured {
        Some(spec.main_hook.apply_update(existing_main.as_deref())?)
    } else {
        None
    };

    let (existing_snippet, snippet_backup_created) =
        write_snippet_with_backup(fs, &spec.snippet_path, &spec.snippet_content)?;
    let snippet_written = existing_snippet.as_deref() != Some(spec.snippet_content.as_str());
    if snippet_written {
        if let Some(ref backup) = snippet_backup_created {
            backup_paths.push(backup.clone());
        }
        changed_paths.push(spec.snippet_path.clone());
    }

    if let Some(update) = planned_main_update {
        let main_backup_created = match ensure_single_backup(fs, &spec.main_config_path) {
            Ok(backup) => backup,
            Err(err) => {
                if snippet_written {
                    rollback_snippet_write(
                        fs,
                        &spec.snippet_path,
                        existing_snippet.as_deref(),
                        snippet_backup_created.as_deref(),
                    );
                }
                return Err(err);
            }
        };
        if let Err(err) = fs.write_atomic(&spec.main_config_path, &update.content) {
            if let Some(ref main_backup) = main_backup_created {
                let _ = fs.remove_file(main_backup);
            }
            if snippet_written {
                rollback_snippet_write(
                    fs,
                    &spec.snippet_path,
                    existing_snippet.as_deref(),
                    snippet_backup_created.as_deref(),
                );
            }
            return Err(err);
        }
        if let Some(backup) = main_backup_created {
            backup_paths.push(backup);
        }
        if let Some(warning) = update.warning {
            warnings.push(warning);
        }
        changed_paths.push(spec.main_config_path.clone());
    }

    let status_after = detect_two_file_install_status(spec, fs)?;
    Ok(SetupReceipt {
        terminal: spec.kind,
        applied: !changed_paths.is_empty(),
        status_after,
        changed_paths,
        backup_paths,
        warnings,
        manual_steps: spec.apply_manual_steps.clone(),
    })
}

pub(crate) fn revert_two_file_setup(
    spec: &TwoFileIncludeSpec,
    fs: &dyn ConfigFsPort,
) -> Result<RevertReceipt, TerminalSetupError> {
    revert_main_file_and_snippet(
        spec.kind,
        &spec.main_config_path,
        &spec.snippet_path,
        fs,
        spec.main_hook.as_ref(),
    )
}

fn apply_surgical_strip(
    main_config_path: &Path,
    content: &str,
    hook: &dyn MainConfigHook,
    fs: &dyn ConfigFsPort,
    restored_paths: &mut Vec<PathBuf>,
    removed_paths: &mut Vec<PathBuf>,
) -> Result<bool, TerminalSetupError> {
    let stripped = hook.strip(content)?;
    if stripped == content {
        return Ok(false);
    }
    if stripped.trim().is_empty() {
        fs.remove_file(main_config_path)?;
        removed_paths.push(main_config_path.to_path_buf());
    } else {
        fs.write_atomic(main_config_path, &stripped)?;
        restored_paths.push(main_config_path.to_path_buf());
    }
    Ok(true)
}

pub(crate) fn revert_main_file_and_snippet(
    kind: TerminalKind,
    main_config_path: &Path,
    snippet_path: &Path,
    fs: &dyn ConfigFsPort,
    hook: &dyn MainConfigHook,
) -> Result<RevertReceipt, TerminalSetupError> {
    let mut restored_paths = Vec::new();
    let mut removed_paths = Vec::new();
    let mut warnings = Vec::new();

    let main_backup = backup_path_for(main_config_path);
    if fs.exists(&main_backup) {
        let backup_content = fs.read_to_string(&main_backup)?;
        let current_content = fs.read_to_string(main_config_path)?;
        let diverged = match (backup_content.as_deref(), current_content.as_deref()) {
            (Some(backup), Some(current)) => {
                let stripped_matches_backup = hook.strip(current)? == backup;
                let matches_expected_apply = hook
                    .apply_update(Some(backup))
                    .is_ok_and(|expected| expected.content == current);
                !(stripped_matches_backup || matches_expected_apply)
            }
            (Some(_), None) => true,
            (None, _) => false,
        };

        if diverged {
            let stripped_any = if let Some(current) = current_content.as_deref() {
                apply_surgical_strip(
                    main_config_path,
                    current,
                    hook,
                    fs,
                    &mut restored_paths,
                    &mut removed_paths,
                )?
            } else {
                false
            };
            let msg = if stripped_any {
                format!(
                    "{} was modified after --apply; surgically stripped Grein changes and preserved backup at {}",
                    main_config_path.display(),
                    main_backup.display()
                )
            } else {
                format!(
                    "{} was modified after --apply (no Grein changes remained to strip); preserved backup at {}",
                    main_config_path.display(),
                    main_backup.display()
                )
            };
            warnings.push(msg);
        } else {
            fs.copy_file(&main_backup, main_config_path)?;
            fs.remove_file(&main_backup)?;
            restored_paths.push(main_config_path.to_path_buf());
            removed_paths.push(main_backup);
        }
    } else if let Some(content) = fs.read_to_string(main_config_path)? {
        apply_surgical_strip(
            main_config_path,
            &content,
            hook,
            fs,
            &mut restored_paths,
            &mut removed_paths,
        )?;
    }

    let snippet_backup = backup_path_for(snippet_path);
    if fs.exists(&snippet_backup) {
        fs.copy_file(&snippet_backup, snippet_path)?;
        fs.remove_file(&snippet_backup)?;
        restored_paths.push(snippet_path.to_path_buf());
        removed_paths.push(snippet_backup);
    } else if fs.exists(snippet_path) {
        fs.remove_file(snippet_path)?;
        removed_paths.push(snippet_path.to_path_buf());
    }

    let reverted = !restored_paths.is_empty() || !removed_paths.is_empty();
    Ok(RevertReceipt {
        terminal: kind,
        reverted,
        restored_paths,
        removed_paths,
        warnings,
    })
}

#[cfg(test)]
mod tests;
