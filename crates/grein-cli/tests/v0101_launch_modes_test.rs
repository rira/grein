use std::ffi::OsString;
use std::io;
use std::os::unix::net::UnixListener;
use std::path::Path;
use std::process::{Command, Stdio};

use clap::Parser;
use grein_cli::args::{Cli, Command as CliCommand};
use grein_cli::bootstrap::launch_menu::{
    build_reload_tail_args, hydrate_launch_menu_options, validate_menu_cli,
};
use grein_core::profiles::{BadgeTone, IsolationBackend, IsolationConfig, ProfileConfig};
use grein_core::UserPrefsStore;

fn grein_cmd(xdg_root: &Path) -> Command {
    let mut cmd = if let Ok(bin) = std::env::var("CARGO_BIN_EXE_grein") {
        Command::new(bin)
    } else {
        Command::new(env!("CARGO_BIN_EXE_grein"))
    };
    let state_dir = xdg_root.join("state");
    let runtime_dir = xdg_root.join("run");
    let data_dir = xdg_root.join("data");
    let cache_dir = xdg_root.join("cache");
    let config_home = xdg_root.join("config");
    let home_dir = xdg_root.join("home");
    let config_db = xdg_root.join("prefs.db");

    cmd.env("GREIN_STATE_DIR", &state_dir)
        .env("GREIN_RUNTIME_DIR", &runtime_dir)
        .env("GREIN_DATA_DIR", &data_dir)
        .env("GREIN_CACHE_DIR", &cache_dir)
        .env("GREIN_CONFIG_DB", &config_db)
        .env("XDG_STATE_HOME", &state_dir)
        .env("XDG_RUNTIME_DIR", &runtime_dir)
        .env("XDG_DATA_HOME", &data_dir)
        .env("XDG_CACHE_HOME", &cache_dir)
        .env("XDG_CONFIG_HOME", &config_home)
        .env("HOME", &home_dir);
    cmd
}

#[test]
fn cli_parses_menu_and_retires_agent_and_standalone() {
    let default_cli = Cli::try_parse_from(["grein"]).expect("parse default");
    assert!(!default_cli.menu);
    assert!(!default_cli.sandbox);
    assert!(default_cli.profile.is_none());
    assert!(default_cli.command.is_none());

    let menu_cli = Cli::try_parse_from(["grein", "--menu", "--sandbox", "-p", "prod-ro"])
        .expect("parse --menu");
    assert!(menu_cli.menu);
    assert!(menu_cli.sandbox);
    assert_eq!(menu_cli.profile.as_deref(), Some("prod-ro"));
    assert!(menu_cli.command.is_none());

    let menu_with_sub = Cli::try_parse_from(["grein", "status", "--menu"])
        .expect("clap parses global --menu with subcommand before validation");
    assert!(menu_with_sub.menu);
    assert!(matches!(menu_with_sub.command, Some(CliCommand::Status(_))));

    assert!(
        Cli::try_parse_from(["grein", "--agent"]).is_err(),
        "--agent must be retired"
    );
    assert!(
        Cli::try_parse_from(["grein", "--standalone"]).is_err(),
        "--standalone must be retired"
    );
    assert!(
        Cli::try_parse_from(["grein", "standalone"]).is_err(),
        "standalone subcommand must be retired"
    );
}

#[test]
fn validate_menu_cli_rejects_subcommands_and_non_tty() {
    let with_sub = Cli::try_parse_from(["grein", "--menu", "status"]).unwrap();
    let sub_err =
        validate_menu_cli(&with_sub, true, true).expect_err("--menu with subcommand must fail");
    assert_eq!(sub_err.kind(), io::ErrorKind::InvalidInput);

    let bare_menu = Cli::try_parse_from(["grein", "--menu"]).unwrap();
    let tty_err =
        validate_menu_cli(&bare_menu, false, true).expect_err("--menu without stdin TTY must fail");
    assert_eq!(tty_err.kind(), io::ErrorKind::Unsupported);

    let stdout_err = validate_menu_cli(&bare_menu, true, false)
        .expect_err("--menu without stdout TTY must fail");
    assert_eq!(stdout_err.kind(), io::ErrorKind::Unsupported);

    validate_menu_cli(&bare_menu, true, true).expect("interactive TTY bare --menu is valid");
}

#[test]
fn hydrate_launch_menu_options_reads_profiles_lazily_and_detects_server_socket() {
    let temp = tempfile::tempdir().expect("tempdir");
    let absent_prefs = temp.path().join("absent-prefs.db");
    let socket_path = temp.path().join("daemon.sock");

    let cli_default = Cli::try_parse_from(["grein", "--menu"]).unwrap();
    let opts_absent =
        hydrate_launch_menu_options(&cli_default, Some(absent_prefs.clone()), &socket_path);
    assert!(
        !absent_prefs.exists(),
        "hydrating launch menu must never eagerly create grein.db"
    );
    assert!(!opts_absent.server_running);
    assert!(!opts_absent.initial_sandbox);
    assert!(!opts_absent.initial_start_in_agent);
    assert_eq!(opts_absent.initial_profile.as_deref(), Some("default"));
    assert_eq!(opts_absent.profiles.len(), 1);
    assert_eq!(opts_absent.profiles[0].name, "default");

    // Seed grein.db with custom profile + default + theme, and bind daemon socket.
    let real_prefs = temp.path().join("grein.db");
    let store = UserPrefsStore::open(&real_prefs).expect("open prefs");
    store.set_theme("nord").expect("set theme");
    store
        .upsert_profile(&ProfileConfig {
            name: "prod-ro".to_string(),
            description: Some("Read-only prod".to_string()),
            badge: Some("PROD-RO".to_string()),
            badge_tone: BadgeTone::Warning,
            prompt_on_enter: true,
            isolation: IsolationConfig {
                backend: IsolationBackend::Host,
                isolate_host_config: true,
                podman: None,
            },
            ..ProfileConfig::default()
        })
        .expect("upsert prod-ro");
    store.set_default_profile("prod-ro").expect("set default");
    drop(store);

    let _listener = UnixListener::bind(&socket_path).expect("bind socket");

    let cli_seeded = Cli::try_parse_from(["grein", "--menu", "--sandbox"]).unwrap();
    let opts_seeded =
        hydrate_launch_menu_options(&cli_seeded, Some(real_prefs.clone()), &socket_path);
    assert!(opts_seeded.server_running);
    assert!(opts_seeded.initial_sandbox);
    assert_eq!(opts_seeded.initial_profile.as_deref(), Some("prod-ro"));
    assert!(opts_seeded.profiles.iter().any(|p| p.name == "default"));
    assert!(opts_seeded.profiles.iter().any(|p| {
        p.name == "prod-ro"
            && p.badge.as_deref() == Some("PROD-RO")
            && p.badge_tone.as_deref() == Some("warning")
            && p.prompt_on_enter
            && p.is_default
    }));
    assert_eq!(
        opts_seeded.theme,
        grein_tui::ThemePalette::from_preset(grein_tui::ThemePreset::Nord)
    );

    // Explicit -p overrides stored default_profile during pre-seeding.
    let cli_explicit = Cli::try_parse_from(["grein", "--menu", "-p", "default"]).unwrap();
    let opts_explicit = hydrate_launch_menu_options(&cli_explicit, Some(real_prefs), &socket_path);
    assert_eq!(opts_explicit.initial_profile.as_deref(), Some("default"));
}

#[test]
fn build_reload_tail_args_strips_menu_and_forwards_resolved_profile() {
    let raw: Vec<OsString> = vec!["--menu".into(), "--sandbox".into()];
    assert_eq!(
        build_reload_tail_args(&raw, true, Some("prod-ro")),
        vec![
            OsString::from("--sandbox"),
            OsString::from("-p"),
            OsString::from("prod-ro")
        ]
    );
    assert_eq!(
        build_reload_tail_args(&raw, false, None),
        Vec::<OsString>::new()
    );

    let with_old_prof: Vec<OsString> = vec![
        "--menu".into(),
        "--profile".into(),
        "old".into(),
        "-pold2".into(),
        "--profile=old3".into(),
    ];
    assert_eq!(
        build_reload_tail_args(&with_old_prof, false, Some("work")),
        vec![OsString::from("-p"), OsString::from("work")]
    );
    assert_eq!(
        build_reload_tail_args(&with_old_prof, true, None),
        vec![OsString::from("--sandbox")]
    );

    assert_eq!(
        build_reload_tail_args(&["--menu".into()], false, None),
        Vec::<OsString>::new()
    );
    assert_eq!(
        build_reload_tail_args(&["--menu".into()], false, Some("  ")),
        Vec::<OsString>::new()
    );
}

#[test]
fn cli_binary_help_and_menu_error_paths_do_not_create_db_or_socket() {
    let temp = tempfile::tempdir().expect("tempdir");
    let xdg_root = temp.path().join("xdg");
    let prefs_db = xdg_root.join("prefs.db");
    let session_db = xdg_root.join("state").join("session.db");
    let socket_path = xdg_root.join("run").join("daemon.sock");

    let help = grein_cmd(&xdg_root)
        .arg("--help")
        .output()
        .expect("run --help");
    assert!(help.status.success());
    let help_out = String::from_utf8_lossy(&help.stdout);
    assert!(
        help_out.contains("Terminal-native DAG workspace for parallel ACP AI coding agents"),
        "{help_out}"
    );
    assert!(help_out.contains("--menu"), "{help_out}");
    assert!(help_out.contains("--sandbox"), "{help_out}");
    assert!(!help_out.contains("--standalone"), "{help_out}");
    assert!(!help_out.contains("--agent"), "{help_out}");

    // --menu + subcommand fails cleanly
    let menu_sub = grein_cmd(&xdg_root)
        .args(["--menu", "status"])
        .stdin(Stdio::null())
        .output()
        .expect("run --menu status");
    assert!(!menu_sub.status.success());

    // --menu in non-TTY fails cleanly without creating DB or daemon socket
    let menu_non_tty = grein_cmd(&xdg_root)
        .arg("--menu")
        .stdin(Stdio::null())
        .output()
        .expect("run --menu non-tty");
    assert!(!menu_non_tty.status.success());
    assert!(
        !prefs_db.exists(),
        "non-TTY --menu must not create prefs.db"
    );
    assert!(
        !session_db.exists(),
        "non-TTY --menu must not create session.db"
    );
    assert!(
        !socket_path.exists(),
        "non-TTY --menu must not create daemon.sock"
    );
}
