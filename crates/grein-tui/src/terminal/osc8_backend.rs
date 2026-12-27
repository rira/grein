use std::io::{self, Write};
use std::mem::ManuallyDrop;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use ratatui::backend::{Backend, ClearType, CrosstermBackend, WindowSize};
use ratatui::buffer::Cell;
use ratatui::layout::{Position, Size};
use unicode_width::UnicodeWidthStr;

const MAX_OSC8_URL_BYTES: usize = 4096;
const OSC8_CLOSE_SEQ: &[u8] = b"\x1b]8;;\x1b\\";
const SYNC_OUTPUT_START_SEQ: &[u8] = b"\x1b[?2026h";
const SYNC_OUTPUT_END_SEQ: &[u8] = b"\x1b[?2026l";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScreenLinkRun {
    pub row: u16,
    pub col_start: u16,
    pub col_end: u16,
    pub url: Arc<str>,
}

impl ScreenLinkRun {
    pub fn new(row: u16, col_start: u16, col_end: u16, url: impl Into<Arc<str>>) -> Self {
        Self {
            row,
            col_start,
            col_end,
            url: url.into(),
        }
    }

    pub fn contains(&self, col: u16, row: u16) -> bool {
        self.row == row && col >= self.col_start && col <= self.col_end
    }
}

pub fn sanitize_osc8_url(raw: &str) -> Option<&str> {
    let clean = crate::markdown::sanitize_link_url(raw)?;
    (clean.len() <= MAX_OSC8_URL_BYTES).then_some(clean)
}

#[derive(Debug, Clone, Default)]
pub struct ScreenLinkOverlay {
    runs: Arc<Mutex<Vec<ScreenLinkRun>>>,
    has_runs: Arc<AtomicBool>,
}

impl PartialEq for ScreenLinkOverlay {
    fn eq(&self, other: &Self) -> bool {
        if Arc::ptr_eq(&self.runs, &other.runs) {
            return true;
        }
        match (self.runs.lock(), other.runs.lock()) {
            (Ok(a), Ok(b)) => *a == *b,
            _ => false,
        }
    }
}

impl Eq for ScreenLinkOverlay {}

impl ScreenLinkOverlay {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn has_runs(&self) -> bool {
        self.has_runs.load(Ordering::Relaxed)
    }

    pub fn replace(&self, runs: Vec<ScreenLinkRun>) {
        let mut valid: Vec<ScreenLinkRun> = runs
            .into_iter()
            .filter_map(|run| {
                if run.col_start > run.col_end {
                    return None;
                }
                let clean = sanitize_osc8_url(&run.url)?;
                let url = if clean.len() == run.url.len() {
                    run.url
                } else {
                    Arc::<str>::from(clean)
                };
                Some(ScreenLinkRun {
                    row: run.row,
                    col_start: run.col_start,
                    col_end: run.col_end,
                    url,
                })
            })
            .collect();
        valid.sort_by_key(|r| (r.row, r.col_start, r.col_end));
        let non_empty = !valid.is_empty();
        if let Ok(mut guard) = self.runs.lock() {
            *guard = valid;
            self.has_runs.store(non_empty, Ordering::Relaxed);
        }
    }

    pub fn sync(&self, runs: Vec<ScreenLinkRun>) {
        if runs.is_empty() && !self.has_runs() {
            return;
        }
        self.replace(runs);
    }

    pub fn push(&self, run: ScreenLinkRun) {
        if run.col_start > run.col_end {
            return;
        }
        let Some(clean) = sanitize_osc8_url(&run.url) else {
            return;
        };
        let url = if clean.len() == run.url.len() {
            run.url
        } else {
            Arc::<str>::from(clean)
        };
        if let Ok(mut guard) = self.runs.lock() {
            guard.push(ScreenLinkRun {
                row: run.row,
                col_start: run.col_start,
                col_end: run.col_end,
                url,
            });
            guard.sort_by_key(|r| (r.row, r.col_start, r.col_end));
            self.has_runs.store(true, Ordering::Relaxed);
        }
    }

    pub fn clear(&self) {
        if !self.has_runs() {
            return;
        }
        if let Ok(mut guard) = self.runs.lock() {
            guard.clear();
            self.has_runs.store(false, Ordering::Relaxed);
        }
    }

    pub fn snapshot(&self) -> Vec<ScreenLinkRun> {
        if !self.has_runs() {
            return Vec::new();
        }
        self.runs
            .lock()
            .map(|guard| guard.clone())
            .unwrap_or_default()
    }

    pub fn lookup(&self, col: u16, row: u16) -> Option<Arc<str>> {
        if !self.has_runs() {
            return None;
        }
        let guard = self.runs.lock().ok()?;
        find_run_url(&guard, col, row).map(Arc::clone)
    }
}

fn find_run_url(runs: &[ScreenLinkRun], col: u16, row: u16) -> Option<&Arc<str>> {
    let start = runs.partition_point(|r| r.row < row);
    for run in &runs[start..] {
        if run.row != row || run.col_start > col {
            break;
        }
        if col <= run.col_end {
            return Some(&run.url);
        }
    }
    None
}

pub trait RawOscWriter {
    fn write_osc_bytes(&mut self, bytes: &[u8]) -> io::Result<()>;
}

impl<W: Write> RawOscWriter for CrosstermBackend<W> {
    fn write_osc_bytes(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.write_all(bytes)
    }
}

pub struct Osc8Backend<B> {
    inner: ManuallyDrop<B>,
    overlay: ScreenLinkOverlay,
    enabled: bool,
    sync_output: bool,
    sync_frame_open: bool,
    sync_close: Option<fn(&mut B)>,
}

fn close_sync_frame<B: Backend + RawOscWriter>(inner: &mut B) {
    let _ = inner.write_osc_bytes(SYNC_OUTPUT_END_SEQ);
    let _ = inner.flush();
}

impl<B> Drop for Osc8Backend<B> {
    fn drop(&mut self) {
        self.close_sync_frame();
        // SAFETY: `inner` is dropped exactly once here; `into_inner` wraps `self` in
        // `ManuallyDrop` so `Drop` never runs after ownership of `inner` is moved out.
        unsafe {
            ManuallyDrop::drop(&mut self.inner);
        }
    }
}

impl<B> Osc8Backend<B> {
    pub fn new(inner: B, overlay: ScreenLinkOverlay, enabled: bool) -> Self {
        Self {
            inner: ManuallyDrop::new(inner),
            overlay,
            enabled,
            sync_output: false,
            sync_frame_open: false,
            sync_close: None,
        }
    }

    pub fn close_sync_frame(&mut self) {
        if self.sync_frame_open {
            self.sync_frame_open = false;
            if let Some(close) = self.sync_close {
                close(&mut self.inner);
            }
        }
    }

    pub fn inner(&self) -> &B {
        &self.inner
    }

    pub fn inner_mut(&mut self) -> &mut B {
        &mut self.inner
    }

    pub fn into_inner(mut self) -> B {
        self.close_sync_frame();
        let mut me = ManuallyDrop::new(self);
        // SAFETY: `me` is wrapped in `ManuallyDrop` so `Osc8Backend::drop` will not run.
        // `me.inner` is moved out exactly once into a local before `me.overlay` is dropped
        // in place exactly once (preventing leaks of its `Arc` fields). All remaining fields
        // (`enabled`, `sync_output`, `sync_frame_open`, `sync_close`) are `Copy`.
        unsafe {
            let inner = ManuallyDrop::take(&mut me.inner);
            std::ptr::drop_in_place(&mut me.overlay);
            inner
        }
    }

    pub fn is_enabled(&self) -> bool {
        self.enabled
    }

    pub fn set_enabled(&mut self, enabled: bool) {
        self.enabled = enabled;
    }

    pub fn overlay(&self) -> &ScreenLinkOverlay {
        &self.overlay
    }
}

fn write_osc8_open<W: RawOscWriter>(writer: &mut W, url: &str) -> io::Result<()> {
    let mut seq = Vec::with_capacity(7 + url.len());
    seq.extend_from_slice(b"\x1b]8;;");
    seq.extend_from_slice(url.as_bytes());
    seq.extend_from_slice(b"\x1b\\");
    writer.write_osc_bytes(&seq)
}

impl<B> Osc8Backend<B>
where
    B: Backend + RawOscWriter,
{
    pub fn with_sync_output(mut self, enabled: bool) -> Self {
        self.sync_output = enabled;
        self.sync_close = enabled.then_some(close_sync_frame::<B> as fn(&mut B));
        self
    }

    fn begin_sync_frame(&mut self) -> io::Result<()> {
        if self.sync_output && !self.sync_frame_open {
            self.inner_mut().write_osc_bytes(SYNC_OUTPUT_START_SEQ)?;
            self.sync_frame_open = true;
        }
        Ok(())
    }

    fn flush_batch(
        &mut self,
        batch: &mut Vec<(u16, u16, &Cell)>,
        osc_open: &mut bool,
    ) -> io::Result<()> {
        if !batch.is_empty() {
            self.inner_mut().draw(batch.drain(..))?;
        }
        if *osc_open {
            self.inner_mut().write_osc_bytes(OSC8_CLOSE_SEQ)?;
            *osc_open = false;
        }
        Ok(())
    }

    fn draw_with_runs<'a, I>(&mut self, content: I, runs: &[ScreenLinkRun]) -> io::Result<()>
    where
        I: Iterator<Item = (u16, u16, &'a Cell)>,
    {
        let mut batch: Vec<(u16, u16, &'a Cell)> = Vec::new();
        let mut batch_url: Option<&str> = None;
        let mut last_cell: Option<(u16, u16, u16)> = None;
        let mut osc_open = false;

        let res: io::Result<()> = (|| {
            for (x, y, cell) in content {
                let cell_w = UnicodeWidthStr::width(cell.symbol()).max(1) as u16;
                let link_url: Option<&str> = find_run_url(runs, x, y).map(|u| &**u);
                let is_contiguous = matches!(
                    last_cell,
                    Some((lx, ly, lw)) if y == ly && x == lx.saturating_add(lw)
                );

                let same_plain_group = link_url.is_none() && batch_url.is_none();
                let same_contiguous_link = link_url.is_some()
                    && link_url == batch_url
                    && (is_contiguous || batch.is_empty());

                if same_plain_group || same_contiguous_link {
                    batch.push((x, y, cell));
                } else {
                    self.flush_batch(&mut batch, &mut osc_open)?;
                    batch_url = link_url;
                    if let Some(url) = link_url {
                        write_osc8_open(self.inner_mut(), url)?;
                        osc_open = true;
                    }
                    batch.push((x, y, cell));
                }
                last_cell = Some((x, y, cell_w));
            }
            self.flush_batch(&mut batch, &mut osc_open)
        })();

        if res.is_err() && osc_open {
            let _ = self.inner_mut().write_osc_bytes(OSC8_CLOSE_SEQ);
        }
        res
    }
}

impl<B> Backend for Osc8Backend<B>
where
    B: Backend + RawOscWriter,
{
    fn draw<'a, I>(&mut self, content: I) -> io::Result<()>
    where
        I: Iterator<Item = (u16, u16, &'a Cell)>,
    {
        self.begin_sync_frame()?;
        if !self.enabled || !self.overlay.has_runs() {
            return self.inner_mut().draw(content);
        }
        let runs = self.overlay.snapshot();
        if runs.is_empty() {
            return self.inner_mut().draw(content);
        }
        self.draw_with_runs(content, &runs)
    }

    fn append_lines(&mut self, n: u16) -> io::Result<()> {
        self.inner_mut().append_lines(n)
    }

    fn hide_cursor(&mut self) -> io::Result<()> {
        self.inner_mut().hide_cursor()
    }

    fn show_cursor(&mut self) -> io::Result<()> {
        self.inner_mut().show_cursor()
    }

    fn get_cursor_position(&mut self) -> io::Result<Position> {
        self.inner_mut().get_cursor_position()
    }

    fn set_cursor_position<P: Into<Position>>(&mut self, position: P) -> io::Result<()> {
        self.inner_mut().set_cursor_position(position)
    }

    fn clear(&mut self) -> io::Result<()> {
        self.inner_mut().clear()
    }

    fn clear_region(&mut self, clear_type: ClearType) -> io::Result<()> {
        self.inner_mut().clear_region(clear_type)
    }

    fn size(&self) -> io::Result<Size> {
        self.inner().size()
    }

    fn window_size(&mut self) -> io::Result<WindowSize> {
        self.inner_mut().window_size()
    }

    fn flush(&mut self) -> io::Result<()> {
        if self.sync_frame_open {
            self.inner_mut().write_osc_bytes(SYNC_OUTPUT_END_SEQ)?;
            self.sync_frame_open = false;
        }
        self.inner_mut().flush()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::backend::TestBackend;
    use ratatui::text::{Line, Span};
    use ratatui::widgets::Paragraph;
    use ratatui::Terminal;

    struct RecordingOscBackend {
        inner: TestBackend,
        stream: Vec<u8>,
        draw_calls: usize,
    }

    impl RecordingOscBackend {
        fn new(width: u16, height: u16) -> Self {
            Self {
                inner: TestBackend::new(width, height),
                stream: Vec::new(),
                draw_calls: 0,
            }
        }

        fn stream_str(&self) -> String {
            String::from_utf8_lossy(&self.stream).to_string()
        }
    }

    impl RawOscWriter for RecordingOscBackend {
        fn write_osc_bytes(&mut self, bytes: &[u8]) -> io::Result<()> {
            self.stream.extend_from_slice(bytes);
            Ok(())
        }
    }

    impl Backend for RecordingOscBackend {
        fn draw<'a, I>(&mut self, content: I) -> io::Result<()>
        where
            I: Iterator<Item = (u16, u16, &'a Cell)>,
        {
            self.draw_calls += 1;
            let items: Vec<(u16, u16, &'a Cell)> = content.collect();
            for (_, _, cell) in &items {
                self.stream.extend_from_slice(cell.symbol().as_bytes());
            }
            self.inner.draw(items.into_iter())
        }

        fn hide_cursor(&mut self) -> io::Result<()> {
            self.inner.hide_cursor()
        }

        fn show_cursor(&mut self) -> io::Result<()> {
            self.inner.show_cursor()
        }

        fn get_cursor_position(&mut self) -> io::Result<Position> {
            self.inner.get_cursor_position()
        }

        fn set_cursor_position<P: Into<Position>>(&mut self, position: P) -> io::Result<()> {
            self.inner.set_cursor_position(position)
        }

        fn clear(&mut self) -> io::Result<()> {
            self.inner.clear()
        }

        fn size(&self) -> io::Result<Size> {
            self.inner.size()
        }

        fn window_size(&mut self) -> io::Result<WindowSize> {
            self.inner.window_size()
        }

        fn flush(&mut self) -> io::Result<()> {
            self.inner.flush()
        }
    }

    #[test]
    fn sanitize_osc8_url_accepts_allowed_schemes_and_rejects_control_or_disallowed_schemes() {
        assert_eq!(
            sanitize_osc8_url("https://example.com/path?a=1#frag"),
            Some("https://example.com/path?a=1#frag")
        );
        assert_eq!(
            sanitize_osc8_url("  http://localhost:8080/health  "),
            Some("http://localhost:8080/health")
        );
        assert_eq!(
            sanitize_osc8_url("mailto:dev@example.com"),
            Some("mailto:dev@example.com")
        );
        assert_eq!(
            sanitize_osc8_url("HTTPS://UPPER.EXAMPLE/ok"),
            Some("HTTPS://UPPER.EXAMPLE/ok")
        );

        assert_eq!(
            sanitize_osc8_url("file:///home/user/src/lib.rs#L10-L20"),
            None
        );
        assert_eq!(sanitize_osc8_url(""), None);
        assert_eq!(sanitize_osc8_url("https://"), None);
        assert_eq!(sanitize_osc8_url("https:///path"), None);
        assert_eq!(sanitize_osc8_url("https://example.com/a b"), None);
        assert_eq!(sanitize_osc8_url("file://"), None);
        assert_eq!(sanitize_osc8_url("javascript:alert(1)"), None);
        assert_eq!(sanitize_osc8_url("data:text/html,hi"), None);
        assert_eq!(sanitize_osc8_url("ftp://example.com/file"), None);
        assert_eq!(
            sanitize_osc8_url("https://evil.com/\x1b]52;c;AAAA\x07"),
            None
        );
        assert_eq!(sanitize_osc8_url("https://evil.com/\x07bel"), None);
        assert_eq!(sanitize_osc8_url("https://evil.com/\nnewline"), None);
        assert_eq!(sanitize_osc8_url("https://evil.com/\rcr"), None);
        assert_eq!(sanitize_osc8_url("https://evil.com/\x00nul"), None);
        assert_eq!(sanitize_osc8_url("https://evil.com/\x7fdel"), None);
        assert_eq!(sanitize_osc8_url("https://evil.com/\u{009c}c1st"), None);
    }

    #[test]
    fn full_draw_wraps_exact_link_run_and_preserves_buffer_cells() {
        let overlay = ScreenLinkOverlay::new();
        overlay.push(ScreenLinkRun::new(0, 6, 9, "https://grein.dev"));

        let backend = Osc8Backend::new(RecordingOscBackend::new(20, 2), overlay, true);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal
            .draw(|f| {
                let line = Line::from(vec![Span::raw("Visit docs today!")]);
                f.render_widget(Paragraph::new(line), f.area());
            })
            .unwrap();

        let stream = terminal.backend().inner().stream_str();
        assert_eq!(
            stream,
            "Visit\x1b]8;;https://grein.dev\x1b\\docs\x1b]8;;\x1b\\today!"
        );
        let buf = terminal.backend().inner().inner.buffer();
        let row0: String = (0..17).map(|x| buf[(x, 0)].symbol()).collect();
        assert_eq!(row0, "Visit docs today!");
    }

    #[test]
    fn partial_cell_diff_splits_non_contiguous_updates_with_clean_close_tags() {
        let overlay = ScreenLinkOverlay::new();
        overlay.push(ScreenLinkRun::new(0, 2, 7, "https://example.org"));

        let backend = Osc8Backend::new(RecordingOscBackend::new(12, 1), overlay, true);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal
            .draw(|f| {
                f.render_widget(Paragraph::new("  abcdef  "), f.area());
            })
            .unwrap();

        terminal.backend_mut().inner_mut().stream.clear();

        // Mutate only col 2 ('a' -> 'A') and col 7 ('f' -> 'F'), leaving cols 3..=6 unchanged.
        terminal
            .draw(|f| {
                f.render_widget(Paragraph::new("  AbcdeF  "), f.area());
            })
            .unwrap();

        let stream = terminal.backend().inner().stream_str();
        assert_eq!(
            stream,
            "\x1b]8;;https://example.org\x1b\\A\x1b]8;;\x1b\\\x1b]8;;https://example.org\x1b\\F\x1b]8;;\x1b\\"
        );
    }

    #[test]
    fn disabled_osc8_passes_through_without_escape_sequences_or_extra_draw_splits() {
        let overlay = ScreenLinkOverlay::new();
        overlay.push(ScreenLinkRun::new(0, 0, 4, "https://example.com"));

        let backend = Osc8Backend::new(RecordingOscBackend::new(10, 1), overlay, false);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal
            .draw(|f| {
                f.render_widget(Paragraph::new("hello!"), f.area());
            })
            .unwrap();

        let rec = terminal.backend().inner();
        assert_eq!(rec.draw_calls, 1);
        assert!(!rec.stream_str().contains("\x1b]8;"));
    }

    #[test]
    fn crossterm_backend_emits_valid_osc8_around_styled_text() {
        #[derive(Clone, Default)]
        struct SharedBuf(Arc<Mutex<Vec<u8>>>);
        impl Write for SharedBuf {
            fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
                self.0.lock().unwrap().extend_from_slice(buf);
                Ok(buf.len())
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }

        let buf = SharedBuf::default();
        let overlay = ScreenLinkOverlay::new();
        overlay.push(ScreenLinkRun::new(1, 2, 5, "https://example.com/demo"));
        let mut backend = Osc8Backend::new(CrosstermBackend::new(buf.clone()), overlay, true);
        let cells = [
            Cell::new("x"),
            Cell::new("l"),
            Cell::new("i"),
            Cell::new("n"),
            Cell::new("k"),
            Cell::new("y"),
        ];
        let iter = [
            (1u16, 1u16, &cells[0]),
            (2, 1, &cells[1]),
            (3, 1, &cells[2]),
            (4, 1, &cells[3]),
            (5, 1, &cells[4]),
            (6, 1, &cells[5]),
        ];
        backend.draw(iter.into_iter()).unwrap();
        let bytes = buf.0.lock().unwrap().clone();
        let out = String::from_utf8_lossy(&bytes).to_string();
        assert!(
            out.contains("\x1b]8;;https://example.com/demo\x1b\\"),
            "{out:?}"
        );
        assert!(out.contains("\x1b]8;;\x1b\\"), "{out:?}");
        let open_pos = out.find("\x1b]8;;https://example.com/demo\x1b\\").unwrap();
        let link_pos = out[open_pos..].find("link").unwrap() + open_pos;
        let close_pos = out[link_pos..].find("\x1b]8;;\x1b\\").unwrap() + link_pos;
        assert!(open_pos < link_pos && link_pos < close_pos, "{out:?}");
    }

    #[test]
    fn sync_output_wraps_split_osc8_frame_once_start_to_flush() {
        let overlay = ScreenLinkOverlay::new();
        overlay.push(ScreenLinkRun::new(0, 0, 3, "https://one.example"));
        overlay.push(ScreenLinkRun::new(0, 6, 9, "https://two.example"));

        let backend =
            Osc8Backend::new(RecordingOscBackend::new(16, 1), overlay, true).with_sync_output(true);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal
            .draw(|f| {
                f.render_widget(Paragraph::new("link  docs  !"), f.area());
            })
            .unwrap();

        let rec = terminal.backend().inner();
        let stream = rec.stream_str();
        assert!(
            rec.draw_calls > 1,
            "expected split draw calls, got {}",
            rec.draw_calls
        );
        assert_eq!(stream.matches("\x1b[?2026h").count(), 1, "{stream:?}");
        assert_eq!(stream.matches("\x1b[?2026l").count(), 1, "{stream:?}");
        assert!(stream.starts_with("\x1b[?2026h"), "{stream:?}");
        assert!(stream.ends_with("\x1b[?2026l"), "{stream:?}");
        assert!(
            stream.contains("\x1b]8;;https://one.example\x1b\\"),
            "{stream:?}"
        );
        assert!(
            stream.contains("\x1b]8;;https://two.example\x1b\\"),
            "{stream:?}"
        );
    }

    #[test]
    fn default_sync_output_disabled_emits_no_dec2026_sequences() {
        let overlay = ScreenLinkOverlay::new();
        overlay.push(ScreenLinkRun::new(0, 0, 3, "https://example.com"));

        let backend = Osc8Backend::new(RecordingOscBackend::new(12, 1), overlay, true);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal
            .draw(|f| {
                f.render_widget(Paragraph::new("link text"), f.area());
            })
            .unwrap();

        let stream = terminal.backend().inner().stream_str();
        assert!(!stream.contains("\x1b[?2026h"), "{stream:?}");
        assert!(!stream.contains("\x1b[?2026l"), "{stream:?}");
    }

    #[test]
    fn sync_output_drop_closes_open_frame_without_flush() {
        #[derive(Clone, Default)]
        struct SharedBuf(Arc<Mutex<Vec<u8>>>);
        impl Write for SharedBuf {
            fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
                self.0.lock().unwrap().extend_from_slice(buf);
                Ok(buf.len())
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }

        let buf = SharedBuf::default();
        let overlay = ScreenLinkOverlay::new();
        {
            let mut backend = Osc8Backend::new(CrosstermBackend::new(buf.clone()), overlay, false)
                .with_sync_output(true);
            let cell = Cell::new("a");
            backend.draw([(0u16, 0u16, &cell)].into_iter()).unwrap();
        }
        let out = String::from_utf8_lossy(&buf.0.lock().unwrap()).to_string();
        assert_eq!(out.matches("\x1b[?2026h").count(), 1, "{out:?}");
        assert_eq!(out.matches("\x1b[?2026l").count(), 1, "{out:?}");
        assert!(out.starts_with("\x1b[?2026h"), "{out:?}");
        assert!(out.ends_with("\x1b[?2026l"), "{out:?}");
    }
}
