pub mod cache;
pub mod context;
pub mod dictionary;
pub mod host;
pub mod path_util;
pub mod provider;
pub mod spi;

#[cfg(test)]
mod tests;

pub use cache::{hash_bytes, AutocompleteCache, PopupCacheKey};
pub use context::{extract_history_words, extract_transcript_identifiers};
pub use dictionary::COMMON_WORDS;
pub use host::{extract_active_token, is_token_char, AutocompleteHost, ExtractedToken};
pub use path_util::expand_tilde_with_home;
pub use provider::{compute_completions, AutocompleteFactory};
pub use spi::{
    ActiveCompletion, AutocompleteContext, BorrowedAutocompleteContext, CompletionMode,
    CompletionProvider, CompletionRequest, PopupCandidate, Suggestion, SuggestionTier,
    MAX_MATCHES,
};
