use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

use grein_core::model::{
    Anchor, AnchorId, AuthorRole, ConversationNode, Thread, ThreadId, ThreadKind, ThreadStatus,
};
use grein_core::paths::resolve_config_base_from_env;
use grein_core::port::dto::{
    ProfileSummary as DtoProfileSummary, ThreadMeta, ThreadSummary, UserPreferencesSnapshot,
};
use grein_core::port::outbound::{PreferenceRepository, SessionRepository};
use grein_core::profiles::{
    parse_profile_json, parse_profile_toml, render_mcp_servers_json, render_profile_json,
    render_profile_template_toml, render_profile_toml, validate_profile_name, BadgeTone,
    IsolationBackend, IsolationConfig, McpServerConfig, McpTransport, MountSpec,
    PodmanProfileConfig, ProfileConfig, ProfilePolicyConfig, ProfileSummary, WorkspaceMountMode,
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
            mode: Some("plan".into()),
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
                args: vec!["-y".into(), "@modelcontextprotocol/server-filesystem".into()],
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
    assert_eq!(
        validate_profile_name(&"a".repeat(48)).unwrap().len(),
        48
    );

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

    let repo: Arc<dyn PreferenceRepository> = Arc::new(
        UserPrefsStore::open_read_only_snapshot(&db_path).expect("readonly snapshot"),
    );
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
        resolve_config_base_from_env(
            Some("/custom/grein-cfg"),
            Some("/xdg/cfg"),
            Some("/home/u"),
        ),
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
        repo.get_thread(&legacy_tid.0).unwrap().unwrap().profile_id(),
        Some("strict")
    );
    repo.update_thread_profile_id(&legacy_tid, None).unwrap();
    assert_eq!(
        repo.get_thread(&legacy_tid.0).unwrap().unwrap().profile_id(),
        None
    );
    assert!(repo
        .update_thread_profile_id(&ThreadId::new_v7(), Some("strict"))
        .is_err());
}

#[test]
fn dto_serde_backwards_compatibility_for_profile_fields() {
    let legacy_summary: ThreadSummary =
        serde_json::from_str(r#"{"thread_id":"t1","parent_node_id":"n1","merged":false}"#)
            .unwrap();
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

    let legacy_prefs: UserPreferencesSnapshot = serde_json::from_str(
        r#"{"theme":null,"theme_overrides":{},"keybindings":{},"ui":{}}"#,
    )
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

    assert_eq!(migrated_agent.parent_thread_id, migrated_term.parent_thread_id);
    assert!(migrated_agent.parent_thread_id.is_some());
    assert_eq!(migrated_agent.profile_id.as_deref(), Some("default"));
    assert_eq!(migrated_fork.parent_thread_id, Some(a_agent_id));
    assert_ne!(migrated_prod.parent_thread_id, migrated_agent.parent_thread_id);
    assert_eq!(migrated_prod.profile_id.as_deref(), Some("prod-ro"));

    // Idempotent second run
    let count_again = storage
        .migrate_legacy_root_threads_to_profile_roots("default")
        .expect("migrate again");
    assert_eq!(count_again, 0);
}
