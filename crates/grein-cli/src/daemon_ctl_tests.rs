use std::time::Duration;

use super::{pid_path_for_socket, remove_pid_if_matches};

#[tokio::test]
async fn remove_pid_if_matches_preserves_replaced_pid_file() {
    let temp = tempfile::tempdir().expect("tempdir");
    let sock = temp.path().join("daemon.sock");
    let pid_path = pid_path_for_socket(&sock);

    std::fs::write(&pid_path, "99999\n").expect("write replaced pid");
    let removed = tokio::time::timeout(
        Duration::from_secs(3),
        remove_pid_if_matches(&sock, &pid_path, 12345),
    )
    .await
    .expect("timeout");
    assert!(!removed, "must not remove pid file containing a newer pid");
    assert_eq!(std::fs::read_to_string(&pid_path).unwrap(), "99999\n");

    let removed_match = tokio::time::timeout(
        Duration::from_secs(3),
        remove_pid_if_matches(&sock, &pid_path, 99999),
    )
    .await
    .expect("timeout");
    assert!(removed_match, "must remove pid file when pid matches");
    assert!(!pid_path.exists());
}
