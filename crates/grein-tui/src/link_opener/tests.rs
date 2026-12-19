use super::providers::{plan_open_commands_for, OsLinkOpener, TargetOs};
use super::{prepare_link_target, LinkOpenerPort, NoopLinkOpener, ValidatedLinkTarget};
use std::path::PathBuf;

#[test]
fn prepare_link_target_accepts_allowed_schemes_case_insensitively() {
    assert_eq!(
        prepare_link_target("HTTPS://Example.COM/Docs?q=1#sec").unwrap(),
        ValidatedLinkTarget::Url("https://Example.COM/Docs?q=1#sec".to_string())
    );
    assert_eq!(
        prepare_link_target("Http://localhost:8080/health").unwrap(),
        ValidatedLinkTarget::Url("http://localhost:8080/health".to_string())
    );
    assert_eq!(
        prepare_link_target("MAILTO:dev@example.com").unwrap(),
        ValidatedLinkTarget::Url("mailto:dev@example.com".to_string())
    );
}

#[test]
fn prepare_link_target_decodes_file_urls_and_strips_line_fragments() {
    assert_eq!(
        prepare_link_target("FILE:///home/richard/my%20file.rs#L10-L20").unwrap(),
        ValidatedLinkTarget::FilePath(PathBuf::from("/home/richard/my file.rs"))
    );
    assert_eq!(
        prepare_link_target("file://localhost/tmp/caf%C3%A9%231.md#L42").unwrap(),
        ValidatedLinkTarget::FilePath(PathBuf::from("/tmp/café#1.md"))
    );
    assert_eq!(
        prepare_link_target("file:///tmp/dir/file.txt#L5").unwrap(),
        ValidatedLinkTarget::FilePath(PathBuf::from("/tmp/dir/file.txt"))
    );
}

#[test]
fn prepare_link_target_rejects_disallowed_schemes_controls_and_remote_file_hosts() {
    for bad in [
        "",
        "   ",
        "javascript:alert(1)",
        "data:text/html,hi",
        "ftp://example.com/file",
        "file:/missing/double/slash",
        "file://evil.example.com/etc/passwd",
        "file://127.0.0.1/etc/passwd",
        "file:///tmp/bad%00null",
        "file:///tmp/bad%0anewline",
        "file:///tmp/bad%ZZescape",
        "https://example.com/\nnewline",
        "https://example.com/\x07bell",
        "https://example.com/\x7fdel",
        "https://",
        "http:///no-host",
        "mailto:",
        "https://example.com/has space",
    ] {
        assert!(
            prepare_link_target(bad).is_err(),
            "expected rejection for {bad:?}"
        );
    }
}

#[test]
fn noop_and_os_link_opener_reject_invalid_urls_before_spawning() {
    let noop = NoopLinkOpener;
    assert!(noop.open_url("https://example.com").is_ok());
    assert!(noop.open_url("javascript:alert(1)").is_err());

    let os = OsLinkOpener;
    assert!(os.open_url("javascript:alert(1)").is_err());
    assert!(os.open_url("file://remote.host/etc/passwd").is_err());
}

#[test]
fn platform_command_plans_match_os_and_wsl_expectations() {
    let web = prepare_link_target("https://example.com/a?x=1&y=2").unwrap();
    let mac = plan_open_commands_for(&web, TargetOs::MacOs, false);
    assert_eq!(mac.len(), 1);
    assert_eq!(mac[0].program, "open");
    assert_eq!(mac[0].args, vec!["https://example.com/a?x=1&y=2"]);

    let linux = plan_open_commands_for(&web, TargetOs::Linux, false);
    assert_eq!(linux.len(), 1);
    assert_eq!(linux[0].program, "xdg-open");

    let wsl_with_amp = plan_open_commands_for(&web, TargetOs::Linux, true);
    assert_eq!(
        wsl_with_amp
            .iter()
            .map(|c| c.program.as_str())
            .collect::<Vec<_>>(),
        vec!["wslview", "xdg-open"]
    );

    let simple_web = prepare_link_target("https://example.com/docs").unwrap();
    let wsl_simple = plan_open_commands_for(&simple_web, TargetOs::Linux, true);
    assert_eq!(
        wsl_simple
            .iter()
            .map(|c| c.program.as_str())
            .collect::<Vec<_>>(),
        vec!["wslview", "xdg-open", "cmd.exe"]
    );

    let file = prepare_link_target("file:///tmp/hello%20world.rs#L12").unwrap();
    let file_linux = plan_open_commands_for(&file, TargetOs::Linux, false);
    assert_eq!(file_linux[0].args, vec!["/tmp/hello world.rs"]);

    let win = plan_open_commands_for(&simple_web, TargetOs::Windows, false);
    assert_eq!(win[0].program, "cmd");
    assert_eq!(
        win[0].args,
        vec!["/c", "start", "", "https://example.com/docs"]
    );

    let other = plan_open_commands_for(&simple_web, TargetOs::Other, false);
    assert_eq!(other[0].program, "xdg-open");
}
