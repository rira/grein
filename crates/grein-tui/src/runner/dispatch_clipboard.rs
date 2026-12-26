use std::sync::Arc;

use tokio::sync::mpsc;

use crate::clipboard::{is_image_validation_error, ClipboardPort};

use super::dispatch::RunnerLocalEvent;

pub(super) fn spawn_copy_to_clipboard(
    clipboard: Arc<dyn ClipboardPort>,
    kind: String,
    text: String,
    osc52_copied: bool,
    local_ev_tx: mpsc::UnboundedSender<RunnerLocalEvent>,
    prev_done: Option<tokio::sync::oneshot::Receiver<()>>,
    done_tx: tokio::sync::oneshot::Sender<()>,
) -> tokio::task::JoinHandle<()> {
    let char_count = text.chars().count();
    tokio::spawn(async move {
        if let Some(prev) = prev_done {
            let _ = prev.await;
        }
        let result = tokio::task::spawn_blocking(move || clipboard.copy_native_only(&text)).await;
        let _ = done_tx.send(());
        match result {
            Ok(Ok(backend)) => {
                let _ = local_ev_tx.send(RunnerLocalEvent::StatusNotice(format!(
                    "Copied {kind} ({char_count} chars) via {backend}"
                )));
            }
            Ok(Err(err)) => {
                if !osc52_copied {
                    let _ = local_ev_tx.send(RunnerLocalEvent::StatusNotice(format!(
                        "Copy failed for {kind} ({char_count} chars): {err}"
                    )));
                }
            }
            Err(join_err) => {
                if !osc52_copied {
                    let _ = local_ev_tx.send(RunnerLocalEvent::StatusNotice(format!(
                        "Copy failed for {kind} ({char_count} chars): {join_err}"
                    )));
                }
            }
        }
    })
}

fn read_primary_or_clipboard_blocking(
    clipboard: &dyn ClipboardPort,
) -> (Option<String>, Option<String>) {
    match clipboard.read_primary() {
        Ok(s) if !s.is_empty() => (Some(s), None),
        Ok(_) => (Some(clipboard.read_clipboard().unwrap_or_default()), None),
        Err(_) => match clipboard.read_clipboard() {
            Ok(s) => (Some(s), None),
            Err(err) => (None, Some(err)),
        },
    }
}

fn read_clipboard_blocking(
    clipboard: &dyn ClipboardPort,
    prefer_image: bool,
) -> (
    Option<grein_core::ImageAttachment>,
    Option<String>,
    Option<String>,
) {
    if prefer_image {
        match clipboard.read_image() {
            Ok(Some(att)) => return (Some(att), None, None),
            Ok(None) => {}
            Err(img_err) => {
                if is_image_validation_error(&img_err) {
                    return (None, None, Some(img_err));
                }
                return match clipboard.read_clipboard() {
                    Ok(s) if !s.is_empty() => (None, Some(s), None),
                    Ok(_) | Err(_) => (None, None, Some(img_err)),
                };
            }
        }
    }
    match clipboard.read_clipboard() {
        Ok(s) => (None, Some(s), None),
        Err(err) => (None, None, Some(err)),
    }
}

pub(super) fn spawn_paste_clipboard(
    clipboard: Arc<dyn ClipboardPort>,
    prefer_image: bool,
    primary: bool,
    token: u64,
    target: crate::app::PasteTarget,
    local_ev_tx: mpsc::UnboundedSender<RunnerLocalEvent>,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let res = tokio::task::spawn_blocking(move || {
            if primary {
                let (text, err) = read_primary_or_clipboard_blocking(clipboard.as_ref());
                (None, text, err)
            } else {
                read_clipboard_blocking(clipboard.as_ref(), prefer_image)
            }
        })
        .await;
        let event = match res {
            Ok((image, text, err)) => RunnerLocalEvent::ClipboardPasted {
                token,
                target: Some(target),
                prefer_image,
                primary,
                image,
                text,
                err,
            },
            Err(join_err) => RunnerLocalEvent::ClipboardPasted {
                token,
                target: Some(target),
                prefer_image,
                primary,
                image: None,
                text: None,
                err: Some(join_err.to_string()),
            },
        };
        let _ = local_ev_tx.send(event);
    })
}

pub(super) fn spawn_read_image_path(
    path: std::path::PathBuf,
    fallback_text: String,
    target: crate::app::PasteTarget,
    local_ev_tx: mpsc::UnboundedSender<RunnerLocalEvent>,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let res = tokio::task::spawn_blocking(move || {
            crate::app::read_image_from_path_blocking(&path)
        })
        .await;
        let event = match res {
            Ok(Ok(image)) => RunnerLocalEvent::PastedImagePathResolved {
                target,
                image,
                fallback_text,
                err: None,
            },
            Ok(Err(err)) => RunnerLocalEvent::PastedImagePathResolved {
                target,
                image: None,
                fallback_text,
                err: Some(err),
            },
            Err(join_err) => RunnerLocalEvent::PastedImagePathResolved {
                target,
                image: None,
                fallback_text,
                err: Some(join_err.to_string()),
            },
        };
        let _ = local_ev_tx.send(event);
    })
}
