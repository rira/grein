use std::path::Path;

use grein_core::model::{ThreadId, ThreadKind};
use grein_core::remote_group::RemoteGroupTarget;
use serde::Deserialize;
use serde_json::{json, Value};

use super::super::ports::GreinEngine;
use super::super::types::{parse_typed_id, thread_to_summary, EngineError};
use super::{parse_params, to_json};

#[derive(Deserialize)]
struct FocusWorkspaceParams {
    cwd: String,
    #[serde(default)]
    profile_id: Option<String>,
    #[serde(default)]
    kind: Option<String>,
}

#[derive(Deserialize)]
struct ForkThreadParams {
    #[serde(default)]
    parent_node_id: Option<String>,
    #[serde(default)]
    source_thread_id: Option<String>,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    agent_provider: Option<String>,
    #[serde(default)]
    provider: Option<String>,
}

#[derive(Deserialize)]
struct CreateRootParams {
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    cwd: Option<String>,
    #[serde(default)]
    parent_thread_id: Option<String>,
    #[serde(default)]
    agent_provider: Option<String>,
    #[serde(default)]
    provider: Option<String>,
    #[serde(default)]
    profile_id: Option<String>,
    #[serde(default)]
    kind: Option<String>,
    #[serde(default)]
    rows: Option<u16>,
    #[serde(default)]
    cols: Option<u16>,
}

#[derive(Deserialize)]
struct SetDefaultProfileParams {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    profile_id: Option<String>,
}

#[derive(Deserialize)]
struct CreateGroupParams {
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    parent_thread_id: Option<String>,
    #[serde(default)]
    cwd: Option<String>,
    #[serde(default)]
    remote_target: Option<RemoteGroupTarget>,
}

#[derive(Deserialize)]
struct CreateRemoteGroupParams {
    #[serde(default)]
    title: String,
    #[serde(default)]
    parent_thread_id: Option<String>,
    remote_target: RemoteGroupTarget,
}

#[derive(Deserialize)]
struct RenameThreadParams {
    thread_id: String,
    title: String,
}

#[derive(Deserialize)]
struct OptionalThreadIdParams {
    #[serde(default)]
    thread_id: Option<String>,
}

#[derive(Deserialize)]
struct ThreadIdParams {
    thread_id: String,
}

#[derive(Deserialize)]
struct MergeThreadParams {
    thread_id: String,
    #[serde(default)]
    target_thread_id: Option<String>,
    #[serde(default)]
    target_id: Option<String>,
    #[serde(default)]
    summary: Option<String>,
}

#[derive(Deserialize)]
struct SetThreadCwdParams {
    thread_id: String,
    cwd: String,
}

async fn focus_workspace_route(
    engine: &dyn GreinEngine,
    params: &Value,
) -> Result<Value, EngineError> {
    let args: FocusWorkspaceParams = parse_params(params)?;
    let trimmed = args.cwd.trim();
    if trimmed.is_empty() {
        return Err(EngineError::InvalidParams(
            "missing string param `cwd`".to_string(),
        ));
    }
    let path = Path::new(trimmed);
    if !path.is_dir() {
        return Err(EngineError::InvalidParams(format!(
            "workspace cwd does not exist or is not a directory: {}",
            path.display()
        )));
    }
    let profile_id = args.profile_id.as_deref();
    let tid = match args.kind.as_deref() {
        None => match profile_id {
            Some(_) => {
                engine
                    .focus_or_create_workspace_for_mode_and_profile(
                        path,
                        ThreadKind::Agent,
                        profile_id,
                    )
                    .await?
            }
            None => engine.focus_or_create_workspace_root(path).await?,
        },
        Some(raw_kind) => {
            let kind = match raw_kind.trim().to_ascii_lowercase().as_str() {
                "agent" => ThreadKind::Agent,
                "terminal" => ThreadKind::Terminal,
                other => {
                    return Err(EngineError::InvalidParams(format!(
                        "invalid workspace focus kind `{other}`; expected `agent` or `terminal`"
                    )));
                }
            };
            match profile_id {
                Some(_) => {
                    engine
                        .focus_or_create_workspace_for_mode_and_profile(path, kind, profile_id)
                        .await?
                }
                None => {
                    engine
                        .focus_or_create_workspace_for_mode(path, kind)
                        .await?
                }
            }
        }
    };
    Ok(json!({ "thread_id": tid }))
}

async fn create_root_route(engine: &dyn GreinEngine, params: &Value) -> Result<Value, EngineError> {
    let args: CreateRootParams = parse_params(params)?;
    let title = args.title.as_deref();
    let cwd = args.cwd.as_deref();
    let parent_thread_id = args.parent_thread_id.as_deref();
    let provider_owned = args.agent_provider.or(args.provider);
    let provider = provider_owned.as_deref();
    let profile_id = args.profile_id.as_deref();

    if let Some(raw_kind) = args.kind.as_deref() {
        match raw_kind.trim().to_ascii_lowercase().as_str() {
            "terminal" => to_json(
                &engine
                    .create_terminal(
                        parent_thread_id,
                        title,
                        cwd,
                        args.rows.unwrap_or(24),
                        args.cols.unwrap_or(80),
                    )
                    .await?,
            ),
            "group" => to_json(
                &engine
                    .create_group_in_cwd(title, parent_thread_id, cwd)
                    .await?,
            ),
            "agent" => {
                if parent_thread_id.is_some() {
                    to_json(
                        &engine
                            .create_agent_thread(title, cwd, parent_thread_id, provider)
                            .await?,
                    )
                } else {
                    to_json(
                        &engine
                            .create_root_with_profile_and_provider(title, cwd, profile_id, provider)
                            .await?,
                    )
                }
            }
            other => Err(EngineError::InvalidParams(format!(
                "invalid thread kind `{other}`; expected `agent`, `terminal`, or `group`"
            ))),
        }
    } else if parent_thread_id.is_some() {
        to_json(
            &engine
                .create_agent_thread(title, cwd, parent_thread_id, provider)
                .await?,
        )
    } else if profile_id.is_some() || provider.is_some() {
        to_json(
            &engine
                .create_root_with_profile_and_provider(title, cwd, profile_id, provider)
                .await?,
        )
    } else {
        to_json(&engine.create_root_thread_in_cwd(title, cwd).await?)
    }
}

fn parse_optional_parent_thread_id(raw: Option<&str>) -> Result<Option<ThreadId>, EngineError> {
    match raw.map(str::trim).filter(|s| !s.is_empty()) {
        Some(value) => parse_typed_id::<ThreadId>(value)
            .map(Some)
            .ok_or_else(|| EngineError::NotFound(format!("parent thread {value}"))),
        None => Ok(None),
    }
}

async fn create_group_route(
    engine: &dyn GreinEngine,
    params: &Value,
) -> Result<Value, EngineError> {
    let args: CreateGroupParams = parse_params(params)?;
    if let Some(remote_target) = args.remote_target {
        if args.cwd.as_deref().is_some_and(|c| !c.trim().is_empty()) {
            return Err(EngineError::InvalidParams(
                "cannot specify both `cwd` and `remote_target` for a group".to_string(),
            ));
        }
        let parent_id = parse_optional_parent_thread_id(args.parent_thread_id.as_deref())?;
        let created = engine
            .create_remote_group(args.title.unwrap_or_default(), parent_id, remote_target)
            .await?;
        return to_json(&thread_to_summary(&created, false));
    }
    if args.cwd.is_some() {
        to_json(
            &engine
                .create_group_in_cwd(
                    args.title.as_deref(),
                    args.parent_thread_id.as_deref(),
                    args.cwd.as_deref(),
                )
                .await?,
        )
    } else {
        to_json(
            &engine
                .create_group(args.title.as_deref(), args.parent_thread_id.as_deref())
                .await?,
        )
    }
}

async fn create_remote_group_route(
    engine: &dyn GreinEngine,
    params: &Value,
) -> Result<Value, EngineError> {
    let args: CreateRemoteGroupParams = parse_params(params)?;
    let parent_id = parse_optional_parent_thread_id(args.parent_thread_id.as_deref())?;
    let created = engine
        .create_remote_group(args.title, parent_id, args.remote_target)
        .await?;
    to_json(&created)
}

pub(super) async fn route(
    engine: &dyn GreinEngine,
    method: &str,
    params: &Value,
) -> Result<Option<Value>, EngineError> {
    let value = match method {
        "session.focus_workspace" | "focus_workspace" => {
            focus_workspace_route(engine, params).await?
        }
        "session.ensure_main_thread" => to_json(&engine.ensure_main_thread().await?)?,
        "session.fork_thread" => {
            let args: ForkThreadParams = parse_params(params)?;
            let source_owned = args.parent_node_id.or(args.source_thread_id);
            let provider_owned = args.agent_provider.or(args.provider);
            if provider_owned.is_some() {
                to_json(
                    &engine
                        .fork_thread_with_provider(
                            source_owned.as_deref(),
                            args.title.as_deref(),
                            provider_owned.as_deref(),
                        )
                        .await?,
                )?
            } else {
                to_json(
                    &engine
                        .fork_thread_with_title(source_owned.as_deref(), args.title.as_deref())
                        .await?,
                )?
            }
        }
        "session.create_root_thread" | "session.create_root" => {
            create_root_route(engine, params).await?
        }
        "profiles.list" | "session.list_profiles" => to_json(&engine.list_profiles().await?)?,
        "profiles.set_default" | "session.set_default_profile" => {
            let args: SetDefaultProfileParams = parse_params(params)?;
            let name = args.name.or(args.profile_id).ok_or_else(|| {
                EngineError::InvalidParams("missing string param `name`".to_string())
            })?;
            engine.set_default_profile(&name).await?;
            json!({"ok": true})
        }
        "session.create_group" | "create_group" => create_group_route(engine, params).await?,
        "session.create_remote_group" | "create_remote_group" => {
            create_remote_group_route(engine, params).await?
        }
        "session.rename_thread" => {
            let args: RenameThreadParams = parse_params(params)?;
            to_json(&engine.rename_thread(&args.thread_id, &args.title).await?)?
        }
        "session.list_threads" => to_json(&engine.list_threads().await?)?,
        "session.get_transcript" => {
            let args: OptionalThreadIdParams = parse_params(params)?;
            if let Some(tid) = args.thread_id.as_deref() {
                to_json(&engine.get_thread_transcript(tid).await?)?
            } else {
                to_json(&engine.get_transcript().await?)?
            }
        }
        "session.merge_thread" => {
            let args: MergeThreadParams = parse_params(params)?;
            let target = args.target_thread_id.or(args.target_id);
            to_json(
                &engine
                    .merge_thread_with_summary(
                        &args.thread_id,
                        target.as_deref(),
                        args.summary.as_deref(),
                    )
                    .await?,
            )?
        }
        "session.thread_metadata" => to_json(&engine.thread_metadata().await?)?,
        "session.delete_thread" => {
            let args: ThreadIdParams = parse_params(params)?;
            let next_active_thread_id = engine.delete_thread(&args.thread_id).await?;
            json!({"next_active_thread_id": next_active_thread_id})
        }
        "session.reset_thread" | "reset_thread" => {
            let args: ThreadIdParams = parse_params(params)?;
            engine.reset_thread_session(&args.thread_id).await?;
            json!({"ok": true})
        }
        "session.set_thread_cwd" | "set_thread_cwd" => {
            let args: SetThreadCwdParams = parse_params(params)?;
            let resolved = engine.set_thread_cwd(&args.thread_id, &args.cwd).await?;
            json!({"cwd": resolved})
        }
        _ => return Ok(None),
    };
    Ok(Some(value))
}
