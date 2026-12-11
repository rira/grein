use std::time::Instant;

use super::clipboard_image::*;
use super::*;

#[test]
fn macos_osascript_accesses_tiff_representation_as_property_not_call() {
    assert!(MacOsOsascriptBackend::SCRIPT.contains("img.TIFFRepresentation"));
    assert!(!MacOsOsascriptBackend::SCRIPT.contains("img.TIFFRepresentation()"));
}

#[test]
fn run_command_with_timeout_does_not_hang_on_daemonized_grandchild_holding_pipes() {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let start = Instant::now();
        let res = run_command_with_timeout(
            "/bin/sh",
            &["-c", "(sleep 60) & exit 0"],
            None,
            Duration::from_secs(2),
        );
        let _ = tx.send((start.elapsed(), res));
    });
    let (elapsed, res) = rx
        .recv_timeout(Duration::from_secs(2))
        .expect("run_command_with_timeout hung on daemonized grandchild");
    let output = res.expect("shell command should exit 0");
    assert!(output.status_success);
    assert!(
        elapsed < Duration::from_secs(1),
        "expected < 1s return, took {elapsed:?}"
    );
}

#[test]
fn run_write_command_with_timeout_does_not_hang_on_daemonized_grandchild() {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let start = Instant::now();
        let res = run_write_command_with_timeout(
            "/bin/sh",
            &["-c", "(sleep 60) & exit 0"],
            Some(b"clipboard payload"),
            Duration::from_secs(2),
        );
        let _ = tx.send((start.elapsed(), res));
    });
    let (elapsed, res) = rx
        .recv_timeout(Duration::from_secs(2))
        .expect("run_write_command_with_timeout hung on daemonized grandchild");
    let status = res.expect("shell command should exit 0");
    assert!(status.success());
    assert!(
        elapsed < Duration::from_secs(1),
        "expected < 1s return, took {elapsed:?}"
    );
}

#[test]
fn run_command_with_timeout_times_out_on_large_stalled_stdin() {
    let payload = vec![b'x'; 256 * 1024];
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let start = Instant::now();
        let res = run_command_with_timeout(
            "/bin/sh",
            &["-c", "sleep 10"],
            Some(&payload),
            Duration::from_millis(150),
        );
        let _ = tx.send((start.elapsed(), res));
    });
    let (elapsed, res) = rx
        .recv_timeout(Duration::from_secs(2))
        .expect("run_command_with_timeout hung writing >128 KiB stdin");
    let err = res.expect_err("stalled stdin reader must time out");
    assert_eq!(err.kind(), io::ErrorKind::TimedOut);
    assert!(
        elapsed < Duration::from_secs(1),
        "expected < 1s timeout, took {elapsed:?}"
    );
}

#[test]
fn clipboard_payload_codec_roundtrip_and_error_cases() {
    let codec = StandardBase64Codec;
    for payload in [
        b"".as_slice(),
        b"\x00\xff\x89PNG\r\n\x1a\n".as_slice(),
        b"hello clipboard world!".as_slice(),
    ] {
        let encoded = codec.encode(payload);
        assert_eq!(codec.decode(&encoded).as_deref(), Ok(payload));
    }

    for invalid in ["abc", "Zg=", "Z===", "YWJj!", "YWJ=YQ=="] {
        let err = codec.decode(invalid).expect_err("invalid base64 must fail");
        assert!(is_image_validation_error(&err), "unexpected err: {err}");
    }
}
