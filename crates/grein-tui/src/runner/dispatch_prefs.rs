use std::sync::Arc;

use tokio::sync::mpsc;

use crate::app::AppAction;
use crate::engine_port::{PreferencesPort, TuiEnginePort};

use super::dispatch::RunnerLocalEvent;

pub(super) fn try_dispatch_pref_action(
    engine: &Arc<dyn TuiEnginePort>,
    preferences: &Arc<dyn PreferencesPort>,
    preference_repo: &Option<Arc<dyn grein_core::port::outbound::PreferenceRepository>>,
    action: AppAction,
    local_ev_tx: &mpsc::UnboundedSender<RunnerLocalEvent>,
) -> Result<(), AppAction> {
    match action {
        AppAction::SaveDefaultAgentProvider { provider } => {
            let engine = Arc::clone(engine);
            let preferences = Arc::clone(preferences);
            let local_ev_tx = local_ev_tx.clone();
            tokio::spawn(async move {
                if let Err(err) = preferences
                    .save_ui_pref("default_agent_provider", &provider)
                    .await
                {
                    let _ = local_ev_tx.send(RunnerLocalEvent::StatusNotice(format!(
                        "Save default agent failed: {err}"
                    )));
                }
                match engine.list_agent_providers().await {
                    Ok(providers) => {
                        let _ = local_ev_tx.send(RunnerLocalEvent::AgentProvidersListed(providers));
                    }
                    Err(err) => {
                        let _ = local_ev_tx.send(RunnerLocalEvent::StatusNotice(format!(
                            "List agent providers failed: {err}"
                        )));
                    }
                }
            });
            Ok(())
        }
        AppAction::SaveThemePreference { theme } => {
            let preferences = Arc::clone(preferences);
            let local_ev_tx = local_ev_tx.clone();
            tokio::spawn(async move {
                if let Err(err) = preferences.save_theme_preference(&theme).await {
                    let _ = local_ev_tx.send(RunnerLocalEvent::StatusNotice(format!(
                        "Save theme failed: {err}"
                    )));
                }
            });
            Ok(())
        }
        AppAction::SaveThemeColorOverride { token, value } => {
            let preferences = Arc::clone(preferences);
            let local_ev_tx = local_ev_tx.clone();
            tokio::spawn(async move {
                if let Err(err) = preferences
                    .save_theme_color_override(&token, value.as_deref())
                    .await
                {
                    let _ = local_ev_tx.send(RunnerLocalEvent::StatusNotice(format!(
                        "Save color override failed: {err}"
                    )));
                }
            });
            Ok(())
        }
        AppAction::SaveKeybindingPreference { action, binding } => {
            let preferences = Arc::clone(preferences);
            let local_ev_tx = local_ev_tx.clone();
            tokio::spawn(async move {
                if let Err(err) = preferences
                    .save_keybinding_preference(&action, &binding)
                    .await
                {
                    let _ = local_ev_tx.send(RunnerLocalEvent::StatusNotice(format!(
                        "Save keybinding failed: {err}"
                    )));
                }
            });
            Ok(())
        }
        AppAction::RemoveKeybindingPreference { action } => {
            let preferences = Arc::clone(preferences);
            let local_ev_tx = local_ev_tx.clone();
            tokio::spawn(async move {
                if let Err(err) = preferences.remove_keybinding_preference(&action).await {
                    let _ = local_ev_tx.send(RunnerLocalEvent::StatusNotice(format!(
                        "Remove keybinding failed: {err}"
                    )));
                }
            });
            Ok(())
        }
        AppAction::SaveUiPreference { key, value } => {
            let preferences = Arc::clone(preferences);
            let local_ev_tx = local_ev_tx.clone();
            tokio::spawn(async move {
                if let Err(err) = preferences.save_ui_pref(&key, &value).await {
                    let _ = local_ev_tx.send(RunnerLocalEvent::StatusNotice(format!(
                        "Save UI preference failed: {err}"
                    )));
                }
            });
            Ok(())
        }
        AppAction::SaveChromeVisibility { prefs } => {
            let preference_repo = preference_repo.clone();
            let local_ev_tx = local_ev_tx.clone();
            tokio::spawn(async move {
                if let Some(repo) = preference_repo {
                    let res =
                        tokio::task::spawn_blocking(move || repo.set_chrome_visibility(&prefs))
                            .await;
                    match res {
                        Ok(Ok(())) => {}
                        Ok(Err(err)) => {
                            let _ = local_ev_tx.send(RunnerLocalEvent::StatusNotice(format!(
                                "Save chrome visibility failed: {err}"
                            )));
                        }
                        Err(join_err) => {
                            let _ = local_ev_tx.send(RunnerLocalEvent::StatusNotice(format!(
                                "Save chrome visibility failed: {join_err}"
                            )));
                        }
                    }
                } else {
                    let _ = local_ev_tx.send(RunnerLocalEvent::StatusNotice(
                        "Save chrome visibility failed: preference repository unavailable"
                            .to_string(),
                    ));
                }
            });
            Ok(())
        }
        AppAction::SaveKeymapProfile { profile } => {
            let preference_repo = preference_repo.clone();
            let preferences = Arc::clone(preferences);
            let local_ev_tx = local_ev_tx.clone();
            tokio::spawn(async move {
                if let Some(repo) = preference_repo {
                    let arg = profile.unwrap_or_else(|| "auto".to_string());
                    let res = tokio::task::spawn_blocking(move || {
                        repo.set_keymap_profile(Some(arg.as_str()))
                    })
                    .await;
                    match res {
                        Ok(Ok(())) => {}
                        Ok(Err(err)) => {
                            let _ = local_ev_tx.send(RunnerLocalEvent::StatusNotice(format!(
                                "Save keymap profile failed: {err}"
                            )));
                        }
                        Err(join_err) => {
                            let _ = local_ev_tx.send(RunnerLocalEvent::StatusNotice(format!(
                                "Save keymap profile failed: {join_err}"
                            )));
                        }
                    }
                } else {
                    let val = profile.as_deref().unwrap_or("auto");
                    if let Err(err) = preferences.save_ui_pref("keymap_profile", val).await {
                        let _ = local_ev_tx.send(RunnerLocalEvent::StatusNotice(format!(
                            "Save keymap profile failed: {err}"
                        )));
                    }
                }
            });
            Ok(())
        }
        AppAction::SaveBangInteractiveShell { interactive } => {
            let preference_repo = preference_repo.clone();
            let preferences = Arc::clone(preferences);
            let local_ev_tx = local_ev_tx.clone();
            tokio::spawn(async move {
                if let Some(repo) = preference_repo {
                    let res = tokio::task::spawn_blocking(move || {
                        repo.set_bang_interactive_shell(interactive)
                    })
                    .await;
                    match res {
                        Ok(Ok(())) => {}
                        Ok(Err(err)) => {
                            let _ = local_ev_tx.send(RunnerLocalEvent::StatusNotice(format!(
                                "Save shell preference failed: {err}"
                            )));
                        }
                        Err(join_err) => {
                            let _ = local_ev_tx.send(RunnerLocalEvent::StatusNotice(format!(
                                "Save shell preference failed: {join_err}"
                            )));
                        }
                    }
                } else {
                    let val = if interactive { "true" } else { "false" };
                    if let Err(err) = preferences
                        .save_ui_pref("bang_interactive_shell", val)
                        .await
                    {
                        let _ = local_ev_tx.send(RunnerLocalEvent::StatusNotice(format!(
                            "Save shell preference failed: {err}"
                        )));
                    }
                }
            });
            Ok(())
        }
        other => Err(other),
    }
}
