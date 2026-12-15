//! `newspaper tui`: read, search and review the articles of newspaperd in
//! the terminal, through [`newspaper::client`].
//!
//! Articles are rows of a table that loads more as it is scrolled; Enter or a
//! click slides in a pane on the right to read the selected one, fetching
//! its text. Reviews go to the daemon, which stores them, applies them to the
//! article and learns from them, like `newspaper feedback`.

use std::collections::HashSet;
use std::io::stdout;
use std::time::{Duration, Instant};

use newspaper::client::{ArticleQuery, Client, pb};
use newspaper::db::status;
use newspaper::{Feedback, PageKind};
use ratatui::crossterm::event::{
    self, DisableMouseCapture, EnableMouseCapture, Event, KeyCode, KeyEvent, KeyEventKind,
    KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use ratatui::crossterm::execute;
use ratatui::layout::{Constraint, Layout, Position, Rect};
use ratatui::style::{Color, Modifier, Style, Stylize};
use ratatui::text::{Line, Span, Text};
use ratatui::widgets::{
    Block, Borders, Cell, Clear, Paragraph, Row, Table, TableState, Tabs, Wrap,
};
use ratatui::{DefaultTerminal, Frame};

type Res<T> = Result<T, Box<dyn std::error::Error>>;

/// Rows fetched from the database at a time.
const PAGE: u64 = 100;
/// More rows are fetched when the selection gets this close to the last one.
const PREFETCH: usize = 20;
/// How long the reading pane takes to slide in or out.
const SLIDE: Duration = Duration::from_millis(160);

#[derive(Debug, Clone, Copy, PartialEq)]
enum Tab {
    Articles,
    Review,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Focus {
    Table,
    Reader,
}

/// Fields that can be corrected in place: key, field name, label.
const FIELDS: &[(char, &str, &str)] = &[
    ('t', "title", "title"),
    ('d', "description", "description"),
    ('w', "authors", "authors (comma separated)"),
    ('p', "publish_date", "publish date"),
    ('i', "top_image", "top image"),
    ('l', "language", "language"),
];

#[derive(Debug, Clone, PartialEq)]
enum Mode {
    Normal,
    Help,
    Search(String),
    PickField,
    Edit {
        field: &'static str,
        label: &'static str,
        input: String,
    },
}

/// A stored article with what its row shows.
struct Item {
    m: pb::Article,
    date: String,
    authors: String,
    /// The text was fetched: lists leave it out.
    full: bool,
}

impl Item {
    fn new(m: pb::Article, full: bool) -> Self {
        let date = m.publish_date.chars().take(10).collect();
        let authors = m.authors.join(", ");
        Item {
            m,
            date,
            authors,
            full,
        }
    }
}

pub struct App {
    client: Client,
    source: String,
    page: u64,
    tab: Tab,
    focus: Focus,
    items: Vec<Item>,
    ids: HashSet<i64>,
    /// No more rows in the database.
    exhausted: bool,
    table: TableState,
    scroll: u16,
    mode: Mode,
    search: String,
    /// Review being prepared for the selected article.
    pending: Feedback,
    status: String,
    quit: bool,
    /// Set when the body text should be edited in `$EDITOR`.
    want_editor: bool,
    /// How far the reading pane is open, 0 to 1, and where it is going.
    pane: f32,
    pane_open: bool,
    last_tick: Instant,
    /// Where the table's rows and the pane were last drawn, for the mouse.
    rows_area: Rect,
    pane_area: Rect,
}

fn kind_key(c: char) -> Option<PageKind> {
    Some(match c {
        'a' => PageKind::Article,
        'x' => PageKind::Other,
        'L' => PageKind::Listing,
        'v' => PageKind::Video,
        'g' => PageKind::Gallery,
        'P' => PageKind::Paywall,
        'E' => PageKind::Error,
        'A' => PageKind::Advertisement,
        _ => return None,
    })
}

fn field_value(m: &pb::Article, field: &str) -> String {
    match field {
        "title" => m.title.clone(),
        "description" => m.description.clone(),
        "authors" => m.authors.join(", "),
        "publish_date" => m.publish_date.clone(),
        "top_image" => m.top_image.clone(),
        "language" => m.language.clone(),
        "text" => m.text.clone(),
        _ => String::new(),
    }
}

fn ease(t: f32) -> f32 {
    // Ease out: fast at first, slowing as it arrives.
    1.0 - (1.0 - t).powi(3)
}

impl App {
    pub fn new(client: Client, source: String) -> Res<Self> {
        Self::with_page(client, source, PAGE)
    }

    fn with_page(client: Client, source: String, page: u64) -> Res<Self> {
        let mut app = App {
            client,
            source,
            page,
            tab: Tab::Articles,
            focus: Focus::Table,
            items: Vec::new(),
            ids: HashSet::new(),
            exhausted: false,
            table: TableState::default(),
            scroll: 0,
            mode: Mode::Normal,
            search: String::new(),
            pending: Feedback::default(),
            status: "Enter read · / search · Tab review queue · ? help".into(),
            quit: false,
            want_editor: false,
            pane: 0.0,
            pane_open: false,
            last_tick: Instant::now(),
            rows_area: Rect::default(),
            pane_area: Rect::default(),
        };
        app.reload()?;
        Ok(app)
    }

    /// Starts the list again from the top.
    fn reload(&mut self) -> Res<()> {
        self.items.clear();
        self.ids.clear();
        self.exhausted = false;
        self.load_more()?;
        self.table.select(None);
        *self.table.offset_mut() = 0;
        self.select(0)?;
        self.reset_pending();
        Ok(())
    }

    /// Fetches the next page of rows, if there is one.
    fn load_more(&mut self) -> Res<()> {
        if self.exhausted {
            return Ok(());
        }
        let have = self.items.len() as u64;
        let rows = match self.tab {
            Tab::Articles => self.client.list_articles(&ArticleQuery {
                text: self.search.clone(),
                limit: self.page,
                offset: have,
                ..Default::default()
            })?,
            // Reviewed articles leave the queue, and the list, so the rows
            // not yet shown start after those loaded.
            Tab::Review => self.client.review_queue(have, self.page)?,
        };
        if (rows.len() as u64) < self.page {
            self.exhausted = true;
        }
        for m in rows {
            if self.ids.insert(m.id) {
                self.items.push(Item::new(m, false));
            }
        }
        Ok(())
    }

    /// Fetches the selected article's text, the first time it is read.
    fn fetch_selected(&mut self) -> Res<()> {
        let Some(i) = self.table.selected() else {
            return Ok(());
        };
        if self.items.get(i).is_none_or(|it| it.full) {
            return Ok(());
        }
        let id = self.items[i].m.id;
        match self.client.get_article(id)? {
            Some(m) => self.items[i] = Item::new(m, true),
            None => self.status = format!("#{id} is no longer stored"),
        }
        Ok(())
    }

    fn selected(&self) -> Option<&pb::Article> {
        self.table
            .selected()
            .and_then(|i| self.items.get(i))
            .map(|it| &it.m)
    }

    fn reset_pending(&mut self) {
        self.scroll = 0;
        self.pending = Feedback {
            url: self.selected().map(|m| m.url.clone()).unwrap_or_default(),
            source: self.source.clone(),
            ..Default::default()
        };
    }

    fn select(&mut self, i: usize) -> Res<()> {
        if i + PREFETCH >= self.items.len() {
            self.load_more()?;
        }
        if self.items.is_empty() {
            self.table.select(None);
            return Ok(());
        }
        let i = i.min(self.items.len() - 1);
        if self.table.selected() != Some(i) {
            self.table.select(Some(i));
            self.reset_pending();
        }
        if self.pane_open {
            self.fetch_selected()?;
        }
        Ok(())
    }

    fn move_by(&mut self, d: isize) -> Res<()> {
        let i = self.table.selected().unwrap_or(0) as isize + d;
        self.select(i.max(0) as usize)
    }

    fn open_pane(&mut self) -> Res<()> {
        if self.selected().is_some() {
            self.pane_open = true;
            self.focus = Focus::Reader;
            self.fetch_selected()?;
        }
        Ok(())
    }

    fn close_pane(&mut self) {
        self.pane_open = false;
        self.focus = Focus::Table;
    }

    /// Moves the pane's slide on; true while it is moving.
    pub fn tick(&mut self) -> bool {
        let now = Instant::now();
        let step = now.duration_since(self.last_tick).as_secs_f32() / SLIDE.as_secs_f32();
        self.last_tick = now;
        let target = if self.pane_open { 1.0 } else { 0.0 };
        if self.pane < target {
            self.pane = (self.pane + step).min(1.0);
        } else if self.pane > target {
            self.pane = (self.pane - step).max(0.0);
        }
        self.pane != target
    }

    /// Sends the pending review with `kind` and moves on.
    fn submit(&mut self, kind: Option<PageKind>) -> Res<()> {
        let Some(cur) = self.selected().cloned() else {
            return Ok(());
        };
        let mut fb = self.pending.clone();
        fb.url = cur.url.clone();
        if let Some(k) = kind {
            fb.kind = Some(k);
            fb.is_article = Some(k == PageKind::Article);
        }
        if fb.is_article.is_none() && fb.corrections.is_empty() && fb.rating.is_none() {
            self.status = "nothing to send: mark a kind (a, x...) or correct a field first".into();
            return Ok(());
        }
        let r = self.client.submit_review(&fb)?;
        let mut msg = format!(
            "#{} {}: {}",
            cur.id,
            fb.kind.map(|k| k.as_str()).unwrap_or("reviewed"),
            if r.revisions.is_empty() {
                "no changes".to_string()
            } else {
                r.revisions.join(", ")
            },
        );
        if r.trained_classifier {
            msg.push_str("; classifier trained");
        }
        if !r.wrong_fields.is_empty() {
            msg.push_str(&format!("; wrong: {}", r.wrong_fields.join(", ")));
        }
        if !r.learned_selectors.is_empty() {
            let mut s: Vec<&str> = r.learned_selectors.keys().map(String::as_str).collect();
            s.sort_unstable();
            msg.push_str(&format!("; selectors learned: {}", s.join(", ")));
        }
        self.status = msg;
        let i = self.table.selected().unwrap_or(0);
        match self.tab {
            // Reviewed articles leave the queue; the next one takes the place.
            Tab::Review => {
                let gone = self.items.remove(i);
                self.ids.remove(&gone.m.id);
                self.table.select(None);
                self.select(i)?;
                self.reset_pending();
                if self.items.is_empty() {
                    self.close_pane();
                }
            }
            Tab::Articles => {
                if let Some(m) = r.article {
                    self.items[i] = Item::new(m, true);
                }
                self.reset_pending();
            }
        }
        Ok(())
    }

    pub fn key(&mut self, k: KeyEvent) -> Res<()> {
        if k.kind != KeyEventKind::Press {
            return Ok(());
        }
        if k.modifiers.contains(KeyModifiers::CONTROL) && k.code == KeyCode::Char('c') {
            self.quit = true;
            return Ok(());
        }
        match std::mem::replace(&mut self.mode, Mode::Normal) {
            Mode::Help => {}
            Mode::Search(mut s) => match k.code {
                KeyCode::Enter => {
                    self.search = s;
                    self.tab = Tab::Articles;
                    self.reload()?;
                    self.status = if self.search.is_empty() {
                        "all articles".into()
                    } else {
                        format!("search: {}", self.search)
                    };
                }
                KeyCode::Esc => {}
                KeyCode::Backspace => {
                    s.pop();
                    self.mode = Mode::Search(s);
                }
                KeyCode::Char(c) => {
                    s.push(c);
                    self.mode = Mode::Search(s);
                }
                _ => self.mode = Mode::Search(s),
            },
            Mode::PickField => {
                if let KeyCode::Char(c) = k.code {
                    if c == 'T' {
                        self.want_editor = true;
                    } else if let Some((_, field, label)) = FIELDS.iter().find(|f| f.0 == c)
                        && let Some(m) = self.selected()
                    {
                        let input = self
                            .pending
                            .corrections
                            .get(*field)
                            .cloned()
                            .unwrap_or_else(|| field_value(m, field));
                        self.mode = Mode::Edit {
                            field,
                            label,
                            input,
                        };
                    }
                }
            }
            Mode::Edit {
                field,
                label,
                mut input,
            } => match k.code {
                KeyCode::Enter => {
                    if self
                        .selected()
                        .is_some_and(|m| field_value(m, field) == input)
                    {
                        self.pending.corrections.remove(field);
                    } else {
                        self.pending.corrections.insert(field.to_string(), input);
                    }
                    self.status = "correction kept; send it with a kind (a, x...) or s".into();
                }
                KeyCode::Esc => {}
                KeyCode::Backspace => {
                    input.pop();
                    self.mode = Mode::Edit {
                        field,
                        label,
                        input,
                    };
                }
                KeyCode::Char('u') if k.modifiers.contains(KeyModifiers::CONTROL) => {
                    self.mode = Mode::Edit {
                        field,
                        label,
                        input: String::new(),
                    };
                }
                KeyCode::Char(c) => {
                    input.push(c);
                    self.mode = Mode::Edit {
                        field,
                        label,
                        input,
                    };
                }
                _ => {
                    self.mode = Mode::Edit {
                        field,
                        label,
                        input,
                    }
                }
            },
            Mode::Normal => match self.focus {
                Focus::Table => self.table_key(k)?,
                Focus::Reader => self.reader_key(k)?,
            },
        }
        Ok(())
    }

    fn table_key(&mut self, k: KeyEvent) -> Res<()> {
        let page = self.rows_area.height.max(1) as isize;
        match k.code {
            KeyCode::Char('q') => self.quit = true,
            KeyCode::Esc if self.pane_open => self.close_pane(),
            KeyCode::Esc => self.quit = true,
            KeyCode::Enter | KeyCode::Right | KeyCode::Char('l') => self.open_pane()?,
            KeyCode::Down | KeyCode::Char('j') => self.move_by(1)?,
            KeyCode::Up | KeyCode::Char('k') => self.move_by(-1)?,
            KeyCode::PageDown | KeyCode::Char(' ') => self.move_by(page)?,
            KeyCode::PageUp => self.move_by(-page)?,
            KeyCode::Home => self.select(0)?,
            KeyCode::End => {
                while !self.exhausted {
                    self.load_more()?;
                }
                self.select(usize::MAX)?;
            }
            KeyCode::Tab | KeyCode::BackTab => {
                self.tab = if self.tab == Tab::Articles {
                    Tab::Review
                } else {
                    Tab::Articles
                };
                self.reload()?;
            }
            _ => self.common_key(k)?,
        }
        Ok(())
    }

    fn reader_key(&mut self, k: KeyEvent) -> Res<()> {
        let page = self.pane_area.height.saturating_sub(4).max(1);
        match k.code {
            KeyCode::Char('q') | KeyCode::Esc | KeyCode::Left | KeyCode::Char('h') => {
                self.close_pane()
            }
            KeyCode::Tab | KeyCode::BackTab => self.focus = Focus::Table,
            KeyCode::Down | KeyCode::Char('j') => self.scroll = self.scroll.saturating_add(1),
            KeyCode::Up | KeyCode::Char('k') => self.scroll = self.scroll.saturating_sub(1),
            KeyCode::PageDown | KeyCode::Char(' ') => {
                self.scroll = self.scroll.saturating_add(page)
            }
            KeyCode::PageUp => self.scroll = self.scroll.saturating_sub(page),
            KeyCode::Home => self.scroll = 0,
            KeyCode::Char('n') | KeyCode::Char(']') => self.move_by(1)?,
            KeyCode::Char('p') | KeyCode::Char('[') => self.move_by(-1)?,
            _ => self.common_key(k)?,
        }
        Ok(())
    }

    /// Keys that work in the table and in the reader.
    fn common_key(&mut self, k: KeyEvent) -> Res<()> {
        match k.code {
            KeyCode::Char('?') | KeyCode::F(1) => self.mode = Mode::Help,
            KeyCode::Char('/') => self.mode = Mode::Search(self.search.clone()),
            KeyCode::Char('r') => {
                self.reload()?;
                self.status = "reloaded".into();
            }
            KeyCode::Char('e') if self.selected().is_some() => self.mode = Mode::PickField,
            KeyCode::Char('T') if self.selected().is_some() => self.want_editor = true,
            KeyCode::Char('u') => {
                self.reset_pending();
                self.status = "pending review cleared".into();
            }
            KeyCode::Char('s') => self.submit(None)?,
            KeyCode::Char(c @ '1'..='5') => {
                self.pending.rating = c.to_digit(10).map(|d| d as u8);
                self.status = format!("rating {c}; send it with a kind (a, x...) or s");
            }
            KeyCode::Char(c) => {
                if let Some(kind) = kind_key(c) {
                    self.submit(Some(kind))?;
                }
            }
            _ => {}
        }
        Ok(())
    }

    pub fn mouse(&mut self, m: MouseEvent) -> Res<()> {
        if self.mode != Mode::Normal {
            return Ok(());
        }
        let at = Position::new(m.column, m.row);
        let in_pane = self.pane > 0.0 && self.pane_area.contains(at);
        match m.kind {
            MouseEventKind::ScrollDown if in_pane => self.scroll = self.scroll.saturating_add(3),
            MouseEventKind::ScrollUp if in_pane => self.scroll = self.scroll.saturating_sub(3),
            MouseEventKind::ScrollDown => self.move_by(3)?,
            MouseEventKind::ScrollUp => self.move_by(-3)?,
            MouseEventKind::Down(MouseButton::Left) if self.rows_area.contains(at) => {
                let i = self.table.offset() + (m.row - self.rows_area.y) as usize;
                if i < self.items.len() {
                    self.select(i)?;
                    self.open_pane()?;
                }
            }
            MouseEventKind::Down(MouseButton::Left) if in_pane => self.focus = Focus::Reader,
            _ => {}
        }
        Ok(())
    }

    /// Edits the body text in `$VISUAL` or `$EDITOR` (vi without either).
    fn edit_text(&mut self) -> Res<()> {
        self.fetch_selected()?;
        let Some(m) = self.selected() else {
            return Ok(());
        };
        let current = self
            .pending
            .corrections
            .get("text")
            .cloned()
            .unwrap_or_else(|| m.text.clone());
        let dir = newspaper::paths::cache_dir();
        std::fs::create_dir_all(&dir)?;
        let path = dir.join(format!("review-{}-{}.txt", m.id, std::process::id()));
        std::fs::write(&path, &current)?;
        let editor = std::env::var("VISUAL")
            .or_else(|_| std::env::var("EDITOR"))
            .unwrap_or_else(|_| "vi".into());
        let mut parts = editor.split_whitespace();
        let prog = parts.next().unwrap_or("vi");
        let ok = std::process::Command::new(prog)
            .args(parts)
            .arg(&path)
            .status()?
            .success();
        let edited = std::fs::read_to_string(&path)?;
        let _ = std::fs::remove_file(&path);
        if !ok {
            self.status = format!("{prog} failed; text unchanged");
        } else if edited.trim() == m.text.trim() {
            self.pending.corrections.remove("text");
            self.status = "text unchanged".into();
        } else {
            self.pending
                .corrections
                .insert("text".into(), edited.trim().to_string());
            self.status = "text correction kept; send it with a kind (a, x...) or s".into();
        }
        Ok(())
    }

    fn draw(&mut self, f: &mut Frame) {
        let [top, main, bottom] = Layout::vertical([
            Constraint::Length(1),
            Constraint::Min(0),
            Constraint::Length(1),
        ])
        .areas(f.area());
        self.draw_top(f, top);

        // The pane slides in from the right, up to 60% of the width.
        let full = (main.width as f32 * 0.6).round() as u16;
        let w = (full as f32 * ease(self.pane)).round() as u16;
        let [left, right] =
            Layout::horizontal([Constraint::Min(0), Constraint::Length(w)]).areas(main);
        self.draw_table(f, left);
        self.pane_area = right;
        if w > 2 {
            self.draw_reader(f, right);
        }
        self.draw_footer(f, bottom);
        if self.mode == Mode::Help {
            draw_help(f);
        }
    }

    fn draw_top(&self, f: &mut Frame, area: Rect) {
        let tabs = Tabs::new(vec![" Articles ", " Review queue "])
            .select(if self.tab == Tab::Articles { 0 } else { 1 })
            .highlight_style(Style::new().reversed())
            .divider("");
        let [tabs_area, info_area] =
            Layout::horizontal([Constraint::Length(30), Constraint::Min(0)]).areas(area);
        f.render_widget(tabs, tabs_area);
        let more = if self.exhausted { "" } else { "+" };
        let mut info = format!("{}{more} ", self.items.len());
        info.push_str(match self.tab {
            Tab::Articles => "articles",
            Tab::Review => "to review, least certain first",
        });
        if !self.search.is_empty() && self.tab == Tab::Articles {
            info.push_str(&format!(" matching \"{}\"", self.search));
        }
        f.render_widget(Paragraph::new(info).dark_gray().right_aligned(), info_area);
    }

    fn draw_table(&mut self, f: &mut Frame, area: Rect) {
        let wide = area.width >= 100;
        let medium = area.width >= 70;
        let mut header = vec!["", "Date"];
        let mut widths = vec![Constraint::Length(1), Constraint::Length(10)];
        if medium {
            header.push("Site");
            widths.push(Constraint::Length(16));
        }
        header.push("Title");
        widths.push(Constraint::Fill(1));
        if wide {
            header.extend(["Authors", "Words", "Score"]);
            widths.extend([
                Constraint::Length(22),
                Constraint::Length(6),
                Constraint::Length(5),
            ]);
        }
        let rows: Vec<Row> = self
            .items
            .iter()
            .map(|it| {
                let m = &it.m;
                let (mark, color) = match m.review_status.as_str() {
                    status::REVIEWED => ("✓", Color::Green),
                    status::REJECTED => ("✗", Color::Red),
                    _ => ("·", Color::Yellow),
                };
                let title = if m.title.is_empty() {
                    m.url.clone()
                } else {
                    m.title.clone()
                };
                let mut cells = vec![
                    Cell::from(mark).style(Style::new().fg(color)),
                    Cell::from(it.date.clone()).style(Style::new().dark_gray()),
                ];
                if medium {
                    cells.push(Cell::from(m.site.clone()).style(Style::new().fg(Color::Cyan)));
                }
                let title_style = if m.review_status == status::REJECTED {
                    Style::new().dark_gray()
                } else {
                    Style::new()
                };
                cells.push(Cell::from(title).style(title_style));
                if wide {
                    cells.push(Cell::from(it.authors.clone()).style(Style::new().dark_gray()));
                    cells.push(Cell::from(format!("{:>5}", it.m.words)));
                    cells.push(Cell::from(
                        m.article_score
                            .map(|s| format!("{s:.2}"))
                            .unwrap_or_default(),
                    ));
                }
                Row::new(cells)
            })
            .collect();
        let focused = self.focus == Focus::Table;
        let highlight = if focused {
            Style::new()
                .bg(Color::Blue)
                .fg(Color::White)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::new().bg(Color::DarkGray)
        };
        let table = Table::new(rows, widths)
            .header(Row::new(header).style(Style::new().bold().underlined()))
            .row_highlight_style(highlight)
            .column_spacing(1);
        // Below the header row.
        self.rows_area = Rect {
            y: area.y + 1,
            height: area.height.saturating_sub(1),
            ..area
        };
        f.render_stateful_widget(table, area, &mut self.table);
        if self.items.is_empty() {
            let empty = match self.tab {
                Tab::Review => "Nothing to review.",
                Tab::Articles if !self.search.is_empty() => "No articles match. / to search again.",
                Tab::Articles => {
                    "No articles yet. Store some with `newspaper -u URL --save` or `newspaper source URL --save`."
                }
            };
            f.render_widget(
                Paragraph::new(empty).dark_gray().wrap(Wrap { trim: true }),
                self.rows_area,
            );
        }
    }

    fn draw_reader(&self, f: &mut Frame, area: Rect) {
        f.render_widget(Clear, area);
        let border = if self.focus == Focus::Reader {
            Color::Blue
        } else {
            Color::DarkGray
        };
        let block = Block::new()
            .borders(Borders::LEFT)
            .border_style(Style::new().fg(border));
        let Some(m) = self.selected() else {
            f.render_widget(block, area);
            return;
        };
        let inner = block.inner(area);
        f.render_widget(block, area);
        let inner = Rect {
            x: inner.x + 1,
            width: inner.width.saturating_sub(2),
            ..inner
        };

        let pending = &self.pending.corrections;
        let value = |name: &str, current: String| -> Span<'static> {
            match pending.get(name) {
                Some(new) => Span::styled(new.clone(), Style::new().fg(Color::Yellow)),
                None => Span::raw(current),
            }
        };
        let item = self.table.selected().and_then(|i| self.items.get(i));
        let mut lines: Vec<Line> = vec![
            Line::from(value("title", m.title.clone()).bold()),
            Line::default(),
            Line::from(vec![
                Span::styled(m.site.clone(), Style::new().fg(Color::Cyan)),
                "  ".into(),
                value("publish_date", m.publish_date.clone()),
            ]),
            Line::from(vec![
                "by ".dark_gray(),
                value("authors", m.authors.join(", ")),
            ]),
            Line::from(m.url.clone().blue().underlined()),
            Line::from(
                format!(
                    "{} words · {} · {} · score {} · #{}",
                    m.words,
                    m.kind,
                    m.review_status,
                    m.article_score
                        .map(|s| format!("{s:.2}"))
                        .unwrap_or_else(|| "-".into()),
                    m.id
                )
                .dark_gray(),
            ),
        ];
        if let Some(r) = self.pending.rating {
            lines.push(Line::from(format!("rating {r}/5, not sent yet").yellow()));
        }
        if !pending.is_empty() {
            let fields: Vec<&str> = pending.keys().map(String::as_str).collect();
            lines.push(Line::from(
                format!("corrected, not sent yet: {}", fields.join(", ")).yellow(),
            ));
        }
        lines.push(Line::default());
        let description = pending.get("description").unwrap_or(&m.description);
        if !description.is_empty() {
            lines.push(Line::from(
                value("description", m.description.clone()).italic(),
            ));
            lines.push(Line::default());
        }
        let text = pending.get("text").unwrap_or(&m.text);
        let style = if pending.contains_key("text") {
            Style::new().fg(Color::Yellow)
        } else {
            Style::new()
        };
        if item.is_some_and(|i| !i.full) && !pending.contains_key("text") {
            lines.push(Line::from("loading the text…".dark_gray()));
        }
        for p in text.split("\n\n").filter(|p| !p.trim().is_empty()) {
            lines.push(Line::styled(p.trim().to_string(), style));
            lines.push(Line::default());
        }
        let para = Paragraph::new(Text::from(lines))
            .wrap(Wrap { trim: false })
            .scroll((self.scroll, 0));
        f.render_widget(para, inner);
    }

    fn draw_footer(&self, f: &mut Frame, area: Rect) {
        let line = match &self.mode {
            Mode::Search(s) => {
                Line::from(vec!["search: ".bold(), Span::raw(s.clone()), "█".into()])
            }
            Mode::PickField => Line::from(
                "edit: t title  d description  w authors  p date  i image  l language  T text in $EDITOR  Esc cancel",
            ),
            Mode::Edit { label, input, .. } => Line::from(vec![
                format!("{label}: ").bold(),
                Span::raw(input.clone()),
                "█".into(),
            ]),
            _ => Line::from(self.status.clone()),
        };
        f.render_widget(Paragraph::new(line), area);
    }
}

fn draw_help(f: &mut Frame) {
    let help = "\
Read
  j/k ↑/↓  move           Enter/click  open the article
  Space PgDn/PgUp  page   Home/End  first / last
  in the article: j/k scroll, n/p next/previous,
  Esc close, Tab back to the table
  Tab  articles / review queue    /  search    r  reload

Review the selected article (saves, trains, moves on)
  a  article          x  not an article
  L  listing          v  video        g  gallery
  P  paywall          E  error page   A  advertisement
  s  send corrections and rating only

Correct before sending
  e  edit a field (t title, d description, w authors,
     p date, i image, l language)
  T  edit the text in $EDITOR
  1-5  rating         u  clear what is pending

  q  quit             ?  this help";
    let area = f.area();
    let w = 60.min(area.width);
    let h = 26.min(area.height);
    let rect = Rect::new(
        area.x + (area.width - w) / 2,
        area.y + (area.height - h) / 2,
        w,
        h,
    );
    f.render_widget(Clear, rect);
    f.render_widget(
        Paragraph::new(help).block(Block::bordered().title(" keys ")),
        rect,
    );
}

fn enter(terminal: &mut DefaultTerminal) -> Res<()> {
    *terminal = ratatui::init();
    execute!(stdout(), EnableMouseCapture)?;
    Ok(())
}

fn leave() {
    let _ = execute!(stdout(), DisableMouseCapture);
    ratatui::restore();
}

/// Runs the interface until the user quits.
pub fn run(client: Client, source: String) -> Res<()> {
    let mut app = App::new(client, source)?;
    let mut terminal = ratatui::init();
    execute!(stdout(), EnableMouseCapture)?;
    let res = event_loop(&mut app, &mut terminal);
    leave();
    res
}

fn event_loop(app: &mut App, terminal: &mut DefaultTerminal) -> Res<()> {
    let mut moving = false;
    while !app.quit {
        terminal.draw(|f| app.draw(f))?;
        if app.want_editor {
            app.want_editor = false;
            leave();
            let r = app.edit_text();
            enter(terminal)?;
            if let Err(e) = r {
                app.status = format!("editor: {e}");
            }
            continue;
        }
        let wait = if moving {
            Duration::from_millis(16)
        } else {
            Duration::from_millis(250)
        };
        if event::poll(wait)? {
            let r = match event::read()? {
                Event::Key(k) => app.key(k),
                Event::Mouse(m) => app.mouse(m),
                _ => Ok(()),
            };
            if let Err(e) = r {
                app.status = format!("error: {e}");
            }
        }
        moving = app.tick();
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use newspaper::db::Store;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    fn press(app: &mut App, s: &str) {
        for c in s.chars() {
            app.key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE))
                .unwrap();
        }
    }

    fn code(app: &mut App, c: KeyCode) {
        app.key(KeyEvent::new(c, KeyModifiers::NONE)).unwrap();
    }

    /// A daemon with two stored articles, served on a free loopback port
    /// for the rest of the test run, and the app connected to it.
    fn served(page: u64) -> (App, std::sync::Arc<newspaper::daemon::Daemon>) {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static N: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "np-tui-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let settings = newspaper::daemon::Settings {
            db: dir.join("a.db"),
            state: dir.join("sources.json"),
            ..Default::default()
        };
        let mut c = newspaper::Config::default();
        c.profiles = newspaper::Profiles::new();
        c.fetch_images = false;
        let d = newspaper::daemon::Daemon::new(settings, c.clone()).unwrap();
        for (url, file) in [
            (
                "https://edition.cnn.com/2013/11/27/travel/weather-thanksgiving/index.html",
                "cnn_article.html",
            ),
            (
                "https://www.wired.com/2016/01/the-best-tech-of-the-year/",
                "wired_001.html",
            ),
        ] {
            let html = std::fs::read_to_string(format!(
                "{}/tests/data/html/{file}",
                env!("CARGO_MANIFEST_DIR")
            ))
            .unwrap();
            let mut a = newspaper::Article::with_config(url, c.clone()).unwrap();
            a.download_html(&html);
            a.parse().unwrap();
            newspaper::db::Store::save(d.store.as_ref(), &a).unwrap();
        }
        let server = newspaper::daemon::serve_background(
            std::sync::Arc::clone(&d),
            "127.0.0.1:0".parse().unwrap(),
        )
        .unwrap();
        let client = Client::connect(&server.addr.to_string()).unwrap();
        // Served until the tests end.
        std::mem::forget(server);
        (
            App::with_page(client, "human:test".into(), page).unwrap(),
            d,
        )
    }

    fn app(page: u64) -> App {
        served(page).0
    }

    fn screen(app: &mut App) -> String {
        // Finish any slide, as if time had passed.
        app.pane = if app.pane_open { 1.0 } else { 0.0 };
        let mut t = Terminal::new(TestBackend::new(140, 30)).unwrap();
        t.draw(|f| app.draw(f)).unwrap();
        let buf = t.backend().buffer().clone();
        (0..buf.area.height)
            .map(|y| {
                (0..buf.area.width)
                    .map(|x| buf[(x, y)].symbol().to_string())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn table_loads_more_as_it_scrolls() {
        // One row a page: the second comes when the selection gets near the end.
        let mut a = app(1);
        assert_eq!(a.items.len(), 2, "the first selection already prefetches");
        let mut b = app(1);
        b.items.truncate(1);
        b.ids = b.items.iter().map(|i| i.m.id).collect();
        b.exhausted = false;
        code(&mut b, KeyCode::Down);
        assert_eq!(b.items.len(), 2);
        code(&mut b, KeyCode::Down);
        code(&mut b, KeyCode::Down);
        assert!(b.exhausted);
        assert_eq!(b.table.selected(), Some(1));
        let s = screen(&mut a);
        assert!(
            s.contains("Date") && s.contains("Title") && s.contains("Authors"),
            "{s}"
        );
        assert!(s.contains("cnn.com") && s.contains("wired.com"), "{s}");
    }

    #[test]
    fn enter_slides_the_reader_in_and_esc_out() {
        let mut a = app(PAGE);
        let title = a.selected().unwrap().title.clone();
        assert!(
            a.selected().unwrap().text.is_empty(),
            "lists come without the text"
        );
        code(&mut a, KeyCode::Enter);
        assert!(a.pane_open && a.focus == Focus::Reader);
        // Opening fetched the text.
        let first_words: String = a
            .selected()
            .unwrap()
            .text
            .split_whitespace()
            .take(3)
            .collect::<Vec<_>>()
            .join(" ");
        assert!(!first_words.is_empty());
        // The slide moves with time.
        a.last_tick = Instant::now() - SLIDE / 2;
        assert!(a.tick());
        assert!(a.pane > 0.0 && a.pane < 1.0);
        let s = screen(&mut a);
        assert!(s.contains(&title[..20.min(title.len())]), "{s}");
        assert!(s.contains(&first_words), "{first_words} not in\n{s}");
        // n: the next article in the same pane.
        press(&mut a, "n");
        assert_eq!(a.table.selected(), Some(1));
        code(&mut a, KeyCode::Esc);
        assert!(!a.pane_open && a.focus == Focus::Table);
        a.last_tick = Instant::now() - SLIDE * 2;
        assert!(!a.tick());
        assert_eq!(a.pane, 0.0);
    }

    #[test]
    fn click_opens_and_wheel_scrolls() {
        let mut a = app(PAGE);
        screen(&mut a);
        let row = a.rows_area.y + 1;
        a.mouse(MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: 5,
            row,
            modifiers: KeyModifiers::NONE,
        })
        .unwrap();
        assert_eq!(a.table.selected(), Some(1));
        assert!(a.pane_open);
        screen(&mut a);
        let (x, y) = (a.pane_area.x + 5, a.pane_area.y + 5);
        a.mouse(MouseEvent {
            kind: MouseEventKind::ScrollDown,
            column: x,
            row: y,
            modifiers: KeyModifiers::NONE,
        })
        .unwrap();
        assert_eq!(a.scroll, 3);
        assert_eq!(
            a.table.selected(),
            Some(1),
            "the wheel over the pane scrolls the text"
        );
    }

    #[test]
    fn review_with_a_correction() {
        let (mut a, d) = served(PAGE);
        code(&mut a, KeyCode::Tab);
        assert_eq!(a.tab, Tab::Review);
        assert_eq!(a.items.len(), 2);
        let first = a.selected().unwrap().clone();
        code(&mut a, KeyCode::Enter);

        // e t: edit the title; clear it, type a new one, keep it.
        press(&mut a, "et");
        a.key(KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL))
            .unwrap();
        press(&mut a, "A better title");
        code(&mut a, KeyCode::Enter);
        press(&mut a, "4");
        assert!(screen(&mut a).contains("A better title"));
        // a: it is an article; sent, and the queue moves on.
        press(&mut a, "a");
        assert!(a.status.contains("title"), "{}", a.status);
        assert_eq!(a.items.len(), 1);
        assert!(a.pane_open, "the reader stays open on the next one");
        let stored = d.store.get(first.id).unwrap().unwrap();
        assert_eq!(stored.title, "A better title");
        assert_eq!(stored.review_status, status::REVIEWED);
        assert!(
            d.store
                .revisions(first.id)
                .unwrap()
                .iter()
                .any(|r| r.source == "human:test")
        );

        // x: the other one is not an article; the queue is empty.
        let second = a.selected().unwrap().id;
        press(&mut a, "x");
        assert!(a.items.is_empty() && !a.pane_open);
        assert_eq!(
            d.store.get(second).unwrap().unwrap().review_status,
            status::REJECTED
        );
        assert!(screen(&mut a).contains("Nothing to review"));
    }

    #[test]
    fn every_kind_key_reviews_from_both_views() {
        // No navigation key may hide a review key, in the table or the reader.
        for open in [false, true] {
            let mut a = app(PAGE);
            if open {
                code(&mut a, KeyCode::Enter);
            }
            for c in ['a', 'x', 'L', 'v', 'g', 'P', 'E', 'A'] {
                let kind = kind_key(c).unwrap();
                a.status.clear();
                press(&mut a, &c.to_string());
                assert!(
                    a.status.contains(kind.as_str()),
                    "{c} with the reader open: {open}: {}",
                    a.status
                );
                assert_eq!(a.pane_open, open);
            }
        }
    }

    #[test]
    fn search_and_help() {
        let mut a = app(PAGE);
        press(&mut a, "/Thanksgiving");
        code(&mut a, KeyCode::Enter);
        assert_eq!(a.items.len(), 1);
        assert!(screen(&mut a).contains("matching \"Thanksgiving\""));
        press(&mut a, "s");
        assert!(a.status.contains("nothing to send"));
        press(&mut a, "?");
        assert!(screen(&mut a).contains("not an article"));
        press(&mut a, "q");
        assert!(!a.quit, "the first key closes the help");
        press(&mut a, "q");
        assert!(a.quit);
    }
}
