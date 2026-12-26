use std::path::{Path, PathBuf};

use crate::clipboard::is_image_validation_error;

use super::types::{
    App, AppAction, FocusedPane, OverlayModal, PasteModalTag, PasteTarget, SidebarView,
};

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

pub(super) fn parse_local_image_path_candidate(text: &str) -> Option<PathBuf> {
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
    expand_home_prefix(&decoded).filter(|p| has_supported_image_extension(p))
}

pub(crate) fn read_image_from_path_blocking(
    path: &Path,
) -> Result<Option<grein_core::ImageAttachment>, String> {
    use std::io::Read as _;

    if !has_supported_image_extension(path) {
        return Ok(None);
    }
    #[cfg(unix)]
    let file = {
        use std::os::unix::fs::OpenOptionsExt as _;
        match std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(path)
        {
            Ok(f) => f,
            Err(err)
                if matches!(
                    err.raw_os_error(),
                    Some(libc::ELOOP) | Some(libc::ENXIO)
                ) =>
            {
                return Ok(None);
            }
            Err(_) => return Ok(None),
        }
    };
    #[cfg(not(unix))]
    let file = {
        let Ok(sym_meta) = std::fs::symlink_metadata(path) else {
            return Ok(None);
        };
        if sym_meta.file_type().is_symlink() || !sym_meta.is_file() {
            return Ok(None);
        }
        let Ok(f) = std::fs::File::open(path) else {
            return Ok(None);
        };
        f
    };
    let Ok(meta) = file.metadata() else {
        return Ok(None);
    };
    if !meta.is_file() {
        return Ok(None);
    }
    let limit = crate::clipboard::MAX_CLIPBOARD_IMAGE_BYTES as u64;
    if meta.len() > limit {
        return Err(format!(
            "clipboard image exceeds 10 MiB limit ({} bytes)",
            meta.len()
        ));
    }
    let mut bytes = Vec::new();
    if file.take(limit.saturating_add(1)).read_to_end(&mut bytes).is_err() {
        return Ok(None);
    }
    if bytes.len() as u64 > limit {
        return Err(format!(
            "clipboard image exceeds 10 MiB limit ({} bytes)",
            bytes.len()
        ));
    }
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

pub(crate) fn try_attach_image_from_pasted_path(
    text: &str,
) -> Result<Option<grein_core::ImageAttachment>, String> {
    let Some(path) = parse_local_image_path_candidate(text) else {
        return Ok(None);
    };
    read_image_from_path_blocking(&path)
}

impl App {
    pub(super) fn can_attach_image_in_composer(&self) -> bool {
        !self.has_active_modal()
            && !self.is_focused_snapshots_active()
            && !self.interaction.transcript_search.editing
            && self.interaction.focused_pane == FocusedPane::Composer
            && !self.active_is_group()
            && !self.active_is_terminal()
            && self.composer.editing_queued.is_none()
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

    pub(crate) fn current_paste_modal_tag(&self) -> PasteModalTag {
        match self.modals.active.as_ref() {
            Some(OverlayModal::Settings(s)) if s.color_input.is_some() => {
                PasteModalTag::SettingsColorInput
            }
            Some(OverlayModal::Palette(_)) => PasteModalTag::Palette,
            Some(OverlayModal::SessionPicker(_)) => PasteModalTag::SessionPicker,
            Some(OverlayModal::QuickSwitcher(_)) => PasteModalTag::QuickSwitcher,
            Some(OverlayModal::Help(h)) if h.filter_active => PasteModalTag::HelpFilter,
            Some(OverlayModal::SideQuestion(_)) => PasteModalTag::SideQuestion,
            Some(OverlayModal::RaceLaunch(_)) => PasteModalTag::RaceLaunch,
            Some(OverlayModal::ConfigPicker(_)) => PasteModalTag::ConfigPicker,
            Some(OverlayModal::AgentPicker(_)) => PasteModalTag::AgentPicker,
            _ if self.interaction.rename_prompt.is_some() => PasteModalTag::RenamePrompt,
            _ if self.worktree_panel.sidebar_view == SidebarView::Worktrees
                && self.worktree_panel.worktree_filter_active =>
            {
                PasteModalTag::WorktreeFilter
            }
            _ if self.interaction.transcript_search.editing => PasteModalTag::TranscriptSearch,
            _ => PasteModalTag::None,
        }
    }

    pub(crate) fn sync_paste_context_generation(&mut self) {
        let current = (
            self.thread_store.active_thread_id.clone(),
            self.interaction.focused_pane,
            self.current_paste_modal_tag(),
        );
        if self.interaction.last_observed_paste_context.as_ref() != Some(&current) {
            self.interaction.last_observed_paste_context = Some(current);
            self.interaction.paste_context_generation =
                self.interaction.paste_context_generation.wrapping_add(1);
        }
    }

    pub(crate) fn bump_paste_context_generation(&mut self) {
        let current = (
            self.thread_store.active_thread_id.clone(),
            self.interaction.focused_pane,
            self.current_paste_modal_tag(),
        );
        self.interaction.last_observed_paste_context = Some(current);
        self.interaction.paste_context_generation =
            self.interaction.paste_context_generation.wrapping_add(1);
    }

    pub(crate) fn capture_paste_target(&mut self) -> PasteTarget {
        self.sync_paste_context_generation();
        PasteTarget {
            target_thread_id: self.thread_store.active_thread_id.clone(),
            target_pane: self.interaction.focused_pane,
            modal_tag: self.current_paste_modal_tag(),
            generation: self.interaction.paste_context_generation,
        }
    }

    pub(crate) fn queue_async_clipboard_paste(&mut self, prefer_image: bool, primary: bool) {
        let target = self.capture_paste_target();
        self.interaction.pending_paste_targets.push_back(target);
        self.pending_actions.push_back(AppAction::PasteClipboard {
            prefer_image,
            primary,
        });
    }

    pub(crate) fn queue_async_read_image_path(&mut self, path: PathBuf, fallback_text: String) {
        let target = self.capture_paste_target();
        self.interaction.pending_paste_targets.push_back(target);
        self.pending_actions.push_back(AppAction::ReadPastedImagePath {
            path,
            fallback_text,
        });
    }

    pub fn apply_pasted_image_path_for_target(
        &mut self,
        target: &PasteTarget,
        image: Option<grein_core::ImageAttachment>,
        fallback_text: &str,
        err: Option<String>,
    ) -> bool {
        if !self.matches_paste_target(target) {
            return false;
        }
        if let Some(att) = image {
            if self.can_attach_image_in_composer() {
                self.push_attached_image(att);
                return true;
            }
            if self.composer.editing_queued.is_some() {
                self.interaction.status_notice =
                    Some("Finish or cancel queued edit before attaching images".to_string());
            }
            return false;
        }
        if let Some(err_msg) = err {
            self.interaction.status_notice = Some(format!("Paste failed: {err_msg}"));
            return false;
        }
        self.insert_pasted_text_without_image_probe(fallback_text)
    }

    pub(crate) fn take_pending_paste_target(&mut self) -> PasteTarget {
        if let Some(target) = self.interaction.pending_paste_targets.pop_front() {
            target
        } else {
            self.capture_paste_target()
        }
    }

    pub(crate) fn matches_paste_target(&mut self, target: &PasteTarget) -> bool {
        self.sync_paste_context_generation();
        target.target_thread_id == self.thread_store.active_thread_id
            && target.target_pane == self.interaction.focused_pane
            && target.modal_tag == self.current_paste_modal_tag()
            && target.generation == self.interaction.paste_context_generation
    }

    pub(super) fn paste_from_clipboard(&mut self) -> bool {
        if self.ui_prefs.async_clipboard {
            let prefer_image = self.can_attach_image_in_composer();
            self.queue_async_clipboard_paste(prefer_image, false);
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
            self.queue_async_clipboard_paste(false, true);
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

    pub fn apply_clipboard_pasted_for_target(
        &mut self,
        target: &PasteTarget,
        prefer_image: bool,
        primary: bool,
        image: Option<grein_core::ImageAttachment>,
        text: Option<String>,
        err: Option<String>,
    ) -> bool {
        if !self.matches_paste_target(target) {
            return false;
        }
        self.apply_clipboard_pasted(prefer_image, primary, image, text, err)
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
            if self.composer.editing_queued.is_some() {
                self.interaction.status_notice =
                    Some("Finish or cancel queued edit before attaching images".to_string());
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
