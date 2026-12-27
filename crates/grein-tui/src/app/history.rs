use super::editing::line_end;
use super::types::App;

pub const COMPOSER_HISTORY_MAX_ENTRIES: usize = 200;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ComposerHistory {
    entries: Vec<String>,
    cursor: Option<usize>,
    stashed_draft: String,
}

impl ComposerHistory {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn entries(&self) -> &[String] {
        &self.entries
    }

    pub fn cursor(&self) -> Option<usize> {
        self.cursor
    }

    pub fn stashed_draft(&self) -> &str {
        &self.stashed_draft
    }

    pub fn is_navigating(&self) -> bool {
        self.cursor.is_some()
    }

    pub fn reset_navigation(&mut self) {
        self.cursor = None;
        self.stashed_draft.clear();
    }

    pub fn record(&mut self, entry: impl Into<String>) {
        let entry = entry.into();
        let trimmed = entry.trim();
        if trimmed.is_empty() {
            return;
        }
        let normalized = trimmed.to_string();
        self.entries.retain(|existing| existing != &normalized);
        self.entries.insert(0, normalized);
        if self.entries.len() > COMPOSER_HISTORY_MAX_ENTRIES {
            self.entries.truncate(COMPOSER_HISTORY_MAX_ENTRIES);
        }
        self.reset_navigation();
    }

    pub fn seed_from_recent(&mut self, recent: &[String]) {
        for prompt in recent {
            let trimmed = prompt.trim();
            if trimmed.is_empty() {
                continue;
            }
            if self.entries.len() >= COMPOSER_HISTORY_MAX_ENTRIES {
                break;
            }
            if !self.entries.iter().any(|existing| existing == trimmed) {
                self.entries.push(trimmed.to_string());
            }
        }
    }

    pub fn step_older(&mut self, current_draft: &str) -> Option<&str> {
        if self.entries.is_empty() {
            return None;
        }
        let next_idx = match self.cursor {
            None => {
                self.stashed_draft = current_draft.to_string();
                0
            }
            Some(idx) if idx + 1 < self.entries.len() => idx + 1,
            Some(_) => return None,
        };
        self.cursor = Some(next_idx);
        self.entries.get(next_idx).map(String::as_str)
    }

    pub fn step_newer(&mut self) -> Option<String> {
        match self.cursor {
            None => None,
            Some(0) => {
                self.cursor = None;
                Some(std::mem::take(&mut self.stashed_draft))
            }
            Some(idx) => {
                let next_idx = idx - 1;
                self.cursor = Some(next_idx);
                self.entries.get(next_idx).cloned()
            }
        }
    }
}

impl App {
    pub fn recall_composer_history(&mut self, older: bool) -> bool {
        if older {
            let Some(recalled) = self
                .composer
                .composer_history
                .step_older(&self.composer.input_buffer)
                .map(str::to_string)
            else {
                return false;
            };
            self.composer.input_buffer = recalled;
            self.composer.cursor_position = line_end(&self.composer.input_buffer, 0);
            true
        } else {
            let Some(recalled) = self.composer.composer_history.step_newer() else {
                return false;
            };
            self.composer.input_buffer = recalled;
            self.composer.cursor_position = self.composer.input_buffer.len();
            true
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn record_dedups_trims_and_caps_at_max() {
        let mut hist = ComposerHistory::new();
        hist.record("   ");
        assert!(hist.entries().is_empty());

        for i in 0..205 {
            hist.record(format!("prompt-{i}"));
        }
        assert_eq!(hist.entries().len(), COMPOSER_HISTORY_MAX_ENTRIES);
        assert_eq!(hist.entries()[0], "prompt-204");
        assert_eq!(hist.entries()[199], "prompt-5");

        hist.record("prompt-5");
        assert_eq!(hist.entries().len(), COMPOSER_HISTORY_MAX_ENTRIES);
        assert_eq!(hist.entries()[0], "prompt-5");
        assert_eq!(hist.entries()[1], "prompt-204");
    }

    #[test]
    fn step_older_and_newer_stashes_and_restores_draft() {
        let mut hist = ComposerHistory::new();
        assert_eq!(hist.step_older("draft"), None);
        assert_eq!(hist.step_newer(), None);

        hist.record("first");
        hist.record("second");

        assert_eq!(hist.step_older("unsent draft"), Some("second"));
        assert_eq!(hist.cursor(), Some(0));
        assert_eq!(hist.stashed_draft(), "unsent draft");

        assert_eq!(hist.step_older("ignored"), Some("first"));
        assert_eq!(hist.cursor(), Some(1));

        // At oldest entry, stepping older is a no-op
        assert_eq!(hist.step_older("ignored"), None);
        assert_eq!(hist.cursor(), Some(1));

        assert_eq!(hist.step_newer().as_deref(), Some("second"));
        assert_eq!(hist.cursor(), Some(0));

        assert_eq!(hist.step_newer().as_deref(), Some("unsent draft"));
        assert_eq!(hist.cursor(), None);
        assert_eq!(hist.stashed_draft(), "");
        assert_eq!(hist.step_newer(), None);
    }

    #[test]
    fn seed_from_recent_merges_behind_in_session_entries_without_moving_cursor() {
        let mut hist = ComposerHistory::new();
        hist.record("/:help");
        hist.record("!ls -la");
        assert_eq!(hist.step_older("draft"), Some("!ls -la"));
        assert_eq!(hist.cursor(), Some(0));

        hist.seed_from_recent(&[
            "db newest".to_string(),
            "!ls -la".to_string(),
            "   ".to_string(),
            "db older".to_string(),
        ]);

        assert_eq!(
            hist.entries(),
            &["!ls -la", "/:help", "db newest", "db older"]
        );
        assert_eq!(hist.cursor(), Some(0));
        assert_eq!(hist.stashed_draft(), "draft");
    }

    #[test]
    fn recall_composer_history_positions_cursor_for_multiline_entries() {
        let mut app = App::new();
        app.composer.composer_history.record("alpha\nbeta");
        app.composer.composer_history.record("single");
        app.composer.input_buffer = "my draft".to_string();
        app.composer.cursor_position = 3;

        assert!(app.recall_composer_history(true));
        assert_eq!(app.composer.input_buffer, "single");
        assert_eq!(app.composer.cursor_position, "single".len());

        assert!(app.recall_composer_history(true));
        assert_eq!(app.composer.input_buffer, "alpha\nbeta");
        assert_eq!(app.composer.cursor_position, 5);

        assert!(app.recall_composer_history(false));
        assert_eq!(app.composer.input_buffer, "single");
        assert_eq!(app.composer.cursor_position, "single".len());

        assert!(app.recall_composer_history(false));
        assert_eq!(app.composer.input_buffer, "my draft");
        assert_eq!(app.composer.cursor_position, "my draft".len());
    }
}
