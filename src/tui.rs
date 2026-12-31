//! Interactive terminal UI (ratatui + crossterm).
//!
//! Layout: a header, a stats strip, then a split view — duplicate groups
//! on the left (scrollable, selectable), the selected group's file paths
//! on the right — and a footer with the key bindings. The TUI is purely a
//! viewer: the TUI never deletes or modifies files (deletion is GUI-only).

use std::io::{self, Stdout};

use crossterm::event::{self, Event, KeyCode, KeyEventKind};
use crossterm::execute;
use crossterm::terminal::{
    disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen,
};
use ratatui::backend::CrosstermBackend;
use ratatui::layout::{Alignment, Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, List, ListItem, ListState, Paragraph, Wrap};
use ratatui::{Frame, Terminal};

use crate::finder::ScanReport;
use crate::report::human_bytes;

/// Selection state for the group list.
#[derive(Debug, Default)]
pub struct App {
    pub selected: usize,
}

impl App {
    pub fn new() -> Self {
        Self { selected: 0 }
    }

    pub fn move_by(&mut self, delta: isize, group_count: usize) {
        if group_count == 0 {
            self.selected = 0;
            return;
        }
        let next = self.selected as isize + delta;
        self.selected = next.clamp(0, group_count as isize - 1) as usize;
    }

    pub fn select_first(&mut self) {
        self.selected = 0;
    }

    pub fn select_last(&mut self, group_count: usize) {
        self.selected = group_count.saturating_sub(1);
    }
}

/// Show `report` in the TUI until the user quits (`q` or `Esc`).
/// The terminal is restored even if drawing or event reading fails.
pub fn run(report: &ScanReport) -> io::Result<()> {
    enable_raw_mode()?;
    let mut stdout = io::stdout();
    if let Err(e) = execute!(stdout, EnterAlternateScreen) {
        let _ = disable_raw_mode();
        return Err(e);
    }
    let backend = CrosstermBackend::new(stdout);
    let mut terminal = match Terminal::new(backend) {
        Ok(terminal) => terminal,
        Err(e) => {
            let _ = disable_raw_mode();
            let _ = execute!(io::stdout(), LeaveAlternateScreen);
            return Err(e);
        }
    };

    let result = event_loop(&mut terminal, report);

    let _ = disable_raw_mode();
    let _ = execute!(terminal.backend_mut(), LeaveAlternateScreen);
    let _ = terminal.show_cursor();
    result
}

fn event_loop(
    terminal: &mut Terminal<CrosstermBackend<Stdout>>,
    report: &ScanReport,
) -> io::Result<()> {
    let mut app = App::new();
    let group_count = report.groups.len();
    loop {
        terminal.draw(|frame| draw(frame, report, &app))?;

        if let Event::Key(key) = event::read()? {
            if key.kind != KeyEventKind::Press {
                continue;
            }
            match key.code {
                KeyCode::Char('q') | KeyCode::Esc => return Ok(()),
                KeyCode::Down | KeyCode::Char('j') => app.move_by(1, group_count),
                KeyCode::Up | KeyCode::Char('k') => app.move_by(-1, group_count),
                KeyCode::PageDown => app.move_by(10, group_count),
                KeyCode::PageUp => app.move_by(-10, group_count),
                KeyCode::Home | KeyCode::Char('g') => app.select_first(),
                KeyCode::End | KeyCode::Char('G') => app.select_last(group_count),
                _ => {}
            }
        }
    }
}

fn draw(frame: &mut Frame, report: &ScanReport, app: &App) {
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(3), // header
            Constraint::Length(3), // stats
            Constraint::Min(0),    // groups + detail
            Constraint::Length(1), // footer
        ])
        .split(frame.area());

    draw_header(frame, chunks[0], report);
    draw_stats(frame, chunks[1], report);

    let panes = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Percentage(55), Constraint::Percentage(45)])
        .split(chunks[2]);
    draw_groups(frame, panes[0], report, app);
    draw_detail(frame, panes[1], report, app);

    let footer = Paragraph::new(Line::from(vec![
        Span::styled(" q", Style::default().add_modifier(Modifier::BOLD)),
        Span::raw(" quit   "),
        Span::styled("↑/↓ j/k", Style::default().add_modifier(Modifier::BOLD)),
        Span::raw(" move   "),
        Span::styled("PgUp/PgDn", Style::default().add_modifier(Modifier::BOLD)),
        Span::raw(" page   "),
        Span::styled("g/G", Style::default().add_modifier(Modifier::BOLD)),
        Span::raw(" first/last   ·   report only — nothing is ever deleted"),
    ]))
    .alignment(Alignment::Center);
    frame.render_widget(footer, chunks[3]);
}

fn draw_header(frame: &mut Frame, area: Rect, report: &ScanReport) {
    let roots = report
        .roots
        .iter()
        .map(|p| p.display().to_string())
        .collect::<Vec<_>>()
        .join(", ");
    let header = Paragraph::new(Line::from(vec![
        Span::styled(
            " dupefinder ",
            Style::default()
                .fg(Color::Cyan)
                .add_modifier(Modifier::BOLD),
        ),
        Span::raw(format!("— duplicate files in {roots}")),
    ]))
    .block(Block::default().borders(Borders::ALL).title(" Duplicate Finder "));
    frame.render_widget(header, area);
}

fn draw_stats(frame: &mut Frame, area: Rect, report: &ScanReport) {
    let stats = &report.stats;
    let mut line = format!(
        " Scanned {} file(s) ({})  ·  {} group(s)  ·  {} duplicate file(s)  ·  {} wasted",
        stats.files_scanned,
        human_bytes(stats.bytes_scanned),
        stats.duplicate_groups,
        stats.duplicate_files,
        human_bytes(stats.wasted_bytes),
    );
    if !report.errors.is_empty() {
        line.push_str(&format!("  ·  {} unreadable", report.errors.len()));
    }
    let widget = Paragraph::new(line)
        .style(Style::default().fg(Color::Yellow))
        .block(Block::default().borders(Borders::ALL).title(" Stats "));
    frame.render_widget(widget, area);
}

fn draw_groups(frame: &mut Frame, area: Rect, report: &ScanReport, app: &App) {
    let block = Block::default()
        .borders(Borders::ALL)
        .title(format!(" Groups ({}) ", report.groups.len()));

    if report.groups.is_empty() {
        let empty = Paragraph::new("No duplicates found. Nice and tidy.")
            .block(block)
            .alignment(Alignment::Center);
        frame.render_widget(empty, area);
        return;
    }

    let items: Vec<ListItem> = report
        .groups
        .iter()
        .enumerate()
        .map(|(index, group)| {
            ListItem::new(Line::from(vec![
                Span::styled(
                    format!("#{} ", index + 1),
                    Style::default().fg(Color::DarkGray),
                ),
                Span::raw(format!(
                    "{} files × {}",
                    group.paths.len(),
                    human_bytes(group.size)
                )),
                Span::styled(
                    format!("  wasted {}", human_bytes(group.wasted_bytes())),
                    Style::default().fg(Color::Red),
                ),
                Span::styled(
                    format!("  {}", &group.hash[..group.hash.len().min(8)]),
                    Style::default().fg(Color::DarkGray),
                ),
            ]))
        })
        .collect();

    let list = List::new(items)
        .block(block)
        .highlight_style(
            Style::default()
                .bg(Color::DarkGray)
                .add_modifier(Modifier::BOLD),
        )
        .highlight_symbol("> ");
    let mut state = ListState::default();
    state.select(Some(app.selected.min(report.groups.len() - 1)));
    frame.render_stateful_widget(list, area, &mut state);
}

fn draw_detail(frame: &mut Frame, area: Rect, report: &ScanReport, app: &App) {
    let (title, body) = match report.groups.get(app.selected) {
        Some(group) => {
            let mut lines = vec![
                Line::from(format!(
                    "{} copies × {} — keep one, {} is redundant",
                    group.paths.len(),
                    human_bytes(group.size),
                    human_bytes(group.wasted_bytes())
                )),
                Line::from(Span::styled(
                    format!("sha256 {}", group.hash),
                    Style::default().fg(Color::DarkGray),
                )),
                Line::raw(""),
            ];
            for path in &group.paths {
                lines.push(Line::raw(format!("  {}", path.display())));
            }
            (format!(" Group #{} ", app.selected + 1), lines)
        }
        None => (
            " Detail ".to_string(),
            vec![Line::raw("Select a group to see its files.")],
        ),
    };
    let detail = Paragraph::new(body)
        .block(Block::default().borders(Borders::ALL).title(title))
        .wrap(Wrap { trim: false });
    frame.render_widget(detail, area);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selection_clamps_at_both_ends() {
        let mut app = App::new();
        app.move_by(-1, 5);
        assert_eq!(app.selected, 0);
        app.move_by(3, 5);
        assert_eq!(app.selected, 3);
        app.move_by(100, 5);
        assert_eq!(app.selected, 4);
        app.select_first();
        assert_eq!(app.selected, 0);
        app.select_last(5);
        assert_eq!(app.selected, 4);
    }

    #[test]
    fn selection_with_no_groups_is_safe() {
        let mut app = App::new();
        app.move_by(1, 0);
        app.select_last(0);
        assert_eq!(app.selected, 0);
    }
}
