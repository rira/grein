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

#[test]
fn connecting_waiting_and_cancelling_animate_prompt_quit_and_mark_thread_busy() {
    for status in ["connecting", "waiting", "cancelling"] {
        let mut app = super::App::new();
        app.thread_store
            .thread_statuses
            .insert("t-1".to_string(), status.to_string());
        assert!(
            app.has_active_animation(),
            "status={status} must trigger active animation"
        );
        assert!(
            app.is_thread_busy("t-1"),
            "status={status} must mark thread busy"
        );
        app.request_quit_with_confirm();
        assert!(
            !app.should_quit(),
            "status={status} must require quit confirmation"
        );
        assert!(
            app.modals.quit_confirm().is_some(),
            "status={status} must open quit confirmation modal"
        );
    }

    let mut cancel_map_app = super::App::new();
    cancel_map_app
        .thread_store
        .cancelling_threads
        .insert("t-1".to_string(), "abort".to_string());
    assert!(cancel_map_app.has_active_animation());
    assert!(cancel_map_app.is_thread_busy("t-1"));
    cancel_map_app.request_quit_with_confirm();
    assert!(cancel_map_app.modals.quit_confirm().is_some());

    let mut stream_set_app = super::App::new();
    stream_set_app
        .thread_store
        .streaming_assistant_threads
        .insert("t-1".to_string());
    assert!(stream_set_app.has_active_animation());
}
