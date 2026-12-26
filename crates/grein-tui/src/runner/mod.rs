mod dispatch;
mod dispatch_loop;
mod dispatch_clipboard;
mod dispatch_prefs;
mod dispatch_race;
mod dispatch_snapshots;
mod dispatch_trace;
mod dispatch_workspace;
mod engine_events;
pub mod key_inspector;
mod local_event_types;
mod local_events;
mod local_events_snapshots;
mod quota_format;
mod reader_guard;
pub mod reconnect;
mod reconnect_helpers;
pub(crate) mod split_pty;
mod transcript_sync;
mod tree_order;

pub(crate) use engine_events::{flush_all_stream_reveal, merge_entries_into_snapshot};
pub use engine_events::{
    apply_engine_event, apply_hydrated_session, apply_subagent_transcript_updated,
    hydration_thread_is_active, hydration_thread_status_str,
};
pub use reconnect::{
    apply_reconnected_session, handle_daemon_disconnected, handle_daemon_reconnected,
};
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
use crate::terminal_decoder::ReadNextOutcome;

use dispatch::RunnerLocalEvent;
use dispatch_loop::{drain_pending_actions, RunnerDispatchPorts, RunnerDispatchState};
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

pub fn draw_frame_mut_with_color_capability<B: Backend>(
    terminal: &mut Terminal<B>,
    app: &mut App,
    capability: crate::terminal::ColorCapability,
) -> io::Result<()> {
    terminal.draw(|frame| crate::render::render_app_mut_with_color_capability(frame, app, capability))?;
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
            app.split.clear_transient_hit_state();
            app.split.split_main_area = None;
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

fn spawn_key_reader_with<R, F>(
    stop: Arc<AtomicBool>,
    tx: mpsc::UnboundedSender<Event>,
    mut open_reader: F,
) -> std::thread::JoinHandle<io::Result<()>>
where
    F: FnMut() -> io::Result<R> + Send + 'static,
    R: FnMut(Duration) -> io::Result<ReadNextOutcome>,
{
    std::thread::spawn(move || {
        let mut read_fn = open_reader()?;
        while !stop.load(Ordering::Acquire) {
            match read_fn(Duration::from_millis(25))? {
                ReadNextOutcome::Event(decoded) => {
                    if tx.send(decoded.event).is_err() {
                        break;
                    }
                }
                ReadNextOutcome::Timeout => {}
                ReadNextOutcome::Eof => break,
            }
        }
        Ok(())
    })
}

fn spawn_key_reader(
    stop: Arc<AtomicBool>,
    tx: mpsc::UnboundedSender<Event>,
    initial_bytes: Vec<u8>,
) -> std::thread::JoinHandle<io::Result<()>> {
    spawn_key_reader_with(stop, tx, move || {
        let mut reader = crate::terminal_decoder::UnixRawInputReader::new()?;
        if !initial_bytes.is_empty() {
            reader.push_initial_bytes(&initial_bytes);
        }
        Ok(move |timeout| reader.read_next_outcome(timeout))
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
    run_with_reader_handle(
        terminal,
        app,
        engine,
        key_rx,
        mouse_capture,
        stop,
        reader,
    )
    .await
}

async fn run_with_reader_handle<B: Backend>(
    terminal: &mut Terminal<B>,
    app: App,
    engine: Arc<dyn TuiEnginePort>,
    key_rx: mpsc::UnboundedReceiver<Event>,
    mouse_capture: Option<MouseCaptureCallback>,
    stop: Arc<AtomicBool>,
    reader: std::thread::JoinHandle<io::Result<()>>,
) -> io::Result<TuiExitReason> {
    let reader_guard = reader_guard::ReaderStopGuard::new(stop, reader);
    let result =
        run_with_engine_events_with_mouse_exit(terminal, app, engine, key_rx, mouse_capture).await;
    let reader_res = reader_guard.finish().await;
    match (result, reader_res) {
        (Err(err), _) => Err(err),
        (Ok(_), Err(reader_err)) => Err(reader_err),
        (Ok(reason), Ok(())) => Ok(reason),
    }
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

pub(in crate::runner) fn maybe_queue_active_agent_options(
    app: &mut App,
    state: &mut RunnerDispatchState,
) {
    let tid = app.thread_store.active_thread_id.clone();
    if tid.is_empty()
        || !app.thread_store.threads.iter().any(|t| t.id == tid)
        || app.is_terminal_thread(&tid)
        || app.is_group_thread(&tid)
        || app.thread_store.thread_commands.contains_key(&tid)
    {
        return;
    }
    if let Some(&(attempts, retry_at)) = state.agent_options_retries.get(&tid) {
        if attempts >= dispatch_loop::MAX_AGENT_OPTIONS_RETRIES
            || std::time::Instant::now() < retry_at
        {
            return;
        }
    }
    if !state.requested_agent_options.insert(tid.clone()) {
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

const STREAM_FRAME_INTERVAL: Duration = Duration::from_millis(16);

fn is_high_frequency_stream_event(ev: &TuiEngineEvent) -> bool {
    matches!(
        ev,
        TuiEngineEvent::StreamChunk { .. }
            | TuiEngineEvent::ThoughtChunk { .. }
            | TuiEngineEvent::SubagentUpdated { .. }
    )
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
            .is_none_or(|p| !p.ui.contains_key("mouse_capture") || !p.ui.contains_key("stream_style"))
        {
            if let Ok(ui) = repo.ui_prefs() {
                if loaded_prefs
                    .as_ref()
                    .is_none_or(|p| !p.ui.contains_key("mouse_capture"))
                {
                    if let Some(val) = ui.get("mouse_capture") {
                        match val.trim().to_ascii_lowercase().as_str() {
                            "true" | "1" | "yes" | "on" => app.ui_prefs.mouse_capture = true,
                            "false" | "0" | "no" | "off" => app.ui_prefs.mouse_capture = false,
                            _ => {}
                        }
                    }
                }
                if loaded_prefs
                    .as_ref()
                    .is_none_or(|p| !p.ui.contains_key("stream_style"))
                {
                    app.ui_prefs.apply_stream_style_ui_prefs(&ui);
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
    match engine.list_subagents().await {
        Ok(subagents) => {
            if !subagents.is_empty() {
                app.apply_subagents_listed(subagents);
            }
        }
        Err(err) => {
            app.interaction.status_notice = Some(format!("Subagents sync failed: {err}"));
        }
    }
    match engine.list_races().await {
        Ok(races) => {
            if !races.is_empty() {
                app.apply_races_listed(races);
            }
        }
        Err(err) => {
            app.interaction.status_notice = Some(format!("Races sync failed: {err}"));
        }
    }
    let active_tid = app.thread_store.active_thread_id.clone();
    if !active_tid.is_empty()
        && !app.is_terminal_thread(&active_tid)
        && !app.is_group_thread(&active_tid)
    {
        if let Ok(snapshots) = engine.list_snapshots(Some(&active_tid)).await {
            if !snapshots.is_empty() {
                app.apply_snapshots_loaded(&active_tid, snapshots);
            }
        }
    }

    let (local_ev_tx, mut local_ev_rx) = mpsc::unbounded_channel::<RunnerLocalEvent>();
    let mut runner_tasks = tokio::task::JoinSet::new();
    if startup_meta_populated {
        let meta_engine = Arc::clone(&engine);
        let meta_tx = local_ev_tx.clone();
        runner_tasks.spawn(async move {
            dispatch::poll_metadata_to_local(meta_engine.as_ref(), &meta_tx).await;
        });
    }
    let (err_tx, mut err_rx) = mpsc::unbounded_channel::<(Option<String>, String)>();
    let (pty_write_tx, mut pty_write_rx) = mpsc::channel::<(String, Vec<u8>)>(1024);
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
        process_streamed_engine_event(&mut app, event, &mut dispatch_state);
    }
    let initial_cwd = app.effective_thread_cwd(&app.thread_store.active_thread_id);
    app.composer.last_autocomplete_cwd = initial_cwd.clone();
    if !app
        .pending_actions
        .iter()
        .any(|a| matches!(a, AppAction::FetchAutocompleteContext { .. }))
    {
        app.queue_autocomplete_context_fetch(initial_cwd);
    }
    let mut tick = tokio::time::interval(Duration::from_millis(50));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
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

    let color_cap = app.services.terminal.capabilities(&TerminalEnv::from_env()).color;
    let mut needs_redraw = true;
    let mut last_draw_at: Option<tokio::time::Instant> = None;
    let mut last_reveal_at: Option<tokio::time::Instant> = None;
    let mut reveal_deadline: Option<tokio::time::Instant> = None;
    let mut pending_stream_redraw = false;
    let mut stream_redraw_deadline: Option<tokio::time::Instant> = None;
    let mut engine_events_closed = false;
    loop {
        if needs_redraw {
            let now = tokio::time::Instant::now();
            if app.ui_prefs.stream_reveal.has_pending()
                && last_reveal_at
                    .is_none_or(|t| now.saturating_duration_since(t) >= STREAM_FRAME_INTERVAL)
            {
                let drained = app
                    .ui_prefs
                    .stream_reveal
                    .drain_frame(app.ui_prefs.stream_style);
                for (thread_id, chunk) in drained {
                    engine_events::apply_stream_chunk_immediate(&mut app, thread_id, chunk);
                }
                last_reveal_at = Some(now);
                reveal_deadline = None;
            }
            draw_frame_mut_with_color_capability(terminal, &mut app, color_cap)?;
            if !app.ui_prefs.stream_reveal.has_pending() {
                reveal_deadline = None;
            }
            needs_redraw = false;
            pending_stream_redraw = false;
            stream_redraw_deadline = None;
            last_draw_at = Some(tokio::time::Instant::now());
        }
        maybe_queue_active_agent_options(&mut app, &mut dispatch_state);
        drain_pending_actions(&mut app, &dispatch_ports, &mut dispatch_state);
        if app.should_quit() {
            break;
        }
        if app.ui_prefs.stream_reveal.has_pending() && reveal_deadline.is_none() {
            let base = last_reveal_at.unwrap_or_else(tokio::time::Instant::now);
            reveal_deadline = Some(base + STREAM_FRAME_INTERVAL);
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
                if let Some((_, deadline)) = dispatch_state.paste_deadline {
                    tokio::time::sleep_until(deadline).await;
                }
            }, if paste_gated => {
                dispatch_state.paste_deadline = None;
            }
            ev_opt = engine_events.recv(), if !engine_events_closed => {
                let Some(event) = ev_opt else {
                    engine_events_closed = true;
                    if app.attached_to_daemon {
                        handle_daemon_disconnected(&mut app, "event stream closed".to_string());
                        needs_redraw = true;
                    }
                    continue;
                };
                let mut only_stream_deltas = is_high_frequency_stream_event(&event);
                process_streamed_engine_event(&mut app, event, &mut dispatch_state);
                for _ in 0..128 {
                    match engine_events.try_recv() {
                        Ok(next_ev) => {
                            only_stream_deltas &= is_high_frequency_stream_event(&next_ev);
                            process_streamed_engine_event(&mut app, next_ev, &mut dispatch_state);
                        }
                        Err(_) => break,
                    }
                }
                if only_stream_deltas {
                    let now = tokio::time::Instant::now();
                    if app.ui_prefs.stream_reveal.has_pending() {
                        if reveal_deadline.is_none() {
                            let base = last_reveal_at.unwrap_or(now);
                            reveal_deadline = Some(base + STREAM_FRAME_INTERVAL);
                        }
                    } else {
                        match last_draw_at {
                            Some(prev) if now.saturating_duration_since(prev) < STREAM_FRAME_INTERVAL => {
                                pending_stream_redraw = true;
                                stream_redraw_deadline = Some(prev + STREAM_FRAME_INTERVAL);
                            }
                            _ => {
                                needs_redraw = true;
                            }
                        }
                    }
                } else {
                    needs_redraw = true;
                }
                maybe_queue_active_agent_options(&mut app, &mut dispatch_state);
                drain_pending_actions(&mut app, &dispatch_ports, &mut dispatch_state);
            }
            _ = async {
                if let Some(deadline) = reveal_deadline {
                    tokio::time::sleep_until(deadline).await;
                }
            }, if reveal_deadline.is_some() => {
                reveal_deadline = None;
                needs_redraw = true;
            }
            _ = async {
                if let Some(deadline) = stream_redraw_deadline {
                    tokio::time::sleep_until(deadline).await;
                }
            }, if stream_redraw_deadline.is_some() => {
                stream_redraw_deadline = None;
                pending_stream_redraw = false;
                needs_redraw = true;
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
                if crate::autocomplete::provider::shell_path::take_cache_refreshed() {
                    app.sync_composer_completion();
                    needs_redraw = true;
                }
                if reconnect_helpers::maybe_retry_hydration(&mut app, &mut dispatch_state, now) {
                    drain_pending_actions(&mut app, &dispatch_ports, &mut dispatch_state);
                    needs_redraw = true;
                }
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

    let flushed_on_exit = app.ui_prefs.stream_reveal.has_pending();
    if flushed_on_exit {
        flush_all_stream_reveal(&mut app);
    }
    if flushed_on_exit || pending_stream_redraw || needs_redraw {
        draw_frame_mut_with_color_capability(terminal, &mut app, color_cap)?;
    }

    drop(dispatch_ports);
    drop(pty_write_tx);
    let mut pty_writer_handle = pty_writer_handle;
    if tokio::time::timeout(Duration::from_millis(250), &mut pty_writer_handle)
        .await
        .is_err()
    {
        pty_writer_handle.abort();
    }

    dispatch_state.clipboard_tasks.retain(|h| !h.is_finished());
    if !dispatch_state.clipboard_tasks.is_empty() {
        let _ = tokio::time::timeout(Duration::from_millis(250), async {
            for handle in dispatch_state.clipboard_tasks {
                let _ = handle.await;
            }
        })
        .await;
    }
    if tokio::time::timeout(Duration::from_millis(250), async {
        dispatch_loop::drain_tasks_with_logging(&mut dispatch_state.tasks, "dispatch").await;
        dispatch_loop::drain_tasks_with_logging(&mut runner_tasks, "runner").await;
    })
    .await
    .is_err()
    {
        dispatch_state.tasks.abort_all();
        runner_tasks.abort_all();
    }

    Ok(app.exit_reason)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine_port::{HydratedSession, HydratedThread, ThreadMeta};
    use ratatui::backend::TestBackend;
    use std::sync::atomic::AtomicUsize;

    struct DummyRunnerEngine {
        block_pty_write: bool,
    }

    #[async_trait::async_trait]
    impl TuiEnginePort for DummyRunnerEngine {
        async fn hydrate_session(&self) -> io::Result<HydratedSession> {
            Ok(HydratedSession {
                active_thread_id: "t1".to_string(),
                threads: vec![HydratedThread {
                    id: "t1".to_string(),
                    title: "Main".to_string(),
                    ..HydratedThread::default()
                }],
            })
        }
        async fn send_turn(&self, _thread_id: &str, _prompt: &str) -> io::Result<()> {
            Ok(())
        }
        async fn fork_thread(&self, _thread_id: &str, _anchor_id: &str) -> io::Result<String> {
            Ok("f1".to_string())
        }
        async fn merge_thread(&self, _source_id: &str, _target_id: &str) -> io::Result<()> {
            Ok(())
        }
        async fn resolve_permission(&self, _request_id: &str, _approved: bool) -> io::Result<()> {
            Ok(())
        }
        async fn subscribe_events(&self) -> io::Result<mpsc::UnboundedReceiver<TuiEngineEvent>> {
            let (_tx, rx) = mpsc::unbounded_channel();
            Ok(rx)
        }
        async fn thread_metadata(&self) -> Result<Vec<ThreadMeta>, String> {
            Ok(Vec::new())
        }
        async fn pty_write(&self, _thread_id: &str, _bytes: Vec<u8>) -> io::Result<()> {
            if self.block_pty_write {
                std::future::pending::<()>().await;
            }
            Ok(())
        }
    }

    #[tokio::test]
    async fn runner_propagates_key_reader_errors_and_exits_cleanly_on_eof() {
        // 1. Open error propagates as Err instead of silent Ok(Quit)
        let stop = Arc::new(AtomicBool::new(false));
        let (key_tx, key_rx) = mpsc::unbounded_channel();
        let err_reader = spawn_key_reader_with(Arc::clone(&stop), key_tx, || {
            Err::<fn(Duration) -> io::Result<ReadNextOutcome>, _>(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "stdin open failed",
            ))
        });
        let mut term = Terminal::new(TestBackend::new(80, 24)).unwrap();
        let engine: Arc<dyn TuiEnginePort> = Arc::new(DummyRunnerEngine {
            block_pty_write: false,
        });
        let res = run_with_reader_handle(
            &mut term,
            App::new(),
            Arc::clone(&engine),
            key_rx,
            None,
            stop,
            err_reader,
        )
        .await;
        assert!(res.is_err(), "expected reader error to propagate, got {res:?}");
        assert_eq!(res.unwrap_err().kind(), io::ErrorKind::BrokenPipe);

        // 2. Read error during loop propagates as Err
        let stop2 = Arc::new(AtomicBool::new(false));
        let (key_tx2, key_rx2) = mpsc::unbounded_channel();
        let err_reader2 = spawn_key_reader_with(Arc::clone(&stop2), key_tx2, || {
            Ok(|_| Err(io::Error::other("read EIO")))
        });
        let res2 = run_with_reader_handle(
            &mut term,
            App::new(),
            Arc::clone(&engine),
            key_rx2,
            None,
            stop2,
            err_reader2,
        )
        .await;
        assert!(res2.is_err());

        // 3. ReadNextOutcome::Eof stops after 1 call without spinning and exits cleanly
        let stop3 = Arc::new(AtomicBool::new(false));
        let (key_tx3, key_rx3) = mpsc::unbounded_channel();
        let calls = Arc::new(AtomicUsize::new(0));
        let calls_ref = Arc::clone(&calls);
        let eof_reader = spawn_key_reader_with(Arc::clone(&stop3), key_tx3, move || {
            let calls_inner = Arc::clone(&calls_ref);
            Ok(move |_| {
                calls_inner.fetch_add(1, Ordering::SeqCst);
                Ok(ReadNextOutcome::Eof)
            })
        });
        let res3 = run_with_reader_handle(
            &mut term,
            App::new(),
            engine,
            key_rx3,
            None,
            stop3,
            eof_reader,
        )
        .await;
        assert_eq!(res3.unwrap(), TuiExitReason::Quit);
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn runner_shutdown_bounds_hung_pty_writer_handle_with_timeout() {
        let mut term = Terminal::new(TestBackend::new(80, 24)).unwrap();
        let engine: Arc<dyn TuiEnginePort> = Arc::new(DummyRunnerEngine {
            block_pty_write: true,
        });
        let (key_tx, key_rx) = mpsc::unbounded_channel();
        let mut app = App::new();
        app.pending_actions.push_back(AppAction::PtyWrite {
            thread_id: "t1".to_string(),
            bytes: b"ls\n".to_vec(),
        });
        drop(key_tx);
        let started = std::time::Instant::now();
        let res = run_with_engine_events_exit(&mut term, app, engine, key_rx).await;
        assert_eq!(res.unwrap(), TuiExitReason::Quit);
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "shutdown must not hang forever on blocked pty_write: {:?}",
            started.elapsed()
        );
    }
}

#[cfg(test)]
mod tests_local_events_queue_edit;
#[cfg(test)]
mod tests_ws7_hardening;

