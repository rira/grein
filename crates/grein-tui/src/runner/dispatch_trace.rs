use std::io::{self, Write};
use std::path::PathBuf;

fn open_no_follow_truncate(path: &std::path::Path) -> io::Result<std::fs::File> {
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(not(unix))]
    {
        if let Ok(meta) = std::fs::symlink_metadata(path) {
            if meta.file_type().is_symlink() || !meta.is_file() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "Refusing to export trace through symlink or non-regular file",
                ));
            }
        }
    }
    let file = opts.open(path).map_err(|err| {
        #[cfg(unix)]
        if matches!(err.raw_os_error(), Some(libc::ELOOP) | Some(libc::ENXIO)) {
            return io::Error::new(
                io::ErrorKind::InvalidInput,
                "Refusing to export trace through symlink or non-regular file",
            );
        }
        err
    })?;
    if !file.metadata()?.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Refusing to export trace to non-regular file",
        ));
    }
    file.set_len(0)?;
    Ok(file)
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
