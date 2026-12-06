use crate::autocomplete::spi::{
    is_colon_command_line, is_shell_command_line, push_unique, strip_prefix_ci, CompletionMode,
    CompletionProvider, CompletionRequest, Suggestion, SuggestionTier, MAX_MATCHES,
};

use super::shell_path::complete_fs_path;

pub struct WorkspaceAndFsProvider;

fn is_agent_fs_path_token(prefix: &str) -> bool {
    prefix == "~"
        || prefix.starts_with("~/")
        || prefix.starts_with("./")
        || prefix.starts_with("../")
}

fn add_at_file_matches(matches: &mut Vec<Suggestion>, needle: &str, files: &[String]) {
    for file in files {
        if let Some(rem) = file.strip_prefix(needle) {
            if !rem.is_empty() {
                push_unique(
                    matches,
                    Suggestion {
                        full_text: format!("@{file}"),
                        insert_suffix: rem.to_string(),
                        tier: SuggestionTier::SlashOrWorkspace,
                        is_full_line: false,
                    },
                );
                if matches.len() >= MAX_MATCHES {
                    return;
                }
            }
        }
    }

    for file in files {
        if let Some((_, base)) = file.rsplit_once('/') {
            if let Some(rem) = base.strip_prefix(needle) {
                if !rem.is_empty() {
                    push_unique(
                        matches,
                        Suggestion {
                            full_text: format!("@{base}"),
                            insert_suffix: rem.to_string(),
                            tier: SuggestionTier::SlashOrWorkspace,
                            is_full_line: false,
                        },
                    );
                    if matches.len() >= MAX_MATCHES {
                        return;
                    }
                }
            }
        }
    }

    for file in files {
        if let Some(rem) = strip_prefix_ci(file, needle) {
            push_unique(
                matches,
                Suggestion {
                    full_text: format!("@{file}"),
                    insert_suffix: rem.to_string(),
                    tier: SuggestionTier::SlashOrWorkspace,
                    is_full_line: false,
                },
            );
            if matches.len() >= MAX_MATCHES {
                return;
            }
        }
    }

    for file in files {
        if let Some((_, base)) = file.rsplit_once('/') {
            if let Some(rem) = strip_prefix_ci(base, needle) {
                push_unique(
                    matches,
                    Suggestion {
                        full_text: format!("@{base}"),
                        insert_suffix: rem.to_string(),
                        tier: SuggestionTier::SlashOrWorkspace,
                        is_full_line: false,
                    },
                );
                if matches.len() >= MAX_MATCHES {
                    return;
                }
            }
        }
    }
}

fn add_workspace_and_branch_matches(
    matches: &mut Vec<Suggestion>,
    prefix: &str,
    files: &[String],
    branches: &[String],
) {
    let push_exact = |matches: &mut Vec<Suggestion>, cand: &str| {
        if let Some(rem) = cand.strip_prefix(prefix) {
            if !rem.is_empty() {
                push_unique(
                    matches,
                    Suggestion {
                        full_text: cand.to_string(),
                        insert_suffix: rem.to_string(),
                        tier: SuggestionTier::SlashOrWorkspace,
                        is_full_line: false,
                    },
                );
            }
        }
    };

    let push_ci = |matches: &mut Vec<Suggestion>, cand: &str| {
        if let Some(rem) = strip_prefix_ci(cand, prefix) {
            push_unique(
                matches,
                Suggestion {
                    full_text: cand.to_string(),
                    insert_suffix: rem.to_string(),
                    tier: SuggestionTier::SlashOrWorkspace,
                    is_full_line: false,
                },
            );
        }
    };

    for file in files {
        push_exact(matches, file);
        if matches.len() >= MAX_MATCHES {
            return;
        }
    }
    for file in files {
        if let Some((_, base)) = file.rsplit_once('/') {
            push_exact(matches, base);
            if matches.len() >= MAX_MATCHES {
                return;
            }
        }
    }
    for branch in branches {
        push_exact(matches, branch);
        if matches.len() >= MAX_MATCHES {
            return;
        }
    }

    for file in files {
        push_ci(matches, file);
        if matches.len() >= MAX_MATCHES {
            return;
        }
    }
    for file in files {
        if let Some((_, base)) = file.rsplit_once('/') {
            push_ci(matches, base);
            if matches.len() >= MAX_MATCHES {
                return;
            }
        }
    }
    for branch in branches {
        push_ci(matches, branch);
        if matches.len() >= MAX_MATCHES {
            return;
        }
    }
}

impl CompletionProvider for WorkspaceAndFsProvider {
    fn id(&self) -> &'static str {
        "workspace_fs"
    }

    fn supports(&self, mode: CompletionMode) -> bool {
        mode == CompletionMode::LlmPlusShell
    }

    fn complete(&self, req: &CompletionRequest<'_>, matches: &mut Vec<Suggestion>) {
        if matches.len() >= MAX_MATCHES
            || is_colon_command_line(req.before_cursor)
            || is_shell_command_line(req.before_cursor)
            || (req.is_first_token && req.prefix.starts_with('/'))
        {
            return;
        }

        if let Some(needle) = req.prefix.strip_prefix('@') {
            if !needle.is_empty() {
                add_at_file_matches(matches, needle, req.workspace_files);
            }
            return;
        }

        if is_agent_fs_path_token(req.prefix) {
            let entries = complete_fs_path(
                req.prefix,
                req.cwd,
                req.home,
                MAX_MATCHES.saturating_sub(matches.len()),
            );
            for entry in entries {
                push_unique(
                    matches,
                    Suggestion {
                        full_text: entry.full_text,
                        insert_suffix: entry.insert_suffix,
                        tier: SuggestionTier::SlashOrWorkspace,
                        is_full_line: false,
                    },
                );
                if matches.len() >= MAX_MATCHES {
                    return;
                }
            }
            return;
        }

        if !req.prefix.starts_with('/') && req.prefix.chars().count() >= 2 {
            add_workspace_and_branch_matches(
                matches,
                req.prefix,
                req.workspace_files,
                req.git_branches,
            );
        }
    }
}
