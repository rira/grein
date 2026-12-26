pub mod agent_slash;
pub mod english_dict;
pub mod grein_command;
pub mod history;
pub mod shell_path;
pub mod transcript_symbol;
pub mod workspace_fs;

use std::ffi::OsStr;
use std::path::Path;
use std::sync::Arc;

use crate::autocomplete::host::AutocompleteHost;
use crate::autocomplete::spi::{
    ActiveCompletion, AutocompleteContext, CompletionMode, CompletionProvider, PopupCandidate,
};

use self::agent_slash::AgentSlashProvider;
use self::english_dict::EnglishDictionaryProvider;
use self::grein_command::GreinCommandProvider;
use self::history::PromptHistoryProvider;
use self::shell_path::ShellPathProvider;
use self::transcript_symbol::TranscriptSymbolProvider;
use self::workspace_fs::WorkspaceAndFsProvider;

pub struct AutocompleteFactory;

impl AutocompleteFactory {
    #[must_use]
    pub fn for_mode(mode: CompletionMode) -> AutocompleteHost {
        let providers: Vec<Arc<dyn CompletionProvider>> = match mode {
            CompletionMode::GreinCommand => vec![Arc::new(GreinCommandProvider)],
            CompletionMode::Shell => {
                vec![
                    Arc::new(ShellPathProvider),
                    Arc::new(PromptHistoryProvider),
                ]
            }
            CompletionMode::LlmPlusShell => vec![
                Arc::new(GreinCommandProvider),
                Arc::new(AgentSlashProvider),
                Arc::new(ShellPathProvider),
                Arc::new(WorkspaceAndFsProvider),
                Arc::new(PromptHistoryProvider),
                Arc::new(TranscriptSymbolProvider),
                Arc::new(EnglishDictionaryProvider),
            ],
        };
        AutocompleteHost::new(providers)
    }

    #[must_use]
    pub fn default_host() -> AutocompleteHost {
        Self::for_mode(CompletionMode::LlmPlusShell)
    }

    #[must_use]
    pub fn shell_popup_candidates(
        input: &str,
        cursor: usize,
        cwd: Option<&Path>,
        home: Option<&Path>,
        path_env: Option<&OsStr>,
        recent_prompts: &[String],
    ) -> Vec<PopupCandidate> {
        ShellPathProvider::popup_candidates(input, cursor, cwd, home, path_env, recent_prompts)
    }
}

#[must_use]
pub fn compute_completions(
    input: &str,
    cursor: usize,
    ctx: &AutocompleteContext,
) -> Option<ActiveCompletion> {
    AutocompleteFactory::for_mode(CompletionMode::LlmPlusShell).complete_from_context(
        CompletionMode::LlmPlusShell,
        input,
        cursor,
        ctx,
    )
}
