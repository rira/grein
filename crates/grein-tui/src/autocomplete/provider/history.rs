use crate::autocomplete::spi::{
    is_colon_command_line, is_shell_command_line, push_unique, CompletionMode, CompletionProvider,
    CompletionRequest, Suggestion, SuggestionTier, MAX_MATCHES,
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
        let is_shell =
            req.mode == CompletionMode::Shell || is_shell_command_line(req.before_cursor);
        if !is_shell
            || is_colon_command_line(req.before_cursor)
            || (req.is_first_token && req.prefix.starts_with('/'))
            || matches.len() >= MAX_MATCHES
        {
            return;
        }

        let at_full_line_pos = !req.input.contains('\n')
            && !req.input.contains('\r')
            && req.input.len() == req.cursor_byte
            && req.before_cursor.trim_start().chars().count() >= 2
            && !req.prefix.starts_with('/');

        if !at_full_line_pos {
            return;
        }

        let input_has_bang = req.input.trim_start().starts_with('!');
        for prompt in req.recent_prompts {
            if prompt.contains('\n') || prompt.contains('\r') {
                continue;
            }
            let trimmed = prompt.trim_start();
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
        }
    }
}
