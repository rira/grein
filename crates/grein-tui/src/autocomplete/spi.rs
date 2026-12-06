use std::ffi::OsStr;
use std::path::Path;

pub const MAX_MATCHES: usize = 12;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CompletionMode {
    LlmPlusShell,
    Shell,
    GreinCommand,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum SuggestionTier {
    SlashOrWorkspace,
    TranscriptOrHistory,
    DictionaryWord,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Suggestion {
    pub full_text: String,
    pub insert_suffix: String,
    pub tier: SuggestionTier,
    pub is_full_line: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PopupCandidate {
    pub command: String,
    pub arg_hint: &'static str,
    pub description: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AutocompleteContext {
    pub slash_commands: Vec<String>,
    pub command_arg_candidates: Vec<String>,
    pub workspace_files: Vec<String>,
    pub git_branches: Vec<String>,
    pub transcript_tokens: Vec<String>,
    pub recent_prompts: Vec<String>,
    pub history_words: Vec<String>,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct BorrowedAutocompleteContext<'a> {
    pub cwd: Option<&'a Path>,
    pub home: Option<&'a Path>,
    pub path_env: Option<&'a OsStr>,
    pub slash_commands: &'a [String],
    pub command_arg_candidates: &'a [String],
    pub workspace_files: &'a [String],
    pub git_branches: &'a [String],
    pub transcript_tokens: &'a [String],
    pub recent_prompts: &'a [String],
    pub history_words: &'a [String],
}

#[derive(Debug, Clone, Copy)]
pub struct CompletionRequest<'a> {
    pub mode: CompletionMode,
    pub input: &'a str,
    pub cursor_byte: usize,
    pub token_start: usize,
    pub token_end: usize,
    pub prefix: &'a str,
    pub before_cursor: &'a str,
    pub is_first_token: bool,
    pub cwd: Option<&'a Path>,
    pub home: Option<&'a Path>,
    pub path_env: Option<&'a OsStr>,
    pub slash_commands: &'a [String],
    pub command_arg_candidates: &'a [String],
    pub workspace_files: &'a [String],
    pub git_branches: &'a [String],
    pub transcript_tokens: &'a [String],
    pub recent_prompts: &'a [String],
    pub history_words: &'a [String],
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActiveCompletion {
    pub token_start: usize,
    pub token_end: usize,
    pub prefix: String,
    pub matches: Vec<Suggestion>,
    pub selected_idx: usize,
}

impl ActiveCompletion {
    #[must_use]
    pub fn active(&self) -> Option<&Suggestion> {
        self.matches.get(self.selected_idx)
    }

    pub fn step_next(&mut self) {
        if !self.matches.is_empty() {
            self.selected_idx = (self.selected_idx + 1) % self.matches.len();
        }
    }

    pub fn step_prev(&mut self) {
        if !self.matches.is_empty() {
            self.selected_idx = if self.selected_idx == 0 {
                self.matches.len() - 1
            } else {
                self.selected_idx - 1
            };
        }
    }
}

pub trait CompletionProvider: Send + Sync {
    fn id(&self) -> &'static str;
    fn supports(&self, mode: CompletionMode) -> bool;
    fn complete(&self, req: &CompletionRequest<'_>, matches: &mut Vec<Suggestion>);
}

#[must_use]
pub fn is_colon_command_line(before_cursor: &str) -> bool {
    !before_cursor.contains('\n')
        && !before_cursor.contains('\r')
        && before_cursor.trim_start().starts_with("/:")
}

#[must_use]
pub fn is_shell_command_line(before_cursor: &str) -> bool {
    !before_cursor.contains('\n')
        && !before_cursor.contains('\r')
        && before_cursor.trim_start().starts_with('!')
}

pub fn push_unique(matches: &mut Vec<Suggestion>, suggestion: Suggestion) {
    if matches.len() >= MAX_MATCHES || suggestion.insert_suffix.is_empty() {
        return;
    }
    if !matches.iter().any(|m| m.full_text == suggestion.full_text) {
        matches.push(suggestion);
    }
}

#[must_use]
pub fn strip_prefix_ci<'a>(candidate: &'a str, prefix: &str) -> Option<&'a str> {
    if candidate.is_ascii() && prefix.is_ascii() {
        if candidate.len() <= prefix.len() {
            return None;
        }
        let head = &candidate.as_bytes()[..prefix.len()];
        if head.eq_ignore_ascii_case(prefix.as_bytes()) {
            return Some(&candidate[prefix.len()..]);
        }
        return None;
    }

    let mut cand_chars = candidate.chars();
    for p_ch in prefix.chars() {
        let c_ch = cand_chars.next()?;
        if !c_ch.to_lowercase().eq(p_ch.to_lowercase()) {
            return None;
        }
    }
    let rem = cand_chars.as_str();
    (!rem.is_empty()).then_some(rem)
}
