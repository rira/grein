mod dispatch;
mod dispatch_loop;
mod dispatch_clipboard;
mod dispatch_prefs;
mod dispatch_workspace;
mod engine_events;
pub mod key_inspector;
mod local_events;
pub mod reconnect;
pub(crate) mod split_pty;
mod transcript_sync;
mod tree_order;

pub use engine_events::{apply_hydrated_session, apply_engine_event};
pub use reconnect::{handle_daemon_disconnected, handle_daemon_reconnected};
pub use key_inspector::{run_key_inspector, KeyInspectorOptions};
pub use transcript_sync::{collect_turns, now_epoch_ms, render_node, sync_thread_blocks_md};
pub use tree_order::{
    compute_ordered_thread_entries, compute_ordered_thread_entries_with_folds,
    compute_ordered_thread_indices, rebuild_tree_nodes, FoldedThreadEntry, OrderedThreadEntry,
};

use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use crossterm::event::{Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use ratatui::backend::Backend;
use ratatui::Terminal;
use tokio::sync::mpsc;

use crate::app::{
    App, AppAction, FocusedPane, TreeAction, TuiError, TuiExitReason, TuiServices,
};
use crate::engine_port::{
    PreferencesPort, TuiEngineEvent, TuiEnginePort, UserPreferencesSnapshot,
};
use crate::terminal::{
    TerminalAdapter, TerminalEnv, TerminalSessionHost, TerminalSessionOptions,
};

use dispatch::RunnerLocalEvent;
use dispatch_loop::{
    drain_pending_actions, handle_streamed_engine_event, RunnerDispatchPorts, RunnerDispatchState,
};
use local_events::{apply_runner_error, process_runner_local_event, process_streamed_engine_event};

pub type MouseCaptureCallback = Arc<dyn Fn(bool) -> io::Result<()> + Send + Sync>;

struct EnginePreferencesBridge(Arc<dyn TuiEnginePort>);

#[async_trait::async_trait]
impl PreferencesPort for EnginePreferencesBridge {
    async fn load_preferences(&self) -> io::Result<UserPreferencesSnapshot> {
        self.0.load_preferences().await
    }

    async fn save_theme_preference(&self, theme: &str) -> io::Result<()> {
        self.0.save_theme_preference(theme).await
    }

    async fn save_theme_color_override(
        &self,
        token: &str,
        value: Option<&str>,
    ) -> io::Result<()> {
        self.0.save_theme_color_override(token, value).await
    }

    async fn save_keybinding_preference(&self, action: &str, binding: &str) -> io::Result<()> {
        self.0.save_keybinding_preference(action, binding).await
    }

    async fn remove_keybinding_preference(&self, action: &str) -> io::Result<()> {
        self.0.remove_keybinding_preference(action).await
    }

    async fn save_ui_pref(&self, key: &str, value: &str) -> io::Result<()> {
        self.0.save_ui_preference(key, value).await
    }
}

pub struct TerminalGuard {
    _host: TerminalSessionHost,
}

impl TerminalGuard {
    pub fn new() -> io::Result<Self> {
        let env = TerminalEnv::from_env();
        let adapter = crate::terminal::providers::default_adapter(&env);
        Self::with_adapter(adapter, TerminalSessionOptions::default())
    }

    pub fn with_adapter(
        adapter: Arc<dyn TerminalAdapter>,
        opts: TerminalSessionOptions,
    ) -> io::Result<Self> {
        let env = TerminalEnv::from_env();
        let host = TerminalSessionHost::new(adapter, env, opts)?;
        Ok(Self { _host: host })
    }
}

pub fn draw_frame<B: Backend>(terminal: &mut Terminal<B>, app: &App) -> io::Result<()> {
    terminal.draw(|frame| crate::render::render(frame, app))?;
    Ok(())
}

pub fn draw_frame_mut<B: Backend>(terminal: &mut Terminal<B>, app: &mut App) -> io::Result<()> {
    terminal.draw(|frame| crate::render::render_mut(frame, app))?;
    Ok(())
}

pub fn is_ignored_terminal_event(event: &Event) -> bool {
    matches!(event, Event::Key(key) if key.kind == KeyEventKind::Release)
}

pub fn handle_event(app: &mut App, event: Event) -> io::Result<bool> {
    match event {
        Event::Key(key) if key.kind == KeyEventKind::Release => {}
        Event::Key(key) => {
            let _ = handle_key_event(app, key);
        }
        Event::Paste(text) => {
            let _ = app.handle_paste_event(&text);
        }
        Event::Mouse(mouse) => {
            let _ = app.handle_mouse_event(mouse);
        }
        Event::Resize(w, h) => {
            app.interaction.last_frame_area = Some(ratatui::layout::Rect::new(0, 0, w, h));
            app.split.rendered_panes.clear();
            app.clear_pane_selection();
            app.maybe_queue_terminal_resize();
        }
        Event::FocusGained => {
            app.interaction.terminal_focused = true;
            let active_id = app.thread_store.active_thread_id.clone();
            app.clear_unread_badge(&active_id);
        }
        Event::FocusLost => {
            app.interaction.terminal_focused = false;
        }
    }
    Ok(app.should_quit())
}

pub fn handle_key_event(app: &mut App, key: KeyEvent) -> Result<Option<TreeAction>, TuiError> {
    if key.kind == KeyEventKind::Release {
        return Ok(None);
    }
    let was_composer = app.focused_pane() == FocusedPane::Composer
        || app.focus() == FocusedPane::Composer
        || app.active_focus() == FocusedPane::Composer;
    let is_enter = key.code == KeyCode::Enter
        && !key
            .modifiers
            .intersects(KeyModifiers::SHIFT | KeyModifiers::CONTROL | KeyModifiers::ALT);
    if was_composer && is_enter {
        app.composer.last_submitted_prompt = None;
    }
    app.handle_key_event(key);
    if key.code == KeyCode::Enter && app.focused_pane() == FocusedPane::Tree {
        if let Some(idx) = app.thread_store.tree.selected_index() {
            if let Some(crate::ui::tree::TreeNode::Anchor(anchor)) = app.thread_store.tree.nodes.get(idx) {
                return Ok(Some(TreeAction::ActivateAnchor(anchor.id.clone())));
            }
        }
    }
    Ok(None)
}

fn spawn_key_reader(
    stop: Arc<AtomicBool>,
    tx: mpsc::UnboundedSender<Event>,
    initial_bytes: Vec<u8>,
) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        let Ok(mut reader) = crate::terminal_decoder::UnixRawInputReader::new() else {
            return;
        };
        if !initial_bytes.is_empty() {
            reader.push_initial_bytes(&initial_bytes);
        }
        while !stop.load(Ordering::Relaxed) {
            match reader.read_next(Duration::from_millis(25)) {
                Ok(Some(decoded)) => {
                    if tx.send(decoded.event).is_err() {
                        break;
                    }
                }
                Ok(None) => {}
                Err(_) => break,
            }
        }
    })
}

pub async fn run_with_engine<B: Backend>(
    terminal: &mut Terminal<B>,
    app: App,
    engine: Arc<dyn TuiEnginePort>,
) -> io::Result<()> {
    run_with_engine_with_initial_bytes(terminal, app, engine, Vec::new()).await
}

pub async fn run_with_engine_with_initial_bytes<B: Backend>(
    terminal: &mut Terminal<B>,
    app: App,
    engine: Arc<dyn TuiEnginePort>,
    initial_bytes: Vec<u8>,
) -> io::Result<()> {
    run_with_engine_with_initial_bytes_exit(terminal, app, engine, initial_bytes)
        .await
        .map(|_| ())
}

pub async fn run_with_engine_with_initial_bytes_exit<B: Backend>(
    terminal: &mut Terminal<B>,
    app: App,
    engine: Arc<dyn TuiEnginePort>,
    initial_bytes: Vec<u8>,
) -> io::Result<TuiExitReason> {
    run_with_engine_with_initial_bytes_and_mouse_exit(terminal, app, engine, initial_bytes, None)
        .await
}

pub async fn run_with_engine_with_initial_bytes_and_mouse_exit<B: Backend>(
    terminal: &mut Terminal<B>,
    app: App,
    engine: Arc<dyn TuiEnginePort>,
    initial_bytes: Vec<u8>,
    mouse_capture: Option<MouseCaptureCallback>,
) -> io::Result<TuiExitReason> {
    let stop = Arc::new(AtomicBool::new(false));
    let (key_tx, key_rx) = mpsc::unbounded_channel::<Event>();
    let reader = spawn_key_reader(Arc::clone(&stop), key_tx, initial_bytes);
    let result =
        run_with_engine_events_with_mouse_exit(terminal, app, engine, key_rx, mouse_capture).await;
    stop.store(true, Ordering::Relaxed);
    let _ = reader.join();
    result
}

pub async fn run_with_engine_events_and_services<B: Backend>(
    terminal: &mut Terminal<B>,
    mut app: App,
    engine: Arc<dyn TuiEnginePort>,
    services: TuiServices,
    key_rx: mpsc::UnboundedReceiver<Event>,
) -> io::Result<()> {
    app.services = services;
    run_with_engine_events(terminal, app, engine, key_rx).await
}

pub async fn run_with_engine_events<B: Backend>(
    terminal: &mut Terminal<B>,
    app: App,
    engine: Arc<dyn TuiEnginePort>,
    key_rx: mpsc::UnboundedReceiver<Event>,
) -> io::Result<()> {
    run_with_engine_events_exit(terminal, app, engine, key_rx)
        .await
        .map(|_| ())
}

fn maybe_queue_active_agent_options(app: &mut App, state: &mut RunnerDispatchState) {
    let tid = app.thread_store.active_thread_id.clone();
    if tid.is_empty()
        || !app.thread_store.threads.iter().any(|t| t.id == tid)
        || app.is_terminal_thread(&tid)
        || app.is_group_thread(&tid)
        || app.thread_store.thread_commands.contains_key(&tid)
        || !state.requested_agent_options.insert(tid.clone())
    {
        return;
    }
    if !app
        .pending_actions
        .iter()
        .any(|a| matches!(a, AppAction::FetchAgentOptions { thread_id } if thread_id == &tid))
    {
        app.pending_actions
            .push_back(AppAction::FetchAgentOptions { thread_id: tid });
    }
}

pub async fn run_with_engine_events_exit<B: Backend>(
    terminal: &mut Terminal<B>,
    app: App,
    engine: Arc<dyn TuiEnginePort>,
    key_rx: mpsc::UnboundedReceiver<Event>,
) -> io::Result<TuiExitReason> {
    run_with_engine_events_with_mouse_exit(terminal, app, engine, key_rx, None).await
}

pub async fn run_with_engine_events_with_mouse_exit<B: Backend>(
    terminal: &mut Terminal<B>,
    mut app: App,
    engine: Arc<dyn TuiEnginePort>,
    mut key_rx: mpsc::UnboundedReceiver<Event>,
    mouse_capture: Option<MouseCaptureCallback>,
) -> io::Result<TuiExitReason> {
    app.ui_prefs.sandbox_mode = app.services.sandbox_mode;
    app.attached_to_daemon = app.services.attached_to_daemon;
    app.ui_prefs.async_clipboard = true;
    let mut engine_events = engine.subscribe_events().await?;
    let session = engine.hydrate_session().await?;
    apply_hydrated_session(&mut app, &session);
    app.apply_startup_service_notices();
    let prefs_port: Arc<dyn PreferencesPort> = if app.services.has_custom_preferences() {
        Arc::clone(&app.services.preferences)
    } else {
        Arc::new(EnginePreferencesBridge(Arc::clone(&engine)))
    };
    let mut loaded_prefs = None;
    match engine.load_preferences().await {
        Ok(mut prefs) => {
            if app.services.has_custom_preferences() {
                if let Ok(svc_prefs) = app.services.preferences.load_preferences().await {
                    if svc_prefs.theme.is_some() {
                        prefs.theme = svc_prefs.theme;
                    }
                    prefs.theme_overrides.extend(svc_prefs.theme_overrides);
                    prefs.keybindings.extend(svc_prefs.keybindings);
                    prefs.ui.extend(svc_prefs.ui);
                }
            }
            app.apply_preferences(&prefs);
            loaded_prefs = Some(prefs);
        }
        Err(err) => {
            app.interaction.status_notice = Some(format!("Preferences load failed: {err}"));
        }
    }
    if let Some(ref repo) = app.services.preference_repo {
        if let Ok(vis) = repo.chrome_visibility() {
            app.ui_prefs.chrome_visibility = vis;
        }
        if let Ok(profile) = repo.keymap_profile() {
            app.ui_prefs.keymap_profile = profile;
            if app.ui_prefs.keymap_profile.is_some() {
                let mut km = crate::keymap::Keymap::from_provider(
                    &*crate::keymap::resolve_provider(app.ui_prefs.keymap_profile.as_deref()),
                );
                if let Some(ref prefs) = loaded_prefs {
                    for (action_name, spec) in &prefs.keybindings {
                        if let Some(action) = crate::keymap::BindableAction::from_str(action_name) {
                            let _ = km.bind(action, spec);
                        }
                    }
                }
                app.ui_prefs.keymap = km;
            }
        }
        if let Ok(interactive) = repo.bang_interactive_shell() {
            app.ui_prefs.bang_interactive_shell = interactive;
        }
        if loaded_prefs
            .as_ref()
            .is_none_or(|p| !p.ui.contains_key("mouse_capture"))
        {
            if let Ok(ui) = repo.ui_prefs() {
                if let Some(val) = ui.get("mouse_capture") {
                    match val.trim().to_ascii_lowercase().as_str() {
                        "true" | "1" | "yes" | "on" => app.ui_prefs.mouse_capture = true,
                        "false" | "0" | "no" | "off" => app.ui_prefs.mouse_capture = false,
                        _ => {}
                    }
                }
            }
        }
    }
    if !app.ui_prefs.mouse_capture {
        app.pending_actions
            .push_back(AppAction::SetMouseCapture(false));
    }
    let startup_meta_populated = !app.thread_store.thread_meta.is_empty();
    if !startup_meta_populated {
        match engine.thread_metadata().await {
            Ok(meta) => {
                if !meta.is_empty() {
                    apply_engine_event(&mut app, TuiEngineEvent::ThreadMetadataUpdated { meta });
                }
            }
            Err(err) => {
                app.interaction.status_notice = Some(format!("Metadata sync failed: {err}"));
            }
        }
    }
    match engine.list_agent_providers().await {
        Ok(providers) => {
            app.set_agent_providers(providers);
        }
        Err(err) => {
            app.interaction.status_notice = Some(format!("Agent providers sync failed: {err}"));
        }
    }
    if let Ok(profiles) = engine.list_profiles().await {
        if !profiles.is_empty() {
            app.set_profiles(profiles);
        }
    }

    let (local_ev_tx, mut local_ev_rx) = mpsc::unbounded_channel::<RunnerLocalEvent>();
    if startup_meta_populated {
        let meta_engine = Arc::clone(&engine);
        let meta_tx = local_ev_tx.clone();
        tokio::spawn(async move {
            dispatch::poll_metadata_to_local(meta_engine.as_ref(), &meta_tx).await;
        });
    }
    let (err_tx, mut err_rx) = mpsc::unbounded_channel::<(Option<String>, String)>();
    let (pty_write_tx, mut pty_write_rx) = mpsc::unbounded_channel::<(String, Vec<u8>)>();
    let pty_engine = Arc::clone(&engine);
    let pty_local_ev_tx = local_ev_tx.clone();
    let pty_writer_handle = tokio::spawn(async move {
        let mut queue: std::collections::VecDeque<(String, Vec<u8>)> =
            std::collections::VecDeque::new();
        loop {
            if queue.is_empty() {
                match pty_write_rx.recv().await {
                    Some(item) => queue.push_back(item),
                    None => break,
                }
            }
            while queue.len() < 128 {
                match pty_write_rx.try_recv() {
                    Ok(item) => queue.push_back(item),
                    Err(_) => break,
                }
            }
            let Some((thread_id, mut bytes)) = queue.pop_front() else {
                continue;
            };
            // Preserve per-keystroke write boundaries for interactive/short bursts;
            // coalesce only under deep backlog (>24 queued writes) for the same thread.
            if queue.len() >= 24 {
                while let Some((next_tid, _)) = queue.front() {
                    if next_tid != &thread_id {
                        break;
                    }
                    if let Some((_, next_bytes)) = queue.pop_front() {
                        bytes.extend_from_slice(&next_bytes);
                    }
                }
            }
            if let Err(err) = pty_engine.pty_write(&thread_id, bytes).await {
                let _ = pty_local_ev_tx.send(RunnerLocalEvent::StatusNotice(format!(
                    "Terminal input failed: {err}"
                )));
            }
        }
    });
    let mut dispatch_state = RunnerDispatchState::default();
    while let Ok(event) = engine_events.try_recv() {
        handle_streamed_engine_event(
            &mut app,
            event,
            &mut dispatch_state.pending_local_merges,
        );
    }
    let initial_cwd = app.effective_thread_cwd(&app.thread_store.active_thread_id);
    app.composer.last_autocomplete_cwd = initial_cwd.clone();
    if !app
        .pending_actions
        .iter()
        .any(|a| matches!(a, AppAction::FetchAutocompleteContext { .. }))
    {
        app.pending_actions
            .push_back(AppAction::FetchAutocompleteContext { cwd: initial_cwd });
    }
    let mut tick = tokio::time::interval(Duration::from_millis(50));
    let dispatch_ports = RunnerDispatchPorts {
        engine: Arc::clone(&engine),
        preferences: Arc::clone(&prefs_port),
        local_ev_tx: local_ev_tx.clone(),
        err_tx: err_tx.clone(),
        pty_write_tx: pty_write_tx.clone(),
        mouse_capture,
    };
    maybe_queue_active_agent_options(&mut app, &mut dispatch_state);
    drain_pending_actions(&mut app, &dispatch_ports, &mut dispatch_state);

    let mut needs_redraw = true;
    loop {
        if needs_redraw {
            draw_frame_mut(terminal, &mut app)?;
            needs_redraw = false;
        }
        maybe_queue_active_agent_options(&mut app, &mut dispatch_state);
        drain_pending_actions(&mut app, &dispatch_ports, &mut dispatch_state);
        if app.should_quit() {
            break;
        }

        let paste_gated = dispatch_state.paste_deadline.is_some();
        tokio::select! {
            ev_opt = key_rx.recv(), if !paste_gated => {
                let Some(ev) = ev_opt else {
                    break;
                };
                if !is_ignored_terminal_event(&ev) {
                    handle_event(&mut app, ev)?;
                    needs_redraw = true;
                    maybe_queue_active_agent_options(&mut app, &mut dispatch_state);
                    drain_pending_actions(&mut app, &dispatch_ports, &mut dispatch_state);
                }
                if !app.should_quit() && dispatch_state.paste_deadline.is_none() {
                    for _ in 0..64 {
                        match key_rx.try_recv() {
                            Ok(next_ev) => {
                                if !is_ignored_terminal_event(&next_ev) {
                                    handle_event(&mut app, next_ev)?;
                                    needs_redraw = true;
                                    maybe_queue_active_agent_options(&mut app, &mut dispatch_state);
                                    drain_pending_actions(&mut app, &dispatch_ports, &mut dispatch_state);
                                    if app.should_quit() || dispatch_state.paste_deadline.is_some() {
                                        break;
                                    }
                                }
                            }
                            Err(_) => break,
                        }
                    }
                }
            }
            _ = async {
                if let Some(deadline) = dispatch_state.paste_deadline {
                    tokio::time::sleep_until(deadline).await;
                }
            }, if paste_gated => {
                dispatch_state.paste_deadline = None;
            }
            Some(event) = engine_events.recv() => {
                process_streamed_engine_event(&mut app, event, &mut dispatch_state);
                for _ in 0..128 {
                    match engine_events.try_recv() {
                        Ok(next_ev) => process_streamed_engine_event(&mut app, next_ev, &mut dispatch_state),
                        Err(_) => break,
                    }
                }
                needs_redraw = true;
                maybe_queue_active_agent_options(&mut app, &mut dispatch_state);
                drain_pending_actions(&mut app, &dispatch_ports, &mut dispatch_state);
            }
            Some(local_event) = local_ev_rx.recv() => {
                process_runner_local_event(&mut app, local_event, &mut engine_events, &mut dispatch_state);
                for _ in 0..128 {
                    match local_ev_rx.try_recv() {
                        Ok(next_local) => process_runner_local_event(
                            &mut app,
                            next_local,
                            &mut engine_events,
                            &mut dispatch_state,
                        ),
                        Err(_) => break,
                    }
                }
                needs_redraw = true;
                maybe_queue_active_agent_options(&mut app, &mut dispatch_state);
                drain_pending_actions(&mut app, &dispatch_ports, &mut dispatch_state);
            }
            Some((thread_id_opt, message)) = err_rx.recv() => {
                apply_runner_error(&mut app, thread_id_opt, message);
                for _ in 0..32 {
                    match err_rx.try_recv() {
                        Ok((tid, msg)) => apply_runner_error(&mut app, tid, msg),
                        Err(_) => break,
                    }
                }
                needs_redraw = true;
            }
            _ = tick.tick() => {
                let now = std::time::Instant::now();
                if app.expire_toast_if_needed(now) {
                    needs_redraw = true;
                }
                if app.expire_copy_flash_if_needed(now) {
                    needs_redraw = true;
                }
                if app.has_active_animation() {
                    app.tick_count = app.tick_count.wrapping_add(1);
                    needs_redraw = true;
                }
            }
        }
    }

    drop(dispatch_ports);
    drop(pty_write_tx);
    let _ = pty_writer_handle.await;

    dispatch_state.clipboard_tasks.retain(|h| !h.is_finished());
    if !dispatch_state.clipboard_tasks.is_empty() {
        let _ = tokio::time::timeout(Duration::from_millis(250), async {
            for handle in dispatch_state.clipboard_tasks {
                let _ = handle.await;
            }
        })
        .await;
    }

    Ok(app.exit_reason)
}

