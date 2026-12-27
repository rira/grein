use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use crate::client::connect_to_daemon;
use crate::daemon::*;
use crate::engine::{
    AgentTurnPort, EngineEventPort, InProcessEngine, ShellUseCasePort, TerminalPtyUseCasePort,
    ThreadUseCasePort, UnixSocketEngineClient, WorktreeUseCasePort,
};
use grein_core::port::dto::TuiEngineEvent;
use serde_json::{json, Value};
use tokio::net::UnixStream;
use tokio::time::timeout;

#[cfg(test)]
mod global_path_tests {
    use super::*;

    #[test]
    fn default_paths_resolve_to_global_state_and_socket_locations() {
        let temp = tempfile::tempdir().expect("tempdir");
        let _xdg = crate::test_env::isolate_xdg_blocking(temp.path());

        assert_eq!(default_state_dir(), grein_core::paths::global_state_dir());
        assert_eq!(
            default_db_path(),
            grein_core::paths::global_session_db_path()
        );
        assert_eq!(
            default_socket_path(),
            grein_core::paths::global_daemon_socket_path()
        );
        assert_eq!(
            default_daemon_log_path(),
            grein_core::paths::global_daemon_log_path()
        );
        assert_eq!(
            default_db_path().file_name().and_then(|n| n.to_str()),
            Some("session.db")
        );
        assert_eq!(
            default_socket_path().file_name().and_then(|n| n.to_str()),
            Some("daemon.sock")
        );
        assert_eq!(
            default_daemon_log_path()
                .file_name()
                .and_then(|n| n.to_str()),
            Some("daemon.log")
        );
    }

    #[test]
    fn resolve_workspace_anchor_prefers_nested_shadow_over_outer_git_repo() {
        let temp = tempfile::tempdir().expect("tempdir");
        let outer_repo = temp.path().join("outer-git-repo");
        std::fs::create_dir_all(&outer_repo).expect("mkdir outer");
        for args in [
            vec!["init"],
            vec!["config", "user.name", "Grein Test"],
            vec!["config", "user.email", "test@grein.dev"],
        ] {
            let status = std::process::Command::new("git")
                .args(&args)
                .current_dir(&outer_repo)
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .env("GIT_CONFIG_SYSTEM", "/dev/null")
                .status()
                .expect("git");
            assert!(status.success());
        }
        std::fs::write(outer_repo.join("root.txt"), "outer\n").expect("write");
        for args in [vec!["add", "."], vec!["commit", "-m", "init"]] {
            let status = std::process::Command::new("git")
                .args(&args)
                .current_dir(&outer_repo)
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .env("GIT_CONFIG_SYSTEM", "/dev/null")
                .status()
                .expect("git");
            assert!(status.success());
        }

        let primary_non_git = temp.path().join("plain-primary");
        std::fs::create_dir_all(primary_non_git.join("sub")).expect("mkdir primary");
        std::fs::write(primary_non_git.join("sub/file.txt"), "shadowed\n").expect("write");
        let canon_primary = std::fs::canonicalize(&primary_non_git).expect("canon primary");

        let shadow_base = outer_repo.join(".cache/grein/shadow/plain-key");
        let snap = grein_workspace::shadow::ShadowSnapshot::create_in_base(
            &primary_non_git,
            &shadow_base,
            "thread-nested",
        )
        .expect("create nested shadow");

        assert_eq!(resolve_workspace_anchor(snap.shadow_path()), canon_primary);
        assert_eq!(
            resolve_workspace_anchor(&snap.shadow_path().join("sub")),
            canon_primary
        );
    }

    #[test]
    fn ensure_secure_socket_parent_sets_0700_tightens_perms_rejects_symlinks_and_allows_tmp() {
        use std::os::unix::fs::PermissionsExt;

        let temp = tempfile::tempdir().expect("tempdir");

        let new_run = temp.path().join("new-run");
        ensure_secure_socket_parent(&new_run.join("daemon.sock")).expect("create 0700 dir");
        let new_mode = std::fs::symlink_metadata(&new_run)
            .expect("meta")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(new_mode, 0o700);

        let loose_run = temp.path().join("loose-run");
        std::fs::create_dir_all(&loose_run).expect("mkdir loose");
        std::fs::set_permissions(&loose_run, std::fs::Permissions::from_mode(0o755))
            .expect("chmod 755");
        ensure_secure_socket_parent(&loose_run.join("daemon.sock")).expect("tighten 0755 -> 0700");
        let tightened = std::fs::symlink_metadata(&loose_run)
            .expect("meta")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(tightened, 0o700);

        let link_run = temp.path().join("link-run");
        std::os::unix::fs::symlink(&new_run, &link_run).expect("symlink dir");
        let sym_err = ensure_secure_socket_parent(&link_run.join("daemon.sock"))
            .expect_err("symlink runtime dir must be rejected");
        assert_eq!(sym_err.kind(), std::io::ErrorKind::PermissionDenied);

        ensure_secure_socket_parent(Path::new("/tmp/grein-test-tmp-sock.sock"))
            .expect("/tmp socket parent must be allowed");
    }

    #[test]
    fn prepare_daemon_socket_rejects_symlinks_including_broken_symlinks() {
        let temp = tempfile::tempdir().expect("tempdir");
        let target = temp.path().join("do-not-touch.txt");
        std::fs::write(&target, "preserve\n").expect("write target");

        let live_sym = temp.path().join("live.sock");
        std::os::unix::fs::symlink(&target, &live_sym).expect("live symlink");
        let err_live = prepare_daemon_socket(&live_sym).expect_err("reject live symlink");
        assert_eq!(err_live.kind(), std::io::ErrorKind::PermissionDenied);
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "preserve\n");

        let broken_sym = temp.path().join("broken.sock");
        std::os::unix::fs::symlink(temp.path().join("missing"), &broken_sym)
            .expect("broken symlink");
        let err_broken = prepare_daemon_socket(&broken_sym).expect_err("reject broken symlink");
        assert_eq!(err_broken.kind(), std::io::ErrorKind::PermissionDenied);
        assert!(std::fs::symlink_metadata(&broken_sym).is_ok());
    }

    #[tokio::test]
    async fn bound_daemon_socket_and_pid_have_0600_perms_and_reject_symlinked_pid() {
        use std::os::unix::fs::PermissionsExt;

        let temp = tempfile::tempdir().expect("tempdir");
        let sock = temp.path().join("perm.sock");
        let pid_path = pid_path_for_socket(&sock);
        let engine = Arc::new(InProcessEngine::in_memory().expect("in-memory engine"));
        let (tx, rx) = tokio::sync::oneshot::channel::<()>();

        let sock_clone = sock.clone();
        let eng_clone = Arc::clone(&engine);
        let handle = tokio::spawn(async move {
            run_daemon_with_engine_until(
                sock_clone,
                eng_clone,
                async move {
                    let _ = rx.await;
                },
                || async {},
            )
            .await
        });

        for _ in 0..100 {
            if std::fs::symlink_metadata(&pid_path).is_ok() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(15)).await;
        }
        let sock_mode = std::fs::symlink_metadata(&sock)
            .expect("sock meta")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(sock_mode, 0o600, "bound daemon.sock must have 0o600 mode");
        let pid_mode = std::fs::symlink_metadata(&pid_path)
            .expect("pid meta")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(pid_mode, 0o600, "pid file must have 0o600 mode");

        let _ = tx.send(());
        handle.await.expect("join").expect("clean daemon exit");

        let secret = temp.path().join("secret.txt");
        std::fs::write(&secret, "untouched\n").expect("write secret");
        std::os::unix::fs::symlink(&secret, &pid_path).expect("symlink pid");
        let err = run_daemon_with_engine_until(
            sock.clone(),
            engine,
            std::future::pending::<()>(),
            || async {},
        )
        .await
        .expect_err("symlink pid_path must fail");
        assert!(err.to_string().contains("symlink pid path"));
        assert_eq!(std::fs::read_to_string(&secret).unwrap(), "untouched\n");
    }
}

async fn wait_for_socket_ready(socket_path: &Path) {
    for _ in 0..50 {
        if socket_path.exists() && UnixStream::connect(socket_path).await.is_ok() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[tokio::test]
async fn test_daemon_socket_rpc_methods_and_live_event_subscription() {
    let temp = tempfile::tempdir().expect("tempdir");
    let socket_path = temp.path().join("daemon.sock");
    let db_path = temp.path().join("session.db");

    let sock_clone = socket_path.clone();
    let db_clone = db_path.clone();
    let server = tokio::spawn(async move {
        let _ = run_daemon_with_socket_and_db(sock_clone, db_clone).await;
    });

    wait_for_socket_ready(&socket_path).await;

    let client = UnixSocketEngineClient::connect(&socket_path)
        .await
        .expect("connect UnixSocketEngineClient");
    let mut rx = client
        .subscribe_events()
        .await
        .expect("subscribe")
        .expect("live socket event receiver");

    let main = client.ensure_main_thread().await.expect("ensure main");
    assert_eq!(main.title, "Main");

    let forked = client
        .fork_thread_with_title(Some(&main.thread_id), Some("socket-branch"))
        .await
        .expect("fork");
    assert_eq!(forked.custom_name.as_deref(), Some("socket-branch"));
    assert_eq!(forked.title, "Branch 2");

    let shell_res = client
        .run_shell_command(&main.thread_id, "printf 'via-socket'")
        .await
        .expect("shell");
    assert_eq!(shell_res.stdout, "via-socket");

    let mut seen = Vec::new();
    for _ in 0..8 {
        if let Ok(Some(ev)) = timeout(Duration::from_millis(300), rx.recv()).await {
            let done = matches!(ev, TuiEngineEvent::ShellOutput { .. });
            seen.push(ev);
            if done {
                break;
            }
        } else {
            break;
        }
    }
    assert!(seen.iter().any(|e| matches!(
        e,
        TuiEngineEvent::ThreadCreated { thread } if thread.id == forked.thread_id
    )));
    assert!(seen.iter().any(|e| matches!(
        e,
        TuiEngineEvent::ThreadMetadataUpdated { meta } if meta.len() == 3
    )));
    assert!(seen.iter().any(|e| matches!(
        e,
        TuiEngineEvent::ShellOutput { stdout, .. } if stdout == "via-socket"
    )));

    let socket_meta = client.thread_metadata().await.expect("thread_metadata");
    assert_eq!(socket_meta.len(), 3);
    assert_eq!(
        socket_meta[2].parent_thread_id.as_deref(),
        Some(main.thread_id.as_str())
    );

    let mut raw_client = connect_to_daemon(&socket_path)
        .await
        .expect("connect DaemonClient");
    let meta_val = raw_client
        .session_thread_metadata()
        .await
        .expect("session_thread_metadata");
    assert_eq!(meta_val["result"].as_array().unwrap().len(), 3);
    let threads_val = raw_client
        .session_list_threads()
        .await
        .expect("session_list_threads");
    assert_eq!(threads_val["result"].as_array().unwrap().len(), 3);
    let bb_removed = raw_client
        .json_rpc("blackboard.list", json!({}))
        .await
        .expect("blackboard.list rpc");
    assert_eq!(bb_removed["error"]["code"], -32601);
    let root_join_err = raw_client
        .session_merge_thread(&main.thread_id)
        .await
        .expect("root join rpc");
    assert_eq!(root_join_err["error"]["code"], -32602);
    let merged_val = raw_client
        .session_merge_thread(&forked.thread_id)
        .await
        .expect("session_merge_thread");
    assert_eq!(merged_val["result"]["merged"], true);

    let deleted_val = raw_client
        .session_delete_thread(&forked.thread_id)
        .await
        .expect("session_delete_thread");
    assert_eq!(
        deleted_val["result"]["next_active_thread_id"],
        main.thread_id
    );
    assert_eq!(client.list_threads().await.expect("after delete").len(), 2);

    let root2_val = raw_client
        .session_create_root_thread(Some("Second Root"))
        .await
        .expect("session_create_root_thread");
    let root2_id = root2_val["result"]["thread_id"]
        .as_str()
        .expect("root2 id")
        .to_string();
    assert_eq!(root2_val["result"]["custom_name"], "Second Root");
    assert_eq!(root2_val["result"]["title"], "Root 2");

    let cleared_val = raw_client
        .session_rename_thread(&root2_id, "")
        .await
        .expect("clear session_rename_thread");
    assert_eq!(cleared_val["result"]["custom_name"], Value::Null);
    assert_eq!(cleared_val["result"]["title"], "Root 2");

    let renamed_val = raw_client
        .session_rename_thread(&root2_id, "Renamed Root")
        .await
        .expect("session_rename_thread");
    assert_eq!(renamed_val["result"]["custom_name"], "Renamed Root");
    assert_eq!(renamed_val["result"]["title"], "Root 2");

    let forked2 = client
        .fork_thread_with_title(Some(&root2_id), Some("Socket Join Branch"))
        .await
        .expect("fork2");
    let joined_val = raw_client
        .session_merge_thread_with_summary(
            &forked2.thread_id,
            Some(&main.thread_id),
            Some("Decided over JSON-RPC"),
        )
        .await
        .expect("session_merge_thread_with_summary");
    assert_eq!(joined_val["result"]["merged"], true);

    let mut post_events = Vec::new();
    while let Ok(Some(ev)) = timeout(Duration::from_millis(150), rx.recv()).await {
        post_events.push(ev);
    }
    assert!(post_events.iter().any(|e| matches!(
        e,
        TuiEngineEvent::ThreadCustomNameUpdated { thread_id, custom_name }
            if thread_id == &root2_id && custom_name.is_none()
    )));
    assert!(post_events.iter().any(|e| matches!(
        e,
        TuiEngineEvent::ThreadCustomNameUpdated { thread_id, custom_name }
            if thread_id == &root2_id && custom_name.as_deref() == Some("Renamed Root")
    )));
    assert!(post_events.iter().any(|e| matches!(
        e,
        TuiEngineEvent::ThreadMerged { thread_id, target_thread_id, summary, .. }
            if thread_id == &forked2.thread_id
                && target_thread_id == &main.thread_id
                && summary == "Decided over JSON-RPC"
    )));

    let term_rpc = raw_client
        .session_create_terminal(Some(&main.thread_id), Some("Daemon Term"), None, 24, 90)
        .await
        .expect("session_create_terminal");
    let term_id = term_rpc["result"]["thread_id"]
        .as_str()
        .expect("term_id")
        .to_string();
    assert_eq!(term_rpc["result"]["custom_name"], "Daemon Term");
    assert_eq!(term_rpc["result"]["title"], "Terminal");

    let resize_rpc = raw_client
        .session_pty_resize(&term_id, 26, 96)
        .await
        .expect("session_pty_resize");
    assert_eq!(resize_rpc["result"]["ok"], true);

    let write_rpc = raw_client
        .session_pty_write(&term_id, b"printf '\\nRPC_%s\\n' 'TERM_OK'\n")
        .await
        .expect("session_pty_write");
    assert_eq!(write_rpc["result"]["ok"], true);

    let mut saw_rpc_term_ok = false;
    let mut last_screen = String::new();
    for _ in 0..150 {
        let snap_rpc = raw_client
            .session_pty_snapshot(&term_id, 26, 96)
            .await
            .expect("session_pty_snapshot");
        let snap: grein_core::port::dto::PtyScreenSnapshot =
            serde_json::from_value(snap_rpc["result"].clone()).expect("decode PtyScreenSnapshot");
        assert_eq!(snap.rows, 26);
        assert_eq!(snap.cols, 96);
        last_screen = snap.plain_text();
        if last_screen.lines().any(|l| l.trim() == "RPC_TERM_OK") {
            saw_rpc_term_ok = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
    assert!(
        saw_rpc_term_ok,
        "DaemonClient PTY RPCs must drive live PTY; last screen:\n{last_screen}"
    );

    let wt_err_rpc = raw_client
        .session_ensure_thread_worktree("nonexistent-thread-id")
        .await
        .expect("session_ensure_thread_worktree on unknown thread");
    assert_eq!(wt_err_rpc["error"]["code"], -32004);

    let wt_missing_rpc = raw_client
        .json_rpc("session.ensure_thread_worktree", json!({}))
        .await
        .expect("session_ensure_thread_worktree without thread_id");
    assert_eq!(wt_missing_rpc["error"]["code"], -32602);

    server.abort();
    let _ = server.await;
}

#[tokio::test]
async fn test_daemon_socket_pty_scroll_and_restart_round_trip() {
    let temp = tempfile::tempdir().expect("tempdir");
    let work_dir = temp.path().join("daemon_ws");
    std::fs::create_dir_all(&work_dir).expect("mkdir");
    let canonical_work = std::fs::canonicalize(&work_dir).expect("canonical");
    let socket_path = temp.path().join("pty_rpc.sock");
    let db_path = temp.path().join("pty_rpc.db");

    let sock_clone = socket_path.clone();
    let db_clone = db_path.clone();
    let server = tokio::spawn(async move {
        let _ = run_daemon_with_socket_and_db(sock_clone, db_clone).await;
    });

    wait_for_socket_ready(&socket_path).await;

    let client = UnixSocketEngineClient::connect(&socket_path)
        .await
        .expect("connect UnixSocketEngineClient");
    let mut raw_client = connect_to_daemon(&socket_path)
        .await
        .expect("connect DaemonClient");

    let main = client.ensure_main_thread().await.expect("ensure main");
    let term = client
        .create_terminal(
            Some(&main.thread_id),
            Some("RPC Scroll Term"),
            Some(&canonical_work.to_string_lossy()),
            24,
            80,
        )
        .await
        .expect("create_terminal");

    client
        .pty_write(
            &term.thread_id,
            b"printf '\\n'; i=1; while [ \"$i\" -le 50 ]; do printf \"DAEMON_L_%02d\\n\" \"$i\"; i=$((i+1)); done; printf \"DAEMON_%s\" \"READY\"; read -r grein_pause; exit 7\n".to_vec(),
        )
        .await
        .expect("pty_write");

    let mut saw_50 = false;
    for _ in 0..150 {
        let snap = client
            .pty_snapshot(&term.thread_id, 24, 80)
            .await
            .expect("pty_snapshot");
        let text = snap.plain_text();
        if text.lines().any(|l| l.trim() == "DAEMON_L_50")
            && text.lines().any(|l| l.trim() == "DAEMON_READY")
        {
            saw_50 = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(saw_50, "expected DAEMON_L_50 in daemon PTY snapshot");

    let scroll_rpc = raw_client
        .session_pty_scroll(&term.thread_id, 10)
        .await
        .expect("session_pty_scroll rpc");
    let scroll_snap: grein_core::port::dto::PtyScreenSnapshot =
        serde_json::from_value(scroll_rpc["result"].clone()).expect("decode scroll snapshot");
    assert_eq!(scroll_snap.scrollback_offset, 10);

    let scroll_back = client
        .pty_scroll(&term.thread_id, -10)
        .await
        .expect("UnixSocketEngineClient::pty_scroll -10");
    assert_eq!(scroll_back.scrollback_offset, 0);

    client
        .pty_write(&term.thread_id, b"\n".to_vec())
        .await
        .expect("pty_write exit 7");

    let mut saw_exited = false;
    for _ in 0..150 {
        let snap = client
            .pty_snapshot(&term.thread_id, 24, 80)
            .await
            .expect("pty_snapshot exited");
        if snap.exited && snap.exit_code == Some(7) {
            saw_exited = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(saw_exited, "expected exited == true, exit_code == Some(7)");

    let restart_rpc = raw_client
        .session_pty_restart(&term.thread_id, 28, 100)
        .await
        .expect("session_pty_restart rpc");
    let restart_snap: grein_core::port::dto::PtyScreenSnapshot =
        serde_json::from_value(restart_rpc["result"].clone()).expect("decode restart snapshot");
    assert!(!restart_snap.exited);
    assert_eq!(restart_snap.exit_code, None);
    assert_eq!((restart_snap.rows, restart_snap.cols), (28, 100));

    let restart_via_client = client
        .pty_restart(&term.thread_id, 30, 240)
        .await
        .expect("UnixSocketEngineClient::pty_restart");
    assert!(!restart_via_client.exited);
    assert_eq!(restart_via_client.exit_code, None);
    assert_eq!(
        (restart_via_client.rows, restart_via_client.cols),
        (30, 240)
    );

    client
        .pty_write(
            &term.thread_id,
            b"printf '\\nDAEMON_RESTART_PWD=%s\\n' \"$(pwd)\"\n".to_vec(),
        )
        .await
        .expect("pty_write after restart");
    let expected_pwd = format!("DAEMON_RESTART_PWD={}", canonical_work.to_string_lossy());
    let mut saw_pwd = false;
    for _ in 0..150 {
        let snap = client
            .pty_snapshot(&term.thread_id, 30, 240)
            .await
            .expect("pty_snapshot after restart");
        if !snap.exited && snap.plain_text().lines().any(|l| l.trim() == expected_pwd) {
            saw_pwd = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(
        saw_pwd,
        "restarted daemon PTY must execute commands in persisted cwd"
    );

    server.abort();
    let _ = server.await;
}

#[tokio::test]
async fn test_daemon_socket_worktree_rpc_round_trip() {
    use crate::engine::InProcessEngine;

    let temp = tempfile::tempdir().expect("tempdir");
    let _xdg = crate::test_env::isolate_xdg(temp.path()).await;
    let canon_temp = std::fs::canonicalize(temp.path()).expect("canon temp");
    let repo_dir = temp.path().join("repo");
    std::fs::create_dir_all(&repo_dir).expect("mkdir repo");
    for args in [
        vec!["init"],
        vec!["config", "user.name", "Grein Test"],
        vec!["config", "user.email", "test@grein.dev"],
    ] {
        let status = std::process::Command::new("git")
            .args(&args)
            .current_dir(&repo_dir)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_SYSTEM", "/dev/null")
            .status()
            .expect("run git setup");
        assert!(status.success(), "git setup failed: {args:?}");
    }
    std::fs::write(repo_dir.join("README.md"), "base line\n").expect("write README");
    for args in [vec!["add", "."], vec!["commit", "-m", "Initial commit"]] {
        let status = std::process::Command::new("git")
            .args(&args)
            .current_dir(&repo_dir)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_SYSTEM", "/dev/null")
            .status()
            .expect("run git commit");
        assert!(status.success(), "git commit failed: {args:?}");
    }
    let canonical_repo = std::fs::canonicalize(&repo_dir).expect("canonical repo");
    let canonical_repo_str = canonical_repo.to_string_lossy().to_string();

    let socket_path = temp.path().join("worktree_rpc.sock");
    let db_path = temp.path().join("worktree_rpc.db");
    let engine = std::sync::Arc::new(
        InProcessEngine::open_with_config(&db_path, canonical_repo.clone(), None)
            .expect("open engine"),
    );

    let sock_clone = socket_path.clone();
    let engine_clone = std::sync::Arc::clone(&engine);
    let server = tokio::spawn(async move {
        let _ = run_daemon_with_engine(sock_clone, engine_clone).await;
    });

    wait_for_socket_ready(&socket_path).await;

    let client = UnixSocketEngineClient::connect(&socket_path)
        .await
        .expect("connect UnixSocketEngineClient");
    let mut raw_client = connect_to_daemon(&socket_path)
        .await
        .expect("connect DaemonClient");

    let main = client.ensure_main_thread().await.expect("ensure main");
    let branch = client
        .fork_thread_with_title(Some(&main.thread_id), Some("feat/socket-wt"))
        .await
        .expect("fork branch");
    let wt_path = client
        .ensure_thread_worktree(&branch.thread_id)
        .await
        .expect("ensure_thread_worktree");
    assert!(
        std::path::Path::new(&wt_path).starts_with(&canon_temp),
        "worktree {wt_path} must stay isolated inside {}",
        canon_temp.display()
    );
    assert!(std::path::Path::new(&wt_path).join(".git").exists());

    let worktrees = client.list_worktrees().await.expect("list_worktrees");
    assert!(worktrees.len() >= 2);
    let primary = worktrees
        .iter()
        .find(|w| w.path == canonical_repo_str)
        .expect("primary entry");
    assert!(primary.is_primary);
    assert!(primary.attached_thread_ids.contains(&main.thread_id));
    assert!(!primary.attached_thread_ids.contains(&branch.thread_id));

    let wt_entry = worktrees
        .iter()
        .find(|w| w.path == wt_path)
        .expect("worktree entry");
    assert!(wt_entry.is_grein_managed);
    assert_eq!(wt_entry.attached_thread_ids, vec![branch.thread_id.clone()]);

    let raw_list = raw_client
        .session_list_worktrees()
        .await
        .expect("session_list_worktrees rpc");
    assert_eq!(
        raw_list["result"].as_array().expect("result array").len(),
        worktrees.len()
    );

    std::fs::write(
        std::path::Path::new(&wt_path).join("README.md"),
        "modified via socket\n",
    )
    .expect("modify README");
    let diff_client = client
        .worktree_diff_preview(&wt_path)
        .await
        .expect("worktree_diff_preview");
    assert!(
        diff_client.contains("modified via socket"),
        "unexpected diff preview: {diff_client}"
    );
    let diff_rpc = raw_client
        .session_worktree_diff_preview(&wt_path)
        .await
        .expect("session_worktree_diff_preview rpc");
    assert!(diff_rpc["result"]["diff"]
        .as_str()
        .expect("diff string")
        .contains("modified via socket"));

    let switched_rpc = raw_client
        .session_switch_thread_worktree(&branch.thread_id, &canonical_repo_str)
        .await
        .expect("session_switch_thread_worktree rpc");
    assert_eq!(switched_rpc["result"]["cwd"], canonical_repo_str);

    let switched_back = client
        .switch_thread_worktree(&branch.thread_id, &wt_path)
        .await
        .expect("switch_thread_worktree back");
    assert_eq!(switched_back, wt_path);

    let dirty_remove_rpc = raw_client
        .session_remove_worktree(&wt_path, false)
        .await
        .expect("dirty session_remove_worktree rpc");
    assert_eq!(dirty_remove_rpc["error"]["code"], -32602);
    assert!(std::path::Path::new(&wt_path).exists());

    client
        .remove_worktree(&wt_path, true)
        .await
        .expect("force remove_worktree");
    assert!(!std::path::Path::new(&wt_path).exists());

    let after_remove = client.list_worktrees().await.expect("list after remove");
    assert!(!after_remove.iter().any(|w| w.path == wt_path));
    let primary_after = after_remove
        .iter()
        .find(|w| w.path == canonical_repo_str)
        .expect("primary after");
    assert!(primary_after
        .attached_thread_ids
        .contains(&branch.thread_id));

    let prune_rpc = raw_client
        .session_prune_worktrees()
        .await
        .expect("session_prune_worktrees rpc");
    assert!(prune_rpc["result"]["summary"].is_string());
    let _ = client.prune_worktrees().await.expect("prune_worktrees");

    server.abort();
    let _ = server.await;
}

#[tokio::test]
async fn test_daemon_socket_rename_thread_dedicated_and_blank_clear() {
    use crate::engine::{AcpBackendConfig, InProcessEngine};

    let temp = tempfile::tempdir().expect("tempdir");
    let script_path = temp.path().join("slow_acp.sh");
    let script = r#"#!/bin/sh
while IFS= read -r line; do
    rest=${line#*\"id\":}; id=${rest%%,*}; id=${id%%\}*}
    case "$line" in
        *'"method":"initialize"'*)
            printf '{"jsonrpc":"2.0","id":%s,"result":{"protocolVersion":1,"agentInfo":{"name":"slow","version":"1.0"},"authMethods":[],"agentCapabilities":{}}}\n' "$id"
            ;;
        *'"method":"session/new"'*)
            printf '{"jsonrpc":"2.0","id":%s,"result":{"sessionId":"sess-slow"}}\n' "$id"
            ;;
        *'"method":"session/prompt"'*)
            sleep 0.4
            printf '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"sess-slow","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"slow reply"}}}}\n'
            printf '{"jsonrpc":"2.0","id":%s,"result":{"stopReason":"end_turn"}}\n' "$id"
            ;;
    esac
done
"#;
    crate::test_env::write_executable_script(&script_path, script);

    let socket_path = temp.path().join("dedicated_rename.sock");
    let db_path = temp.path().join("dedicated_rename.db");
    let cfg = AcpBackendConfig {
        command: script_path.to_string_lossy().into_owned(),
        args: Vec::new(),
        auth_method: None,
        cwd: temp.path().to_path_buf(),
    };
    let engine = Arc::new(
        InProcessEngine::open_with_config(&db_path, temp.path().to_path_buf(), Some(cfg))
            .expect("open engine"),
    );

    let sock_clone = socket_path.clone();
    let engine_clone = Arc::clone(&engine);
    let server = tokio::spawn(async move {
        let _ = run_daemon_with_engine(sock_clone, engine_clone).await;
    });

    wait_for_socket_ready(&socket_path).await;

    let client = Arc::new(
        UnixSocketEngineClient::connect(&socket_path)
            .await
            .expect("connect"),
    );
    let mut rx = client
        .subscribe_events()
        .await
        .expect("subscribe")
        .expect("receiver");

    let main = client.ensure_main_thread().await.expect("ensure main");

    // Hold the shared socket `io` lock with an in-flight slow turn.
    let turn_client = Arc::clone(&client);
    let turn_tid = main.thread_id.clone();
    let turn_handle = tokio::spawn(async move {
        turn_client
            .send_turn_for_thread(&turn_tid, "slow prompt")
            .await
    });
    tokio::time::sleep(Duration::from_millis(40)).await;

    // `rename_thread` must bypass `self.io` via `call_dedicated_typed` and finish promptly.
    let renamed = timeout(
        Duration::from_millis(200),
        client.rename_thread(&main.thread_id, "Terminal"),
    )
    .await
    .expect("dedicated rename must not block behind in-flight turn")
    .expect("rename_thread");
    assert_eq!(renamed.custom_name.as_deref(), Some("Terminal"));
    assert_eq!(renamed.title, "Main");

    turn_handle
        .await
        .expect("turn join")
        .expect("slow turn completes");

    let cleared = client
        .rename_thread(&main.thread_id, "")
        .await
        .expect("blank rename clears custom_name");
    assert_eq!(cleared.custom_name, None);
    assert_eq!(cleared.title, "Main");

    let mut events = Vec::new();
    while let Ok(Some(ev)) = timeout(Duration::from_millis(150), rx.recv()).await {
        events.push(ev);
    }
    assert!(events.iter().any(|e| matches!(
        e,
        TuiEngineEvent::ThreadCustomNameUpdated { thread_id, custom_name }
            if thread_id == &main.thread_id && custom_name.as_deref() == Some("Terminal")
    )));
    assert!(events.iter().any(|e| matches!(
        e,
        TuiEngineEvent::ThreadCustomNameUpdated { thread_id, custom_name }
            if thread_id == &main.thread_id && custom_name.is_none()
    )));

    server.abort();
    let _ = server.await;
}
