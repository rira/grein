use serde::Deserialize;
use serde_json::{json, Value};

use super::super::ports::GreinEngine;
use super::super::types::EngineError;
use super::{parse_params, to_json};

#[derive(Deserialize)]
struct ShellParams {
    thread_id: String,
    command: String,
}

#[derive(Deserialize)]
struct CreateTerminalParams {
    #[serde(default)]
    parent_thread_id: Option<String>,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    cwd: Option<String>,
    #[serde(default)]
    rows: Option<u16>,
    #[serde(default)]
    cols: Option<u16>,
}

#[derive(Deserialize)]
struct PtyWriteParams {
    thread_id: String,
    bytes: Vec<u8>,
}

#[derive(Deserialize)]
struct PtyResizeParams {
    thread_id: String,
    rows: u16,
    cols: u16,
}

#[derive(Deserialize)]
struct PtySnapshotParams {
    thread_id: String,
    #[serde(default)]
    rows: Option<u16>,
    #[serde(default)]
    cols: Option<u16>,
}

#[derive(Deserialize)]
struct ThreadIdParams {
    thread_id: String,
}

#[derive(Deserialize)]
struct SwitchWorktreeParams {
    thread_id: String,
    #[serde(default)]
    target_path: Option<String>,
    #[serde(default)]
    path: Option<String>,
}

#[derive(Deserialize)]
struct RemoveWorktreeParams {
    path: String,
    #[serde(default)]
    force: Option<bool>,
}

#[derive(Deserialize)]
struct PathParams {
    path: String,
}

#[derive(Default, Deserialize)]
struct WorktreeDiffStatsParams {
    #[serde(default)]
    thread_ids: Option<Vec<String>>,
}

#[derive(Deserialize)]
struct PtyScrollParams {
    thread_id: String,
    delta: isize,
}

#[derive(Deserialize)]
struct RecentPromptsParams {
    #[serde(default)]
    limit: Option<usize>,
}

#[derive(Deserialize)]
struct WorkspaceFilesParams {
    #[serde(default)]
    root: Option<String>,
}

pub(super) async fn route(
    engine: &dyn GreinEngine,
    method: &str,
    params: &Value,
) -> Result<Option<Value>, EngineError> {
    let value = match method {
        "session.shell" => {
            let args: ShellParams = parse_params(params)?;
            to_json(
                &engine
                    .run_shell_command(&args.thread_id, &args.command)
                    .await?,
            )?
        }
        "session.create_terminal" | "create_terminal" => {
            let args: CreateTerminalParams = parse_params(params)?;
            to_json(
                &engine
                    .create_terminal(
                        args.parent_thread_id.as_deref(),
                        args.title.as_deref(),
                        args.cwd.as_deref(),
                        args.rows.unwrap_or(24),
                        args.cols.unwrap_or(80),
                    )
                    .await?,
            )?
        }
        "session.pty_write" | "pty_write" => {
            let args: PtyWriteParams = parse_params(params)?;
            engine.pty_write(&args.thread_id, args.bytes).await?;
            json!({"ok": true})
        }
        "session.pty_resize" | "pty_resize" => {
            let args: PtyResizeParams = parse_params(params)?;
            engine
                .pty_resize(&args.thread_id, args.rows, args.cols)
                .await?;
            json!({"ok": true})
        }
        "session.pty_snapshot" | "pty_snapshot" => {
            let args: PtySnapshotParams = parse_params(params)?;
            to_json(
                &engine
                    .pty_snapshot(
                        &args.thread_id,
                        args.rows.unwrap_or(0),
                        args.cols.unwrap_or(0),
                    )
                    .await?,
            )?
        }
        "session.ensure_thread_worktree" | "ensure_thread_worktree" => {
            let args: ThreadIdParams = parse_params(params)?;
            let cwd = engine.ensure_thread_worktree(&args.thread_id).await?;
            json!({"cwd": cwd})
        }
        "session.list_worktrees" | "list_worktrees" => to_json(&engine.list_worktrees().await?)?,
        "session.switch_thread_worktree" | "switch_thread_worktree" => {
            let args: SwitchWorktreeParams = parse_params(params)?;
            let target_path = args.target_path.or(args.path).ok_or_else(|| {
                EngineError::InvalidParams("missing string param `target_path`".to_string())
            })?;
            let cwd = engine
                .switch_thread_worktree(&args.thread_id, &target_path)
                .await?;
            json!({"cwd": cwd})
        }
        "session.remove_worktree" | "remove_worktree" => {
            let args: RemoveWorktreeParams = parse_params(params)?;
            engine
                .remove_worktree(&args.path, args.force.unwrap_or(false))
                .await?;
            json!({"ok": true})
        }
        "session.worktree_diff_preview" | "worktree_diff_preview" => {
            let args: PathParams = parse_params(params)?;
            let diff = engine.worktree_diff_preview(&args.path).await?;
            json!({"diff": diff})
        }
        "session.worktree_diff_stats" | "worktree_diff_stats" => {
            let args: WorktreeDiffStatsParams = if params.is_null() {
                WorktreeDiffStatsParams::default()
            } else {
                parse_params(params)?
            };
            if args
                .thread_ids
                .as_ref()
                .is_some_and(|ids| ids.iter().any(|id| id.trim().is_empty()))
            {
                return Err(EngineError::InvalidParams(
                    "thread_ids entries must be non-empty".to_string(),
                ));
            }
            to_json(
                &engine
                    .worktree_diff_stats(args.thread_ids.as_deref())
                    .await?,
            )?
        }
        "session.prune_worktrees" | "prune_worktrees" => {
            let summary = engine.prune_worktrees().await?;
            json!({"summary": summary})
        }
        "session.pty_scroll" | "pty_scroll" => {
            let args: PtyScrollParams = parse_params(params)?;
            to_json(&engine.pty_scroll(&args.thread_id, args.delta).await?)?
        }
        "session.pty_restart" | "pty_restart" => {
            let args: PtySnapshotParams = parse_params(params)?;
            to_json(
                &engine
                    .pty_restart(
                        &args.thread_id,
                        args.rows.unwrap_or(24),
                        args.cols.unwrap_or(80),
                    )
                    .await?,
            )?
        }
        "session.list_recent_prompts" | "list_recent_prompts" => {
            let args: RecentPromptsParams = parse_params(params)?;
            to_json(
                &engine
                    .list_recent_user_prompts(args.limit.unwrap_or(200))
                    .await?,
            )?
        }
        "session.list_workspace_files" | "list_workspace_files" => {
            let args: WorkspaceFilesParams = parse_params(params)?;
            to_json(&engine.list_workspace_files(args.root.as_deref()).await?)?
        }
        _ => return Ok(None),
    };
    Ok(Some(value))
}
