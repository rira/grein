use std::sync::Arc;

use tokio::sync::mpsc;

use crate::app::AppAction;
use crate::engine_port::{ThreadMeta, TuiEngineEvent, TuiEnginePort};

use super::dispatch::{poll_metadata_for_stream_state, poll_metadata_to_local, RunnerLocalEvent};

async fn refresh_worktrees_and_metadata(
    engine: &dyn TuiEnginePort,
    local_ev_tx: &mpsc::UnboundedSender<RunnerLocalEvent>,
) {
    match engine.list_worktrees().await {
        Ok(entries) => {
            let _ = local_ev_tx.send(RunnerLocalEvent::WorktreesListed(entries));
        }
        Err(err) => {
            let _ = local_ev_tx.send(RunnerLocalEvent::WorktreesListFailed(err.to_string()));
        }
    }
    poll_metadata_to_local(engine, local_ev_tx).await;
}

pub(super) fn try_dispatch_workspace_action(
    engine: &Arc<dyn TuiEnginePort>,
    action: AppAction,
    local_ev_tx: &mpsc::UnboundedSender<RunnerLocalEvent>,
    pty_write_tx: &mpsc::Sender<(String, Vec<u8>)>,
    skip_metadata_poll: bool,
) -> Result<(), AppAction> {
    match action {
        AppAction::CreateTerminal {
            parent_thread_id,
            title,
            cwd,
            rows,
            cols,
        } => {
            let engine = Arc::clone(engine);
            let local_ev_tx = local_ev_tx.clone();
            tokio::spawn(async move {
                match engine
                    .create_terminal(
                        parent_thread_id.as_deref(),
                        title.as_deref(),
                        cwd.as_deref(),
                        rows,
                        cols,
                    )
                    .await
                {
                    Ok(thread) => {
                        let optimistic = ThreadMeta {
                            thread_id: thread.id.clone(),
                            parent_thread_id,
                            inherited_turn_count: 0,
                            merged: false,
                            kind: grein_core::ThreadKind::Terminal,
                            cwd: cwd.clone(),
                            git_branch: None,
                            git_remote: None,
                            git_dirty: 0,
                            custom_name: None,
                            agent_provider: None,
                            workspace_root: cwd,
                            ..ThreadMeta::default()
                        };
                        let _ =
                            local_ev_tx.send(RunnerLocalEvent::OptimisticThreadMeta(optimistic));
                        let _ = local_ev_tx.send(RunnerLocalEvent::Engine(
                            TuiEngineEvent::ThreadCreated { thread },
                        ));
                        poll_metadata_for_stream_state(
                            engine.as_ref(),
                            &local_ev_tx,
                            skip_metadata_poll,
                        )
                        .await;
                    }
                    Err(err) => {
                        let _ = local_ev_tx.send(RunnerLocalEvent::StatusNotice(format!(
                            "Create terminal failed: {err}"
                        )));
                    }
                }
            });
            Ok(())
        }
        AppAction::PtyWrite { thread_id, bytes } => {
            if let Err(err) = pty_write_tx.try_send((thread_id, bytes)) {
                use std::sync::atomic::{AtomicU64, Ordering};
                static LAST_DROP_NOTICE_MS: AtomicU64 = AtomicU64::new(0);
                tracing::warn!(error = %err, "dropping PTY write because bounded queue is full or closed");
                let now_ms = super::transcript_sync::now_epoch_ms();
                let prev = LAST_DROP_NOTICE_MS.load(Ordering::Relaxed);
                let should_notify = now_ms.saturating_sub(prev) >= 2_000
                    && LAST_DROP_NOTICE_MS
                        .compare_exchange(prev, now_ms, Ordering::Relaxed, Ordering::Relaxed)
                        .is_ok();
                if should_notify {
                    let msg = match err {
                        mpsc::error::TrySendError::Full(_) => {
                            "Terminal input queue full — dropped keystrokes".to_string()
                        }
                        mpsc::error::TrySendError::Closed(_) => {
                            "Terminal input channel closed".to_string()
                        }
                    };
                    let _ = local_ev_tx.send(RunnerLocalEvent::StatusNotice(msg));
                }
            }
            Ok(())
        }
        AppAction::PtyResize {
            thread_id,
            rows,
            cols,
        } => {
            let engine = Arc::clone(engine);
            let local_ev_tx = local_ev_tx.clone();
            tokio::spawn(async move {
                if let Err(err) = engine.pty_resize(&thread_id, rows, cols).await {
                    let _ = local_ev_tx.send(RunnerLocalEvent::StatusNotice(format!(
                        "Terminal resize failed: {err}"
                    )));
                }
            });
            Ok(())
        }
        AppAction::PtySnapshot {
            thread_id,
            rows,
            cols,
        } => {
            let engine = Arc::clone(engine);
            let local_ev_tx = local_ev_tx.clone();
            tokio::spawn(async move {
                match engine.pty_snapshot(&thread_id, rows, cols).await {
                    Ok(snapshot) => {
                        let _ = local_ev_tx.send(RunnerLocalEvent::PtySnapshotLoaded {
                            thread_id,
                            snapshot,
                        });
                    }
                    Err(err) => {
                        let _ = local_ev_tx.send(RunnerLocalEvent::StatusNotice(format!(
                            "Terminal snapshot failed: {err}"
                        )));
                    }
                }
            });
            Ok(())
        }
        AppAction::PtyScroll { thread_id, delta } => {
            let engine = Arc::clone(engine);
            let local_ev_tx = local_ev_tx.clone();
            tokio::spawn(async move {
                match engine.pty_scroll(&thread_id, delta).await {
                    Ok(snapshot) => {
                        let _ = local_ev_tx.send(RunnerLocalEvent::PtySnapshotLoaded {
                            thread_id,
                            snapshot,
                        });
                    }
                    Err(err) => {
                        let _ = local_ev_tx.send(RunnerLocalEvent::StatusNotice(format!(
                            "Terminal scroll failed: {err}"
                        )));
                    }
                }
            });
            Ok(())
        }
        AppAction::PtyRestart {
            thread_id,
            rows,
            cols,
        } => {
            let engine = Arc::clone(engine);
            let local_ev_tx = local_ev_tx.clone();
            tokio::spawn(async move {
                match engine.pty_restart(&thread_id, rows, cols).await {
                    Ok(snapshot) => {
                        let _ = local_ev_tx.send(RunnerLocalEvent::PtySnapshotLoaded {
                            thread_id,
                            snapshot,
                        });
                    }
                    Err(err) => {
                        let _ = local_ev_tx.send(RunnerLocalEvent::StatusNotice(format!(
                            "Terminal restart failed: {err}"
                        )));
                    }
                }
            });
            Ok(())
        }
        AppAction::EnsureThreadWorktree { thread_id } => {
            let engine = Arc::clone(engine);
            let local_ev_tx = local_ev_tx.clone();
            tokio::spawn(async move {
                match engine.ensure_thread_worktree(&thread_id).await {
                    Ok(path) => {
                        let _ = local_ev_tx
                            .send(RunnerLocalEvent::WorktreeReady { thread_id, path });
                        refresh_worktrees_and_metadata(engine.as_ref(), &local_ev_tx).await;
                    }
                    Err(err) => {
                        let _ = local_ev_tx.send(RunnerLocalEvent::StatusNotice(format!(
                            "Worktree failed: {err}"
                        )));
                    }
                }
            });
            Ok(())
        }
        AppAction::ListWorktrees => {
            let engine = Arc::clone(engine);
            let local_ev_tx = local_ev_tx.clone();
            tokio::spawn(async move {
                match engine.list_worktrees().await {
                    Ok(entries) => {
                        let _ = local_ev_tx.send(RunnerLocalEvent::WorktreesListed(entries));
                    }
                    Err(err) => {
                        let _ = local_ev_tx
                            .send(RunnerLocalEvent::WorktreesListFailed(err.to_string()));
                    }
                }
            });
            Ok(())
        }
        AppAction::SwitchThreadWorktree {
            thread_id,
            target_path,
        } => {
            let engine = Arc::clone(engine);
            let local_ev_tx = local_ev_tx.clone();
            tokio::spawn(async move {
                match engine
                    .switch_thread_worktree(&thread_id, &target_path)
                    .await
                {
                    Ok(path) => {
                        let _ = local_ev_tx
                            .send(RunnerLocalEvent::WorktreeSwitched { thread_id, path });
                        refresh_worktrees_and_metadata(engine.as_ref(), &local_ev_tx).await;
                    }
                    Err(err) => {
                        let _ = local_ev_tx.send(RunnerLocalEvent::StatusNotice(format!(
                            "Worktree switch failed: {err}"
                        )));
                    }
                }
            });
            Ok(())
        }
        AppAction::RemoveWorktree { path, force } => {
            let engine = Arc::clone(engine);
            let local_ev_tx = local_ev_tx.clone();
            tokio::spawn(async move {
                match engine.remove_worktree(&path, force).await {
                    Ok(()) => {
                        let _ = local_ev_tx.send(RunnerLocalEvent::WorktreeRemoved { path });
                        refresh_worktrees_and_metadata(engine.as_ref(), &local_ev_tx).await;
                    }
                    Err(err) => {
                        let _ = local_ev_tx.send(RunnerLocalEvent::StatusNotice(format!(
                            "Delete worktree failed: {err}"
                        )));
                    }
                }
            });
            Ok(())
        }
        AppAction::FetchWorktreeDiff { path } => {
            let engine = Arc::clone(engine);
            let local_ev_tx = local_ev_tx.clone();
            tokio::spawn(async move {
                match engine.worktree_diff_preview(&path).await {
                    Ok(diff) => {
                        let _ = local_ev_tx
                            .send(RunnerLocalEvent::WorktreeDiffLoaded { path, diff });
                    }
                    Err(err) => {
                        let _ = local_ev_tx.send(RunnerLocalEvent::WorktreeDiffFailed {
                            path,
                            err: err.to_string(),
                        });
                    }
                }
            });
            Ok(())
        }
        AppAction::FetchWorktreeDiffStats { thread_ids } => {
            let engine = Arc::clone(engine);
            let local_ev_tx = local_ev_tx.clone();
            tokio::spawn(async move {
                match engine.worktree_diff_stats(thread_ids.as_deref()).await {
                    Ok(stats) => {
                        let _ = local_ev_tx.send(RunnerLocalEvent::WorktreeDiffStatsLoaded(stats));
                    }
                    Err(err) => {
                        let _ = local_ev_tx.send(RunnerLocalEvent::StatusNotice(format!(
                            "Worktree stats failed: {err}"
                        )));
                    }
                }
            });
            Ok(())
        }
        AppAction::PruneWorktrees => {
            let engine = Arc::clone(engine);
            let local_ev_tx = local_ev_tx.clone();
            tokio::spawn(async move {
                match engine.prune_worktrees().await {
                    Ok(summary) => {
                        let _ = local_ev_tx.send(RunnerLocalEvent::WorktreesPruned(summary));
                        refresh_worktrees_and_metadata(engine.as_ref(), &local_ev_tx).await;
                    }
                    Err(err) => {
                        let _ = local_ev_tx.send(RunnerLocalEvent::StatusNotice(format!(
                            "Prune worktrees failed: {err}"
                        )));
                    }
                }
            });
            Ok(())
        }
        other => Err(other),
    }
}
