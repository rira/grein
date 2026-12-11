use super::threads::*;

#[test]
fn xdg_worktree_root_renders_sidebar_and_border_labels() {
    let cwd = "/home/user/.local/share/grein/worktrees/grein-0123456789abcdef/feat-auth";
    assert_eq!(
        format_terminal_sidebar_cwd_with_home(cwd, Some("/home/user"), true),
        "worktree: feat-auth"
    );
    assert_eq!(
        shorten_terminal_cwd_with_home(cwd, Some("/home/user")),
        "⎇ feat-auth"
    );
}

#[test]
fn xdg_worktree_subdir_extracts_slug_and_subpath() {
    let cwd =
        "/home/user/.local/share/grein/worktrees/grein-0123456789abcdef/feat-auth/crates/grein-tui";
    assert_eq!(
        extract_worktree_cwd_parts(cwd),
        Some(("feat-auth".to_string(), "crates/grein-tui"))
    );
    assert_eq!(
        shorten_terminal_cwd_with_home(cwd, Some("/home/user")),
        "⎇ feat-auth/crates/grein-tui"
    );
}

#[test]
fn leaf_fallback_handles_worktree_prefix_and_uuid_directories() {
    assert_eq!(
        extract_worktree_cwd_parts("/tmp/some/path/worktree-123"),
        Some(("123".to_string(), ""))
    );
    assert_eq!(
        format_terminal_sidebar_cwd_with_home("/tmp/some/path/worktree-123", None, true),
        "worktree: 123"
    );
    assert_eq!(
        extract_worktree_cwd_parts("/tmp/01a20285-dead-beef-cafe-1234567890ab"),
        Some(("01a20285".to_string(), ""))
    );
    assert_eq!(
        shorten_terminal_cwd_with_home("/tmp/01a20285-dead-beef-cafe-1234567890ab", None),
        "⎇ 01a20285"
    );
}
