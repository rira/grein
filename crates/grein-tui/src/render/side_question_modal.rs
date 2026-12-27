use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::num::NonZeroUsize;
use std::sync::{Arc, Mutex, OnceLock};

use lru::LruCache;
use ratatui::layout::{Position, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Clear, Paragraph};
use ratatui::Frame;

use crate::app::render_cache::theme_fingerprint;
use crate::app::{AppState, SideQuestionModal};
use crate::keymap::KeymapPreset;
use crate::markdown::{
    render_markdown_tagged_with_options, str_display_width, wrap_tagged_lines_with_meta, LineMeta,
};
use crate::selection::{apply_selection_highlight, SelectionPane};
use crate::theme::ThemePalette;

use super::chrome::truncate_single_line;
use super::layout::{rounded_block, theme_text_style};
use super::palette_modal::visible_input_window;
use super::quick_switcher_modal::centered_modal_rect;

const SPINNER_FRAMES: &[&str] = &["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];
const SIDE_QUESTION_MD_CACHE_CAPACITY: usize = 4;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct SideQuestionMdCacheKey {
    content_fp: u64,
    content_len: usize,
    wrap_width: usize,
    theme_fp: u64,
}

type SideQuestionMdCacheValue = Arc<(Vec<Line<'static>>, Vec<LineMeta>)>;
type SideQuestionMdCache = LruCache<SideQuestionMdCacheKey, SideQuestionMdCacheValue>;

static SIDE_QUESTION_MD_CACHE: OnceLock<Mutex<SideQuestionMdCache>> = OnceLock::new();

fn side_question_md_cache() -> &'static Mutex<SideQuestionMdCache> {
    SIDE_QUESTION_MD_CACHE.get_or_init(|| {
        Mutex::new(LruCache::new(
            NonZeroUsize::new(SIDE_QUESTION_MD_CACHE_CAPACITY).unwrap_or(NonZeroUsize::MIN),
        ))
    })
}

fn render_answer_cached_in(
    cache: &Mutex<SideQuestionMdCache>,
    answer: &str,
    wrap_width: usize,
    theme: &ThemePalette,
) -> SideQuestionMdCacheValue {
    let mut hasher = DefaultHasher::new();
    answer.hash(&mut hasher);
    let key = SideQuestionMdCacheKey {
        content_fp: hasher.finish(),
        content_len: answer.len(),
        wrap_width,
        theme_fp: theme_fingerprint(theme),
    };
    {
        let mut guard = cache.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(entry) = guard.get(&key) {
            return Arc::clone(entry);
        }
    }
    let tagged = render_markdown_tagged_with_options(answer, wrap_width.max(8), theme, false);
    let rendered = Arc::new(wrap_tagged_lines_with_meta(tagged, wrap_width));
    let mut guard = cache.lock().unwrap_or_else(|e| e.into_inner());
    guard.put(key, Arc::clone(&rendered));
    rendered
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SideQuestionModalHitMap {
    pub popup_area: Rect,
    pub body_area: Rect,
    pub scroll_y: u16,
    pub rendered_lines: Vec<Line<'static>>,
    pub rendered_meta: Vec<LineMeta>,
}

fn push_plain_line(lines: &mut Vec<Line<'static>>, meta: &mut Vec<LineMeta>, line: Line<'static>) {
    lines.push(line);
    meta.push(LineMeta::default());
}

fn fit_hint(candidates: &[&str], max_width: usize) -> String {
    for &cand in candidates {
        if str_display_width(cand) <= max_width {
            return cand.to_string();
        }
    }
    let fallback = candidates.last().copied().unwrap_or("");
    truncate_single_line(fallback, max_width)
}

fn side_question_footer_hint(
    preset: KeymapPreset,
    selection_active: bool,
    max_width: usize,
) -> String {
    let candidates: &[&str] = match (selection_active, preset) {
        (true, KeymapPreset::MacOs) => &[
            "Selection active · Cmd+C / Ctrl+C copy · Esc clear",
            "Cmd+C / Ctrl+C copy · Esc clear",
            "Cmd+C copy · Esc clear",
            "Cmd+C copy",
        ],
        (true, KeymapPreset::Standard) => &[
            "Selection active · Ctrl+Shift+C / Ctrl+C copy · Esc clear",
            "Ctrl+Shift+C / Ctrl+C copy · Esc clear",
            "Ctrl+Shift+C copy · Esc clear",
            "Ctrl+Shift+C copy",
        ],
        (false, KeymapPreset::MacOs) => &[
            "Enter send · PgUp/PgDn scroll · Drag/Cmd+C/Ctrl+Y copy · Esc close",
            "Enter send · PgUp/PgDn scroll · Cmd+C/Ctrl+Y copy · Esc close",
            "Enter send · Drag/Cmd+C/Ctrl+Y copy · Esc close",
            "Enter send · Cmd+C/Ctrl+Y copy · Esc close",
            "Enter send · Cmd+C copy · Esc",
        ],
        (false, KeymapPreset::Standard) => &[
            "Enter send · PgUp/PgDn scroll · Drag/Ctrl+Shift+C/Ctrl+Y copy · Esc close",
            "Enter send · PgUp/PgDn scroll · Ctrl+Shift+C/Ctrl+Y copy · Esc close",
            "Enter send · Drag/Ctrl+Shift+C/Ctrl+Y copy · Esc close",
            "Enter send · Ctrl+Shift+C/Ctrl+Y copy · Esc close",
            "Enter send · Ctrl+Shift+C copy · Esc",
            "Enter send · Ctrl+Y copy · Esc",
        ],
    };
    fit_hint(candidates, max_width)
}

pub(crate) fn side_question_popup_area(area: Rect) -> Option<Rect> {
    if area.width < 12 || area.height < 6 {
        return None;
    }
    let width = ((area.width as u32 * 4 / 5) as u16)
        .clamp(48, 104)
        .min(area.width.saturating_sub(2).max(12));
    let height = ((area.height as u32 * 3 / 4) as u16)
        .clamp(12, 34)
        .min(area.height.saturating_sub(2).max(6));
    Some(centered_modal_rect(area, width, height))
}

fn build_side_question_body_lines(
    modal: &SideQuestionModal,
    body_width: usize,
    tick_count: u64,
    theme: &ThemePalette,
) -> (Vec<Line<'static>>, Vec<LineMeta>) {
    let mut lines: Vec<Line<'static>> = Vec::new();
    let mut meta: Vec<LineMeta> = Vec::new();
    let q_style = Style::default()
        .fg(theme.accent)
        .add_modifier(Modifier::BOLD);
    let muted_style = Style::default().fg(theme.muted);
    let err_style = Style::default()
        .fg(theme.error)
        .add_modifier(Modifier::BOLD);

    if modal.exchanges.is_empty() {
        push_plain_line(
            &mut lines,
            &mut meta,
            Line::from(Span::styled(
                "Ask a read-only question below (does not modify the active thread).",
                muted_style,
            )),
        );
        return (lines, meta);
    }

    let wrap_width = body_width.max(1);
    for (idx, ex) in modal.exchanges.iter().enumerate() {
        if idx > 0 {
            push_plain_line(&mut lines, &mut meta, Line::default());
        }
        let prompt_line = format!("› {}", ex.question);
        push_plain_line(
            &mut lines,
            &mut meta,
            Line::from(Span::styled(
                truncate_single_line(&prompt_line, body_width),
                q_style,
            )),
        );
        push_plain_line(&mut lines, &mut meta, Line::default());

        if !ex.answer.trim().is_empty() {
            let cached =
                render_answer_cached_in(side_question_md_cache(), &ex.answer, wrap_width, theme);
            lines.extend(cached.0.iter().cloned());
            meta.extend(cached.1.iter().cloned());
        } else if let Some(ref err) = ex.error {
            push_plain_line(
                &mut lines,
                &mut meta,
                Line::from(Span::styled(format!("Error: {err}"), err_style)),
            );
        } else if modal.streaming && idx + 1 == modal.exchanges.len() {
            let spinner = SPINNER_FRAMES[(tick_count as usize) % SPINNER_FRAMES.len()];
            let label = if !ex.thought.trim().is_empty() {
                format!("{spinner} Thinking…")
            } else {
                format!("{spinner} Waiting for response…")
            };
            push_plain_line(
                &mut lines,
                &mut meta,
                Line::from(Span::styled(label, muted_style)),
            );
        }

        if let Some(ref err) = ex.error {
            if !ex.answer.trim().is_empty() {
                push_plain_line(&mut lines, &mut meta, Line::default());
                push_plain_line(
                    &mut lines,
                    &mut meta,
                    Line::from(Span::styled(format!("Error: {err}"), err_style)),
                );
            }
        }
    }

    debug_assert_eq!(lines.len(), meta.len());
    (lines, meta)
}

fn side_question_body_height(inner_h: u16) -> u16 {
    let footer_rows = u16::from(inner_h >= 2);
    let input_rows = u16::from(inner_h >= 3);
    inner_h.saturating_sub(footer_rows + input_rows)
}

pub(crate) fn side_question_max_scroll(
    area: Rect,
    modal: &SideQuestionModal,
    theme: &ThemePalette,
) -> u16 {
    let Some(popup) = side_question_popup_area(area) else {
        return 0;
    };
    let inner_w = popup.width.saturating_sub(2) as usize;
    let inner_h = popup.height.saturating_sub(2);
    let body_h = side_question_body_height(inner_h) as usize;
    if inner_w == 0 || body_h == 0 {
        return 0;
    }
    let (lines, _) = build_side_question_body_lines(modal, inner_w, 0, theme);
    let total = lines.len();
    total.saturating_sub(body_h).min(u16::MAX as usize) as u16
}

pub(super) fn render_side_question_modal(
    f: &mut Frame,
    area: Rect,
    modal: &SideQuestionModal,
    state: &AppState,
    theme: &ThemePalette,
) -> Option<SideQuestionModalHitMap> {
    render_side_question_modal_with_parts(
        f,
        area,
        modal,
        state.tick_count,
        state.interaction.pane_selection.as_ref(),
        state.has_copyable_side_question_selection(),
        state.ui_prefs.keymap.preset,
        theme,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn render_side_question_modal_with_parts(
    f: &mut Frame,
    area: Rect,
    modal: &SideQuestionModal,
    tick_count: u64,
    pane_selection: Option<&crate::selection::PaneSelection>,
    selection_active: bool,
    keymap_preset: KeymapPreset,
    theme: &ThemePalette,
) -> Option<SideQuestionModalHitMap> {
    let popup_area = side_question_popup_area(area)?;
    f.render_widget(Clear, popup_area);

    let status_badge = if modal.streaming {
        let spinner = SPINNER_FRAMES[(tick_count as usize) % SPINNER_FRAMES.len()];
        format!("{spinner} streaming")
    } else if modal.exchanges.is_empty() {
        "ready".to_string()
    } else {
        "done".to_string()
    };
    let title = format!(" {} · {} ", modal.mode_badge(), status_badge);
    let block = rounded_block(theme, true).title(title);
    let inner = block.inner(popup_area);
    f.render_widget(block, popup_area);

    if inner.width == 0 || inner.height == 0 {
        return None;
    }

    let footer_rows = u16::from(inner.height >= 2);
    let input_rows = u16::from(inner.height >= 3);
    let body_h = side_question_body_height(inner.height);

    let (body_lines, body_meta) =
        build_side_question_body_lines(modal, inner.width as usize, tick_count, theme);
    let max_scroll = body_lines.len().saturating_sub(body_h as usize) as u16;
    let scroll_y = if modal.auto_follow {
        max_scroll
    } else {
        modal.scroll_offset.min(max_scroll)
    };

    let body_area = Rect::new(inner.x, inner.y, inner.width, body_h);
    if body_h > 0 {
        let start = (scroll_y as usize).min(body_lines.len());
        let end = start.saturating_add(body_h as usize).min(body_lines.len());
        let visible_lines = body_lines[start..end].to_vec();
        let para = Paragraph::new(visible_lines).style(theme_text_style(theme));
        f.render_widget(para, body_area);
        if let Some(sel) = pane_selection {
            if sel.pane == SelectionPane::SideQuestion {
                apply_selection_highlight(
                    f.buffer_mut(),
                    body_area,
                    scroll_y as usize,
                    sel,
                    theme.selection_bg,
                    theme.selection_fg,
                );
            }
        }
    }

    if input_rows > 0 {
        let input_y = inner.y + body_h;
        let input_area = Rect::new(inner.x, input_y, inner.width, 1);
        let prefix = if modal.exchanges.is_empty() {
            "Ask: "
        } else {
            "Follow-up: "
        };
        let prefix_chars = prefix.chars().count();
        let avail_w = (inner.width as usize).saturating_sub(prefix_chars);
        let placeholder = if modal.streaming {
            "Waiting for response…"
        } else {
            "Type question and press Enter…"
        };
        if modal.input.buffer.is_empty() {
            let line = Line::from(vec![
                Span::styled(
                    prefix,
                    Style::default()
                        .fg(theme.accent)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    truncate_single_line(placeholder, avail_w),
                    Style::default().fg(theme.muted),
                ),
            ]);
            f.render_widget(Paragraph::new(line), input_area);
            if !modal.streaming {
                let cursor_x = (inner.x + prefix_chars as u16).min(area.x + area.width - 1);
                f.set_cursor_position(Position::new(cursor_x, input_y));
            }
        } else {
            let (visible, cursor_col) =
                visible_input_window(&modal.input.buffer, modal.input.cursor, avail_w);
            let line = Line::from(vec![
                Span::styled(
                    prefix,
                    Style::default()
                        .fg(theme.accent)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(visible, theme_text_style(theme)),
            ]);
            f.render_widget(Paragraph::new(line), input_area);
            if !modal.streaming {
                let cursor_x =
                    (inner.x + prefix_chars as u16 + cursor_col).min(area.x + area.width - 1);
                f.set_cursor_position(Position::new(cursor_x, input_y));
            }
        }
    }

    if footer_rows > 0 {
        let footer_y = inner.y + body_h + input_rows;
        let footer_area = Rect::new(inner.x, footer_y, inner.width, 1);
        let hint = side_question_footer_hint(keymap_preset, selection_active, inner.width as usize);
        let footer = Paragraph::new(Line::from(Span::styled(
            hint,
            Style::default().fg(theme.muted),
        )));
        f.render_widget(footer, footer_area);
    }

    Some(SideQuestionModalHitMap {
        popup_area,
        body_area,
        scroll_y,
        rendered_lines: body_lines,
        rendered_meta: body_meta,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::SideQuestionExchange;
    use crate::engine_port::SideQuestionContextMode;

    #[test]
    fn side_question_modal_preserves_link_ranges_across_wrapping() {
        let mut modal =
            SideQuestionModal::new(SideQuestionContextMode::Btw, None, "q-1".to_string());
        modal.exchanges.push(SideQuestionExchange {
            question: "Where is the guide?".to_string(),
            answer: "Check [docs](https://example.com/guide) and https://example.com/very/long/endpoint/path".to_string(),
            thought: String::new(),
            error: None,
        });

        let theme = ThemePalette::default();
        let (lines, meta) = build_side_question_body_lines(&modal, 28, 0, &theme);
        assert_eq!(lines.len(), meta.len());

        let docs_row = lines
            .iter()
            .position(|l| l.spans.iter().any(|s| s.content.contains("docs")))
            .expect("docs line missing");
        let docs_text: String = lines[docs_row]
            .spans
            .iter()
            .map(|s| s.content.as_ref())
            .collect();
        let docs_col =
            crate::markdown::str_display_width(&docs_text[..docs_text.find("docs").unwrap()]);
        assert_eq!(
            meta[docs_row].link_at(docs_col),
            Some("https://example.com/guide")
        );

        assert!(
            meta.iter().any(|m| {
                m.link_ranges
                    .iter()
                    .any(|r| r.url.as_ref() == "https://example.com/very/long/endpoint/path")
            }),
            "wrapped bare URL link_ranges missing from /btw modal meta"
        );
    }

    #[test]
    fn side_question_markdown_cache_hits_and_invalidates() {
        let cache = Mutex::new(LruCache::new(
            NonZeroUsize::new(SIDE_QUESTION_MD_CACHE_CAPACITY).unwrap(),
        ));
        let theme = ThemePalette::default();
        let other_theme = ThemePalette::from_preset(crate::theme::ThemePreset::CatppuccinLatte);
        let answer = "```rust\nlet x = 1;\n```\nDone.";

        let first = render_answer_cached_in(&cache, answer, 40, &theme);
        let second = render_answer_cached_in(&cache, answer, 40, &theme);
        assert!(Arc::ptr_eq(&first, &second));

        let resized = render_answer_cached_in(&cache, answer, 20, &theme);
        assert!(!Arc::ptr_eq(&first, &resized));

        let rethemed = render_answer_cached_in(&cache, answer, 40, &other_theme);
        assert!(!Arc::ptr_eq(&first, &rethemed));

        let updated = render_answer_cached_in(&cache, "Updated answer", 40, &theme);
        assert!(!Arc::ptr_eq(&first, &updated));
    }
}
