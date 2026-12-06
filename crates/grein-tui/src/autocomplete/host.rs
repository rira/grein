use std::path::PathBuf;
use std::sync::Arc;

use crate::search::clamp_char_boundary;

use super::spi::{
    ActiveCompletion, AutocompleteContext, BorrowedAutocompleteContext, CompletionMode,
    CompletionProvider, CompletionRequest, Suggestion, MAX_MATCHES,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExtractedToken<'a> {
    pub token_start: usize,
    pub token_end: usize,
    pub prefix: &'a str,
    pub before_cursor: &'a str,
    pub is_first_token: bool,
}

#[must_use]
pub fn is_token_char(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '_' | '-' | '.' | '/' | ':' | '@' | '~')
}

#[must_use]
pub fn extract_active_token(input: &str, cursor: usize) -> Option<ExtractedToken<'_>> {
    let cursor = clamp_char_boundary(input, cursor);

    if let Some(next_ch) = input[cursor..].chars().next() {
        if is_token_char(next_ch) {
            return None;
        }
    }

    let mut token_start = cursor;
    for (idx, ch) in input[..cursor].char_indices().rev() {
        if is_token_char(ch) {
            token_start = idx;
        } else {
            break;
        }
    }

    if token_start > 0 && input[..token_start].ends_with('!') {
        let before_bang = &input[..token_start - 1];
        if !before_bang.contains('\n')
            && !before_bang.contains('\r')
            && before_bang.chars().all(|c| c == ' ' || c == '\t')
        {
            token_start -= 1;
        }
    }

    let before_token = &input[..token_start];
    let is_first_token = if before_token.contains('\n') || before_token.contains('\r') {
        false
    } else {
        let trimmed = before_token.trim_start();
        trimmed.is_empty() || (trimmed.starts_with('!') && trimmed[1..].trim().is_empty())
    };

    Some(ExtractedToken {
        token_start,
        token_end: cursor,
        prefix: &input[token_start..cursor],
        before_cursor: &input[..cursor],
        is_first_token,
    })
}

pub struct AutocompleteHost {
    providers: Vec<Arc<dyn CompletionProvider>>,
}

impl AutocompleteHost {
    #[must_use]
    pub fn new(providers: Vec<Arc<dyn CompletionProvider>>) -> Self {
        Self { providers }
    }

    #[must_use]
    pub fn with_provider(mut self, provider: Arc<dyn CompletionProvider>) -> Self {
        self.providers.push(provider);
        self
    }

    #[must_use]
    pub fn providers(&self) -> &[Arc<dyn CompletionProvider>] {
        &self.providers
    }

    #[must_use]
    pub fn complete(
        &self,
        mode: CompletionMode,
        input: &str,
        cursor: usize,
        ctx: BorrowedAutocompleteContext<'_>,
    ) -> Option<ActiveCompletion> {
        let tok = extract_active_token(input, cursor)?;
        if tok.prefix.is_empty() {
            return None;
        }

        let req = CompletionRequest {
            mode,
            input,
            cursor_byte: tok.token_end,
            token_start: tok.token_start,
            token_end: tok.token_end,
            prefix: tok.prefix,
            before_cursor: tok.before_cursor,
            is_first_token: tok.is_first_token,
            cwd: ctx.cwd,
            home: ctx.home,
            path_env: ctx.path_env,
            slash_commands: ctx.slash_commands,
            command_arg_candidates: ctx.command_arg_candidates,
            workspace_files: ctx.workspace_files,
            git_branches: ctx.git_branches,
            transcript_tokens: ctx.transcript_tokens,
            recent_prompts: ctx.recent_prompts,
            history_words: ctx.history_words,
        };

        let mut matches: Vec<Suggestion> = Vec::with_capacity(MAX_MATCHES);
        for provider in &self.providers {
            if matches.len() >= MAX_MATCHES {
                break;
            }
            if provider.supports(mode) {
                provider.complete(&req, &mut matches);
            }
        }

        let mut deduped: Vec<Suggestion> = Vec::with_capacity(matches.len().min(MAX_MATCHES));
        for item in matches {
            if item.insert_suffix.is_empty() {
                continue;
            }
            if !deduped.iter().any(|m| m.full_text == item.full_text) {
                deduped.push(item);
                if deduped.len() >= MAX_MATCHES {
                    break;
                }
            }
        }

        (!deduped.is_empty()).then(|| ActiveCompletion {
            token_start: tok.token_start,
            token_end: tok.token_end,
            prefix: tok.prefix.to_string(),
            matches: deduped,
            selected_idx: 0,
        })
    }

    #[must_use]
    pub fn complete_from_context(
        &self,
        mode: CompletionMode,
        input: &str,
        cursor: usize,
        ctx: &AutocompleteContext,
    ) -> Option<ActiveCompletion> {
        let cwd = std::env::current_dir().ok();
        let home = std::env::var_os("HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from);
        let path_env = std::env::var_os("PATH");
        self.complete(
            mode,
            input,
            cursor,
            BorrowedAutocompleteContext {
                cwd: cwd.as_deref(),
                home: home.as_deref(),
                path_env: path_env.as_deref(),
                slash_commands: &ctx.slash_commands,
                command_arg_candidates: &ctx.command_arg_candidates,
                workspace_files: &ctx.workspace_files,
                git_branches: &ctx.git_branches,
                transcript_tokens: &ctx.transcript_tokens,
                recent_prompts: &ctx.recent_prompts,
                history_words: &ctx.history_words,
            },
        )
    }
}
