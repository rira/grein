#![allow(clippy::nonminimal_bool)]

pub mod app;
pub mod autocomplete;
pub mod clipboard;
pub mod composer;
pub mod diff_card;
pub mod engine_port;
pub mod features;
pub mod focus;
pub mod fuzzy;
pub mod keymap;
pub mod launch_menu;
pub mod layout;
pub mod link_opener;
pub mod markdown;
pub mod pager;
pub mod pane;
pub mod render;
pub mod runner;
pub mod search;
pub mod selection;
mod service_wiring;
pub mod split;
pub mod stage_views;
pub mod state;
pub mod status;
pub mod syntax;
pub mod terminal;
pub mod terminal_decoder;
pub mod theme;
pub mod transcript;
pub mod ui;
pub mod vt_input;

use std::sync::Arc;

pub use app::{
    AgentPickerModal, AnchorItem, App, AppAction, AppConfig, AppEvent, AppState, FocusDirection,
    FocusPane, FocusedPane, PaneFocus, PendingPermission, PendingProfileEnterConfirm,
    PendingQuitConfirm, PendingThreadDelete, ProfilePickerModal, RenamePromptState,
    SidebarLayoutConfig, SidebarMode, ThreadItem, TreeAction, TuiError, TuiExitReason, TuiServices,
};
pub use clipboard::ClipboardPort;
pub use engine_port::{
    AgentProviderInfo, PreferencesPort, ProfileSummary, TuiEnginePort, UserPreferencesSnapshot,
};
pub use keymap::{BindableAction, KeyChord, Keymap};
pub use launch_menu::{
    render_launch_menu, run_launch_menu, run_launch_menu_with_tty_check, LaunchMenuAction,
    LaunchMenuOptions, LaunchMenuProfileOption, LaunchMenuSection, LaunchMenuSelection,
    LaunchMenuState,
};
pub use link_opener::LinkOpenerPort;
pub use runner::{
    draw_frame, draw_frame_mut, handle_event, handle_key_event, run_key_inspector,
    KeyInspectorOptions, TerminalGuard,
};
pub use theme::{ThemePalette, ThemePickerModal, ThemePreset};
pub use transcript::{TranscriptMessage, TranscriptPane};

pub async fn run_with_engine(engine: Arc<dyn TuiEnginePort>) -> std::io::Result<()> {
    run_with_engine_and_services(engine, TuiServices::default()).await
}

pub async fn run_with_engine_and_services(
    engine: Arc<dyn TuiEnginePort>,
    services: TuiServices,
) -> std::io::Result<()> {
    run_with_engine_and_services_exit(engine, services)
        .await
        .map(|_| ())
}

pub fn initial_mouse_capture_from_services(services: &TuiServices) -> bool {
    let Some(ref repo) = services.preference_repo else {
        return true;
    };
    let Ok(Some(raw)) = repo.get("ui", "mouse_capture") else {
        return true;
    };
    !matches!(
        raw.trim().to_ascii_lowercase().as_str(),
        "false" | "0" | "no" | "off"
    )
}

pub async fn run_with_engine_and_services_exit(
    engine: Arc<dyn TuiEnginePort>,
    services: TuiServices,
) -> std::io::Result<TuiExitReason> {
    let initial_mouse_capture = initial_mouse_capture_from_services(&services);
    let host = Arc::new(std::sync::Mutex::new(terminal::TerminalSessionHost::new(
        Arc::clone(&services.terminal),
        terminal::TerminalEnv::from_env(),
        terminal::TerminalSessionOptions {
            mouse_capture: initial_mouse_capture,
            ..Default::default()
        },
    )?));
    let (initial_bytes, osc8_enabled) = host
        .lock()
        .map(|mut h| {
            let bytes = h.take_pending_input_bytes();
            let osc8 = h.capabilities().osc8_hyperlinks;
            (bytes, osc8)
        })
        .unwrap_or((Vec::new(), false));
    let overlay = terminal::ScreenLinkOverlay::new();
    let stdout = std::io::BufWriter::with_capacity(64 * 1024, std::io::stdout());
    let backend = terminal::Osc8Backend::new(
        ratatui::backend::CrosstermBackend::new(stdout),
        overlay.clone(),
        osc8_enabled,
    )
    .with_sync_output(true);
    let mut terminal = ratatui::Terminal::new(backend)?;
    let mut app = app::App::with_services(services);
    app.interaction.screen_link_overlay = Some(overlay);
    app.ui_prefs.sandbox_mode = app.services.sandbox_mode;
    app.attached_to_daemon = app.services.attached_to_daemon;
    app.remote_host = app.services.remote_host.clone();
    let mouse_host = Arc::clone(&host);
    let mouse_cb: runner::MouseCaptureCallback = Arc::new(move |enabled| {
        let mut guard = mouse_host
            .lock()
            .map_err(|_| std::io::Error::other("terminal session host lock poisoned"))?;
        guard.set_mouse_capture(enabled)
    });
    let res = runner::run_with_engine_with_initial_bytes_and_mouse_exit(
        &mut terminal,
        app,
        engine,
        initial_bytes,
        Some(mouse_cb),
    )
    .await;
    let _ = ratatui::backend::Backend::flush(terminal.backend_mut());
    drop(terminal);
    drop(host);
    res
}
