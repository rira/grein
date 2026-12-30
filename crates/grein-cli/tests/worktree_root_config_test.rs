use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;

use grein_cli::args::{InputFormatArg, SettingsArgs, SettingsCommand, SettingsImportArgs};
use grein_cli::bootstrap::adapter::InitialSessionMode;
use grein_cli::bootstrap::worktree_root::resolve_worktrees_base_for_repo_with_env;
use grein_cli::bootstrap::{
    build_engine_dependencies_with_prefs, build_registry_with_prefs, build_settings_deps,
    BootstrapConfig,
};
use grein_core::port::outbound::PreferenceRepository;
use grein_core::prefs::UserPrefsStore;
use grein_core::storage::sqlite::SqliteStorage;
use tempfile::TempDir;

static ENV_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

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
        assert!(status.success());
    }
    fs::write(root.join("README.md"), "seed\n").expect("write readme");
    for args in [&["add", "."][..], &["commit", "-m", "init"][..]] {
        let status = Command::new("git")
            .args(args)
            .current_dir(&root)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_SYSTEM", "/dev/null")
            .status()
            .expect("git commit");
        assert!(status.success());
    }
    fs::canonicalize(&root).expect("canonicalize repo")
}

fn make_config(cwd: &Path, temp_root: &Path, prefs_db: Option<PathBuf>) -> BootstrapConfig {
    BootstrapConfig {
        cwd: cwd.to_path_buf(),
        search_path: None,
        acp_config_path: None,
        agent_bin_env: Some(String::new()),
        agent_args_env: None,
        agent_auth_env: None,
        prefs_db_path: prefs_db,
        state_dir: temp_root.join("state"),
        default_db_path: temp_root.join("state/session.db"),
        default_socket_path: temp_root.join("daemon.sock"),
        initial_mode: InitialSessionMode::Terminal,
        sandbox: false,
        profile_name: None,
        worktrees_base_dir: None,
        shadow_base_dir: None,
    }
}

#[test]
fn precedence_order_sandbox_env_per_repo_global_default() {
    let temp = TempDir::new().expect("tempdir");
    let repo_a = init_git_repo(temp.path(), "repo-a");
    let repo_b = init_git_repo(temp.path(), "repo-b");

    let sandbox_dir = temp.path().join("sandbox-wt");
    let env_dir = temp.path().join("env-wt");
    let per_repo_dir = temp.path().join("per-repo-wt");
    let global_dir = temp.path().join("global-wt");

    let prefs = UserPrefsStore::in_memory().expect("in-memory prefs");
    prefs
        .set_worktree_root(Some(&global_dir))
        .expect("set global pref");
    prefs
        .set_repo_worktree_root(&repo_a, Some(&per_repo_dir))
        .expect("set per-repo pref");

    let env_str = env_dir.to_str().expect("utf8 env");

    assert_eq!(
        resolve_worktrees_base_for_repo_with_env(
            Some(&sandbox_dir),
            Some(env_str),
            None,
            Some(&prefs),
            &repo_a,
        ),
        Some(sandbox_dir.clone())
    );
    assert_eq!(
        resolve_worktrees_base_for_repo_with_env(None, Some(env_str), None, Some(&prefs), &repo_a),
        Some(env_dir)
    );
    assert_eq!(
        resolve_worktrees_base_for_repo_with_env(None, Some("  "), None, Some(&prefs), &repo_a),
        Some(per_repo_dir)
    );
    assert_eq!(
        resolve_worktrees_base_for_repo_with_env(None, None, None, Some(&prefs), &repo_b),
        Some(global_dir)
    );

    prefs.set_worktree_root(None).expect("clear global pref");
    assert_eq!(
        resolve_worktrees_base_for_repo_with_env(None, None, None, Some(&prefs), &repo_b),
        None
    );
}

#[tokio::test]
async fn bootstrap_wires_per_repo_global_env_and_sandbox_precedence_end_to_end() {
    let _lock = ENV_LOCK.lock().await;
    let _guard = EnvGuard::capture(&["GREIN_WORKTREE_DIR", "GREIN_DATA_DIR"]);

    let temp = TempDir::new().expect("tempdir");
    let default_data = temp.path().join("default-data");
    let global_wt = temp.path().join("global-wt");
    let repo_a_wt = temp.path().join("repo-a-wt");
    let env_wt = temp.path().join("env-wt");
    let sandbox_wt = temp.path().join("sandbox-wt");
    let repo_a = init_git_repo(temp.path(), "repo-a");
    let repo_b = init_git_repo(temp.path(), "repo-b");

    EnvGuard::set("GREIN_DATA_DIR", Some(&default_data));
    EnvGuard::set("GREIN_WORKTREE_DIR", None);

    let prefs: Arc<dyn PreferenceRepository> =
        Arc::new(UserPrefsStore::in_memory().expect("in-memory prefs"));
    prefs
        .set_worktree_root(Some(&global_wt))
        .expect("set global worktree_root");
    prefs
        .set_repo_worktree_root(&repo_a, Some(&repo_a_wt))
        .expect("set per-repo worktree_root");

    let config = make_config(&repo_a, temp.path(), None);
    let registry = build_registry_with_prefs(&config, Arc::clone(&prefs)).expect("registry");
    let storage = Arc::new(SqliteStorage::in_memory().expect("storage"));
    let deps =
        build_engine_dependencies_with_prefs(storage, &config, &registry, Arc::clone(&prefs));

    let wt_a = deps
        .workspace
        .open_thread_worktree(&repo_a, "e2e-repo-a", None)
        .expect("open repo a");
    let wt_b = deps
        .workspace
        .open_thread_worktree(&repo_b, "e2e-repo-b", None)
        .expect("open repo b");
    assert!(wt_a.starts_with(fs::canonicalize(&repo_a_wt).expect("canon repo a wt")));
    assert!(wt_b.starts_with(fs::canonicalize(&global_wt).expect("canon global wt")));

    let patch_port = deps.worktree_patch.as_ref().expect("worktree_patch");
    let ref_wt = patch_port
        .create_worktree_at_ref(&repo_a, "race-a", "race-branch-a", None)
        .await
        .expect("create_worktree_at_ref");
    assert!(ref_wt
        .path
        .starts_with(fs::canonicalize(&repo_a_wt).expect("canon repo a wt")));

    EnvGuard::set("GREIN_WORKTREE_DIR", Some(&env_wt));
    let env_created = deps
        .workspace
        .open_thread_worktree(&repo_a, "e2e-env-override", None)
        .expect("GREIN_WORKTREE_DIR must override prefs");
    assert!(env_created.starts_with(fs::canonicalize(&env_wt).expect("canon env wt")));

    let mut sandbox_cfg = make_config(&repo_a, temp.path(), None);
    sandbox_cfg.sandbox = true;
    sandbox_cfg.worktrees_base_dir = Some(sandbox_wt.clone());
    let sandbox_reg =
        build_registry_with_prefs(&sandbox_cfg, Arc::clone(&prefs)).expect("sandbox registry");
    let sandbox_storage = Arc::new(SqliteStorage::in_memory().expect("sandbox storage"));
    let sandbox_deps = build_engine_dependencies_with_prefs(
        sandbox_storage,
        &sandbox_cfg,
        &sandbox_reg,
        Arc::clone(&prefs),
    );
    let sb_created = sandbox_deps
        .workspace
        .open_thread_worktree(&repo_a, "e2e-sandbox", None)
        .expect("--sandbox must override GREIN_WORKTREE_DIR and prefs");
    assert!(sb_created.starts_with(fs::canonicalize(&sandbox_wt).expect("canon sandbox wt")));
    assert!(
        !default_data.exists(),
        "default data dir must remain untouched when overridden"
    );
}

#[test]
fn settings_import_rejects_invalid_worktree_root_and_accepts_valid_toml() {
    let temp = TempDir::new().expect("tempdir");
    let prefs_db = temp.path().join("config/grein.db");
    let valid_wt = temp.path().join("imported-worktrees");
    let config = make_config(temp.path(), temp.path(), Some(prefs_db.clone()));

    let invalid_file = temp.path().join("invalid.toml");
    fs::write(
        &invalid_file,
        "[workspace]\nworktree_root = \"/etc/grein-wt\"\n",
    )
    .expect("write invalid toml");
    let deps = build_settings_deps(&config, false).expect("settings deps");
    let err = grein_cli::settings_cmd::handle_settings_with(
        &SettingsArgs {
            command: SettingsCommand::Import(SettingsImportArgs {
                file: invalid_file,
                format: InputFormatArg::Auto,
                only: Vec::new(),
                replace: false,
            }),
        },
        &deps,
    )
    .expect_err("invalid worktree_root import must fail");
    assert!(err.to_string().contains("system directory"));

    let valid_file = temp.path().join("valid.toml");
    fs::write(
        &valid_file,
        format!(
            "[workspace]\nworktree_root = \"{}\"\n",
            valid_wt.to_string_lossy()
        ),
    )
    .expect("write valid toml");
    let deps_valid = build_settings_deps(&config, false).expect("settings deps valid");
    grein_cli::settings_cmd::handle_settings_with(
        &SettingsArgs {
            command: SettingsCommand::Import(SettingsImportArgs {
                file: valid_file,
                format: InputFormatArg::Auto,
                only: Vec::new(),
                replace: false,
            }),
        },
        &deps_valid,
    )
    .expect("valid worktree_root import must succeed");

    let reopened = UserPrefsStore::open(&prefs_db).expect("reopen prefs");
    assert_eq!(
        reopened.worktree_root().expect("read worktree_root"),
        Some(valid_wt)
    );
}

#[tokio::test]
async fn invalid_grein_worktree_dir_fails_closed_even_when_valid_prefs_exist() {
    let _lock = ENV_LOCK.lock().await;
    let _guard = EnvGuard::capture(&["GREIN_WORKTREE_DIR", "GREIN_DATA_DIR"]);

    let temp = TempDir::new().expect("tempdir");
    let default_data = temp.path().join("default-data");
    let global_wt = temp.path().join("valid-global-wt");
    let per_repo_wt = temp.path().join("valid-per-repo-wt");
    let repo = init_git_repo(temp.path(), "fail-closed-repo");

    EnvGuard::set("GREIN_DATA_DIR", Some(&default_data));

    let prefs: Arc<dyn PreferenceRepository> =
        Arc::new(UserPrefsStore::in_memory().expect("in-memory prefs"));
    prefs
        .set_worktree_root(Some(&global_wt))
        .expect("set valid global pref");
    prefs
        .set_repo_worktree_root(&repo, Some(&per_repo_wt))
        .expect("set valid per-repo pref");

    let config = make_config(&repo, temp.path(), None);
    let registry = build_registry_with_prefs(&config, Arc::clone(&prefs)).expect("registry");
    let storage = Arc::new(SqliteStorage::in_memory().expect("storage"));
    let deps =
        build_engine_dependencies_with_prefs(storage, &config, &registry, Arc::clone(&prefs));

    for bad_env in ["/etc", "relative/path"] {
        EnvGuard::set("GREIN_WORKTREE_DIR", Some(Path::new(bad_env)));
        let err = deps
            .workspace
            .open_thread_worktree(&repo, "t-fail-closed", None)
            .expect_err(&format!(
                "invalid GREIN_WORKTREE_DIR={bad_env:?} must fail closed"
            ));
        assert!(err.to_string().contains("invalid worktree root"));
    }

    assert!(
        !global_wt.exists(),
        "must not fall back to global pref when GREIN_WORKTREE_DIR is invalid"
    );
    assert!(
        !per_repo_wt.exists(),
        "must not fall back to per-repo pref when GREIN_WORKTREE_DIR is invalid"
    );
    assert!(
        !default_data.exists(),
        "must not fall back to default dir when GREIN_WORKTREE_DIR is invalid"
    );
}
