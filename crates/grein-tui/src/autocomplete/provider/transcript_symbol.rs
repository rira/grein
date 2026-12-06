use crate::autocomplete::spi::{
    is_colon_command_line, is_shell_command_line, push_unique, strip_prefix_ci, CompletionMode,
    CompletionProvider, CompletionRequest, Suggestion, SuggestionTier, MAX_MATCHES,
};

pub struct TranscriptSymbolProvider;

impl CompletionProvider for TranscriptSymbolProvider {
    fn id(&self) -> &'static str {
        "transcript_symbol"
    }

    fn supports(&self, mode: CompletionMode) -> bool {
        mode == CompletionMode::LlmPlusShell
    }

    fn complete(&self, req: &CompletionRequest<'_>, matches: &mut Vec<Suggestion>) {
        if matches.len() >= MAX_MATCHES
            || is_colon_command_line(req.before_cursor)
            || is_shell_command_line(req.before_cursor)
            || (req.is_first_token && req.prefix.starts_with('/'))
            || req.prefix.starts_with('@')
            || req.prefix.chars().count() < 2
        {
            return;
        }

        for cand in req.transcript_tokens {
            if let Some(rem) = cand.strip_prefix(req.prefix) {
                if !rem.is_empty() {
                    push_unique(
                        matches,
                        Suggestion {
                            full_text: cand.clone(),
                            insert_suffix: rem.to_string(),
                            tier: SuggestionTier::TranscriptOrHistory,
                            is_full_line: false,
                        },
                    );
                    if matches.len() >= MAX_MATCHES {
                        return;
                    }
                }
            }
        }

        for cand in req.transcript_tokens {
            if let Some(rem) = strip_prefix_ci(cand, req.prefix) {
                push_unique(
                    matches,
                    Suggestion {
                        full_text: format!("{}{rem}", req.prefix),
                        insert_suffix: rem.to_string(),
                        tier: SuggestionTier::TranscriptOrHistory,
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
