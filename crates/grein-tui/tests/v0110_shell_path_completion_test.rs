use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use grein_core::ThreadKind;
use grein_tui::app::{App, AppAction, FocusedPane};
use grein_tui::autocomplete::provider::english_dict::EnglishDictionaryProvider;
use grein_tui::autocomplete::provider::shell_path::{complete_fs_path, scan_path_executables};
use grein_tui::autocomplete::{
    AutocompleteCache, AutocompleteFactory, AutocompleteHost, BorrowedAutocompleteContext,
    CompletionMode, CompletionProvider, CompletionRequest, Suggestion, SuggestionTier,
};
use grein_tui::engine_port::{
    AgentSlashCommand, HydratedSession, HydratedThread, ThreadMeta, TuiEngineEvent,
};
use grein_tui::runner::{apply_engine_event, apply_hydrated_session, draw_frame_mut};
use ratatui::backend::TestBackend;
use ratatui::Terminal;

static ENV_LOCK: Mutex<()> = Mutex::new(());

struct EnvRestoreGuard {
    saved: Vec<(&'static str, Option<std::ffi::OsString>)>,
}

impl EnvRestoreGuard {
    fn set(vars: &[(&'static str, &Path)]) -> Self {
        let mut saved = Vec::with_capacity(vars.len());
        for &(key, val) in vars {
            saved.push((key, std::env::var_os(key)));
            std::env::set_var(key, val);
        }
        Self { saved }
    }
}

impl Drop for EnvRestoreGuard {
    fn drop(&mut self) {
        for (key, prev) in self.saved.drain(..).rev() {
            match prev {
                Some(v) => std::env::set_var(key, v),
                None => std::env::remove_var(key),
            }
        }
    }
}

struct TempDirGuard {
    path: PathBuf,
}

impl TempDirGuard {
    fn new(prefix: &str) -> Self {
        let unique = format!(
            "grein-v0110-{prefix}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        );
        let path = std::env::temp_dir().join(unique);
        fs::create_dir_all(&path).unwrap();
        Self { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

#[cfg(unix)]
fn write_executable(dir: &Path, name: &str) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let file_path = dir.join(name);
    fs::write(&file_path, "#!/bin/sh\nexit 0\n").unwrap();
    let mut perms = fs::metadata(&file_path).unwrap().permissions();
    perms.set_mode(0o755);
    fs::set_permissions(&file_path, perms).unwrap();
    file_path
}

#[cfg(not(unix))]
fn write_executable(dir: &Path, name: &str) -> PathBuf {
    let file_path = dir.join(name);
    fs::write(&file_path, "echo ok\n").unwrap();
    file_path
}

fn write_plain_file(dir: &Path, name: &str) -> PathBuf {
    let file_path = dir.join(name);
    fs::write(&file_path, "data\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut perms = fs::metadata(&file_path).unwrap().permissions();
        perms.set_mode(0o644);
        fs::set_permissions(&file_path, perms).unwrap();
    }
    file_path
}

fn key(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::NONE)
}

fn type_str(app: &mut App, text: &str) {
    for ch in text.chars() {
        app.handle_key_event(key(KeyCode::Char(ch)));
    }
}

fn render_screen(terminal: &Terminal<TestBackend>) -> String {
    let buf = terminal.backend().buffer();
    let mut out = String::new();
    for y in 0..buf.area.height {
        for x in 0..buf.area.width {
            out.push_str(buf[(x, y)].symbol());
        }
        out.push('\n');
    }
    out
}

fn setup_app_with_cwd(cwd: &Path) -> App {
    let mut app = App::new();
    apply_hydrated_session(
        &mut app,
        &HydratedSession {
            active_thread_id: "t-1".to_string(),
            threads: vec![HydratedThread {
                id: "t-1".to_string(),
                title: "Main".to_string(),
                custom_name: None,
                agent_provider: Some("agy".to_string()),
                turns: Vec::new(),
                ..HydratedThread::default()
            }],
        },
    );
    apply_engine_event(
        &mut app,
        TuiEngineEvent::ThreadMetadataUpdated {
            meta: vec![ThreadMeta {
                thread_id: "t-1".to_string(),
                kind: ThreadKind::Agent,
                cwd: Some(cwd.to_string_lossy().into_owned()),
                agent_provider: Some("agy".to_string()),
                ..ThreadMeta::default()
            }],
        },
    );
    app.set_focus(FocusedPane::Composer);
    app.pending_actions.clear();
    app
}

#[test]
fn host_dispatches_custom_providers_strictly_by_completion_mode() {
    struct ModeTaggedProvider {
        id: &'static str,
        supported: CompletionMode,
        reply: &'static str,
    }

    impl CompletionProvider for ModeTaggedProvider {
        fn id(&self) -> &'static str {
            self.id
        }

        fn supports(&self, mode: CompletionMode) -> bool {
            self.supported == mode
        }

        fn complete(&self, req: &CompletionRequest<'_>, matches: &mut Vec<Suggestion>) {
            if let Some(rem) = self.reply.strip_prefix(req.prefix) {
                matches.push(Suggestion {
                    full_text: self.reply.to_string(),
                    insert_suffix: rem.to_string(),
                    tier: SuggestionTier::SlashOrWorkspace,
                    is_full_line: false,
                });
            }
        }
    }

    let host = AutocompleteHost::new(vec![
        Arc::new(ModeTaggedProvider {
            id: "llm",
            supported: CompletionMode::LlmPlusShell,
            reply: "alpha_llm",
        }),
        Arc::new(ModeTaggedProvider {
            id: "shell",
            supported: CompletionMode::Shell,
            reply: "alpha_shell",
        }),
        Arc::new(ModeTaggedProvider {
            id: "grein",
            supported: CompletionMode::GreinCommand,
            reply: "alpha_grein",
        }),
    ]);

    let ctx = BorrowedAutocompleteContext::default();
    let llm = host
        .complete(CompletionMode::LlmPlusShell, "alp", 3, ctx)
        .expect("llm match");
    assert_eq!(
        llm.matches
            .iter()
            .map(|m| m.full_text.as_str())
            .collect::<Vec<_>>(),
        vec!["alpha_llm"]
    );

    let shell = host
        .complete(CompletionMode::Shell, "alp", 3, ctx)
        .expect("shell match");
    assert_eq!(
        shell
            .matches
            .iter()
            .map(|m| m.full_text.as_str())
            .collect::<Vec<_>>(),
        vec!["alpha_shell"]
    );

    let grein = host
        .complete(CompletionMode::GreinCommand, "alp", 3, ctx)
        .expect("grein match");
    assert_eq!(
        grein
            .matches
            .iter()
            .map(|m| m.full_text.as_str())
            .collect::<Vec<_>>(),
        vec!["alpha_grein"]
    );
}

#[test]
fn shell_path_command_completion_and_floating_popup_render_in_composer() {
    let _guard = ENV_LOCK.lock().unwrap();
    let temp = TempDirGuard::new("path-cmds");
    let bin_dir = temp.path().join("bin");
    let cwd_dir = temp.path().join("work");
    fs::create_dir_all(&bin_dir).unwrap();
    fs::create_dir_all(&cwd_dir).unwrap();

    write_executable(&bin_dir, "grein_custom_cat");
    write_executable(&bin_dir, "grein_custom_ls");
    write_plain_file(&bin_dir, "grein_custom_nonexec");

    let _env = EnvRestoreGuard::set(&[("PATH", &bin_dir), ("HOME", temp.path())]);

    let scanned = scan_path_executables(Some(bin_dir.as_os_str()));
    assert!(scanned
        .iter()
        .any(|e| e.name == "grein_custom_cat" && !e.is_builtin));
    assert!(scanned.iter().any(|e| e.name == "echo" && e.is_builtin));
    assert!(!scanned.iter().any(|e| e.name == "grein_custom_nonexec"));

    let mut app = setup_app_with_cwd(&cwd_dir);
    type_str(&mut app, "!grein_custom_c");

    let ac = app
        .composer
        .composer_completion
        .as_ref()
        .expect("shell command ghost completion");
    assert_eq!(ac.active().unwrap().full_text, "!grein_custom_cat");
    assert_eq!(ac.active().unwrap().insert_suffix, "at");

    let popup = app.slash_popup_candidates();
    assert_eq!(popup.len(), 1);
    assert_eq!(popup[0].command, "!grein_custom_cat");
    assert_eq!(popup[0].arg_hint, "cmd");

    let mut terminal = Terminal::new(TestBackend::new(100, 24)).unwrap();
    draw_frame_mut(&mut terminal, &mut app).unwrap();
    let screen = render_screen(&terminal);
    assert!(screen.contains("Shell"), "{screen}");
    assert!(screen.contains("!grein_custom_cat"), "{screen}");
    assert!(screen.contains("cmd"), "{screen}");

    app.handle_key_event(key(KeyCode::Tab));
    assert_eq!(app.composer_input(), "!grein_custom_cat");

    app.pending_actions.clear();
    app.handle_key_event(key(KeyCode::Enter));
    assert!(app.composer_input().is_empty());
    assert_eq!(
        app.pending_actions.pop_front(),
        Some(AppAction::RunShell {
            thread_id: "t-1".to_string(),
            command: "grein_custom_cat".to_string(),
        })
    );
}

#[test]
fn shell_path_tilde_dot_abs_relative_drilldown_and_dotfile_hiding() {
    let _guard = ENV_LOCK.lock().unwrap();
    let temp = TempDirGuard::new("fs-paths");
    let home_dir = temp.path().join("home");
    let proj_dir = home_dir.join("projects");
    let nested_dir = proj_dir.join("grein-nested");
    let cwd_dir = temp.path().join("cwd");
    let cwd_sub = cwd_dir.join("crates");
    let parent_sibling = temp.path().join("sibling-repo");

    fs::create_dir_all(&nested_dir).unwrap();
    fs::create_dir_all(&cwd_sub).unwrap();
    fs::create_dir_all(&parent_sibling).unwrap();
    write_plain_file(&home_dir, ".secret_rc");
    write_plain_file(&proj_dir, "alpha.txt");
    write_plain_file(&nested_dir, "inside.rs");
    write_plain_file(&cwd_dir, "Cargo.toml");
    write_plain_file(&cwd_dir, ".env");
    write_plain_file(&cwd_sub, "lib.rs");

    let bin_dir = temp.path().join("bin");
    fs::create_dir_all(&bin_dir).unwrap();
    write_executable(&bin_dir, "cat");
    write_executable(&bin_dir, "head");

    let _env = EnvRestoreGuard::set(&[("PATH", &bin_dir), ("HOME", &home_dir)]);

    // Unit-level checks for ~/, ./, ../, /, relative, and hidden dotfiles
    let tilde_entries = complete_fs_path("~/pro", Some(&cwd_dir), Some(&home_dir), 12);
    assert_eq!(tilde_entries[0].full_text, "~/projects/");
    assert_eq!(tilde_entries[0].insert_suffix, "jects/");
    assert!(tilde_entries[0].is_dir);

    let root_tilde = complete_fs_path("~/", Some(&cwd_dir), Some(&home_dir), 12);
    assert!(!root_tilde
        .iter()
        .any(|e| e.full_text.contains(".secret_rc")));
    let dot_tilde = complete_fs_path("~/.sec", Some(&cwd_dir), Some(&home_dir), 12);
    assert_eq!(dot_tilde[0].full_text, "~/.secret_rc");

    let dot_cwd = complete_fs_path("./cra", Some(&cwd_dir), Some(&home_dir), 12);
    assert_eq!(dot_cwd[0].full_text, "./crates/");

    let parent_cwd = complete_fs_path("../sib", Some(&cwd_dir), Some(&home_dir), 12);
    assert_eq!(parent_cwd[0].full_text, "../sibling-repo/");

    let rel_cwd = complete_fs_path("Car", Some(&cwd_dir), Some(&home_dir), 12);
    assert_eq!(rel_cwd[0].full_text, "Cargo.toml");

    let abs_prefix = format!("{}/", proj_dir.display());
    let abs_match = complete_fs_path(
        &format!("{}al", abs_prefix),
        Some(&cwd_dir),
        Some(&home_dir),
        12,
    );
    assert_eq!(abs_match[0].full_text, format!("{}alpha.txt", abs_prefix));

    // App Composer drill-down on !cat ~/pro -> Tab -> ~/projects/ -> Tab -> ~/projects/grein-nested/
    let mut app = setup_app_with_cwd(&cwd_dir);
    type_str(&mut app, "!cat ~/pro");
    let first_popup = app.slash_popup_candidates();
    assert_eq!(first_popup[0].command, "~/projects/");
    assert_eq!(first_popup[0].arg_hint, "dir");

    app.handle_key_event(key(KeyCode::Tab));
    assert_eq!(app.composer_input(), "!cat ~/projects/");

    let nested_popup = app.slash_popup_candidates();
    assert!(nested_popup
        .iter()
        .any(|c| c.command == "~/projects/grein-nested/"));
    assert!(nested_popup
        .iter()
        .any(|c| c.command == "~/projects/alpha.txt"));
    assert_eq!(nested_popup[0].command, "~/projects/grein-nested/");

    app.handle_key_event(key(KeyCode::Tab));
    assert_eq!(app.composer_input(), "!cat ~/projects/grein-nested/");

    let leaf_popup = app.slash_popup_candidates();
    assert_eq!(leaf_popup[0].command, "~/projects/grein-nested/inside.rs");
    assert_eq!(leaf_popup[0].arg_hint, "file");

    app.handle_key_event(key(KeyCode::Tab));
    assert_eq!(
        app.composer_input(),
        "!cat ~/projects/grein-nested/inside.rs"
    );

    app.pending_actions.clear();
    app.handle_key_event(key(KeyCode::Enter));
    assert_eq!(
        app.pending_actions.pop_front(),
        Some(AppAction::RunShell {
            thread_id: "t-1".to_string(),
            command: "cat ~/projects/grein-nested/inside.rs".to_string(),
        })
    );
}

#[test]
fn agent_prompt_tilde_path_slash_priority_binary_dict_and_cache() {
    let _guard = ENV_LOCK.lock().unwrap();
    let temp = TempDirGuard::new("agent-and-cache");
    let home_dir = temp.path().join("home");
    let proj_dir = home_dir.join("projects");
    let cwd_dir = temp.path().join("cwd");
    fs::create_dir_all(&proj_dir).unwrap();
    fs::create_dir_all(&cwd_dir).unwrap();
    write_plain_file(&proj_dir, "spec.md");

    let _env = EnvRestoreGuard::set(&[("HOME", &home_dir), ("PATH", temp.path())]);

    let mut app = setup_app_with_cwd(&cwd_dir);
    apply_engine_event(
        &mut app,
        TuiEngineEvent::AgentCommandsUpdated {
            thread_id: "t-1".to_string(),
            commands: vec![AgentSlashCommand {
                name: "review".to_string(),
                description: "Review git diff".to_string(),
                arg_hint: None,
            }],
        },
    );

    // Normal Agent prompt ~/... completion + Tab drill-down
    type_str(&mut app, "inspect ~/pro");
    let ac = app
        .composer
        .composer_completion
        .as_ref()
        .expect("agent tilde match");
    assert_eq!(ac.active().unwrap().full_text, "~/projects/");
    app.handle_key_event(key(KeyCode::Tab));
    assert_eq!(app.composer_input(), "inspect ~/projects/");
    app.handle_key_event(key(KeyCode::Tab));
    assert_eq!(app.composer_input(), "inspect ~/projects/spec.md");

    // Bare / suggests ONLY ACP commands (/review), NOT Grein's /:clear or /:resume
    app.composer.input_buffer.clear();
    app.composer.cursor_position = 0;
    type_str(&mut app, "/");
    let slash_cmds: Vec<String> = app
        .composer
        .composer_completion
        .as_ref()
        .unwrap()
        .matches
        .iter()
        .map(|m| m.full_text.clone())
        .collect();
    assert_eq!(slash_cmds, vec!["/review".to_string()]);

    // /:cl and /:res suggest Grein's /:clear and /:resume (and never ACP /review)
    app.composer.input_buffer.clear();
    app.composer.cursor_position = 0;
    type_str(&mut app, "/:cl");
    let colon_cl: Vec<String> = app
        .composer
        .composer_completion
        .as_ref()
        .unwrap()
        .matches
        .iter()
        .map(|m| m.full_text.clone())
        .collect();
    assert!(colon_cl.contains(&"/:clear".to_string()));
    assert!(!colon_cl.contains(&"/review".to_string()));
    app.composer.input_buffer.clear();
    app.composer.cursor_position = 0;
    type_str(&mut app, "/:res");
    let colon_res: Vec<String> = app
        .composer
        .composer_completion
        .as_ref()
        .unwrap()
        .matches
        .iter()
        .map(|m| m.full_text.clone())
        .collect();
    assert!(colon_res.contains(&"/:resume".to_string()));
    app.composer.input_buffer = "/".to_string();
    app.composer.cursor_position = 1;

    // Popup candidate list is cached across repeated calls for identical input
    let before_popup_computes = app.composer.autocomplete_cache.popup_compute_count();
    let first_popup = app.slash_popup_candidates();
    let after_first_compute = app.composer.autocomplete_cache.popup_compute_count();
    assert_eq!(after_first_compute, before_popup_computes + 1);
    let second_popup = app.slash_popup_candidates();
    let third_popup = app.slash_popup_candidates();
    assert_eq!(first_popup, second_popup);
    assert_eq!(first_popup, third_popup);
    assert_eq!(
        app.composer.autocomplete_cache.popup_compute_count(),
        after_first_compute
    );

    // EnglishDictionaryProvider binary search works cleanly via partition_point
    let dict = EnglishDictionaryProvider;
    let mut dict_matches = Vec::new();
    let req = CompletionRequest {
        mode: CompletionMode::LlmPlusShell,
        input: "archit",
        cursor_byte: 6,
        token_start: 0,
        token_end: 6,
        prefix: "archit",
        before_cursor: "archit",
        is_first_token: true,
        cwd: None,
        home: None,
        path_env: None,
        slash_commands: &[],
        command_arg_candidates: &[],
        workspace_files: &[],
        git_branches: &[],
        transcript_tokens: &[],
        recent_prompts: &[],
        history_words: &[],
    };
    dict.complete(&req, &mut dict_matches);
    assert!(dict_matches.iter().any(|m| m.full_text == "architecture"));

    // AutocompleteCache avoids re-scanning unchanged transcripts while typing
    let mut cache = AutocompleteCache::default();
    let transcript = "## Agent\nInspect `my_unique_symbol` and `another_symbol_name`.\n";
    let first = cache.transcript_tokens("t-1", transcript);
    assert!(first.contains(&"my_unique_symbol".to_string()));
    assert_eq!(cache.transcript_scan_count(), 1);
    let second = cache.transcript_tokens("t-1", transcript);
    assert_eq!(first, second);
    assert_eq!(cache.transcript_scan_count(), 1);

    // And inside App typing loop
    app.composer.input_buffer.clear();
    app.composer.cursor_position = 0;
    app.thread_store.active_transcript_md = transcript.to_string();
    let base_scans = app.composer.autocomplete_cache.transcript_scan_count();
    type_str(&mut app, "my_un");
    assert_eq!(
        app.composer.autocomplete_cache.transcript_scan_count(),
        base_scans + 1
    );
    type_str(&mut app, "ique");
    assert_eq!(
        app.composer.autocomplete_cache.transcript_scan_count(),
        base_scans + 1
    );

    // Silence unused imports if any feature cfg omits them
    let _ = HashMap::<String, String>::new();
    let _ = AutocompleteFactory::default_host();
}
