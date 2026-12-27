use std::collections::VecDeque;
use std::io;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers};
use grein_core::port::dto::{ContextUsage, ThreadMeta};
use grein_core::ImageAttachment;
use grein_tui::app::{App, AppAction, FocusedPane, TuiServices};
use grein_tui::clipboard::ClipboardPort;
use grein_tui::engine_port::{
    AgentSlashCommand, HydratedSession, HydratedThread, PlanEntry, PlanEntryStatus, TuiEngineEvent,
    TuiEnginePort,
};
use grein_tui::render::{render_app, render_app_mut};
use grein_tui::runner::{handle_event, run_with_engine_events};
use grein_tui::theme::SettingsModalTab;
use grein_tui::transcript::ThreadTranscript;
use ratatui::backend::TestBackend;
use ratatui::Terminal;
use tokio::sync::mpsc;

fn key(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::NONE)
}

fn ctrl(c: char) -> KeyEvent {
    KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL)
}

fn super_key(c: char) -> KeyEvent {
    KeyEvent::new(KeyCode::Char(c), KeyModifiers::SUPER)
}

fn type_str(app: &mut App, s: &str) {
    for ch in s.chars() {
        app.handle_key_event(key(KeyCode::Char(ch)));
    }
}

struct MockImageClipboard {
    text_result: Mutex<Result<String, String>>,
    image_queue: Mutex<VecDeque<Result<Option<ImageAttachment>, String>>>,
}

impl MockImageClipboard {
    fn with_image(att: ImageAttachment) -> Self {
        Self {
            text_result: Mutex::new(Ok(String::new())),
            image_queue: Mutex::new(VecDeque::from([Ok(Some(att))])),
        }
    }

    fn with_text_err_and_image(att: ImageAttachment) -> Self {
        Self {
            text_result: Mutex::new(Err("no text targets".to_string())),
            image_queue: Mutex::new(VecDeque::from([Ok(Some(att))])),
        }
    }

    fn with_text(text: &str) -> Self {
        Self {
            text_result: Mutex::new(Ok(text.to_string())),
            image_queue: Mutex::new(VecDeque::new()),
        }
    }
}

impl ClipboardPort for MockImageClipboard {
    fn copy(&self, _text: &str) -> Result<String, String> {
        Ok("mock".to_string())
    }

    fn read_clipboard(&self) -> Result<String, String> {
        self.text_result.lock().unwrap().clone()
    }

    fn read_primary(&self) -> Result<String, String> {
        Ok(String::new())
    }

    fn read_image(&self) -> Result<Option<ImageAttachment>, String> {
        self.image_queue
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or(Ok(None))
    }
}

#[derive(Default)]
struct RecordedEngineCalls {
    prompts: Vec<(String, String)>,
    attachment_turns: Vec<(String, String, Vec<ImageAttachment>)>,
    reset_calls: Vec<String>,
    cwd_calls: Vec<(String, String)>,
}

struct RecordingEngine {
    calls: Arc<Mutex<RecordedEngineCalls>>,
    event_tx: Mutex<Option<mpsc::UnboundedSender<TuiEngineEvent>>>,
    cwd: Mutex<String>,
}

impl RecordingEngine {
    fn new(initial_cwd: &str) -> Self {
        Self {
            calls: Arc::new(Mutex::new(RecordedEngineCalls::default())),
            event_tx: Mutex::new(None),
            cwd: Mutex::new(initial_cwd.to_string()),
        }
    }
}

#[async_trait::async_trait]
impl TuiEnginePort for RecordingEngine {
    async fn hydrate_session(&self) -> io::Result<HydratedSession> {
        Ok(HydratedSession {
            active_thread_id: "t-1".to_string(),
            threads: vec![HydratedThread {
                id: "t-1".to_string(),
                title: "Main".to_string(),
                custom_name: None,
                agent_provider: None,
                turns: Vec::new(),
                ..HydratedThread::default()
            }],
        })
    }

    async fn send_turn(&self, thread_id: &str, prompt: &str) -> io::Result<()> {
        self.calls
            .lock()
            .unwrap()
            .prompts
            .push((thread_id.to_string(), prompt.to_string()));
        Ok(())
    }

    async fn send_turn_with_attachments(
        &self,
        thread_id: &str,
        prompt: &str,
        attachments: &[ImageAttachment],
    ) -> io::Result<()> {
        self.calls.lock().unwrap().attachment_turns.push((
            thread_id.to_string(),
            prompt.to_string(),
            attachments.to_vec(),
        ));
        Ok(())
    }

    async fn reset_thread_session(&self, thread_id: &str) -> io::Result<()> {
        self.calls
            .lock()
            .unwrap()
            .reset_calls
            .push(thread_id.to_string());
        Ok(())
    }

    async fn set_thread_cwd(&self, thread_id: &str, cwd: &str) -> io::Result<String> {
        self.calls
            .lock()
            .unwrap()
            .cwd_calls
            .push((thread_id.to_string(), cwd.to_string()));
        *self.cwd.lock().unwrap() = cwd.to_string();
        Ok(cwd.to_string())
    }

    async fn thread_metadata(&self) -> Result<Vec<ThreadMeta>, String> {
        Ok(vec![ThreadMeta {
            thread_id: "t-1".to_string(),
            cwd: Some(self.cwd.lock().unwrap().clone()),
            ..ThreadMeta::default()
        }])
    }

    async fn list_workspace_files(&self, root: Option<&str>) -> io::Result<Vec<String>> {
        Ok(match root {
            Some("/tmp/next-dir") => vec!["next_dir_file.rs".to_string()],
            _ => vec!["initial_file.rs".to_string()],
        })
    }

    async fn fork_thread(&self, _thread_id: &str, _anchor_id: &str) -> io::Result<String> {
        Ok("t-2".to_string())
    }

    async fn merge_thread(&self, _source_id: &str, _target_id: &str) -> io::Result<()> {
        Ok(())
    }

    async fn resolve_permission(&self, _request_id: &str, _approved: bool) -> io::Result<()> {
        Ok(())
    }

    async fn subscribe_events(&self) -> io::Result<mpsc::UnboundedReceiver<TuiEngineEvent>> {
        let (tx, rx) = mpsc::unbounded_channel();
        *self.event_tx.lock().unwrap() = Some(tx);
        Ok(rx)
    }
}

#[test]
fn composer_colon_routes_grein_commands_and_forwards_plain_slashes_to_acp() {
    let mut app = App::new();
    app.thread_store.active_thread_id = "t-1".to_string();
    app.thread_store.threads.push(grein_tui::app::ThreadItem {
        id: "t-1".to_string(),
        title: "Main".to_string(),
        custom_name: None,
        anchors: Vec::new(),
    });

    // Plain slash commands (/help, /compact, /review, /usage, /cost, /model, /theme, /clear, /resume, /btw, /ask) go straight to ACP!
    for slash in [
        "/help",
        "/compact",
        "/review",
        "/usage",
        "/cost",
        "/model",
        "/theme",
        "/clear",
        "/resume",
        "/conversation",
        "/conversations",
        "/btw",
        "/btw quick check",
        "/ask",
        "/ask fresh check",
        "/custom-skill arg1",
    ] {
        app.thread_store
            .thread_statuses
            .insert("t-1".to_string(), "idle".to_string());
        app.pending_actions.clear();
        if app.is_help_active() {
            app.modals.active = None;
        }
        app.modals.active = None;
        app.submit_composer_prompt(slash);
        assert!(
            !app.is_help_active(),
            "plain '{slash}' must not open Grein help modal"
        );
        assert_eq!(
            app.top_modal(),
            None,
            "plain '{slash}' must not open any Grein modal"
        );
        assert_eq!(
            app.pending_actions.pop_front(),
            Some(AppAction::SendPrompt {
                thread_id: "t-1".to_string(),
                prompt: slash.to_string(),
            }),
            "plain '{slash}' must forward to ACP agent"
        );
    }

    for (slash, expected_tip) in [
        (
            "/clear",
            "Sent /clear to agent (tip: use /:clear for Grein's command)",
        ),
        (
            "/resume",
            "Sent /resume to agent (tip: use /:resume for Grein's command)",
        ),
        (
            "/btw hi",
            "Sent /btw to agent (tip: use /:btw for Grein's command)",
        ),
        (
            "/ask hi",
            "Sent /ask to agent (tip: use /:ask for Grein's command)",
        ),
        (
            "/model",
            "Sent /model to agent (tip: use /:model for Grein's command)",
        ),
    ] {
        app.thread_store
            .thread_statuses
            .insert("t-1".to_string(), "idle".to_string());
        app.pending_actions.clear();
        app.submit_composer_prompt(slash);
        assert_eq!(
            app.interaction.status_notice.as_deref(),
            Some(expected_tip),
            "expected tip for '{slash}'"
        );
    }

    // /:unknown does NOT forward to ACP and sets status_notice
    app.pending_actions.clear();
    app.submit_composer_prompt("/:doesnotexist arg");
    assert!(app.pending_actions.is_empty());
    assert_eq!(
        app.interaction.status_notice.as_deref(),
        Some("Unknown grein command: :doesnotexist")
    );

    // /: alone does NOT forward to ACP
    app.pending_actions.clear();
    app.submit_composer_prompt("/:");
    assert!(app.pending_actions.is_empty());
    assert_eq!(
        app.interaction.status_notice.as_deref(),
        Some("Unknown grein command: :")
    );

    // /:color -> colors tab, /:setting -> settings tab, /:help -> help modal
    app.submit_composer_prompt("/:color");
    assert_eq!(
        app.theme_picker().unwrap().active_tab,
        SettingsModalTab::Colors
    );
    app.modals.active = None;

    app.submit_composer_prompt("/:setting");
    assert_eq!(
        app.theme_picker().unwrap().active_tab,
        SettingsModalTab::Settings
    );
    app.modals.active = None;

    app.submit_composer_prompt("/:help");
    assert!(app.is_help_active());
    if app.is_help_active() {
        app.modals.active = None;
    }

    // !cmd shell escape still queues RunShell
    app.pending_actions.clear();
    app.submit_composer_prompt("!echo hello");
    assert_eq!(
        app.pending_actions.pop_front(),
        Some(AppAction::RunShell {
            thread_id: "t-1".to_string(),
            command: "echo hello".to_string(),
        })
    );
}

#[test]
fn clear_and_cd_commands_via_composer_and_sidebar_palette() {
    let mut app = App::new();
    app.thread_store.active_thread_id = "t-1".to_string();
    app.thread_store.threads = vec![
        grein_tui::app::ThreadItem {
            id: "t-1".to_string(),
            title: "Main".to_string(),
            custom_name: None,
            anchors: vec![grein_tui::app::AnchorItem {
                id: "sec".to_string(),
                label: "Section".to_string(),
            }],
        },
        grein_tui::app::ThreadItem {
            id: "g-1".to_string(),
            title: "Group".to_string(),
            custom_name: None,
            anchors: Vec::new(),
        },
        grein_tui::app::ThreadItem {
            id: "term-1".to_string(),
            title: "Shell".to_string(),
            custom_name: None,
            anchors: Vec::new(),
        },
    ];
    app.thread_store.thread_meta.insert(
        "g-1".to_string(),
        ThreadMeta {
            thread_id: "g-1".to_string(),
            kind: grein_core::ThreadKind::Group,
            ..ThreadMeta::default()
        },
    );
    app.thread_store.thread_meta.insert(
        "term-1".to_string(),
        ThreadMeta {
            thread_id: "term-1".to_string(),
            kind: grein_core::ThreadKind::Terminal,
            ..ThreadMeta::default()
        },
    );

    // Seed state on t-1
    app.thread_store.active_transcript_md =
        "# User: hi\n\n## Section\n\n## Agent (agy)\nhello\n\n".to_string();
    app.thread_store.thread_transcripts.insert(
        "t-1".to_string(),
        app.thread_store.active_transcript_md.clone(),
    );
    let mut blocks = ThreadTranscript::new();
    blocks.push_user("hi");
    app.thread_store
        .thread_blocks
        .insert("t-1".to_string(), blocks);
    app.thread_store.thread_blocks_synced_md.insert(
        "t-1".to_string(),
        app.thread_store.active_transcript_md.clone(),
    );
    app.thread_store.thread_plans.insert(
        "t-1".to_string(),
        vec![PlanEntry {
            content: "Step 1".to_string(),
            status: PlanEntryStatus::InProgress,
            priority: None,
        }],
    );
    app.thread_store
        .thread_context_usage
        .insert("t-1".to_string(), ContextUsage::new(1000, 10_000));
    app.composer.pending_attachments.push(ImageAttachment {
        mime_type: "image/png".to_string(),
        data_base64: "AAAA".to_string(),
        label: None,
    });

    // /:clear opens confirmation when non-empty; 'y' clears transcript, blocks, plans, context usage, attachments and queues ResetThreadSession
    app.submit_composer_prompt("/:clear");
    assert_eq!(
        app.top_modal(),
        Some(grein_tui::app::ActiveModal::ActionConfirm)
    );
    assert!(app.pending_actions.is_empty());
    app.handle_key_event(key(KeyCode::Char('y')));
    assert!(app.thread_store.active_transcript_md.is_empty());
    assert!(!app.thread_store.thread_blocks.contains_key("t-1"));
    assert!(!app.thread_store.thread_blocks_synced_md.contains_key("t-1"));
    assert!(!app.thread_store.thread_plans.contains_key("t-1"));
    assert!(!app.thread_store.thread_context_usage.contains_key("t-1"));
    assert!(app.composer.pending_attachments.is_empty());
    assert_eq!(
        app.interaction.status_notice.as_deref(),
        Some("Cleared session & transcript")
    );
    assert_eq!(
        app.pending_actions.pop_front(),
        Some(AppAction::ResetThreadSession {
            thread_id: "t-1".to_string(),
        })
    );

    // /:clear and sidebar :clear also work
    app.thread_store.active_transcript_md = "again".to_string();
    app.submit_composer_prompt("/:clear");
    assert_eq!(
        app.top_modal(),
        Some(grein_tui::app::ActiveModal::ActionConfirm)
    );
    app.handle_key_event(key(KeyCode::Char('y')));
    assert!(app.thread_store.active_transcript_md.is_empty());
    assert_eq!(
        app.pending_actions.pop_front(),
        Some(AppAction::ResetThreadSession {
            thread_id: "t-1".to_string(),
        })
    );

    app.execute_sidebar_command("clear");
    assert_eq!(
        app.pending_actions.pop_front(),
        Some(AppAction::ResetThreadSession {
            thread_id: "t-1".to_string(),
        })
    );

    // Group & Terminal reject /:clear
    app.switch_thread("g-1");
    app.pending_actions.clear();
    app.submit_composer_prompt("/:clear");
    assert!(app.pending_actions.is_empty());

    app.switch_thread("term-1");
    app.pending_actions.clear();
    app.execute_sidebar_command("clear");
    assert!(app.pending_actions.is_empty());

    // /:cd blank shows usage, /:cd <path> queues SetThreadCwd, /:cd ~/sub expands ~
    app.switch_thread("t-1");
    app.pending_actions.clear();
    app.submit_composer_prompt("/:cd");
    assert!(app.pending_actions.is_empty());
    assert!(app
        .interaction
        .status_notice
        .as_deref()
        .is_some_and(|s| s.contains("Usage: /:cd")));

    app.submit_composer_prompt("/:cd \"/tmp/my work\"");
    assert_eq!(
        app.pending_actions.pop_front(),
        Some(AppAction::SetThreadCwd {
            thread_id: "t-1".to_string(),
            path: "/tmp/my work".to_string(),
        })
    );

    app.execute_sidebar_command("cd ~/projects");
    match app.pending_actions.pop_front() {
        Some(AppAction::SetThreadCwd { thread_id, path }) => {
            assert_eq!(thread_id, "t-1");
            assert!(
                !path.starts_with('~') || std::env::var_os("HOME").is_none(),
                "expected ~ expansion when HOME is set, got {path}"
            );
            assert!(path.ends_with("projects"), "got {path}");
        }
        other => panic!("expected SetThreadCwd, got {other:?}"),
    }

    // Group rejects /:cd
    app.switch_thread("g-1");
    app.pending_actions.clear();
    app.submit_composer_prompt("/:cd /tmp");
    assert!(app.pending_actions.is_empty());
}

#[test]
fn composer_autocomplete_separates_colon_grein_and_acp_slash_commands() {
    let mut app = App::new();
    app.thread_store.active_thread_id = "t-1".to_string();
    app.thread_store.thread_commands.insert(
        "t-1".to_string(),
        vec![
            AgentSlashCommand {
                name: "/compact".to_string(),
                description: "Compact context".to_string(),
                arg_hint: None,
            },
            AgentSlashCommand {
                name: "review".to_string(),
                description: "Review diff".to_string(),
                arg_hint: None,
            },
        ],
    );
    app.set_focus(FocusedPane::Composer);

    // Typing /:th suggests /:theme
    type_str(&mut app, "/:th");
    let matches: Vec<String> = app
        .composer
        .composer_completion
        .as_ref()
        .map(|c| c.matches.iter().map(|m| m.full_text.clone()).collect())
        .unwrap_or_default();
    assert!(matches.contains(&"/:theme".to_string()), "{matches:?}");
    assert!(!matches.contains(&"/compact".to_string()), "{matches:?}");

    // Typing /:cl suggests /:clear and /:close; /:cle narrows to /:clear
    app.composer.input_buffer.clear();
    app.composer.cursor_position = 0;
    type_str(&mut app, "/:cl");
    let cl_matches: Vec<String> = app
        .composer
        .composer_completion
        .as_ref()
        .map(|c| c.matches.iter().map(|m| m.full_text.clone()).collect())
        .unwrap_or_default();
    assert_eq!(
        cl_matches,
        vec!["/:clear".to_string(), "/:close".to_string()]
    );
    type_str(&mut app, "e");
    let cle_matches: Vec<String> = app
        .composer
        .composer_completion
        .as_ref()
        .map(|c| c.matches.iter().map(|m| m.full_text.clone()).collect())
        .unwrap_or_default();
    assert_eq!(cle_matches, vec!["/:clear".to_string()]);

    // Typing /:cd? -> /:c suggests /:cd, /:clear, /:colors, etc.
    app.composer.input_buffer.clear();
    app.composer.cursor_position = 0;
    type_str(&mut app, "/:c");
    let c_colon_matches: Vec<String> = app
        .composer
        .composer_completion
        .as_ref()
        .map(|c| c.matches.iter().map(|m| m.full_text.clone()).collect())
        .unwrap_or_default();
    assert!(
        c_colon_matches.contains(&"/:cd".to_string()),
        "{c_colon_matches:?}"
    );
    assert!(
        c_colon_matches.contains(&"/:clear".to_string()),
        "{c_colon_matches:?}"
    );

    // Typing /c (without :) suggests ONLY advertised ACP commands (/compact), NOT Grein's /:clear, /:colors, or /:copy
    app.composer.input_buffer.clear();
    app.composer.cursor_position = 0;
    type_str(&mut app, "/c");
    let slash_c_matches: Vec<String> = app
        .composer
        .composer_completion
        .as_ref()
        .map(|c| c.matches.iter().map(|m| m.full_text.clone()).collect())
        .unwrap_or_default();
    assert!(
        !slash_c_matches.contains(&"/clear".to_string()),
        "{slash_c_matches:?}"
    );
    assert!(
        slash_c_matches.contains(&"/compact".to_string()),
        "{slash_c_matches:?}"
    );
    assert!(
        !slash_c_matches.contains(&"/colors".to_string()),
        "{slash_c_matches:?}"
    );
    assert!(
        !slash_c_matches.contains(&"/copy".to_string()),
        "{slash_c_matches:?}"
    );

    // Typing /r suggests ONLY advertised ACP commands (/review), NOT Grein's /:resume
    app.composer.input_buffer.clear();
    app.composer.cursor_position = 0;
    type_str(&mut app, "/r");
    let slash_r_matches: Vec<String> = app
        .composer
        .composer_completion
        .as_ref()
        .map(|c| c.matches.iter().map(|m| m.full_text.clone()).collect())
        .unwrap_or_default();
    assert_eq!(slash_r_matches, vec!["/review".to_string()]);

    // All newly added static aliases complete under /:
    for (prefix, expected) in [
        ("/:eff", "/:effort"),
        ("/:clo", "/:close"),
        ("/:br", "/:branch"),
        ("/:term", "/:terminal"),
        ("/:ex", "/:exit"),
        ("/:q", "/:quit"),
        ("/:bi", "/:binds"),
        ("/:gr", "/:grein"),
        ("/:me", "/:merge"),
    ] {
        app.composer.input_buffer.clear();
        app.composer.cursor_position = 0;
        type_str(&mut app, prefix);
        let got: Vec<String> = app
            .composer
            .composer_completion
            .as_ref()
            .map(|c| c.matches.iter().map(|m| m.full_text.clone()).collect())
            .unwrap_or_default();
        assert!(
            got.contains(&expected.to_string()),
            "prefix {prefix:?} missing {expected:?}: {got:?}"
        );
    }

    // Invalid /:autocomplete arg shows /:autocomplete usage notice
    app.submit_composer_prompt("/:autocomplete bogus");
    assert_eq!(
        app.interaction.status_notice.as_deref(),
        Some("Usage: /:autocomplete [on|off|status]")
    );
}

#[test]
fn clipboard_image_paste_super_v_ctrl_v_empty_paste_backspace_and_submit() {
    let png_att = ImageAttachment {
        mime_type: "image/png".to_string(),
        data_base64: "A".repeat(4 * 1024 * 4 / 3),
        label: Some("clipboard.png".to_string()),
    };
    let jpg_att = ImageAttachment {
        mime_type: "image/jpeg".to_string(),
        data_base64: "B".repeat(10 * 1024 * 4 / 3),
        label: None,
    };

    // 1. Ctrl+V when read_clipboard returns empty string attaches image
    let mut app = App::with_services(
        TuiServices::default()
            .with_clipboard(Arc::new(MockImageClipboard::with_image(png_att.clone()))),
    );
    app.set_focus(FocusedPane::Composer);
    assert!(app.handle_key_event(ctrl('v')));
    assert_eq!(app.composer.pending_attachments, vec![png_att.clone()]);
    assert!(app
        .interaction
        .status_notice
        .as_deref()
        .is_some_and(|s| s.contains("Attached image/png (4 KB)")));

    // 2. SUPER+v when read_clipboard errors falls back to read_image; SUPER+x stays ignored
    app.services = TuiServices::default().with_clipboard(Arc::new(
        MockImageClipboard::with_text_err_and_image(jpg_att.clone()),
    ));
    assert!(!app.handle_key_event(super_key('x')));
    assert!(app.handle_key_event(super_key('v')));
    assert_eq!(app.composer.pending_attachments.len(), 2);
    assert_eq!(app.composer.pending_attachments[1], jpg_att);

    // 3. Backspace on empty input_buffer pops last attachment
    assert!(app.handle_key_event(key(KeyCode::Backspace)));
    assert_eq!(app.composer.pending_attachments, vec![png_att.clone()]);

    // 4. Empty bracketed paste Event::Paste("") triggers image paste too
    app.services = TuiServices::default()
        .with_clipboard(Arc::new(MockImageClipboard::with_image(jpg_att.clone())));
    handle_event(&mut app, Event::Paste(String::new())).unwrap();
    assert_eq!(app.composer.pending_attachments.len(), 2);

    // 5. Normal text paste via SUPER+v inserts text instead of touching image
    app.services = TuiServices::default()
        .with_clipboard(Arc::new(MockImageClipboard::with_text("describe this")));
    assert!(app.handle_key_event(super_key('V')));
    assert_eq!(app.composer_input(), "describe this");
    assert_eq!(app.composer.pending_attachments.len(), 2);

    // 6. Enter submits SendPromptWithAttachments with prompt + attachments
    app.pending_actions.clear();
    assert!(app.handle_key_event(key(KeyCode::Enter)));
    let expected_tid = app.active_thread_id().to_string();
    assert!(app.composer_input().is_empty());
    assert!(app.composer.pending_attachments.is_empty());
    assert_eq!(
        app.pending_actions.pop_front(),
        Some(AppAction::SendPromptWithAttachments {
            thread_id: expected_tid.clone(),
            prompt: "describe this".to_string(),
            attachments: vec![png_att.clone(), jpg_att.clone()],
        })
    );

    // 7. Enter on empty input_buffer with attachment still submits SendPromptWithAttachments
    app.thread_store
        .thread_statuses
        .insert(expected_tid.clone(), "idle".to_string());
    app.composer.pending_attachments.push(png_att.clone());
    assert!(app.handle_key_event(key(KeyCode::Enter)));
    assert!(app.composer.pending_attachments.is_empty());
    assert_eq!(
        app.pending_actions.pop_front(),
        Some(AppAction::SendPromptWithAttachments {
            thread_id: expected_tid,
            prompt: String::new(),
            attachments: vec![png_att],
        })
    );
}

#[tokio::test]
async fn runner_dispatches_clear_cd_and_image_attachments_end_to_end() {
    let engine = Arc::new(RecordingEngine::new("/tmp/start"));
    let calls = Arc::clone(&engine.calls);

    let png_att = ImageAttachment {
        mime_type: "image/png".to_string(),
        data_base64: "iVBORw0KGgo=".to_string(),
        label: None,
    };
    let app = App::with_services(
        TuiServices::default()
            .with_clipboard(Arc::new(MockImageClipboard::with_image(png_att.clone()))),
    );
    let (key_tx, key_rx) = mpsc::unbounded_channel();
    let backend = TestBackend::new(100, 30);
    let mut terminal = Terminal::new(backend).unwrap();

    let runner = tokio::spawn({
        let engine = Arc::clone(&engine) as Arc<dyn TuiEnginePort>;
        async move { run_with_engine_events(&mut terminal, app, engine, key_rx).await }
    });

    // Attach image via Ctrl+V, type prompt, submit
    key_tx.send(Event::Key(ctrl('v'))).unwrap();
    for ch in "inspect".chars() {
        key_tx.send(Event::Key(key(KeyCode::Char(ch)))).unwrap();
    }
    key_tx.send(Event::Key(key(KeyCode::Enter))).unwrap();

    // Change directory via /:cd
    for ch in "/:cd /tmp/next-dir".chars() {
        key_tx.send(Event::Key(key(KeyCode::Char(ch)))).unwrap();
    }
    key_tx.send(Event::Key(key(KeyCode::Enter))).unwrap();

    // Clear session via /:clear (+ 'y' confirm since prompt turn populated transcript)
    for ch in "/:clear".chars() {
        key_tx.send(Event::Key(key(KeyCode::Char(ch)))).unwrap();
    }
    key_tx.send(Event::Key(key(KeyCode::Enter))).unwrap();
    key_tx.send(Event::Key(key(KeyCode::Char('y')))).unwrap();

    tokio::time::sleep(Duration::from_millis(120)).await;

    // Quit via /:quit
    for ch in "/:quit".chars() {
        key_tx.send(Event::Key(key(KeyCode::Char(ch)))).unwrap();
    }
    key_tx.send(Event::Key(key(KeyCode::Enter))).unwrap();

    runner.await.unwrap().unwrap();

    let guard = calls.lock().unwrap();
    assert_eq!(guard.attachment_turns.len(), 1);
    assert_eq!(guard.attachment_turns[0].0, "t-1");
    assert_eq!(guard.attachment_turns[0].1, "inspect");
    assert_eq!(guard.attachment_turns[0].2, vec![png_att]);
    assert_eq!(
        guard.cwd_calls,
        vec![("t-1".to_string(), "/tmp/next-dir".to_string())]
    );
    assert_eq!(guard.reset_calls, vec!["t-1".to_string()]);
    assert!(guard.prompts.is_empty());
}

fn buffer_row_text(buf: &ratatui::buffer::Buffer, y: u16, width: u16) -> String {
    (0..width)
        .map(|x| buf[(x, y)].symbol().to_string())
        .collect()
}

#[test]
fn render_app_displays_composer_attachment_chips_above_prompt_and_offsets_cursor() {
    let mut app = App::new();
    app.set_focus(FocusedPane::Composer);
    app.composer.pending_attachments.push(ImageAttachment {
        mime_type: "image/png".to_string(),
        data_base64: "A".repeat(4 * 1024 * 4 / 3),
        label: None,
    });
    app.composer.input_buffer = "describe screenshot".to_string();
    app.composer.cursor_position = app.composer.input_buffer.len();

    let mut terminal = Terminal::new(TestBackend::new(100, 30)).unwrap();
    terminal.draw(|f| render_app(f, &app)).unwrap();

    // First verify with render_app directly (status bar is row 29, composer borders + 2 inner rows = rows 25..=28)
    let buf = terminal.backend().buffer();
    let title_row = buffer_row_text(buf, 25, 100);
    let chip_row = buffer_row_text(buf, 26, 100);
    let text_row = buffer_row_text(buf, 27, 100);
    let bottom_row = buffer_row_text(buf, 28, 100);

    assert!(
        title_row.contains('╭') && !title_row.contains(" Composer "),
        "expected Composer top border without title on row 25, got: {title_row}"
    );
    assert!(
        chip_row.contains("[img 1 · PNG"),
        "expected chip on row 26, got: {chip_row}"
    );
    assert!(
        text_row.contains("ᛇ describe screenshot"),
        "expected typed prompt with grein glyph below chip row on row 27, got: {text_row}"
    );
    assert!(
        bottom_row.contains('╰'),
        "expected Composer bottom border on row 28, got: {bottom_row}"
    );

    // Also verify render_app_mut caches composer_inner and offsets cursor y by +1
    terminal.draw(|f| render_app_mut(f, &mut app)).unwrap();
    let c_inner = app
        .interaction
        .pane_rects
        .composer_inner
        .expect("composer_inner cached");
    assert_eq!(c_inner.y, 26);
    assert_eq!(c_inner.height, 2);

    let cursor = terminal.get_cursor_position().unwrap();
    assert_eq!(cursor.y, c_inner.y + 1);
    assert_eq!(cursor.x, c_inner.x + 2 + "describe screenshot".len() as u16);

    // Worktree autocomplete popup aligns immediately above expanded Composer without covering chips
    app.worktree_panel.worktree_autocomplete_open = true;
    terminal.draw(|f| render_app(f, &app)).unwrap();
    let popup_buf = terminal.backend().buffer();
    let popup_chip_row = buffer_row_text(popup_buf, 26, 100);
    assert!(
        popup_chip_row.contains("[img 1 · PNG"),
        "autocomplete popup must not overwrite Composer chip row: {popup_chip_row}"
    );
    let popup_bottom_row = buffer_row_text(popup_buf, 24, 100);
    assert!(
        popup_bottom_row.contains('╰'),
        "expected worktree popup bottom border directly above Composer top border on row 24, got: {popup_bottom_row}"
    );
    app.worktree_panel.worktree_autocomplete_open = false;

    // Tiny terminal height gracefully falls back without panicking or hiding prompt/cursor
    let mut tiny_term = Terminal::new(TestBackend::new(80, 7)).unwrap();
    tiny_term.draw(|f| render_app_mut(f, &mut app)).unwrap();
    let tiny_inner = app
        .interaction
        .pane_rects
        .composer_inner
        .expect("tiny composer_inner");
    let tiny_cursor = tiny_term.get_cursor_position().unwrap();
    assert!(tiny_inner.contains(tiny_cursor));
}

#[test]
fn per_thread_pending_attachments_isolated_across_switch_clear_delete_and_hydrate() {
    let png_att = ImageAttachment {
        mime_type: "image/png".to_string(),
        data_base64: "AAAA".to_string(),
        label: Some("one.png".to_string()),
    };
    let jpg_att = ImageAttachment {
        mime_type: "image/jpeg".to_string(),
        data_base64: "BBBB".to_string(),
        label: Some("two.jpg".to_string()),
    };
    let webp_att = ImageAttachment {
        mime_type: "image/webp".to_string(),
        data_base64: "CCCC".to_string(),
        label: Some("three.webp".to_string()),
    };

    let mut app = App::new();
    grein_tui::runner::apply_hydrated_session(
        &mut app,
        &HydratedSession {
            active_thread_id: "t-1".to_string(),
            threads: vec![
                HydratedThread {
                    id: "t-1".to_string(),
                    title: "One".to_string(),
                    custom_name: None,
                    agent_provider: None,
                    turns: Vec::new(),
                    ..HydratedThread::default()
                },
                HydratedThread {
                    id: "t-2".to_string(),
                    title: "Two".to_string(),
                    custom_name: None,
                    agent_provider: None,
                    turns: Vec::new(),
                    ..HydratedThread::default()
                },
                HydratedThread {
                    id: "t-3".to_string(),
                    title: "Three".to_string(),
                    custom_name: None,
                    agent_provider: None,
                    turns: Vec::new(),
                    ..HydratedThread::default()
                },
            ],
        },
    );

    // Attach png on t-1, switch to t-2 -> empty
    app.composer.pending_attachments.push(png_att.clone());
    app.switch_thread("t-2");
    assert!(app.composer.pending_attachments.is_empty());

    // Attach jpg on t-2, switch back to t-1 -> png restored
    app.composer.pending_attachments.push(jpg_att.clone());
    app.switch_thread("t-1");
    assert_eq!(app.composer.pending_attachments, vec![png_att.clone()]);

    // Switch back to t-2 -> jpg restored
    app.switch_thread("t-2");
    assert_eq!(app.composer.pending_attachments, vec![jpg_att.clone()]);

    // /:clear clears both attachments and pane_selection
    app.interaction.pane_selection = Some(grein_tui::selection::PaneSelection {
        pane: grein_tui::selection::SelectionPane::Transcript,
        thread_id: Some("t-2".to_string()),
        anchor: (0, 0),
        focus: (0, 5),
        dragging: false,
        drag_moved: true,
        press_pos: None,
        cell_cols: None,
        selected_text: Some("hello".to_string()),
    });
    app.submit_composer_prompt("/:clear");
    assert!(app.composer.pending_attachments.is_empty());
    assert!(app.interaction.pane_selection.is_none());

    // Re-attach on t-2 and t-3, switch to t-1, then delete t-2 -> t-2 attachments cleaned up
    app.composer.pending_attachments.push(jpg_att);
    app.switch_thread("t-3");
    app.composer.pending_attachments.push(webp_att.clone());
    app.switch_thread("t-1");
    grein_tui::runner::apply_engine_event(
        &mut app,
        TuiEngineEvent::ThreadDeleted {
            thread_id: "t-2".to_string(),
            next_active_thread_id: "t-1".to_string(),
        },
    );
    assert!(!app
        .thread_store
        .thread_pending_attachments
        .contains_key("t-2"));
    assert_eq!(app.composer.pending_attachments, vec![png_att]);

    // Delete active t-1 with next_active = t-3 -> restores t-3's webp_att
    grein_tui::runner::apply_engine_event(
        &mut app,
        TuiEngineEvent::ThreadDeleted {
            thread_id: "t-1".to_string(),
            next_active_thread_id: "t-3".to_string(),
        },
    );
    assert_eq!(app.active_thread_id(), "t-3");
    assert_eq!(app.composer.pending_attachments, vec![webp_att]);
    assert!(!app
        .thread_store
        .thread_pending_attachments
        .contains_key("t-1"));

    // apply_hydrated_session clears both pending_attachments and thread_pending_attachments
    app.switch_thread("t-3");
    grein_tui::runner::apply_hydrated_session(
        &mut app,
        &HydratedSession {
            active_thread_id: "t-1".to_string(),
            threads: vec![HydratedThread {
                id: "t-1".to_string(),
                title: "Fresh".to_string(),
                custom_name: None,
                agent_provider: None,
                turns: Vec::new(),
                ..HydratedThread::default()
            }],
        },
    );
    assert!(app.composer.pending_attachments.is_empty());
    assert!(app.thread_store.thread_pending_attachments.is_empty());
}
