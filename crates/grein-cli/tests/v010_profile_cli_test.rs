use std::fs;
use std::io::{self, Cursor};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use clap::Parser;
use grein_cli::args::{Cli, Command as CliCommand, OutputFormatArg, ProfileCommand};
use grein_cli::profiles_cmd::handle_profile_with;
use grein_core::port::outbound::PreferenceRepository;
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

fn write_exec_script(path: &Path, body: &str) {
    use std::io::Write;

    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent).expect("create script parent dir");
        }
    }
    let mut child = Command::new("/bin/sh")
        .args(["-c", "cat > \"$1\" && chmod 0755 \"$1\"", "sh"])
        .arg(path)
        .stdin(Stdio::piped())
        .spawn()
        .expect("spawn script writer");
    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(body.as_bytes()).expect("write script");
    }
    let status = child.wait().expect("wait script writer");
    assert!(status.success(), "script writer failed: {status}");
}

fn run_in_mem(
    cmd: ProfileCommand,
    prefs: &dyn PreferenceRepository,
    stdin_data: &str,
) -> Result<String, String> {
    let mut stdin = Cursor::new(stdin_data.as_bytes());
    let mut stdout = Vec::new();
    handle_profile_with(cmd, prefs, &mut stdin, &mut stdout, &|_path| {
        Err(io::Error::other("editor not expected"))
    })?;
    Ok(String::from_utf8(stdout).expect("utf8 stdout"))
}

#[test]
fn parses_global_profile_flag_and_all_profile_subcommands() {
    let cli = Cli::try_parse_from([
        "grein",
        "--profile",
        "prod-ro",
        "--sandbox",
        "--menu",
    ])
    .expect("parse global flags with --profile");
    assert_eq!(cli.profile.as_deref(), Some("prod-ro"));
    assert!(cli.sandbox);
    assert!(cli.menu);
    assert!(cli.command.is_none());

    let short = Cli::try_parse_from(["grein", "-p", "work", "status", "--json"])
        .expect("parse short -p with subcommand");
    assert_eq!(short.profile.as_deref(), Some("work"));
    assert!(matches!(short.command, Some(CliCommand::Status(_))));

    let create = Cli::try_parse_from([
        "grein",
        "profile",
        "create",
        "prod-ro",
        "--from",
        "base.toml",
        "--isolation",
        "host",
        "--prompt-on-enter",
        "--badge",
        "PROD-RO",
        "--tone",
        "warning",
    ])
    .expect("parse profile create");
    assert_eq!(
        create.command,
        Some(CliCommand::Profile(grein_cli::args::ProfileArgs {
            command: ProfileCommand::Create {
                name: "prod-ro".to_string(),
                from: Some(PathBuf::from("base.toml")),
                isolation: Some("host".to_string()),
                prompt_on_enter: true,
                badge: Some("PROD-RO".to_string()),
                tone: Some("warning".to_string()),
            },
        }))
    );

    let show = Cli::try_parse_from(["grein", "profile", "show", "default", "--format", "json"])
        .expect("parse profile show");
    assert_eq!(
        show.command,
        Some(CliCommand::Profile(grein_cli::args::ProfileArgs {
            command: ProfileCommand::Show {
                name: "default".to_string(),
                format: OutputFormatArg::Json,
            },
        }))
    );

    let export = Cli::try_parse_from([
        "grein",
        "profile",
        "export",
        "work",
        "-",
        "--format",
        "json",
    ])
    .expect("parse profile export");
    assert_eq!(
        export.command,
        Some(CliCommand::Profile(grein_cli::args::ProfileArgs {
            command: ProfileCommand::Export {
                name: "work".to_string(),
                file: Some(PathBuf::from("-")),
                format: OutputFormatArg::Json,
            },
        }))
    );
}

#[test]
fn fresh_store_has_only_default_profile_and_show_default_renders_reference_template() {
    let store = UserPrefsStore::in_memory().expect("in-memory prefs");

    let list_out = run_in_mem(ProfileCommand::List { json: false }, &store, "")
        .expect("list profiles");
    let lines: Vec<&str> = list_out.lines().collect();
    assert_eq!(lines.len(), 1, "only default should exist: {list_out}");
    assert!(lines[0].contains("default (default)"), "{list_out}");
    assert!(lines[0].contains("backend=host"), "{list_out}");

    let json_out =
        run_in_mem(ProfileCommand::List { json: true }, &store, "").expect("list --json");
    let summaries: serde_json::Value = serde_json::from_str(&json_out).expect("valid json");
    let arr = summaries.as_array().expect("json array");
    assert_eq!(arr.len(), 1);
    assert_eq!(arr[0]["name"], "default");
    assert_eq!(arr[0]["is_default"], true);
    assert_eq!(arr[0]["backend"], "host");

    let show_toml = run_in_mem(
        ProfileCommand::Show {
            name: "default".to_string(),
            format: OutputFormatArg::Toml,
        },
        &store,
        "",
    )
    .expect("show default");
    for expected in [
        "mcp_servers",
        "podman",
        "policy",
        "prompt_on_enter",
        "badge",
        "env",
    ] {
        assert!(
            show_toml.contains(expected),
            "expected template reference to mention '{expected}':\n{show_toml}"
        );
    }

    let show_json = run_in_mem(
        ProfileCommand::Show {
            name: "default".to_string(),
            format: OutputFormatArg::Json,
        },
        &store,
        "",
    )
    .expect("show default json");
    let parsed_json: serde_json::Value = serde_json::from_str(&show_json).expect("valid json");
    assert_eq!(parsed_json["name"], "default");

    let err = run_in_mem(
        ProfileCommand::Show {
            name: "missing".to_string(),
            format: OutputFormatArg::Toml,
        },
        &store,
        "",
    )
    .expect_err("unknown profile must fail");
    assert!(err.contains("not found"), "{err}");
}

#[test]
fn create_list_default_and_delete_lifecycle() {
    let store = UserPrefsStore::in_memory().expect("in-memory prefs");

    let create_out = run_in_mem(
        ProfileCommand::Create {
            name: "prod-ro".to_string(),
            from: None,
            isolation: Some("host".to_string()),
            prompt_on_enter: true,
            badge: Some("PROD-RO".to_string()),
            tone: Some("warning".to_string()),
        },
        &store,
        "",
    )
    .expect("create prod-ro");
    assert!(create_out.contains("Created profile 'prod-ro'"), "{create_out}");

    let create_default_err = run_in_mem(
        ProfileCommand::Create {
            name: "default".to_string(),
            from: None,
            isolation: None,
            prompt_on_enter: false,
            badge: None,
            tone: None,
        },
        &store,
        "",
    )
    .expect_err("create default must be refused");
    assert!(create_default_err.contains("default"), "{create_default_err}");

    let set_default_out = run_in_mem(
        ProfileCommand::Default {
            name: Some("prod-ro".to_string()),
        },
        &store,
        "",
    )
    .expect("set default");
    assert!(set_default_out.contains("prod-ro"), "{set_default_out}");

    let get_default_out =
        run_in_mem(ProfileCommand::Default { name: None }, &store, "").expect("get default");
    assert_eq!(get_default_out.trim(), "prod-ro");

    let list_json =
        run_in_mem(ProfileCommand::List { json: true }, &store, "").expect("list --json");
    let arr: Vec<serde_json::Value> = serde_json::from_str(&list_json).expect("json array");
    assert_eq!(arr.len(), 2);
    let prod = arr.iter().find(|p| p["name"] == "prod-ro").expect("prod-ro");
    assert_eq!(prod["is_default"], true);
    assert_eq!(prod["prompt_on_enter"], true);
    assert_eq!(prod["badge"], "PROD-RO");
    assert_eq!(prod["badge_tone"], "warning");
    assert_eq!(prod["backend"], "host");

    let list_human =
        run_in_mem(ProfileCommand::List { json: false }, &store, "").expect("list human");
    assert!(list_human.contains("prod-ro (default)"), "{list_human}");
    assert!(list_human.contains("badge=PROD-RO"), "{list_human}");

    let del_default_err = run_in_mem(
        ProfileCommand::Delete {
            name: "default".to_string(),
        },
        &store,
        "",
    )
    .expect_err("delete default must be refused");
    assert!(del_default_err.contains("default"), "{del_default_err}");

    let del_out = run_in_mem(
        ProfileCommand::Delete {
            name: "prod-ro".to_string(),
        },
        &store,
        "",
    )
    .expect("delete prod-ro");
    assert!(del_out.contains("Deleted profile 'prod-ro'"), "{del_out}");

    let reset_default =
        run_in_mem(ProfileCommand::Default { name: None }, &store, "").expect("default reset");
    assert_eq!(reset_default.trim(), "default");

    let del_missing_err = run_in_mem(
        ProfileCommand::Delete {
            name: "prod-ro".to_string(),
        },
        &store,
        "",
    )
    .expect_err("deleting missing profile must error");
    assert!(del_missing_err.contains("not found"), "{del_missing_err}");

    let bad_default_err = run_in_mem(
        ProfileCommand::Default {
            name: Some("nonexistent".to_string()),
        },
        &store,
        "",
    )
    .expect_err("setting default to unknown profile must error");
    assert!(bad_default_err.contains("not found"), "{bad_default_err}");
}

#[test]
fn import_export_and_create_from_stdin_and_file() {
    let temp = tempfile::tempdir().expect("tempdir");
    let store = UserPrefsStore::in_memory().expect("in-memory prefs");

    let toml_input = r#"
name = "work"
badge = "WORK"
prompt_on_enter = true

[policy]
mode = "ask"
allow_tools = ["mcp__docs__*"]

[[mcp_servers]]
name = "docs"
transport = "stdio"
command = "docs-mcp"
args = ["--stdio"]
"#;
    let imp_out = run_in_mem(
        ProfileCommand::Import {
            file: PathBuf::from("-"),
        },
        &store,
        toml_input,
    )
    .expect("import from stdin");
    assert!(imp_out.contains("Imported profile 'work'"), "{imp_out}");

    let exported_json_path = temp.path().join("nested/work.json");
    let exp_out = run_in_mem(
        ProfileCommand::Export {
            name: "work".to_string(),
            file: Some(exported_json_path.clone()),
            format: OutputFormatArg::Json,
        },
        &store,
        "",
    )
    .expect("export json");
    assert!(exp_out.contains("Exported profile 'work'"), "{exp_out}");
    let json_raw = fs::read_to_string(&exported_json_path).expect("read exported json");
    let val: serde_json::Value = serde_json::from_str(&json_raw).expect("valid exported json");
    assert_eq!(val["name"], "work");
    assert_eq!(val["mcp_servers"][0]["name"], "docs");

    let stdout_toml = run_in_mem(
        ProfileCommand::Export {
            name: "work".to_string(),
            file: Some(PathBuf::from("-")),
            format: OutputFormatArg::Toml,
        },
        &store,
        "",
    )
    .expect("export toml stdout");
    assert!(stdout_toml.contains("name = \"work\""), "{stdout_toml}");
    assert!(stdout_toml.contains("docs-mcp"), "{stdout_toml}");

    let cloned_out = run_in_mem(
        ProfileCommand::Create {
            name: "work-ro".to_string(),
            from: Some(exported_json_path),
            isolation: None,
            prompt_on_enter: false,
            badge: Some("WORK-RO".to_string()),
            tone: None,
        },
        &store,
        "",
    )
    .expect("create from exported json");
    assert!(cloned_out.contains("Created profile 'work-ro'"), "{cloned_out}");

    let cloned = store
        .get_profile("work-ro")
        .expect("get work-ro")
        .expect("work-ro exists");
    assert_eq!(cloned.name, "work-ro");
    assert_eq!(cloned.badge.as_deref(), Some("WORK-RO"));
    assert!(cloned.prompt_on_enter);
    assert_eq!(cloned.mcp_servers.len(), 1);
    assert_eq!(cloned.mcp_servers[0].name, "docs");
}

#[test]
fn cli_edit_uses_sh_editor_updates_db_and_preserves_db_on_invalid_toml() {
    let temp = tempfile::tempdir().expect("tempdir");
    let xdg_root = temp.path().join("xdg");
    let prefs_db = xdg_root.join("prefs.db");

    // Read-only list must not eagerly create prefs.db
    let list_initial = grein_cmd(&xdg_root)
        .args(["profile", "list", "--json"])
        .output()
        .expect("run initial list");
    assert!(
        list_initial.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&list_initial.stderr)
    );
    assert!(!prefs_db.exists(), "list must not eagerly create prefs.db");

    // Seed profile via CLI create
    let create_out = grein_cmd(&xdg_root)
        .args([
            "profile",
            "create",
            "prod",
            "--badge",
            "PROD",
            "--prompt-on-enter",
        ])
        .output()
        .expect("run profile create");
    assert!(
        create_out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&create_out.stderr)
    );

    // Valid edit via #!/bin/sh fake $EDITOR
    let good_editor = temp.path().join("good-editor.sh");
    write_exec_script(
        &good_editor,
        r#"#!/bin/sh
cat > "$1" << 'EOF'
name = "prod"
badge = "PROD-RO"
badge_tone = "warning"
prompt_on_enter = true

[isolation]
backend = "host"
isolate_host_config = true

[policy]
mode = "ask"
allow_tools = ["mcp__prod_ro__*"]
deny_commands = ["kubectl delete *"]

[[mcp_servers]]
name = "prod_ro"
transport = "stdio"
command = "prod-mcp"
args = ["--readonly"]
EOF
"#,
    );

    let edit_ok = grein_cmd(&xdg_root)
        .args(["profile", "edit", "prod"])
        .env("EDITOR", &good_editor)
        .env_remove("VISUAL")
        .output()
        .expect("run profile edit");
    assert!(
        edit_ok.status.success(),
        "expected edit to succeed, stderr: {}",
        String::from_utf8_lossy(&edit_ok.stderr)
    );

    let show_after = grein_cmd(&xdg_root)
        .args(["profile", "show", "prod", "--format", "json"])
        .output()
        .expect("run profile show");
    assert!(show_after.status.success());
    let before_invalid: serde_json::Value =
        serde_json::from_slice(&show_after.stdout).expect("parse show json");
    assert_eq!(before_invalid["badge"], "PROD-RO");
    assert_eq!(before_invalid["policy"]["mode"], "ask");
    assert_eq!(before_invalid["mcp_servers"][0]["name"], "prod_ro");

    // Failing edit via #!/bin/sh fake $EDITOR writing invalid TOML must NOT corrupt grein.db
    let bad_editor = temp.path().join("bad-editor.sh");
    write_exec_script(
        &bad_editor,
        "#!/bin/sh\nprintf 'name = \"prod\"\\n[policy\\nbroken = [\\n' > \"$1\"\n",
    );

    let edit_bad = grein_cmd(&xdg_root)
        .args(["profile", "edit", "prod"])
        .env("EDITOR", &bad_editor)
        .env_remove("VISUAL")
        .output()
        .expect("run invalid profile edit");
    assert!(
        !edit_bad.status.success(),
        "invalid TOML from editor must fail"
    );
    let edit_bad_stderr = String::from_utf8_lossy(&edit_bad.stderr);
    assert!(
        edit_bad_stderr.contains("preserved at "),
        "failed edit must print preserved temp file path: {edit_bad_stderr}"
    );
    let preserved_path = edit_bad_stderr
        .split("preserved at ")
        .nth(1)
        .and_then(|s| s.split(')').next())
        .map(PathBuf::from)
        .expect("preserved path in stderr");
    assert!(preserved_path.is_file(), "preserved temp file must exist");
    let dir_mode = fs::metadata(preserved_path.parent().unwrap())
        .unwrap()
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(dir_mode, 0o700, "TempEditDir must have 0700 permissions");
    let file_mode = fs::metadata(&preserved_path)
        .unwrap()
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(file_mode, 0o600, "temp profile edit file must have 0600 permissions");
    let _ = fs::remove_dir_all(preserved_path.parent().unwrap());

    let show_after_bad = grein_cmd(&xdg_root)
        .args(["profile", "show", "prod", "--format", "json"])
        .output()
        .expect("run profile show after failed edit");
    assert!(show_after_bad.status.success());
    let after_invalid: serde_json::Value =
        serde_json::from_slice(&show_after_bad.stdout).expect("parse show json");
    assert_eq!(
        before_invalid, after_invalid,
        "failed edit must leave grein.db completely unchanged"
    );

    // --sandbox keeps profile writes strictly in-memory
    let sandbox_create = grein_cmd(&xdg_root)
        .args(["--sandbox", "profile", "create", "ephemeral-sb"])
        .output()
        .expect("run sandbox profile create");
    assert!(
        sandbox_create.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&sandbox_create.stderr)
    );
    let show_sb = grein_cmd(&xdg_root)
        .args(["profile", "show", "ephemeral-sb"])
        .output()
        .expect("show ephemeral-sb outside sandbox");
    assert!(
        !show_sb.status.success(),
        "--sandbox profile write must not persist to grein.db"
    );
}

#[test]
fn cli_doctor_container_runtime_check_stays_ok_with_and_without_podman() {
    let temp = tempfile::tempdir().expect("tempdir");
    let xdg_root = temp.path().join("xdg");
    let empty_bin = temp.path().join("empty-bin");
    fs::create_dir_all(&empty_bin).expect("mkdir empty bin");

    // Preserve system git for doctor check while hiding any host podman
    let fake_git = empty_bin.join("git");
    write_exec_script(&fake_git, "#!/bin/sh\necho 'git version 2.45.0'\n");

    let no_podman = grein_cmd(&xdg_root)
        .args(["doctor", "--json"])
        .env("PATH", &empty_bin)
        .env("TERM", "xterm-256color")
        .env("LC_ALL", "en_US.UTF-8")
        .stdin(Stdio::null())
        .output()
        .expect("run doctor without podman");
    assert!(
        no_podman.status.success(),
        "doctor must stay green without podman, stderr: {}",
        String::from_utf8_lossy(&no_podman.stderr)
    );
    let no_podman_json: serde_json::Value =
        serde_json::from_slice(&no_podman.stdout).expect("parse doctor json");
    let no_podman_check = no_podman_json["checks"]
        .as_array()
        .expect("checks")
        .iter()
        .find(|c| c["name"] == "container_runtime")
        .expect("container_runtime check");
    assert_eq!(no_podman_check["status"], "ok");
    assert!(
        no_podman_check["detail"]
            .as_str()
            .expect("detail")
            .contains("optional"),
        "{no_podman_check}"
    );

    let fake_podman = empty_bin.join("podman");
    write_exec_script(&fake_podman, "#!/bin/sh\necho 'podman version 5.3.1'\n");
    let with_podman = grein_cmd(&xdg_root)
        .args(["doctor", "--json"])
        .env("PATH", &empty_bin)
        .env("TERM", "xterm-256color")
        .env("LC_ALL", "en_US.UTF-8")
        .stdin(Stdio::null())
        .output()
        .expect("run doctor with fake podman");
    assert!(with_podman.status.success());
    let with_podman_json: serde_json::Value =
        serde_json::from_slice(&with_podman.stdout).expect("parse doctor json");
    let with_podman_check = with_podman_json["checks"]
        .as_array()
        .expect("checks")
        .iter()
        .find(|c| c["name"] == "container_runtime")
        .expect("container_runtime check");
    assert_eq!(with_podman_check["status"], "ok");
    assert_eq!(
        with_podman_check["detail"],
        "podman available (podman version 5.3.1)"
    );
}
