use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use vte::{Params, Parser, Perform};

use crate::theme::ThemePalette;

use super::wrap::{char_display_width, push_merged_span};

/// Narrow outbound port for rendering ANSI-escaped lines into styled ratatui lines.
pub trait AnsiLineRenderer: Send + Sync {
    /// Renders a single line of ANSI output while carrying SGR style across lines.
    fn render_ansi_line(&self, line: &str, active_style: &mut Style) -> Line<'static>;

    /// Renders a single line of ANSI output with a themed `[stderr]` marker color.
    fn render_ansi_line_with_stderr_color(
        &self,
        line: &str,
        active_style: &mut Style,
        _stderr_color: Color,
    ) -> Line<'static> {
        self.render_ansi_line(line, active_style)
    }

    /// Renders multi-line ANSI output into styled lines.
    fn render_ansi_text(&self, text: &str) -> Vec<Line<'static>> {
        let mut style = Style::default();
        text.lines()
            .map(|line| self.render_ansi_line(line, &mut style))
            .collect()
    }

    /// Renders multi-line ANSI output into styled lines with a themed `[stderr]` marker color.
    fn render_ansi_text_with_stderr_color(
        &self,
        text: &str,
        stderr_color: Color,
    ) -> Vec<Line<'static>> {
        let mut style = Style::default();
        text.lines()
            .map(|line| self.render_ansi_line_with_stderr_color(line, &mut style, stderr_color))
            .collect()
    }
}

struct VteAnsiRenderer;

static DEFAULT_ANSI_RENDERER: VteAnsiRenderer = VteAnsiRenderer;

/// Returns the default `AnsiLineRenderer` implementation backed by `vte`.
pub fn default_ansi_renderer() -> &'static dyn AnsiLineRenderer {
    &DEFAULT_ANSI_RENDERER
}

pub fn render_ansi_text(text: &str) -> Vec<Line<'static>> {
    default_ansi_renderer().render_ansi_text(text)
}

pub fn render_ansi_text_with_theme(text: &str, theme: &ThemePalette) -> Vec<Line<'static>> {
    default_ansi_renderer().render_ansi_text_with_stderr_color(text, theme.error)
}

impl AnsiLineRenderer for VteAnsiRenderer {
    fn render_ansi_line(&self, line: &str, active_style: &mut Style) -> Line<'static> {
        self.render_ansi_line_with_stderr_color(line, active_style, Color::Red)
    }

    fn render_ansi_line_with_stderr_color(
        &self,
        line: &str,
        active_style: &mut Style,
        stderr_color: Color,
    ) -> Line<'static> {
        if line.trim_end_matches('\r') == "[stderr]" {
            *active_style = Style::default();
            return Line::from(Span::styled(
                "[stderr]".to_string(),
                Style::default().fg(stderr_color),
            ));
        }
        let spans = parse_ansi_spans(line, active_style);
        if spans.is_empty() {
            Line::raw("")
        } else {
            Line::from(spans)
        }
    }
}

#[derive(Clone)]
struct AnsiCell {
    ch: Option<char>,
    combining: String,
    style: Style,
}

impl AnsiCell {
    fn blank(style: Style) -> Self {
        Self {
            ch: Some(' '),
            combining: String::new(),
            style,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum EscMode {
    Ground,
    Esc,
    Csi,
    StringSeq,
    StringEsc,
}

struct AnsiPerform<'a> {
    cells: Vec<AnsiCell>,
    cursor: usize,
    style: &'a mut Style,
}

impl Perform for AnsiPerform<'_> {
    fn print(&mut self, ch: char) {
        write_ansi_char(&mut self.cells, &mut self.cursor, ch, *self.style);
    }

    fn execute(&mut self, byte: u8) {
        match byte {
            b'\r' => self.cursor = 0,
            b'\t' => write_ansi_char(&mut self.cells, &mut self.cursor, '\t', *self.style),
            _ => {}
        }
    }

    fn csi_dispatch(&mut self, params: &Params, intermediates: &[u8], ignore: bool, action: char) {
        if ignore || !intermediates.is_empty() {
            return;
        }
        match action {
            'm' => apply_vte_sgr_params(params, self.style),
            'K' => {
                let mode = params
                    .iter()
                    .next()
                    .and_then(|sub| sub.first().copied())
                    .unwrap_or(0);
                erase_in_line(&mut self.cells, self.cursor, u32::from(mode));
            }
            _ => {}
        }
    }
}

fn parse_ansi_spans(line: &str, style: &mut Style) -> Vec<Span<'static>> {
    let mut parser = Parser::new();
    let mut performer = AnsiPerform {
        cells: Vec::new(),
        cursor: 0,
        style,
    };
    let mut mode = EscMode::Ground;

    for &b in line.as_bytes() {
        match mode {
            EscMode::Ground => {
                if b == 0x1B {
                    mode = EscMode::Esc;
                }
            }
            EscMode::Esc => match b {
                b'[' => mode = EscMode::Csi,
                b']' | b'P' | b'X' | b'^' | b'_' => mode = EscMode::StringSeq,
                0x20..=0x2F => {}
                0x80.. => {
                    parser = Parser::new();
                    mode = EscMode::Ground;
                }
                _ => mode = EscMode::Ground,
            },
            EscMode::Csi => match b {
                0x40..=0x7E | 0x18 | 0x1A => mode = EscMode::Ground,
                0x1B => mode = EscMode::Esc,
                0x80.. => {
                    parser = Parser::new();
                    mode = EscMode::Ground;
                }
                _ => {}
            },
            EscMode::StringSeq => match b {
                0x07 => mode = EscMode::Ground,
                0x1B => mode = EscMode::StringEsc,
                _ => {}
            },
            EscMode::StringEsc => match b {
                b'\\' => mode = EscMode::Ground,
                b'[' => mode = EscMode::Csi,
                0x1B => {}
                _ => mode = EscMode::Ground,
            },
        }
        parser.advance(&mut performer, b);
    }

    let mut spans = Vec::new();
    let mut buf = [0u8; 4];
    for cell in performer.cells {
        if let Some(ch) = cell.ch {
            let s = ch.encode_utf8(&mut buf);
            push_merged_span(&mut spans, s, cell.style);
            if !cell.combining.is_empty() {
                push_merged_span(&mut spans, &cell.combining, cell.style);
            }
        }
    }
    spans
}

fn write_ansi_char(cells: &mut Vec<AnsiCell>, cursor: &mut usize, ch: char, style: Style) {
    if ch != '\t' && ch.is_control() {
        return;
    }
    let cw = if ch == '\t' {
        1
    } else {
        char_display_width(ch)
    };
    if cw == 0 {
        let limit = (*cursor).min(cells.len());
        if let Some(cell) = cells[..limit].iter_mut().rev().find(|c| c.ch.is_some()) {
            cell.combining.push(ch);
        }
        return;
    }

    while cells.len() < *cursor {
        cells.push(AnsiCell::blank(Style::default()));
    }

    if *cursor < cells.len() && cells[*cursor].ch.is_none() && *cursor > 0 {
        cells[*cursor - 1].ch = Some(' ');
        cells[*cursor - 1].combining.clear();
    }
    if *cursor + cw < cells.len() && cells[*cursor + cw].ch.is_none() {
        cells[*cursor + cw].ch = Some(' ');
        cells[*cursor + cw].combining.clear();
    }

    for offset in 0..cw {
        let cell = if offset == 0 {
            AnsiCell {
                ch: Some(ch),
                combining: String::new(),
                style,
            }
        } else {
            AnsiCell {
                ch: None,
                combining: String::new(),
                style,
            }
        };
        let pos = *cursor + offset;
        if pos < cells.len() {
            cells[pos] = cell;
        } else {
            cells.push(cell);
        }
    }
    *cursor += cw;
}

fn erase_in_line(cells: &mut Vec<AnsiCell>, cursor: usize, mode: u32) {
    match mode {
        0 => {
            if cursor < cells.len() {
                if cells[cursor].ch.is_none() && cursor > 0 {
                    cells[cursor - 1].ch = Some(' ');
                    cells[cursor - 1].combining.clear();
                }
                cells.truncate(cursor);
            }
        }
        1 => {
            let end = (cursor + 1).min(cells.len());
            if end < cells.len() && cells[end].ch.is_none() {
                cells[end].ch = Some(' ');
                cells[end].combining.clear();
            }
            for cell in &mut cells[..end] {
                *cell = AnsiCell::blank(Style::default());
            }
        }
        2 => cells.clear(),
        _ => {}
    }
}

fn set_fg_or_bg(style: &mut Style, color: Color, is_fg: bool) {
    if is_fg {
        *style = style.fg(color);
    } else {
        *style = style.bg(color);
    }
}

fn ansi_standard_color(idx: u8) -> Color {
    match idx {
        0 => Color::Black,
        1 => Color::Red,
        2 => Color::Green,
        3 => Color::Yellow,
        4 => Color::Blue,
        5 => Color::Magenta,
        6 => Color::Cyan,
        _ => Color::Gray,
    }
}

fn ansi_bright_color(idx: u8) -> Color {
    match idx {
        0 => Color::DarkGray,
        1 => Color::LightRed,
        2 => Color::LightGreen,
        3 => Color::LightYellow,
        4 => Color::LightBlue,
        5 => Color::LightMagenta,
        6 => Color::LightCyan,
        _ => Color::White,
    }
}

fn apply_colon_sgr(sub: &[u16], style: &mut Style) {
    let Some(&head) = sub.first() else {
        return;
    };
    match head {
        4 => match sub.get(1).copied() {
            Some(0) => *style = style.remove_modifier(Modifier::UNDERLINED),
            Some(1..=5) => *style = style.add_modifier(Modifier::UNDERLINED),
            _ => {}
        },
        38 | 48 => {
            let is_fg = head == 38;
            match sub.get(1).copied() {
                Some(5) => {
                    if let Some(idx) = sub.get(2).and_then(|&v| u8::try_from(v).ok()) {
                        set_fg_or_bg(style, Color::Indexed(idx), is_fg);
                    }
                }
                Some(2) => {
                    let rgb_start = if sub.len() >= 6 { 3 } else { 2 };
                    if let (Some(r), Some(g), Some(b)) = (
                        sub.get(rgb_start).and_then(|&v| u8::try_from(v).ok()),
                        sub.get(rgb_start + 1).and_then(|&v| u8::try_from(v).ok()),
                        sub.get(rgb_start + 2).and_then(|&v| u8::try_from(v).ok()),
                    ) {
                        set_fg_or_bg(style, Color::Rgb(r, g, b), is_fg);
                    }
                }
                _ => {}
            }
        }
        _ => {}
    }
}

fn apply_extended_color(tokens: &[&[u16]], idx: &mut usize, style: &mut Style, is_fg: bool) {
    let Some(mode) = tokens.get(*idx + 1).and_then(|s| s.first().copied()) else {
        return;
    };
    match mode {
        5 => {
            if let Some(val) = tokens
                .get(*idx + 2)
                .and_then(|s| s.first().copied())
                .and_then(|v| u8::try_from(v).ok())
            {
                set_fg_or_bg(style, Color::Indexed(val), is_fg);
            }
            *idx += (tokens.len() - *idx - 1).min(2);
        }
        2 => {
            if let (Some(r), Some(g), Some(b)) = (
                tokens
                    .get(*idx + 2)
                    .and_then(|s| s.first().copied())
                    .and_then(|v| u8::try_from(v).ok()),
                tokens
                    .get(*idx + 3)
                    .and_then(|s| s.first().copied())
                    .and_then(|v| u8::try_from(v).ok()),
                tokens
                    .get(*idx + 4)
                    .and_then(|s| s.first().copied())
                    .and_then(|v| u8::try_from(v).ok()),
            ) {
                set_fg_or_bg(style, Color::Rgb(r, g, b), is_fg);
            }
            *idx += (tokens.len() - *idx - 1).min(4);
        }
        _ => {}
    }
}

fn apply_vte_sgr_params(params: &Params, style: &mut Style) {
    let tokens: Vec<&[u16]> = params.iter().collect();
    if tokens.is_empty() {
        *style = Style::default();
        return;
    }

    let mut idx = 0usize;
    while idx < tokens.len() {
        let sub = tokens[idx];
        if sub.len() > 1 {
            apply_colon_sgr(sub, style);
            idx += 1;
            continue;
        }
        match sub.first().copied().unwrap_or(0) {
            0 => *style = Style::default(),
            1 => *style = style.add_modifier(Modifier::BOLD),
            2 => *style = style.add_modifier(Modifier::DIM),
            3 => *style = style.add_modifier(Modifier::ITALIC),
            4 => *style = style.add_modifier(Modifier::UNDERLINED),
            7 => *style = style.add_modifier(Modifier::REVERSED),
            22 => *style = style.remove_modifier(Modifier::BOLD | Modifier::DIM),
            23 => *style = style.remove_modifier(Modifier::ITALIC),
            24 => *style = style.remove_modifier(Modifier::UNDERLINED),
            27 => *style = style.remove_modifier(Modifier::REVERSED),
            c @ 30..=37 => {
                *style = style.fg(ansi_standard_color((c - 30) as u8));
            }
            39 => style.fg = None,
            c @ 90..=97 => {
                *style = style.fg(ansi_bright_color((c - 90) as u8));
            }
            c @ 40..=47 => {
                *style = style.bg(ansi_standard_color((c - 40) as u8));
            }
            49 => style.bg = None,
            c @ 100..=107 => {
                *style = style.bg(ansi_bright_color((c - 100) as u8));
            }
            38 => apply_extended_color(&tokens, &mut idx, style, true),
            48 => apply_extended_color(&tokens, &mut idx, style, false),
            _ => {}
        }
        idx += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line_text(line: &Line<'_>) -> String {
        line.spans.iter().map(|s| s.content.as_ref()).collect()
    }

    #[test]
    fn test_ansi_cr_overwrite_progress_bar_and_erase_in_line() {
        let lines = render_ansi_text(
            "loading 10%\rloading 100%\n\
             longer existing text\rshort\n\
             \x1b[31mhello world\x1b[0m\r\x1b[32mhi\x1b[0m\n\
             downloading archive.tar.gz\rdone\x1b[K\n\
             step 1\r\x1b[2Kstep 2\n\
             trailing cr\r\n\
             [stderr]\r\n\
             🦀a\rXY",
        );

        assert_eq!(line_text(&lines[0]), "loading 100%");
        assert_eq!(line_text(&lines[1]), "shortr existing text");
        assert_eq!(line_text(&lines[2]), "hillo world");
        assert_eq!(lines[2].spans[0].content, "hi");
        assert_eq!(lines[2].spans[0].style.fg, Some(Color::Green));
        assert_eq!(lines[2].spans[1].content, "llo world");
        assert_eq!(lines[2].spans[1].style.fg, Some(Color::Red));
        assert_eq!(line_text(&lines[3]), "done");
        assert_eq!(line_text(&lines[4]), "step 2");
        assert_eq!(line_text(&lines[5]), "trailing cr");
        assert_eq!(line_text(&lines[6]), "[stderr]");
        assert_eq!(lines[6].spans[0].style.fg, Some(Color::Red));
        assert_eq!(line_text(&lines[7]), "XYa");
    }

    #[test]
    fn test_ansi_line_renderer_trait_contract_and_colon_sgr() {
        let renderer: &dyn AnsiLineRenderer = default_ansi_renderer();
        let mut style = Style::default();
        let line = renderer.render_ansi_line(
            "\x1b[38:2::12:34:56;4:3mrgb_ul\x1b[0m\r\x1b[33mhi\x1b[0m",
            &mut style,
        );
        assert_eq!(line_text(&line), "hib_ul");
        assert_eq!(line.spans[0].style.fg, Some(Color::Yellow));
        assert_eq!(line.spans[1].style.fg, Some(Color::Rgb(12, 34, 56)));
        assert!(line.spans[1]
            .style
            .add_modifier
            .contains(Modifier::UNDERLINED));

        let tokyo = ThemePalette::from_preset(crate::theme::ThemePreset::TokyoNight);
        let themed_stderr = render_ansi_text_with_theme("[stderr]\nboom", &tokyo);
        assert_eq!(themed_stderr[0].spans[0].style.fg, Some(tokyo.error));
    }
}
