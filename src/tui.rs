//! Full-screen TUI for search and playback.

use crate::client::YtmClient;
use crate::error::{Error, Result};
use crate::parse::SearchResult;
use crate::player::{PlayerBackend, PlayerCommand};
use crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use crossterm::execute;
use crossterm::terminal::{
    disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen,
};
use ratatui::backend::CrosstermBackend;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, List, ListItem, ListState, Paragraph, Wrap};
use ratatui::Terminal;
use std::io::{self, Stdout};
use std::process::Child;
use std::time::Duration;

/// Which pane has keyboard focus.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Focus {
    Search,
    Results,
}

/// Running full-screen app state.
struct App {
    client: YtmClient,
    focus: Focus,
    query: String,
    results: Vec<SearchResult>,
    list_state: ListState,
    status: String,
    now_playing: Option<String>,
    player: Option<Child>,
    searching: bool,
    should_quit: bool,
}

impl App {
    fn new(client: YtmClient) -> Self {
        let mut list_state = ListState::default();
        list_state.select(Some(0));
        Self {
            client,
            focus: Focus::Search,
            query: String::new(),
            results: Vec::new(),
            list_state,
            status: "Type a query and press Enter to search.  / focus search  ·  ↑↓ select  ·  Enter play  ·  s stop  ·  q / Ctrl+C / Ctrl+D quit".into(),
            now_playing: None,
            player: None,
            searching: false,
            should_quit: false,
        }
    }

    fn selected_index(&self) -> Option<usize> {
        self.list_state.selected()
    }

    fn playable_results(&self) -> Vec<&SearchResult> {
        self.results
            .iter()
            .filter(|r| r.playable_id().is_some())
            .collect()
    }

    fn run_search(&mut self) {
        let q = self.query.trim().to_string();
        if q.is_empty() {
            self.status = "Enter a search query first.".into();
            return;
        }
        self.searching = true;
        self.status = format!("Searching for “{q}”…");
        // Search is blocking; UI shows "searching" after next frame if we painted first.
        match self.client.search(&q, Some("songs")) {
            Ok(results) => {
                // Prefer playable songs; keep others after.
                let mut playable: Vec<_> = results
                    .into_iter()
                    .filter(|r| r.playable_id().is_some())
                    .collect();
                if playable.is_empty() {
                    // Retry without filter for broader hits
                    match self.client.search(&q, None) {
                        Ok(all) => {
                            playable = all
                                .into_iter()
                                .filter(|r| r.playable_id().is_some())
                                .collect();
                        }
                        Err(e) => {
                            self.status = format!("Search failed: {e}");
                            self.searching = false;
                            return;
                        }
                    }
                }
                let n = playable.len();
                self.results = playable;
                if n == 0 {
                    self.list_state.select(None);
                    self.status = format!("No playable results for “{q}”.");
                } else {
                    self.list_state.select(Some(0));
                    self.focus = Focus::Results;
                    self.status = format!("{n} result(s). ↑↓ to select, Enter to play.");
                }
            }
            Err(e) => {
                self.status = format!("Search failed: {e}");
            }
        }
        self.searching = false;
    }

    fn play_selected(&mut self) {
        let playable = self.playable_results();
        let Some(idx) = self.selected_index() else {
            self.status = "Nothing selected.".into();
            return;
        };
        if idx >= playable.len() {
            self.status = "Nothing selected.".into();
            return;
        }
        let item = playable[idx];
        let Some(id) = item.playable_id().map(str::to_string) else {
            self.status = "Selected item has no playable id.".into();
            return;
        };
        let title = item.title.clone();
        let artists = item.artists_display();
        self.stop_player();
        let cmd = PlayerCommand::for_video_id(&id, PlayerBackend::Mpv);
        match cmd.spawn_background() {
            Ok(child) => {
                self.player = Some(child);
                self.now_playing = Some(format!("{title} — {artists}  [{id}]"));
                self.status = "Playing…  s to stop".into();
            }
            Err(e) => {
                self.status = format!("Play failed: {e}");
                self.now_playing = None;
            }
        }
    }

    fn stop_player(&mut self) {
        if let Some(mut child) = self.player.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
        if self.now_playing.is_some() {
            self.now_playing = None;
            self.status = "Stopped.".into();
        }
    }

    /// Reap finished player so status stays accurate.
    fn poll_player(&mut self) {
        if let Some(child) = self.player.as_mut() {
            match child.try_wait() {
                Ok(Some(_)) => {
                    self.player = None;
                    self.now_playing = None;
                    if !self.status.starts_with("Search") && !self.status.starts_with("No ") {
                        self.status = "Playback finished.".into();
                    }
                }
                Ok(None) => {}
                Err(_) => {
                    self.player = None;
                }
            }
        }
    }

    fn select_next(&mut self) {
        let n = self.playable_results().len();
        if n == 0 {
            return;
        }
        let i = self.selected_index().unwrap_or(0);
        self.list_state.select(Some((i + 1) % n));
    }

    fn select_prev(&mut self) {
        let n = self.playable_results().len();
        if n == 0 {
            return;
        }
        let i = self.selected_index().unwrap_or(0);
        self.list_state.select(Some(if i == 0 { n - 1 } else { i - 1 }));
    }

    fn on_key(&mut self, key: KeyEvent) {
        if key.kind != KeyEventKind::Press && key.kind != KeyEventKind::Repeat {
            return;
        }

        // Global quit: Ctrl+C, Ctrl+D, Ctrl+Q
        if is_quit_key(&key) {
            self.should_quit = true;
            return;
        }

        match self.focus {
            Focus::Search => match key.code {
                KeyCode::Esc => {
                    if !self.query.is_empty() {
                        self.query.clear();
                    } else {
                        self.focus = Focus::Results;
                    }
                }
                KeyCode::Enter => self.run_search(),
                KeyCode::Backspace => {
                    self.query.pop();
                }
                KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                    self.query.push(c);
                }
                KeyCode::Tab | KeyCode::Down => {
                    if !self.results.is_empty() {
                        self.focus = Focus::Results;
                    }
                }
                KeyCode::Char('q') if self.query.is_empty() => {
                    self.should_quit = true;
                }
                _ => {}
            },
            Focus::Results => match key.code {
                KeyCode::Char('q') => self.should_quit = true,
                KeyCode::Char('/') | KeyCode::Char('i') => {
                    self.focus = Focus::Search;
                }
                KeyCode::Char('s') | KeyCode::Char('x') => self.stop_player(),
                KeyCode::Down | KeyCode::Char('j') => self.select_next(),
                KeyCode::Up | KeyCode::Char('k') => self.select_prev(),
                KeyCode::Enter | KeyCode::Char(' ') | KeyCode::Char('p') => self.play_selected(),
                KeyCode::Esc => self.focus = Focus::Search,
                KeyCode::Tab => self.focus = Focus::Search,
                _ => {}
            },
        }
    }
}

fn is_quit_key(key: &KeyEvent) -> bool {
    // Ctrl+C / Ctrl+D / Ctrl+Q
    if key.modifiers.contains(KeyModifiers::CONTROL) {
        match key.code {
            KeyCode::Char('c') | KeyCode::Char('C') => return true,
            KeyCode::Char('d') | KeyCode::Char('D') => return true,
            KeyCode::Char('q') | KeyCode::Char('Q') => return true,
            _ => {}
        }
    }
    false
}

impl Drop for App {
    fn drop(&mut self) {
        self.stop_player();
    }
}

/// Enter alternate screen, run the TUI event loop, restore terminal.
pub fn run(client: YtmClient) -> Result<()> {
    enable_raw_mode().map_err(|e| Error::Message(format!("raw mode: {e}")))?;
    let mut stdout = io::stdout();
    execute!(stdout, EnterAlternateScreen)
        .map_err(|e| Error::Message(format!("enter alt screen: {e}")))?;
    let backend = CrosstermBackend::new(stdout);
    let mut terminal =
        Terminal::new(backend).map_err(|e| Error::Message(format!("terminal: {e}")))?;

    let mut app = App::new(client);
    let result = run_loop(&mut terminal, &mut app);

    // Always restore terminal
    let _ = disable_raw_mode();
    let mut out = io::stdout();
    let _ = execute!(out, LeaveAlternateScreen);
    let _ = terminal.show_cursor();

    result
}

fn run_loop(
    terminal: &mut Terminal<CrosstermBackend<Stdout>>,
    app: &mut App,
) -> Result<()> {
    loop {
        app.poll_player();
        terminal
            .draw(|f| ui(f, app))
            .map_err(|e| Error::Message(format!("draw: {e}")))?;
        // list_state is updated inside ui via mutable borrow — selection lives on app

        if app.should_quit {
            app.stop_player();
            break;
        }

        // Poll so we can update player status without keys
        if event::poll(Duration::from_millis(200))
            .map_err(|e| Error::Message(format!("poll: {e}")))?
        {
            match event::read().map_err(|e| Error::Message(format!("read: {e}")))? {
                Event::Key(key) => app.on_key(key),
                Event::Resize(_, _) => {}
                _ => {}
            }
        }
    }
    Ok(())
}

fn ui(frame: &mut ratatui::Frame, app: &mut App) {
    let area = frame.area();
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(3), // title
            Constraint::Length(3), // search
            Constraint::Min(5),    // results
            Constraint::Length(3), // now playing
            Constraint::Length(3), // status / help
        ])
        .split(area);

    draw_title(frame, chunks[0]);
    draw_search(frame, chunks[1], app);
    draw_results(frame, chunks[2], app);
    draw_now_playing(frame, chunks[3], app);
    draw_help(frame, chunks[4], app);
}

fn draw_title(frame: &mut ratatui::Frame, area: Rect) {
    let title = Paragraph::new(Line::from(vec![
        Span::styled(
            " yt-cli ",
            Style::default()
                .fg(Color::Black)
                .bg(Color::Magenta)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            "  YouTube Music",
            Style::default()
                .fg(Color::Magenta)
                .add_modifier(Modifier::BOLD),
        ),
        Span::raw("  ·  full-screen player"),
    ]))
    .block(
        Block::default()
            .borders(Borders::ALL)
            .border_style(Style::default().fg(Color::Magenta)),
    );
    frame.render_widget(title, area);
}

fn draw_search(frame: &mut ratatui::Frame, area: Rect, app: &App) {
    let focused = app.focus == Focus::Search;
    let border = if focused {
        Style::default().fg(Color::Cyan)
    } else {
        Style::default().fg(Color::DarkGray)
    };
    let label = if focused { " Search (active) " } else { " Search  [/] " };
    let cursor = if focused { "█" } else { "" };
    let text = format!(" {}{}", app.query, cursor);
    let p = Paragraph::new(text)
        .style(if focused {
            Style::default().fg(Color::White)
        } else {
            Style::default().fg(Color::Gray)
        })
        .block(
            Block::default()
                .borders(Borders::ALL)
                .border_style(border)
                .title(label),
        );
    frame.render_widget(p, area);
}

fn draw_results(frame: &mut ratatui::Frame, area: Rect, app: &mut App) {
    let focused = app.focus == Focus::Results;
    let border = if focused {
        Style::default().fg(Color::Green)
    } else {
        Style::default().fg(Color::DarkGray)
    };

    let n = app.results.iter().filter(|r| r.playable_id().is_some()).count();
    let items: Vec<ListItem> = if n == 0 {
        vec![ListItem::new(Span::styled(
            "  No results yet — type a query above and press Enter.",
            Style::default().fg(Color::DarkGray),
        ))]
    } else {
        app.results
            .iter()
            .filter(|r| r.playable_id().is_some())
            .enumerate()
            .map(|(i, r)| {
                let id = r.playable_id().unwrap_or("-");
                let line = format!(
                    " {:>2}.  {}  —  {}   ({})",
                    i + 1,
                    r.title,
                    r.artists_display(),
                    id
                );
                ListItem::new(line)
            })
            .collect()
    };

    let list = List::new(items)
        .block(
            Block::default()
                .borders(Borders::ALL)
                .border_style(border)
                .title(format!(" Results ({n}) ")),
        )
        .highlight_style(
            Style::default()
                .bg(Color::Green)
                .fg(Color::Black)
                .add_modifier(Modifier::BOLD),
        )
        .highlight_symbol("▶ ");

    frame.render_stateful_widget(list, area, &mut app.list_state);
}

fn draw_now_playing(frame: &mut ratatui::Frame, area: Rect, app: &App) {
    let (text, style) = if let Some(ref np) = app.now_playing {
        (
            format!(" ♪  {np}"),
            Style::default()
                .fg(Color::Yellow)
                .add_modifier(Modifier::BOLD),
        )
    } else {
        (
            " ♪  Nothing playing".into(),
            Style::default().fg(Color::DarkGray),
        )
    };
    let p = Paragraph::new(text).style(style).block(
        Block::default()
            .borders(Borders::ALL)
            .border_style(Style::default().fg(Color::Yellow))
            .title(" Now playing "),
    );
    frame.render_widget(p, area);
}

fn draw_help(frame: &mut ratatui::Frame, area: Rect, app: &App) {
    let help = if app.searching {
        "Searching…".to_string()
    } else {
        app.status.clone()
    };
    let keys = "  Enter search/play  ·  j/k or ↑↓  ·  / search  ·  s stop  ·  q / Ctrl+C / Ctrl+D quit  ";
    let p = Paragraph::new(vec![
        Line::from(Span::styled(help, Style::default().fg(Color::White))),
        Line::from(Span::styled(keys, Style::default().fg(Color::DarkGray))),
    ])
    .wrap(Wrap { trim: true })
    .block(
        Block::default()
            .borders(Borders::ALL)
            .border_style(Style::default().fg(Color::DarkGray))
            .title(" Status "),
    );
    frame.render_widget(p, area);
}
