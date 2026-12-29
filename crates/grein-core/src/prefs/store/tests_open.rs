use std::path::{Path, PathBuf};

use uuid::Uuid;

use super::*;
use crate::error::CoreError;

#[cfg(unix)]
fn make_temp_dir(prefix: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("{prefix}-{}", Uuid::now_v7()));
    std::fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

#[cfg(unix)]
fn acquire_write_lock(file: &std::fs::File, start: i64, len: i64) {
    use std::os::unix::io::AsRawFd;

    let flock = libc::flock {
        l_type: libc::F_WRLCK as libc::c_short,
        l_whence: libc::SEEK_SET as libc::c_short,
        l_start: start,
        l_len: len,
        l_pid: 0,
    };
    let rc = unsafe { libc::fcntl(file.as_raw_fd(), libc::F_SETLK, &flock) };
    assert_eq!(rc, 0, "F_SETLK failed: {}", std::io::Error::last_os_error());
}

#[cfg(unix)]
fn probe_write_lock_held_by_other_process(path: &Path, start: i64, len: i64) -> bool {
    let exe = std::env::current_exe().expect("current test exe");
    let mut child = std::process::Command::new(exe)
        .args([
            "--exact",
            "prefs::store::tests_open::fcntl_lock_probe_helper",
            "--nocapture",
        ])
        .env("GREIN_TEST_LOCK_PROBE_PATH", path)
        .env("GREIN_TEST_LOCK_PROBE_START", start.to_string())
        .env("GREIN_TEST_LOCK_PROBE_LEN", len.to_string())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .expect("spawn lock probe child");

    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        if let Some(status) = child.try_wait().expect("poll lock probe child") {
            let output = child.wait_with_output().expect("read lock probe output");
            assert!(status.success(), "lock probe child failed: {output:?}");
            return String::from_utf8_lossy(&output.stdout).contains("LOCK_CONFLICT=true");
        }
        if std::time::Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!("lock probe child timed out");
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

#[cfg(unix)]
#[test]
fn fcntl_lock_probe_helper() {
    use std::os::unix::io::AsRawFd;

    let Ok(path) = std::env::var("GREIN_TEST_LOCK_PROBE_PATH") else {
        return;
    };
    let start: i64 = std::env::var("GREIN_TEST_LOCK_PROBE_START")
        .expect("probe start")
        .parse()
        .expect("parse start");
    let len: i64 = std::env::var("GREIN_TEST_LOCK_PROBE_LEN")
        .expect("probe len")
        .parse()
        .expect("parse len");

    let file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(&path)
        .expect("open probe target");
    let mut flock = libc::flock {
        l_type: libc::F_WRLCK as libc::c_short,
        l_whence: libc::SEEK_SET as libc::c_short,
        l_start: start,
        l_len: len,
        l_pid: 0,
    };
    let rc = unsafe { libc::fcntl(file.as_raw_fd(), libc::F_GETLK, &mut flock) };
    assert_eq!(rc, 0, "F_GETLK failed: {}", std::io::Error::last_os_error());
    println!(
        "LOCK_CONFLICT={}",
        flock.l_type != libc::F_UNLCK as libc::c_short
    );
}

#[cfg(unix)]
#[test]
fn user_prefs_store_open_preserves_fcntl_locks_on_0600_db_and_sidecars() {
    use std::os::unix::fs::PermissionsExt;

    let dir = make_temp_dir("grein-prefs-locks");
    let db_path = dir.join("grein.db");
    let store = UserPrefsStore::open(&db_path).expect("initial open");
    store
        .set_theme("dracula")
        .expect("write pref to create wal/shm");
    let wal_path = sidecar_path(&db_path, "-wal");
    let shm_path = sidecar_path(&db_path, "-shm");
    for p in [&db_path, &wal_path, &shm_path] {
        std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o600)).expect("chmod 0600");
    }

    let db_holder = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(&db_path)
        .expect("open db holder");
    let wal_holder = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(&wal_path)
        .expect("open wal holder");
    let shm_holder = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(&shm_path)
        .expect("open shm holder");

    let lock_offset = 0x2000_0000_i64;
    acquire_write_lock(&db_holder, lock_offset, 1);
    acquire_write_lock(&wal_holder, lock_offset, 1);
    acquire_write_lock(&shm_holder, lock_offset, 1);

    let reopened = UserPrefsStore::open(&db_path).expect("reopen 0600 store");

    let db_locked = probe_write_lock_held_by_other_process(&db_path, lock_offset, 1);
    let wal_locked = probe_write_lock_held_by_other_process(&wal_path, lock_offset, 1);
    let shm_locked = probe_write_lock_held_by_other_process(&shm_path, lock_offset, 1);

    let journal_dir = make_temp_dir("grein-prefs-journal-lock");
    let journal_path = journal_dir.join("standalone.db-journal");
    std::fs::write(&journal_path, b"dummy").expect("create journal sidecar");
    std::fs::set_permissions(&journal_path, std::fs::Permissions::from_mode(0o600))
        .expect("chmod journal 0600");
    let journal_holder = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(&journal_path)
        .expect("open journal holder");
    acquire_write_lock(&journal_holder, lock_offset, 1);
    tighten_existing_sidecar(&journal_path, crate::paths::current_effective_uid())
        .expect("tighten 0600 journal sidecar");
    let journal_locked = probe_write_lock_held_by_other_process(&journal_path, lock_offset, 1);

    drop(reopened);
    drop(store);
    drop(journal_holder);
    drop(shm_holder);
    drop(wal_holder);
    drop(db_holder);
    let _ = std::fs::remove_dir_all(&journal_dir);
    let _ = std::fs::remove_dir_all(&dir);

    assert!(db_locked, "db fcntl lock must survive reopen of 0600 file");
    assert!(
        wal_locked,
        "wal fcntl lock must survive reopen of 0600 file"
    );
    assert!(
        shm_locked,
        "shm fcntl lock must survive reopen of 0600 file"
    );
    assert!(
        journal_locked,
        "journal fcntl lock must survive tighten_existing_sidecar on 0600 file"
    );
}

#[cfg(unix)]
#[test]
fn check_metadata_owner_and_type_rejects_wrong_uid() {
    let dir = make_temp_dir("grein-prefs-uid");
    let path = dir.join("grein.db");
    std::fs::write(&path, b"").expect("write db file");
    let meta = std::fs::symlink_metadata(&path).expect("symlink_metadata");
    let wrong_uid = crate::paths::current_effective_uid().wrapping_add(1);
    let err = check_metadata_owner_and_type(&meta, &path, "preferences database", wrong_uid)
        .expect_err("wrong uid must be rejected");
    let _ = std::fs::remove_dir_all(&dir);
    assert!(matches!(err, CoreError::Storage(_)));
}

#[cfg(unix)]
#[test]
fn user_prefs_store_open_rejects_non_regular_db_and_sidecar() {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;

    let dir = make_temp_dir("grein-prefs-nonreg");
    let db_dir = dir.join("dir.db");
    std::fs::create_dir_all(&db_dir).expect("create dir at db path");
    let err = UserPrefsStore::open(&db_dir).expect_err("directory db path must fail");
    assert!(matches!(err, CoreError::Storage(_)));

    let fifo_base = dir.join("fifo.db");
    let wal_fifo = sidecar_path(&fifo_base, "-wal");
    let c_fifo = CString::new(wal_fifo.as_os_str().as_bytes()).expect("cstr fifo");
    let rc = unsafe { libc::mkfifo(c_fifo.as_ptr(), 0o600) };
    assert_eq!(rc, 0, "mkfifo failed: {}", std::io::Error::last_os_error());

    let err = UserPrefsStore::open(&fifo_base).expect_err("fifo sidecar must fail");
    let db_exists = fifo_base.exists();
    let _ = std::fs::remove_dir_all(&dir);

    assert!(matches!(err, CoreError::Storage(_)));
    assert!(!db_exists, "rejected fifo sidecar must not create db");
}

#[cfg(unix)]
#[test]
fn user_prefs_store_open_rejects_trailing_separator_and_non_normal_final_component() {
    use std::os::unix::fs::PermissionsExt;

    let base = make_temp_dir("grein-prefs-bad-final");
    let child = base.join("child");
    std::fs::create_dir_all(&child).expect("create child dir");
    std::fs::set_permissions(&base, std::fs::Permissions::from_mode(0o755))
        .expect("chmod base 0755");
    std::fs::set_permissions(&child, std::fs::Permissions::from_mode(0o755))
        .expect("chmod child 0755");

    let base_str = base.to_string_lossy();
    let child_str = child.to_string_lossy();
    let cases = [
        format!("{child_str}/"),
        format!("{child_str}\\"),
        format!("{base_str}/child/."),
        format!("{base_str}/child/.."),
        "/.".to_string(),
        "/..".to_string(),
        "".to_string(),
        "nested/sub/".to_string(),
        "nested/sub\\".to_string(),
        "nested/sub/.".to_string(),
        "nested/sub/..".to_string(),
    ];

    for raw in &cases {
        let err = UserPrefsStore::open(Path::new(raw))
            .expect_err(&format!("path '{raw}' must be rejected"));
        assert!(
            matches!(err, CoreError::Storage(_)),
            "expected CoreError::Storage for '{raw}', got {err:?}"
        );
    }

    let base_mode = std::fs::metadata(&base)
        .expect("base meta")
        .permissions()
        .mode()
        & 0o777;
    let child_mode = std::fs::metadata(&child)
        .expect("child meta")
        .permissions()
        .mode()
        & 0o777;
    let _ = std::fs::remove_dir_all(&base);

    assert_eq!(base_mode, 0o755, "parent dir mode must not be altered");
    assert_eq!(child_mode, 0o755, "child dir mode must not be altered");
}
