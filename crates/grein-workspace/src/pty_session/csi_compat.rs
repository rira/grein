#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum CsiCompatEffect {
    FeedBytes(Vec<u8>),
    RestoreCursor,
    ClampRestoredCursor,
    ClampCursorAfterVerticalMove,
    ClearScrollback,
    SyncOutputStart,
    SyncOutputEnd,
    Batch(Vec<CsiCompatEffect>),
}

pub(crate) fn translate_csi(
    csi_prefix: Option<u8>,
    final_byte: u8,
    params: &[u16],
) -> Option<CsiCompatEffect> {
    match (csi_prefix, final_byte) {
        (None, b'F') => {
            let n = params.first().copied().unwrap_or(0).max(1);
            Some(CsiCompatEffect::FeedBytes(
                format!("\r\x1b[{n}A").into_bytes(),
            ))
        }
        (None, b'E') => {
            let n = params.first().copied().unwrap_or(0).max(1);
            Some(CsiCompatEffect::FeedBytes(
                format!("\r\x1b[{n}B").into_bytes(),
            ))
        }
        (None, b's') if params.is_empty() => Some(CsiCompatEffect::FeedBytes(b"\x1b7".to_vec())),
        (None, b'u') if params.is_empty() => Some(CsiCompatEffect::RestoreCursor),
        (None, b'f') => Some(CsiCompatEffect::FeedBytes(format_hvp_as_cup(params))),
        (None, b'`') => {
            let n = params.first().copied().unwrap_or(0).max(1);
            Some(CsiCompatEffect::FeedBytes(
                format!("\x1b[{n}G").into_bytes(),
            ))
        }
        (None, b'a') => {
            let n = params.first().copied().unwrap_or(0).max(1);
            Some(CsiCompatEffect::FeedBytes(
                format!("\x1b[{n}C").into_bytes(),
            ))
        }
        (None, b'e') => {
            let n = params.first().copied().unwrap_or(0).max(1);
            Some(CsiCompatEffect::Batch(vec![
                CsiCompatEffect::FeedBytes(format!("\x1b[{n}B").into_bytes()),
                CsiCompatEffect::ClampCursorAfterVerticalMove,
            ]))
        }
        (None, b'A' | b'B') => Some(CsiCompatEffect::ClampCursorAfterVerticalMove),
        (None, b'J') if params.contains(&3) => Some(CsiCompatEffect::ClearScrollback),
        (Some(b'?'), b'h') => translate_dec_private_modes(params, true),
        (Some(b'?'), b'l') => translate_dec_private_modes(params, false),
        _ => None,
    }
}

fn translate_dec_private_modes(params: &[u16], enable: bool) -> Option<CsiCompatEffect> {
    let mut effects = Vec::new();
    for &mode in params {
        match (mode, enable) {
            (1048, true) => effects.push(CsiCompatEffect::FeedBytes(b"\x1b7".to_vec())),
            (1048, false) => effects.push(CsiCompatEffect::RestoreCursor),
            (1047, true) => effects.push(CsiCompatEffect::FeedBytes(b"\x1b[?47h".to_vec())),
            (1047, false) => effects.push(CsiCompatEffect::FeedBytes(b"\x1b[?47l".to_vec())),
            (2026, true) => effects.push(CsiCompatEffect::SyncOutputStart),
            (2026, false) => effects.push(CsiCompatEffect::SyncOutputEnd),
            _ => {}
        }
    }
    match effects.len() {
        0 => None,
        1 => effects.pop(),
        _ => Some(CsiCompatEffect::Batch(effects)),
    }
}

fn format_hvp_as_cup(params: &[u16]) -> Vec<u8> {
    if params.is_empty() {
        return b"\x1b[H".to_vec();
    }
    let mut out = Vec::with_capacity(params.len() * 4 + 3);
    out.extend_from_slice(b"\x1b[");
    for (idx, param) in params.iter().enumerate() {
        if idx > 0 {
            out.push(b';');
        }
        out.extend_from_slice(param.to_string().as_bytes());
    }
    out.push(b'H');
    out
}

pub(crate) fn clamp_cursor_to_screen(parser: &mut vt100::Parser) {
    let (rows, cols) = parser.screen().size();
    if rows == 0 || cols == 0 {
        return;
    }
    let (row, col) = parser.screen().cursor_position();
    if row >= rows {
        parser.process(format!("\x1b[{rows}d").as_bytes());
    }
    if col > cols {
        parser.process(format!("\x1b[{cols}G").as_bytes());
    }
}

pub(crate) fn clamp_pending_wrap(parser: &mut vt100::Parser) {
    let (_, cols) = parser.screen().size();
    if cols == 0 {
        return;
    }
    let (_, col) = parser.screen().cursor_position();
    if col >= cols {
        parser.process(format!("\x1b[{cols}G").as_bytes());
    }
}

pub(crate) fn apply_parser_effect(
    effect: &CsiCompatEffect,
    parser: &mut vt100::Parser,
    on_clear_scrollback: &mut impl FnMut(),
    on_sync_output: &mut impl FnMut(bool),
) {
    match effect {
        CsiCompatEffect::FeedBytes(bytes) => parser.process(bytes),
        CsiCompatEffect::RestoreCursor => {
            parser.process(b"\x1b8");
            clamp_cursor_to_screen(parser);
        }
        CsiCompatEffect::ClampRestoredCursor => clamp_cursor_to_screen(parser),
        CsiCompatEffect::ClampCursorAfterVerticalMove => clamp_pending_wrap(parser),
        CsiCompatEffect::ClearScrollback => on_clear_scrollback(),
        CsiCompatEffect::SyncOutputStart => on_sync_output(true),
        CsiCompatEffect::SyncOutputEnd => on_sync_output(false),
        CsiCompatEffect::Batch(effects) => {
            for item in effects {
                apply_parser_effect(item, parser, on_clear_scrollback, on_sync_output);
            }
        }
    }
}
