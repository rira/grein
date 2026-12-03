use std::path::Path;

use grein_tui::terminal::{TerminalEnv, TerminalKind};

use crate::terminal::port::{
    ChangeAction, ConfigFsPort, InstallStatus, PlannedChange, RevertReceipt, SetupPlan,
    SetupReceipt, TerminalSetupError, TerminalSetupProvider, TerminalStatusEntry,
};
use crate::terminal::providers::{
    append_line_idempotent, contains_line_trimmed, ensure_backup_if_needed, home_dir,
    revert_main_file_and_snippet, xdg_config_dir, TwoFileIncludeSpec,
};

#[derive(Debug, Clone, Copy, Default)]
pub struct TmuxSetupProvider;

const TMUX_SNIPPET: &str = "\
set -g xterm-keys on
set -g extended-keys always
set -g extended-keys-format csi-u
set -as terminal-features ',*:RGB:extkeys'
set -sg escape-time 10
";

fn quote_tmux_path(path: &Path) -> String {
    path.to_string_lossy()
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
}

fn quoted_include_line(snippet_path: &Path) -> String {
    format!("source-file -q \"{}\"", quote_tmux_path(snippet_path))
}

fn legacy_include_line(snippet_path: &Path) -> String {
    format!("source-file -q {}", snippet_path.display())
}

fn has_tmux_include(content: &str, snippet_path: &Path) -> bool {
    let quoted = quoted_include_line(snippet_path);
    let legacy = legacy_include_line(snippet_path);
    contains_line_trimmed(content, &quoted) || contains_line_trimmed(content, &legacy)
}

fn remove_tmux_include_lines(content: &str, snippet_path: &Path) -> String {
    let quoted = quoted_include_line(snippet_path);
    let legacy = legacy_include_line(snippet_path);
    let kept: Vec<&str> = content
        .lines()
        .filter(|l| {
            let trimmed = l.trim();
            trimmed != quoted && trimmed != legacy
        })
        .collect();
    if kept.is_empty() {
        String::new()
    } else {
        format!("{}\n", kept.join("\n"))
    }
}

fn build_spec(fs: &dyn ConfigFsPort) -> Result<TwoFileIncludeSpec, TerminalSetupError> {
    let home = home_dir(fs)?;
    let xdg_tmux = xdg_config_dir(fs)?.join("tmux");
    let dot_tmux_conf = home.join(".tmux.conf");
    let xdg_tmux_conf = xdg_tmux.join("tmux.conf");

    let main_config_path = if fs.exists(&dot_tmux_conf) && !fs.exists(&xdg_tmux_conf) {
        dot_tmux_conf
    } else {
        xdg_tmux_conf
    };
    let snippet_path = xdg_tmux.join("grein.conf");
    let include_line = quoted_include_line(&snippet_path);

    Ok(TwoFileIncludeSpec {
        kind: TerminalKind::Tmux,
        main_config_path: main_config_path.clone(),
        snippet_path,
        snippet_content: TMUX_SNIPPET.to_string(),
        include_line,
        manual_steps: vec![format!(
            "Reload running tmux server with: tmux source-file \"{}\"",
            quote_tmux_path(&main_config_path)
        )],
    })
}

impl TerminalSetupProvider for TmuxSetupProvider {
    fn kind(&self) -> TerminalKind {
        TerminalKind::Tmux
    }

    fn display_name(&self) -> &'static str {
        "tmux"
    }

    fn detect_status(
        &self,
        env: &TerminalEnv,
        fs: &dyn ConfigFsPort,
    ) -> Result<TerminalStatusEntry, TerminalSetupError> {
        let spec = build_spec(fs)?;
        let snippet_ok = fs
            .read_to_string(&spec.snippet_path)?
            .is_some_and(|c| c == spec.snippet_content);
        let main_ok = fs
            .read_to_string(&spec.main_config_path)?
            .is_some_and(|c| has_tmux_include(&c, &spec.snippet_path));
        let install_status = if snippet_ok && main_ok {
            InstallStatus::Configured
        } else if snippet_ok || main_ok || fs.exists(&spec.snippet_path) {
            InstallStatus::Partial
        } else {
            InstallStatus::NotConfigured
        };
        let active_detected = env.tmux.is_some()
            || env
                .term_program
                .as_deref()
                .is_some_and(|tp| tp.eq_ignore_ascii_case("tmux"));

        Ok(TerminalStatusEntry {
            kind: self.kind(),
            display_name: self.display_name().to_string(),
            active_detected,
            install_status,
            config_paths: vec![spec.main_config_path, spec.snippet_path],
            notes: Vec::new(),
        })
    }

    fn plan_setup(
        &self,
        env: &TerminalEnv,
        fs: &dyn ConfigFsPort,
    ) -> Result<SetupPlan, TerminalSetupError> {
        let spec = build_spec(fs)?;
        let status_before = self.detect_status(env, fs)?.install_status;
        let mut changes = Vec::new();

        let existing_snippet = fs.read_to_string(&spec.snippet_path)?;
        if existing_snippet.as_deref() != Some(spec.snippet_content.as_str()) {
            changes.push(PlannedChange {
                path: spec.snippet_path.clone(),
                action: if existing_snippet.is_some() {
                    ChangeAction::Update
                } else {
                    ChangeAction::Create
                },
                summary: "Write Grein terminal settings snippet".to_string(),
                snippet: spec.snippet_content.clone(),
            });
        }

        let existing_main = fs.read_to_string(&spec.main_config_path)?;
        let main_has_line = existing_main
            .as_deref()
            .is_some_and(|c| has_tmux_include(c, &spec.snippet_path));
        if !main_has_line {
            changes.push(PlannedChange {
                path: spec.main_config_path.clone(),
                action: if existing_main.is_some() {
                    ChangeAction::Update
                } else {
                    ChangeAction::Create
                },
                summary: format!("Add `{}` directive", spec.include_line),
                snippet: spec.include_line.clone(),
            });
        }

        Ok(SetupPlan {
            terminal: spec.kind,
            dry_run: true,
            status_before,
            changes,
            warnings: Vec::new(),
            manual_steps: spec.manual_steps,
        })
    }

    fn apply_setup(
        &self,
        env: &TerminalEnv,
        fs: &dyn ConfigFsPort,
    ) -> Result<SetupReceipt, TerminalSetupError> {
        let spec = build_spec(fs)?;
        let mut changed_paths = Vec::new();
        let mut backup_paths = Vec::new();

        let existing_snippet = fs.read_to_string(&spec.snippet_path)?;
        if existing_snippet.as_deref() != Some(spec.snippet_content.as_str()) {
            ensure_backup_if_needed(fs, &spec.snippet_path, &mut backup_paths)?;
            fs.write_atomic(&spec.snippet_path, &spec.snippet_content)?;
            changed_paths.push(spec.snippet_path.clone());
        }

        let existing_main = fs.read_to_string(&spec.main_config_path)?;
        let main_has_line = existing_main
            .as_deref()
            .is_some_and(|c| has_tmux_include(c, &spec.snippet_path));
        if !main_has_line {
            ensure_backup_if_needed(fs, &spec.main_config_path, &mut backup_paths)?;
            let updated = append_line_idempotent(existing_main.as_deref(), &spec.include_line);
            fs.write_atomic(&spec.main_config_path, &updated)?;
            changed_paths.push(spec.main_config_path.clone());
        }

        let status_after = self.detect_status(env, fs)?.install_status;
        Ok(SetupReceipt {
            terminal: spec.kind,
            applied: !changed_paths.is_empty(),
            status_after,
            changed_paths,
            backup_paths,
            warnings: Vec::new(),
            manual_steps: spec.manual_steps,
        })
    }

    fn revert_setup(
        &self,
        _env: &TerminalEnv,
        fs: &dyn ConfigFsPort,
    ) -> Result<RevertReceipt, TerminalSetupError> {
        let spec = build_spec(fs)?;
        revert_main_file_and_snippet(
            self.kind(),
            &spec.main_config_path,
            &spec.snippet_path,
            fs,
            |content| remove_tmux_include_lines(content, &spec.snippet_path),
        )
    }
}
