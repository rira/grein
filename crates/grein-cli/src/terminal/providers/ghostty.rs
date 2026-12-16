use std::path::PathBuf;

use grein_tui::terminal::{TerminalEnv, TerminalKind};

use crate::terminal::port::{
    ConfigFsPort, OsFamily, RevertReceipt, SetupPlan, SetupReceipt, TerminalSetupError,
    TerminalSetupProvider, TerminalStatusEntry,
};
use crate::terminal::providers::{
    apply_two_file_setup, detect_two_file_status, home_dir, plan_two_file_setup,
    revert_two_file_setup, xdg_config_dir, LineIncludeHook, TwoFileIncludeSpec,
};

#[derive(Debug, Clone, Copy, Default)]
pub struct GhosttySetupProvider;

const GHOSTTY_SNIPPET: &str = "\
# Keep macOS Option keys native so international/Nordic layouts can type @ $ | [ ] { } \\ ~.
keybind = shift+up=unbind
keybind = shift+down=unbind
keybind = shift+left=unbind
keybind = shift+right=unbind
";

const GHOSTTY_INCLUDE_LINE: &str = "config-file = ?grein.conf";

fn config_dir(fs: &dyn ConfigFsPort) -> Result<PathBuf, TerminalSetupError> {
    let xdg_dir = xdg_config_dir(fs)?.join("ghostty");
    if fs.os_family() == OsFamily::MacOs {
        let app_support = home_dir(fs)?.join("Library/Application Support/com.mitchellh.ghostty");
        if fs.exists(&xdg_dir.join("config")) && !fs.exists(&app_support.join("config")) {
            return Ok(xdg_dir);
        }
        return Ok(app_support);
    }
    Ok(xdg_dir)
}

fn build_spec(fs: &dyn ConfigFsPort) -> Result<TwoFileIncludeSpec, TerminalSetupError> {
    let dir = config_dir(fs)?;
    let manual_steps = vec![
        "Reload Ghostty configuration (Cmd+Shift+, on macOS or Ctrl+Shift+, on Linux)."
            .to_string(),
    ];
    Ok(TwoFileIncludeSpec {
        kind: TerminalKind::Ghostty,
        display_name: "Ghostty",
        main_config_path: dir.join("config"),
        snippet_path: dir.join("grein.conf"),
        snippet_content: GHOSTTY_SNIPPET.to_string(),
        snippet_plan_summary: "Write Grein terminal settings snippet".to_string(),
        plan_manual_steps: manual_steps.clone(),
        apply_manual_steps: manual_steps,
        main_hook: Box::new(LineIncludeHook::new(GHOSTTY_INCLUDE_LINE)),
    })
}

impl TerminalSetupProvider for GhosttySetupProvider {
    fn kind(&self) -> TerminalKind {
        TerminalKind::Ghostty
    }

    fn display_name(&self) -> &'static str {
        "Ghostty"
    }

    fn matches_active(&self, env: &TerminalEnv) -> Option<u8> {
        if env.ghostty_resources_dir.is_some()
            || env
                .term
                .as_deref()
                .is_some_and(|t| t.eq_ignore_ascii_case("xterm-ghostty"))
        {
            Some(85)
        } else if env
            .term_program
            .as_deref()
            .is_some_and(|tp| tp.eq_ignore_ascii_case("ghostty"))
        {
            Some(71)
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
