use std::borrow::Cow;

use crate::autocomplete::spi::{
    push_unique, strip_prefix_ci, CompletionMode, CompletionProvider, CompletionRequest,
    Suggestion, SuggestionTier, MAX_MATCHES,
};

pub struct AgentSlashProvider;

impl CompletionProvider for AgentSlashProvider {
    fn id(&self) -> &'static str {
        "agent_slash"
    }

    fn supports(&self, mode: CompletionMode) -> bool {
        mode == CompletionMode::LlmPlusShell
    }

    fn complete(&self, req: &CompletionRequest<'_>, matches: &mut Vec<Suggestion>) {
        if matches.len() >= MAX_MATCHES
            || !req.is_first_token
            || !req.prefix.starts_with('/')
            || req.prefix.starts_with("/:")
        {
            return;
        }

        let normalized: Vec<Cow<'_, str>> = req
            .slash_commands
            .iter()
            .filter_map(|cmd| {
                let trimmed = cmd.trim();
                if trimmed.is_empty() {
                    None
                } else if trimmed.starts_with('/') {
                    Some(Cow::Borrowed(trimmed))
                } else {
                    Some(Cow::Owned(format!("/{trimmed}")))
                }
            })
            .collect();

        for cand in &normalized {
            if let Some(rem) = cand.strip_prefix(req.prefix) {
                push_unique(
                    matches,
                    Suggestion {
                        full_text: cand.to_string(),
                        insert_suffix: rem.to_string(),
                        tier: SuggestionTier::SlashOrWorkspace,
                        is_full_line: false,
                    },
                );
                if matches.len() >= MAX_MATCHES {
                    return;
                }
            }
        }

        for cand in &normalized {
            if let Some(rem) = strip_prefix_ci(cand, req.prefix) {
                push_unique(
                    matches,
                    Suggestion {
                        full_text: cand.to_string(),
                        insert_suffix: rem.to_string(),
                        tier: SuggestionTier::SlashOrWorkspace,
                        is_full_line: false,
                    },
                );
                if matches.len() >= MAX_MATCHES {
                    return;
                }
            }
        }
    }
}
