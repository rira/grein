use std::io::{self, Write};
use std::path::PathBuf;

use tokio::sync::mpsc;

use super::dispatch::RunnerLocalEvent;

fn open_no_follow_truncate(path: &std::path::Path) -> io::Result<std::fs::File> {
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(libc::O_NOFOLLOW);
    }
    #[cfg(not(unix))]
    {
        if std::fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_symlink()) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Refusing to export trace through symlink",
            ));
        }
    }
    opts.open(path).map_err(|err| {
        #[cfg(unix)]
        if err.raw_os_error() == Some(libc::ELOOP) {
            return io::Error::new(
                io::ErrorKind::InvalidInput,
                "Refusing to export trace through symlink",
            );
        }
        err
    })
}

pub(super) fn export_execution_trace_blocking(
    path: PathBuf,
    spans: &[grein_core::ExecutionSpan],
) -> io::Result<PathBuf> {
    let ndjson = grein_core::encode_spans_ndjson(spans).map_err(io::Error::other)?;
    let target_name = path
        .file_name()
        .filter(|n| !n.is_empty())
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "Invalid trace export path"))?;
    let safe_path = if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        if !parent.exists() {
            std::fs::create_dir_all(parent)?;
        }
        let canon_parent = std::fs::canonicalize(parent)?;
        canon_parent.join(target_name)
    } else {
        path
    };
    let mut file = open_no_follow_truncate(&safe_path)?;
    file.write_all(ndjson.as_bytes())?;
    file.sync_all()?;
    Ok(safe_path)
}

pub(super) fn spawn_export_execution_trace(
    path: PathBuf,
    spans: Vec<grein_core::ExecutionSpan>,
    local_ev_tx: mpsc::UnboundedSender<RunnerLocalEvent>,
) -> tokio::task::JoinHandle<()> {
    let count = spans.len();
    tokio::spawn(async move {
        let write_res =
            tokio::task::spawn_blocking(move || export_execution_trace_blocking(path, &spans))
                .await;
        match write_res {
            Ok(Ok(saved_path)) => {
                let _ = local_ev_tx.send(RunnerLocalEvent::StatusNotice(format!(
                    "Exported {count} spans to {}",
                    saved_path.display()
                )));
            }
            Ok(Err(err)) => {
                let _ = local_ev_tx.send(RunnerLocalEvent::StatusNotice(format!(
                    "Failed to export trace: {err}"
                )));
            }
            Err(err) => {
                let _ = local_ev_tx.send(RunnerLocalEvent::StatusNotice(format!(
                    "Failed to export trace: {err}"
                )));
            }
        }
    })
}
