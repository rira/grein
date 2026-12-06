use std::io;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex as StdMutex;

use grein_core::port::dto::{AgentSessionListResult, ContextUsage};
use grein_tui::engine_port::{HydratedThread, TuiEngineEvent};
use tokio::sync::mpsc;

use super::tui_to_engine::{is_unsupported_engine_error, to_io, EngineClientPort};
use crate::engine::{GreinEngine, ImageAttachment, PermissionDecisionPayload};

fn normalize_lexical_path(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                if !matches!(
                    out.components().next_back(),
                    None | Some(Component::RootDir | Component::Prefix(_))
                ) {
                    if matches!(out.components().next_back(), Some(Component::Normal(_))) {
                        out.pop();
                    } else {
                        out.push(comp);
                    }
                }
            }
            other => out.push(other),
        }
    }
    if out.as_os_str().is_empty() {
        PathBuf::from(".")
    } else {
        out
    }
}

pub(super) struct InFlightTurnGuard<'a> {
    in_flight_turns: &'a AtomicUsize,
    buffered_sync_errors: &'a StdMutex<Vec<String>>,
    events_tx: &'a mpsc::UnboundedSender<TuiEngineEvent>,
}

impl<'a> InFlightTurnGuard<'a> {
    pub(super) fn acquire(
        in_flight_turns: &'a AtomicUsize,
        buffered_sync_errors: &'a StdMutex<Vec<String>>,
        events_tx: &'a mpsc::UnboundedSender<TuiEngineEvent>,
    ) -> Self {
        in_flight_turns.fetch_add(1, Ordering::SeqCst);
        Self {
            in_flight_turns,
            buffered_sync_errors,
            events_tx,
        }
    }
}

impl Drop for InFlightTurnGuard<'_> {
    fn drop(&mut self) {
        let remaining = self.in_flight_turns.fetch_sub(1, Ordering::SeqCst) - 1;
        if remaining == 0 {
            let leftover: Vec<String> = {
                let mut buf = self
                    .buffered_sync_errors
                    .lock()
                    .unwrap_or_else(|p| p.into_inner());
                std::mem::take(&mut *buf)
            };
            for msg in leftover {
                let _ = self.events_tx.send(TuiEngineEvent::Error { message: msg });
            }
        }
    }
}

impl<E> EngineClientPort<E> {
    pub fn with_initial_active_thread_id(self, thread_id: Option<String>) -> Self {
        if let Ok(mut guard) = self.initial_active_thread_id.lock() {
            *guard = thread_id;
        }
        self
    }

    pub(super) fn take_initial_active_thread_id(&self) -> Option<String> {
        self.initial_active_thread_id
            .lock()
            .ok()
            .and_then(|mut g| g.take())
    }

    pub fn with_initial_cwd(self, cwd: Option<String>) -> Self {
        if let Ok(mut guard) = self.initial_cwd.lock() {
            *guard = cwd
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty());
        }
        self
    }

    pub(super) fn get_initial_cwd(&self) -> Option<String> {
        self.initial_cwd.lock().ok().and_then(|g| g.clone())
    }

    pub(super) fn resolve_effective_cwd(&self, explicit_cwd: Option<&str>) -> Option<String> {
        let Some(raw) = explicit_cwd.map(str::trim).filter(|s| !s.is_empty()) else {
            return self.get_initial_cwd();
        };
        if raw == "~" || raw.starts_with("~/") {
            return Some(raw.to_string());
        }
        let path = Path::new(raw);
        if path.is_relative() {
            if let Some(base) = self.get_initial_cwd() {
                let joined = PathBuf::from(base).join(path);
                return Some(normalize_lexical_path(&joined).to_string_lossy().into_owned());
            }
        }
        Some(raw.to_string())
    }
}

impl<E: GreinEngine> EngineClientPort<E> {
    pub async fn reset_thread_session(&self, thread_id: &str) -> io::Result<()> {
        self.client
            .reset_thread_session(thread_id)
            .await
            .map_err(|err| {
                if is_unsupported_engine_error(&err) {
                    io::Error::new(io::ErrorKind::Unsupported, err.to_string())
                } else {
                    to_io(err)
                }
            })?;
        if !self.has_live_stream.load(Ordering::SeqCst) {
            self.emit(TuiEngineEvent::PlanUpdated {
                thread_id: thread_id.to_string(),
                entries: Vec::new(),
            });
            self.emit(TuiEngineEvent::ContextUsageUpdated {
                thread_id: thread_id.to_string(),
                usage: ContextUsage::new(0, 0),
            });
            self.emit(TuiEngineEvent::AgentMetaUpdated {
                thread_id: thread_id.to_string(),
                model: None,
                mode: None,
                effort: None,
            });
            self.emit(TuiEngineEvent::AgentConfigUpdated {
                thread_id: thread_id.to_string(),
                config_options: Vec::new(),
            });
            self.emit(TuiEngineEvent::AgentCommandsUpdated {
                thread_id: thread_id.to_string(),
                commands: Vec::new(),
            });
            self.emit(TuiEngineEvent::ThreadStatusChanged {
                thread_id: thread_id.to_string(),
                status: "idle".to_string(),
            });
            let _ = self.fetch_and_emit_thread_metadata().await;
        }
        Ok(())
    }

    pub async fn set_thread_cwd(&self, thread_id: &str, cwd: &str) -> io::Result<String> {
        let resolved = self
            .client
            .set_thread_cwd(thread_id, cwd)
            .await
            .map_err(|err| {
                if is_unsupported_engine_error(&err) {
                    io::Error::new(io::ErrorKind::Unsupported, err.to_string())
                } else {
                    to_io(err)
                }
            })?;
        if !self.has_live_stream.load(Ordering::SeqCst) {
            let _ = self.fetch_and_emit_thread_metadata().await;
        }
        Ok(resolved)
    }

    pub async fn resolve_permission_payload(
        &self,
        payload: PermissionDecisionPayload,
    ) -> io::Result<()> {
        self.client
            .resolve_permission(payload)
            .await
            .map_err(to_io)?;
        Ok(())
    }

    pub(super) async fn hydrate_empty_agent_mode(&self) -> io::Result<(String, Vec<HydratedThread>)> {
        let preferred = match self.get_initial_cwd() {
            Some(cwd) => self
                .client
                .focus_or_create_workspace_for_mode(
                    Path::new(&cwd),
                    grein_core::model::ThreadKind::Agent,
                )
                .await
                .ok()
                .map(|tid| tid.0.to_string()),
            None => None,
        };
        let fallback_main = if preferred.is_none() {
            Some(self.client.ensure_main_thread().await.map_err(to_io)?)
        } else {
            None
        };
        let summaries = self.client.list_threads().await.map_err(to_io)?;
        let mut threads = self.hydrate_summaries(summaries).await?;
        if threads.is_empty() {
            if let Some(main) = fallback_main.as_ref() {
                let turns = self.load_hydrated_turns(&main.thread_id).await?;
                threads.push(HydratedThread {
                    id: main.thread_id.clone(),
                    title: main.title.clone(),
                    custom_name: main.custom_name.clone(),
                    agent_provider: main.agent_provider.clone(),
                    turns,
                });
            }
        }
        let active_thread_id = preferred
            .filter(|id| threads.iter().any(|t| t.id == *id))
            .or_else(|| threads.first().map(|t| t.id.clone()))
            .or_else(|| fallback_main.map(|m| m.thread_id))
            .unwrap_or_default();
        Ok((active_thread_id, threads))
    }

    pub(super) async fn save_ui_preference_impl(&self, key: &str, value: &str) -> io::Result<()> {
        self.prefs.set_ui_pref(key, value).map_err(to_io)?;
        if key.trim() == "tool_approval_policy" {
            match self.client.set_tool_approval_policy(value).await {
                Ok(()) => {}
                Err(err) if is_unsupported_engine_error(&err) => {}
                Err(err) => return Err(to_io(err)),
            }
        }
        Ok(())
    }

    pub async fn send_turn_with_attachments(
        &self,
        thread_id: &str,
        prompt: &str,
        attachments: &[ImageAttachment],
    ) -> io::Result<()> {
        self.dispatch_turn_via_guard(thread_id, || async {
            self.client
                .send_turn_with_attachments(thread_id, prompt, attachments)
                .await
        })
        .await
    }

    pub(super) async fn list_agent_sessions_impl(
        &self,
        thread_id: &str,
        cwd: Option<&str>,
    ) -> io::Result<AgentSessionListResult> {
        let effective_cwd = cwd
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|_| self.resolve_effective_cwd(cwd))
            .unwrap_or(None);
        self.client
            .list_agent_sessions(thread_id, effective_cwd.as_deref())
            .await
            .map_err(|err| {
                if is_unsupported_engine_error(&err) {
                    io::Error::new(io::ErrorKind::Unsupported, err.to_string())
                } else {
                    to_io(err)
                }
            })
    }

    pub(super) async fn resume_agent_session_impl(
        &self,
        thread_id: &str,
        session_id: &str,
        cwd: Option<&str>,
        title: Option<&str>,
    ) -> io::Result<HydratedThread> {
        let effective_cwd = cwd
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|_| self.resolve_effective_cwd(cwd))
            .unwrap_or(None);
        let summary = self
            .client
            .resume_agent_session(thread_id, session_id, effective_cwd.as_deref(), title)
            .await
            .map_err(|err| {
                if is_unsupported_engine_error(&err) {
                    io::Error::new(io::ErrorKind::Unsupported, err.to_string())
                } else {
                    to_io(err)
                }
            })?;
        let turns = self.load_hydrated_turns(&summary.thread_id).await?;
        let hydrated = HydratedThread {
            id: summary.thread_id,
            title: summary.title,
            custom_name: summary.custom_name,
            agent_provider: summary.agent_provider,
            turns,
        };
        if !self.has_live_stream.load(Ordering::SeqCst) {
            self.emit(TuiEngineEvent::ThreadCreated {
                thread: hydrated.clone(),
            });
            let _ = self.fetch_and_emit_thread_metadata().await;
        }
        Ok(hydrated)
    }
}
