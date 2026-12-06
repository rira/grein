use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::sync::Mutex;

use crate::search::clamp_char_boundary;

use super::context::extract_transcript_identifiers;
use super::spi::PopupCandidate;

const TRANSCRIPT_SCAN_WINDOW_BYTES: usize = 256 * 1024;
const TRANSCRIPT_HASH_TAIL_BYTES: usize = 4096;
const TRANSCRIPT_MAX_TOKENS: usize = 200;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PopupCacheKey {
    pub input: String,
    pub cursor_position: usize,
    pub thread_id: String,
    pub commands_fingerprint: u64,
    pub cwd: Option<String>,
    pub recent_prompts_fingerprint: u64,
    pub env_fingerprint: u64,
}

#[derive(Debug, Clone, Default)]
struct TranscriptTokenCache {
    thread_id: String,
    transcript_len: usize,
    tail_hash: u64,
    tokens: Vec<String>,
    populated: bool,
}

#[derive(Debug, Clone, Default)]
struct PopupListCache {
    key: Option<PopupCacheKey>,
    candidates: Vec<PopupCandidate>,
}

#[derive(Debug, Clone, Default)]
struct AutocompleteCacheInner {
    transcript: TranscriptTokenCache,
    popup: PopupListCache,
    transcript_scan_count: usize,
    popup_compute_count: usize,
}

#[derive(Debug, Default)]
pub struct AutocompleteCache {
    inner: Mutex<AutocompleteCacheInner>,
}

impl Clone for AutocompleteCache {
    fn clone(&self) -> Self {
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        Self {
            inner: Mutex::new(guard.clone()),
        }
    }
}

impl PartialEq for AutocompleteCache {
    fn eq(&self, _other: &Self) -> bool {
        true
    }
}

impl Eq for AutocompleteCache {}

#[must_use]
pub fn hash_bytes(bytes: &[u8]) -> u64 {
    let mut hasher = DefaultHasher::new();
    bytes.hash(&mut hasher);
    hasher.finish()
}

#[must_use]
pub fn hash_transcript_tail(text: &str) -> u64 {
    let bytes = text.as_bytes();
    let tail_start = bytes.len().saturating_sub(TRANSCRIPT_HASH_TAIL_BYTES);
    let mut hasher = DefaultHasher::new();
    bytes.len().hash(&mut hasher);
    bytes[tail_start..].hash(&mut hasher);
    hasher.finish()
}

impl AutocompleteCache {
    pub fn transcript_tokens(&mut self, thread_id: &str, transcript_text: &str) -> Vec<String> {
        let inner = self.inner.get_mut().unwrap_or_else(|e| e.into_inner());
        Self::ensure_transcript_tokens(inner, thread_id, transcript_text).to_vec()
    }

    pub fn transcript_tokens_with<R>(
        &mut self,
        thread_id: &str,
        transcript_text: &str,
        f: impl FnOnce(&[String]) -> R,
    ) -> R {
        let inner = self.inner.get_mut().unwrap_or_else(|e| e.into_inner());
        let tokens = Self::ensure_transcript_tokens(inner, thread_id, transcript_text);
        f(tokens)
    }

    fn ensure_transcript_tokens<'a>(
        inner: &'a mut AutocompleteCacheInner,
        thread_id: &str,
        transcript_text: &str,
    ) -> &'a [String] {
        if transcript_text.is_empty() {
            inner.transcript.thread_id.clear();
            inner.transcript.transcript_len = 0;
            inner.transcript.tail_hash = 0;
            inner.transcript.tokens.clear();
            inner.transcript.populated = true;
            return &inner.transcript.tokens;
        }

        let len = transcript_text.len();
        let tail_hash = hash_transcript_tail(transcript_text);
        let cache_hit = inner.transcript.populated
            && inner.transcript.thread_id == thread_id
            && inner.transcript.transcript_len == len
            && inner.transcript.tail_hash == tail_hash;

        if !cache_hit {
            let slice = if len > TRANSCRIPT_SCAN_WINDOW_BYTES {
                let start = clamp_char_boundary(
                    transcript_text,
                    len.saturating_sub(TRANSCRIPT_SCAN_WINDOW_BYTES),
                );
                &transcript_text[start..]
            } else {
                transcript_text
            };
            inner.transcript.tokens =
                extract_transcript_identifiers(&[slice], TRANSCRIPT_MAX_TOKENS);
            inner.transcript.thread_id.clear();
            inner.transcript.thread_id.push_str(thread_id);
            inner.transcript.transcript_len = len;
            inner.transcript.tail_hash = tail_hash;
            inner.transcript.populated = true;
            inner.transcript_scan_count += 1;
        }

        &inner.transcript.tokens
    }

    pub fn get_or_compute_popup(
        &self,
        key: PopupCacheKey,
        compute: impl FnOnce() -> Vec<PopupCandidate>,
    ) -> Vec<PopupCandidate> {
        {
            let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if guard.popup.key.as_ref() == Some(&key) {
                return guard.popup.candidates.clone();
            }
        }
        let candidates = compute();
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard.popup.key = Some(key);
        guard.popup.candidates = candidates.clone();
        guard.popup_compute_count += 1;
        candidates
    }

    #[must_use]
    pub fn transcript_scan_count(&self) -> usize {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .transcript_scan_count
    }

    #[must_use]
    pub fn popup_compute_count(&self) -> usize {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .popup_compute_count
    }
}
