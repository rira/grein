use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

use grein_core::model::{
    Anchor, AnchorId, AuthorRole, ConversationNode, NodeId, Thread, ThreadId, ThreadKind,
    ThreadStatus,
};
use grein_core::paths::resolve_config_base_from_env;
use grein_core::port::dto::{
    ProfileSummary as DtoProfileSummary, ThreadMeta, ThreadSummary, UserPreferencesSnapshot,
};
use grein_core::port::outbound::{PreferenceRepository, SessionRepository};
use grein_core::profiles::{
    parse_profile_json, parse_profile_toml, render_mcp_servers_json, render_profile_json,
    render_profile_template_toml, render_profile_toml, try_render_mcp_servers_json,
    validate_profile_name, BadgeTone, IsolationBackend, IsolationConfig, McpServerConfig,
    McpTransport, MountSpec, PodmanProfileConfig, ProfileConfig, ProfilePolicyConfig,
    ProfileSummary, WorkspaceMountMode,
};
use grein_core::storage::SqliteStorage;
use grein_core::UserPrefsStore;
use rusqlite::{params, Connection};
use serde_json::Value;
use uuid::Uuid;

struct TempDirGuard {
    path: PathBuf,
}

impl TempDirGuard {
    fn new(label: &str) -> Self {
        let path = std::env::temp_dir().join(format!("grein-v010-core-{label}-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&path).expect("create temp dir");
        Self { path }
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

fn sample_podman_profile() -> ProfileConfig {
    let mut env = BTreeMap::new();
    env.insert("RUST_BACKTRACE".into(), "1".into());

    let mut headers = BTreeMap::new();
    headers.insert("Authorization".into(), "Bearer tok".into());

    let mut mcp_env = BTreeMap::new();
    mcp_env.insert("LOG_LEVEL".into(), "info".into());

    ProfileConfig {
        name: "Sandbox_Prod-1".into(),
        description: Some("Isolated podman workspace".into()),
        badge: None,
        badge_tone: BadgeTone::Warning,
        prompt_on_enter: true,
        default_agent_provider: Some("claude".into()),
        isolation: IsolationConfig {
            backend: IsolationBackend::Podman,
            isolate_host_config: true,
            podman: Some(PodmanProfileConfig {
                image: "ghcr.io/grein/dev:latest".into(),
                workspace_mount: WorkspaceMountMode::ReadOnly,
                network: "none".into(),
                encapsulate_shell: true,
                auth_mounts: vec![MountSpec {
                    source: "/home/u/.claude".into(),
                    target: "/root/.claude".into(),
                    read_only: true,
                }],
                extra_args: vec!["--pids-limit=256".into()],
            }),
        },
        policy: ProfilePolicyConfig {
            mode: Some("safe".into()),
            allow_read_tools: Some(true),
            auto_allow_writes_in_worktrees: Some(false),
            allow_all: Some(false),
            allow_tools: vec!["read".into()],
            deny_tools: vec!["bash".into()],
            allow_commands: vec!["cargo test".into()],
            deny_commands: vec!["rm -rf".into()],
            allowed_command_prefixes: vec!["cargo ".into()],
        },
        mcp_servers: vec![
            McpServerConfig {
                name: "fs".into(),
                transport: McpTransport::Stdio,
                command: Some("npx".into()),
                args: vec![
                    "-y".into(),
                    "@modelcontextprotocol/server-filesystem".into(),
                ],
                env: mcp_env,
                env_from_host: vec!["HOME".into(), "MISSING_VAR".into()],
                ..McpServerConfig::default()
            },
            McpServerConfig {
                name: "docs".into(),
                transport: McpTransport::Http,
                url: Some("https://mcp.example.com/v1".into()),
                headers,
                ..McpServerConfig::default()
            },
        ],
        env,
        env_from_host: vec!["ANTHROPIC_API_KEY".into()],
        env_remove: vec!["AWS_SECRET_ACCESS_KEY".into()],
    }
}

#[test]
fn profile_name_validation_and_effective_badge() {
    assert_eq!(
        validate_profile_name("  My_Profile-01 ").unwrap(),
        "my_profile-01"
    );
    assert_eq!(validate_profile_name(&"a".repeat(48)).unwrap().len(), 48);

    assert!(validate_profile_name("").is_err());
    assert!(validate_profile_name("   ").is_err());
    assert!(validate_profile_name(&"a".repeat(49)).is_err());
    assert!(validate_profile_name("bad name").is_err());
    assert!(validate_profile_name("bad/name").is_err());
    assert!(validate_profile_name("bad.name").is_err());

    let builtin = ProfileConfig::builtin_default();
    assert_eq!(builtin.name, "default");
    assert!(!builtin.isolation.isolate_host_config);
    assert_eq!(builtin.isolation.backend, IsolationBackend::Host);
    assert_eq!(builtin.effective_badge(), None);
    let builtin_summary = builtin.summary(true);
    assert_eq!(builtin_summary.backend, "host");
    assert!(builtin_summary.is_default);
    assert_eq!(builtin_summary.badge, None);

    let custom = ProfileConfig {
        name: "review".into(),
        ..ProfileConfig::default()
    };
    assert!(custom.isolation.isolate_host_config);
    assert_eq!(custom.effective_badge().as_deref(), Some("REVIEW"));

    let explicit = ProfileConfig {
        name: "review".into(),
        badge: Some("REV".into()),
        badge_tone: BadgeTone::Accent,
        ..ProfileConfig::default()
    };
    assert_eq!(explicit.effective_badge().as_deref(), Some("REV"));
    assert_eq!(explicit.summary(false).badge_tone, BadgeTone::Accent);
}

#[test]
fn profile_validation_rejects_invalid_podman_and_mcp_configs() {
    let missing_podman = ProfileConfig {
        name: "pod".into(),
        isolation: IsolationConfig {
            backend: IsolationBackend::Podman,
            isolate_host_config: true,
            podman: None,
        },
        ..ProfileConfig::default()
    };
    assert!(missing_podman.validate().is_err());

    let empty_image = ProfileConfig {
        name: "pod".into(),
        isolation: IsolationConfig {
            backend: IsolationBackend::Podman,
            isolate_host_config: true,
            podman: Some(PodmanProfileConfig::default()),
        },
        ..ProfileConfig::default()
    };
    assert!(empty_image.validate().is_err());

    let bad_stdio = ProfileConfig {
        name: "mcp-bad".into(),
        mcp_servers: vec![McpServerConfig {
            name: "srv".into(),
            transport: McpTransport::Stdio,
            command: None,
            ..McpServerConfig::default()
        }],
        ..ProfileConfig::default()
    };
    assert!(bad_stdio.validate().is_err());

    let bad_http = ProfileConfig {
        name: "mcp-http".into(),
        mcp_servers: vec![McpServerConfig {
            name: "srv".into(),
            transport: McpTransport::Http,
            url: Some("   ".into()),
            ..McpServerConfig::default()
        }],
        ..ProfileConfig::default()
    };
    assert!(bad_http.validate().is_err());

    let bad_container = ProfileConfig {
        name: "mcp-ctr".into(),
        mcp_servers: vec![McpServerConfig {
            name: "srv".into(),
            transport: McpTransport::Container,
            image: None,
            ..McpServerConfig::default()
        }],
        ..ProfileConfig::default()
    };
    assert!(bad_container.validate().is_err());

    let dup_mcp = ProfileConfig {
        name: "mcp-dup".into(),
        mcp_servers: vec![
            McpServerConfig {
                name: "same".into(),
                transport: McpTransport::Stdio,
                command: Some("cat".into()),
                ..McpServerConfig::default()
            },
            McpServerConfig {
                name: "same".into(),
                transport: McpTransport::Http,
                url: Some("http://localhost:8080".into()),
                ..McpServerConfig::default()
            },
        ],
        ..ProfileConfig::default()
    };
    assert!(dup_mcp.validate().is_err());
}

#[test]
fn profile_toml_and_json_roundtrip_and_defaults() {
    let mut expected = sample_podman_profile();
    expected.normalize().expect("valid sample profile");

    let toml_text = render_profile_toml(&expected).expect("render toml");
    let from_toml = parse_profile_toml(&toml_text).expect("parse toml");
    assert_eq!(from_toml, expected);

    let json_text = render_profile_json(&expected).expect("render json");
    let from_json = parse_profile_json(&json_text).expect("parse json");
    assert_eq!(from_json, expected);

    let minimal_toml = r#"
        name = "QuickTest"
        [isolation]
        backend = "podman"
        [isolation.podman]
        image = "alpine:latest"
    "#;
    let parsed_minimal = parse_profile_toml(minimal_toml).expect("parse minimal podman toml");
    assert_eq!(parsed_minimal.name, "quicktest");
    assert!(parsed_minimal.isolation.isolate_host_config);
    let podman = parsed_minimal.isolation.podman.expect("podman config");
    assert_eq!(podman.workspace_mount, WorkspaceMountMode::ReadWrite);
    assert_eq!(podman.network, "none");
    assert!(podman.encapsulate_shell);
}

#[test]
fn render_mcp_servers_json_resolves_host_env_and_all_transports() {
    let mut host_env = BTreeMap::new();
    host_env.insert("GITHUB_TOKEN".into(), "ghp_secret".into());
    host_env.insert("OVERRIDE_ME".into(), "from_host".into());

    let mut explicit_env = BTreeMap::new();
    explicit_env.insert("OVERRIDE_ME".into(), "from_profile".into());

    let mut headers = BTreeMap::new();
    headers.insert("X-Api-Key".into(), "abc".into());

    let servers = vec![
        McpServerConfig {
            name: "gh".into(),
            transport: McpTransport::Stdio,
            command: Some("mcp-github".into()),
            args: vec!["--stdio".into()],
            env: explicit_env,
            env_from_host: vec!["GITHUB_TOKEN".into(), "OVERRIDE_ME".into(), "ABSENT".into()],
            ..McpServerConfig::default()
        },
        McpServerConfig {
            name: "remote".into(),
            transport: McpTransport::Sse,
            url: Some("https://example.org/sse".into()),
            headers,
            ..McpServerConfig::default()
        },
        McpServerConfig {
            name: "db-ctr".into(),
            transport: McpTransport::Container,
            image: Some("ghcr.io/mcp/sqlite:1".into()),
            network: Some("none".into()),
            read_only_root: true,
            mounts: vec![MountSpec {
                source: "/data".into(),
                target: "/mnt/data".into(),
                read_only: true,
            }],
            args: vec!["/mnt/data/app.db".into()],
            env_from_host: vec!["GITHUB_TOKEN".into()],
            ..McpServerConfig::default()
        },
    ];

    let rendered = render_mcp_servers_json(&servers, &host_env);
    let parsed: Value = serde_json::from_str(&rendered).expect("valid mcpServers json");
    let mcp = parsed["mcpServers"].as_object().expect("mcpServers object");

    assert_eq!(mcp["gh"]["command"], "mcp-github");
    assert_eq!(mcp["gh"]["args"][0], "--stdio");
    assert_eq!(mcp["gh"]["env"]["GITHUB_TOKEN"], "ghp_secret");
    assert_eq!(mcp["gh"]["env"]["OVERRIDE_ME"], "from_profile");
    assert!(mcp["gh"]["env"].get("ABSENT").is_none());

    assert_eq!(mcp["remote"]["type"], "sse");
    assert_eq!(mcp["remote"]["url"], "https://example.org/sse");
    assert_eq!(mcp["remote"]["headers"]["X-Api-Key"], "abc");

    assert_eq!(mcp["db-ctr"]["command"], "podman");
    let ctr_args: Vec<&str> = mcp["db-ctr"]["args"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap())
        .collect();
    assert_eq!(
        ctr_args,
        vec![
            "run",
            "--rm",
            "-i",
            "--cap-drop=ALL",
            "--network",
            "none",
            "--read-only",
            "-v",
            "/data:/mnt/data:ro",
            "-e",
            "GITHUB_TOKEN",
            "ghcr.io/mcp/sqlite:1",
            "/mnt/data/app.db",
        ]
    );
    assert_eq!(mcp["db-ctr"]["env"]["GITHUB_TOKEN"], "ghp_secret");
}

#[test]
fn prefs_store_profile_crud_default_and_readonly_snapshot() {
    let dir = TempDirGuard::new("prefs");
    let db_path = dir.path.join("grein.db");
    let store = UserPrefsStore::open(&db_path).expect("open prefs store");

    assert_eq!(store.default_profile().unwrap(), "default");
    let initial = store.list_profiles().unwrap();
    assert_eq!(initial.len(), 1);
    assert_eq!(initial[0], ProfileConfig::builtin_default());

    assert!(store.set_default_profile("nonexistent").is_err());
    assert!(store.delete_profile("default").is_err());

    let sample = sample_podman_profile();
    store.upsert_profile(&sample).expect("upsert profile");

    let fetched = store
        .get_profile("SANDBOX_PROD-1")
        .unwrap()
        .expect("profile exists");
    assert_eq!(fetched.name, "sandbox_prod-1");
    assert_eq!(fetched.mcp_servers.len(), 2);

    store
        .set_default_profile("sandbox_prod-1")
        .expect("set default profile");
    assert_eq!(store.default_profile().unwrap(), "sandbox_prod-1");

    let summaries = store.list_profile_summaries().unwrap();
    assert_eq!(summaries.len(), 2);
    assert_eq!(summaries[0].name, "default");
    assert!(!summaries[0].is_default);
    assert_eq!(summaries[1].name, "sandbox_prod-1");
    assert!(summaries[1].is_default);
    assert_eq!(summaries[1].backend, "podman");
    assert_eq!(summaries[1].mcp_count, 2);

    let repo: Arc<dyn PreferenceRepository> =
        Arc::new(UserPrefsStore::open_read_only_snapshot(&db_path).expect("readonly snapshot"));
    assert_eq!(repo.default_profile().unwrap(), "sandbox_prod-1");
    assert_eq!(repo.list_profiles().unwrap().len(), 2);

    assert!(store.delete_profile("sandbox_prod-1").unwrap());
    assert!(!store.delete_profile("sandbox_prod-1").unwrap());
    assert_eq!(store.default_profile().unwrap(), "default");
    assert_eq!(store.get_profile("sandbox_prod-1").unwrap(), None);
}

#[test]
fn paths_config_base_dir_precedence() {
    assert_eq!(resolve_config_base_from_env(None, None, None), None);
    assert_eq!(
        resolve_config_base_from_env(Some("  "), Some(""), Some(" ")),
        None
    );
    assert_eq!(
        resolve_config_base_from_env(Some("/custom/grein-cfg"), Some("/xdg/cfg"), Some("/home/u"),),
        Some(PathBuf::from("/custom/grein-cfg"))
    );
    assert_eq!(
        resolve_config_base_from_env(None, Some("/xdg/cfg"), Some("/home/u")),
        Some(PathBuf::from("/xdg/cfg/grein"))
    );
    assert_eq!(
        resolve_config_base_from_env(None, None, Some("/home/u")),
        Some(PathBuf::from("/home/u/.config/grein"))
    );
}

#[test]
fn sqlite_migrates_legacy_threads_without_profile_id_and_persists_profile_id() {
    let conn = Connection::open_in_memory().expect("in memory sqlite");
    conn.execute_batch(
        "CREATE TABLE nodes (
            id TEXT PRIMARY KEY NOT NULL,
            parent_id TEXT,
            role TEXT NOT NULL,
            content TEXT NOT NULL,
            created_at INTEGER NOT NULL,
            FOREIGN KEY (parent_id) REFERENCES nodes(id) ON DELETE RESTRICT
        );
        CREATE TABLE threads (
            id TEXT PRIMARY KEY NOT NULL,
            parent_node_id TEXT NOT NULL,
            anchor_id TEXT NOT NULL,
            active_leaf_id TEXT NOT NULL,
            status TEXT NOT NULL,
            created_at INTEGER NOT NULL,
            title TEXT NOT NULL DEFAULT '',
            acp_session_id TEXT,
            merged INTEGER NOT NULL DEFAULT 0,
            parent_thread_id TEXT,
            kind TEXT NOT NULL DEFAULT 'agent',
            cwd TEXT,
            custom_name TEXT,
            agent_provider TEXT,
            workspace_root TEXT,
            FOREIGN KEY (parent_node_id) REFERENCES nodes(id) ON DELETE RESTRICT,
            FOREIGN KEY (active_leaf_id) REFERENCES nodes(id) ON DELETE RESTRICT
        );",
    )
    .expect("legacy schema");

    let root = ConversationNode::new_root(AuthorRole::User, "hello");
    let legacy_tid = ThreadId::new_v7();
    let anchor_id = AnchorId::new_v7();
    conn.execute(
        "INSERT INTO nodes (id, parent_id, role, content, created_at) VALUES (?1, NULL, 'user', 'hello', 1)",
        params![root.id.to_string()],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO threads (id, parent_node_id, anchor_id, active_leaf_id, status, created_at, title)
         VALUES (?1, ?2, ?3, ?2, 'idle', 2, 'Legacy')",
        params![legacy_tid.to_string(), root.id.to_string(), anchor_id.to_string()],
    )
    .unwrap();

    let storage = SqliteStorage::new(conn).expect("migrate legacy db");
    storage.run_migrations().expect("idempotent migrations");

    let legacy_loaded = storage.get_thread(legacy_tid).unwrap().unwrap();
    assert_eq!(legacy_loaded.profile_id(), None);

    let new_tid = ThreadId::new_v7();
    let profiled = Thread::new(new_tid, root.id, anchor_id, root.id, ThreadStatus::Idle)
        .with_title("Profiled")
        .with_profile_id("sandbox");
    storage.insert_thread(&profiled).unwrap();

    assert_eq!(
        storage.get_thread(new_tid).unwrap().unwrap().profile_id(),
        Some("sandbox")
    );
    let listed = storage.list_threads().unwrap();
    assert_eq!(listed.len(), 2);
    assert_eq!(listed[1].profile_id.as_deref(), Some("sandbox"));

    let repo: Arc<dyn SessionRepository> = Arc::new(storage);
    repo.update_thread_profile_id(&legacy_tid, Some("strict"))
        .unwrap();
    assert_eq!(
        repo.get_thread(&legacy_tid.0)
            .unwrap()
            .unwrap()
            .profile_id(),
        Some("strict")
    );
    repo.update_thread_profile_id(&legacy_tid, None).unwrap();
    assert_eq!(
        repo.get_thread(&legacy_tid.0)
            .unwrap()
            .unwrap()
            .profile_id(),
        None
    );
    assert!(repo
        .update_thread_profile_id(&ThreadId::new_v7(), Some("strict"))
        .is_err());
}

#[test]
fn dto_serde_backwards_compatibility_for_profile_fields() {
    let legacy_summary: ThreadSummary =
        serde_json::from_str(r#"{"thread_id":"t1","parent_node_id":"n1","merged":false}"#).unwrap();
    assert_eq!(legacy_summary.profile_id, None);
    let legacy_summary_json = serde_json::to_string(&legacy_summary).unwrap();
    assert!(!legacy_summary_json.contains("profile_id"));

    let summary_with_profile = ThreadSummary {
        profile_id: Some("sandbox".into()),
        ..legacy_summary
    };
    let summary_rt: ThreadSummary =
        serde_json::from_str(&serde_json::to_string(&summary_with_profile).unwrap()).unwrap();
    assert_eq!(summary_rt.profile_id.as_deref(), Some("sandbox"));

    let legacy_meta: ThreadMeta = serde_json::from_str(
        r#"{"thread_id":"t1","parent_thread_id":null,"inherited_turn_count":0}"#,
    )
    .unwrap();
    assert_eq!(legacy_meta.profile_id, None);
    assert_eq!(legacy_meta.profile_badge, None);
    assert_eq!(legacy_meta.profile_badge_tone, None);
    assert!(!legacy_meta.profile_prompt_on_enter);

    let full_meta = ThreadMeta {
        profile_id: Some("sandbox".into()),
        profile_badge: Some("SANDBOX".into()),
        profile_badge_tone: Some("warning".into()),
        profile_prompt_on_enter: true,
        ..legacy_meta
    };
    let meta_rt: ThreadMeta =
        serde_json::from_str(&serde_json::to_string(&full_meta).unwrap()).unwrap();
    assert_eq!(meta_rt, full_meta);

    let legacy_prefs: UserPreferencesSnapshot =
        serde_json::from_str(r#"{"theme":null,"theme_overrides":{},"keybindings":{},"ui":{}}"#)
            .unwrap();
    assert_eq!(legacy_prefs.default_profile, None);
    assert!(legacy_prefs.profiles.is_empty());

    let summary_dto: DtoProfileSummary = ProfileSummary {
        name: "sandbox".into(),
        badge: Some("SANDBOX".into()),
        badge_tone: BadgeTone::Warning,
        prompt_on_enter: true,
        backend: "podman".into(),
        mcp_count: 1,
        is_default: false,
        description: Some("Podman".into()),
    };
    let prefs_with_profiles = UserPreferencesSnapshot {
        default_profile: Some("sandbox".into()),
        profiles: vec![summary_dto],
        ..UserPreferencesSnapshot::default()
    };
    let prefs_rt: UserPreferencesSnapshot =
        serde_json::from_str(&serde_json::to_string(&prefs_with_profiles).unwrap()).unwrap();
    assert_eq!(prefs_rt, prefs_with_profiles);
}

#[test]
fn profile_template_toml_round_trips_and_contains_full_reference() {
    let default_cfg = ProfileConfig::builtin_default();
    let templ = render_profile_template_toml(&default_cfg).expect("render template");
    assert!(templ.contains("[isolation.podman]"));
    assert!(templ.contains("[[mcp_servers]]"));
    assert!(templ.contains("prompt_on_enter"));
    assert!(templ.contains("deny_tools"));
    let parsed = parse_profile_toml(&templ).expect("parse template");
    assert_eq!(parsed, default_cfg);
}

#[test]
fn migrate_legacy_root_threads_to_profile_roots_groups_by_workspace_and_profile_idempotently() {
    let storage = SqliteStorage::in_memory().expect("in-memory db");
    let root_node = ConversationNode::new_root(AuthorRole::System, "root");
    storage.insert_node(&root_node).expect("insert node");

    let anchor = Anchor {
        level: 1,
        title: "Root".into(),
        slug: "root".into(),
        line_number: 1,
    };
    let anchor_id = AnchorId::new_v7();
    storage
        .insert_anchor(&anchor_id.0, &anchor)
        .expect("insert anchor");

    // Two legacy depth-0 threads in `/repo/a` (one Agent + one Terminal) on default profile
    let a_agent_id = ThreadId::new_v7();
    let mut a_agent = Thread::new(
        a_agent_id,
        root_node.id,
        anchor_id,
        root_node.id,
        ThreadStatus::Idle,
    )
    .with_title("Agent A")
    .with_cwd("/repo/a");
    a_agent.workspace_root = Some("/repo/a".into());
    storage.insert_thread(&a_agent).expect("insert a_agent");

    let a_term_id = ThreadId::new_v7();
    let mut a_term = Thread::new(
        a_term_id,
        root_node.id,
        anchor_id,
        root_node.id,
        ThreadStatus::Idle,
    )
    .with_title("Term A")
    .with_kind(ThreadKind::Terminal)
    .with_cwd("/repo/a");
    a_term.workspace_root = Some("/repo/a".into());
    storage.insert_thread(&a_term).expect("insert a_term");

    // Child branch of a_agent must retain its parent_thread_id == Some(a_agent_id)
    let a_fork_id = ThreadId::new_v7();
    let mut a_fork = Thread::new(
        a_fork_id,
        root_node.id,
        anchor_id,
        root_node.id,
        ThreadStatus::Idle,
    )
    .with_title("Fork A");
    a_fork.parent_thread_id = Some(a_agent_id);
    a_fork.workspace_root = Some("/repo/a".into());
    storage.insert_thread(&a_fork).expect("insert a_fork");

    // Another legacy depth-0 Agent in `/repo/a` with explicit `profile_id = "prod-ro"` gets its own root
    let a_prod_id = ThreadId::new_v7();
    let a_prod = Thread::new(
        a_prod_id,
        root_node.id,
        anchor_id,
        root_node.id,
        ThreadStatus::Idle,
    )
    .with_title("Prod RO Agent")
    .with_workspace_root("/repo/a")
    .with_profile_id("prod-ro");
    storage.insert_thread(&a_prod).expect("insert a_prod");

    let count = storage
        .migrate_legacy_root_threads_to_profile_roots("default")
        .expect("migrate");
    assert_eq!(count, 3);

    let threads = storage.list_threads().expect("list threads");
    assert_eq!(threads.len(), 6); // 2 synthesized Profile Roots + 4 original threads

    let depth0_groups: Vec<&Thread> = threads
        .iter()
        .filter(|t| t.parent_thread_id.is_none())
        .collect();
    assert_eq!(depth0_groups.len(), 2);
    assert!(depth0_groups.iter().all(|g| g.kind == ThreadKind::Group));

    let migrated_agent = storage.get_thread(a_agent_id).unwrap().unwrap();
    let migrated_term = storage.get_thread(a_term_id).unwrap().unwrap();
    let migrated_fork = storage.get_thread(a_fork_id).unwrap().unwrap();
    let migrated_prod = storage.get_thread(a_prod_id).unwrap().unwrap();

    assert_eq!(
        migrated_agent.parent_thread_id,
        migrated_term.parent_thread_id
    );
    assert!(migrated_agent.parent_thread_id.is_some());
    assert_eq!(migrated_agent.profile_id.as_deref(), Some("default"));
    assert_eq!(migrated_fork.parent_thread_id, Some(a_agent_id));
    assert_ne!(
        migrated_prod.parent_thread_id,
        migrated_agent.parent_thread_id
    );
    assert_eq!(migrated_prod.profile_id.as_deref(), Some("prod-ro"));

    // Idempotent second run
    let count_again = storage
        .migrate_legacy_root_threads_to_profile_roots("default")
        .expect("migrate again");
    assert_eq!(count_again, 0);
}

#[test]
fn profile_template_toml_uncommented_produces_valid_top_level_keys_and_env() {
    let default_cfg = ProfileConfig::builtin_default();
    let templ = render_profile_template_toml(&default_cfg).expect("render template");
    let uncommented: String = templ
        .lines()
        .map(|line| {
            let trimmed = line.trim_start();
            if trimmed.starts_with("# badge =")
                || trimmed.starts_with("# default_agent_provider =")
                || trimmed == r#"# env_from_host = ["API_KEY"]"#
                || trimmed == r#"# env_remove = ["PROD_RW_TOKEN"]"#
                || trimmed == "# [env]"
                || trimmed.starts_with("# DB_MODE =")
            {
                trimmed.strip_prefix("# ").unwrap_or(trimmed).to_string()
            } else {
                line.to_string()
            }
        })
        .collect::<Vec<_>>()
        .join("\n");

    let parsed = parse_profile_toml(&uncommented).expect("uncommented template must parse");
    assert_eq!(parsed.badge.as_deref(), Some("PROD-RO"));
    assert_eq!(parsed.default_agent_provider.as_deref(), Some("claude"));
    assert_eq!(parsed.env_from_host, vec!["API_KEY"]);
    assert_eq!(parsed.env_remove, vec!["PROD_RW_TOKEN"]);
    assert_eq!(
        parsed.env.get("DB_MODE").map(String::as_str),
        Some("readonly")
    );
}

#[test]
fn profile_validation_and_container_rendering_hardening() {
    let mut bad_mode = ProfileConfig::builtin_default();
    bad_mode.policy.mode = Some("yolo".into());
    assert!(bad_mode.validate().is_err());

    let mut bad_env = ProfileConfig::builtin_default();
    bad_env.env.insert("BAD=KEY".into(), "1".into());
    assert!(bad_env.validate().is_err());

    let mut bad_header = ProfileConfig::builtin_default();
    let mut headers = BTreeMap::new();
    headers.insert("X=Bad".into(), "val".into());
    bad_header.mcp_servers.push(McpServerConfig {
        name: "h".into(),
        transport: McpTransport::Http,
        url: Some("https://example.com".into()),
        headers,
        ..McpServerConfig::default()
    });
    assert!(bad_header.validate().is_err());

    let mut bad_mount = ProfileConfig::builtin_default();
    bad_mount.mcp_servers.push(McpServerConfig {
        name: "c".into(),
        transport: McpTransport::Container,
        image: Some("alpine:latest".into()),
        mounts: vec![MountSpec {
            source: "/tmp/a:b".into(),
            target: "/mnt".into(),
            read_only: true,
        }],
        ..McpServerConfig::default()
    });
    assert!(bad_mount.validate().is_err());

    let mut bad_image_flag = ProfileConfig::builtin_default();
    bad_image_flag.mcp_servers.push(McpServerConfig {
        name: "c".into(),
        transport: McpTransport::Container,
        image: Some("--privileged".into()),
        ..McpServerConfig::default()
    });
    assert!(bad_image_flag.validate().is_err());

    let mut bad_net = ProfileConfig::builtin_default();
    bad_net.mcp_servers.push(McpServerConfig {
        name: "c".into(),
        transport: McpTransport::Container,
        image: Some("alpine:latest".into()),
        network: Some("container:other".into()),
        ..McpServerConfig::default()
    });
    assert!(bad_net.validate().is_err());

    // Container transport with both `command` and `image` still runs under `podman`
    let ctr_with_cmd = vec![McpServerConfig {
        name: "sqlite_ctr".into(),
        transport: McpTransport::Container,
        command: Some("mcp-sqlite".into()),
        args: vec!["--db".into(), "/data/app.db".into()],
        image: Some("mcp/sqlite:latest".into()),
        network: Some("none".into()),
        ..McpServerConfig::default()
    }];
    let rendered = render_mcp_servers_json(&ctr_with_cmd, &BTreeMap::new());
    let parsed: Value = serde_json::from_str(&rendered).expect("valid json");
    assert_eq!(parsed["mcpServers"]["sqlite_ctr"]["command"], "podman");
    let args: Vec<&str> = parsed["mcpServers"]["sqlite_ctr"]["args"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap())
        .collect();
    assert!(args.contains(&"--cap-drop=ALL"));
    assert!(args.ends_with(&["mcp/sqlite:latest", "mcp-sqlite", "--db", "/data/app.db"]));
}

#[test]
fn prefs_validation_bom_stripping_and_corrupted_profile_skipping() {
    use grein_core::port::outbound::SettingsCodec;
    use grein_core::{JsonSettingsCodec, TomlSettingsCodec};

    let store = UserPrefsStore::in_memory().expect("in memory prefs");
    assert!(store.set_ui_pref("keymap_profile", "windows").is_err());
    store
        .set_ui_pref(" keymap_profile ", "MacOS")
        .expect("valid keymap via set_ui_pref");
    assert_eq!(store.keymap_profile().unwrap().as_deref(), Some("macos"));

    let bad_patch = TomlSettingsCodec
        .decode("\u{feff}[ ui ]\n default_profile = \"nonexistent\" \n")
        .expect("decode BOM toml");
    assert!(store.import_patch(&bad_patch, None, false).is_err());

    let bad_keymap_patch = JsonSettingsCodec
        .decode("\u{feff}{\"ui\": {\"keymap_profile\": \"bogus\"}}")
        .expect("decode BOM json");
    assert!(store.import_patch(&bad_keymap_patch, None, false).is_err());

    let good_patch = TomlSettingsCodec
        .decode("\u{feff}[ ui ]\n keymap_profile = \"linux\" \n")
        .expect("decode BOM toml");
    store
        .import_patch(&good_patch, None, false)
        .expect("import");
    assert_eq!(store.keymap_profile().unwrap().as_deref(), Some("linux"));

    // Insert corrupted non-default profile row directly and verify list_profiles skips it
    let dir = TempDirGuard::new("corrupt-profile");
    let db_path = dir.path.join("grein.db");
    {
        let s = UserPrefsStore::open(&db_path).expect("open");
        s.upsert_profile(&ProfileConfig {
            name: "valid_p".into(),
            ..ProfileConfig::default()
        })
        .unwrap();
    }
    let raw_conn = Connection::open(&db_path).unwrap();
    raw_conn
        .execute(
            "INSERT INTO profiles (name, config_json, updated_at) VALUES ('broken_p', '{not-json', '2026-01-01T00:00:00Z')",
            [],
        )
        .unwrap();
    drop(raw_conn);
    let reopened = UserPrefsStore::open(&db_path).unwrap();
    let listed = reopened.list_profiles().unwrap();
    assert_eq!(listed.len(), 2);
    assert!(listed.iter().any(|p| p.name == "valid_p"));
}

#[test]
fn sqlite_dangling_parent_reparent_and_profile_root_backfill() {
    use grein_core::error::CoreError;

    let conn = Connection::open_in_memory().unwrap();
    let storage = SqliteStorage::new(conn).unwrap();
    let root = ConversationNode::new_root(AuthorRole::User, "root");
    let child = ConversationNode::new(
        NodeId::new_v7(),
        Some(root.id),
        AuthorRole::Assistant,
        "child".into(),
    );
    storage.insert_node(&root).unwrap();
    storage.insert_node(&child).unwrap();

    // Simulate dangling parent by deleting parent with FK disabled
    {
        let raw_path = TempDirGuard::new("dangling");
        let db_file = raw_path.path.join("dag.db");
        {
            let s = SqliteStorage::open(&db_file).unwrap();
            s.insert_node(&root).unwrap();
            s.insert_node(&child).unwrap();
        }
        let raw = Connection::open(&db_file).unwrap();
        raw.execute_batch("PRAGMA foreign_keys = OFF;").unwrap();
        raw.execute(
            "DELETE FROM nodes WHERE id = ?1",
            params![root.id.to_string()],
        )
        .unwrap();
        drop(raw);
        let reopened = SqliteStorage::open(&db_file).unwrap();
        let err = reopened.get_trunk_path(child.id.0).unwrap_err();
        assert!(matches!(err, CoreError::DanglingParent(_)));
    }

    // replace_thread_root reparents child threads
    let anchor_id = AnchorId::new_v7();
    let old_tid = ThreadId::new_v7();
    let old_thread = Thread::new(old_tid, root.id, anchor_id, root.id, ThreadStatus::Idle);
    storage.insert_thread(&old_thread).unwrap();
    let child_tid = storage
        .create_thread_with_parent(root.id, anchor_id, Some("child"), Some(old_tid))
        .unwrap();
    let new_root = ConversationNode::new_root(AuthorRole::System, "new");
    let new_tid = ThreadId::new_v7();
    let rep_thread = Thread::new(
        new_tid,
        new_root.id,
        anchor_id,
        new_root.id,
        ThreadStatus::Idle,
    );
    storage
        .replace_thread_root(&old_tid, &new_root, &rep_thread)
        .unwrap();
    assert_eq!(
        storage
            .get_thread(child_tid)
            .unwrap()
            .unwrap()
            .parent_thread_id,
        Some(new_tid)
    );

    // profile_root_migrate: validates default_profile_id, trims trailing '/', lowercases, backfills NULL groups & descendants
    let s2 = SqliteStorage::in_memory().unwrap();
    assert!(s2
        .migrate_legacy_root_threads_to_profile_roots("bad name")
        .is_err());

    let rn = ConversationNode::new_root(AuthorRole::System, "r");
    s2.insert_node(&rn).unwrap();
    let grp_id = ThreadId::new_v7();
    let mut grp = Thread::new(grp_id, rn.id, AnchorId::new_v7(), rn.id, ThreadStatus::Idle)
        .with_kind(ThreadKind::Group)
        .with_cwd("/repo/slash/");
    grp.workspace_root = None;
    grp.profile_id = None;
    s2.insert_thread(&grp).unwrap();

    let leg_id = ThreadId::new_v7();
    let mut leg = Thread::new(leg_id, rn.id, AnchorId::new_v7(), rn.id, ThreadStatus::Idle)
        .with_cwd("/repo/slash");
    leg.workspace_root = Some("/repo/slash".into());
    leg.profile_id = Some("PROD".into());
    s2.insert_thread(&leg).unwrap();

    let desc_id = ThreadId::new_v7();
    let mut desc = Thread::new(
        desc_id,
        rn.id,
        AnchorId::new_v7(),
        rn.id,
        ThreadStatus::Idle,
    );
    desc.parent_thread_id = Some(leg_id);
    s2.insert_thread(&desc).unwrap();

    // Note: grp has effective profile "prod" only if default_profile_id is "prod"
    let migrated = s2
        .migrate_legacy_root_threads_to_profile_roots("PROD")
        .unwrap();
    assert_eq!(migrated, 1);
    let grp_after = s2.get_thread(grp_id).unwrap().unwrap();
    assert_eq!(grp_after.profile_id.as_deref(), Some("prod"));
    assert_eq!(grp_after.workspace_root.as_deref(), Some("/repo/slash"));
    let leg_after = s2.get_thread(leg_id).unwrap().unwrap();
    assert_eq!(leg_after.parent_thread_id, Some(grp_id));
    assert_eq!(leg_after.profile_id.as_deref(), Some("prod"));
    let desc_after = s2.get_thread(desc_id).unwrap().unwrap();
    assert_eq!(desc_after.profile_id.as_deref(), Some("prod"));
    assert_eq!(desc_after.workspace_root.as_deref(), Some("/repo/slash"));

    // migrate_legacy_workspace_db pre-filters orphan rows while importing valid rows
    let mig_dir = TempDirGuard::new("orphan-filter");
    let legacy_db = mig_dir.path.join("legacy.db");
    let valid_node_id = NodeId::new_v7();
    let orphan_node_id = NodeId::new_v7();
    let missing_parent_id = NodeId::new_v7();
    let valid_tid = ThreadId::new_v7();
    let orphan_tid = ThreadId::new_v7();
    let anchor = AnchorId::new_v7();
    {
        let raw = Connection::open(&legacy_db).unwrap();
        raw.execute_batch(
            "PRAGMA foreign_keys = OFF;
            CREATE TABLE nodes (id TEXT PRIMARY KEY NOT NULL, parent_id TEXT, role TEXT NOT NULL, content TEXT NOT NULL, created_at INTEGER NOT NULL);
            CREATE TABLE threads (id TEXT PRIMARY KEY NOT NULL, parent_node_id TEXT NOT NULL, anchor_id TEXT NOT NULL, active_leaf_id TEXT NOT NULL, status TEXT NOT NULL, created_at INTEGER NOT NULL, title TEXT NOT NULL DEFAULT '', cwd TEXT);",
        )
        .unwrap();
        raw.execute(
            "INSERT INTO nodes (id, parent_id, role, content, created_at) VALUES (?1, NULL, 'user', 'ok', 1), (?2, ?3, 'assistant', 'orphan', 2)",
            params![valid_node_id.to_string(), orphan_node_id.to_string(), missing_parent_id.to_string()],
        )
        .unwrap();
        raw.execute(
            "INSERT INTO threads (id, parent_node_id, anchor_id, active_leaf_id, status, created_at, title, cwd) VALUES (?1, ?2, ?3, ?2, 'idle', 1, 'Valid', '/repo'), (?4, ?5, ?3, ?5, 'idle', 2, 'Orphan', '/repo')",
            params![valid_tid.to_string(), valid_node_id.to_string(), anchor.to_string(), orphan_tid.to_string(), orphan_node_id.to_string()],
        )
        .unwrap();
    }
    let target = SqliteStorage::in_memory().unwrap();
    let imported = target
        .migrate_legacy_workspace_db(&legacy_db, Some("/repo"), "orphan-mix")
        .unwrap();
    assert_eq!(imported, 2);
    assert!(target.get_node(valid_node_id.0).unwrap().is_some());
    assert!(target.get_node(orphan_node_id.0).unwrap().is_none());
    assert!(target.get_thread(valid_tid).unwrap().is_some());
    assert!(target.get_thread(orphan_tid).unwrap().is_none());
}

#[test]
fn migrate_legacy_root_threads_terminates_on_cyclic_parent_thread_id() {
    use std::sync::mpsc;
    use std::time::Duration;

    let dir = TempDirGuard::new("cyclic-cte");
    let db_path = dir.path.join("cyclic.db");
    let root_node_id = NodeId::new_v7();
    let anchor_id = AnchorId::new_v7();
    let root_tid = ThreadId::new_v7();
    let child_a = ThreadId::new_v7();
    let child_b = ThreadId::new_v7();

    {
        let raw = Connection::open(&db_path).expect("open raw db");
        raw.execute_batch(
            "CREATE TABLE nodes (
                id TEXT PRIMARY KEY NOT NULL,
                parent_id TEXT,
                role TEXT NOT NULL,
                content TEXT NOT NULL,
                created_at INTEGER NOT NULL
            );
            CREATE TABLE threads (
                id TEXT NOT NULL,
                parent_node_id TEXT NOT NULL,
                anchor_id TEXT NOT NULL,
                active_leaf_id TEXT NOT NULL,
                status TEXT NOT NULL,
                created_at INTEGER NOT NULL,
                parent_thread_id TEXT,
                workspace_root TEXT
            );",
        )
        .expect("create legacy schema");
        raw.execute(
            "INSERT INTO nodes (id, parent_id, role, content, created_at) VALUES (?1, NULL, 'system', 'root', 1)",
            params![root_node_id.to_string()],
        )
        .expect("insert root node");
        raw.execute(
            "INSERT INTO threads (id, parent_node_id, anchor_id, active_leaf_id, status, created_at, parent_thread_id, workspace_root)
             VALUES
                (?1, ?2, ?3, ?2, 'idle', 1, NULL, '/repo/cyclic'),
                (?4, ?2, ?3, ?2, 'idle', 2, ?1, NULL),
                (?5, ?2, ?3, ?2, 'idle', 3, ?4, NULL),
                (?4, ?2, ?3, ?2, 'idle', 4, ?5, NULL)",
            params![
                root_tid.to_string(),
                root_node_id.to_string(),
                anchor_id.to_string(),
                child_a.to_string(),
                child_b.to_string(),
            ],
        )
        .expect("insert cyclic threads");
    }

    let (tx, rx) = mpsc::channel();
    let db_path_clone = db_path.clone();
    std::thread::spawn(move || {
        let storage = SqliteStorage::open(&db_path_clone).expect("open storage");
        let res = storage.migrate_legacy_root_threads_to_profile_roots("default");
        let _ = tx.send(res.map(|migrated| (migrated, storage.get_thread(child_b).unwrap())));
    });
    let (migrated, child_b_loaded) = rx
        .recv_timeout(Duration::from_secs(2))
        .expect("cyclic parent_thread_id migration must terminate without infinite loop")
        .expect("migration result");
    assert_eq!(migrated, 1);
    let child_b_loaded = child_b_loaded.expect("child_b exists");
    assert_eq!(
        child_b_loaded.workspace_root.as_deref(),
        Some("/repo/cyclic")
    );
    assert_eq!(child_b_loaded.profile_id.as_deref(), Some("default"));
}

#[test]
fn render_profile_template_toml_preserves_multiline_description_with_bracket_lines() {
    let mut cfg = ProfileConfig::builtin_default();
    cfg.name = "multiline-test".into();
    cfg.description = Some("Header line\n[policy]\nenv_remove = []\nFooter line".into());
    cfg.env.insert("FOO".into(), "bar".into());

    let rendered = render_profile_template_toml(&cfg).expect("render template");
    let parsed =
        parse_profile_toml(&rendered).expect("rendered template must round-trip as valid TOML");
    assert_eq!(parsed.name, "multiline-test");
    assert_eq!(parsed.description, cfg.description);
    assert_eq!(parsed.env.get("FOO").map(String::as_str), Some("bar"));
}

#[test]
fn try_render_mcp_servers_json_returns_result_and_errors_on_invalid_container() {
    let valid = vec![McpServerConfig {
        name: "ok".into(),
        transport: McpTransport::Stdio,
        command: Some("mcp-ok".into()),
        ..McpServerConfig::default()
    }];
    let rendered = try_render_mcp_servers_json(&valid, &BTreeMap::new()).expect("valid mcp json");
    let parsed: Value = serde_json::from_str(&rendered).expect("valid json");
    assert_eq!(parsed["mcpServers"]["ok"]["command"], "mcp-ok");

    let invalid = vec![McpServerConfig {
        name: "broken-ctr".into(),
        transport: McpTransport::Container,
        image: Some("--privileged".into()),
        ..McpServerConfig::default()
    }];
    assert!(try_render_mcp_servers_json(&invalid, &BTreeMap::new()).is_err());
}
