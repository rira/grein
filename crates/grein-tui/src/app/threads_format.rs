use crate::engine_port::ThreadMeta;

use super::types::{ThreadDisplayParts, ThreadItem};

pub fn shell_label_from_env(val: Option<&str>) -> String {
    val.map(str::trim)
        .filter(|s| !s.is_empty())
        .and_then(|s| std::path::Path::new(s).file_name())
        .and_then(|n| n.to_str())
        .map(str::trim)
        .filter(|n| !n.is_empty())
        .unwrap_or("sh")
        .to_string()
}

pub fn active_shell_label() -> String {
    let val = std::env::var("SHELL").ok();
    shell_label_from_env(val.as_deref())
}

pub fn normalize_custom_name(raw: Option<&str>) -> Option<String> {
    raw.map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

fn is_numbered_placeholder(title: &str, prefix: &str) -> bool {
    title
        .strip_prefix(prefix)
        .is_some_and(|rest| !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit()))
}

pub fn is_generic_agent_placeholder(title: &str) -> bool {
    let t = title.trim();
    t.is_empty()
        || t == "Main"
        || t == "Branch"
        || t == "Root"
        || t == "Untitled"
        || is_numbered_placeholder(t, "Branch ")
        || is_numbered_placeholder(t, "Root ")
}

fn looks_like_uuid(s: &str) -> bool {
    let t = s.trim();
    if t.len() < 8 {
        return false;
    }
    let hex_digits = t.bytes().filter(|b| b.is_ascii_hexdigit()).count();
    t.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-')
        && hex_digits >= 8
        && (t.len() >= 16 || (t.contains('-') && t.len() >= 12))
}

fn format_worktree_id(slug: &str) -> String {
    let clean = slug.trim();
    let stripped = clean.strip_prefix("worktree-").unwrap_or(clean);
    if looks_like_uuid(stripped) {
        stripped.chars().take(8).collect()
    } else if looks_like_uuid(clean) {
        clean.chars().take(8).collect()
    } else if stripped.is_empty() {
        clean.to_string()
    } else {
        stripped.to_string()
    }
}

pub(super) fn extract_worktree_cwd_parts(trimmed: &str) -> Option<(String, &str)> {
    if let Some((slug, sub)) = grein_core::paths::extract_worktree_slug_and_subpath(trimmed) {
        return Some((format_worktree_id(&slug), sub));
    }
    let clean = trimmed.trim_end_matches('/');
    if let Some(leaf) = std::path::Path::new(clean)
        .file_name()
        .and_then(|n| n.to_str())
        .filter(|s| !s.is_empty())
    {
        if leaf.starts_with("worktree-") || looks_like_uuid(leaf) {
            return Some((format_worktree_id(leaf), ""));
        }
    }
    None
}

fn abbreviate_home_path(trimmed: &str, home_dir: Option<&str>) -> String {
    if let Some(home) = home_dir.map(str::trim).filter(|h| !h.is_empty()) {
        let home_clean = home.trim_end_matches('/');
        if trimmed == home_clean {
            return "~".to_string();
        }
        if let Some(rest) = trimmed.strip_prefix(home_clean) {
            if rest.starts_with('/') {
                return format!("~{rest}");
            }
        }
    }
    trimmed.to_string()
}

fn middle_elide_path(path: &str, max_chars: usize) -> String {
    if path.chars().count() <= max_chars {
        return path.to_string();
    }
    if let Some(rest) = path.strip_prefix("~/") {
        let segs: Vec<&str> = rest.split('/').filter(|s| !s.is_empty()).collect();
        if segs.len() >= 2 {
            let leaf = segs[segs.len() - 1];
            let candidate = format!("~/.../{leaf}");
            if candidate.chars().count() <= max_chars {
                return candidate;
            }
            let keep_leaf = max_chars.saturating_sub(6).max(3);
            let tail: String = leaf
                .chars()
                .rev()
                .take(keep_leaf)
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .collect();
            return format!("~/.../{tail}");
        }
    } else if path.starts_with('/') {
        let segs: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
        if segs.len() >= 3 {
            let leaf = segs[segs.len() - 1];
            let candidate = format!("/{}/.../{leaf}", segs[0]);
            if candidate.chars().count() <= max_chars {
                return candidate;
            }
            let short_candidate = format!("/.../{leaf}");
            if short_candidate.chars().count() <= max_chars {
                return short_candidate;
            }
        }
    }
    let keep_head = max_chars.saturating_sub(4).min(10);
    let keep_tail = max_chars.saturating_sub(keep_head + 3);
    let head: String = path.chars().take(keep_head).collect();
    let tail: String = path
        .chars()
        .rev()
        .take(keep_tail)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    format!("{head}...{tail}")
}

pub fn format_terminal_sidebar_cwd_with_home(
    cwd: &str,
    home_dir: Option<&str>,
    elide: bool,
) -> String {
    let trimmed = cwd.trim();
    if trimmed.is_empty() {
        return "Terminal".to_string();
    }
    if let Some((wt_id, sub)) = extract_worktree_cwd_parts(trimmed) {
        if sub.is_empty() {
            return format!("worktree: {wt_id}");
        }
        let full = format!("worktree: {wt_id}/{sub}");
        if !elide || full.chars().count() <= 24 {
            return full;
        }
        let leaf = sub
            .rsplit('/')
            .find(|s| !s.is_empty())
            .unwrap_or(sub);
        let compact = format!("worktree: {wt_id}/.../{leaf}");
        if compact.chars().count() <= 28 {
            return compact;
        }
        return format!("worktree: {wt_id}/{leaf}");
    }
    let abbrev = abbreviate_home_path(trimmed, home_dir);
    if elide {
        middle_elide_path(&abbrev, 24)
    } else {
        abbrev
    }
}

pub fn thread_display_parts_with_home(
    thread: &ThreadItem,
    meta: Option<&ThreadMeta>,
    home_dir: Option<&str>,
    elide_sidebar: bool,
) -> ThreadDisplayParts {
    let custom_name = normalize_custom_name(
        thread
            .custom_name
            .as_deref()
            .or_else(|| meta.and_then(|m| m.custom_name.as_deref())),
    );
    let is_terminal = meta.is_some_and(|m| m.kind == grein_core::ThreadKind::Terminal);
    let auto_label = if is_terminal {
        match meta
            .and_then(|m| m.cwd.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(cwd) => format_terminal_sidebar_cwd_with_home(cwd, home_dir, elide_sidebar),
            None => "Terminal".to_string(),
        }
    } else {
        let trimmed = thread.title.trim();
        if trimmed.is_empty() {
            "Untitled".to_string()
        } else {
            trimmed.to_string()
        }
    };
    ThreadDisplayParts {
        custom_name,
        auto_label,
    }
}

pub fn thread_display_parts(thread: &ThreadItem, meta: Option<&ThreadMeta>) -> ThreadDisplayParts {
    let home = std::env::var("HOME").ok();
    thread_display_parts_with_home(thread, meta, home.as_deref(), true)
}

pub fn display_thread_title(thread: &ThreadItem, meta: Option<&ThreadMeta>) -> String {
    let home = std::env::var("HOME").ok();
    let is_terminal = meta.is_some_and(|m| m.kind == grein_core::ThreadKind::Terminal);
    thread_display_parts_with_home(thread, meta, home.as_deref(), true).combined(is_terminal)
}

pub fn shorten_terminal_cwd_with_home(cwd: &str, home_dir: Option<&str>) -> String {
    let trimmed = cwd.trim();
    if let Some((wt_id, sub)) = extract_worktree_cwd_parts(trimmed) {
        if sub.is_empty() {
            return format!("⎇ {wt_id}");
        }
        return format!("⎇ {wt_id}/{sub}");
    }
    abbreviate_home_path(trimmed, home_dir)
}

pub fn shorten_terminal_cwd(cwd: &str) -> String {
    let home = std::env::var("HOME").ok();
    shorten_terminal_cwd_with_home(cwd, home.as_deref())
}
