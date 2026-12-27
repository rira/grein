use std::fs;
#[cfg(unix)]
use std::os::unix::fs::symlink;
use std::path::Path;
use std::sync::Arc;

use grein_cli::bootstrap::engine_deps_for_storage;
use grein_cli::engine::{AgentTurnPort, InProcessEngine, ThreadUseCasePort};
use grein_cli::skills_discovery::{
    merge_available_commands, AgentCommandDiscoveryPort, FsAgentCommandDiscoveryProvider,
    MAX_DISCOVERED_FILES, MAX_FILE_BYTES,
};
use grein_core::port::dto::{AgentSlashCommand, EngineStreamEvent};
use grein_core::storage::sqlite::SqliteStorage;

fn write_file(path: &Path, content: &str) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create parent dirs");
    }
    fs::write(path, content).expect("write file");
}

#[test]
fn discovers_skills_workflows_commands_with_provider_filtering_and_precedence() {
    let temp = tempfile::tempdir().expect("tempdir");
    let repo = temp.path().join("repo");
    let home = temp.path().join("home");

    // Shared repo skill with multiline YAML >-
    write_file(
        &repo.join(".agents/skills/shared-skill/SKILL.md"),
        "---\nname: shared-skill\ndescription: >-\n  Shared repo skill description\n  second line\n---\n# Ignored\n",
    );

    // Repo gemini skill overriding user-global and builtin
    write_file(
        &repo.join(".gemini/skills/two-tier/SKILL.md"),
        "---\nname: \"two-tier\"\ndescription: 'Repo override skill'\n---\n",
    );
    write_file(
        &home.join(".gemini/config/skills/two-tier/SKILL.md"),
        "---\nname: two-tier\ndescription: User-global skill\n---\n",
    );
    write_file(
        &home.join(".gemini/antigravity-cli/builtin/skills/two-tier/SKILL.md"),
        "---\nname: Two-Tier\ndescription: Builtin skill\n---\n",
    );

    // User-global overrides builtin
    write_file(
        &home.join(".gemini/config/skills/deploy-app/SKILL.md"),
        "---\ndescription: User deploy skill\n---\n",
    );
    write_file(
        &home.join(".gemini/antigravity-cli/builtin/skills/deploy-app/SKILL.md"),
        "---\nname: deploy-app\ndescription: Builtin deploy skill\n---\n",
    );
    write_file(
        &home.join(".gemini/antigravity-cli/builtin/skills/builtin-only/SKILL.md"),
        "---\nname: builtin-only\ndescription: |\n  Builtin only skill\n---\n",
    );

    // Workflows (repo + global) without frontmatter -> fallback to heading
    write_file(
        &repo.join(".agent/workflows/ship.md"),
        "# Ship Release\nDetails here.\n",
    );
    write_file(
        &repo.join(".gemini/workflows/verify-pr.md"),
        "---\ndescription: Verify PR checks\n---\n",
    );
    write_file(
        &home.join(".gemini/antigravity/global_workflows/daily-standup.md"),
        "---\nname: daily-standup\ndescription: Summarize yesterday\n---\n",
    );

    // Claude commands (top-level & nested sub:cmd) and skills
    write_file(
        &repo.join(".claude/commands/review.md"),
        "---\ndescription: Repo claude review\n---\n",
    );
    write_file(
        &repo.join(".claude/commands/git/commit.md"),
        "# Create clean git commit\n",
    );
    write_file(
        &repo.join(".claude/skills/rust-idioms/SKILL.md"),
        "---\nname: rust-idioms\ndescription: Idiomatic Rust\n---\n",
    );
    write_file(
        &home.join(".claude/commands/ops/tail.md"),
        "---\ndescription: Tail logs\n---\n",
    );
    write_file(
        &home.join(".claude/skills/user-claude/SKILL.md"),
        "---\ndescription: User claude skill\n---\n",
    );

    let provider = FsAgentCommandDiscoveryProvider::with_home_dir(Some(home.clone()));

    // 1. Provider = None -> discovers all
    let all = provider.discover_commands(None, Some(&repo));
    let names: Vec<&str> = all.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(
        names,
        vec![
            "builtin-only",
            "daily-standup",
            "deploy-app",
            "git:commit",
            "ops:tail",
            "review",
            "rust-idioms",
            "shared-skill",
            "ship",
            "two-tier",
            "user-claude",
            "verify-pr",
        ]
    );
    let find = |n: &str| {
        all.iter()
            .find(|c| c.name == n)
            .expect("missing cmd")
            .description
            .as_str()
    };
    assert_eq!(
        find("shared-skill"),
        "[skill] Shared repo skill description"
    );
    assert_eq!(find("two-tier"), "[skill] Repo override skill");
    assert_eq!(find("deploy-app"), "[skill] User deploy skill");
    assert_eq!(find("builtin-only"), "[skill] Builtin only skill");
    assert_eq!(find("ship"), "[workflow] Ship Release");
    assert_eq!(find("verify-pr"), "[workflow] Verify PR checks");
    assert_eq!(find("daily-standup"), "[workflow] Summarize yesterday");
    assert_eq!(find("review"), "[cmd] Repo claude review");
    assert_eq!(find("git:commit"), "[cmd] Create clean git commit");
    assert_eq!(find("ops:tail"), "[cmd] Tail logs");

    // 2. Provider = "agy" / "gemini-2.5" -> includes shared + gemini/agy, excludes claude
    for hint in ["agy", "antigravity", "gemini-2.5-pro"] {
        let agy_cmds = provider.discover_commands(Some(hint), Some(&repo));
        let agy_names: Vec<&str> = agy_cmds.iter().map(|c| c.name.as_str()).collect();
        assert!(agy_names.contains(&"shared-skill"));
        assert!(agy_names.contains(&"two-tier"));
        assert!(agy_names.contains(&"ship"));
        assert!(agy_names.contains(&"daily-standup"));
        assert!(agy_names.contains(&"builtin-only"));
        assert!(!agy_names.contains(&"review"), "{hint} must exclude claude");
        assert!(!agy_names.contains(&"git:commit"));
        assert!(!agy_names.contains(&"rust-idioms"));
    }

    // 3. Provider = "claude" -> includes shared + claude, excludes gemini/agy
    let claude_cmds = provider.discover_commands(Some("claude"), Some(&repo));
    let claude_names: Vec<&str> = claude_cmds.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(
        claude_names,
        vec![
            "git:commit",
            "ops:tail",
            "review",
            "rust-idioms",
            "shared-skill",
            "user-claude",
        ]
    );
}

#[test]
fn enforces_symlink_and_size_safety_bounds_and_acp_merge_precedence() {
    let temp = tempfile::tempdir().expect("tempdir");
    let repo = temp.path().join("repo");
    let outside = temp.path().join("outside");

    write_file(
        &outside.join("secret/SKILL.md"),
        "---\nname: secret\ndescription: Must not be followed\n---\n",
    );
    write_file(
        &repo.join(".agents/skills/good-skill/SKILL.md"),
        "---\nname: good-skill\ndescription: Valid skill\n---\n",
    );
    // Oversized file > MAX_FILE_BYTES: frontmatter at top is still parsed within bounded read
    let mut big_body = String::from("---\nname: big-skill\ndescription: Bounded large file\n---\n");
    big_body.push_str(&"x".repeat(MAX_FILE_BYTES * 2));
    write_file(&repo.join(".agents/skills/big-skill/SKILL.md"), &big_body);

    #[cfg(unix)]
    {
        fs::create_dir_all(repo.join(".agents/skills/link-file")).unwrap();
        symlink(
            outside.join("secret/SKILL.md"),
            repo.join(".agents/skills/link-file/SKILL.md"),
        )
        .unwrap();
        symlink(outside.join("secret"), repo.join(".agents/skills/link-dir")).unwrap();
    }

    let provider = FsAgentCommandDiscoveryProvider::with_home_dir(None);
    let discovered = provider.discover_commands(None, Some(&repo));
    let names: Vec<&str> = discovered.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(names, vec!["big-skill", "good-skill"]);
    assert!(!names.contains(&"secret"));

    // MAX_DISCOVERED_FILES bound
    let many_repo = temp.path().join("many");
    for i in 0..(MAX_DISCOVERED_FILES + 25) {
        write_file(
            &many_repo.join(format!(".agents/skills/s-{i:04}/SKILL.md")),
            &format!("---\nname: s-{i:04}\ndescription: Skill {i}\n---\n"),
        );
    }
    let capped = provider.discover_commands(None, Some(&many_repo));
    assert_eq!(capped.len(), MAX_DISCOVERED_FILES);

    // merge_available_commands: ACP wins on case-insensitive collision
    let acp = vec![
        AgentSlashCommand {
            name: "compact".into(),
            description: "ACP compact".into(),
            arg_hint: Some("[focus]".into()),
        },
        AgentSlashCommand {
            name: "good-skill".into(),
            description: "ACP authoritative description".into(),
            arg_hint: Some("[arg]".into()),
        },
    ];
    let merged = merge_available_commands(acp, discovered);
    assert_eq!(merged.len(), 3);
    assert_eq!(merged[0].name, "compact");
    assert_eq!(merged[1].name, "good-skill");
    assert_eq!(merged[1].description, "ACP authoritative description");
    assert_eq!(merged[1].arg_hint.as_deref(), Some("[arg]"));
    assert_eq!(merged[2].name, "big-skill");
}

#[cfg(unix)]
#[tokio::test]
async fn engine_hydrates_local_skills_with_empty_or_delayed_acp_commands() {
    use std::os::unix::fs::PermissionsExt;

    let temp = tempfile::tempdir().expect("tempdir");
    let repo = temp.path().join("repo");
    let home = temp.path().join("home");
    write_file(
        &repo.join(".agents/skills/my-local-skill/SKILL.md"),
        "---\nname: my-local-skill\ndescription: Local skill\n---\n",
    );
    write_file(
        &repo.join(".agents/skills/review/SKILL.md"),
        "---\nname: review\ndescription: Local review fallback\n---\n",
    );

    // 1. Delayed snake_case available_commands_update merges over local skills
    let script_delayed = temp.path().join("mock_acp_delayed.sh");
    write_file(
        &script_delayed,
        r#"#!/bin/sh
while IFS= read -r line; do
    rest=${line#*\"id\":}; id=${rest%%,*}; id=${id%%\}*}
    case "$line" in
        *'"method":"initialize"'*)
            printf '{"jsonrpc":"2.0","id":%s,"result":{"protocolVersion":1,"agentInfo":{"name":"mock","version":"1.0"},"authMethods":[],"agentCapabilities":{}}}\n' "$id"
            ;;
        *'"method":"session/new"'*)
            printf '{"jsonrpc":"2.0","id":%s,"result":{"sessionId":"sess-delayed"}}\n' "$id"
            printf '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"sess-delayed","update":{"sessionUpdate":"available_commands_update","available_commands":[{"name":"review","description":"ACP review"}]}}}\n'
            ;;
    esac
done
"#,
    );
    let mut perms = fs::metadata(&script_delayed).unwrap().permissions();
    perms.set_mode(0o755);
    fs::set_permissions(&script_delayed, perms).unwrap();

    let storage = Arc::new(SqliteStorage::in_memory().expect("sqlite"));
    let mut deps = engine_deps_for_storage(
        storage,
        repo.clone(),
        Some(grein_cli::engine::AcpBackendConfig {
            command: script_delayed.to_string_lossy().into_owned(),
            args: Vec::new(),
            auth_method: None,
            cwd: repo.clone(),
        }),
    );
    deps.command_discovery = Some(Arc::new(FsAgentCommandDiscoveryProvider::with_home_dir(
        Some(home.clone()),
    )));

    let engine = InProcessEngine::with_dependencies(deps).expect("engine");
    let mut rx = engine.subscribe_tui_events();
    let main = engine.ensure_main_thread().await.expect("main");

    let opts = engine
        .agent_options(&main.thread_id)
        .await
        .expect("options");
    let rev = opts
        .available_commands
        .iter()
        .find(|c| c.name == "review")
        .expect("review");
    assert_eq!(rev.description, "ACP review");
    assert!(opts
        .available_commands
        .iter()
        .any(|c| c.name == "my-local-skill"));

    let mut saw_merged_event = false;
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(3);
    while let Ok(Some(ev)) = tokio::time::timeout_at(deadline, rx.recv()).await {
        if let EngineStreamEvent::AgentCommandsUpdated { commands, .. } = ev {
            if commands.iter().any(|c| c.name == "my-local-skill")
                && commands
                    .iter()
                    .any(|c| c.name == "review" && c.description == "ACP review")
            {
                saw_merged_event = true;
                break;
            }
        }
    }
    assert!(
        saw_merged_event,
        "expected AgentCommandsUpdated with merged ACP + local skills"
    );

    // 2. Inline session/new availableCommands + empty available_commands_update preserves local skills
    let script_inline = temp.path().join("mock_acp_inline.sh");
    write_file(
        &script_inline,
        r#"#!/bin/sh
while IFS= read -r line; do
    rest=${line#*\"id\":}; id=${rest%%,*}; id=${id%%\}*}
    case "$line" in
        *'"method":"initialize"'*)
            printf '{"jsonrpc":"2.0","id":%s,"result":{"protocolVersion":1,"agentInfo":{"name":"mock","version":"1.0"},"authMethods":[],"agentCapabilities":{}}}\n' "$id"
            ;;
        *'"method":"session/new"'*)
            printf '{"jsonrpc":"2.0","id":%s,"result":{"sessionId":"sess-inline","availableCommands":[{"name":"inline-cmd","description":"Inline cmd"}]}}\n' "$id"
            printf '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"sess-inline","update":{"sessionUpdate":"available_commands_update","availableCommands":[]}}}\n'
            ;;
    esac
done
"#,
    );
    let mut perms2 = fs::metadata(&script_inline).unwrap().permissions();
    perms2.set_mode(0o755);
    fs::set_permissions(&script_inline, perms2).unwrap();

    let storage2 = Arc::new(SqliteStorage::in_memory().expect("sqlite2"));
    let mut deps2 = engine_deps_for_storage(
        storage2,
        repo.clone(),
        Some(grein_cli::engine::AcpBackendConfig {
            command: script_inline.to_string_lossy().into_owned(),
            args: Vec::new(),
            auth_method: None,
            cwd: repo.clone(),
        }),
    );
    deps2.command_discovery = Some(Arc::new(FsAgentCommandDiscoveryProvider::with_home_dir(
        Some(home),
    )));
    let engine2 = InProcessEngine::with_dependencies(deps2).expect("engine2");
    let main2 = engine2.ensure_main_thread().await.expect("main2");
    let opts2 = engine2
        .agent_options(&main2.thread_id)
        .await
        .expect("options2");
    assert!(opts2
        .available_commands
        .iter()
        .any(|c| c.name == "my-local-skill"));
    assert!(opts2.available_commands.iter().any(|c| c.name == "review"));
}

#[test]
fn unclosed_yaml_frontmatter_skips_opening_dash_delimiter_in_description() {
    let temp = tempfile::TempDir::new().unwrap();
    let repo = temp.path().join("repo");
    let skill_dir = repo.join(".agents/skills/unclosed");
    write_file(
        &skill_dir.join("SKILL.md"),
        "---\n# Unclosed Frontmatter Heading\nBody summary here.\n",
    );

    let provider = FsAgentCommandDiscoveryProvider::with_home_dir(None);
    let cmds = provider.discover_commands(Some("agy"), Some(&repo));
    let cmd = cmds
        .iter()
        .find(|c| c.name == "unclosed")
        .expect("unclosed frontmatter skill discovered");
    assert_eq!(cmd.description, "[skill] Unclosed Frontmatter Heading");
}
