use super::*;
use std::process::Command;
use tempfile::TempDir;

fn git_ok(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .args(args)
        .current_dir(dir)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_SYSTEM", "/dev/null")
        .output()
        .expect("git");
    assert!(
        out.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

#[test]
fn diff_tree_binary_ignores_color_and_textconv_config() {
    let temp = TempDir::new().expect("tempdir");
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).expect("mkdir repo");
    git_ok(&repo, &["init"]);
    git_ok(&repo, &["config", "user.name", "Test"]);
    git_ok(&repo, &["config", "user.email", "test@example.com"]);
    git_ok(&repo, &["config", "color.ui", "always"]);
    git_ok(&repo, &["config", "color.diff", "always"]);
    git_ok(
        &repo,
        &[
            "config",
            "diff.mangle.textconv",
            "sh -c 'echo CORRUPTED_TEXTCONV' --",
        ],
    );
    fs::write(repo.join(".gitattributes"), "*.txt diff=mangle\n").expect("write gitattributes");
    fs::write(repo.join("note.txt"), "before\n").expect("write note");
    git_ok(&repo, &["add", "."]);
    git_ok(&repo, &["commit", "-m", "init"]);
    let base = git_ok(&repo, &["rev-parse", "HEAD"]);

    fs::write(repo.join("note.txt"), "after\n").expect("edit note");
    let tree = capture_worktree_tree(&repo).expect("capture tree");
    git_ok(&repo, &["checkout", "--", "note.txt"]);

    let patch = diff_tree_binary(&repo, &base, &tree).expect("diff_tree_binary");
    let patch_text = String::from_utf8_lossy(&patch);
    assert!(
        !patch.contains(&0x1b),
        "diff_tree_binary must emit no ANSI color escapes: {patch_text:?}"
    );
    assert!(
        !patch_text.contains("CORRUPTED_TEXTCONV"),
        "diff_tree_binary must disable textconv: {patch_text:?}"
    );

    let patch_path = temp.path().join("out.patch");
    fs::write(&patch_path, &patch).expect("write patch");
    let apply_out = run_git_capture(
        &repo,
        &[
            OsStr::new("apply"),
            OsStr::new("--check"),
            OsStr::new("--3way"),
            OsStr::new("--"),
            patch_path.as_os_str(),
        ],
        &[],
        true,
    )
    .expect("git apply --check");
    assert!(
        apply_out.status.success(),
        "patch must apply cleanly: {}",
        String::from_utf8_lossy(&apply_out.stderr)
    );
}
