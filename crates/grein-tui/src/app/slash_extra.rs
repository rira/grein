use std::path::PathBuf;

use super::parse_term_cwd;
use super::super::types::{App, AppAction};

fn expand_tilde_path(raw: &str) -> String {
    if raw == "~" || raw.starts_with("~/") {
        if let Some(home) = std::env::var_os("HOME").filter(|h| !h.is_empty()) {
            let home_path = PathBuf::from(home);
            let joined = if raw == "~" {
                home_path
            } else {
                home_path.join(raw.trim_start_matches("~/"))
            };
            return joined.to_string_lossy().into_owned();
        }
    }
    raw.to_string()
}

impl App {
    pub(super) fn execute_clear_command(&mut self, from_palette: bool) {
        let target_id = if from_palette {
            self.selected_or_active_thread_id()
        } else {
            self.active_thread_id.clone()
        };
        if self.is_group_thread(&target_id) {
            self.status_notice = Some("Group folders do not have a session to clear".to_string());
            return;
        }
        if self.is_terminal_thread(&target_id) {
            self.status_notice = Some("Shell terminals do not support /clear".to_string());
            return;
        }

        if target_id == self.active_thread_id {
            self.clear_pane_selection();
            self.active_transcript_md.clear();
            self.pending_attachments.clear();
        }
        self.thread_pending_attachments.remove(&target_id);
        self.thread_transcripts.remove(&target_id);
        self.thread_blocks.remove(&target_id);
        self.thread_blocks_synced_md.remove(&target_id);
        self.thread_plans.remove(&target_id);
        self.thread_plan_collapsed.remove(&target_id);
        self.thread_context_usage.remove(&target_id);
        self.thread_thoughts.remove(&target_id);
        self.thread_active_tool.remove(&target_id);
        self.thread_active_tools.remove(&target_id);
        self.streaming_assistant_threads.remove(&target_id);
        self.thread_turn_started_ms.remove(&target_id);
        self.thread_agent_meta.remove(&target_id);
        self.thread_config_options.remove(&target_id);
        self.thread_commands.remove(&target_id);
        self.thread_statuses
            .insert(target_id.clone(), "idle".to_string());
        self.transcript_viewport_mut(&target_id).scroll_to_bottom();

        if target_id == self.active_thread_id {
            self.sync_anchors();
        } else {
            if let Some(thread) = self.threads.iter_mut().find(|t| t.id == target_id) {
                thread.anchors.clear();
            }
            crate::runner::rebuild_tree_nodes(self);
        }

        self.status_notice = Some("Cleared session & transcript".to_string());
        self.pending_actions
            .push_back(AppAction::ResetThreadSession {
                thread_id: target_id,
            });
    }

    pub(super) fn execute_cd_command(&mut self, rest: &str, from_palette: bool) {
        let target_id = if from_palette {
            self.selected_or_active_thread_id()
        } else {
            self.active_thread_id.clone()
        };
        if self.is_group_thread(&target_id) {
            self.status_notice =
                Some("Group folders do not have a working directory".to_string());
            return;
        }
        let Some(raw_path) = parse_term_cwd(rest) else {
            if let Some(cur) = self
                .thread_meta
                .get(&target_id)
                .and_then(|m| m.cwd.as_deref())
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                self.status_notice = Some(format!("Current directory: {cur} (usage: /:cd <path>)"));
            } else {
                self.status_notice = Some("Usage: /:cd <path> (e.g. /:cd ~/projects)".to_string());
            }
            return;
        };

        let path = expand_tilde_path(&raw_path);
        self.status_notice = Some(format!("Changing directory to {path}..."));
        self.pending_actions.push_back(AppAction::SetThreadCwd {
            thread_id: target_id,
            path,
        });
    }
}
