use super::providers::{
    plan_open_commands_for, run_open_plans_with, LinkOpenCommand, OsLinkOpener, TargetOs,
};
use super::{prepare_link_target, LinkOpenerPort, NoopLinkOpener, ValidatedLinkTarget};
use std::io;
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
        "https:///",
        "https://?q=1",
        "https://#frag",
        "https://user@/",
        "http:///no-host",
        "mailto:",
        "mailto:dev team@example.com",
        "https://example.com/has space",
        "http://example.com/tab\there",
        "file:////attacker.example/share",
        "file://localhost//attacker.example/share",
        "file:///%2f/attacker.example/share",
        "file:///%2F/attacker.example/share",
        "file:///\\\\server\\share",
        "file:///\\server\\share",
        "file:///%5cserver/share",
        "file:///C:",
        "file:///C:relative.txt",
        "file:///C|/Windows/win.ini",
        "file://C:/Windows/System32/cmd.exe",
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
    assert_eq!(win.len(), 1);
    assert_eq!(win[0].program, "powershell.exe");
    assert_eq!(
        win[0].args,
        vec![
            "-NoProfile",
            "-NonInteractive",
            "-WindowStyle",
            "Hidden",
            "-Command",
            "Start-Process -FilePath $env:GREIN_LINK_TARGET",
        ]
    );
    assert_eq!(
        win[0].env,
        vec![(
            "GREIN_LINK_TARGET".to_string(),
            "https://example.com/docs".to_string()
        )]
    );

    let other = plan_open_commands_for(&simple_web, TargetOs::Other, false);
    assert_eq!(other[0].program, "xdg-open");
}

#[test]
fn windows_and_wsl_reject_cmd_shell_injection_vectors() {
    for raw in [
        "https://example.com/a?x=1&y=2",
        "https://example.com/%COMSPEC%",
        "https://example.com/!COMSPEC!",
        "https://example.com/a^b",
    ] {
        let target = prepare_link_target(raw).unwrap();

        let win = plan_open_commands_for(&target, TargetOs::Windows, false);
        assert_eq!(win.len(), 1);
        assert_ne!(win[0].program.to_ascii_lowercase(), "cmd");
        assert_ne!(win[0].program.to_ascii_lowercase(), "cmd.exe");
        assert!(!win[0].args.iter().any(|a| a.eq_ignore_ascii_case("/c")));
        assert!(!win[0].args.iter().any(|a| a.eq_ignore_ascii_case("start")));
        assert_eq!(win[0].program, "powershell.exe");
        assert_eq!(
            win[0].env,
            vec![("GREIN_LINK_TARGET".to_string(), raw.to_string())]
        );

        let wsl = plan_open_commands_for(&target, TargetOs::Linux, true);
        assert_eq!(
            wsl.iter().map(|c| c.program.as_str()).collect::<Vec<_>>(),
            vec!["wslview", "xdg-open"],
            "cmd.exe fallback must be skipped for {raw:?}"
        );
    }
}

#[test]
fn wsl_falls_through_on_nonzero_exit_while_non_wsl_stays_strict() {
    let plans = vec![
        LinkOpenCommand {
            program: "wslview".to_string(),
            args: vec!["https://example.com".to_string()],
            env: Vec::new(),
        },
        LinkOpenCommand {
            program: "xdg-open".to_string(),
            args: vec!["https://example.com".to_string()],
            env: Vec::new(),
        },
        LinkOpenCommand {
            program: "cmd.exe".to_string(),
            args: vec![
                "/c".to_string(),
                "start".to_string(),
                String::new(),
                "https://example.com".to_string(),
            ],
            env: Vec::new(),
        },
    ];

    let mut tried = Vec::new();
    let wsl_res = run_open_plans_with(&plans, true, |plan| {
        tried.push(plan.program.clone());
        if plan.program == "cmd.exe" {
            Ok(())
        } else {
            Err(io::Error::other(format!("{} exited 1", plan.program)))
        }
    });
    assert!(wsl_res.is_ok());
    assert_eq!(tried, vec!["wslview", "xdg-open", "cmd.exe"]);

    let mut tried_fail = Vec::new();
    let wsl_all_fail = run_open_plans_with(&plans, true, |plan| {
        tried_fail.push(plan.program.clone());
        Err(io::Error::other(format!("{} failed", plan.program)))
    });
    assert_eq!(tried_fail, vec!["wslview", "xdg-open", "cmd.exe"]);
    assert!(wsl_all_fail
        .unwrap_err()
        .to_string()
        .contains("cmd.exe failed"));

    let mut non_wsl_tried = Vec::new();
    let non_wsl_res = run_open_plans_with(&plans, false, |plan| {
        non_wsl_tried.push(plan.program.clone());
        Err(io::Error::other(format!("{} exited 1", plan.program)))
    });
    assert_eq!(non_wsl_tried, vec!["wslview"]);
    assert!(non_wsl_res
        .unwrap_err()
        .to_string()
        .contains("wslview exited 1"));

    let mut not_found_tried = Vec::new();
    let not_found_fallthrough = run_open_plans_with(&plans, false, |plan| {
        not_found_tried.push(plan.program.clone());
        if plan.program == "wslview" {
            Err(io::Error::new(io::ErrorKind::NotFound, "missing"))
        } else {
            Ok(())
        }
    });
    assert!(not_found_fallthrough.is_ok());
    assert_eq!(not_found_tried, vec!["wslview", "xdg-open"]);
}

#[cfg(unix)]
#[test]
fn spawn_and_check_handles_fast_exit_failure_and_long_lived_reaper() {
    use super::providers::spawn_and_check;

    let ok_plan = LinkOpenCommand {
        program: "true".to_string(),
        args: Vec::new(),
        env: Vec::new(),
    };
    assert!(spawn_and_check(&ok_plan).is_ok());

    let err_plan = LinkOpenCommand {
        program: "false".to_string(),
        args: Vec::new(),
        env: Vec::new(),
    };
    assert!(spawn_and_check(&err_plan).is_err());

    let long_lived = LinkOpenCommand {
        program: "sh".to_string(),
        args: vec!["-c".to_string(), "sleep 0.6".to_string()],
        env: Vec::new(),
    };
    assert!(spawn_and_check(&long_lived).is_ok());
}
