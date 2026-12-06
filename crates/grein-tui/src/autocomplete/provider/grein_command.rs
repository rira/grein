use std::borrow::Cow;

use crate::autocomplete::spi::{
    is_colon_command_line, push_unique, strip_prefix_ci, CompletionMode, CompletionProvider,
    CompletionRequest, Suggestion, SuggestionTier, MAX_MATCHES,
};

pub struct GreinCommandProvider;

fn is_worktree_command_args(before_cursor: &str) -> bool {
    if before_cursor.contains('\n') || before_cursor.contains('\r') {
        return false;
    }
    let trimmed = before_cursor.trim_start();
    trimmed
        .get(..5)
        .is_some_and(|p| p.eq_ignore_ascii_case("/:wt "))
        || trimmed
            .get(..11)
            .is_some_and(|p| p.eq_ignore_ascii_case("/:worktree "))
}

fn is_colon_command_arg_pos(before_cursor: &str) -> bool {
    if !is_colon_command_line(before_cursor) {
        return false;
    }
    before_cursor
        .trim_start()
        .split_once(char::is_whitespace)
        .is_some_and(|(cmd, _)| cmd.len() > 2)
}

impl CompletionProvider for GreinCommandProvider {
    fn id(&self) -> &'static str {
        "grein_command"
    }

    fn supports(&self, mode: CompletionMode) -> bool {
        matches!(
            mode,
            CompletionMode::GreinCommand | CompletionMode::LlmPlusShell
        )
    }

    fn complete(&self, req: &CompletionRequest<'_>, matches: &mut Vec<Suggestion>) {
        if matches.len() >= MAX_MATCHES || !is_colon_command_line(req.before_cursor) {
            return;
        }
        if is_worktree_command_args(req.before_cursor) {
            return;
        }

        if is_colon_command_arg_pos(req.before_cursor) {
            if req.prefix.is_empty() {
                return;
            }
            for cand in req.command_arg_candidates {
                if let Some(rem) = cand.strip_prefix(req.prefix) {
                    push_unique(
                        matches,
                        Suggestion {
                            full_text: cand.clone(),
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
            for cand in req.command_arg_candidates {
                if let Some(rem) = strip_prefix_ci(cand, req.prefix) {
                    push_unique(
                        matches,
                        Suggestion {
                            full_text: cand.clone(),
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
            return;
        }

        if !req.is_first_token || !req.prefix.starts_with("/:") {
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
