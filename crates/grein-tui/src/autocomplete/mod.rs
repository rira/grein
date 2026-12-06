pub mod cache;
pub mod context;
pub mod dictionary;
pub mod host;
pub mod provider;
pub mod spi;

#[cfg(test)]
mod tests;

pub use cache::{hash_bytes, AutocompleteCache, PopupCacheKey};
pub use context::{extract_history_words, extract_transcript_identifiers};
pub use dictionary::COMMON_WORDS;
pub use host::{extract_active_token, is_token_char, AutocompleteHost, ExtractedToken};
pub use provider::AutocompleteFactory;
pub use spi::{
    ActiveCompletion, AutocompleteContext, BorrowedAutocompleteContext, CompletionMode,
    CompletionProvider, CompletionRequest, PopupCandidate, Suggestion, SuggestionTier,
    MAX_MATCHES,
};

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
