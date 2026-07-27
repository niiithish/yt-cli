//! Full-screen TUI for search and playback.

use crate::cache::SearchCache;
use crate::client::YtmClient;
use crate::config::ConfigPaths;
use crate::error::{Error, Result};
use crate::favorites::FavoritesStore;
use crate::parse::SearchResult;
use crate::player::PlayerSession;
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
use std::time::Duration;

/// Which pane has keyboard focus.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Focus {
    Search,
    Results,
}

/// What the results list is showing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ListMode {
    Search,
    Favorites,
}

/// Running full-screen app state.
struct App {
    client: YtmClient,
    focus: Focus,
    list_mode: ListMode,
    query: String,
    /// Last search results (kept when browsing favorites so we can return).
    search_results: Vec<SearchResult>,
    results: Vec<SearchResult>,
    list_state: ListState,
    status: String,
    /// Display line for the now-playing bar.
    now_playing: Option<String>,
    /// Video id of the active track (for list-row indicator).
    now_playing_id: Option<String>,
    player: Option<PlayerSession>,
    searching: bool,
    should_quit: bool,
    cache: SearchCache,
    favorites: FavoritesStore,
}

impl App {
    fn new(client: YtmClient) -> Self {
        let paths = ConfigPaths::resolve().unwrap_or_else(|_| {
            ConfigPaths::under(
                std::env::temp_dir().join(format!("yt-cli-{}", std::process::id())),
            )
        });
        let _ = paths.ensure_root();

        let favorites = FavoritesStore::load(&paths.favorites);
        let fav_results = favorites.as_search_results();
        let fav_n = fav_results.len();

        let mut list_state = ListState::default();
        let (list_mode, results, focus, status) = if fav_n > 0 {
            list_state.select(Some(0));
            (
                ListMode::Favorites,
                fav_results,
                Focus::Results,
                format!(
                    "{fav_n} favorite(s). Enter play · f unfavorite · / search · v toggle list"
                ),
            )
        } else {
            list_state.select(None);
            (
                ListMode::Search,
                Vec::new(),
                Focus::Search,
                "No favorites yet. Type a query and press Enter to search, then f to favorite."
                    .into(),
            )
        };

        Self {
            client,
            focus,
            list_mode,
            query: String::new(),
            search_results: Vec::new(),
            results,
            list_state,
            status,
            now_playing: None,
            now_playing_id: None,
            player: None,
            searching: false,
            should_quit: false,
            cache: SearchCache::load(&paths.search_cache),
            favorites,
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

    fn selected_item(&self) -> Option<&SearchResult> {
        let idx = self.selected_index()?;
        let playable = self.playable_results();
        playable.get(idx).copied()
    }

    fn run_search(&mut self) {
        let q = self.query.trim().to_string();
        if q.is_empty() {
            self.status = "Enter a search query first.".into();
            return;
        }

        // Prefer disk/memory cache for instant re-search.
        if let Some(cached) = self.cache.get(&q, Some("songs")) {
            self.apply_results(cached, &q, true);
            return;
        }
        // Broader cache key if songs filter was empty last time.
        if let Some(cached) = self.cache.get(&q, None) {
            self.apply_results(cached, &q, true);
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
                let mut filter_used = Some("songs");
                if playable.is_empty() {
                    // Retry without filter for broader hits
                    match self.client.search(&q, None) {
                        Ok(all) => {
                            playable = all
                                .into_iter()
                                .filter(|r| r.playable_id().is_some())
                                .collect();
                            filter_used = None;
                        }
                        Err(e) => {
                            self.status = format!("Search failed: {e}");
                            self.searching = false;
                            return;
                        }
                    }
                }
                if let Err(e) = self.cache.put(&q, filter_used, playable.clone()) {
                    // Non-fatal: still show results.
                    self.status = format!("Cached write failed ({e}); showing results anyway.");
                }
                self.apply_results(playable, &q, false);
            }
            Err(e) => {
                self.status = format!("Search failed: {e}");
            }
        }
        self.searching = false;
    }

    fn apply_results(&mut self, playable: Vec<SearchResult>, q: &str, from_cache: bool) {
        let n = playable.len();
        self.search_results = playable.clone();
        self.results = playable;
        self.list_mode = ListMode::Search;
        if n == 0 {
            self.list_state.select(None);
            self.status = format!("No playable results for “{q}”.");
        } else {
            self.list_state.select(Some(0));
            self.focus = Focus::Results;
            let src = if from_cache { " (cached)" } else { "" };
            self.status = format!("{n} result(s){src}. ↑↓ select · Enter play · f favorite · Space pause");
        }
        self.searching = false;
    }

    fn play_selected(&mut self) {
        let Some(item) = self.selected_item().cloned() else {
            self.status = "Nothing selected.".into();
            return;
        };
        let Some(id) = item.playable_id().map(str::to_string) else {
            self.status = "Selected item has no playable id.".into();
            return;
        };
        let title = item.title.clone();
        let artists = item.artists_display();
        self.stop_player();
        match PlayerSession::start(&id) {
            Ok(session) => {
                self.player = Some(session);
                self.now_playing_id = Some(id.clone());
                self.now_playing = Some(format!("{title} — {artists}  [{id}]"));
                self.status = "Playing…  Space/p pause · s stop · f favorite".into();
            }
            Err(e) => {
                self.status = format!("Play failed: {e}");
                self.now_playing = None;
                self.now_playing_id = None;
            }
        }
    }

    fn stop_player(&mut self) {
        if let Some(mut session) = self.player.take() {
            session.stop();
        }
        if self.now_playing.is_some() || self.now_playing_id.is_some() {
            self.now_playing = None;
            self.now_playing_id = None;
            self.status = "Stopped.".into();
        }
    }

    fn toggle_pause(&mut self) {
        let Some(session) = self.player.as_mut() else {
            // Nothing playing — treat as play selected.
            self.play_selected();
            return;
        };
        match session.toggle_pause() {
            Ok(paused) => {
                if paused {
                    self.status = "Paused.  Space/p to resume · s stop".into();
                } else {
                    self.status = "Playing…  Space/p pause · s stop".into();
                }
            }
            Err(e) => {
                self.status = format!("Pause/resume failed: {e}");
            }
        }
    }

    fn pause(&mut self) {
        let Some(session) = self.player.as_mut() else {
            self.status = "Nothing playing to pause.".into();
            return;
        };
        if session.is_paused() {
            self.status = "Already paused.  Space/p to resume".into();
            return;
        }
        match session.pause() {
            Ok(()) => self.status = "Paused.  Space/p to resume · s stop".into(),
            Err(e) => self.status = format!("Pause failed: {e}"),
        }
    }

    fn resume(&mut self) {
        let Some(session) = self.player.as_mut() else {
            self.status = "Nothing playing to resume.".into();
            return;
        };
        if !session.is_paused() {
            self.status = "Already playing.  Space/p to pause".into();
            return;
        }
        match session.resume() {
            Ok(()) => self.status = "Playing…  Space/p pause · s stop".into(),
            Err(e) => self.status = format!("Resume failed: {e}"),
        }
    }

    fn toggle_favorite_selected(&mut self) {
        let Some(item) = self.selected_item().cloned() else {
            self.status = "Nothing selected to favorite.".into();
            return;
        };
        match self.favorites.toggle_from_result(&item) {
            Ok((true, title)) => {
                self.status = format!("★ Favorited “{title}”.  v to view favorites");
                // Refresh favorites view if currently showing it.
                if self.list_mode == ListMode::Favorites {
                    self.show_favorites();
                }
            }
            Ok((false, title)) => {
                self.status = format!("☆ Removed “{title}” from favorites.");
                if self.list_mode == ListMode::Favorites {
                    self.show_favorites();
                }
            }
            Err(e) => {
                self.status = format!("Favorite failed: {e}");
            }
        }
    }

    fn show_favorites(&mut self) {
        let list = self.favorites.as_search_results();
        let n = list.len();
        self.results = list;
        self.list_mode = ListMode::Favorites;
        self.focus = Focus::Results;
        if n == 0 {
            self.list_state.select(None);
            self.status = "No favorites yet. Select a track and press f.".into();
        } else {
            let sel = self.list_state.selected().unwrap_or(0).min(n - 1);
            self.list_state.select(Some(sel));
            self.status = format!("{n} favorite(s). Enter play · f unfavorite · v back to search");
        }
    }

    fn show_search_results(&mut self) {
        self.results = self.search_results.clone();
        self.list_mode = ListMode::Search;
        let n = self.playable_results().len();
        if n == 0 {
            self.list_state.select(None);
            self.status = "No search results. Type a query and press Enter.".into();
        } else {
            let sel = self.list_state.selected().unwrap_or(0).min(n - 1);
            self.list_state.select(Some(sel));
            self.status = format!("{n} result(s). ↑↓ select · Enter play · f favorite · v favorites");
        }
    }

    fn toggle_list_mode(&mut self) {
        match self.list_mode {
            ListMode::Search => self.show_favorites(),
            ListMode::Favorites => self.show_search_results(),
        }
    }

    /// Reap finished player so status stays accurate.
    fn poll_player(&mut self) {
        if let Some(session) = self.player.as_mut() {
            match session.try_wait() {
                Ok(Some(_)) => {
                    self.player = None;
                    self.now_playing = None;
                    self.now_playing_id = None;
                    if !self.status.starts_with("Search") && !self.status.starts_with("No ") {
                        self.status = "Playback finished.".into();
                    }
                }
                Ok(None) => {}
                Err(_) => {
                    self.player = None;
                    self.now_playing_id = None;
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

        // Global playback controls (work even while typing if Ctrl held)
        if key.modifiers.contains(KeyModifiers::CONTROL) {
            match key.code {
                KeyCode::Char('p') | KeyCode::Char('P') => {
                    self.toggle_pause();
                    return;
                }
                _ => {}
            }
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
                    // Single-letter shortcuts only when query is empty (like q for quit)
                    if self.query.is_empty() {
                        match c {
                            'q' => {
                                self.should_quit = true;
                                return;
                            }
                            'v' => {
                                self.toggle_list_mode();
                                return;
                            }
                            _ => {}
                        }
                    }
                    self.query.push(c);
                }
                KeyCode::Tab | KeyCode::Down if !self.results.is_empty() => {
                    self.focus = Focus::Results;
                }
                _ => {}
            },
            Focus::Results => match key.code {
                KeyCode::Char('q') => self.should_quit = true,
                KeyCode::Char('/') | KeyCode::Char('i') => {
                    self.focus = Focus::Search;
                }
                KeyCode::Char('s') | KeyCode::Char('x') => self.stop_player(),
                KeyCode::Char('f') => self.toggle_favorite_selected(),
                KeyCode::Char('v') => self.toggle_list_mode(),
                // Pause / resume (and play if idle)
                KeyCode::Char(' ') | KeyCode::Char('p') => self.toggle_pause(),
                // Explicit pause / resume
                KeyCode::Char('P') => self.pause(),
                KeyCode::Char('R') => self.resume(),
                KeyCode::Down | KeyCode::Char('j') => self.select_next(),
                KeyCode::Up | KeyCode::Char('k') => self.select_prev(),
                KeyCode::Enter => self.play_selected(),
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

    draw_title(frame, chunks[0], app);
    draw_search(frame, chunks[1], app);
    draw_results(frame, chunks[2], app);
    draw_now_playing(frame, chunks[3], app);
    draw_help(frame, chunks[4], app);
}

fn draw_title(frame: &mut ratatui::Frame, area: Rect, app: &App) {
    let fav_n = app.favorites.len();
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
        Span::raw(format!("  ·  ★ {fav_n} favorites")),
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
    let label = if focused {
        " Search (active) "
    } else {
        " Search  [/] "
    };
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

    let n = app
        .results
        .iter()
        .filter(|r| r.playable_id().is_some())
        .count();
    let empty_msg = match app.list_mode {
        ListMode::Search => "  No results yet — type a query above and press Enter.",
        ListMode::Favorites => "  No favorites yet — select a track and press f.",
    };

    // Inner list width: borders (2) + highlight symbol ("▶ " = 2 cols).
    let row_width = area.width.saturating_sub(4) as usize;
    let playing_id = app.now_playing_id.as_deref();
    let paused = app.player.as_ref().map(|p| p.is_paused()).unwrap_or(false);

    let items: Vec<ListItem> = if n == 0 {
        vec![ListItem::new(Span::styled(
            empty_msg,
            Style::default().fg(Color::DarkGray),
        ))]
    } else {
        app.results
            .iter()
            .filter(|r| r.playable_id().is_some())
            .enumerate()
            .map(|(i, r)| {
                let id = r.playable_id().unwrap_or("-");
                let star = if r
                    .playable_id()
                    .map(|vid| app.favorites.contains(vid))
                    .unwrap_or(false)
                {
                    "★"
                } else {
                    " "
                };
                let left = format!(
                    " {star} {:>2}.  {}  —  {}   ({})",
                    i + 1,
                    r.title,
                    r.artists_display(),
                    id
                );

                let is_current = playing_id == Some(id);
                if is_current {
                    let (badge, badge_style) = if paused {
                        (
                            " ⏸ PAUSED ",
                            Style::default()
                                .fg(Color::LightBlue)
                                .add_modifier(Modifier::BOLD),
                        )
                    } else {
                        (
                            " ♪ PLAYING ",
                            Style::default()
                                .fg(Color::Yellow)
                                .add_modifier(Modifier::BOLD),
                        )
                    };
                    ListItem::new(row_with_right_badge(&left, badge, badge_style, row_width))
                } else {
                    ListItem::new(left)
                }
            })
            .collect()
    };

    let title = match app.list_mode {
        ListMode::Search => format!(" Results ({n}) "),
        ListMode::Favorites => format!(" ★ Favorites ({n})  [v = search] "),
    };

    let list = List::new(items)
        .block(
            Block::default()
                .borders(Borders::ALL)
                .border_style(border)
                .title(title),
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

/// Build a list row with `badge` right-aligned within `width` columns.
fn row_with_right_badge(left: &str, badge: &str, badge_style: Style, width: usize) -> Line<'static> {
    // Approximate terminal columns (ASCII-heavy rows; badges are short).
    let left_cols = display_cols(left);
    let badge_cols = display_cols(badge);
    if width == 0 {
        return Line::from(Span::raw(left.to_string()));
    }
    if left_cols + badge_cols >= width {
        // Not enough room: trim left and stick badge at the end.
        let keep = width.saturating_sub(badge_cols + 1);
        let trimmed = trim_to_cols(left, keep);
        return Line::from(vec![
            Span::raw(format!("{trimmed} ")),
            Span::styled(badge.to_string(), badge_style),
        ]);
    }
    let pad = width - left_cols - badge_cols;
    Line::from(vec![
        Span::raw(left.to_string()),
        Span::raw(" ".repeat(pad)),
        Span::styled(badge.to_string(), badge_style),
    ])
}

fn display_cols(s: &str) -> usize {
    // Treat most chars as 1 col; common wide glyphs as 2.
    s.chars()
        .map(|c| match c {
            '♪' | '⏸' | '★' | '☆' | '▶' | '♫' | '…' => 2,
            c if (c as u32) > 0x2E80 => 2,
            _ => 1,
        })
        .sum()
}

fn trim_to_cols(s: &str, max_cols: usize) -> String {
    if max_cols == 0 {
        return String::new();
    }
    let mut out = String::new();
    let mut cols = 0usize;
    for c in s.chars() {
        let w = match c {
            '♪' | '⏸' | '★' | '☆' | '▶' | '♫' | '…' => 2,
            c if (c as u32) > 0x2E80 => 2,
            _ => 1,
        };
        if cols + w > max_cols {
            break;
        }
        out.push(c);
        cols += w;
    }
    out
}

fn draw_now_playing(frame: &mut ratatui::Frame, area: Rect, app: &App) {
    let paused = app.player.as_ref().map(|p| p.is_paused()).unwrap_or(false);
    let (text, style) = if let Some(ref np) = app.now_playing {
        let prefix = if paused { " ⏸  " } else { " ♪  " };
        let suffix = if paused { "  [PAUSED]" } else { "" };
        (
            format!("{prefix}{np}{suffix}"),
            Style::default()
                .fg(if paused {
                    Color::LightBlue
                } else {
                    Color::Yellow
                })
                .add_modifier(Modifier::BOLD),
        )
    } else {
        (
            " ♪  Nothing playing".into(),
            Style::default().fg(Color::DarkGray),
        )
    };
    let title = if paused {
        " Now playing (paused) "
    } else {
        " Now playing "
    };
    let p = Paragraph::new(text).style(style).block(
        Block::default()
            .borders(Borders::ALL)
            .border_style(Style::default().fg(Color::Yellow))
            .title(title),
    );
    frame.render_widget(p, area);
}

fn draw_help(frame: &mut ratatui::Frame, area: Rect, app: &App) {
    let help = if app.searching {
        "Searching…".to_string()
    } else {
        app.status.clone()
    };
    let keys = "  Enter play/search  ·  Space/p pause·resume  ·  f favorite  ·  v favorites  ·  s stop  ·  q quit  ";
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
