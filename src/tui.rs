//! `rnews tui`: read, search and review the articles of newspaperd in
//! the terminal, through [`newspaper::client`].
//!
//! Articles are rows of a table that loads more as it is scrolled; Enter or a
//! click slides in a pane on the right to read the selected one, fetching
//! its text. Reviews go to the daemon, which stores them, applies them to the
//! article and learns from them, like `rnews feedback`.

use std::collections::HashSet;
use std::io::stdout;
use std::time::{Duration, Instant};

use newspaper::client::{ArticleQuery, Client, Merged, Pool, pb};
use newspaper::config_file::ServerEntry;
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
/// Review states of an article, as the API sends them.
mod status {
    pub const REVIEWED: &str = "reviewed";
    pub const REJECTED: &str = "rejected";
}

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
    /// A `:` command being typed.
    Command(String),
    Edit {
        field: &'static str,
        label: &'static str,
        input: String,
    },
}

/// A stored article with what its row shows.
struct Item {
    m: pb::Article,
    /// The server it was read from, and others that store it.
    server: usize,
    also_on: Vec<usize>,
    date: String,
    authors: String,
    /// The text was fetched: lists leave it out.
    full: bool,
}

impl Item {
    fn new(m: pb::Article, server: usize, full: bool) -> Self {
        let date = m.publish_date.chars().take(10).collect();
        let authors = m.authors.join(", ");
        Item {
            m,
            server,
            also_on: Vec::new(),
            date,
            authors,
            full,
        }
    }
}

pub struct App {
    /// A client of each server of the configuration.
    pool: Pool,
    servers: Vec<ServerEntry>,
    /// The server listed, or `None` for all of them as one list.
    view: Option<usize>,
    /// The list of all servers, while `view` is `None`.
    merged: Option<Merged>,
    source: String,
    page: u64,
    tab: Tab,
    focus: Focus,
    items: Vec<Item>,
    /// (server, id) of the rows listed.
    ids: HashSet<(usize, i64)>,
    /// No more rows in the database.
    exhausted: bool,
    /// Rows the server of the view sent so far: where its next page starts
    /// (rows listed already are skipped, so not `items.len()`).
    fetched: u64,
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
    /// Lines of the article in the pane at its last width, for `G`.
    reader_lines: u16,
    /// A count typed before a motion (`5j`), 0 for none.
    count: usize,
    /// A key waiting for the next one (`g` of `gg`).
    prefix: Option<char>,
}

/// Keys that review the selected article as a kind of page: `a` and `x`,
/// and the rest after `m` ("mark").
const KIND_KEYS: &[(&str, PageKind)] = &[
    ("a", PageKind::Article),
    ("x", PageKind::Other),
    ("ml", PageKind::Listing),
    ("mv", PageKind::Video),
    ("mg", PageKind::Gallery),
    ("mp", PageKind::Paywall),
    ("me", PageKind::Error),
    ("ma", PageKind::Advertisement),
    ("mo", PageKind::Other),
];

fn kind_of(keys: &str) -> Option<PageKind> {
    KIND_KEYS
        .iter()
        .find(|(k, _)| *k == keys)
        .map(|(_, kind)| *kind)
}

/// Keys that wait for another: `gg`, `gt`, `ma`, `ct`, `r4`, `]s`, `ZZ`,
/// and Ctrl-w (stored as `W`).
const PREFIXES: &[char] = &['g', 'm', 'c', 'r', '[', ']', 'Z'];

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
    /// The interface on `servers`: one of them, or all as one list with
    /// `start` `None`.
    pub fn new(servers: Vec<ServerEntry>, start: Option<usize>, source: String) -> Res<Self> {
        Self::with_page(servers, start, source, PAGE)
    }

    fn with_page(
        servers: Vec<ServerEntry>,
        start: Option<usize>,
        source: String,
        page: u64,
    ) -> Res<Self> {
        let pool = Pool::new(&servers)?;
        let view = match start {
            Some(i) => Some(i.min(servers.len() - 1)),
            None if servers.len() > 1 => None,
            None => Some(0),
        };
        let mut app = App {
            pool,
            servers,
            view,
            merged: None,
            source,
            page,
            tab: Tab::Articles,
            focus: Focus::Table,
            items: Vec::new(),
            ids: HashSet::new(),
            exhausted: false,
            fetched: 0,
            table: TableState::default(),
            scroll: 0,
            mode: Mode::Normal,
            search: String::new(),
            pending: Feedback::default(),
            status: "l read · / search · gt review queue · ? help".into(),
            quit: false,
            want_editor: false,
            pane: 0.0,
            pane_open: false,
            last_tick: Instant::now(),
            rows_area: Rect::default(),
            pane_area: Rect::default(),
            reader_lines: 0,
            count: 0,
            prefix: None,
        };
        app.connect();
        Ok(app)
    }

    /// Name of what is listed: a server, or all of them.
    fn view_name(&self) -> String {
        match self.view {
            Some(i) => self.pool.client(i).name().to_string(),
            None => "all servers".into(),
        }
    }

    /// The client of server `i`.
    fn client(&self, i: usize) -> &Client {
        self.pool.client(i)
    }

    /// Loads the list of the view; a server that does not answer leaves
    /// the list empty and says why.
    fn connect(&mut self) {
        if let Err(e) = self.reload() {
            self.items.clear();
            self.ids.clear();
            self.table.select(None);
            self.exhausted = true;
            self.status = format!("{e}");
        } else if self.servers.len() > 1 && !self.merge_errors() {
            self.status = format!("{} · ]s next server · ? help", self.view_name());
        }
    }

    /// Says which servers of the merged list did not answer; true if any.
    fn merge_errors(&mut self) -> bool {
        let Some(m) = &self.merged else { return false };
        if m.errors.is_empty() {
            return false;
        }
        let names: Vec<String> = m
            .errors
            .iter()
            .map(|(s, _)| self.pool.client(*s).name().to_string())
            .collect();
        self.status = format!("not answering, left out: {}", names.join(", "));
        true
    }

    /// The views in order: all servers (when there are several), then each.
    fn views(&self) -> Vec<Option<usize>> {
        let each = (0..self.servers.len()).map(Some);
        if self.servers.len() > 1 {
            std::iter::once(None).chain(each).collect()
        } else {
            each.collect()
        }
    }

    /// Moves `by` views on (back when negative): all servers, then each.
    fn next_server(&mut self, by: isize) -> Res<()> {
        let views = self.views();
        if views.len() < 2 {
            self.status = "one server in the configuration; add [[servers]] to config.toml".into();
            return Ok(());
        }
        let at = views.iter().position(|v| *v == self.view).unwrap_or(0) as isize;
        self.view = views[(at + by).rem_euclid(views.len() as isize) as usize];
        self.close_pane();
        self.connect();
        Ok(())
    }

    /// Lists the server of the configuration with this name, or `all`.
    fn use_server(&mut self, name: &str) -> Res<()> {
        let view = if name == "all" && self.servers.len() > 1 {
            Some(None)
        } else {
            self.servers.iter().position(|s| s.name == name).map(Some)
        };
        match view {
            Some(v) if v == self.view => {
                self.status = format!("already on {name}");
            }
            Some(v) => {
                self.view = v;
                self.close_pane();
                self.connect();
            }
            None => {
                let names: Vec<&str> = self.servers.iter().map(|s| s.name.as_str()).collect();
                self.status = format!("no server {name}; servers: {}, all", names.join(", "));
            }
        }
        Ok(())
    }

    fn switch_tab(&mut self) -> Res<()> {
        self.tab = if self.tab == Tab::Articles {
            Tab::Review
        } else {
            Tab::Articles
        };
        self.reload()
    }

    /// Starts the list again from the top.
    fn reload(&mut self) -> Res<()> {
        self.items.clear();
        self.ids.clear();
        self.exhausted = false;
        self.fetched = 0;
        self.merged = self.view.is_none().then(|| {
            let mut m = match self.tab {
                Tab::Articles => self.pool.articles(ArticleQuery {
                    text: self.search.clone(),
                    ..Default::default()
                }),
                Tab::Review => self.pool.review_queue(),
            };
            m.page = self.page;
            m
        });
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
        let Some(s) = self.view else {
            let Some(m) = self.merged.as_mut() else {
                return Ok(());
            };
            let b = m.next(&self.pool, self.page as usize);
            self.exhausted = m.exhausted();
            for f in b.new {
                self.ids.insert((f.server, f.article.id));
                self.items.push(Item::new(f.article, f.server, false));
            }
            for (i, server) in b.also {
                if let Some(it) = self.items.get_mut(i)
                    && !it.also_on.contains(&server)
                {
                    it.also_on.push(server);
                }
            }
            self.merge_errors();
            return Ok(());
        };
        let have = self.fetched;
        let rows = match self.tab {
            Tab::Articles => self.client(s).list_articles(&ArticleQuery {
                text: self.search.clone(),
                limit: self.page,
                offset: have,
                ..Default::default()
            })?,
            // Reviewed articles leave the queue, and `fetched` goes back
            // one for each, so the rows not yet shown start after those loaded.
            Tab::Review => self.client(s).review_queue(have, self.page)?,
        };
        if (rows.len() as u64) < self.page {
            self.exhausted = true;
        }
        self.fetched += rows.len() as u64;
        for m in rows {
            if self.ids.insert((s, m.id)) {
                self.items.push(Item::new(m, s, false));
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
        let (id, server) = (self.items[i].m.id, self.items[i].server);
        match self.client(server).get_article(id)? {
            Some(m) => {
                let also_on = std::mem::take(&mut self.items[i].also_on);
                self.items[i] = Item::new(m, server, true);
                self.items[i].also_on = also_on;
            }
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
        if i.saturating_add(PREFETCH) >= self.items.len() {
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

    /// Selects row `i`, loading rows up to it; the last row if there are
    /// fewer.
    fn goto(&mut self, i: usize) -> Res<()> {
        while i >= self.items.len() && !self.exhausted {
            let before = (self.items.len(), self.fetched);
            self.load_more()?;
            // A page that brought nothing would come again and again.
            if (self.items.len(), self.fetched) == before {
                break;
            }
        }
        self.table.select(None);
        self.select(i)
    }

    /// Starts correcting `field` of the selected article.
    fn start_edit(&mut self, c: char) {
        if c == 'b' {
            self.want_editor = true;
            return;
        }
        let Some((_, field, label)) = FIELDS.iter().find(|f| f.0 == c) else {
            self.status = format!("c{c}: no such field; t d w p i l, b for the text");
            return;
        };
        let Some(m) = self.selected() else {
            return;
        };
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
        let i = self.table.selected().unwrap_or(0);
        let (server, also_on) = match self.items.get(i) {
            Some(it) => (it.server, it.also_on.clone()),
            None => return Ok(()),
        };
        let r = self.client(server).submit_review(&fb)?;
        // The copies on other servers get the same review, so each learns.
        let mut missed = Vec::new();
        for &o in &also_on {
            if let Err(e) = self.client(o).submit_review(&fb) {
                log::warn!("review of {} on {}: {e}", fb.url, self.client(o).name());
                missed.push(self.client(o).name().to_string());
            }
        }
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
        if !also_on.is_empty() {
            msg.push_str(&format!("; copies: {}", also_on.len() - missed.len()));
        }
        if !missed.is_empty() {
            msg.push_str(&format!("; not sent to {}", missed.join(", ")));
        }
        self.status = msg;
        match self.tab {
            // Reviewed articles leave the queue; the next one takes the place.
            Tab::Review => {
                let gone = self.items.remove(i);
                self.ids.remove(&(gone.server, gone.m.id));
                self.fetched = self.fetched.saturating_sub(1);
                if let Some(m) = self.merged.as_mut() {
                    for s in std::iter::once(gone.server).chain(gone.also_on) {
                        m.removed(s);
                    }
                }
                self.table.select(None);
                self.select(i)?;
                self.reset_pending();
                if self.items.is_empty() {
                    self.close_pane();
                }
            }
            Tab::Articles => {
                if let Some(m) = r.article {
                    self.items[i] = Item::new(m, server, true);
                    self.items[i].also_on = also_on;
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
            Mode::Command(mut s) => match k.code {
                KeyCode::Enter => self.command(s.trim())?,
                KeyCode::Esc => {}
                KeyCode::Backspace => {
                    if s.pop().is_some() {
                        self.mode = Mode::Command(s);
                    }
                }
                KeyCode::Char(c) => {
                    s.push(c);
                    self.mode = Mode::Command(s);
                }
                _ => self.mode = Mode::Command(s),
            },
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
            Mode::Normal => self.normal_key(k)?,
        }
        Ok(())
    }

    /// Normal mode: counts, two-key sequences, then the keys of the table
    /// or the pane.
    fn normal_key(&mut self, k: KeyEvent) -> Res<()> {
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        if let Some(p) = self.prefix.take() {
            let count = std::mem::take(&mut self.count);
            if let KeyCode::Char(c) = k.code {
                self.sequence(p, c, count)?;
            }
            return Ok(());
        }
        match k.code {
            KeyCode::Char(c @ '0'..='9') if !ctrl && (c != '0' || self.count > 0) => {
                let d = c.to_digit(10).unwrap_or(0) as usize;
                self.count = (self.count * 10 + d).min(99_999);
                return Ok(());
            }
            KeyCode::Char('w') if ctrl => {
                self.prefix = Some('W');
                return Ok(());
            }
            KeyCode::Char(c) if !ctrl && PREFIXES.contains(&c) => {
                self.prefix = Some(c);
                return Ok(());
            }
            _ => {}
        }
        let count = std::mem::take(&mut self.count);
        match self.focus {
            Focus::Table => self.table_key(k, count),
            Focus::Reader => self.reader_key(k, count),
        }
    }

    /// The second key of a sequence: `p` then `c`.
    fn sequence(&mut self, p: char, c: char, count: usize) -> Res<()> {
        let n = count.max(1) as isize;
        match (p, c) {
            ('g', 'g') if self.focus == Focus::Reader => self.scroll = 0,
            ('g', 'g') => self.goto(count.saturating_sub(1))?,
            ('g', 't' | 'T') => self.switch_tab()?,
            ('m', _) => match kind_of(&format!("m{c}")) {
                Some(kind) => self.submit(Some(kind))?,
                None => self.status = format!("m{c}: no such kind; ? lists them"),
            },
            ('c', _) => self.start_edit(c),
            ('r', '1'..='5') => {
                self.pending.rating = c.to_digit(10).map(|d| d as u8);
                self.status = format!("rating {c}; send it with a kind (a, x, m…) or s");
            }
            (']', 's') => self.next_server(n)?,
            ('[', 's') => self.next_server(-n)?,
            (']', ']') => self.move_by(n)?,
            ('[', '[') => self.move_by(-n)?,
            ('Z', 'Z' | 'Q') => self.quit = true,
            ('W', 'w' | 'W') if self.pane_open => {
                self.focus = match self.focus {
                    Focus::Table => Focus::Reader,
                    Focus::Reader => Focus::Table,
                }
            }
            ('W', 'h') => self.focus = Focus::Table,
            ('W', 'l') if self.pane_open => self.focus = Focus::Reader,
            ('W', _) => {}
            _ => {
                let p = if p == 'W' {
                    "^W".to_string()
                } else {
                    p.to_string()
                };
                self.status = format!("{p}{c}: not a key; ? lists them");
            }
        }
        Ok(())
    }

    /// Runs a `:` command.
    fn command(&mut self, cmd: &str) -> Res<()> {
        let (name, arg) = cmd.split_once(' ').unwrap_or((cmd, ""));
        let arg = arg.trim();
        match name {
            "" => {}
            "q" | "q!" | "qa" | "qa!" | "quit" => self.quit = true,
            "w" | "write" => self.submit(None)?,
            "wq" | "x" => {
                if self.pending_changes() {
                    self.submit(None)?;
                }
                self.quit = true;
            }
            "e" | "e!" | "edit" | "reload" => {
                self.reload()?;
                self.status = "reloaded".into();
            }
            "server" | "se" if arg.is_empty() => {
                let mut names: Vec<String> = self
                    .servers
                    .iter()
                    .enumerate()
                    .map(|(i, s)| {
                        let mark = if self.view == Some(i) { "*" } else { "" };
                        format!("{mark}{} {}", s.name, s.url)
                    })
                    .collect();
                if self.servers.len() > 1 {
                    let mark = if self.view.is_none() { "*" } else { "" };
                    names.insert(0, format!("{mark}all"));
                }
                self.status = names.join("  ");
            }
            "server" | "se" => self.use_server(arg)?,
            "bn" | "bnext" => self.next_server(1)?,
            "bp" | "bprevious" => self.next_server(-1)?,
            "review" => {
                if self.tab != Tab::Review {
                    self.switch_tab()?;
                }
            }
            "articles" | "all" => {
                if self.tab != Tab::Articles {
                    self.switch_tab()?;
                }
            }
            "add" | "a" => self.add_site(arg)?,
            "h" | "help" => self.mode = Mode::Help,
            n if n.parse::<usize>().is_ok() => {
                self.goto(n.parse::<usize>().unwrap_or(1).saturating_sub(1))?
            }
            _ => self.status = format!("not a command: {cmd}"),
        }
        Ok(())
    }

    /// `:add SITE [EVERY] [fixed]`: has the server listed (or the first,
    /// with all of them listed) crawl a site on a schedule.
    fn add_site(&mut self, arg: &str) -> Res<()> {
        let mut words = arg.split_whitespace();
        let Some(site) = words.next() else {
            self.status = "usage: :add SITE [EVERY] [fixed], e.g. :add example.com 2h".into();
            return Ok(());
        };
        let mut o = newspaper::client::SourceOptions::default();
        for w in words {
            if w == "fixed" {
                o.fixed = true;
            } else {
                match newspaper::client::parse_minutes(w) {
                    Ok(m) => o.interval = m,
                    Err(e) => {
                        self.status = e;
                        return Ok(());
                    }
                }
            }
        }
        if o.fixed && o.interval == 0 {
            self.status = "fixed needs a time, e.g. :add example.com 2h fixed".into();
            return Ok(());
        }
        let i = self.view.unwrap_or(0);
        let c = self.client(i);
        self.status = match c.add_source(site, &o) {
            Ok(s) => {
                let every = match (s.interval, s.fixed) {
                    (0, _) => "on its default schedule".to_string(),
                    (m, true) => format!("every {m} minutes"),
                    (m, false) => format!("about every {m} minutes"),
                };
                format!("{}: crawling {} {every}", c.name(), s.url)
            }
            Err(e) => format!("{}: {e}", c.name()),
        };
        Ok(())
    }

    /// True if a correction or a rating waits to be sent.
    fn pending_changes(&self) -> bool {
        !self.pending.corrections.is_empty() || self.pending.rating.is_some()
    }

    fn table_key(&mut self, k: KeyEvent, count: usize) -> Res<()> {
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        let n = count.max(1) as isize;
        let page = self.rows_area.height.max(1) as isize;
        let top = self.table.offset();
        let shown = (self.rows_area.height as usize).min(self.items.len().saturating_sub(top));
        match k.code {
            KeyCode::Char('q') if !ctrl => self.quit = true,
            KeyCode::Esc => {
                if self.pane_open {
                    self.close_pane()
                }
            }
            KeyCode::Enter | KeyCode::Right | KeyCode::Char('l') => self.open_pane()?,
            KeyCode::Left | KeyCode::Char('h') => self.close_pane(),
            KeyCode::Down | KeyCode::Char('j') | KeyCode::Char('n') if !ctrl => self.move_by(n)?,
            KeyCode::Up | KeyCode::Char('k') | KeyCode::Char('N') | KeyCode::Char('p') if !ctrl => {
                self.move_by(-n)?
            }
            KeyCode::Char('d') if ctrl => self.move_by(n * (page / 2).max(1))?,
            KeyCode::Char('u') if ctrl => self.move_by(-n * (page / 2).max(1))?,
            KeyCode::Char('f') if ctrl => self.move_by(n * page)?,
            KeyCode::Char('b') if ctrl => self.move_by(-n * page)?,
            KeyCode::PageDown | KeyCode::Char(' ') => self.move_by(n * page)?,
            KeyCode::PageUp => self.move_by(-n * page)?,
            KeyCode::Char('H') => self.select(top)?,
            KeyCode::Char('M') => self.select(top + shown.saturating_sub(1) / 2)?,
            KeyCode::Char('L') => self.select(top + shown.saturating_sub(1))?,
            KeyCode::Home => self.select(0)?,
            KeyCode::Char('G') if count > 0 => self.goto(count - 1)?,
            KeyCode::End | KeyCode::Char('G') => self.goto(usize::MAX)?,
            KeyCode::Tab | KeyCode::BackTab => self.switch_tab()?,
            _ => self.common_key(k)?,
        }
        Ok(())
    }

    fn reader_key(&mut self, k: KeyEvent, count: usize) -> Res<()> {
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        let n = count.max(1) as u16;
        let page = self.pane_area.height.saturating_sub(4).max(1);
        let half = (page / 2).max(1);
        let last = self.reader_lines.saturating_sub(page);
        match k.code {
            KeyCode::Char('q') if !ctrl => self.close_pane(),
            KeyCode::Esc | KeyCode::Left | KeyCode::Char('h') => self.close_pane(),
            KeyCode::Tab | KeyCode::BackTab => self.focus = Focus::Table,
            KeyCode::Down | KeyCode::Char('j') if !ctrl => {
                self.scroll = self.scroll.saturating_add(n)
            }
            KeyCode::Up | KeyCode::Char('k') if !ctrl => {
                self.scroll = self.scroll.saturating_sub(n)
            }
            KeyCode::Char('e') if ctrl => self.scroll = self.scroll.saturating_add(n),
            KeyCode::Char('y') if ctrl => self.scroll = self.scroll.saturating_sub(n),
            KeyCode::Char('d') if ctrl => self.scroll = self.scroll.saturating_add(n * half),
            KeyCode::Char('u') if ctrl => self.scroll = self.scroll.saturating_sub(n * half),
            KeyCode::Char('f') if ctrl => self.scroll = self.scroll.saturating_add(n * page),
            KeyCode::Char('b') if ctrl => self.scroll = self.scroll.saturating_sub(n * page),
            KeyCode::PageDown | KeyCode::Char(' ') => {
                self.scroll = self.scroll.saturating_add(n * page)
            }
            KeyCode::PageUp => self.scroll = self.scroll.saturating_sub(n * page),
            KeyCode::Home => self.scroll = 0,
            KeyCode::End | KeyCode::Char('G') => self.scroll = last,
            KeyCode::Char('n') if !ctrl => self.move_by(n as isize)?,
            KeyCode::Char('N') | KeyCode::Char('p') if !ctrl => self.move_by(-(n as isize))?,
            _ => self.common_key(k)?,
        }
        Ok(())
    }

    /// Keys that work in the table and in the pane.
    fn common_key(&mut self, k: KeyEvent) -> Res<()> {
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        match k.code {
            KeyCode::Char('l') if ctrl => {}
            KeyCode::Char('?') | KeyCode::F(1) => self.mode = Mode::Help,
            KeyCode::Char('/') => self.mode = Mode::Search(self.search.clone()),
            KeyCode::Char(':') => self.mode = Mode::Command(String::new()),
            KeyCode::Char('R') => {
                self.reload()?;
                self.status = "reloaded".into();
            }
            KeyCode::Char('S') => self.next_server(1)?,
            KeyCode::Char('T') if self.selected().is_some() => self.want_editor = true,
            KeyCode::Char('u') if !ctrl => {
                self.reset_pending();
                self.status = "pending review cleared".into();
            }
            KeyCode::Char('s') if !ctrl => self.submit(None)?,
            KeyCode::Char(c) if !ctrl => {
                if let Some(kind) = kind_of(&c.to_string()) {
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
            self.reader_lines = self.draw_reader(f, right);
            let last = self
                .reader_lines
                .saturating_sub(self.pane_area.height.saturating_sub(4).max(1));
            self.scroll = self.scroll.min(last);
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
        let [tabs_area, server_area, info_area] = Layout::horizontal([
            Constraint::Length(30),
            Constraint::Length(30),
            Constraint::Min(0),
        ])
        .areas(area);
        f.render_widget(tabs, tabs_area);
        let mut server = vec![
            Span::styled("● ", Style::new().fg(Color::Green)),
            Span::raw(self.view_name()),
        ];
        if self.servers.len() > 1 {
            let views = self.views();
            let at = views.iter().position(|v| *v == self.view).unwrap_or(0);
            server.push(format!("  {}/{}", at + 1, views.len()).dark_gray());
        }
        f.render_widget(Paragraph::new(Line::from(server)), server_area);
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
        let all = self.view.is_none();
        if all && medium {
            header.push("Server");
            widths.push(Constraint::Length(12));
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
                if all && medium {
                    let mut name = self.pool.client(it.server).name().to_string();
                    if !it.also_on.is_empty() {
                        name.push_str(&format!(" +{}", it.also_on.len()));
                    }
                    cells.push(Cell::from(name).style(Style::new().fg(Color::Magenta)));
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
                    "No articles yet. Store some with `rnews -u URL --save` or `rnews source URL --save`."
                }
            };
            f.render_widget(
                Paragraph::new(empty).dark_gray().wrap(Wrap { trim: true }),
                self.rows_area,
            );
        }
    }

    /// Draws the pane; returns how many lines the article takes at this
    /// width.
    fn draw_reader(&self, f: &mut Frame, area: Rect) -> u16 {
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
            return 0;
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
        // Wrapped lines, about: what `G` and the end of scrolling go by.
        let width = inner.width.max(1) as usize;
        let total: usize = lines.iter().map(|l| l.width().div_ceil(width).max(1)).sum();
        let total = total.min(u16::MAX as usize) as u16;
        let scroll = self.scroll.min(total.saturating_sub(inner.height));
        let para = Paragraph::new(Text::from(lines))
            .wrap(Wrap { trim: false })
            .scroll((scroll, 0));
        f.render_widget(para, inner);
        total
    }

    fn draw_footer(&self, f: &mut Frame, area: Rect) {
        let line = match &self.mode {
            Mode::Search(s) => {
                Line::from(vec!["search: ".bold(), Span::raw(s.clone()), "█".into()])
            }
            Mode::Command(s) => Line::from(vec![":".bold(), Span::raw(s.clone()), "█".into()]),
            _ if self.prefix == Some('c') => Line::from(
                "change: t title  d description  w authors  p date  i image  l language  b text in $EDITOR",
            ),
            _ if self.prefix == Some('m') => Line::from(
                "mark as: l listing  v video  g gallery  p paywall  e error page  a advertisement  o other",
            ),
            _ if self.prefix == Some('r') => Line::from("rate the extraction: 1 to 5"),
            Mode::Edit { label, input, .. } => Line::from(vec![
                format!("{label}: ").bold(),
                Span::raw(input.clone()),
                "█".into(),
            ]),
            _ => Line::from(self.status.clone()),
        };
        f.render_widget(Paragraph::new(line), area);
        // What is typed so far, like Neovim's showcmd.
        let mut typed = String::new();
        if self.count > 0 {
            typed.push_str(&self.count.to_string());
        }
        match self.prefix {
            Some('W') => typed.push_str("^W"),
            Some(p) => typed.push(p),
            None => {}
        }
        if !typed.is_empty() && self.mode == Mode::Normal {
            let w = (typed.len() as u16 + 1).min(area.width);
            let r = Rect::new(area.x + area.width - w, area.y, w, 1);
            f.render_widget(Clear, r);
            f.render_widget(Paragraph::new(typed.dark_gray()), r);
        }
    }
}

fn draw_help(f: &mut Frame) {
    let help = "\
Move                              (a count first: 5j, 10G)
  j/k ↓/↑  next / previous         gg/G  first / last (nG: row n)
  ^d/^u  half page   ^f/^b Space  page   H/M/L  top/middle/bottom
  l Enter  open the article        h Esc  close it
  in the article: j/k ^e/^y ^d/^u ^f/^b gg/G scroll,
    n/N ]]/[[  next / previous article
  ^w w  between the table and the article
  gt Tab  articles / review queue   /  search
  ]s/[s S  next / previous server   R  reload

Review the selected article (saves, trains, moves on)
  a  article          x  not an article
  m  mark as: ml listing  mv video  mg gallery  mp paywall
     me error page  ma advertisement  mo other
  s :w  send corrections and rating only

Correct before sending
  c  change: ct title  cd description  cw authors  cp date
     ci image  cl language  cb (or T) the text in $EDITOR
  r1-r5  rate the extraction    u  clear what is pending

Commands
  :q :wq ZZ  quit    :12  row 12    :server NAME  :server
  :review :articles  :e  reload     ?  this help
  :add SITE [EVERY] [fixed]  crawl a site, e.g. :add example.com 2h";
    let area = f.area();
    let w = 70.min(area.width);
    let h = 30.min(area.height);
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
pub fn run(servers: Vec<ServerEntry>, start: Option<usize>, source: String) -> Res<()> {
    let mut app = App::new(servers, start, source)?;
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

#[cfg(all(test, feature = "daemon"))]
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
        let (url, d) = stored_daemon();
        let servers = vec![
            ServerEntry {
                name: "test".into(),
                url,
            },
            ServerEntry {
                name: "gone".into(),
                url: "grpc://127.0.0.1:1".into(),
            },
        ];
        (
            App::with_page(servers, Some(0), "human:test".into(), page).unwrap(),
            d,
        )
    }

    /// A daemon storing two articles, served on a free loopback port for
    /// the rest of the test run: its URL and itself.
    fn stored_daemon() -> (String, std::sync::Arc<newspaper::daemon::Daemon>) {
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
            newspaper::daemon::Listen {
                grpc: "127.0.0.1:0".parse().unwrap(),
                http: None,
            },
        )
        .unwrap();
        let url = server.url();
        // Served until the tests end.
        std::mem::forget(server);
        (url, d)
    }

    #[test]
    fn all_servers_as_one_list() {
        let (one, d1) = stored_daemon();
        let (two, d2) = stored_daemon();
        let servers = vec![
            ServerEntry {
                name: "one".into(),
                url: one,
            },
            ServerEntry {
                name: "two".into(),
                url: two,
            },
        ];
        let mut a = App::with_page(servers, None, "human:test".into(), PAGE).unwrap();
        assert_eq!(a.view_name(), "all servers");
        assert_eq!(a.items.len(), 2, "each article once");
        assert!(a.items.iter().all(|it| it.also_on.len() == 1));
        let s = screen(&mut a);
        assert!(s.contains("Server") && s.contains("one +1"), "{s}");
        // The text comes from the server of the row; a review goes to both.
        code(&mut a, KeyCode::Enter);
        assert!(a.items[0].full && a.items[0].also_on == vec![1]);
        let url = a.selected().unwrap().url.clone();
        press(&mut a, "x");
        assert!(a.status.contains("copies: 1"), "{}", a.status);
        for d in [&d1, &d2] {
            let m = d.store.get_by_url(&url).unwrap().unwrap();
            assert_eq!(m.review_status, status::REJECTED);
        }
        // The review queue merges too, and the reviewed one has left it.
        press(&mut a, "gt");
        assert_eq!(a.tab, Tab::Review);
        assert_eq!(a.items.len(), 1);
        press(&mut a, "a");
        assert!(a.items.is_empty());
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
        b.ids = b.items.iter().map(|i| (i.server, i.m.id)).collect();
        b.exhausted = false;
        b.fetched = 1;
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
    fn rows_added_while_listing_do_not_stall_loading() {
        let (mut a, d) = served(1);
        assert_eq!(a.items.len(), 2);
        assert!(!a.exhausted);
        // A newer row pushes the others down: the next page starts with a
        // row listed already, which loaded nothing, for ever.
        let html = std::fs::read_to_string(format!(
            "{}/tests/data/html/wired_001.html",
            env!("CARGO_MANIFEST_DIR")
        ))
        .unwrap();
        let mut c = newspaper::Config::default();
        c.fetch_images = false;
        let mut copy =
            newspaper::Article::with_config("https://www.wired.com/2016/01/a-copy/", c).unwrap();
        copy.download_html(&html);
        copy.parse().unwrap();
        d.store.save(&copy).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let r = a.goto(10).map_err(|e| e.to_string());
            let _ = tx.send((r, a.exhausted, a.items.len(), a.table.selected()));
        });
        let (r, exhausted, len, selected) = rx
            .recv_timeout(Duration::from_secs(60))
            .expect("goto never returned");
        r.unwrap();
        assert!(exhausted);
        assert_eq!(selected, Some(len - 1));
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
        press(&mut a, "ct");
        a.key(KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL))
            .unwrap();
        press(&mut a, "A better title");
        code(&mut a, KeyCode::Enter);
        press(&mut a, "r4");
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
            for (keys, kind) in KIND_KEYS {
                a.status.clear();
                press(&mut a, keys);
                assert!(
                    a.status.contains(kind.as_str()),
                    "{keys} with the reader open: {open}: {}",
                    a.status
                );
                assert_eq!(a.pane_open, open);
            }
        }
    }

    #[test]
    fn switches_servers() {
        let mut a = app(PAGE);
        assert!(screen(&mut a).contains("test  2/3"));
        assert_eq!(a.items.len(), 2);
        press(&mut a, "]s");
        assert_eq!(a.view_name(), "gone");
        assert!(a.items.is_empty());
        assert!(a.status.contains("not reachable"), "{}", a.status);
        press(&mut a, "[s");
        assert_eq!(a.view_name(), "test");
        assert_eq!(a.items.len(), 2);
        command(&mut a, "server gone");
        assert_eq!(a.view_name(), "gone");
        command(&mut a, "server nope");
        assert!(
            a.status.contains("servers: test, gone, all"),
            "{}",
            a.status
        );
        // ]s from the last server: all of them as one list.
        press(&mut a, "S");
        assert_eq!(a.view_name(), "all servers");
        assert_eq!(a.items.len(), 2, "the server that answers");
        assert!(a.status.contains("left out: gone"), "{}", a.status);
        press(&mut a, "S");
        assert_eq!(a.view_name(), "test");
    }

    #[test]
    fn adds_a_site() {
        let mut a = app(PAGE);
        command(&mut a, "add example.com 2h");
        assert!(
            a.status
                .contains("crawling https://example.com/ about every 120 minutes"),
            "{}",
            a.status
        );
        command(&mut a, "add example.net 30m fixed");
        assert!(a.status.contains("every 30 minutes"), "{}", a.status);
        command(&mut a, "add example.org fixed");
        assert!(a.status.contains("fixed needs a time"), "{}", a.status);
        command(&mut a, "add example.org soon");
        assert!(a.status.contains("not an interval"), "{}", a.status);
        command(&mut a, "add");
        assert!(a.status.contains("usage"), "{}", a.status);
        let sites: Vec<(String, u32, bool)> = a
            .client(0)
            .status()
            .unwrap()
            .sources
            .into_iter()
            .map(|s| (s.url, s.interval, s.fixed))
            .collect();
        assert!(
            sites.contains(&("https://example.com/".into(), 120, false)),
            "{sites:?}"
        );
        assert!(
            sites.contains(&("https://example.net/".into(), 30, true)),
            "{sites:?}"
        );
    }

    fn command(app: &mut App, cmd: &str) {
        press(app, &format!(":{cmd}"));
        code(app, KeyCode::Enter);
    }

    fn ctrl(app: &mut App, c: char) {
        app.key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL))
            .unwrap();
    }

    #[test]
    fn neovim_keys() {
        let mut a = app(1);
        screen(&mut a);
        // Counts and motions; rows load as the motions need them.
        press(&mut a, "G");
        assert_eq!(a.table.selected(), Some(1));
        assert!(a.exhausted);
        press(&mut a, "gg");
        assert_eq!(a.table.selected(), Some(0));
        press(&mut a, "2G");
        assert_eq!(a.table.selected(), Some(1));
        press(&mut a, "5k");
        assert_eq!(a.table.selected(), Some(0));
        ctrl(&mut a, 'd');
        assert_eq!(a.table.selected(), Some(1));
        ctrl(&mut a, 'u');
        assert_eq!(a.table.selected(), Some(0));
        command(&mut a, "2");
        assert_eq!(a.table.selected(), Some(1));
        press(&mut a, "1");
        let s = screen(&mut a);
        assert!(
            s.lines().last().unwrap().trim_end().ends_with('1'),
            "showcmd:\n{s}"
        );
        press(&mut a, "gg");
        assert_eq!(a.table.selected(), Some(0));
        // l opens, the text scrolls and G goes to its end, h closes.
        press(&mut a, "l");
        assert!(a.pane_open && a.focus == Focus::Reader);
        screen(&mut a);
        press(&mut a, "3j");
        assert_eq!(a.scroll, 3);
        press(&mut a, "G");
        assert!(a.scroll > 3, "{}", a.scroll);
        let end = a.scroll;
        press(&mut a, "j");
        screen(&mut a);
        assert_eq!(a.scroll, end, "no scrolling past the end");
        press(&mut a, "gg");
        assert_eq!(a.scroll, 0);
        ctrl(&mut a, 'w');
        press(&mut a, "w");
        assert_eq!(a.focus, Focus::Table);
        ctrl(&mut a, 'w');
        press(&mut a, "l");
        assert_eq!(a.focus, Focus::Reader);
        press(&mut a, "h");
        assert!(!a.pane_open);
        // Tabs, unknown sequences and quitting.
        press(&mut a, "gt");
        assert_eq!(a.tab, Tab::Review);
        command(&mut a, "articles");
        assert_eq!(a.tab, Tab::Articles);
        press(&mut a, "gq");
        assert!(a.status.contains("gq"), "{}", a.status);
        command(&mut a, "nope");
        assert!(a.status.contains("not a command"), "{}", a.status);
        press(&mut a, "ZZ");
        assert!(a.quit);
        let mut b = app(PAGE);
        command(&mut b, "q");
        assert!(b.quit);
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
        assert!(screen(&mut a).contains("gg/G"));
        press(&mut a, "q");
        assert!(!a.quit, "the first key closes the help");
        press(&mut a, "q");
        assert!(a.quit);
    }
}
