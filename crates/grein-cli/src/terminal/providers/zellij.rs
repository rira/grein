use std::path::PathBuf;

use grein_tui::terminal::{TerminalEnv, TerminalKind};

use crate::terminal::port::{
    ConfigFsPort, RevertReceipt, SetupPlan, SetupReceipt, TerminalSetupError,
    TerminalSetupProvider, TerminalStatusEntry,
};
use crate::terminal::providers::{
    apply_two_file_setup, detect_two_file_status, has_marked_block, plan_two_file_setup,
    revert_two_file_setup, strip_marked_block, upsert_marked_block, xdg_config_dir,
    MainConfigHook, MainPlanChange, MainUpdateResult, TwoFileIncludeSpec,
};

#[derive(Debug, Clone, Copy, Default)]
pub struct ZellijSetupProvider;

const BEGIN_MARKER: &str = "// BEGIN GREIN TERMINAL CONFIG";
const END_MARKER: &str = "// END GREIN TERMINAL CONFIG";
const KDL_SETTING: &str = "support_kitty_keyboard_protocol true";
const ZELLIJ_SNIPPET: &str = "\
// Grein Zellij keyboard protocol snippet
support_kitty_keyboard_protocol true
";

fn resolve_paths(fs: &dyn ConfigFsPort) -> Result<(PathBuf, PathBuf), TerminalSetupError> {
    let dir = xdg_config_dir(fs)?.join("zellij");
    Ok((dir.join("config.kdl"), dir.join("grein-snippet.kdl")))
}

struct ZellijBlockHook;

impl MainConfigHook for ZellijBlockHook {
    fn is_configured(&self, content: &str) -> bool {
        has_marked_block(content, BEGIN_MARKER, END_MARKER) && content.contains(KDL_SETTING)
    }

    fn plan_change(&self, _existing: Option<&str>) -> Result<MainPlanChange, TerminalSetupError> {
        Ok(MainPlanChange {
            summary: "Insert marked support_kitty_keyboard_protocol block into config.kdl"
                .to_string(),
            snippet: format!("{BEGIN_MARKER}\n{KDL_SETTING}\n{END_MARKER}"),
            warning: None,
        })
    }

    fn apply_update(&self, existing: Option<&str>) -> Result<MainUpdateResult, TerminalSetupError> {
        Ok(MainUpdateResult {
            content: upsert_marked_block(existing, BEGIN_MARKER, END_MARKER, KDL_SETTING),
            warning: None,
        })
    }

    fn strip(&self, content: &str) -> String {
        strip_marked_block(content, BEGIN_MARKER, END_MARKER)
    }
}

fn build_spec(fs: &dyn ConfigFsPort) -> Result<TwoFileIncludeSpec, TerminalSetupError> {
    let (main_config_path, snippet_path) = resolve_paths(fs)?;
    Ok(TwoFileIncludeSpec {
        kind: TerminalKind::Zellij,
        display_name: "Zellij",
        main_config_path,
        snippet_path,
        snippet_content: ZELLIJ_SNIPPET.to_string(),
        snippet_plan_summary: "Write Zellij grein-snippet.kdl".to_string(),
        plan_manual_steps: vec![
            "Restart Zellij sessions for config.kdl changes to take effect.".to_string(),
        ],
        apply_manual_steps: vec![
            "Restart Zellij sessions to apply updated config.kdl.".to_string(),
        ],
        main_hook: Box::new(ZellijBlockHook),
    })
}

impl TerminalSetupProvider for ZellijSetupProvider {
    fn kind(&self) -> TerminalKind {
        TerminalKind::Zellij
    }

    fn display_name(&self) -> &'static str {
        "Zellij"
    }

    fn matches_active(&self, env: &TerminalEnv) -> Option<u8> {
        if env.zellij.is_some() || env.zellij_session_name.is_some() {
            Some(95)
        } else if env
            .term_program
            .as_deref()
            .is_some_and(|tp| tp.eq_ignore_ascii_case("zellij"))
        {
            Some(61)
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
