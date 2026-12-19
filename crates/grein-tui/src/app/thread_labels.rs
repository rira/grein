use unicode_width::UnicodeWidthStr;

use crate::engine_port::ThreadMeta;

use super::threads::thread_display_parts_with_home;
use super::types::{App, ThreadDisplayParts, ThreadItem};

impl App {
    pub fn display_parts_for_elided(
        &self,
        thread_id: &str,
        fallback_title: &str,
        elide_sidebar: bool,
    ) -> ThreadDisplayParts {
        let home = std::env::var_os("HOME");
        let home_str = home.as_deref().and_then(|h| h.to_str());
        self.display_parts_for_with_home(thread_id, fallback_title, home_str, elide_sidebar)
    }

    pub fn display_parts_for_item_with_home(
        &self,
        item: &ThreadItem,
        home_dir: Option<&str>,
        elide_sidebar: bool,
    ) -> ThreadDisplayParts {
        let thread_id = item.id.as_str();
        let pty_cwd = self
            .thread_store
            .pty_screens
            .get(thread_id)
            .and_then(|s| s.cwd.as_deref());
        let meta = self.thread_store.thread_meta.get(thread_id);
        match (meta, pty_cwd) {
            (Some(m), Some(cwd)) if m.cwd.as_deref().is_none_or(|c| c.trim().is_empty()) => {
                let mut patched = m.clone();
                patched.cwd = Some(cwd.to_string());
                thread_display_parts_with_home(item, Some(&patched), home_dir, elide_sidebar)
            }
            (Some(m), _) => {
                thread_display_parts_with_home(item, Some(m), home_dir, elide_sidebar)
            }
            (None, Some(cwd))
                if item.title.trim() == "Terminal" || item.title.trim().is_empty() =>
            {
                let synth = ThreadMeta {
                    thread_id: thread_id.to_string(),
                    parent_thread_id: None,
                    inherited_turn_count: 0,
                    merged: false,
                    kind: grein_core::ThreadKind::Terminal,
                    cwd: Some(cwd.to_string()),
                    git_branch: None,
                    git_remote: None,
                    git_dirty: 0,
                    custom_name: None,
                    agent_provider: None,
                    workspace_root: None,
                    ..ThreadMeta::default()
                };
                thread_display_parts_with_home(item, Some(&synth), home_dir, elide_sidebar)
            }
            (None, _) => thread_display_parts_with_home(item, None, home_dir, elide_sidebar),
        }
    }

    pub fn display_parts_for_with_home(
        &self,
        thread_id: &str,
        fallback_title: &str,
        home_dir: Option<&str>,
        elide_sidebar: bool,
    ) -> ThreadDisplayParts {
        if let Some(item) = self.thread_store.threads.iter().find(|t| t.id == thread_id) {
            self.display_parts_for_item_with_home(item, home_dir, elide_sidebar)
        } else {
            let synth_item = ThreadItem {
                id: thread_id.to_string(),
                title: fallback_title.to_string(),
                custom_name: None,
                anchors: Vec::new(),
            };
            self.display_parts_for_item_with_home(&synth_item, home_dir, elide_sidebar)
        }
    }

    pub fn display_title_for_with_home(
        &self,
        thread_id: &str,
        fallback_title: &str,
        home_dir: Option<&str>,
    ) -> String {
        let parts = self.display_parts_for_with_home(thread_id, fallback_title, home_dir, true);
        let is_terminal = self.is_terminal_thread(thread_id);
        parts.combined(is_terminal)
    }

    pub fn display_title_for_item_with_home(
        &self,
        item: &ThreadItem,
        home_dir: Option<&str>,
    ) -> String {
        let parts = self.display_parts_for_item_with_home(item, home_dir, true);
        let is_terminal = self.is_terminal_thread(&item.id);
        parts.combined(is_terminal)
    }

    pub fn sidebar_row_label_width_with_home(
        &self,
        item: &ThreadItem,
        depth: usize,
        home_dir: Option<&str>,
    ) -> usize {
        let is_terminal = self.is_terminal_thread(&item.id);
        let is_group = self.is_group_thread(&item.id);
        if !is_terminal && !is_group && depth == 0 {
            let parts = self.display_parts_for_item_with_home(item, home_dir, true);
            let labels = super::workspace_label::compute_root_agent_sidebar_labels(
                &parts,
                self.thread_store.thread_meta.get(&item.id),
                depth,
                home_dir,
            );
            labels.primary.width()
                + labels
                    .secondary_title
                    .as_deref()
                    .map_or(0, UnicodeWidthStr::width)
                + labels
                    .workspace_suffix
                    .as_deref()
                    .map_or(0, UnicodeWidthStr::width)
        } else {
            self.display_title_for_item_with_home(item, home_dir)
                .width()
        }
    }

    pub fn display_title_for(&self, thread_id: &str, fallback_title: &str) -> String {
        let home = std::env::var_os("HOME");
        let home_str = home.as_deref().and_then(|h| h.to_str());
        self.display_title_for_with_home(thread_id, fallback_title, home_str)
    }
}
