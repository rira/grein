use crate::autocomplete::spi::{
    is_colon_command_line, is_shell_command_line, push_unique, strip_prefix_ci, CompletionMode,
    CompletionProvider, CompletionRequest, Suggestion, SuggestionTier, MAX_MATCHES,
};

pub struct PromptHistoryProvider;

impl CompletionProvider for PromptHistoryProvider {
    fn id(&self) -> &'static str {
        "prompt_history"
    }

    fn supports(&self, mode: CompletionMode) -> bool {
        matches!(mode, CompletionMode::LlmPlusShell | CompletionMode::Shell)
    }

    fn complete(&self, req: &CompletionRequest<'_>, matches: &mut Vec<Suggestion>) {
        if matches.len() >= MAX_MATCHES
            || is_colon_command_line(req.before_cursor)
            || (req.is_first_token && req.prefix.starts_with('/'))
            || req.prefix.chars().count() < 2
        {
            return;
        }

        let is_shell = req.mode == CompletionMode::Shell || is_shell_command_line(req.before_cursor);
        let at_full_line_pos = req.token_start == 0
            && !req.input[req.cursor_byte..].contains('\n')
            && !req.input[req.cursor_byte..].contains('\r')
            && req.input.len() == req.cursor_byte
            && !req.prefix.starts_with('/');

        if at_full_line_pos {
            let input_has_bang = req.input.trim_start().starts_with('!');
            for prompt in req.recent_prompts {
                if prompt.contains('\n') || prompt.contains('\r') {
                    continue;
                }
                let trimmed = prompt.trim_start();
                if is_shell {
                    if !trimmed.starts_with('!') {
                        continue;
                    }
                    let cand = if input_has_bang {
                        prompt.as_str()
                    } else {
                        trimmed.strip_prefix('!').unwrap_or(trimmed)
                    };
                    if let Some(rem) = cand.strip_prefix(req.input) {
                        if !rem.is_empty() {
                            push_unique(
                                matches,
                                Suggestion {
                                    full_text: cand.to_string(),
                                    insert_suffix: rem.to_string(),
                                    tier: SuggestionTier::TranscriptOrHistory,
                                    is_full_line: true,
                                },
                            );
                            if matches.len() >= MAX_MATCHES {
                                return;
                            }
                        }
                    }
                } else {
                    if trimmed.starts_with('/') || trimmed.starts_with('!') {
                        continue;
                    }
                    if let Some(rem) = prompt.strip_prefix(req.input) {
                        if !rem.is_empty() {
                            push_unique(
                                matches,
                                Suggestion {
                                    full_text: prompt.clone(),
                                    insert_suffix: rem.to_string(),
                                    tier: SuggestionTier::TranscriptOrHistory,
                                    is_full_line: true,
                                },
                            );
                            if matches.len() >= MAX_MATCHES {
                                return;
                            }
                        }
                    }
                }
            }
        }

        if is_shell || req.prefix.starts_with('@') || req.history_words.is_empty() {
            return;
        }

        for cand in req.history_words {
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

        for cand in req.history_words {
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
