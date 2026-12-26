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

struct ZellijBlockHook {
    main_path: PathBuf,
}

fn strip_kdl_comments_in_line(line: &str, in_block_comment: &mut bool) -> String {
    let bytes = line.as_bytes();
    let mut out = String::with_capacity(line.len());
    let mut i = 0;
    let mut in_string = false;
    let mut escaped = false;
    while i < bytes.len() {
        if *in_block_comment {
            if bytes[i] == b'*' && bytes.get(i + 1) == Some(&b'/') {
                *in_block_comment = false;
                i += 2;
            } else {
                i += 1;
            }
            continue;
        }
        if in_string {
            let Some(ch) = line[i..].chars().next() else {
                break;
            };
            out.push(ch);
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_string = false;
            }
            i += ch.len_utf8();
            continue;
        }
        if bytes[i] == b'/' && bytes.get(i + 1) == Some(&b'/') {
            break;
        }
        if bytes[i] == b'/' && bytes.get(i + 1) == Some(&b'*') {
            *in_block_comment = true;
            i += 2;
            continue;
        }
        let Some(ch) = line[i..].chars().next() else {
            break;
        };
        if ch == '"' {
            in_string = true;
        }
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn has_active_kdl_setting(content: &str) -> bool {
    let mut saw_begin = false;
    let mut inside = false;
    let mut has_setting_in_block = false;
    let mut in_block_comment = false;

    for line in content.lines() {
        let trimmed = line.trim();
        if trimmed == BEGIN_MARKER {
            saw_begin = true;
            inside = true;
            in_block_comment = false;
            continue;
        }
        if inside && trimmed == END_MARKER {
            if has_setting_in_block {
                return true;
            }
            inside = false;
            continue;
        }
        if inside {
            let uncommented = strip_kdl_comments_in_line(line, &mut in_block_comment);
            let normalized: String = uncommented.split_whitespace().collect::<Vec<_>>().join(" ");
            if normalized == KDL_SETTING {
                has_setting_in_block = true;
            }
        }
    }
    let _ = saw_begin;
    false
}

impl MainConfigHook for ZellijBlockHook {
    fn is_configured(&self, content: &str) -> bool {
        has_marked_block(content, BEGIN_MARKER, END_MARKER) && has_active_kdl_setting(content)
    }

    fn validate(&self, content: &str) -> Result<(), TerminalSetupError> {
        strip_marked_block(&self.main_path, content, BEGIN_MARKER, END_MARKER).map(|_| ())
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
            content: upsert_marked_block(
                &self.main_path,
                existing,
                BEGIN_MARKER,
                END_MARKER,
                KDL_SETTING,
            )?,
            warning: None,
        })
    }

    fn strip(&self, content: &str) -> Result<String, TerminalSetupError> {
        strip_marked_block(&self.main_path, content, BEGIN_MARKER, END_MARKER)
    }
}

fn build_spec(fs: &dyn ConfigFsPort) -> Result<TwoFileIncludeSpec, TerminalSetupError> {
    let (main_config_path, snippet_path) = resolve_paths(fs)?;
    let hook = ZellijBlockHook {
        main_path: main_config_path.clone(),
    };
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
        main_hook: Box::new(hook),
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
