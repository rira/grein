use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};

use grein_workspace::allocator::WorkspaceError;
use grein_workspace::driver::GitWorktreeDriver;
use grein_workspace::port::{WorkspaceIsolationPort, WorkspaceSnapshotPort, WorktreePatchPort};
use tempfile::TempDir;

static ENV_LOCK: Mutex<()> = Mutex::new(());

struct EnvGuard {
    saved: Vec<(&'static str, Option<std::ffi::OsString>)>,
}

impl EnvGuard {
    fn capture(keys: &[&'static str]) -> Self {
        let saved = keys.iter().map(|&k| (k, std::env::var_os(k))).collect();
        Self { saved }
    }

    fn set(key: &str, value: Option<&Path>) {
        match value {
            Some(v) => std::env::set_var(key, v),
            None => std::env::remove_var(key),
        }
    }
}

impl Drop for EnvGuard {
    fn drop(&mut self) {
        for (k, v) in &self.saved {
            match v {
                Some(val) => std::env::set_var(k, val),
                None => std::env::remove_var(k),
            }
        }
    }
}

fn init_git_repo(parent: &Path, name: &str) -> PathBuf {
    let root = parent.join(name);
    fs::create_dir_all(&root).expect("create repo dir");
    for args in [
        &["init", "-b", "main"][..],
        &["config", "user.name", "Test"][..],
        &["config", "user.email", "test@grein.local"][..],
    ] {
        let status = Command::new("git")
            .args(args)
            .current_dir(&root)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_SYSTEM", "/dev/null")
            .status()
            .expect("git init");
        assert!(status.success(), "git {args:?} failed");
    }
    fs::write(root.join("README.md"), "seed\n").expect("write readme");
    for args in [&["add", "."][..], &["commit", "-m", "initial"][..]] {
        let status = Command::new("git")
            .args(args)
            .current_dir(&root)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_SYSTEM", "/dev/null")
            .status()
            .expect("git commit");
        assert!(status.success(), "git {args:?} failed");
    }
    fs::canonicalize(&root).expect("canonicalize repo")
}

#[tokio::test]
async fn worktrees_resolver_routes_open_list_remove_create_at_ref_and_snapshot_fork() {
    let temp = TempDir::new().expect("tempdir");
    let repo_a = init_git_repo(temp.path(), "repo-a");
    let repo_b = init_git_repo(temp.path(), "repo-b");
    let root_a = temp.path().join("wt-root-a");
    let root_b = temp.path().join("wt-root-b");

    let repo_a_key = repo_a.clone();
    let root_a_val = root_a.clone();
    let root_b_val = root_b.clone();
    let driver = GitWorktreeDriver::with_worktrees_resolver(Arc::new(move |primary| {
        if primary == repo_a_key {
            Some(root_a_val.clone())
        } else {
            Some(root_b_val.clone())
        }
    }));

    let wt_a = driver
        .open_thread_worktree(&repo_a, "thread-a1", None)
        .expect("open repo a");
    let wt_b = driver
        .open_thread_worktree(&repo_b, "thread-b1", None)
        .expect("open repo b");
    let canon_root_a = fs::canonicalize(&root_a).expect("canon root a");
    let canon_root_b = fs::canonicalize(&root_b).expect("canon root b");
    assert!(wt_a.starts_with(&canon_root_a));
    assert!(wt_b.starts_with(&canon_root_b));

    let created_ref = driver
        .create_worktree_at_ref(&repo_a, "race-slot-1", "race-branch-a", None)
        .await
        .expect("create_worktree_at_ref");
    assert!(created_ref.path.starts_with(&canon_root_a));

    let snapshot = driver
        .capture_snapshot(&wt_b, "snap-b1")
        .await
        .expect("capture snapshot");
    let forked = driver
        .fork_worktree_from_snapshot(&repo_b, &snapshot.handle, "fork-b1", "fork-branch-b")
        .await
        .expect("fork_worktree_from_snapshot");
    assert!(forked.path.starts_with(&canon_root_b));

    let listed = driver.list_worktrees(&[repo_a.clone(), repo_b.clone()], Some(&repo_a));
    let wt_a_entry = listed.iter().find(|w| w.path == wt_a).expect("wt_a listed");
    let wt_b_entry = listed.iter().find(|w| w.path == wt_b).expect("wt_b listed");
    assert!(wt_a_entry.is_grein_managed);
    assert!(wt_b_entry.is_grein_managed);

    let removed_branch = driver
        .remove_worktree(&repo_a, &wt_a, false, true)
        .expect("remove wt_a");
    assert!(removed_branch.is_some());
    assert!(!wt_a.exists());
}

#[tokio::test]
async fn driver_rejects_invalid_and_symlink_bypass_roots_before_creating_directories() {
    let temp = TempDir::new().expect("tempdir");
    let repo = init_git_repo(temp.path(), "repo-sec");
    let nested = repo.join("nested-wt");

    let mut invalid_roots = vec![
        PathBuf::from("relative/wt"),
        temp.path().join("bad/../escape"),
        PathBuf::from("/etc/grein-wt"),
        nested.clone(),
        repo.join(".git").join("wt"),
    ];
    #[cfg(unix)]
    {
        let sym_etc = temp.path().join("sym-to-etc");
        std::os::unix::fs::symlink("/etc", &sym_etc).expect("symlink etc");
        invalid_roots.push(sym_etc.join("sub"));

        let sym_repo = temp.path().join("sym-to-repo");
        std::os::unix::fs::symlink(&repo, &sym_repo).expect("symlink repo");
        invalid_roots.push(sym_repo.join("inside"));
    }

    let snap_driver = GitWorktreeDriver::with_worktrees_base(temp.path().join("valid-snap-wt"));
    let seed_wt = snap_driver
        .open_thread_worktree(&repo, "seed-snap", None)
        .expect("seed worktree");
    let snapshot = snap_driver
        .capture_snapshot(&seed_wt, "snap-sec-1")
        .await
        .expect("capture snapshot");

    for bad_root in invalid_roots {
        let bad_clone = bad_root.clone();
        let driver =
            GitWorktreeDriver::with_worktrees_resolver(Arc::new(move |_| Some(bad_clone.clone())));

        let open_err = driver
            .open_thread_worktree(&repo, "t-bad", None)
            .expect_err("open_thread_worktree must reject invalid root");
        assert!(matches!(open_err, WorkspaceError::GitError(_)));

        let ref_err = driver
            .create_worktree_at_ref(&repo, "slot-bad", "branch-bad", None)
            .await
            .expect_err("create_worktree_at_ref must reject invalid root");
        assert!(matches!(ref_err, WorkspaceError::GitError(_)));

        let fork_err = driver
            .fork_worktree_from_snapshot(&repo, &snapshot.handle, "fork-bad", "fork-branch-bad")
            .await
            .expect_err("fork_worktree_from_snapshot must reject invalid root");
        assert!(matches!(fork_err, WorkspaceError::GitError(_)));
    }

    assert!(
        !nested.exists(),
        "invalid nested root must never be created on disk"
    );
}

#[test]
fn pre_existing_default_worktrees_remain_managed_after_switching_worktree_root() {
    let _lock = ENV_LOCK.lock().expect("env lock");
    let _guard = EnvGuard::capture(&["GREIN_WORKTREE_DIR", "GREIN_DATA_DIR"]);

    let temp = TempDir::new().expect("tempdir");
    let default_data = temp.path().join("default-data");
    let new_wt_root = temp.path().join("new-wt-root");
    let external_parent = temp.path().join("external");
    fs::create_dir_all(&default_data).expect("mkdir default data");
    fs::create_dir_all(&external_parent).expect("mkdir external");

    EnvGuard::set("GREIN_WORKTREE_DIR", None);
    EnvGuard::set("GREIN_DATA_DIR", Some(&default_data));

    let repo = init_git_repo(temp.path(), "switch-repo");
    let default_driver = GitWorktreeDriver::new();
    let legacy_wt = default_driver
        .open_thread_worktree(&repo, "legacy-thread", None)
        .expect("open worktree in default location");
    let canon_default = fs::canonicalize(&default_data).expect("canon default");
    assert!(legacy_wt.starts_with(canon_default.join("worktrees")));

    let ext_wt = external_parent.join("manual-wt");
    let status = Command::new("git")
        .args([
            "worktree",
            "add",
            "-b",
            "manual-branch",
            ext_wt.to_str().expect("utf8"),
        ])
        .current_dir(&repo)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_SYSTEM", "/dev/null")
        .status()
        .expect("git worktree add");
    assert!(status.success());
    let canon_ext = fs::canonicalize(&ext_wt).expect("canon ext");

    let new_root_clone = new_wt_root.clone();
    let switched_driver =
        GitWorktreeDriver::with_worktrees_resolver(Arc::new(move |_| Some(new_root_clone.clone())));
    let new_wt = switched_driver
        .open_thread_worktree(&repo, "new-thread", None)
        .expect("open worktree in new root");
    let canon_new_root = fs::canonicalize(&new_wt_root).expect("canon new root");
    assert!(new_wt.starts_with(&canon_new_root));

    let listed = switched_driver.list_worktrees(std::slice::from_ref(&repo), Some(&repo));
    let legacy_entry = listed
        .iter()
        .find(|w| w.path == legacy_wt)
        .expect("legacy wt listed");
    let new_entry = listed
        .iter()
        .find(|w| w.path == new_wt)
        .expect("new wt listed");
    let ext_entry = listed
        .iter()
        .find(|w| w.path == canon_ext)
        .expect("ext wt listed");

    assert!(
        legacy_entry.is_grein_managed,
        "pre-existing default-location worktree must remain grein-managed after switch"
    );
    assert!(new_entry.is_grein_managed);
    assert!(
        !ext_entry.is_grein_managed,
        "external manual worktree must remain unmanaged"
    );

    let deleted_legacy_branch = switched_driver
        .remove_worktree(&repo, &legacy_wt, false, true)
        .expect("remove pre-existing default worktree");
    assert!(
        deleted_legacy_branch.is_some(),
        "removing pre-existing default worktree with delete_branch=true must delete its branch"
    );
    assert!(!legacy_wt.exists());
}

#[test]
fn env_lookup_honors_grein_worktree_dir_over_grein_data_dir() {
    let temp = TempDir::new().expect("tempdir");
    let repo = init_git_repo(temp.path(), "env-wt-repo");
    let data_dir = temp.path().join("data-dir");
    let wt_override = temp.path().join("wt-env-override");

    let data_str = data_dir.to_string_lossy().into_owned();
    let wt_str = wt_override.to_string_lossy().into_owned();
    let driver = GitWorktreeDriver::with_env_lookup(Arc::new(move |key| match key {
        "GREIN_WORKTREE_DIR" => Some(wt_str.clone()),
        "GREIN_DATA_DIR" => Some(data_str.clone()),
        _ => None,
    }));

    let wt = driver
        .open_thread_worktree(&repo, "t-wt-env", None)
        .expect("open worktree via GREIN_WORKTREE_DIR");
    let canon_wt_override = fs::canonicalize(&wt_override).expect("canon wt override");
    assert!(wt.starts_with(&canon_wt_override));
    assert!(!data_dir.exists());
}

#[test]
fn explicit_worktrees_base_override_and_sandbox_do_not_treat_host_default_worktrees_as_managed() {
    let _lock = ENV_LOCK.lock().expect("env lock");
    let _guard = EnvGuard::capture(&["GREIN_WORKTREE_DIR", "GREIN_DATA_DIR"]);

    let temp = TempDir::new().expect("tempdir");
    let host_data = temp.path().join("host-data");
    let sandbox_wt_base = temp.path().join("sandbox-wt");
    fs::create_dir_all(&host_data).expect("mkdir host data");
    fs::create_dir_all(&sandbox_wt_base).expect("mkdir sandbox wt");

    EnvGuard::set("GREIN_WORKTREE_DIR", None);
    EnvGuard::set("GREIN_DATA_DIR", Some(&host_data));

    let repo = init_git_repo(temp.path(), "sandbox-isolation-repo");
    let host_driver = GitWorktreeDriver::new();
    let host_wt = host_driver
        .open_thread_worktree(&repo, "host-thread", None)
        .expect("create host default worktree");

    let sandbox_driver = GitWorktreeDriver::with_worktrees_base(&sandbox_wt_base);
    let sandbox_wt = sandbox_driver
        .open_thread_worktree(&repo, "sandbox-thread", None)
        .expect("create sandbox worktree");

    let sandbox_listed = sandbox_driver.list_worktrees(std::slice::from_ref(&repo), Some(&repo));
    let host_in_sandbox = sandbox_listed
        .iter()
        .find(|w| w.path == host_wt)
        .expect("host wt present in git list");
    let sandbox_in_sandbox = sandbox_listed
        .iter()
        .find(|w| w.path == sandbox_wt)
        .expect("sandbox wt present in git list");
    assert!(
        !host_in_sandbox.is_grein_managed,
        "sandbox driver must never classify host default worktree as grein-managed"
    );
    assert!(sandbox_in_sandbox.is_grein_managed);

    let explicit_repo_wt_dir =
        grein_core::paths::worktrees_dir_for_repo_with_base(&sandbox_wt_base, &repo);
    let direct_listed = grein_workspace::worktrees::list_repo_worktrees_with_base(
        &repo,
        Some(&explicit_repo_wt_dir),
    );
    let host_in_direct = direct_listed
        .iter()
        .find(|w| w.path == host_wt)
        .expect("host wt in direct override list");
    assert!(
        !host_in_direct.is_grein_managed,
        "explicit override in list_repo_worktrees_with_base must not leak host default dir"
    );

    let deleted_branch = sandbox_driver
        .remove_worktree(&repo, &host_wt, false, true)
        .expect("remove host wt without deleting its branch");
    assert_eq!(
        deleted_branch, None,
        "sandbox driver must not delete branch of unmanaged host worktree"
    );
}
