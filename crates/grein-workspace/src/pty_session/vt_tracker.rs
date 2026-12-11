use super::csi_compat::apply_parser_effect;
use super::scanner::{ScannerEvent, TerminalScanner};
use super::state::{capture_screen_row, PtyCell};

pub(crate) trait ScrollbackSink {
    fn push_row(&mut self, row: Vec<PtyCell>, wrapped: bool);
    fn clear(&mut self);
    fn on_alternate_screen(&mut self) {}
}

pub(crate) struct TrackedVtParser {
    parser: vt100::Parser,
    scroll_top: u16,
    scroll_bottom: u16,
}

impl TrackedVtParser {
    pub(crate) fn new(rows: u16, cols: u16) -> Self {
        let rows = rows.max(1);
        let cols = cols.max(1);
        Self {
            parser: vt100::Parser::new(rows, cols, 0),
            scroll_top: 0,
            scroll_bottom: rows.saturating_sub(1),
        }
    }

    pub(crate) fn screen(&self) -> &vt100::Screen {
        self.parser.screen()
    }

    pub(crate) fn set_size(&mut self, rows: u16, cols: u16) {
        let rows = rows.max(1);
        let cols = cols.max(1);
        let (old_rows, _) = self.parser.screen().size();
        if self.scroll_bottom == old_rows.saturating_sub(1) {
            self.scroll_bottom = rows.saturating_sub(1);
        }
        if self.scroll_bottom >= rows {
            self.scroll_bottom = rows.saturating_sub(1);
        }
        if self.scroll_bottom <= self.scroll_top {
            self.scroll_top = 0;
            self.scroll_bottom = rows.saturating_sub(1);
        }
        self.parser.set_size(rows, cols);
    }

    pub(crate) fn scroll_region_active(&self) -> bool {
        let (rows, _) = self.parser.screen().size();
        self.scroll_top != 0 || self.scroll_bottom != rows.saturating_sub(1)
    }

    pub(crate) fn set_scroll_region(&mut self, top: u16, bottom: u16) {
        let (rows, _) = self.parser.screen().size();
        let max_row = rows.saturating_sub(1);
        let top = top.saturating_sub(1);
        let bottom = if bottom == 0 {
            max_row
        } else {
            (bottom - 1).min(max_row)
        };
        if top < bottom {
            self.scroll_top = top;
            self.scroll_bottom = bottom;
        } else {
            self.scroll_top = 0;
            self.scroll_bottom = max_row;
        }
    }

    pub(crate) fn reset_scroll_region(&mut self) {
        let (rows, _) = self.parser.screen().size();
        self.scroll_top = 0;
        self.scroll_bottom = rows.saturating_sub(1);
    }

    pub(crate) fn process_bytes(
        &mut self,
        data: &[u8],
        scanner: &mut TerminalScanner,
        sink: &mut dyn ScrollbackSink,
        on_event: &mut impl FnMut(ScannerEvent, &vt100::Screen),
        on_sync_output: &mut impl FnMut(bool),
    ) {
        for &byte in data {
            let (rows, cols) = self.parser.screen().size();
            let alt = self.parser.screen().alternate_screen();
            let can_scroll = !alt && !self.scroll_region_active() && rows > 0 && cols > 0;
            let prev_pos = self.parser.screen().cursor_position();

            let candidate_lf_scroll = can_scroll
                && scanner.executes_c0()
                && matches!(byte, 0x0a..=0x0c)
                && prev_pos.0 == rows - 1;
            let candidate_wrap_scroll = can_scroll
                && scanner.will_print_byte(byte)
                && prev_pos.0 == rows - 1
                && prev_pos.1 >= cols.saturating_sub(2);
            let candidate_row0 = if candidate_lf_scroll || candidate_wrap_scroll {
                Some((
                    capture_screen_row(self.parser.screen(), 0, cols),
                    self.parser.screen().row_wrapped(0),
                ))
            } else {
                None
            };

            let event = scanner.feed_byte(byte);
            let candidate_su_rows = match event {
                Some(ScannerEvent::ScrollUp(count)) if can_scroll => {
                    let actual = count.min(rows);
                    Some(
                        (0..actual)
                            .map(|r| {
                                (
                                    capture_screen_row(self.parser.screen(), r, cols),
                                    self.parser.screen().row_wrapped(r),
                                )
                            })
                            .collect::<Vec<_>>(),
                    )
                }
                _ => None,
            };

            self.parser.process(std::slice::from_ref(&byte));
            if self.parser.screen().alternate_screen() {
                sink.on_alternate_screen();
            }

            if let Some((row0, row0_wrapped)) = candidate_row0 {
                let scrolled = candidate_lf_scroll
                    || did_wrap_scroll(self.parser.screen(), rows, cols, prev_pos.1);
                if scrolled {
                    sink.push_row(row0, row0_wrapped);
                }
            }
            if let Some(su_rows) = candidate_su_rows {
                for (row, wrapped) in su_rows {
                    sink.push_row(row, wrapped);
                }
            }
            if let Some(ev) = event {
                match ev {
                    ScannerEvent::ScrollRegion { top, bottom } => {
                        self.set_scroll_region(top, bottom);
                    }
                    ScannerEvent::Reset => {
                        self.reset_scroll_region();
                        sink.clear();
                    }
                    ScannerEvent::Compat(effect) => {
                        let mut on_clear = || sink.clear();
                        apply_parser_effect(
                            &effect,
                            &mut self.parser,
                            &mut on_clear,
                            on_sync_output,
                        );
                        if self.parser.screen().alternate_screen() {
                            sink.on_alternate_screen();
                        }
                    }
                    ScannerEvent::ScrollUp(_) => {}
                    other => on_event(other, self.parser.screen()),
                }
            }
        }
    }
}

pub(crate) fn did_wrap_scroll(screen: &vt100::Screen, rows: u16, cols: u16, prev_col: u16) -> bool {
    let (new_row, new_col) = screen.cursor_position();
    if new_row != rows - 1 {
        return false;
    }
    if prev_col >= cols {
        new_col < prev_col || (cols == 1 && new_col == 1)
    } else {
        new_col == 2
            && screen
                .cell(rows - 1, 1)
                .is_some_and(|c| c.is_wide_continuation())
            && (cols > 3 || new_col < prev_col)
    }
}
