use std::path::{Path, PathBuf};

use crate::clipboard::is_image_validation_error;

use super::types::{App, AppAction, FocusedPane};

pub(super) fn attachment_size_kb(att: &grein_core::ImageAttachment) -> usize {
    let raw = att
        .data_base64
        .split_once(";base64,")
        .map_or(att.data_base64.as_str(), |(_, b)| b)
        .trim();
    if raw.is_empty() {
        return 0;
    }
    let padding = raw.bytes().rev().take(2).filter(|&b| b == b'=').count();
    let decoded = (raw.len() * 3 / 4).saturating_sub(padding);
    if decoded == 0 {
        0
    } else {
        decoded.div_ceil(1024).max(1)
    }
}

fn decode_percent_encoded_path(raw: &str) -> Option<String> {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hi = (bytes[i + 1] as char).to_digit(16);
            let lo = (bytes[i + 2] as char).to_digit(16);
            if let (Some(h), Some(l)) = (hi, lo) {
                out.push(((h << 4) | l) as u8);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8(out).ok()
}

fn decode_file_uri(uri: &str) -> Option<String> {
    let rest = uri.get(7..)?;
    let path_part = if rest
        .get(..10)
        .is_some_and(|p| p.eq_ignore_ascii_case("localhost/"))
    {
        &rest[9..]
    } else if rest.starts_with('/') {
        rest
    } else {
        return None;
    };
    decode_percent_encoded_path(path_part)
}

fn unescape_double_quoted(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            if let Some(next) = chars.next() {
                if matches!(next, '"' | '\\' | '$' | '`') {
                    out.push(next);
                } else {
                    out.push('\\');
                    out.push(next);
                }
            } else {
                out.push('\\');
            }
        } else {
            out.push(ch);
        }
    }
    out
}

fn unescape_shell_path(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            if let Some(next) = chars.next() {
                out.push(next);
            } else {
                out.push('\\');
            }
        } else {
            out.push(ch);
        }
    }
    out
}

fn expand_home_prefix(candidate: &str) -> Option<PathBuf> {
    let home = std::env::var_os("HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from);
    crate::autocomplete::provider::shell_path::expand_tilde_with_home(candidate, home.as_deref())
}

fn has_supported_image_extension(path: &Path) -> bool {
    let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
        return false;
    };
    matches!(
        ext.to_ascii_lowercase().as_str(),
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" | "tif" | "tiff" | "heic" | "heif"
    )
}

fn parse_local_image_path_candidate(text: &str) -> Option<PathBuf> {
    let trimmed = text.trim();
    if trimmed.is_empty() || trimmed.contains('\n') || trimmed.contains('\r') {
        return None;
    }
    let decoded = if trimmed.len() >= 2 && trimmed.starts_with('\'') && trimmed.ends_with('\'') {
        trimmed[1..trimmed.len() - 1].replace("'\\''", "'")
    } else if trimmed.len() >= 2 && trimmed.starts_with('"') && trimmed.ends_with('"') {
        unescape_double_quoted(&trimmed[1..trimmed.len() - 1])
    } else if trimmed
        .get(..7)
        .is_some_and(|p| p.eq_ignore_ascii_case("file://"))
    {
        decode_file_uri(trimmed)?
    } else {
        unescape_shell_path(trimmed)
    };
    expand_home_prefix(&decoded)
}

pub(super) fn try_attach_image_from_pasted_path(
    text: &str,
) -> Result<Option<grein_core::ImageAttachment>, String> {
    let Some(path) = parse_local_image_path_candidate(text) else {
        return Ok(None);
    };
    if !has_supported_image_extension(&path) {
        return Ok(None);
    }
    let Ok(meta) = std::fs::metadata(&path) else {
        return Ok(None);
    };
    if !meta.is_file() {
        return Ok(None);
    }
    if meta.len() > crate::clipboard::MAX_CLIPBOARD_IMAGE_BYTES as u64 {
        return Err(format!(
            "clipboard image exceeds 10 MiB limit ({} bytes)",
            meta.len()
        ));
    }
    let Ok(bytes) = std::fs::read(&path) else {
        return Ok(None);
    };
    if crate::clipboard::detect_image_mime_type(&bytes).is_none() {
        return Ok(None);
    }
    let mut attachment = match crate::clipboard::encode_image_attachment(&bytes)? {
        Some(att) => att,
        None => return Ok(None),
    };
    attachment.label = path
        .file_name()
        .and_then(|name| name.to_str())
        .map(str::to_string);
    Ok(Some(attachment))
}

impl App {
    pub(super) fn can_attach_image_in_composer(&self) -> bool {
        !self.has_active_modal()
            && !self.interaction.transcript_search.editing
            && self.interaction.focused_pane == FocusedPane::Composer
            && !self.active_is_group()
            && !self.active_is_terminal()
    }

    pub(super) fn push_attached_image(&mut self, att: grein_core::ImageAttachment) {
        let kb = attachment_size_kb(&att);
        let mime = att.mime_type.clone();
        self.composer.pending_attachments.push(att);
        self.interaction.status_notice = Some(format!("Attached {mime} ({kb} KB)"));
        self.sync_focus_out();
    }

    pub(super) fn try_paste_clipboard_image(&mut self) -> Option<Result<(), String>> {
        match self.services.clipboard.read_image() {
            Ok(Some(att)) => {
                self.push_attached_image(att);
                Some(Ok(()))
            }
            Ok(None) => None,
            Err(err) => Some(Err(err)),
        }
    }

    pub(super) fn paste_from_clipboard(&mut self) -> bool {
        if self.ui_prefs.async_clipboard {
            let prefer_image = self.can_attach_image_in_composer();
            self.pending_actions.push_back(AppAction::PasteClipboard {
                prefer_image,
                primary: false,
            });
            return true;
        }
        if self.can_attach_image_in_composer() {
            match self.try_paste_clipboard_image() {
                Some(Ok(())) => return true,
                Some(Err(img_err)) => {
                    if is_image_validation_error(&img_err) {
                        self.interaction.status_notice = Some(format!("Paste failed: {img_err}"));
                        return false;
                    }
                    return match self.services.clipboard.read_clipboard() {
                        Ok(text) if !text.is_empty() => self.handle_paste_event(&text),
                        Ok(_) | Err(_) => {
                            self.interaction.status_notice = Some(format!("Paste failed: {img_err}"));
                            false
                        }
                    };
                }
                None => {}
            }
        }
        match self.services.clipboard.read_clipboard() {
            Ok(text) if !text.is_empty() => self.handle_paste_event(&text),
            Ok(_) => {
                self.interaction.status_notice = Some("Clipboard is empty".to_string());
                false
            }
            Err(err) => {
                self.interaction.status_notice = Some(format!("Paste failed: {err}"));
                false
            }
        }
    }

    pub(super) fn paste_primary_or_clipboard(&mut self) -> bool {
        if self.ui_prefs.async_clipboard {
            self.pending_actions.push_back(AppAction::PasteClipboard {
                prefer_image: false,
                primary: true,
            });
            return true;
        }
        match self.read_primary_or_clipboard() {
            Ok(text) if !text.is_empty() => self.handle_paste_event(&text),
            Ok(_) => true,
            Err(err) => {
                self.interaction.status_notice = Some(format!("Paste failed: {err}"));
                false
            }
        }
    }

    pub fn apply_clipboard_pasted(
        &mut self,
        prefer_image: bool,
        primary: bool,
        image: Option<grein_core::ImageAttachment>,
        text: Option<String>,
        err: Option<String>,
    ) -> bool {
        if let Some(att) = image {
            if self.can_attach_image_in_composer() {
                self.push_attached_image(att);
                return true;
            }
            return false;
        }
        if let Some(err_msg) = err {
            self.interaction.status_notice = Some(format!("Paste failed: {err_msg}"));
            return false;
        }
        match text {
            Some(t) if !t.is_empty() => self.handle_paste_event(&t),
            Some(_) => {
                if !primary {
                    self.interaction.status_notice = Some("Clipboard is empty".to_string());
                }
                false
            }
            None => {
                if prefer_image && !primary {
                    self.interaction.status_notice = Some("Clipboard is empty".to_string());
                }
                false
            }
        }
    }

}
