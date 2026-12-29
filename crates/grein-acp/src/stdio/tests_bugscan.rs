use std::sync::Arc;
use std::time::Duration;

use tokio::time::timeout;

use super::driver::AcpStdioDriver;
use super::process::{StdioProcessConfig, StdioProcessRunner};
use super::protocol::{JsonRpcMessage, JsonRpcNotification, StdioRunnerError, JSONRPC_VERSION};

#[cfg(target_os = "linux")]
fn is_pid_dead(pid: u32) -> bool {
    match std::fs::read_to_string(format!("/proc/{pid}/stat")) {
        Err(err) if err.kind() == std::io::ErrorKind::NotFound || err.raw_os_error() == Some(3) => {
            true
        }
        Ok(stat) => stat
            .rsplit_once(')')
            .is_some_and(|(_, rest)| rest.trim_start().starts_with('Z')),
        Err(_) => false,
    }
}

#[cfg(all(unix, not(target_os = "linux")))]
fn is_pid_dead(pid: u32) -> bool {
    std::process::Command::new("kill")
        .args(["-0", &pid.to_string()])
        .output()
        .is_ok_and(|o| !o.status.success())
}

#[cfg(unix)]
#[tokio::test]
async fn bug7_concurrent_terminate_does_not_abort_active_exit_monitor() {
    let runner = Arc::new(
        StdioProcessRunner::spawn(StdioProcessConfig::new(
            "sh",
            [
                "-c",
                "trap 'sleep 0.15; exit 0' TERM INT; while :; do sleep 0.05; done",
            ],
        ))
        .await
        .expect("spawn trapping shell"),
    );

    let r1 = Arc::clone(&runner);
    let r2 = Arc::clone(&runner);

    let t1 = tokio::spawn(async move { r1.terminate(Duration::from_millis(50)).await });
    tokio::time::sleep(Duration::from_millis(15)).await;
    let t2 = tokio::spawn(async move { r2.terminate(Duration::from_secs(2)).await });

    let (res1, res2) = timeout(Duration::from_secs(3), async {
        (t1.await.expect("join t1"), t2.await.expect("join t2"))
    })
    .await
    .expect("concurrent terminate must finish promptly");

    assert!(
        res1.is_ok(),
        "first terminate() must reap child via intact exit monitor, got: {res1:?}"
    );
    assert!(
        matches!(res2, Err(StdioRunnerError::ProcessTerminated(_))),
        "second terminate() must return ProcessTerminated, got: {res2:?}"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn bug7_concurrent_driver_shutdown_serializes_before_abort() {
    let runner = StdioProcessRunner::spawn(StdioProcessConfig::new(
        "sh",
        ["-c", "while read -r line; do :; done; sleep 0.2"],
    ))
    .await
    .expect("spawn child");
    let pid = runner.pid().expect("pid");
    let driver = Arc::new(AcpStdioDriver::new(runner));

    let d1 = Arc::clone(&driver);
    let d2 = Arc::clone(&driver);
    let t1 = tokio::spawn(async move { d1.shutdown().await });
    tokio::time::sleep(Duration::from_millis(20)).await;
    let t2 = tokio::spawn(async move { d2.shutdown().await });

    let (res1, res2) = timeout(Duration::from_secs(3), async {
        (t1.await.expect("join t1"), t2.await.expect("join t2"))
    })
    .await
    .expect("concurrent shutdown must finish promptly");

    assert!(res1.is_ok(), "first shutdown failed: {res1:?}");
    assert!(res2.is_ok(), "second shutdown failed: {res2:?}");
    assert!(
        is_pid_dead(pid),
        "child {pid} must be reaped after shutdown"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn bug8_into_channels_kills_child_even_when_writer_is_blocked() {
    let runner = StdioProcessRunner::spawn(StdioProcessConfig::new("sleep", ["60"]))
        .await
        .expect("spawn sleep");
    let pid = runner.pid().expect("pid");
    let (tx, rx) = runner.into_channels();

    let payload = "x".repeat(32 * 1024);
    for _ in 0..8 {
        let msg = JsonRpcMessage::Notification(JsonRpcNotification {
            jsonrpc: JSONRPC_VERSION.to_string(),
            method: "pad".to_string(),
            params: Some(serde_json::json!({ "data": payload })),
        });
        if tx.try_send(msg).is_err() {
            break;
        }
    }
    tokio::time::sleep(Duration::from_millis(50)).await;

    drop(tx);
    drop(rx);

    let reaped = timeout(Duration::from_secs(2), async {
        loop {
            if is_pid_dead(pid) {
                return true;
            }
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
    })
    .await
    .unwrap_or(false);

    assert!(
        reaped,
        "into_channels child {pid} must be killed/reaped even when writer_handle is blocked in write_all"
    );
}
