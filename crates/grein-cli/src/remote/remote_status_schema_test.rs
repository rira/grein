use std::path::PathBuf;

use serde_json::Value;

use super::ssh_provider::{decode_remote_status_socket, RemoteProbeOutput};
use super::RemoteError;
use crate::daemon_ctl::DaemonStatusOutput;

const CANONICAL_RUNNING_STATUS_JSON: &str = r#"{
  "running": true,
  "pid": 4242,
  "pid_alive": true,
  "socket_path": "/run/user/1000/grein/daemon.sock",
  "pid_path": "/run/user/1000/grein/daemon.pid",
  "socket_exists": true,
  "socket_reachable": true,
  "stale": false
}"#;

const CANONICAL_STOPPED_STATUS_JSON: &str = r#"{
  "running": false,
  "pid": null,
  "pid_alive": false,
  "socket_path": "/run/user/1000/grein/daemon.sock",
  "pid_path": "/run/user/1000/grein/daemon.pid",
  "socket_exists": false,
  "socket_reachable": false,
  "stale": false
}"#;

const CANONICAL_STALE_STATUS_JSON: &str = r#"{
  "running": false,
  "pid": 9999,
  "pid_alive": false,
  "socket_path": "/tmp/stale.sock",
  "pid_path": "/tmp/stale.pid",
  "socket_exists": true,
  "socket_reachable": false,
  "stale": true
}"#;

mod daemon_status_wire_contract {
    use super::*;

    #[test]
    fn deserializes_canonical_running_status_wire_json() {
        let decoded: DaemonStatusOutput =
            serde_json::from_str(CANONICAL_RUNNING_STATUS_JSON).expect("decode running");

        assert_eq!(
            decoded,
            DaemonStatusOutput {
                running: true,
                pid: Some(4242),
                pid_alive: true,
                socket_path: PathBuf::from("/run/user/1000/grein/daemon.sock"),
                pid_path: PathBuf::from("/run/user/1000/grein/daemon.pid"),
                socket_exists: true,
                socket_reachable: true,
                stale: false,
            }
        );
    }

    #[test]
    fn deserializes_canonical_stopped_status_wire_json() {
        let decoded: DaemonStatusOutput =
            serde_json::from_str(CANONICAL_STOPPED_STATUS_JSON).expect("decode stopped");

        assert_eq!(
            decoded,
            DaemonStatusOutput {
                running: false,
                pid: None,
                pid_alive: false,
                socket_path: PathBuf::from("/run/user/1000/grein/daemon.sock"),
                pid_path: PathBuf::from("/run/user/1000/grein/daemon.pid"),
                socket_exists: false,
                socket_reachable: false,
                stale: false,
            }
        );
    }

    #[test]
    fn deserializes_canonical_stale_status_wire_json() {
        let decoded: DaemonStatusOutput =
            serde_json::from_str(CANONICAL_STALE_STATUS_JSON).expect("decode stale");

        assert_eq!(
            decoded,
            DaemonStatusOutput {
                running: false,
                pid: Some(9999),
                pid_alive: false,
                socket_path: PathBuf::from("/tmp/stale.sock"),
                pid_path: PathBuf::from("/tmp/stale.pid"),
                socket_exists: true,
                socket_reachable: false,
                stale: true,
            }
        );
    }

    #[test]
    fn serializes_exact_eight_wire_fields() {
        let status = DaemonStatusOutput {
            running: true,
            pid: Some(4242),
            pid_alive: true,
            socket_path: PathBuf::from("/run/user/1000/grein/daemon.sock"),
            pid_path: PathBuf::from("/run/user/1000/grein/daemon.pid"),
            socket_exists: true,
            socket_reachable: true,
            stale: false,
        };

        let val = serde_json::to_value(&status).expect("serialize status");
        let obj = val.as_object().expect("json object");

        assert_eq!(obj.len(), 8, "unexpected serialized key set: {obj:?}");
        for expected_key in [
            "running",
            "pid",
            "pid_alive",
            "socket_path",
            "pid_path",
            "socket_exists",
            "socket_reachable",
            "stale",
        ] {
            assert!(
                obj.contains_key(expected_key),
                "missing wire field `{expected_key}`"
            );
        }
        assert_eq!(
            serde_json::from_value::<DaemonStatusOutput>(val).expect("round-trip"),
            status
        );
    }

    #[test]
    fn ignores_unknown_future_fields_for_forward_compatibility() {
        let raw = r#"{
  "running": true,
  "pid": 4242,
  "pid_alive": true,
  "socket_path": "/run/user/1000/grein/daemon.sock",
  "pid_path": "/run/user/1000/grein/daemon.pid",
  "socket_exists": true,
  "socket_reachable": true,
  "stale": false,
  "daemon_version": "0.99.0"
}"#;

        let decoded: DaemonStatusOutput =
            serde_json::from_str(raw).expect("extra wire fields must be ignored");

        assert!(decoded.running);
        assert_eq!(
            decoded.socket_path,
            PathBuf::from("/run/user/1000/grein/daemon.sock")
        );
    }

    #[test]
    fn rejects_missing_required_socket_path_field() {
        let raw = r#"{
  "running": true,
  "pid": 123,
  "pid_alive": true,
  "pid_path": "/tmp/daemon.pid",
  "socket_exists": true,
  "socket_reachable": true,
  "stale": false
}"#;

        assert!(serde_json::from_str::<DaemonStatusOutput>(raw).is_err());
    }

    #[test]
    fn rejects_wrong_pid_field_type() {
        let raw = r#"{
  "running": true,
  "pid": "123",
  "pid_alive": true,
  "socket_path": "/tmp/daemon.sock",
  "pid_path": "/tmp/daemon.pid",
  "socket_exists": true,
  "socket_reachable": true,
  "stale": false
}"#;

        assert!(serde_json::from_str::<DaemonStatusOutput>(raw).is_err());
    }
}

mod remote_probe_status_decoding {
    use super::*;

    #[test]
    fn extracts_validated_socket_path_when_daemon_is_running_and_reachable() {
        let path = decode_remote_status_socket(&RemoteProbeOutput {
            stdout: CANONICAL_RUNNING_STATUS_JSON,
            exit_success: true,
            status_display: "exit status: 0",
            stderr: "",
            destination: "dev@box",
        })
        .expect("decode socket path");

        assert_eq!(path, PathBuf::from("/run/user/1000/grein/daemon.sock"));
    }

    #[test]
    fn returns_daemon_not_running_when_running_is_false() {
        let err = decode_remote_status_socket(&RemoteProbeOutput {
            stdout: CANONICAL_STOPPED_STATUS_JSON,
            exit_success: true,
            status_display: "exit status: 0",
            stderr: "",
            destination: "dev@box",
        })
        .expect_err("stopped daemon must fail");

        assert!(matches!(
            err,
            RemoteError::DaemonNotRunning { ref host, detail: Some(ref d) }
                if host == "dev@box" && d.contains("running=false")
        ));
    }

    #[test]
    fn returns_daemon_not_running_when_socket_is_not_reachable() {
        let raw = r#"{
  "running": true,
  "pid": 4242,
  "pid_alive": true,
  "socket_path": "/run/user/1000/grein/daemon.sock",
  "pid_path": "/run/user/1000/grein/daemon.pid",
  "socket_exists": true,
  "socket_reachable": false,
  "stale": false
}"#;

        let err = decode_remote_status_socket(&RemoteProbeOutput {
            stdout: raw,
            exit_success: true,
            status_display: "exit status: 0",
            stderr: "",
            destination: "dev@box",
        })
        .expect_err("unreachable socket must fail");

        assert!(matches!(
            err,
            RemoteError::DaemonNotRunning { ref host, detail: Some(ref d) }
                if host == "dev@box" && d.contains("not reachable")
        ));
    }

    #[test]
    fn returns_daemon_not_running_with_stderr_when_probe_exits_nonzero() {
        let err = decode_remote_status_socket(&RemoteProbeOutput {
            stdout: CANONICAL_RUNNING_STATUS_JSON,
            exit_success: false,
            status_display: "exit status: 1",
            stderr: "remote status warning",
            destination: "dev@box",
        })
        .expect_err("non-zero exit with valid running JSON must fail");

        assert!(matches!(
            err,
            RemoteError::DaemonNotRunning { ref host, detail: Some(ref d) }
                if host == "dev@box" && d == "remote status warning"
        ));
    }

    #[test]
    fn returns_daemon_not_running_with_status_when_probe_exits_nonzero_without_stderr() {
        let err = decode_remote_status_socket(&RemoteProbeOutput {
            stdout: CANONICAL_RUNNING_STATUS_JSON,
            exit_success: false,
            status_display: "exit status: 1",
            stderr: "",
            destination: "dev@box",
        })
        .expect_err("non-zero exit with empty stderr must surface status");

        assert!(matches!(
            err,
            RemoteError::DaemonNotRunning { ref host, detail: Some(ref d) }
                if host == "dev@box" && d.contains("exit status: 1")
        ));
    }

    #[test]
    fn rejects_unsafe_socket_path_in_remote_status_payload() {
        for bad_socket in [
            "relative/daemon.sock",
            "/tmp/has:colon.sock",
            "/tmp/../escape.sock",
        ] {
            let mut val: Value =
                serde_json::from_str(CANONICAL_RUNNING_STATUS_JSON).expect("parse template");
            val["socket_path"] = Value::String(bad_socket.to_string());
            let payload = serde_json::to_string(&val).expect("serialize");

            let err = decode_remote_status_socket(&RemoteProbeOutput {
                stdout: &payload,
                exit_success: true,
                status_display: "exit status: 0",
                stderr: "",
                destination: "dev@box",
            })
            .expect_err("unsafe socket path must fail");

            assert!(
                matches!(err, RemoteError::SocketPathInvalid(_)),
                "expected SocketPathInvalid for {bad_socket:?}, got {err:?}"
            );
        }
    }

    #[test]
    fn returns_daemon_not_running_for_invalid_json_on_exit_zero() {
        let err = decode_remote_status_socket(&RemoteProbeOutput {
            stdout: "not-json",
            exit_success: true,
            status_display: "exit status: 0",
            stderr: "",
            destination: "dev@box",
        })
        .expect_err("invalid json on exit 0 must fail");

        assert!(matches!(
            err,
            RemoteError::DaemonNotRunning { detail: Some(ref d), .. }
                if d.contains("invalid status JSON")
        ));
    }

    #[test]
    fn returns_ssh_failed_for_invalid_json_on_nonzero_exit() {
        let err = decode_remote_status_socket(&RemoteProbeOutput {
            stdout: "not-json",
            exit_success: false,
            status_display: "exit status: 1",
            stderr: "remote banner error",
            destination: "dev@box",
        })
        .expect_err("invalid json on non-zero exit must fail as SshFailed");

        assert!(matches!(
            err,
            RemoteError::SshFailed(ref msg) if msg.contains("remote banner error")
        ));
    }
}
