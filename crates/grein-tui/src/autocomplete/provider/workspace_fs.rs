use std::cmp::Reverse;

use crate::autocomplete::spi::{
    is_colon_command_line, is_shell_command_line, push_unique, strip_prefix_ci, CompletionMode,
    CompletionProvider, CompletionRequest, Suggestion, SuggestionTier, MAX_MATCHES,
};
use crate::fuzzy::{FuzzyMatcher, UnicodeDpFuzzyMatcher};

use super::shell_path::complete_fs_path;

pub struct WorkspaceAndFsProvider;

fn is_agent_fs_path_token(prefix: &str) -> bool {
    prefix == "~"
        || prefix.starts_with("~/")
        || prefix.starts_with("./")
        || prefix.starts_with("../")
}

fn score_at_candidate(
    matcher: &UnicodeDpFuzzyMatcher,
    cand: &str,
    needle: &str,
    match_basename: bool,
) -> Option<(u8, i32, usize, String)> {
    if cand == needle {
        return None;
    }
    if let Some(rem) = cand.strip_prefix(needle) {
        if !rem.is_empty() {
            return Some((0, i32::MAX, cand.len(), rem.to_string()));
        }
    }
    if let Some(rem) = strip_prefix_ci(cand, needle) {
        if !rem.is_empty() {
            return Some((1, i32::MAX - 1, cand.len(), rem.to_string()));
        }
    }
    if match_basename {
        if let Some((_, base)) = cand.rsplit_once('/') {
            if base.starts_with(needle) || strip_prefix_ci(base, needle).is_some() {
                let score = matcher.match_text(cand, needle).map_or(0, |m| m.score);
                return Some((2, score, cand.len(), format!(" → {cand}")));
            }
        }
    }
    let m = matcher.match_text(cand, needle)?;
    Some((3, m.score, cand.len(), format!(" → {cand}")))
}

fn add_at_workspace_and_branch_matches(
    matches: &mut Vec<Suggestion>,
    needle: &str,
    files: &[String],
    branches: &[String],
) {
    if needle.is_empty() {
        for file in files {
            push_unique(
                matches,
                Suggestion {
                    full_text: format!("@{file}"),
                    insert_suffix: file.clone(),
                    tier: SuggestionTier::SlashOrWorkspace,
                    is_full_line: false,
                },
            );
            if matches.len() >= MAX_MATCHES {
                return;
            }
        }
        for branch in branches {
            push_unique(
                matches,
                Suggestion {
                    full_text: format!("@{branch}"),
                    insert_suffix: branch.clone(),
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

    struct RankedAtCandidate<'a> {
        is_fuzzy: u8,
        is_branch: u8,
        tier: u8,
        score: Reverse<i32>,
        tie: usize,
        idx: usize,
        item: &'a str,
        suffix: String,
    }

    let matcher = UnicodeDpFuzzyMatcher;
    let mut ranked: Vec<RankedAtCandidate<'_>> = Vec::new();
    for (idx, file) in files.iter().enumerate() {
        if let Some((tier, score, len, suffix)) = score_at_candidate(&matcher, file, needle, true) {
            let is_fuzzy = u8::from(tier >= 3);
            let tie = if tier < 2 { idx } else { len };
            ranked.push(RankedAtCandidate {
                is_fuzzy,
                is_branch: 0,
                tier,
                score: Reverse(score),
                tie,
                idx,
                item: file.as_str(),
                suffix,
            });
        }
    }
    for (idx, branch) in branches.iter().enumerate() {
        if let Some((tier, score, len, suffix)) =
            score_at_candidate(&matcher, branch, needle, false)
        {
            let is_fuzzy = u8::from(tier >= 3);
            let tie = if tier < 2 { idx } else { len };
            ranked.push(RankedAtCandidate {
                is_fuzzy,
                is_branch: 1,
                tier,
                score: Reverse(score),
                tie,
                idx,
                item: branch.as_str(),
                suffix,
            });
        }
    }
    ranked.sort_by(|a, b| {
        a.is_fuzzy
            .cmp(&b.is_fuzzy)
            .then_with(|| a.is_branch.cmp(&b.is_branch))
            .then_with(|| a.tier.cmp(&b.tier))
            .then_with(|| a.score.cmp(&b.score))
            .then_with(|| a.tie.cmp(&b.tie))
            .then_with(|| a.idx.cmp(&b.idx))
            .then_with(|| a.item.cmp(b.item))
    });

    for cand in ranked {
        push_unique(
            matches,
            Suggestion {
                full_text: format!("@{}", cand.item),
                insert_suffix: cand.suffix,
                tier: SuggestionTier::SlashOrWorkspace,
                is_full_line: false,
            },
        );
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
            add_at_workspace_and_branch_matches(
                matches,
                needle,
                req.workspace_files,
                req.git_branches,
            );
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
        }
    }
}
