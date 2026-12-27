use super::*;

#[test]
fn write_pid_file_sets_0600_and_overwrites_safely_without_pre_truncating() {
    use std::os::unix::fs::PermissionsExt;

    let temp = tempfile::tempdir().expect("tempdir");
    let pid_path = temp.path().join("daemon.pid");
    std::fs::write(&pid_path, "99999999\n").expect("seed pid");
    std::fs::set_permissions(&pid_path, std::fs::Permissions::from_mode(0o644)).expect("chmod 644");

    write_pid_file(&pid_path, 42).expect("write pid");
    assert_eq!(std::fs::read_to_string(&pid_path).unwrap(), "42\n");
    let mode = std::fs::symlink_metadata(&pid_path)
        .expect("meta")
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(mode, 0o600);
}

#[cfg(unix)]
#[test]
fn shared_sticky_temp_dir_detected_for_tmp_and_private_dir_rejected() {
    let tmp_meta = std::fs::metadata("/tmp").expect("/tmp meta");
    assert!(is_shared_sticky_temp_dir(Path::new("/tmp"), &tmp_meta));

    let temp = tempfile::tempdir().expect("tempdir");
    let private_meta = std::fs::metadata(temp.path()).expect("tempdir meta");
    assert!(!is_shared_sticky_temp_dir(temp.path(), &private_meta));
}

#[cfg(unix)]
#[tokio::test]
async fn bind_socket_succeeds_atomically_via_short_staging_dir_even_for_long_filename_in_tmp() {
    use std::os::unix::fs::PermissionsExt;

    let temp = tempfile::Builder::new()
        .prefix("gs-")
        .tempdir_in("/tmp")
        .expect("tempdir");
    let sock_path = temp.path().join("daemon.sock");
    let (_listener, _identity) =
        bind_socket_with_private_permissions(&sock_path).expect("bind socket via staging dir");
    let mode = std::fs::symlink_metadata(&sock_path)
        .expect("sock meta")
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(mode, 0o600);
}

#[cfg(unix)]
#[tokio::test]
async fn bind_socket_refuses_long_path_in_sticky_shared_dir() {
    use std::os::unix::fs::PermissionsExt;

    let temp = tempfile::Builder::new()
        .prefix("gs-")
        .tempdir_in("/tmp")
        .expect("tempdir");
    let sticky_dir = temp.path().join("a".repeat(95));
    std::fs::create_dir(&sticky_dir).expect("mkdir sticky");
    std::fs::set_permissions(&sticky_dir, std::fs::Permissions::from_mode(0o1777))
        .expect("chmod 1777");
    let sock_path = sticky_dir.join("daemon.sock");
    assert!(sock_path.as_os_str().len() > 100);

    let err = bind_socket_with_private_permissions(&sock_path)
        .expect_err("long socket path in sticky dir must fail closed");
    assert_eq!(err.kind(), std::io::ErrorKind::PermissionDenied);

    let sticky_meta = std::fs::metadata(&sticky_dir).expect("sticky meta");
    assert!(!is_shared_sticky_temp_dir(&sticky_dir, &sticky_meta));
    let tmp_meta = std::fs::metadata("/tmp").expect("/tmp meta");
    assert!(is_shared_sticky_temp_dir(Path::new("/tmp"), &tmp_meta));
}

#[cfg(unix)]
#[test]
fn bind_socket_refuses_symlinked_non_temp_parent() {
    let temp = tempfile::tempdir().expect("tempdir");
    let real_parent = temp.path().join("real-dir");
    std::fs::create_dir(&real_parent).expect("mkdir real parent");
    let link_parent = temp.path().join("link-dir");
    std::os::unix::fs::symlink(&real_parent, &link_parent).expect("symlink parent");
    let sock_path = link_parent.join("daemon.sock");

    let err = bind_socket_with_private_permissions(&sock_path)
        .expect_err("symlinked non-temp parent must be rejected");
    assert_eq!(err.kind(), std::io::ErrorKind::PermissionDenied);
    assert!(err.to_string().contains("symlinked parent directory"));
}

#[cfg(unix)]
#[test]
fn bind_socket_refuses_non_directory_parent() {
    let temp = tempfile::tempdir().expect("tempdir");
    let file_parent = temp.path().join("not-a-dir");
    std::fs::write(&file_parent, "file").expect("write file");
    let sock_path = file_parent.join("daemon.sock");

    let err = bind_socket_with_private_permissions(&sock_path)
        .expect_err("non-directory parent must be rejected");
    assert_eq!(err.kind(), std::io::ErrorKind::PermissionDenied);
}
