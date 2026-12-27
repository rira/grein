use std::collections::BTreeMap;
use std::sync::Arc;

use grein_core::blackboard::{BlackboardEntry, BlackboardEntryKind};
use grein_core::dag::DagStorage;
use grein_core::model::{
    Anchor, AnchorId, AuthorRole, ConversationNode, NodeId, Thread, ThreadId, ThreadKind,
    ThreadStatus,
};
use grein_core::port::dto::{
    AgentConfigChoice, AgentConfigOption, AgentMetaEntry, AgentOptionsSnapshot, AgentProviderInfo,
    AgentSlashCommand, ContextUsage, EngineControlEvent, EngineStreamEvent, HydratedSession,
    HydratedThread, HydratedTurn, ImageAttachment, PermissionDecisionPayload,
    PermissionDecisionScope, PermissionOption, PlanEntry, PlanEntryStatus, PtyCell, PtyColor,
    PtyMouseEncoding, PtyMouseMode, PtyScreenSnapshot, ServerInfo, SessionSnapshot,
    ShellCommandResult, SubagentSnapshot, SubagentStatus, ThreadMeta, ThreadSummary,
    TranscriptEntry, TuiEngineEvent, TurnDispatchResult, UserPreferencesSnapshot, WorktreeEntry,
};
use grein_core::port::outbound::{
    AnchorRepository, BlackboardRepository, KvPreferenceStore, LegacyMigrationPort, NodeRepository,
    PreferenceRepository, ProfileRepository, SessionRepository, SettingsCodec,
    SettingsTransferPort, ThreadRepository,
};
use grein_core::port::{
    PermissionDecisionScope as ReexportedPermissionDecisionScope,
    PermissionOption as ReexportedPermissionOption,
};
use grein_core::prefs::codec_for;
use grein_core::storage::SqliteStorage;
use grein_core::sync::ContextCompiler;
use grein_core::{
    ChromeVisibilityPrefs, CoreError, JsonSettingsCodec, SectionPatch, SettingsFormat,
    SettingsPatch, SettingsSnapshot, TomlSettingsCodec, UserPrefsStore,
};
use serde_json::{json, Value};

fn assert_send_sync<T: Send + Sync>() {}

#[test]
fn outbound_ports_and_concrete_adapters_are_send_sync() {
    assert_send_sync::<SqliteStorage>();
    assert_send_sync::<UserPrefsStore>();
    assert_send_sync::<TomlSettingsCodec>();
    assert_send_sync::<JsonSettingsCodec>();
    assert_send_sync::<Arc<dyn DagStorage>>();
    assert_send_sync::<Arc<dyn NodeRepository>>();
    assert_send_sync::<Arc<dyn AnchorRepository>>();
    assert_send_sync::<Arc<dyn ThreadRepository>>();
    assert_send_sync::<Arc<dyn BlackboardRepository>>();
    assert_send_sync::<Arc<dyn LegacyMigrationPort>>();
    assert_send_sync::<Arc<dyn SessionRepository>>();
    assert_send_sync::<Arc<dyn KvPreferenceStore>>();
    assert_send_sync::<Arc<dyn ProfileRepository>>();
    assert_send_sync::<Arc<dyn SettingsTransferPort>>();
    assert_send_sync::<Arc<dyn PreferenceRepository>>();
    assert_send_sync::<Arc<dyn SettingsCodec>>();
}

#[test]
fn session_repository_trait_object_covers_full_lifecycle() -> grein_core::Result<()> {
    let storage = SqliteStorage::in_memory()?;
    assert!(storage.is_initialized());
    assert!(storage.table_exists("nodes")?);
    assert!(storage.list_tables()?.iter().any(|t| t == "threads"));

    let repo: Arc<dyn SessionRepository> = Arc::new(storage);

    let root = ConversationNode::new_root(AuthorRole::System, "init");
    let user_1 = ConversationNode::new(
        NodeId::new_v7(),
        Some(root.id),
        AuthorRole::User,
        "  first prompt  ".to_string(),
    );
    let asst_1 = ConversationNode::new(
        NodeId::new_v7(),
        Some(user_1.id),
        AuthorRole::Assistant,
        "reply".to_string(),
    );
    repo.insert_node(&root)?;
    repo.insert_node(&user_1)?;
    repo.insert_node(&asst_1)?;

    assert_eq!(repo.get_node(&user_1.id.0)?, Some(user_1.clone()));
    assert_eq!(repo.get_children(&root.id.0)?, vec![user_1.clone()]);
    assert_eq!(repo.list_root_nodes()?, vec![root.clone()]);
    assert_eq!(repo.list_nodes()?.len(), 3);
    assert_eq!(repo.list_recent_user_prompts(5)?, vec!["first prompt"]);
    assert_eq!(
        repo.get_trunk_path(&asst_1.id.0)?,
        vec![root.clone(), user_1.clone(), asst_1.clone()]
    );

    let anchor_id = AnchorId::new_v7();
    let anchor = Anchor {
        level: 2,
        title: "Ports".to_string(),
        slug: "ports".to_string(),
        line_number: 10,
    };
    repo.insert_anchor(&anchor_id.0, &anchor)?;
    assert_eq!(repo.get_anchor(&anchor_id.0)?, Some(anchor.clone()));
    assert_eq!(repo.list_anchors()?, vec![(anchor_id, anchor.clone())]);
    repo.link_node_anchor(&asst_1.id.0, &anchor_id.0)?;
    assert_eq!(repo.list_anchors_for_node(&asst_1.id.0)?, vec![anchor]);

    let main_tid = repo.create_thread_with_title(root.id, anchor_id, "Main")?;
    let branch_tid =
        repo.create_thread_with_parent(asst_1.id, anchor_id, Some("Branch"), Some(main_tid))?;
    let term_tid = repo.create_thread_with_kind(
        asst_1.id,
        anchor_id,
        Some("Shell"),
        Some(branch_tid),
        ThreadKind::Terminal,
        Some("/tmp/wt"),
    )?;
    let dag_tid = ThreadId(repo.create_thread(&root.id.0, &anchor_id.0)?);
    let direct_tid = ThreadId::new_v7();
    let direct = Thread::new(
        direct_tid,
        root.id,
        anchor_id,
        asst_1.id,
        ThreadStatus::AwaitingInput,
    )
    .with_title("Direct");
    repo.insert_thread(&direct)?;

    assert_eq!(repo.list_threads()?.len(), 5);
    assert_eq!(repo.get_thread_leaf(&direct_tid)?, asst_1.id);
    assert_eq!(
        repo.get_thread_state(&direct_tid)?,
        ThreadStatus::AwaitingInput
    );

    repo.update_thread_leaf(&main_tid.0, &asst_1.id.0)?;
    repo.update_thread_status(&main_tid.0, ThreadStatus::Streaming)?;
    repo.update_thread_title(&main_tid, "Main Updated")?;
    repo.update_thread_custom_name(&main_tid, Some("Primary"))?;
    repo.update_thread_agent_provider(&main_tid, Some("claude"))?;
    repo.update_thread_agent_provider(&direct_tid, Some("codex"))?;
    repo.update_thread_agent_provider(&direct_tid, None)?;
    repo.update_thread_cwd(&term_tid, Some("/tmp/wt2"))?;
    repo.update_thread_acp_session_id(&branch_tid, Some("acp-1"))?;
    repo.mark_thread_merged(&branch_tid, true)?;

    let main_loaded = repo.get_thread(&main_tid.0)?.expect("main thread");
    assert_eq!(main_loaded.title, "Main Updated");
    assert_eq!(main_loaded.custom_name.as_deref(), Some("Primary"));
    assert_eq!(main_loaded.agent_provider.as_deref(), Some("claude"));
    assert_eq!(main_loaded.status, ThreadStatus::Streaming);
    assert_eq!(main_loaded.active_leaf_id, asst_1.id);

    let direct_loaded = repo.get_thread(&direct_tid.0)?.expect("direct thread");
    assert_eq!(direct_loaded.agent_provider, None);

    let branch_loaded = repo.get_thread(&branch_tid.0)?.expect("branch thread");
    assert_eq!(branch_loaded.acp_session_id.as_deref(), Some("acp-1"));
    assert!(branch_loaded.merged);

    let payload = ContextCompiler::new("Sys").compile_thread_context(repo.as_ref(), branch_tid)?;
    assert_eq!(payload.anchor_header.as_deref(), Some("## Ports"));
    assert_eq!(payload.trunk_path.len(), 3);

    assert_eq!(
        repo.reparent_child_threads(&branch_tid, Some(&main_tid))?,
        1
    );
    let term_loaded = repo.get_thread(&term_tid.0)?.expect("term thread");
    assert_eq!(term_loaded.parent_thread_id, Some(main_tid));
    assert_eq!(term_loaded.cwd.as_deref(), Some("/tmp/wt2"));

    assert!(repo.delete_thread(&dag_tid)?);
    assert!(!repo.delete_thread(&dag_tid)?);

    let entry = BlackboardEntry::new("arch", "hexagonal", BlackboardEntryKind::Decision);
    repo.insert_blackboard_entry(&entry)?;
    assert_eq!(
        repo.get_blackboard_entry("arch")?.map(|e| e.value),
        Some("hexagonal".to_string())
    );
    assert_eq!(repo.list_blackboard_entries()?.len(), 1);
    assert!(repo.delete_blackboard_entry("arch")?);
    assert!(repo.list_blackboard_entries()?.is_empty());

    Ok(())
}

#[test]
fn preference_repository_and_settings_codec_round_trip() -> grein_core::Result<()> {
    let repo: Arc<dyn PreferenceRepository> = Arc::new(UserPrefsStore::in_memory()?);

    repo.set("custom", "k1", "v1")?;
    assert_eq!(repo.get("custom", "k1")?.as_deref(), Some("v1"));
    assert_eq!(
        repo.list_namespace("custom")?,
        BTreeMap::from([("k1".to_string(), "v1".to_string())])
    );
    assert!(repo.delete("custom", "k1")?);

    repo.set_keybinding("quit", "q")?;
    assert_eq!(
        repo.keybindings()?,
        BTreeMap::from([("quit".to_string(), "q".to_string())])
    );
    assert!(repo.remove_keybinding("quit")?);
    repo.set_keybinding("branch", "b")?;
    assert_eq!(repo.clear_keybindings()?, 1);

    repo.set_theme("nord")?;
    repo.set_theme_pref("accent", "#88c0d0")?;
    assert_eq!(repo.theme()?.as_deref(), Some("nord"));
    assert_eq!(repo.theme_prefs()?.len(), 2);
    assert_eq!(repo.clear_theme_prefs()?, 2);

    repo.set_ui_pref("density", "compact")?;
    assert_eq!(repo.ui_prefs()?.len(), 1);
    assert_eq!(repo.clear_ui_prefs()?, 1);

    let patch = SettingsPatch {
        version: 1,
        preferences: BTreeMap::from([(
            "theme".to_string(),
            SectionPatch::Entries(BTreeMap::from([(
                "name".to_string(),
                Some("dracula".into()),
            )])),
        )]),
    };
    let report = repo.import_patch(&patch, None, false)?;
    assert_eq!(report.updated, 1);

    let toml_out = repo.export_string(SettingsFormat::Toml, None)?;
    let json_out = repo.export_string(SettingsFormat::Json, None)?;
    let snap = repo.export_snapshot(None)?;

    let toml_codec: Arc<dyn SettingsCodec> = Arc::new(TomlSettingsCodec);
    let json_codec: Arc<dyn SettingsCodec> = Arc::new(JsonSettingsCodec);
    assert_eq!(toml_codec.format(), SettingsFormat::Toml);
    assert_eq!(toml_codec.format_name(), "toml");
    assert_eq!(json_codec.format(), SettingsFormat::Json);
    assert_eq!(json_codec.format_name(), "json");
    assert_eq!(codec_for(SettingsFormat::Toml).format_name(), "toml");
    assert_eq!(codec_for(SettingsFormat::Json).format_name(), "json");

    assert_eq!(toml_codec.encode(&snap)?, toml_out);
    assert_eq!(json_codec.encode(&snap)?, json_out);
    assert_eq!(toml_codec.decode(&toml_out)?, patch);
    assert_eq!(json_codec.decode(&json_out)?, patch);
    assert_eq!(toml_codec.decode_theme("name = \"dracula\"\n")?, patch);
    assert_eq!(json_codec.decode_theme(r#"{"name":"dracula"}"#)?, patch);

    let section_entries = BTreeMap::from([("name".to_string(), "nord".to_string())]);
    assert_eq!(
        toml_codec.encode_section(" theme ", &section_entries)?,
        "[theme]\nname = \"nord\"\n"
    );
    let encoded_json_sec: SettingsSnapshot =
        serde_json::from_str(&json_codec.encode_section("theme", &section_entries)?)?;
    assert_eq!(
        encoded_json_sec.preferences.get("theme"),
        Some(&section_entries)
    );
    assert!(matches!(
        toml_codec.encode_section("   ", &section_entries),
        Err(CoreError::Validation(_))
    ));

    let imported_str = repo.import_str(&json_out, Some(SettingsFormat::Json), None, true)?;
    assert_eq!(imported_str.updated, 1);
    let imported_theme = repo.import_theme_str("name = \"nord\"\n", None, true)?;
    assert_eq!(imported_theme.updated, 1);
    assert_eq!(repo.theme()?.as_deref(), Some("nord"));

    Ok(())
}

#[test]
fn port_dto_wire_format_matches_existing_contracts() -> Result<(), Box<dyn std::error::Error>> {
    // 1. EngineControlEvent preserves internally-tagged snake_case wire format
    let ctrl_events = [
        (
            EngineControlEvent::TurnRecorded {
                node_id: "n-1".into(),
            },
            json!({"type": "turn_recorded", "node_id": "n-1"}),
        ),
        (
            EngineControlEvent::ThreadForked {
                thread_id: "t-1".into(),
            },
            json!({"type": "thread_forked", "thread_id": "t-1"}),
        ),
        (
            EngineControlEvent::ThreadMerged {
                thread_id: "t-2".into(),
            },
            json!({"type": "thread_merged", "thread_id": "t-2"}),
        ),
        (
            EngineControlEvent::PermissionResolved {
                request_id: "r-1".into(),
                allow: true,
            },
            json!({"type": "permission_resolved", "request_id": "r-1", "allow": true}),
        ),
    ];
    for (ev, expected_val) in ctrl_events {
        let actual: Value = serde_json::to_value(&ev)?;
        assert_eq!(actual, expected_val);
        let decoded: EngineControlEvent = serde_json::from_value(expected_val)?;
        assert_eq!(decoded, ev);
    }

    // 2. PtyScreenSnapshot legacy defaults + new mouse/wrap fields + plain_text()
    let legacy_pty = r#"{
        "rows": 24,
        "cols": 80,
        "cells": [],
        "cursor_row": 0,
        "cursor_col": 0,
        "hide_cursor": false,
        "application_cursor": false,
        "bracketed_paste": false,
        "alternate_screen": false,
        "exited": false,
        "exit_code": null
    }"#;
    let legacy_snap: PtyScreenSnapshot = serde_json::from_str(legacy_pty)?;
    assert_eq!(legacy_snap.scrollback_offset, 0);
    assert_eq!(legacy_snap.cwd, None);
    assert!(legacy_snap.row_wrapped.is_empty());
    assert_eq!(legacy_snap.mouse_protocol_mode, PtyMouseMode::None);
    assert_eq!(
        legacy_snap.mouse_protocol_encoding,
        PtyMouseEncoding::Default
    );

    let full_snap = PtyScreenSnapshot {
        rows: 3,
        cols: 4,
        cells: vec![
            vec![
                PtyCell {
                    contents: "🦀".into(),
                    fg: PtyColor::Rgb(10, 20, 30),
                    bg: PtyColor::Indexed(5),
                    bold: true,
                    italic: false,
                    underline: true,
                    inverse: false,
                    is_wide_continuation: false,
                },
                PtyCell {
                    contents: String::new(),
                    is_wide_continuation: true,
                    ..PtyCell::default()
                },
                PtyCell {
                    contents: "!".into(),
                    ..PtyCell::default()
                },
                PtyCell::default(),
            ],
            vec![PtyCell::default(); 4],
        ],
        cursor_row: 0,
        cursor_col: 3,
        hide_cursor: false,
        application_cursor: true,
        bracketed_paste: true,
        alternate_screen: false,
        exited: true,
        exit_code: Some(0),
        scrollback_offset: 12,
        cwd: Some("/tmp".into()),
        row_wrapped: vec![true, false, false],
        mouse_protocol_mode: PtyMouseMode::ButtonMotion,
        mouse_protocol_encoding: PtyMouseEncoding::Sgr,
    };
    assert_eq!(full_snap.plain_text(), "🦀!");
    let snap_json = serde_json::to_string(&full_snap)?;
    let snap_roundtrip: PtyScreenSnapshot = serde_json::from_str(&snap_json)?;
    assert_eq!(snap_roundtrip, full_snap);

    // 3. EngineStreamEvent / TuiEngineEvent preserves externally-tagged wire format across all 26 variants
    let config_opt = AgentConfigOption {
        id: "model".into(),
        name: "Model".into(),
        category: Some("model".into()),
        current_value: "m1".into(),
        options: vec![AgentConfigChoice {
            value: "m1".into(),
            name: "Model 1".into(),
            description: Some("fast".into()),
        }],
    };
    let slash_cmd = AgentSlashCommand {
        name: "/plan".into(),
        description: "plan mode".into(),
        arg_hint: Some("[topic]".into()),
    };
    let subagent = SubagentSnapshot {
        id: "sa-1".into(),
        role: "Explorer".into(),
        agent_type: "research".into(),
        model: Some("flash".into()),
        activity: Some("reading".into()),
        status: SubagentStatus::Running,
        started_at_ms: 42,
        completed_at_ms: None,
    };
    let thread_meta = ThreadMeta {
        thread_id: "t-1".into(),
        parent_thread_id: None,
        inherited_turn_count: 2,
        merged: false,
        kind: ThreadKind::Terminal,
        cwd: Some("/work".into()),
        git_branch: Some("main".into()),
        git_remote: Some("org/repo".into()),
        git_dirty: 1,
        custom_name: Some("Shell".into()),
        agent_provider: Some("claude".into()),
        workspace_root: Some("/work".into()),
        ..ThreadMeta::default()
    };
    let hydrated_thread = HydratedThread {
        id: "t-1".into(),
        title: "Main".into(),
        custom_name: None,
        agent_provider: Some("claude".into()),
        turns: vec![HydratedTurn {
            id: "n-1".into(),
            role: "user".into(),
            content: "hi".into(),
        }],
        ..HydratedThread::default()
    };

    let stream_events: Vec<TuiEngineEvent> = vec![
        EngineStreamEvent::StreamChunk {
            thread_id: "t-1".into(),
            content: "abc".into(),
        },
        EngineStreamEvent::TurnCompleted {
            thread_id: "t-1".into(),
            billed_tokens: None,
        },
        EngineStreamEvent::ToolInvoked {
            thread_id: "t-1".into(),
            tool_name: "read".into(),
            tool_call_id: Some("tc-1".into()),
            summary: Some("file.rs".into()),
            started_at_ms: Some(1000),
        },
        EngineStreamEvent::ToolProgress {
            thread_id: "t-1".into(),
            tool_call_id: Some("tc-1".into()),
            tool_name: "read".into(),
            status: Some("in_progress".into()),
            summary: Some("Reading file.rs".into()),
            output: Some("partial".into()),
            updated_at_ms: Some(1500),
        },
        EngineStreamEvent::ToolResult {
            thread_id: "t-1".into(),
            tool_name: "read".into(),
            output: "ok".into(),
            tool_call_id: Some("tc-1".into()),
            is_error: false,
            completed_at_ms: Some(2000),
        },
        EngineStreamEvent::PlanUpdated {
            thread_id: "t-1".into(),
            entries: vec![PlanEntry {
                content: "Step 1".into(),
                status: PlanEntryStatus::InProgress,
                priority: Some("high".into()),
            }],
        },
        EngineStreamEvent::PermissionRequested {
            request_id: "req-1".into(),
            description: "allow?".into(),
            thread_id: Some("t-1".into()),
            tool_name: Some("bash".into()),
            options: vec![
                PermissionOption {
                    option_id: "allow-once".into(),
                    name: "Allow once".into(),
                    kind: "allow_once".into(),
                },
                PermissionOption {
                    option_id: "allow-always".into(),
                    name: "Allow always".into(),
                    kind: "allow_always".into(),
                },
            ],
        },
        EngineStreamEvent::ThreadStatusChanged {
            thread_id: "t-1".into(),
            status: "streaming".into(),
        },
        EngineStreamEvent::ThoughtChunk {
            thread_id: "t-1".into(),
            content: "hmm".into(),
        },
        EngineStreamEvent::ThreadCreated {
            thread: hydrated_thread.clone(),
        },
        EngineStreamEvent::ThreadTitleUpdated {
            thread_id: "t-1".into(),
            title: "Updated".into(),
        },
        EngineStreamEvent::ThreadCustomNameUpdated {
            thread_id: "t-1".into(),
            custom_name: Some("Custom".into()),
        },
        EngineStreamEvent::ThreadMerged {
            thread_id: "t-2".into(),
            target_thread_id: "t-1".into(),
            summary: "done".into(),
            source_title: Some("feat".into()),
            git_branch: Some("feat/branch".into()),
            diff_stats: Some((12, 3)),
        },
        EngineStreamEvent::ThreadMetadataUpdated {
            meta: vec![thread_meta.clone()],
        },
        EngineStreamEvent::ThreadDeleted {
            thread_id: "t-2".into(),
            next_active_thread_id: "t-1".into(),
        },
        EngineStreamEvent::AgentMetaUpdated {
            thread_id: "t-1".into(),
            model: Some("m1".into()),
            mode: Some("code".into()),
            effort: Some("high".into()),
        },
        EngineStreamEvent::AgentConfigUpdated {
            thread_id: "t-1".into(),
            config_options: vec![config_opt.clone()],
        },
        EngineStreamEvent::AgentCommandsUpdated {
            thread_id: "t-1".into(),
            commands: vec![slash_cmd.clone()],
        },
        EngineStreamEvent::ContextUsageUpdated {
            thread_id: "t-1".into(),
            usage: ContextUsage::new(4096, 16384),
        },
        EngineStreamEvent::SubagentUpdated {
            thread_id: "t-1".into(),
            subagent,
        },
        EngineStreamEvent::SubagentRemoved {
            thread_id: "t-1".into(),
            subagent_id: "sa-1".into(),
        },
        EngineStreamEvent::SubagentTranscriptUpdated {
            thread_id: "t-1".into(),
            subagent_id: "sa-1".into(),
            seq: 3,
            entries: vec![grein_core::SubagentTranscriptEntry {
                kind: grein_core::SubagentTranscriptEntryKind::ToolCall,
                title: "read_file".into(),
                detail: Some("src/lib.rs".into()),
                timestamp_ms: Some(1_700_000_000_123),
            }],
            replace: true,
            has_rich_log: true,
        },
        EngineStreamEvent::ToolActivityUpdated {
            thread_id: "t-1".into(),
            tool_name: None,
        },
        EngineStreamEvent::ShellOutput {
            thread_id: "t-1".into(),
            command: "pwd".into(),
            stdout: "/tmp\n".into(),
            stderr: String::new(),
            exit_code: 0,
        },
        EngineStreamEvent::PtyScreenUpdated {
            thread_id: "t-1".into(),
            snapshot: full_snap,
        },
        EngineStreamEvent::PtyExited {
            thread_id: "t-1".into(),
            exit_code: Some(0),
        },
        EngineStreamEvent::DaemonDisconnected {
            reason: "connection reset".into(),
        },
        EngineStreamEvent::DaemonReconnected,
        EngineStreamEvent::Error {
            message: "boom".into(),
        },
    ];
    assert_eq!(stream_events.len(), 29);

    let legacy_tx_update: EngineStreamEvent = serde_json::from_str(
        r#"{"SubagentTranscriptUpdated":{"thread_id":"t-1","subagent_id":"sa-1","seq":1,"entries":[]}}"#,
    )?;
    assert_eq!(
        legacy_tx_update,
        EngineStreamEvent::SubagentTranscriptUpdated {
            thread_id: "t-1".into(),
            subagent_id: "sa-1".into(),
            seq: 1,
            entries: Vec::new(),
            replace: false,
            has_rich_log: false,
        }
    );

    let turn_completed_val = serde_json::to_value(&stream_events[1])?;
    assert_eq!(
        turn_completed_val,
        json!({"TurnCompleted": {"thread_id": "t-1"}})
    );
    let billed_completed = EngineStreamEvent::TurnCompleted {
        thread_id: "t-1".into(),
        billed_tokens: Some(2_400_000),
    };
    let billed_rt: EngineStreamEvent =
        serde_json::from_str(&serde_json::to_string(&billed_completed)?)?;
    assert_eq!(billed_rt, billed_completed);

    for ev in &stream_events {
        let encoded = serde_json::to_string(ev)?;
        let decoded: EngineStreamEvent = serde_json::from_str(&encoded)?;
        assert_eq!(&decoded, ev);
    }

    // Legacy missing-default fields on ToolInvoked, ToolResult, AgentMetaEntry, and PlanEntryStatus
    let legacy_tool_invoked: EngineStreamEvent =
        serde_json::from_str(r#"{"ToolInvoked":{"thread_id":"t","tool_name":"sh"}}"#)?;
    assert_eq!(
        legacy_tool_invoked,
        EngineStreamEvent::ToolInvoked {
            thread_id: "t".into(),
            tool_name: "sh".into(),
            tool_call_id: None,
            summary: None,
            started_at_ms: None,
        }
    );
    let legacy_tool_result: EngineStreamEvent = serde_json::from_str(
        r#"{"ToolResult":{"thread_id":"t","tool_name":"sh","output":"done"}}"#,
    )?;
    assert_eq!(
        legacy_tool_result,
        EngineStreamEvent::ToolResult {
            thread_id: "t".into(),
            tool_name: "sh".into(),
            output: "done".into(),
            tool_call_id: None,
            is_error: false,
            completed_at_ms: None,
        }
    );
    let legacy_agent_meta: AgentMetaEntry =
        serde_json::from_str(r#"{"thread_id":"t","model":null,"mode":null}"#)?;
    assert!(legacy_agent_meta.plan_entries.is_empty());
    assert_eq!(legacy_agent_meta.context_usage, None);
    assert_eq!(legacy_agent_meta.effort, None);
    let legacy_meta_json = serde_json::to_string(&legacy_agent_meta)?;
    assert!(!legacy_meta_json.contains("context_usage"));
    assert!(!legacy_meta_json.contains("effort"));

    let legacy_plan_entry: PlanEntry = serde_json::from_str(r#"{"content":"Write tests"}"#)?;
    assert_eq!(legacy_plan_entry.status, PlanEntryStatus::Pending);
    assert_eq!(legacy_plan_entry.priority, None);

    assert_eq!(
        PlanEntryStatus::parse_lossy("pending"),
        PlanEntryStatus::Pending
    );
    assert_eq!(
        PlanEntryStatus::parse_lossy(" IN_PROGRESS "),
        PlanEntryStatus::InProgress
    );
    assert_eq!(
        PlanEntryStatus::parse_lossy("inprogress"),
        PlanEntryStatus::InProgress
    );
    assert_eq!(
        PlanEntryStatus::parse_lossy("running"),
        PlanEntryStatus::InProgress
    );
    assert_eq!(
        PlanEntryStatus::parse_lossy("active"),
        PlanEntryStatus::InProgress
    );
    assert_eq!(
        PlanEntryStatus::parse_lossy("Completed"),
        PlanEntryStatus::Completed
    );
    assert_eq!(
        PlanEntryStatus::parse_lossy("done"),
        PlanEntryStatus::Completed
    );
    assert_eq!(
        PlanEntryStatus::parse_lossy("finished"),
        PlanEntryStatus::Completed
    );
    assert_eq!(
        PlanEntryStatus::parse_lossy("success"),
        PlanEntryStatus::Completed
    );
    assert_eq!(
        PlanEntryStatus::parse_lossy("skipped"),
        PlanEntryStatus::Skipped
    );
    assert_eq!(
        PlanEntryStatus::parse_lossy("skip"),
        PlanEntryStatus::Skipped
    );
    assert_eq!(
        PlanEntryStatus::parse_lossy("failed"),
        PlanEntryStatus::Failed
    );
    assert_eq!(
        PlanEntryStatus::parse_lossy("error"),
        PlanEntryStatus::Failed
    );
    assert_eq!(
        PlanEntryStatus::parse_lossy("unknown"),
        PlanEntryStatus::Pending
    );

    // Remaining DTOs round-trip check
    let summary: ThreadSummary =
        serde_json::from_str(r#"{"thread_id":"t-1","parent_node_id":"n-0","merged":false}"#)?;
    assert_eq!(summary.status, ThreadStatus::Idle);
    assert_eq!(summary.title, "");

    let session_snap = SessionSnapshot {
        node_count: 1,
        thread_count: 1,
        threads: vec![summary],
    };
    let worktree = WorktreeEntry {
        repo_root: "/repo".into(),
        repo_name: "repo".into(),
        path: "/repo".into(),
        branch: Some("main".into()),
        head_short: Some("abcdef1".into()),
        is_primary: true,
        is_detached: false,
        is_grein_managed: false,
        dirty_count: 0,
        added_lines: 0,
        deleted_lines: 0,
        attached_thread_ids: vec!["t-1".into()],
    };
    let opts_snap = AgentOptionsSnapshot {
        thread_id: "t-1".into(),
        config_options: vec![config_opt.clone()],
        available_commands: vec![slash_cmd.clone()],
    };
    let agent_meta = AgentMetaEntry {
        thread_id: "t-1".into(),
        model: Some("m1".into()),
        mode: Some("code".into()),
        effort: Some("medium".into()),
        config_options: vec![config_opt],
        available_commands: vec![slash_cmd],
        plan_entries: vec![PlanEntry {
            content: "Verify DTOs".into(),
            status: PlanEntryStatus::Completed,
            priority: None,
        }],
        context_usage: Some(ContextUsage::new(12_000, 200_000)),
    };
    let agent_meta_json = serde_json::to_string(&agent_meta)?;
    let agent_meta_rt: AgentMetaEntry = serde_json::from_str(&agent_meta_json)?;
    assert_eq!(agent_meta_rt, agent_meta);

    let root_usage = grein_core::ContextUsage::new(50, 200);
    let port_usage = grein_core::port::ContextUsage::new(0, 0);
    assert_eq!(root_usage.percent(), 25);
    assert_eq!(port_usage.percent(), 0);
    assert_eq!(ContextUsage::new(300, 200).percent(), 100);
    assert_eq!(ContextUsage::new(u64::MAX, u64::MAX).percent(), 100);
    let usage_json = serde_json::to_string(&root_usage)?;
    let usage_rt: ContextUsage = serde_json::from_str(&usage_json)?;
    assert_eq!(usage_rt, root_usage);

    let group_meta = ThreadMeta {
        thread_id: "g-1".into(),
        kind: ThreadKind::Group,
        ..ThreadMeta::default()
    };
    let group_meta_json = serde_json::to_string(&group_meta)?;
    assert!(group_meta_json.contains("\"kind\":\"group\""));
    let group_meta_rt: ThreadMeta = serde_json::from_str(&group_meta_json)?;
    assert_eq!(group_meta_rt.kind, ThreadKind::Group);
    let hydrated_session = HydratedSession {
        active_thread_id: "t-1".into(),
        threads: vec![hydrated_thread],
    };
    let prefs_snap = UserPreferencesSnapshot {
        theme: Some("nord".into()),
        theme_overrides: BTreeMap::new(),
        keybindings: BTreeMap::new(),
        ui: BTreeMap::new(),
        tool_approval_policy: "safe".into(),
        ..UserPreferencesSnapshot::default()
    };
    let misc = (
        serde_json::to_string(&session_snap)?,
        serde_json::to_string(&worktree)?,
        serde_json::to_string(&opts_snap)?,
        serde_json::to_string(&agent_meta)?,
        serde_json::to_string(&hydrated_session)?,
        serde_json::to_string(&prefs_snap)?,
        serde_json::to_string(&TranscriptEntry {
            node_id: "n".into(),
            role: "user".into(),
            content: "hi".into(),
        })?,
        serde_json::to_string(&TurnDispatchResult {
            node_id: "n".into(),
        })?,
        serde_json::to_string(&PermissionDecisionPayload::simple("r", false))?,
        serde_json::to_string(&ShellCommandResult {
            command: "ls".into(),
            stdout: String::new(),
            stderr: String::new(),
            exit_code: 0,
            timed_out: false,
        })?,
    );
    assert!(!misc.0.is_empty() && !misc.9.is_empty());

    Ok(())
}

#[test]
fn agent_provider_dtos_roundtrip_and_default_missing_fields(
) -> Result<(), Box<dyn std::error::Error>> {
    let provider_full = AgentProviderInfo {
        id: "claude".into(),
        plugin_id: "grein-acp-claude".into(),
        display_name: "Claude Code".into(),
        kind: "acp".into(),
        available: true,
        executable: Some("/usr/local/bin/claude-agent-acp".into()),
        is_default: true,
        install_hint: Some("npm install -g @zed-industries/claude-agent-acp".into()),
    };
    let provider_json = serde_json::to_string(&provider_full)?;
    let provider_decoded: AgentProviderInfo = serde_json::from_str(&provider_json)?;
    assert_eq!(provider_decoded, provider_full);

    let provider_minimal: AgentProviderInfo = serde_json::from_str(
        r#"{
            "id": "codex",
            "plugin_id": "grein-acp-codex",
            "display_name": "Codex",
            "kind": "acp",
            "available": false
        }"#,
    )?;
    assert_eq!(provider_minimal.executable, None);
    assert!(!provider_minimal.is_default);
    assert_eq!(provider_minimal.install_hint, None);

    let legacy_meta: ThreadMeta = serde_json::from_str(
        r#"{
            "thread_id": "t-1",
            "parent_thread_id": null,
            "inherited_turn_count": 0
        }"#,
    )?;
    assert_eq!(legacy_meta.agent_provider, None);
    let meta_with_provider = ThreadMeta {
        agent_provider: Some("claude".into()),
        ..legacy_meta
    };
    let meta_roundtrip: ThreadMeta =
        serde_json::from_str(&serde_json::to_string(&meta_with_provider)?)?;
    assert_eq!(meta_roundtrip, meta_with_provider);

    let legacy_hydrated: HydratedThread = serde_json::from_str(
        r#"{
            "id": "t-1",
            "title": "Main",
            "turns": []
        }"#,
    )?;
    assert_eq!(legacy_hydrated.agent_provider, None);
    let hydrated_with_provider = HydratedThread {
        agent_provider: Some("claude".into()),
        ..legacy_hydrated
    };
    let hydrated_roundtrip: HydratedThread =
        serde_json::from_str(&serde_json::to_string(&hydrated_with_provider)?)?;
    assert_eq!(hydrated_roundtrip, hydrated_with_provider);

    let legacy_summary: ThreadSummary =
        serde_json::from_str(r#"{"thread_id":"t-1","parent_node_id":"n-0","merged":false}"#)?;
    assert_eq!(legacy_summary.agent_provider, None);
    let summary_none_json = serde_json::to_string(&legacy_summary)?;
    assert!(!summary_none_json.contains("agent_provider"));

    let summary_with_provider = ThreadSummary {
        agent_provider: Some("claude".into()),
        ..legacy_summary
    };
    let summary_some_json = serde_json::to_string(&summary_with_provider)?;
    assert!(summary_some_json.contains("\"agent_provider\":\"claude\""));
    let summary_roundtrip: ThreadSummary = serde_json::from_str(&summary_some_json)?;
    assert_eq!(summary_roundtrip, summary_with_provider);

    Ok(())
}

#[test]
fn thread_meta_git_remote_serde_defaults_skips_none_and_roundtrips(
) -> Result<(), Box<dyn std::error::Error>> {
    let legacy_meta: ThreadMeta = serde_json::from_str(
        r#"{
            "thread_id": "t-1",
            "parent_thread_id": null,
            "inherited_turn_count": 0
        }"#,
    )?;
    assert_eq!(legacy_meta.git_remote, None);

    let none_json = serde_json::to_string(&legacy_meta)?;
    assert!(!none_json.contains("git_remote"));

    let with_remote = ThreadMeta {
        git_remote: Some("owner/repo".into()),
        ..legacy_meta
    };
    let some_json = serde_json::to_string(&with_remote)?;
    assert!(some_json.contains("\"git_remote\":\"owner/repo\""));

    let roundtrip: ThreadMeta = serde_json::from_str(&some_json)?;
    assert_eq!(roundtrip, with_remote);

    Ok(())
}

#[test]
fn server_info_and_workspace_root_port_contracts_roundtrip(
) -> Result<(), Box<dyn std::error::Error>> {
    let info: grein_core::port::ServerInfo = ServerInfo {
        version: "0.9.0".into(),
        protocol_version: 2,
        pid: 4242,
        started_at: "2026-12-04T00:00:00Z".into(),
    };
    let info_json = serde_json::to_string(&info)?;
    let info_rt: ServerInfo = serde_json::from_str(&info_json)?;
    assert_eq!(info_rt, info);

    let legacy_meta: ThreadMeta = serde_json::from_str(
        r#"{
            "thread_id": "t-1",
            "parent_thread_id": null,
            "inherited_turn_count": 0
        }"#,
    )?;
    assert_eq!(legacy_meta.workspace_root, None);

    let with_ws = ThreadMeta {
        workspace_root: Some("/work/repo".into()),
        ..legacy_meta
    };
    let ws_rt: ThreadMeta = serde_json::from_str(&serde_json::to_string(&with_ws)?)?;
    assert_eq!(ws_rt, with_ws);

    let storage = SqliteStorage::in_memory()?;
    let repo: Arc<dyn SessionRepository> = Arc::new(storage);
    let root = ConversationNode::new_root(AuthorRole::System, "init");
    repo.insert_node(&root)?;
    let tid = repo.create_thread_with_title(root.id, AnchorId::new_v7(), "Main")?;
    repo.set_thread_workspace_root(tid, Some("/work/repo"))?;
    let loaded = repo.get_thread(&tid.0)?.expect("thread exists");
    assert_eq!(loaded.workspace_root.as_deref(), Some("/work/repo"));
    repo.set_thread_workspace_root(tid, None)?;
    let cleared = repo.get_thread(&tid.0)?.expect("thread exists");
    assert_eq!(cleared.workspace_root, None);

    Ok(())
}

struct MinimalPreferenceRepoMock;

impl PreferenceRepository for MinimalPreferenceRepoMock {
    fn get(&self, _namespace: &str, _key: &str) -> grein_core::Result<Option<String>> {
        Ok(None)
    }
    fn set(&self, _namespace: &str, _key: &str, _value: &str) -> grein_core::Result<()> {
        Ok(())
    }
    fn delete(&self, _namespace: &str, _key: &str) -> grein_core::Result<bool> {
        Ok(false)
    }
    fn list_namespace(&self, _namespace: &str) -> grein_core::Result<BTreeMap<String, String>> {
        Ok(BTreeMap::new())
    }
    fn keybindings(&self) -> grein_core::Result<BTreeMap<String, String>> {
        Ok(BTreeMap::new())
    }
    fn set_keybinding(&self, _action: &str, _binding: &str) -> grein_core::Result<()> {
        Ok(())
    }
    fn remove_keybinding(&self, _action: &str) -> grein_core::Result<bool> {
        Ok(false)
    }
    fn clear_keybindings(&self) -> grein_core::Result<usize> {
        Ok(0)
    }
    fn theme(&self) -> grein_core::Result<Option<String>> {
        Ok(None)
    }
    fn set_theme(&self, _name: &str) -> grein_core::Result<()> {
        Ok(())
    }
    fn theme_prefs(&self) -> grein_core::Result<BTreeMap<String, String>> {
        Ok(BTreeMap::new())
    }
    fn set_theme_pref(&self, _key: &str, _value: &str) -> grein_core::Result<()> {
        Ok(())
    }
    fn set_theme_color_override(
        &self,
        _token: &str,
        _value: Option<&str>,
    ) -> grein_core::Result<()> {
        Ok(())
    }
    fn clear_theme_prefs(&self) -> grein_core::Result<usize> {
        Ok(0)
    }
    fn ui_prefs(&self) -> grein_core::Result<BTreeMap<String, String>> {
        Ok(BTreeMap::new())
    }
    fn set_ui_pref(&self, _key: &str, _value: &str) -> grein_core::Result<()> {
        Ok(())
    }
    fn clear_ui_prefs(&self) -> grein_core::Result<usize> {
        Ok(0)
    }
    fn set_chrome_visibility(&self, _prefs: &ChromeVisibilityPrefs) -> grein_core::Result<()> {
        Ok(())
    }
    fn clear_chrome_visibility(&self) -> grein_core::Result<usize> {
        Ok(0)
    }
    fn set_keymap_profile(&self, _profile: Option<&str>) -> grein_core::Result<()> {
        Ok(())
    }
    fn set_bang_interactive_shell(&self, _interactive: bool) -> grein_core::Result<()> {
        Ok(())
    }
    fn set_bang_shell_rc(&self, _rc_path: Option<&str>) -> grein_core::Result<()> {
        Ok(())
    }
    fn set_tool_approval_policy(&self, _policy: &str) -> grein_core::Result<()> {
        Ok(())
    }
    fn upsert_profile(&self, _profile: &grein_core::ProfileConfig) -> grein_core::Result<()> {
        Ok(())
    }
    fn delete_profile(&self, _name: &str) -> grein_core::Result<bool> {
        Ok(false)
    }
    fn set_default_profile(&self, _name: &str) -> grein_core::Result<()> {
        Ok(())
    }
    fn export_snapshot(
        &self,
        _only_sections: Option<&[String]>,
    ) -> grein_core::Result<SettingsSnapshot> {
        Ok(SettingsSnapshot::default())
    }
    fn export_string(
        &self,
        _format: SettingsFormat,
        _only_sections: Option<&[String]>,
    ) -> grein_core::Result<String> {
        Ok(String::new())
    }
    fn import_patch(
        &self,
        _patch: &SettingsPatch,
        _only_sections: Option<&[String]>,
        _replace_all: bool,
    ) -> grein_core::Result<grein_core::ImportReport> {
        Ok(grein_core::ImportReport::default())
    }
    fn import_str(
        &self,
        _raw: &str,
        _format: Option<SettingsFormat>,
        _only_sections: Option<&[String]>,
        _replace_all: bool,
    ) -> grein_core::Result<grein_core::ImportReport> {
        Ok(grein_core::ImportReport::default())
    }
    fn import_theme_str(
        &self,
        _raw: &str,
        _format: Option<SettingsFormat>,
        _replace_theme: bool,
    ) -> grein_core::Result<grein_core::ImportReport> {
        Ok(grein_core::ImportReport::default())
    }
}

#[test]
fn preference_repository_default_impls_and_v08_dtos_contract(
) -> Result<(), Box<dyn std::error::Error>> {
    let mock: Arc<dyn PreferenceRepository> = Arc::new(MinimalPreferenceRepoMock);
    assert_eq!(mock.chrome_visibility()?, ChromeVisibilityPrefs::default());
    mock.set_chrome_visibility(&ChromeVisibilityPrefs::default())?;
    assert_eq!(mock.keymap_profile()?, None);
    mock.set_keymap_profile(Some("macos"))?;
    assert!(!mock.bang_interactive_shell()?);
    mock.set_bang_interactive_shell(true)?;
    assert_eq!(mock.bang_shell_rc()?, None);
    mock.set_bang_shell_rc(Some("~/.zshrc"))?;
    assert_eq!(mock.tool_approval_policy()?, "safe");
    mock.set_tool_approval_policy("ask")?;

    let attachment_labeled: grein_core::ImageAttachment = ImageAttachment {
        mime_type: "image/png".into(),
        data_base64: "iVBORw0KGgo=".into(),
        label: Some("screenshot.png".into()),
    };
    let port_reexport: grein_core::port::ImageAttachment = attachment_labeled.clone();
    let encoded_labeled = serde_json::to_string(&port_reexport)?;
    assert!(encoded_labeled.contains("\"label\":\"screenshot.png\""));
    let decoded_labeled: ImageAttachment = serde_json::from_str(&encoded_labeled)?;
    assert_eq!(decoded_labeled, attachment_labeled);

    let attachment_unlabeled: ImageAttachment =
        serde_json::from_str(r#"{"mime_type":"image/jpeg","data_base64":"/9j/4AAQ"}"#)?;
    assert_eq!(attachment_unlabeled.label, None);
    let encoded_unlabeled = serde_json::to_string(&attachment_unlabeled)?;
    assert!(!encoded_unlabeled.contains("label"));

    let legacy_event: EngineStreamEvent = serde_json::from_str(
        r#"{"AgentMetaUpdated":{"thread_id":"t-1","model":"m1","mode":"code"}}"#,
    )?;
    assert_eq!(
        legacy_event,
        EngineStreamEvent::AgentMetaUpdated {
            thread_id: "t-1".into(),
            model: Some("m1".into()),
            mode: Some("code".into()),
            effort: None,
        }
    );
    let legacy_event_json = serde_json::to_string(&legacy_event)?;
    assert!(!legacy_event_json.contains("effort"));

    let effort_event = EngineStreamEvent::AgentMetaUpdated {
        thread_id: "t-1".into(),
        model: Some("m1".into()),
        mode: Some("code".into()),
        effort: Some("high".into()),
    };
    let effort_event_json = serde_json::to_string(&effort_event)?;
    assert!(effort_event_json.contains("\"effort\":\"high\""));
    let effort_event_rt: EngineStreamEvent = serde_json::from_str(&effort_event_json)?;
    assert_eq!(effort_event_rt, effort_event);

    Ok(())
}

#[test]
fn permission_dtos_and_tool_approval_policy_snapshot_backcompat_and_roundtrip(
) -> Result<(), Box<dyn std::error::Error>> {
    let legacy_perm_req: EngineStreamEvent = serde_json::from_str(
        r#"{"PermissionRequested":{"request_id":"req-0","description":"Run ls?"}}"#,
    )?;
    assert_eq!(
        legacy_perm_req,
        EngineStreamEvent::PermissionRequested {
            request_id: "req-0".into(),
            description: "Run ls?".into(),
            thread_id: None,
            tool_name: None,
            options: Vec::new(),
        }
    );

    let full_opt = ReexportedPermissionOption {
        option_id: "opt-1".into(),
        name: "Allow for session".into(),
        kind: "allow_session".into(),
    };
    let full_perm_req = EngineStreamEvent::PermissionRequested {
        request_id: "req-1".into(),
        description: "Run cargo test?".into(),
        thread_id: Some("t-42".into()),
        tool_name: Some("bash".into()),
        options: vec![full_opt.clone()],
    };
    let full_perm_req_json = serde_json::to_string(&full_perm_req)?;
    let full_perm_req_rt: EngineStreamEvent = serde_json::from_str(&full_perm_req_json)?;
    assert_eq!(full_perm_req_rt, full_perm_req);

    let legacy_decision: PermissionDecisionPayload =
        serde_json::from_str(r#"{"request_id":"req-0","allow":true}"#)?;
    assert_eq!(
        legacy_decision,
        PermissionDecisionPayload {
            request_id: "req-0".into(),
            allow: true,
            option_id: None,
            scope: None,
        }
    );

    let full_decision = PermissionDecisionPayload::with_option(
        "req-1",
        true,
        Some("opt-1".into()),
        Some(ReexportedPermissionDecisionScope::Session),
    );
    let full_decision_json = serde_json::to_string(&full_decision)?;
    assert!(full_decision_json.contains("\"option_id\":\"opt-1\""));
    assert!(full_decision_json.contains("\"scope\":\"session\""));
    let full_decision_rt: PermissionDecisionPayload = serde_json::from_str(&full_decision_json)?;
    assert_eq!(full_decision_rt, full_decision);

    for (scope, expected_json) in [
        (PermissionDecisionScope::Once, "\"once\""),
        (PermissionDecisionScope::Always, "\"always\""),
        (PermissionDecisionScope::Thread, "\"thread\""),
        (PermissionDecisionScope::Session, "\"session\""),
        (PermissionDecisionScope::Deny, "\"deny\""),
    ] {
        let encoded = serde_json::to_string(&scope)?;
        assert_eq!(encoded, expected_json);
        let decoded: PermissionDecisionScope = serde_json::from_str(&encoded)?;
        assert_eq!(decoded, scope);
    }

    assert_eq!(
        UserPreferencesSnapshot::default().tool_approval_policy,
        "safe"
    );
    let legacy_prefs: UserPreferencesSnapshot =
        serde_json::from_str(r#"{"theme":"nord","theme_overrides":{},"keybindings":{},"ui":{}}"#)?;
    assert_eq!(legacy_prefs.tool_approval_policy, "safe");

    let custom_prefs = UserPreferencesSnapshot {
        tool_approval_policy: "auto".into(),
        ..UserPreferencesSnapshot::default()
    };
    let custom_prefs_json = serde_json::to_string(&custom_prefs)?;
    let custom_prefs_rt: UserPreferencesSnapshot = serde_json::from_str(&custom_prefs_json)?;
    assert_eq!(custom_prefs_rt, custom_prefs);

    Ok(())
}

#[test]
fn narrow_port_traits_blanket_impls_and_standalone_impls_work() -> grein_core::Result<()> {
    let storage = Arc::new(SqliteStorage::in_memory()?);
    let nodes: Arc<dyn NodeRepository> = storage.clone();
    let anchors: Arc<dyn AnchorRepository> = storage.clone();
    let threads: Arc<dyn ThreadRepository> = storage.clone();
    let blackboard: Arc<dyn BlackboardRepository> = storage.clone();
    let _migration: Arc<dyn LegacyMigrationPort> = storage;

    let root = ConversationNode::new_root(AuthorRole::System, "init");
    nodes.insert_node(&root)?;
    assert_eq!(nodes.list_root_nodes()?.len(), 1);

    let anchor_id = AnchorId::new_v7();
    let anchor = Anchor {
        level: 2,
        title: "Segregated".into(),
        slug: "segregated".into(),
        line_number: 1,
    };
    anchors.insert_anchor(&anchor_id.0, &anchor)?;
    assert_eq!(anchors.list_anchors()?.len(), 1);

    let tid = threads.create_thread_with_title(root.id, anchor_id, "Segregated")?;
    assert_eq!(threads.get_thread_state(&tid)?, ThreadStatus::Idle);

    let entry = BlackboardEntry::new("port", "narrow", BlackboardEntryKind::Decision);
    blackboard.insert_blackboard_entry(&entry)?;
    assert_eq!(blackboard.list_blackboard_entries()?.len(), 1);

    let prefs = Arc::new(UserPrefsStore::in_memory()?);
    let kv: Arc<dyn KvPreferenceStore> = prefs.clone();
    let profiles: Arc<dyn ProfileRepository> = prefs.clone();
    let transfer: Arc<dyn SettingsTransferPort> = prefs;

    kv.set_ui_pref("density", "compact")?;
    assert_eq!(kv.get("ui", "density")?.as_deref(), Some("compact"));
    assert_eq!(profiles.default_profile()?, "default");
    assert_eq!(transfer.export_snapshot(None)?.preferences.len(), 1);

    // Standalone implementation of a narrow port without implementing SessionRepository.
    struct StandaloneBlackboard;
    impl BlackboardRepository for StandaloneBlackboard {
        fn insert_blackboard_entry(&self, _entry: &BlackboardEntry) -> grein_core::Result<()> {
            Ok(())
        }
        fn get_blackboard_entry(&self, _key: &str) -> grein_core::Result<Option<BlackboardEntry>> {
            Ok(None)
        }
        fn list_blackboard_entries(&self) -> grein_core::Result<Vec<BlackboardEntry>> {
            Ok(Vec::new())
        }
        fn delete_blackboard_entry(&self, _key: &str) -> grein_core::Result<bool> {
            Ok(false)
        }
    }
    let standalone: Arc<dyn grein_core::BlackboardRepository> = Arc::new(StandaloneBlackboard);
    assert!(standalone.list_blackboard_entries()?.is_empty());

    Ok(())
}

#[test]
fn side_question_and_thread_error_stream_events_roundtrip_json() {
    use grein_core::port::dto::{
        EngineStreamEvent, SideQuestionContextMode, SideQuestionDispatchResult,
    };

    let events = vec![
        EngineStreamEvent::SideQuestionChunk {
            question_id: "sq-1".into(),
            text: "Hello ".into(),
            thought: false,
        },
        EngineStreamEvent::SideQuestionCompleted {
            question_id: "sq-1".into(),
            acp_session_id: "acp-fork-9".into(),
            answer: "Hello world".into(),
            context_mode: SideQuestionContextMode::Btw,
        },
        EngineStreamEvent::SideQuestionError {
            question_id: "sq-2".into(),
            message: "driver failed".into(),
        },
        EngineStreamEvent::ThreadError {
            thread_id: "t-bg".into(),
            message: "background error".into(),
        },
    ];
    for ev in events {
        let raw = serde_json::to_string(&ev).expect("serialize event");
        let parsed: EngineStreamEvent = serde_json::from_str(&raw).expect("deserialize event");
        assert_eq!(parsed, ev);
    }
    let dispatch = SideQuestionDispatchResult {
        question_id: "sq-1".into(),
        acp_session_id: "acp-fork-9".into(),
    };
    let parsed_dispatch: SideQuestionDispatchResult =
        serde_json::from_str(&serde_json::to_string(&dispatch).unwrap()).unwrap();
    assert_eq!(parsed_dispatch, dispatch);
}

#[test]
fn provider_quota_dtos_roundtrip_and_default_optional_fields() {
    use grein_core::port::dto::{ProviderQuotaBucket, ProviderQuotaGroup, ProviderQuotaSnapshot};

    let snapshot = ProviderQuotaSnapshot {
        provider_id: "agy".into(),
        provider_display_name: "Antigravity (agy)".into(),
        groups: vec![ProviderQuotaGroup {
            name: "Claude".into(),
            description: Some("Shared pool".into()),
            buckets: vec![
                ProviderQuotaBucket {
                    id: "claude-weekly".into(),
                    name: "Weekly".into(),
                    window: "weekly".into(),
                    remaining_fraction: 0.75,
                    reset_time: Some("2026-12-20T00:00:00Z".into()),
                    description: Some("Weekly limit".into()),
                },
                ProviderQuotaBucket {
                    id: "claude-5h".into(),
                    name: "5h".into(),
                    window: "5h".into(),
                    remaining_fraction: 1.0,
                    reset_time: None,
                    description: None,
                },
            ],
        }],
    };
    let encoded = serde_json::to_string(&snapshot).expect("serialize quota snapshot");
    let decoded: ProviderQuotaSnapshot =
        serde_json::from_str(&encoded).expect("deserialize quota snapshot");
    assert_eq!(decoded, snapshot);

    let minimal: ProviderQuotaSnapshot = serde_json::from_str(
        r#"{
            "provider_id": "agy",
            "provider_display_name": "Antigravity (agy)",
            "groups": [{
                "name": "Gemini",
                "buckets": [{
                    "id": "gem-5h",
                    "name": "5h",
                    "window": "5h",
                    "remaining_fraction": 1.0
                }]
            }]
        }"#,
    )
    .expect("deserialize minimal quota snapshot");
    assert_eq!(minimal.groups[0].description, None);
    assert_eq!(minimal.groups[0].buckets[0].reset_time, None);
    assert_eq!(minimal.groups[0].buckets[0].description, None);
}

#[test]
fn subagent_transcript_dtos_roundtrip_and_default_optional_fields() {
    use grein_core::{
        SubagentStatus, SubagentTranscriptEntry, SubagentTranscriptEntryKind,
        SubagentTranscriptSnapshot,
    };

    let snapshot = SubagentTranscriptSnapshot {
        thread_id: "t-1".into(),
        subagent_id: "sa-1".into(),
        role: "Researcher".into(),
        agent_type: "research".into(),
        model: Some("gemini-2.5-pro".into()),
        status: SubagentStatus::Completed,
        started_at_ms: 1_700_000_000_000,
        completed_at_ms: None,
        activity: Some("done".into()),
        has_rich_log: true,
        seq: 0,
        entries: vec![
            SubagentTranscriptEntry {
                kind: SubagentTranscriptEntryKind::Thought,
                title: "Thinking".into(),
                detail: Some("Inspecting files".into()),
                timestamp_ms: Some(1_700_000_000_100),
            },
            SubagentTranscriptEntry {
                kind: SubagentTranscriptEntryKind::ToolCall,
                title: "read_file".into(),
                detail: None,
                timestamp_ms: None,
            },
            SubagentTranscriptEntry {
                kind: SubagentTranscriptEntryKind::Message,
                title: "Response".into(),
                detail: Some("Done".into()),
                timestamp_ms: None,
            },
            SubagentTranscriptEntry {
                kind: SubagentTranscriptEntryKind::Error,
                title: "Error".into(),
                detail: Some("warn".into()),
                timestamp_ms: None,
            },
            SubagentTranscriptEntry {
                kind: SubagentTranscriptEntryKind::Status,
                title: "Status".into(),
                detail: Some("completed".into()),
                timestamp_ms: None,
            },
        ],
        truncated: false,
    };
    let encoded = serde_json::to_string(&snapshot).expect("serialize transcript snapshot");
    let decoded: SubagentTranscriptSnapshot =
        serde_json::from_str(&encoded).expect("deserialize transcript snapshot");
    assert_eq!(decoded, snapshot);

    let minimal: SubagentTranscriptSnapshot = serde_json::from_str(
        r#"{
            "thread_id": "t-1",
            "subagent_id": "sa-2",
            "role": "Worker",
            "agent_type": "research",
            "status": "Running",
            "started_at_ms": 42,
            "has_rich_log": false
        }"#,
    )
    .expect("deserialize minimal transcript snapshot");
    assert_eq!(minimal.model, None);
    assert_eq!(minimal.activity, None);
    assert_eq!(minimal.seq, 0);
    assert!(minimal.entries.is_empty());
    assert!(!minimal.truncated);
}

#[test]
fn stalled_phase_and_activity_timestamps_serde_roundtrip_and_legacy_defaults(
) -> Result<(), Box<dyn std::error::Error>> {
    use grein_core::port::dto::{LiveThreadPhase, ThreadQueueSnapshot};

    let stalled = LiveThreadPhase::Stalled { silent_s: 600 };
    let stalled_json = serde_json::to_value(&stalled)?;
    assert_eq!(stalled_json, json!({"phase": "stalled", "silent_s": 600}));
    let stalled_rt: LiveThreadPhase = serde_json::from_value(stalled_json)?;
    assert_eq!(stalled_rt, stalled);

    let stalled_legacy: LiveThreadPhase = serde_json::from_str(r#"{"phase":"stalled"}"#)?;
    assert_eq!(stalled_legacy, LiveThreadPhase::Stalled { silent_s: 0 });

    let legacy_queue: ThreadQueueSnapshot =
        serde_json::from_str(r#"{"thread_id":"t-1","queued_turns":[],"paused":false}"#)?;
    assert_eq!(legacy_queue.turn_started_at_ms, None);
    assert_eq!(legacy_queue.last_activity_at_ms, None);
    let legacy_queue_json = serde_json::to_string(&legacy_queue)?;
    assert!(!legacy_queue_json.contains("turn_started_at_ms"));
    assert!(!legacy_queue_json.contains("last_activity_at_ms"));

    let full_queue = ThreadQueueSnapshot {
        turn_started_at_ms: Some(1_700_000_000_000),
        last_activity_at_ms: Some(1_700_000_045_000),
        ..legacy_queue
    };
    let full_queue_json = serde_json::to_string(&full_queue)?;
    assert!(full_queue_json.contains("\"turn_started_at_ms\":1700000000000"));
    assert!(full_queue_json.contains("\"last_activity_at_ms\":1700000045000"));
    let full_queue_rt: ThreadQueueSnapshot = serde_json::from_str(&full_queue_json)?;
    assert_eq!(full_queue_rt, full_queue);

    let legacy_thread: HydratedThread =
        serde_json::from_str(r#"{"id":"t-1","title":"Main","turns":[]}"#)?;
    assert_eq!(legacy_thread.turn_started_at_ms, None);
    assert_eq!(legacy_thread.last_activity_at_ms, None);
    let legacy_thread_json = serde_json::to_string(&legacy_thread)?;
    assert!(!legacy_thread_json.contains("turn_started_at_ms"));
    assert!(!legacy_thread_json.contains("last_activity_at_ms"));

    let full_thread = HydratedThread {
        turn_started_at_ms: Some(1_700_000_000_000),
        last_activity_at_ms: Some(1_700_000_045_000),
        ..legacy_thread
    };
    let full_thread_json = serde_json::to_string(&full_thread)?;
    assert!(full_thread_json.contains("\"turn_started_at_ms\":1700000000000"));
    assert!(full_thread_json.contains("\"last_activity_at_ms\":1700000045000"));
    let full_thread_rt: HydratedThread = serde_json::from_str(&full_thread_json)?;
    assert_eq!(full_thread_rt, full_thread);

    Ok(())
}
