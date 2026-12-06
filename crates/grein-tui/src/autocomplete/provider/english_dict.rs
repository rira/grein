use crate::autocomplete::dictionary::COMMON_WORDS;
use crate::autocomplete::spi::{
    is_colon_command_line, is_shell_command_line, push_unique, CompletionMode, CompletionProvider,
    CompletionRequest, Suggestion, SuggestionTier, MAX_MATCHES,
};

pub struct EnglishDictionaryProvider;

impl CompletionProvider for EnglishDictionaryProvider {
    fn id(&self) -> &'static str {
        "english_dict"
    }

    fn supports(&self, mode: CompletionMode) -> bool {
        mode == CompletionMode::LlmPlusShell
    }

    fn complete(&self, req: &CompletionRequest<'_>, matches: &mut Vec<Suggestion>) {
        if matches.len() >= MAX_MATCHES
            || is_colon_command_line(req.before_cursor)
            || is_shell_command_line(req.before_cursor)
            || req.prefix.len() < 3
            || !req.prefix.bytes().all(|b| b.is_ascii_alphabetic())
        {
            return;
        }

        let lower_prefix = req.prefix.to_ascii_lowercase();
        let first_upper = req
            .prefix
            .as_bytes()
            .first()
            .is_some_and(u8::is_ascii_uppercase);
        let all_upper = req.prefix.bytes().all(|b| b.is_ascii_uppercase());
        let rest_lower = req
            .prefix
            .as_bytes()
            .get(1..)
            .is_none_or(|rest| rest.iter().all(u8::is_ascii_lowercase));

        let start = COMMON_WORDS.partition_point(|&w| w < lower_prefix.as_str());
        for &word in &COMMON_WORDS[start..] {
            let Some(rem) = word.strip_prefix(lower_prefix.as_str()) else {
                break;
            };
            if rem.is_empty() {
                continue;
            }
            let (full_text, insert_suffix) = if all_upper {
                (word.to_ascii_uppercase(), rem.to_ascii_uppercase())
            } else if first_upper && rest_lower {
                let first = word[..1].to_ascii_uppercase();
                (format!("{first}{}", &word[1..]), rem.to_string())
            } else if first_upper {
                (format!("{}{rem}", req.prefix), rem.to_string())
            } else {
                (word.to_string(), rem.to_string())
            };

            push_unique(
                matches,
                Suggestion {
                    full_text,
                    insert_suffix,
                    tier: SuggestionTier::DictionaryWord,
                    is_full_line: false,
                },
            );

            if matches.len() >= MAX_MATCHES {
                break;
            }
        }
    }
}
