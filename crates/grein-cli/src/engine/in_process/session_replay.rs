use grein_acp::DriverEvent;
use grein_core::model::{AuthorRole, NodeId, Thread, ThreadId};
use grein_core::port::dto::{AgentSlashCommand, ContextUsage, PlanEntry, PlanEntryStatus};
use tokio::sync::mpsc;

use super::super::types::{
    acp_config_option_to_core, extract_model_mode_effort_from_options, is_internal_root_node,
    is_mode_option, is_model_option, merge_updated_config_options, storage_err, EngineError,
};
use super::acp_session::ReplaySessionSeed;
use super::EngineRuntime;

pub(super) struct ReplayOutcome {
    pub(super) leaf_id: NodeId,
    pub(super) seed: ReplaySessionSeed,
    pub(super) session_title: Option<String>,
}

pub(super) fn thread_has_non_system_turns(
    runtime: &EngineRuntime,
    thread: &Thread,
) -> Result<bool, EngineError> {
    let trunk = runtime
        .storage
        .get_trunk_path(&thread.active_leaf_id)
        .map_err(storage_err)?;
    Ok(trunk
        .iter()
        .any(|n| !is_internal_root_node(n) && n.role != AuthorRole::System))
}

fn flush_replay_chunk(
    runtime: &EngineRuntime,
    tid: ThreadId,
    leaf_id: &mut NodeId,
    pending_role: &mut Option<AuthorRole>,
    pending_text: &mut String,
    persist_history: bool,
) -> Result<(), EngineError> {
    let Some(role) = pending_role.take() else {
        pending_text.clear();
        return Ok(());
    };
    let text = std::mem::take(pending_text);
    if persist_history && !text.trim().is_empty() {
        *leaf_id = runtime.persist_node_and_advance_leaf(tid, *leaf_id, role, text)?;
    }
    Ok(())
}

pub(super) async fn drain_load_replay_events(
    runtime: &EngineRuntime,
    tid: ThreadId,
    initial_leaf_id: NodeId,
    events_rx: &mut mpsc::UnboundedReceiver<DriverEvent>,
    persist_history: bool,
) -> Result<ReplayOutcome, EngineError> {
    let mut leaf_id = initial_leaf_id;
    let mut seed = ReplaySessionSeed::default();
    let mut session_title = None;
    let mut pending_role: Option<AuthorRole> = None;
    let mut pending_text = String::new();

    for pass in 0..2 {
        if pass > 0 {
            tokio::task::yield_now().await;
        }
        while let Ok(ev) = events_rx.try_recv() {
            match ev {
                DriverEvent::UserMessageChunk { text, .. } => {
                    if pending_role != Some(AuthorRole::User) {
                        flush_replay_chunk(
                            runtime,
                            tid,
                            &mut leaf_id,
                            &mut pending_role,
                            &mut pending_text,
                            persist_history,
                        )?;
                        pending_role = Some(AuthorRole::User);
                    }
                    pending_text.push_str(&text);
                }
                DriverEvent::StreamChunk {
                    text,
                    parent_tool_use_id,
                    ..
                } => {
                    if parent_tool_use_id
                        .as_deref()
                        .is_some_and(|s| !s.trim().is_empty())
                    {
                        continue;
                    }
                    if pending_role != Some(AuthorRole::Assistant) {
                        flush_replay_chunk(
                            runtime,
                            tid,
                            &mut leaf_id,
                            &mut pending_role,
                            &mut pending_text,
                            persist_history,
                        )?;
                        pending_role = Some(AuthorRole::Assistant);
                    }
                    pending_text.push_str(&text);
                }
                DriverEvent::AvailableCommandsUpdate { commands, .. } => {
                    seed.available_commands = commands
                        .into_iter()
                        .map(|c| AgentSlashCommand {
                            name: c.name,
                            description: c.description,
                            arg_hint: c.arg_hint,
                        })
                        .collect();
                }
                DriverEvent::PlanUpdate { entries, .. } => {
                    seed.plan_entries = entries
                        .into_iter()
                        .map(|e| PlanEntry {
                            content: e.content,
                            status: PlanEntryStatus::parse_lossy(&e.status),
                            priority: e.priority,
                        })
                        .collect();
                }
                DriverEvent::ConfigOptionUpdate { config_options, .. } => {
                    let incoming: Vec<_> = config_options
                        .iter()
                        .map(acp_config_option_to_core)
                        .collect();
                    let (merged, _, _) =
                        merge_updated_config_options(&seed.config_options, incoming, false, false);
                    let (m, md, ef) = extract_model_mode_effort_from_options(
                        &merged,
                        seed.model.clone(),
                        seed.mode.clone(),
                        seed.effort.clone(),
                    );
                    seed.config_options = merged;
                    seed.model = m;
                    seed.mode = md;
                    seed.effort = ef;
                }
                DriverEvent::CurrentModeUpdate {
                    current_mode_id, ..
                } => {
                    if !current_mode_id.trim().is_empty() {
                        for opt in &mut seed.config_options {
                            if is_mode_option(opt) {
                                opt.current_value = current_mode_id.clone();
                            }
                        }
                        seed.mode = Some(current_mode_id);
                    }
                }
                DriverEvent::CurrentModelUpdate { model_id, .. } => {
                    if !model_id.trim().is_empty() {
                        for opt in &mut seed.config_options {
                            if is_model_option(opt) {
                                opt.current_value = model_id.clone();
                            }
                        }
                        seed.model = Some(model_id);
                    }
                }
                DriverEvent::SessionInfoUpdate { title, .. } => {
                    let trimmed = title.trim();
                    if !trimmed.is_empty() {
                        session_title = Some(trimmed.to_string());
                    }
                }
                DriverEvent::UsageUpdate {
                    used,
                    size,
                    parent_tool_use_id: None,
                    ..
                } => {
                    seed.context_usage = Some(ContextUsage::new(used, size));
                }
                _ => {}
            }
        }
    }

    flush_replay_chunk(
        runtime,
        tid,
        &mut leaf_id,
        &mut pending_role,
        &mut pending_text,
        persist_history,
    )?;

    Ok(ReplayOutcome {
        leaf_id,
        seed,
        session_title,
    })
}
