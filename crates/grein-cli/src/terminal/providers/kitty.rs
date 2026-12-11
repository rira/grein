use grein_tui::terminal::{TerminalEnv, TerminalKind};

use crate::terminal::port::{
    ConfigFsPort, RevertReceipt, SetupPlan, SetupReceipt, TerminalSetupError,
    TerminalSetupProvider, TerminalStatusEntry,
};
use crate::terminal::providers::{
    apply_two_file_setup, detect_two_file_status, plan_two_file_setup, revert_two_file_setup,
    xdg_config_dir, LineIncludeHook, TwoFileIncludeSpec,
};

#[derive(Debug, Clone, Copy, Default)]
pub struct KittySetupProvider;

const KITTY_SNIPPET: &str = "macos_option_as_alt yes\n";
const KITTY_INCLUDE_LINE: &str = "include grein.conf";

fn build_spec(fs: &dyn ConfigFsPort) -> Result<TwoFileIncludeSpec, TerminalSetupError> {
    let dir = xdg_config_dir(fs)?.join("kitty");
    let manual_steps = vec![
        "Reload Kitty config (Ctrl+Shift+F5 on Linux or Cmd+Ctrl+, on macOS).".to_string(),
    ];
    Ok(TwoFileIncludeSpec {
        kind: TerminalKind::Kitty,
        display_name: "Kitty",
        main_config_path: dir.join("kitty.conf"),
        snippet_path: dir.join("grein.conf"),
        snippet_content: KITTY_SNIPPET.to_string(),
        snippet_plan_summary: "Write Grein terminal settings snippet".to_string(),
        plan_manual_steps: manual_steps.clone(),
        apply_manual_steps: manual_steps,
        main_hook: Box::new(LineIncludeHook::new(KITTY_INCLUDE_LINE)),
    })
}

impl TerminalSetupProvider for KittySetupProvider {
    fn kind(&self) -> TerminalKind {
        TerminalKind::Kitty
    }

    fn display_name(&self) -> &'static str {
        "Kitty"
    }

    fn matches_active(&self, env: &TerminalEnv) -> Option<u8> {
        if env.kitty_window_id.is_some()
            || env
                .term
                .as_deref()
                .is_some_and(|t| t.eq_ignore_ascii_case("xterm-kitty"))
        {
            Some(90)
        } else if env
            .term_program
            .as_deref()
            .is_some_and(|tp| tp.eq_ignore_ascii_case("kitty"))
        {
            Some(65)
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
