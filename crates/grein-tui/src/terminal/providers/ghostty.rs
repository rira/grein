use crate::terminal::env::TerminalEnv;
use crate::terminal::port::{
    ColorCapability, HintLevel, KeyboardProtocolPolicy, TerminalAdapter, TerminalCapabilities,
    TerminalHint, TerminalKind, TerminalProtocolPlan, TerminalSessionOptions,
};
use crate::terminal::providers::{
    has_non_empty, kitty_disambiguate_plan, matches_term_program, standard_osc52, standard_osc9,
};

#[derive(Debug, Clone, Copy, Default)]
pub struct GhosttyProvider;

impl TerminalAdapter for GhosttyProvider {
    fn kind(&self) -> TerminalKind {
        TerminalKind::Ghostty
    }

    fn display_name(&self) -> &'static str {
        TerminalKind::Ghostty.display_name()
    }

    fn matches(&self, env: &TerminalEnv) -> Option<u8> {
        (matches_term_program(env, "ghostty") || has_non_empty(&env.ghostty_resources_dir))
            .then_some(70)
    }

    fn capabilities(&self, _env: &TerminalEnv) -> TerminalCapabilities {
        TerminalCapabilities {
            color: ColorCapability::TrueColor,
            keyboard_protocol: KeyboardProtocolPolicy::KittyDisambiguate,
            osc52_clipboard: true,
            osc8_hyperlinks: true,
            focus_events: true,
            bracketed_paste: true,
            notes: vec!["Ghostty adapter (TrueColor, Kitty disambiguate, OSC 52)".to_string()],
        }
    }

    fn protocol_plan(
        &self,
        _env: &TerminalEnv,
        opts: &TerminalSessionOptions,
    ) -> TerminalProtocolPlan {
        kitty_disambiguate_plan(opts)
    }

    fn encode_osc52(&self, payload_b64: &str) -> String {
        standard_osc52(payload_b64)
    }

    fn encode_notification(&self, title: &str, body: &str) -> Option<String> {
        Some(standard_osc9(title, body))
    }

    fn diagnostic_hints(&self, _env: &TerminalEnv) -> Vec<TerminalHint> {
        vec![
            TerminalHint {
                level: HintLevel::Info,
                message: "Ghostty detected: run `grein terminal setup ghostty` to configure recommended Ghostty settings (keeps macOS Option native for international symbols `@ $ | [ ] { } \\ ~`; re-run if an older snippet set `macos-option-as-alt = true`).".to_string(),
            },
            TerminalHint {
                level: HintLevel::Info,
                message: "Ghostty font tip: use a Mono Nerd Font (`* Nerd Font Mono` or `Symbols Nerd Font Mono`) and/or set `adjust-icon-height` in Ghostty config so icons do not expand into trailing spaces.".to_string(),
            },
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn diagnostic_hints_include_mono_nerd_font_and_adjust_icon_height_info_hint() {
        let hints = GhosttyProvider.diagnostic_hints(&TerminalEnv::default());
        let font_hint = hints
            .iter()
            .find(|h| {
                h.level == HintLevel::Info
                    && h.message.contains("Nerd Font Mono")
                    && h.message.contains("Symbols Nerd Font Mono")
                    && h.message.contains("adjust-icon-height")
            });
        assert!(
            font_hint.is_some(),
            "expected Info hint advising Mono Nerd Font / adjust-icon-height, got: {hints:?}"
        );
    }

    #[test]
    fn diagnostic_hints_include_native_option_and_macos_option_as_alt_guidance() {
        let hints = GhosttyProvider.diagnostic_hints(&TerminalEnv::default());
        let option_hint = hints.iter().find(|h| {
            h.level == HintLevel::Info
                && h.message.contains("grein terminal setup ghostty")
                && h.message.contains("macos-option-as-alt")
                && h.message.contains("native")
        });
        assert!(
            option_hint.is_some(),
            "expected Info hint advising native macOS Option & macos-option-as-alt guidance, got: {hints:?}"
        );
    }
}
