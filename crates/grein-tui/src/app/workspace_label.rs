use std::path::Path;

use crate::engine_port::ThreadMeta;

use super::threads::{is_generic_agent_placeholder, shorten_terminal_cwd_with_home};
use super::types::{App, ThreadDisplayParts};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SidebarAgentRowLabels {
    pub primary: String,
    pub secondary_title: Option<String>,
    pub workspace_suffix: Option<String>,
}

pub fn effective_thread_workspace_path(meta: Option<&ThreadMeta>) -> Option<&str> {
    meta.and_then(|m| {
        m.workspace_root
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| m.cwd.as_deref().map(str::trim).filter(|s| !s.is_empty()))
    })
}

pub fn root_workspace_label_with_home(
    meta: Option<&ThreadMeta>,
    home_dir: Option<&str>,
) -> Option<String> {
    meta.and_then(|m| m.git_remote.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or_else(|| {
            effective_thread_workspace_path(meta)
                .map(|p| shorten_terminal_cwd_with_home(p, home_dir))
        })
}

fn workspace_folder_basename(meta: Option<&ThreadMeta>) -> Option<&str> {
    effective_thread_workspace_path(meta)
        .and_then(|p| Path::new(p).file_name().and_then(|n| n.to_str()))
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            meta.and_then(|m| m.git_remote.as_deref())
                .and_then(|r| r.trim().rsplit('/').next())
                .map(str::trim)
                .filter(|s| !s.is_empty())
        })
}

pub fn compute_root_agent_sidebar_labels(
    parts: &ThreadDisplayParts,
    meta: Option<&ThreadMeta>,
    depth: usize,
    home_dir: Option<&str>,
) -> SidebarAgentRowLabels {
    let is_root_agent = depth == 0 && meta.is_none_or(|m| m.kind == grein_core::ThreadKind::Agent);
    if !is_root_agent {
        return match parts.custom_name.as_deref() {
            Some(name) => SidebarAgentRowLabels {
                primary: format!("[{name}]"),
                secondary_title: (!is_generic_agent_placeholder(&parts.auto_label))
                    .then(|| format!(" {}", parts.auto_label)),
                workspace_suffix: None,
            },
            None => SidebarAgentRowLabels {
                primary: parts.auto_label.clone(),
                secondary_title: None,
                workspace_suffix: None,
            },
        };
    }

    let ws_opt = root_workspace_label_with_home(meta, home_dir);
    let auto_trimmed = parts.auto_label.trim();
    let basename = workspace_folder_basename(meta);
    let title_is_redundant = is_generic_agent_placeholder(auto_trimmed)
        || basename.is_some_and(|b| b.eq_ignore_ascii_case(auto_trimmed))
        || ws_opt
            .as_deref()
            .is_some_and(|ws| ws.eq_ignore_ascii_case(auto_trimmed));

    match parts.custom_name.as_deref() {
        Some(name) => {
            let secondary_title = (!title_is_redundant && !auto_trimmed.is_empty())
                .then(|| format!(" {auto_trimmed}"));
            let workspace_suffix = ws_opt
                .filter(|ws| !ws.eq_ignore_ascii_case(name))
                .map(|ws| format!(" · {ws}"));
            SidebarAgentRowLabels {
                primary: format!("[{name}]"),
                secondary_title,
                workspace_suffix,
            }
        }
        None => {
            if title_is_redundant {
                if let Some(ws) = ws_opt {
                    return SidebarAgentRowLabels {
                        primary: ws,
                        secondary_title: None,
                        workspace_suffix: None,
                    };
                }
            }
            let workspace_suffix = ws_opt
                .filter(|ws| !ws.eq_ignore_ascii_case(auto_trimmed))
                .map(|ws| format!(" · {ws}"));
            SidebarAgentRowLabels {
                primary: parts.auto_label.clone(),
                secondary_title: None,
                workspace_suffix,
            }
        }
    }
}

impl App {
    pub fn effective_thread_cwd(&self, thread_id: &str) -> Option<String> {
        let meta = self.thread_store.thread_meta.get(thread_id);
        meta.and_then(|m| m.cwd.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| effective_thread_workspace_path(meta))
            .map(str::to_string)
            .or_else(|| {
                self.thread_store
                    .pty_screens
                    .get(thread_id)
                    .and_then(|s| s.cwd.as_deref())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
            })
    }

    pub fn sidebar_agent_row_labels(
        &self,
        thread_id: &str,
        parts: &ThreadDisplayParts,
        depth: usize,
    ) -> SidebarAgentRowLabels {
        let home = std::env::var("HOME").ok();
        compute_root_agent_sidebar_labels(
            parts,
            self.thread_store.thread_meta.get(thread_id),
            depth,
            home.as_deref(),
        )
    }

    pub fn sidebar_row_label_width(
        &self,
        thread_id: &str,
        fallback_title: &str,
        depth: usize,
    ) -> usize {
        let is_terminal = self.is_terminal_thread(thread_id);
        let is_group = self.is_group_thread(thread_id);
        if !is_terminal && !is_group && depth == 0 {
            let parts = self.display_parts_for_elided(thread_id, fallback_title, true);
            let labels = self.sidebar_agent_row_labels(thread_id, &parts, depth);
            use unicode_width::UnicodeWidthStr;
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
            use unicode_width::UnicodeWidthStr;
            self.display_title_for(thread_id, fallback_title).width()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn agent_meta(cwd: Option<&str>, git_remote: Option<&str>) -> ThreadMeta {
        ThreadMeta {
            thread_id: "r1".to_string(),
            parent_thread_id: None,
            kind: grein_core::ThreadKind::Agent,
            cwd: cwd.map(str::to_string),
            git_remote: git_remote.map(str::to_string),
            ..ThreadMeta::default()
        }
    }

    #[test]
    fn depth0_generic_title_with_git_remote_uses_org_repo_as_primary() {
        let meta = agent_meta(Some("/home/alice/projects/grein"), Some("acme/grein"));
        let parts = ThreadDisplayParts {
            custom_name: None,
            auto_label: "Main".to_string(),
        };
        let labels = compute_root_agent_sidebar_labels(&parts, Some(&meta), 0, Some("/home/alice"));
        assert_eq!(labels.primary, "acme/grein");
        assert_eq!(labels.secondary_title, None);
        assert_eq!(labels.workspace_suffix, None);
    }

    #[test]
    fn depth0_basename_title_with_cwd_uses_shortened_cwd_without_redundancy() {
        let meta = agent_meta(Some("/home/alice/projects/api"), None);
        let parts = ThreadDisplayParts {
            custom_name: None,
            auto_label: "api".to_string(),
        };
        let labels = compute_root_agent_sidebar_labels(&parts, Some(&meta), 0, Some("/home/alice"));
        assert_eq!(labels.primary, "~/projects/api");
        assert_eq!(labels.secondary_title, None);
        assert_eq!(labels.workspace_suffix, None);
    }

    #[test]
    fn depth0_custom_name_shows_workspace_suffix() {
        let meta = agent_meta(Some("/home/alice/projects/grein"), Some("acme/grein"));
        let parts = ThreadDisplayParts {
            custom_name: Some("Core".to_string()),
            auto_label: "Main".to_string(),
        };
        let labels = compute_root_agent_sidebar_labels(&parts, Some(&meta), 0, Some("/home/alice"));
        assert_eq!(labels.primary, "[Core]");
        assert_eq!(labels.secondary_title, None);
        assert_eq!(labels.workspace_suffix.as_deref(), Some(" · acme/grein"));
    }

    #[test]
    fn depth0_topic_title_shows_workspace_suffix() {
        let meta = agent_meta(Some("/home/alice/projects/grein"), Some("acme/grein"));
        let parts = ThreadDisplayParts {
            custom_name: None,
            auto_label: "Auth Refactor".to_string(),
        };
        let labels = compute_root_agent_sidebar_labels(&parts, Some(&meta), 0, Some("/home/alice"));
        assert_eq!(labels.primary, "Auth Refactor");
        assert_eq!(labels.secondary_title, None);
        assert_eq!(labels.workspace_suffix.as_deref(), Some(" · acme/grein"));
    }

    #[test]
    fn depth1_child_does_not_repeat_workspace_suffix() {
        let meta = ThreadMeta {
            thread_id: "c1".to_string(),
            parent_thread_id: Some("r1".to_string()),
            kind: grein_core::ThreadKind::Agent,
            cwd: Some("/home/alice/projects/grein".to_string()),
            git_remote: Some("acme/grein".to_string()),
            ..ThreadMeta::default()
        };
        let parts = ThreadDisplayParts {
            custom_name: None,
            auto_label: "Branch 1".to_string(),
        };
        let labels = compute_root_agent_sidebar_labels(&parts, Some(&meta), 1, Some("/home/alice"));
        assert_eq!(labels.primary, "Branch 1");
        assert_eq!(labels.workspace_suffix, None);
    }

    #[test]
    fn workspace_root_is_preferred_over_worktree_cwd_for_sidebar_identity() {
        let meta = ThreadMeta {
            thread_id: "r1".to_string(),
            kind: grein_core::ThreadKind::Agent,
            cwd: Some("/home/alice/.local/share/grein/worktrees/grein-abc/feat".to_string()),
            workspace_root: Some("/home/alice/projects/grein".to_string()),
            ..ThreadMeta::default()
        };
        assert_eq!(
            effective_thread_workspace_path(Some(&meta)),
            Some("/home/alice/projects/grein")
        );
        let parts = ThreadDisplayParts {
            custom_name: None,
            auto_label: "Main".to_string(),
        };
        let labels = compute_root_agent_sidebar_labels(&parts, Some(&meta), 0, Some("/home/alice"));
        assert_eq!(labels.primary, "~/projects/grein");

        let mut app = App::default();
        app.thread_store.thread_meta.insert("r1".to_string(), meta);
        assert_eq!(
            app.effective_thread_cwd("r1").as_deref(),
            Some("/home/alice/.local/share/grein/worktrees/grein-abc/feat")
        );
    }
}
