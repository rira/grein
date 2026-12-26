use crossterm::event::KeyModifiers;
use ratatui::layout::Position;

use crate::markdown::LineMeta;

use super::types::{App, AppAction};

pub(super) fn line_meta_link_at(meta: &LineMeta, col: usize) -> Option<&str> {
    meta.link_at(col)
}

pub(super) fn line_meta_code_copy_at(meta: &LineMeta, col: usize) -> Option<&str> {
    meta.code_copy_at(col)
}

impl App {
    pub(super) fn is_queued_strip_hit_at(&self, pos: Position) -> bool {
        let Some(ref hit_map) = self.interaction.queued_strip_hit_map else {
            return false;
        };
        hit_map.thread_id == self.thread_store.active_thread_id && hit_map.area.contains(pos)
    }

    pub(super) fn try_queue_resolved_link_click(
        &mut self,
        url: Option<&str>,
        modifiers: KeyModifiers,
        click_count: Option<u8>,
    ) -> bool {
        if modifiers != KeyModifiers::NONE || click_count != Some(1) {
            return false;
        }
        let Some(url) = url else {
            return false;
        };
        if !crate::markdown::is_allowed_link_url(url) {
            return false;
        }
        self.pending_actions.push_back(AppAction::OpenLink {
            url: url.to_string(),
        });
        true
    }

    pub(super) fn maybe_queue_link_click(
        &mut self,
        meta: &[LineMeta],
        content_pos: (usize, usize),
        modifiers: KeyModifiers,
        click_count: Option<u8>,
    ) -> bool {
        let resolved = meta
            .get(content_pos.0)
            .and_then(|line_meta| line_meta_link_at(line_meta, content_pos.1))
            .map(str::to_string);
        self.try_queue_resolved_link_click(resolved.as_deref(), modifiers, click_count)
    }

    pub(super) fn try_copy_resolved_code_block(
        &mut self,
        code: Option<&str>,
        modifiers: KeyModifiers,
        click_count: Option<u8>,
    ) -> bool {
        if modifiers != KeyModifiers::NONE || click_count != Some(1) {
            return false;
        }
        let Some(code) = code.filter(|c| !c.is_empty()) else {
            return false;
        };
        self.finish_copy_to_clipboard("code block", code.to_string());
        true
    }

    pub(super) fn maybe_copy_code_block_click(
        &mut self,
        meta: &[LineMeta],
        content_pos: (usize, usize),
        modifiers: KeyModifiers,
        click_count: Option<u8>,
    ) -> bool {
        let resolved = meta
            .get(content_pos.0)
            .and_then(|line_meta| line_meta_code_copy_at(line_meta, content_pos.1))
            .map(str::to_string);
        self.try_copy_resolved_code_block(resolved.as_deref(), modifiers, click_count)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::render::{QueuedStripHitMap, QueuedStripItemHit};
    use ratatui::layout::Rect;

    #[test]
    fn resolved_link_click_requires_plain_single_click_without_modifiers() {
        let mut app = App::new();

        assert!(app.try_queue_resolved_link_click(
            Some("https://example.com"),
            KeyModifiers::NONE,
            Some(1),
        ));
        assert_eq!(
            app.pending_actions.pop_front(),
            Some(AppAction::OpenLink {
                url: "https://example.com".to_string(),
            })
        );

        for bad_mod in [
            KeyModifiers::SHIFT,
            KeyModifiers::ALT,
            KeyModifiers::CONTROL,
        ] {
            assert!(!app.try_queue_resolved_link_click(
                Some("https://example.com"),
                bad_mod,
                Some(1),
            ));
        }
        for bad_count in [None, Some(0), Some(2), Some(3)] {
            assert!(!app.try_queue_resolved_link_click(
                Some("https://example.com"),
                KeyModifiers::NONE,
                bad_count,
            ));
        }
        assert!(!app.try_queue_resolved_link_click(None, KeyModifiers::NONE, Some(1)));
        assert!(!app.try_queue_resolved_link_click(
            Some("file:///etc/passwd"),
            KeyModifiers::NONE,
            Some(1),
        ));
        assert!(app.pending_actions.is_empty());
    }

    #[test]
    fn queued_strip_hit_guard_matches_active_thread_area() {
        let mut app = App::new();
        app.thread_store.active_thread_id = "t-1".to_string();
        app.interaction.queued_strip_hit_map = Some(QueuedStripHitMap {
            thread_id: "t-1".to_string(),
            area: Rect::new(10, 5, 20, 2),
            items: vec![QueuedStripItemHit {
                queue_id: "q-1".to_string(),
                rect: Rect::new(11, 5, 8, 1),
            }],
            resume_rect: None,
        });

        assert!(app.is_queued_strip_hit_at(Position::new(12, 5)));
        assert!(!app.is_queued_strip_hit_at(Position::new(12, 4)));

        app.thread_store.active_thread_id = "t-2".to_string();
        assert!(!app.is_queued_strip_hit_at(Position::new(12, 5)));
    }

    #[test]
    fn code_block_copy_click_requires_plain_single_click_and_matches_range() {
        use crate::app::TuiServices;
        use crate::clipboard::ClipboardPort;
        use crate::markdown::CodeCopyTarget;
        use std::sync::{Arc, Mutex};

        #[derive(Default)]
        struct RecordingClipboard(Mutex<Vec<String>>);
        impl ClipboardPort for RecordingClipboard {
            fn copy(&self, text: &str) -> Result<String, String> {
                self.0.lock().unwrap().push(text.to_string());
                Ok("test".to_string())
            }
            fn read_clipboard(&self) -> Result<String, String> {
                Ok(String::new())
            }
            fn read_primary(&self) -> Result<String, String> {
                Ok(String::new())
            }
        }

        let clip = Arc::new(RecordingClipboard::default());
        let services =
            TuiServices::default().with_clipboard(Arc::clone(&clip) as Arc<dyn ClipboardPort>);
        let mut app = App::with_services(services);
        let meta = vec![LineMeta {
            is_fence_chrome: true,
            code_copy: Some(CodeCopyTarget {
                start_col: 10,
                end_col: 12,
                text: Arc::from("let x = 1;"),
            }),
            ..LineMeta::default()
        }];

        for bad_mod in [
            KeyModifiers::SHIFT,
            KeyModifiers::ALT,
            KeyModifiers::CONTROL,
        ] {
            assert!(!app.maybe_copy_code_block_click(&meta, (0, 10), bad_mod, Some(1)));
        }
        for bad_count in [None, Some(0), Some(2), Some(3)] {
            assert!(!app.maybe_copy_code_block_click(
                &meta,
                (0, 10),
                KeyModifiers::NONE,
                bad_count,
            ));
        }
        assert!(!app.maybe_copy_code_block_click(&meta, (0, 9), KeyModifiers::NONE, Some(1)));
        assert!(!app.maybe_copy_code_block_click(&meta, (0, 12), KeyModifiers::NONE, Some(1)));
        assert!(!app.maybe_copy_code_block_click(&meta, (1, 10), KeyModifiers::NONE, Some(1)));
        assert!(app.interaction.last_copied_text.is_none());
        assert!(clip.0.lock().unwrap().is_empty());

        assert!(app.maybe_copy_code_block_click(&meta, (0, 10), KeyModifiers::NONE, Some(1)));
        assert_eq!(
            app.interaction.last_copied_text.as_deref(),
            Some("let x = 1;")
        );
        assert_eq!(clip.0.lock().unwrap().as_slice(), &["let x = 1;"]);
    }
}
