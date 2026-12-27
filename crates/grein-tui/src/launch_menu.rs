use std::io::{self, IsTerminal};
use std::time::Duration;

use crossterm::event::{
    Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use ratatui::layout::{Position, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Clear, Paragraph};
use ratatui::Frame;

use crate::engine_port::ProfileSummary;
use crate::render::{badge_tone_color, rounded_block, theme_text_style};
use crate::terminal::providers::default_adapter;
use crate::terminal::{TerminalEnv, TerminalSessionHost, TerminalSessionOptions};
use crate::terminal_decoder::{ReadNextOutcome, UnixRawInputReader};
use crate::theme::ThemePalette;

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct LaunchMenuProfileOption {
    pub name: String,
    pub badge: Option<String>,
    pub badge_tone: Option<String>,
    pub backend: String,
    pub mcp_count: usize,
    pub prompt_on_enter: bool,
    pub is_default: bool,
    pub description: Option<String>,
}

impl LaunchMenuProfileOption {
    pub fn builtin_default() -> Self {
        Self {
            name: "default".to_string(),
            badge: None,
            badge_tone: Some("info".to_string()),
            backend: "host".to_string(),
            mcp_count: 0,
            prompt_on_enter: false,
            is_default: true,
            description: None,
        }
    }
}

impl From<&ProfileSummary> for LaunchMenuProfileOption {
    fn from(summary: &ProfileSummary) -> Self {
        Self {
            name: summary.name.clone(),
            badge: summary.badge.clone(),
            badge_tone: Some(summary.badge_tone.as_str().to_string()),
            backend: summary.backend.clone(),
            mcp_count: summary.mcp_count,
            prompt_on_enter: summary.prompt_on_enter,
            is_default: summary.is_default,
            description: summary.description.clone(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct LaunchMenuOptions {
    pub server_running: bool,
    pub initial_sandbox: bool,
    pub initial_start_in_agent: bool,
    pub initial_profile: Option<String>,
    pub profiles: Vec<LaunchMenuProfileOption>,
    pub theme: ThemePalette,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchMenuSelection {
    pub sandbox: bool,
    pub start_in_agent: bool,
    pub profile: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LaunchMenuSection {
    LaunchMode,
    StartPane,
    Profile(usize),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LaunchMenuAction {
    Continue,
    Confirm,
    Cancel,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchMenuState {
    pub server_running: bool,
    pub sandbox: bool,
    pub start_in_agent: bool,
    pub profiles: Vec<LaunchMenuProfileOption>,
    pub selected_profile_idx: usize,
    pub focus_row: usize,
}

impl LaunchMenuState {
    pub fn new(opts: LaunchMenuOptions) -> Self {
        let profiles = if opts.profiles.is_empty() {
            vec![LaunchMenuProfileOption::builtin_default()]
        } else {
            opts.profiles
        };
        let requested = opts
            .initial_profile
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let selected_profile_idx = requested
            .and_then(|name| {
                profiles
                    .iter()
                    .position(|p| p.name.eq_ignore_ascii_case(name))
            })
            .or_else(|| profiles.iter().position(|p| p.is_default))
            .unwrap_or(0);
        Self {
            server_running: opts.server_running,
            sandbox: opts.initial_sandbox,
            start_in_agent: opts.initial_start_in_agent,
            profiles,
            selected_profile_idx,
            focus_row: 0,
        }
    }

    pub fn row_count(&self) -> usize {
        2 + self.profiles.len()
    }

    pub fn focused_section(&self) -> LaunchMenuSection {
        match self.focus_row {
            0 => LaunchMenuSection::LaunchMode,
            1 => LaunchMenuSection::StartPane,
            n => {
                let idx = (n - 2).min(self.profiles.len().saturating_sub(1));
                LaunchMenuSection::Profile(idx)
            }
        }
    }

    pub fn selected_profile(&self) -> Option<&LaunchMenuProfileOption> {
        self.profiles.get(self.selected_profile_idx)
    }

    pub fn selection(&self) -> LaunchMenuSelection {
        LaunchMenuSelection {
            sandbox: self.sandbox,
            start_in_agent: self.start_in_agent,
            profile: self.selected_profile().map(|p| p.name.clone()),
        }
    }

    pub fn handle_key(&mut self, key: KeyEvent) -> LaunchMenuAction {
        if key.kind == KeyEventKind::Release
            || key
                .modifiers
                .intersects(crate::keymap::UNSUPPORTED_KEY_MODIFIERS)
        {
            return LaunchMenuAction::Continue;
        }
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        let shift = key.modifiers.contains(KeyModifiers::SHIFT);
        let no_ctrl_alt = !ctrl && !alt;

        match (key.code, shift) {
            (KeyCode::Esc | KeyCode::Char('q' | 'Q'), _) if no_ctrl_alt => LaunchMenuAction::Cancel,
            (KeyCode::Char('c' | 'C'), _) if ctrl && !alt => LaunchMenuAction::Cancel,
            (KeyCode::Enter, _) if no_ctrl_alt => {
                if let LaunchMenuSection::Profile(idx) = self.focused_section() {
                    if idx < self.profiles.len() {
                        self.selected_profile_idx = idx;
                    }
                }
                LaunchMenuAction::Confirm
            }
            (KeyCode::Up, false) | (KeyCode::Char('k' | 'K'), _) if no_ctrl_alt => {
                self.focus_row = self.focus_row.saturating_sub(1);
                LaunchMenuAction::Continue
            }
            (KeyCode::Char('p' | 'P'), _) if ctrl && !alt => {
                self.focus_row = self.focus_row.saturating_sub(1);
                LaunchMenuAction::Continue
            }
            (KeyCode::Down, false) | (KeyCode::Char('j' | 'J'), _) if no_ctrl_alt => {
                let max_row = self.row_count().saturating_sub(1);
                self.focus_row = (self.focus_row + 1).min(max_row);
                LaunchMenuAction::Continue
            }
            (KeyCode::Char('n' | 'N'), _) if ctrl && !alt => {
                let max_row = self.row_count().saturating_sub(1);
                self.focus_row = (self.focus_row + 1).min(max_row);
                LaunchMenuAction::Continue
            }
            (KeyCode::PageUp, false) if no_ctrl_alt => {
                self.focus_row = self.focus_row.saturating_sub(10);
                LaunchMenuAction::Continue
            }
            (KeyCode::PageDown, false) if no_ctrl_alt => {
                let max_row = self.row_count().saturating_sub(1);
                self.focus_row = (self.focus_row + 10).min(max_row);
                LaunchMenuAction::Continue
            }
            (KeyCode::Home, _) if no_ctrl_alt => {
                self.focus_row = 0;
                LaunchMenuAction::Continue
            }
            (KeyCode::End, _) if no_ctrl_alt => {
                self.focus_row = self.row_count().saturating_sub(1);
                LaunchMenuAction::Continue
            }
            (KeyCode::Tab, false) if no_ctrl_alt => {
                self.focus_row = (self.focus_row + 1) % self.row_count().max(1);
                LaunchMenuAction::Continue
            }
            (KeyCode::BackTab, _) | (KeyCode::Tab, true) if no_ctrl_alt => {
                let count = self.row_count().max(1);
                self.focus_row = (self.focus_row + count - 1) % count;
                LaunchMenuAction::Continue
            }
            (KeyCode::Left, false) | (KeyCode::Char('h' | 'H'), _) if no_ctrl_alt => {
                self.apply_horizontal(-1);
                LaunchMenuAction::Continue
            }
            (KeyCode::Right, false) | (KeyCode::Char('l' | 'L'), _) if no_ctrl_alt => {
                self.apply_horizontal(1);
                LaunchMenuAction::Continue
            }
            (KeyCode::Char(' '), _) if no_ctrl_alt => {
                self.apply_space();
                LaunchMenuAction::Continue
            }
            _ => LaunchMenuAction::Continue,
        }
    }

    fn apply_horizontal(&mut self, dir: i8) {
        match self.focused_section() {
            LaunchMenuSection::LaunchMode => {
                self.sandbox = dir > 0;
            }
            LaunchMenuSection::StartPane => {
                self.start_in_agent = dir > 0;
            }
            LaunchMenuSection::Profile(idx) => {
                let len = self.profiles.len();
                if len > 0 {
                    let base = idx.min(len - 1);
                    self.selected_profile_idx = if dir < 0 {
                        (base + len - 1) % len
                    } else {
                        (base + 1) % len
                    };
                    self.focus_row = 2 + self.selected_profile_idx;
                }
            }
        }
    }

    fn apply_space(&mut self) {
        match self.focused_section() {
            LaunchMenuSection::LaunchMode => {
                self.sandbox = !self.sandbox;
            }
            LaunchMenuSection::StartPane => {
                self.start_in_agent = !self.start_in_agent;
            }
            LaunchMenuSection::Profile(idx) => {
                if idx < self.profiles.len() {
                    self.selected_profile_idx = idx;
                }
            }
        }
    }

    pub fn handle_mouse(&mut self, mouse: MouseEvent, area: Rect) -> LaunchMenuAction {
        let Some(geom) = launch_menu_geometry(area, self) else {
            return LaunchMenuAction::Continue;
        };
        let pos = Position::new(mouse.column, mouse.row);
        match mouse.kind {
            MouseEventKind::ScrollUp => {
                self.focus_row = self.focus_row.saturating_sub(1);
                LaunchMenuAction::Continue
            }
            MouseEventKind::ScrollDown => {
                let max_row = self.row_count().saturating_sub(1);
                self.focus_row = (self.focus_row + 1).min(max_row);
                LaunchMenuAction::Continue
            }
            MouseEventKind::Down(MouseButton::Left) => {
                if !geom.popup_area.contains(pos) {
                    return LaunchMenuAction::Cancel;
                }
                if geom.mode_rect.contains(pos) {
                    if self.focus_row == 0 {
                        self.sandbox = !self.sandbox;
                    } else {
                        self.focus_row = 0;
                    }
                    return LaunchMenuAction::Continue;
                }
                if geom.pane_rect.contains(pos) {
                    if self.focus_row == 1 {
                        self.start_in_agent = !self.start_in_agent;
                    } else {
                        self.focus_row = 1;
                    }
                    return LaunchMenuAction::Continue;
                }
                if geom.list_rect.contains(pos) {
                    let profile_idx =
                        geom.scroll_y as usize + usize::from(pos.y - geom.list_rect.y);
                    if profile_idx < self.profiles.len() {
                        if self.focus_row == 2 + profile_idx
                            && self.selected_profile_idx == profile_idx
                        {
                            return LaunchMenuAction::Confirm;
                        }
                        self.focus_row = 2 + profile_idx;
                        self.selected_profile_idx = profile_idx;
                    }
                }
                LaunchMenuAction::Continue
            }
            _ => LaunchMenuAction::Continue,
        }
    }
}

struct LaunchMenuGeometry {
    popup_area: Rect,
    inner: Rect,
    mode_rect: Rect,
    pane_rect: Rect,
    header_y: u16,
    show_header: bool,
    desc_rows: u16,
    footer_rows: u16,
    list_rect: Rect,
    scroll_y: u16,
}

fn launch_menu_geometry(area: Rect, state: &LaunchMenuState) -> Option<LaunchMenuGeometry> {
    if area.width == 0 || area.height == 0 {
        return None;
    }
    let focused_profile = match state.focused_section() {
        LaunchMenuSection::Profile(idx) => state.profiles.get(idx),
        _ => state.selected_profile(),
    };
    let active_desc = focused_profile
        .and_then(|p| p.description.as_deref())
        .map(str::trim)
        .filter(|d| !d.is_empty());

    let popup_width = if area.width < 54 {
        area.width
            .saturating_sub(2)
            .max(area.width.min(42))
            .min(area.width)
    } else {
        area.width.saturating_sub(4).clamp(42, 82).min(area.width)
    };
    let desired_inner =
        2 + 1 + state.profiles.len().max(1) + usize::from(active_desc.is_some()) + 2;
    let popup_height = (desired_inner as u16 + 2)
        .min(area.height.saturating_sub(2).max(8))
        .min(area.height.max(1));
    let popup_x = area.x + area.width.saturating_sub(popup_width) / 2;
    let popup_y = area.y + area.height.saturating_sub(popup_height) / 2;
    let popup_area = Rect::new(popup_x, popup_y, popup_width, popup_height);
    let inner = if popup_area.width <= 2 || popup_area.height <= 2 {
        Rect::default()
    } else {
        Rect::new(
            popup_area.x + 1,
            popup_area.y + 1,
            popup_area.width - 2,
            popup_area.height - 2,
        )
    };
    let mode_rect = if inner.width > 0 && inner.height >= 1 {
        Rect::new(inner.x, inner.y, inner.width, 1)
    } else {
        Rect::default()
    };
    let pane_rect = if inner.width > 0 && inner.height >= 2 {
        Rect::new(inner.x, inner.y + 1, inner.width, 1)
    } else {
        Rect::default()
    };
    let spacer_top = u16::from(inner.height >= 9);
    let show_header = inner.height >= 5;
    let footer_rows = u16::from(inner.height >= 5);
    let header_y = inner.y + 2 + spacer_top;
    let desc_rows = u16::from(active_desc.is_some() && inner.height >= 7);
    let list_y = header_y + u16::from(show_header);
    let bottom_reserved = footer_rows + desc_rows;
    let list_h = (inner.y + inner.height)
        .saturating_sub(list_y)
        .saturating_sub(bottom_reserved) as usize;
    let list_rect = if inner.width > 0 && list_h > 0 && inner.height > 2 {
        Rect::new(inner.x, list_y, inner.width, list_h as u16)
    } else {
        Rect::default()
    };
    let focused_profile_idx = match state.focused_section() {
        LaunchMenuSection::Profile(idx) => idx,
        _ => state.selected_profile_idx,
    };
    let total = state.profiles.len();
    let scroll_y = if list_h == 0 || total <= list_h {
        0
    } else {
        let max_s = total - list_h;
        if focused_profile_idx >= list_h {
            (focused_profile_idx + 1 - list_h).min(max_s) as u16
        } else {
            0
        }
    };

    Some(LaunchMenuGeometry {
        popup_area,
        inner,
        mode_rect,
        pane_rect,
        header_y,
        show_header,
        desc_rows,
        footer_rows,
        list_rect,
        scroll_y,
    })
}

fn render_toggle_row(
    label: &str,
    left_label: &str,
    right_label: &str,
    right_selected: bool,
    focused: bool,
    width: u16,
    theme: &ThemePalette,
) -> Line<'static> {
    let left_marker = if !right_selected { "(●)" } else { "( )" };
    let right_marker = if right_selected { "(●)" } else { "( )" };
    let bg = if focused {
        theme.selection_bg
    } else {
        Color::Reset
    };

    let mut row_style = theme_text_style(theme);
    if focused {
        row_style = row_style.bg(bg);
    }

    let left_style = if !right_selected {
        Style::default()
            .fg(if focused {
                theme.selection_fg
            } else {
                theme.accent
            })
            .bg(bg)
            .add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(theme.muted).bg(bg)
    };
    let right_style = if right_selected {
        Style::default()
            .fg(if focused {
                theme.selection_fg
            } else {
                theme.accent
            })
            .bg(bg)
            .add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(theme.muted).bg(bg)
    };

    let prefix = if focused {
        Span::styled("▌ ", Style::default().fg(theme.selection_bar).bg(bg))
    } else {
        Span::raw("  ")
    };
    let compact = width < 54;
    let label_text = if compact {
        match label {
            "Launch Mode" => "Mode: ",
            "Start Pane" => "Pane: ",
            _ => label,
        }
    } else {
        label
    };
    let label_span = Span::styled(
        if compact {
            label_text.to_string()
        } else {
            format!("{label:<13} ")
        },
        if focused {
            Style::default()
                .fg(theme.selection_fg)
                .bg(bg)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(theme.muted)
        },
    );
    let left_span = if compact {
        Span::styled(format!("{left_marker} {left_label}"), left_style)
    } else {
        Span::styled(format!("{left_marker} {left_label:<21}"), left_style)
    };
    let right_span = Span::styled(format!(" {right_marker} {right_label}"), right_style);

    let used = 2
        + label_span.content.chars().count()
        + left_span.content.chars().count()
        + right_span.content.chars().count();
    let pad = (width as usize).saturating_sub(used);

    Line::from(vec![
        prefix,
        label_span,
        left_span,
        right_span,
        Span::styled(" ".repeat(pad), row_style),
    ])
}

fn render_profile_row(
    prof: &LaunchMenuProfileOption,
    is_selected: bool,
    is_focused: bool,
    width: u16,
    theme: &ThemePalette,
) -> Line<'static> {
    let radio = if is_selected { "(●) " } else { "( ) " };
    let suffix = if prof.is_default { " (default)" } else { "" };
    let badge_span_info = prof
        .badge
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|b| {
            (
                format!("[{b}] "),
                badge_tone_color(prof.badge_tone.as_deref(), theme),
            )
        });
    let backend = if prof.backend.trim().is_empty() {
        "host"
    } else {
        prof.backend.as_str()
    };
    let guard = if prof.prompt_on_enter {
        " · guard"
    } else {
        ""
    };
    let right_meta = format!("{backend} · {} mcp{guard}", prof.mcp_count);

    let badge_w = badge_span_info
        .as_ref()
        .map_or(0, |(b, _)| b.chars().count());
    let used_w =
        2 + radio.chars().count() + badge_w + prof.name.chars().count() + suffix.chars().count();
    let right_w = right_meta.chars().count() + 1;
    let gap = (width as usize).saturating_sub(used_w + right_w).max(1);

    let bg = if is_focused {
        theme.selection_bg
    } else {
        Color::Reset
    };
    let mut spans = vec![
        if is_focused {
            Span::styled("▌ ", Style::default().fg(theme.selection_bar).bg(bg))
        } else {
            Span::raw("  ")
        },
        Span::styled(
            radio,
            Style::default()
                .fg(if is_selected {
                    theme.accent
                } else {
                    theme.muted
                })
                .bg(bg)
                .add_modifier(if is_selected {
                    Modifier::BOLD
                } else {
                    Modifier::empty()
                }),
        ),
    ];
    if let Some((badge_label, badge_color)) = badge_span_info {
        spans.push(Span::styled(
            badge_label,
            Style::default()
                .fg(badge_color)
                .bg(bg)
                .add_modifier(Modifier::BOLD),
        ));
    }
    spans.push(Span::styled(
        prof.name.clone(),
        if is_focused {
            Style::default().fg(theme.selection_fg)
        } else {
            theme_text_style(theme)
        }
        .bg(bg)
        .add_modifier(if is_focused || is_selected {
            Modifier::BOLD
        } else {
            Modifier::empty()
        }),
    ));
    if !suffix.is_empty() {
        spans.push(Span::styled(
            suffix,
            Style::default().fg(theme.muted).bg(bg),
        ));
    }
    spans.push(Span::styled(" ".repeat(gap), Style::default().bg(bg)));
    spans.push(Span::styled(
        format!("{right_meta} "),
        Style::default().fg(theme.muted).bg(bg),
    ));
    Line::from(spans)
}

pub fn render_launch_menu(
    f: &mut Frame,
    area: Rect,
    state: &LaunchMenuState,
    theme: &ThemePalette,
) {
    let Some(geom) = launch_menu_geometry(area, state) else {
        return;
    };

    if theme.bg != Color::Reset {
        f.render_widget(
            ratatui::widgets::Block::default().style(Style::default().bg(theme.bg)),
            area,
        );
    }

    let focused_profile = match state.focused_section() {
        LaunchMenuSection::Profile(idx) => state.profiles.get(idx),
        _ => state.selected_profile(),
    };
    let active_desc = focused_profile
        .and_then(|p| p.description.as_deref())
        .map(str::trim)
        .filter(|d| !d.is_empty());

    let popup_area = geom.popup_area;
    f.render_widget(Clear, popup_area);
    let block = rounded_block(theme, true).title(" Grein Launch ");
    let inner = block.inner(popup_area);
    f.render_widget(block, popup_area);
    if inner.width == 0 || inner.height == 0 {
        return;
    }

    let server_label = if state.server_running {
        "Server [running]"
    } else {
        "Server [auto-start]"
    };
    let mode_line = render_toggle_row(
        "Launch Mode",
        server_label,
        "Sandbox",
        state.sandbox,
        state.focus_row == 0,
        inner.width,
        theme,
    );
    let pane_line = render_toggle_row(
        "Start Pane",
        "Shell",
        "Agent",
        state.start_in_agent,
        state.focus_row == 1,
        inner.width,
        theme,
    );
    f.render_widget(
        Paragraph::new(vec![mode_line, pane_line]),
        Rect::new(inner.x, inner.y, inner.width, 2.min(inner.height)),
    );
    if inner.height <= 2 {
        return;
    }

    if geom.show_header && geom.header_y < geom.inner.y + geom.inner.height {
        let header = Line::from(Span::styled(
            " Profiles:",
            Style::default()
                .fg(theme.muted)
                .add_modifier(Modifier::BOLD),
        ));
        f.render_widget(
            Paragraph::new(header),
            Rect::new(inner.x, geom.header_y, inner.width, 1),
        );
    }

    if geom.list_rect.height > 0 {
        let profile_lines: Vec<Line<'static>> = state
            .profiles
            .iter()
            .enumerate()
            .map(|(idx, prof)| {
                render_profile_row(
                    prof,
                    idx == state.selected_profile_idx,
                    state.focus_row == 2 + idx,
                    inner.width,
                    theme,
                )
            })
            .collect();
        f.render_widget(
            Paragraph::new(profile_lines).scroll((geom.scroll_y, 0)),
            geom.list_rect,
        );
    }

    if geom.desc_rows == 1 {
        if let Some(desc) = active_desc {
            let desc_line = Line::from(Span::styled(
                format!("  {desc}"),
                Style::default().fg(theme.muted),
            ));
            f.render_widget(
                Paragraph::new(desc_line),
                Rect::new(
                    inner.x,
                    inner.y + inner.height - 1 - geom.footer_rows,
                    inner.width,
                    1,
                ),
            );
        }
    }

    if geom.footer_rows == 1 {
        let footer = Line::from(Span::styled(
            " ↑/↓/j/k Navigate · ←/→/Space Select · Enter Launch · Esc/q Cancel",
            Style::default().fg(theme.muted),
        ));
        f.render_widget(
            Paragraph::new(footer),
            Rect::new(inner.x, inner.y + inner.height - 1, inner.width, 1),
        );
    }
}

pub fn run_launch_menu_with_tty_check(
    opts: LaunchMenuOptions,
    stdin_is_tty: bool,
    stdout_is_tty: bool,
) -> io::Result<Option<LaunchMenuSelection>> {
    if !stdin_is_tty || !stdout_is_tty {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "grein --menu requires an interactive terminal (TTY)",
        ));
    }

    let env = TerminalEnv::from_env();
    let adapter = default_adapter(&env);
    let mut host = TerminalSessionHost::new(
        adapter,
        env,
        TerminalSessionOptions {
            mouse_capture: true,
            ..TerminalSessionOptions::default()
        },
    )?;
    let initial_bytes = host.take_pending_input_bytes();
    let mut reader = UnixRawInputReader::new()?;
    reader.push_initial_bytes(&initial_bytes);

    let backend = ratatui::backend::CrosstermBackend::new(io::stdout());
    let mut terminal = ratatui::Terminal::new(backend)?;
    let theme = opts
        .theme
        .adapt_for_color_support(crate::theme::detect_terminal_truecolor());
    let mut state = LaunchMenuState::new(opts);
    let mut last_area = Rect::default();

    let outcome = loop {
        terminal.draw(|f| {
            last_area = f.area();
            render_launch_menu(f, f.area(), &state, &theme);
        })?;
        let decoded = match reader.read_next_outcome(Duration::from_millis(100))? {
            ReadNextOutcome::Event(ev) => ev,
            ReadNextOutcome::Timeout => continue,
            ReadNextOutcome::Eof => break None,
        };
        match decoded.event {
            Event::Key(key) => match state.handle_key(key) {
                LaunchMenuAction::Continue => {}
                LaunchMenuAction::Confirm => break Some(state.selection()),
                LaunchMenuAction::Cancel => break None,
            },
            Event::Mouse(mouse) => match state.handle_mouse(mouse, last_area) {
                LaunchMenuAction::Continue => {}
                LaunchMenuAction::Confirm => break Some(state.selection()),
                LaunchMenuAction::Cancel => break None,
            },
            Event::Resize(_, _) => {}
            _ => {}
        }
    };

    drop(terminal);
    drop(host);
    Ok(outcome)
}

pub fn run_launch_menu(opts: LaunchMenuOptions) -> io::Result<Option<LaunchMenuSelection>> {
    run_launch_menu_with_tty_check(opts, io::stdin().is_terminal(), io::stdout().is_terminal())
}
