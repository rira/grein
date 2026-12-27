use super::pty_notifier::is_worktree_cwd_with_bases;

#[test]
fn test_is_worktree_cwd_detects_git_file_and_xdg_bases() {
    let temp = tempfile::tempdir().expect("tempdir");
    let worktrees_base = temp.path().join("xdg-data/grein/worktrees");
    let shadow_base = temp.path().join("xdg-cache/grein/shadow");

    let plain = temp.path().join("plain");
    std::fs::create_dir_all(&plain).expect("mkdir plain");
    assert!(!is_worktree_cwd_with_bases(
        &plain,
        &worktrees_base,
        &shadow_base
    ));

    let primary_repo = temp.path().join("primary");
    std::fs::create_dir_all(primary_repo.join(".git")).expect("mkdir .git dir");
    assert!(!is_worktree_cwd_with_bases(
        &primary_repo,
        &worktrees_base,
        &shadow_base
    ));

    let linked_wt = temp.path().join("linked");
    std::fs::create_dir_all(&linked_wt).expect("mkdir linked");
    std::fs::write(linked_wt.join(".git"), "gitdir: /tmp/somewhere\n").expect("write .git file");
    assert!(is_worktree_cwd_with_bases(
        &linked_wt,
        &worktrees_base,
        &shadow_base
    ));

    let xdg_wt = worktrees_base.join("repo-0123456789abcdef/feat");
    assert!(is_worktree_cwd_with_bases(
        &xdg_wt,
        &worktrees_base,
        &shadow_base
    ));

    let xdg_shadow = shadow_base.join("plain-0123456789abcdef");
    assert!(is_worktree_cwd_with_bases(
        &xdg_shadow,
        &worktrees_base,
        &shadow_base
    ));

    let generic_wt = std::path::Path::new("/custom/grein/worktrees/repo-0123456789abcdef/feat-a");
    assert!(is_worktree_cwd_with_bases(
        generic_wt,
        &worktrees_base,
        &shadow_base
    ));
}

#[cfg(unix)]
#[test]
fn test_is_worktree_cwd_detects_canonical_cwd_behind_symlinked_xdg_bases() {
    let temp = tempfile::tempdir().expect("tempdir");
    let real_root = temp.path().join("real");
    let real_shadow_ws = real_root.join("cache/grein/shadow/plain-0123456789abcdef");
    let real_wt_ws = real_root.join("custom-data/worktrees/repo-0123456789abcdef/feat");
    std::fs::create_dir_all(&real_shadow_ws).expect("mkdir real shadow ws");
    std::fs::create_dir_all(&real_wt_ws).expect("mkdir real wt ws");

    let link_root = temp.path().join("link");
    std::os::unix::fs::symlink(&real_root, &link_root).expect("symlink root");

    let symlinked_worktrees_base = link_root.join("custom-data/worktrees");
    let symlinked_shadow_base = link_root.join("cache/grein/shadow");

    let canon_shadow_ws = std::fs::canonicalize(&real_shadow_ws).expect("canon shadow ws");
    assert!(
        is_worktree_cwd_with_bases(
            &canon_shadow_ws,
            &symlinked_worktrees_base,
            &symlinked_shadow_base,
        ),
        "canonicalized shadow cwd {} must match symlinked shadow base {}",
        canon_shadow_ws.display(),
        symlinked_shadow_base.display()
    );

    let canon_wt_ws = std::fs::canonicalize(&real_wt_ws).expect("canon wt ws");
    assert!(
        is_worktree_cwd_with_bases(
            &canon_wt_ws,
            &symlinked_worktrees_base,
            &symlinked_shadow_base,
        ),
        "canonicalized worktree cwd {} must match symlinked worktrees base {}",
        canon_wt_ws.display(),
        symlinked_worktrees_base.display()
    );
}
