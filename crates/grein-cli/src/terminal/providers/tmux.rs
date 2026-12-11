use std::path::Path;

use grein_tui::terminal::{TerminalEnv, TerminalKind};

use crate::terminal::port::{
    ConfigFsPort, RevertReceipt, SetupPlan, SetupReceipt, TerminalSetupError,
    TerminalSetupProvider, TerminalStatusEntry,
};
use crate::terminal::providers::{
    apply_two_file_setup, detect_two_file_status, home_dir, plan_two_file_setup,
    revert_two_file_setup, xdg_config_dir, LineIncludeHook, TwoFileIncludeSpec,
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
    let legacy_line = legacy_include_line(&snippet_path);
    let manual_steps = vec![format!(
        "Reload running tmux server with: tmux source-file \"{}\"",
        quote_tmux_path(&main_config_path)
    )];

    Ok(TwoFileIncludeSpec {
        kind: TerminalKind::Tmux,
        display_name: "tmux",
        main_config_path,
        snippet_path,
        snippet_content: TMUX_SNIPPET.to_string(),
        snippet_plan_summary: "Write Grein terminal settings snippet".to_string(),
        plan_manual_steps: manual_steps.clone(),
        apply_manual_steps: manual_steps,
        main_hook: Box::new(LineIncludeHook::new(include_line).with_legacy_line(legacy_line)),
    })
}

impl TerminalSetupProvider for TmuxSetupProvider {
    fn kind(&self) -> TerminalKind {
        TerminalKind::Tmux
    }

    fn display_name(&self) -> &'static str {
        "tmux"
    }

    fn matches_active(&self, env: &TerminalEnv) -> Option<u8> {
        if env.tmux.is_some() {
            Some(100)
        } else if env
            .term_program
            .as_deref()
            .is_some_and(|tp| tp.eq_ignore_ascii_case("tmux"))
        {
            Some(63)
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
