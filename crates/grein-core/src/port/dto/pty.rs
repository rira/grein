use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum PtyMouseMode {
    #[default]
    None,
    Press,
    PressRelease,
    ButtonMotion,
    AnyMotion,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum PtyMouseEncoding {
    #[default]
    Default,
    Utf8,
    Sgr,
}

/// Terminal foreground/background color captured from VT100 emulation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum PtyColor {
    #[default]
    Default,
    Indexed(u8),
    Rgb(u8, u8, u8),
}

fn is_default_pty_color(color: &PtyColor) -> bool {
    *color == PtyColor::Default
}

fn is_false(value: &bool) -> bool {
    !*value
}

/// A single rendered cell inside a live embedded PTY screen snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct PtyCell {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub contents: String,
    #[serde(default, skip_serializing_if = "is_default_pty_color")]
    pub fg: PtyColor,
    #[serde(default, skip_serializing_if = "is_default_pty_color")]
    pub bg: PtyColor,
    #[serde(default, skip_serializing_if = "is_false")]
    pub bold: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub italic: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub underline: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub inverse: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub is_wide_continuation: bool,
}

/// Live virtual terminal screen snapshot streamed from an interactive PTY thread.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct PtyScreenSnapshot {
    pub rows: u16,
    pub cols: u16,
    pub cells: Vec<Vec<PtyCell>>,
    pub cursor_row: u16,
    pub cursor_col: u16,
    pub hide_cursor: bool,
    pub application_cursor: bool,
    pub bracketed_paste: bool,
    pub alternate_screen: bool,
    pub exited: bool,
    pub exit_code: Option<i32>,
    #[serde(default)]
    pub scrollback_offset: usize,
    #[serde(default)]
    pub cwd: Option<String>,
    #[serde(default)]
    pub row_wrapped: Vec<bool>,
    #[serde(default)]
    pub mouse_protocol_mode: PtyMouseMode,
    #[serde(default)]
    pub mouse_protocol_encoding: PtyMouseEncoding,
}

impl PtyScreenSnapshot {
    /// Extracts clean UTF-8 lines from the visible screen (skipping wide continuations).
    pub fn plain_text(&self) -> String {
        let mut lines: Vec<String> = self
            .cells
            .iter()
            .map(|row| {
                let mut line = String::new();
                for cell in row {
                    if cell.is_wide_continuation {
                        continue;
                    }
                    if cell.contents.is_empty() {
                        line.push(' ');
                    } else {
                        line.push_str(&cell.contents);
                    }
                }
                line.trim_end().to_string()
            })
            .collect();
        while lines.last().is_some_and(String::is_empty) {
            lines.pop();
        }
        lines.join("\n")
    }
}
