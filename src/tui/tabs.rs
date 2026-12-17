//! The tabs: each a ctm component holding a ctm table, and the sliding pane
//! over it.

use std::borrow::Cow;
use std::collections::HashMap;
use std::time::{Duration, Instant};

use ctm::{Chord, Component, Key, Outcome, PaneCtx, PaneView, Theme};
use ctm_widgets::table::model::Row;
use ctm_widgets::table::{Event, Table};
use newspaper::client::{ArticleQuery, Merged, pb};
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use serde_json::{Value, json};

use super::slide::{Asked, Detail, Follow, Item, Slide, typed};
use super::{Msg, Rnews, Share, TABS};

/// More rows are fetched when the cursor gets this close to the last one.
const PREFETCH: usize = 20;
/// How often SOURCES and STATS load again while shown.
const REFRESH: Duration = Duration::from_secs(15);
/// Articles listed in an entity's or a topic's pane.
const LISTED: u64 = 50;
/// Articles whose topics and entities make an entity's or topic's lists.
const SAMPLED: usize = 10;

#[derive(Debug, Clone, Copy, PartialEq)]
enum Kind {
    News,
    Entities,
    Topics,
    Keywords,
    Sources,
    Stats,
}

/// The component of tab `name`.
pub fn make(name: &str, shared: Share) -> Option<Box<dyn Component<Rnews>>> {
    let kind = match name {
        "news" => Kind::News,
        "entities" => Kind::Entities,
        "topics" => Kind::Topics,
        "keywords" => Kind::Keywords,
        "sources" => Kind::Sources,
        "statistics" => Kind::Stats,
        _ => return None,
    };
    Some(Box::new(Tab::new(kind, shared)))
}

/// The NEWS list: what it asks for and how far it has read.
#[derive(Default)]
struct Paging {
    query: ArticleQuery,
    /// All servers as one list, while every server is shown.
    merged: Option<Merged>,
    /// Rows the server sent so far: where its next page starts.
    fetched: u64,
    exhausted: bool,
    /// Archived articles listed too.
    archived: bool,
}

struct Tab {
    kind: Kind,
    index: usize,
    shared: Share,
    table: Table,
    slide: Slide,
    /// The generation of the servers last loaded, and when.
    loaded: Option<(u64, Instant)>,
    /// A `g` waiting for the next key (`gt`, `gT`, `gg`).
    g: bool,
    paging: Paging,
    /// ENTITIES: the search.
    search: String,
    /// Why the last load failed, shown in place of the rows.
    error: Option<String>,
    /// Said on the command line at the next key: what a load found.
    said: Option<String>,
}

fn now() -> String {
    chrono::Local::now().format("%H:%M:%S").to_string()
}

fn col(key: &str, name: &str) -> Value {
    json!({"key": key, "name": name})
}

fn num(key: &str, name: &str) -> Value {
    json!({"key": key, "name": name, "type": "number"})
}

fn schema(kind: Kind) -> Value {
    let (title, columns, actions): (&str, Vec<Value>, Value) = match kind {
        Kind::News => (
            "News",
            vec![
                col("title", "Title"),
                col("author", "Author"),
                col("published", "Published"),
                col("modified", "Modified"),
                col("read", "Read"),
                col("site", "Site"),
            ],
            json!([
                {"key": "r", "name": "read"},
                {"key": "x", "name": "archive"},
                {"key": "d", "name": "delete"},
            ]),
        ),
        Kind::Entities => (
            "Entities",
            vec![
                col("name", "Name"),
                col("type", "Type"),
                num("articles", "Articles"),
                num("mentions", "Mentions"),
                col("title", "Title"),
                col("aliases", "Aliases"),
            ],
            json!([{"key": "o", "name": "open"}]),
        ),
        Kind::Topics => (
            "Topics",
            vec![
                col("label", "Topic"),
                col("code", "Code"),
                num("articles", "Articles"),
            ],
            json!([{"key": "o", "name": "open"}]),
        ),
        Kind::Keywords => (
            "Keywords",
            vec![
                col("kind", "Kind"),
                col("value", "Value"),
                col("label", "Label"),
                col("matches", "Matches"),
            ],
            json!([
                {"key": "e", "name": "edit", "fields": [
                    {"name": "kind", "type": "choice",
                     "options": ["keyword", "regex", "topic", "entity"], "from": "kind"},
                    {"name": "value", "type": "string", "from": "value"},
                ]},
                {"key": "d", "name": "delete"},
            ]),
        ),
        Kind::Sources => (
            "Sources",
            vec![
                col("site", "Site"),
                col("status", "Status"),
                num("crawls", "Crawls"),
                num("failures", "Failures"),
                num("articles", "Articles"),
                num("score", "Score"),
                col("last_crawl", "Last crawl"),
                col("last_error", "Last error"),
            ],
            json!([
                {"key": "p", "name": "pause"},
                {"key": "r", "name": "resume"},
                {"key": "c", "name": "crawl now"},
                {"key": "x", "name": "reject", "fields": [
                    {"name": "reason", "type": "string"},
                ]},
                {"key": "v", "name": "approve"},
            ]),
        ),
        Kind::Stats => (
            "Stats",
            vec![
                col("group", "Group"),
                col("name", "Name"),
                col("value", "Value"),
            ],
            Value::Bool(false),
        ),
    };
    json!({"schema": {"title": title, "columns": columns, "actions": actions}})
}

fn unix_time(secs: i64) -> String {
    if secs <= 0 {
        return String::new();
    }
    chrono::DateTime::from_timestamp(secs, 0)
        .map(|t| {
            t.with_timezone(&chrono::Local)
                .format("%Y-%m-%d %H:%M")
                .to_string()
        })
        .unwrap_or_default()
}

fn day_time(s: &str) -> String {
    s.chars().take(16).collect::<String>().replace('T', " ")
}

fn text_of(row: &Row, key: &str) -> String {
    ctm_widgets::table::model::shown(row.cells.get(key))
}

/// The server and id of a NEWS row's key, `server:id`.
fn article_key(key: &str) -> Option<(usize, i64)> {
    let (s, id) = key.split_once(':')?;
    Some((s.parse().ok()?, id.parse().ok()?))
}

impl Tab {
    fn new(kind: Kind, shared: Share) -> Self {
        let mut table = Table::new(Theme::default());
        let _ = table.apply(&schema(kind), &now());
        let page = shared.borrow().page;
        Tab {
            kind,
            index: TABS
                .iter()
                .position(|(n, _)| make_name(kind) == *n)
                .unwrap_or(0),
            shared,
            table,
            slide: Slide::default(),
            loaded: None,
            g: false,
            paging: Paging {
                query: ArticleQuery {
                    limit: page,
                    ..Default::default()
                },
                ..Default::default()
            },
            search: String::new(),
            error: None,
            said: None,
        }
    }

    /// Loads the rows when the servers changed, or when it is time again.
    fn freshen(&mut self) {
        let generation = self.shared.borrow().generation;
        let due = match self.loaded {
            None => true,
            Some((g, _)) if g != generation => true,
            Some((_, at)) => {
                matches!(self.kind, Kind::Sources | Kind::Stats) && at.elapsed() >= REFRESH
            }
        };
        if due {
            self.reload();
        }
    }

    /// Loads the rows again from the top.
    fn reload(&mut self) {
        let generation = self.shared.borrow().generation;
        self.loaded = Some((generation, Instant::now()));
        let rows = match self.kind {
            Kind::News => {
                self.start_news();
                let _ = self.table.apply(&json!({"clear": "rows"}), &now());
                self.error = None;
                self.more_news();
                return;
            }
            Kind::Entities => self.entity_rows(),
            Kind::Topics => self.topic_rows(),
            Kind::Keywords => self.keyword_rows(),
            Kind::Sources => self.source_rows(),
            Kind::Stats => self.stat_rows(),
        };
        match rows {
            Ok(rows) => {
                self.error = None;
                let _ = self.table.apply(&json!({"rows": rows}), &now());
            }
            Err(e) => {
                self.error = Some(e.clone());
                let _ = self.table.apply(&json!({"clear": "rows"}), &now());
                self.said = Some(e);
            }
        }
    }

    fn start_news(&mut self) {
        let s = self.shared.borrow();
        let p = &mut self.paging;
        p.fetched = 0;
        p.exhausted = false;
        p.query.offset = 0;
        p.merged = s.view.is_none().then(|| {
            let mut m = s.pool.articles(ArticleQuery {
                offset: 0,
                ..p.query.clone()
            });
            m.page = s.page;
            m
        });
    }

    /// Fetches the next page of NEWS, if there is one.
    fn more_news(&mut self) {
        if self.paging.exhausted {
            return;
        }
        let mut rows = Vec::new();
        {
            let s = self.shared.borrow();
            let p = &mut self.paging;
            match (s.view, p.merged.as_mut()) {
                (None, Some(m)) => {
                    let b = m.next(&s.pool, s.page as usize);
                    p.exhausted = m.exhausted();
                    for f in b.new {
                        rows.push((f.server, f.article));
                    }
                    if !m.errors.is_empty() {
                        let names: Vec<String> = m
                            .errors
                            .iter()
                            .map(|(i, _)| s.pool.client(*i).name().to_string())
                            .collect();
                        self.said = Some(format!("not answering: {}", names.join(", ")));
                    }
                }
                _ => {
                    let server = s.server();
                    let q = ArticleQuery {
                        offset: p.fetched,
                        limit: s.page,
                        ..p.query.clone()
                    };
                    match s.pool.client(server).list_articles(&q) {
                        Ok(list) => {
                            p.exhausted = (list.len() as u64) < s.page;
                            p.fetched += list.len() as u64;
                            rows.extend(list.into_iter().map(|a| (server, a)));
                        }
                        Err(e) => {
                            p.exhausted = true;
                            self.error = Some(e.to_string());
                            self.said = Some(e.to_string());
                        }
                    }
                }
            }
        }
        let s = self.shared.borrow();
        let mut cells = Vec::new();
        for (server, a) in rows {
            let key = format!("{server}:{}", a.id);
            if !self.paging.archived && s.is_archived(server, a.id) {
                continue;
            }
            cells.push(news_row(&key, &a, s.is_read(server, a.id)));
        }
        drop(s);
        if !cells.is_empty() {
            let _ = self.table.apply(&json!({"upsert": cells}), &now());
        }
    }

    /// Fetches more NEWS when the cursor nears the last row; more than
    /// once if archived rows left a page empty.
    fn page_on(&mut self) {
        if self.kind != Kind::News {
            return;
        }
        for _ in 0..4 {
            let len = self.table.model().len();
            let near = match self.table.cursor().row {
                Some(r) => r + PREFETCH >= len,
                None => PREFETCH >= len,
            };
            if !near || self.paging.exhausted {
                return;
            }
            self.more_news();
            if self.table.model().len() > len {
                return;
            }
        }
    }

    fn entity_rows(&self) -> Result<Vec<Value>, String> {
        let s = self.shared.borrow();
        let list = s
            .client()
            .entities(&self.search, "", 500)
            .map_err(|e| e.to_string())?;
        Ok(list
            .iter()
            .map(|e| {
                json!({
                    "key": format!("{}:{}", e.r#type, e.name),
                    "name": e.name,
                    "type": e.r#type,
                    "articles": e.articles,
                    "mentions": e.mentions,
                    "title": e.title,
                    "aliases": e.aliases.join(", "),
                })
            })
            .collect())
    }

    fn topic_rows(&self) -> Result<Vec<Value>, String> {
        let s = self.shared.borrow();
        let list = s.client().topics(0).map_err(|e| e.to_string())?;
        Ok(list
            .iter()
            .map(|t| {
                json!({
                    "key": t.code,
                    "label": if t.label.is_empty() { &t.code } else { &t.label },
                    "code": t.code,
                    "articles": t.articles,
                })
            })
            .collect())
    }

    fn keyword_rows(&self) -> Result<Vec<Value>, String> {
        let s = self.shared.borrow();
        let list = s.client().interests().map_err(|e| e.to_string())?;
        Ok(list
            .iter()
            .map(|i| {
                json!({
                    "key": i.id.to_string(),
                    "kind": i.kind,
                    "value": i.value,
                    "label": i.label,
                    "matches": i.matches.join(", "),
                })
            })
            .collect())
    }

    fn source_rows(&self) -> Result<Vec<Value>, String> {
        let s = self.shared.borrow();
        let st = s.client().status().map_err(|e| e.to_string())?;
        Ok(st
            .sources
            .iter()
            .map(|i| {
                let status = if i.rejected {
                    "rejected"
                } else if i.crawling {
                    "crawling"
                } else if i.paused {
                    "paused"
                } else if !i.last_error.is_empty() {
                    "failing"
                } else if i.crawls == 0 {
                    "new"
                } else {
                    "ok"
                };
                json!({
                    "key": i.url,
                    "site": if i.site.is_empty() { &i.url } else { &i.site },
                    "status": status,
                    "crawls": i.crawls,
                    "failures": i.failures,
                    "articles": i.articles,
                    "score": (i.score * 1000.0).round() / 1000.0,
                    "last_crawl": unix_time(i.last_crawl),
                    "last_error": i.last_error,
                })
            })
            .collect())
    }

    fn stat_rows(&self) -> Result<Vec<Value>, String> {
        let s = self.shared.borrow();
        let c = s.client();
        let mut rows = Vec::new();
        let mut add = |group: &str, name: &str, value: String| {
            rows.push(json!({
                "key": format!("{group}/{name}"),
                "group": group,
                "name": name,
                "value": value,
            }));
        };
        let st = c.status().map_err(|e| e.to_string())?;
        add("server", "name", c.name().to_string());
        add("server", "url", c.url().to_string());
        add("server", "version", st.version.clone());
        add("server", "started", unix_time(st.started));
        add("server", "paused", st.paused.to_string());
        add("server", "database", st.db.clone());
        add("server", "articles", st.articles.to_string());
        add("server", "sources", st.sources.len().to_string());
        let failing = st
            .sources
            .iter()
            .filter(|i| !i.last_error.is_empty())
            .count();
        add("server", "sources failing", failing.to_string());
        if let Ok(stats) = c.stats() {
            flatten("store", stats.get("store"), &mut add);
            flatten("quality", stats.get("quality"), &mut add);
        }
        if let Ok(text) = c.metrics(true) {
            for line in text.lines().filter(|l| !l.starts_with('#')) {
                if let Some((name, value)) = line.rsplit_once(' ') {
                    add("metrics", name, value.to_string());
                }
            }
        }
        Ok(rows)
    }

    /// The pane for row `row`, Enter on it.
    fn pick(&mut self, row: &Row) -> Option<Follow> {
        match self.kind {
            Kind::News => article_key(&row.key).map(|(s, id)| Follow::Article(s, id)),
            Kind::Entities => Some(Follow::Entity(row.key.clone())),
            Kind::Topics => Some(Follow::Topic(row.key.clone(), text_of(row, "label"))),
            Kind::Sources => {
                self.slide.show(source_detail(row));
                None
            }
            Kind::Keywords | Kind::Stats => None,
        }
    }

    /// Shows `f` in the sliding pane.
    fn follow(&mut self, f: Follow, pane: &mut PaneCtx<'_>) {
        let d = load(&self.shared, &f);
        match d {
            Ok(d) => {
                if let Follow::Article(s, id) = f {
                    self.shared.borrow_mut().mark_read(s, id, true);
                    let key = format!("{s}:{id}");
                    if self.kind == Kind::News && !self.table.model().is_empty() {
                        let _ = self
                            .table
                            .apply(&json!({"upsert": [{"key": key, "read": "✓"}]}), &now());
                    }
                }
                self.slide.show(d);
            }
            Err(e) => pane.fail(e),
        }
    }

    /// Runs a row action; what to say.
    fn action(
        &mut self,
        name: &str,
        row: &Row,
        values: &[(String, ctm_widgets::input::Value)],
        pane: &mut PaneCtx<'_>,
    ) -> Result<String, String> {
        let value = |k: &str| {
            values
                .iter()
                .find(|(n, _)| n == k)
                .map(|(_, v)| match v.to_json() {
                    Value::String(s) => s,
                    Value::Null => String::new(),
                    other => other.to_string(),
                })
                .unwrap_or_default()
        };
        let e = |e: newspaper::Error| e.to_string();
        match (self.kind, name) {
            (Kind::News, "read") => {
                let (s, id) = article_key(&row.key).ok_or("not an article")?;
                self.follow(Follow::Article(s, id), pane);
                Ok(String::new())
            }
            (Kind::News, "archive") => {
                let (s, id) = article_key(&row.key).ok_or("not an article")?;
                self.shared.borrow_mut().mark_archived(s, id);
                if !self.paging.archived {
                    let _ = self.table.apply(&json!({"remove": [row.key]}), &now());
                }
                Ok(format!("archived {}", text_of(row, "title")))
            }
            (Kind::News, "delete") => {
                let (s, id) = article_key(&row.key).ok_or("not an article")?;
                let deleted = self
                    .shared
                    .borrow()
                    .pool
                    .client(s)
                    .delete_article(id)
                    .map_err(e)?;
                let _ = self.table.apply(&json!({"remove": [row.key]}), &now());
                Ok(if deleted {
                    format!("deleted {}", text_of(row, "title"))
                } else {
                    "the server no longer had it".into()
                })
            }
            (Kind::Entities | Kind::Topics, "open") => {
                if let Some(f) = self.pick(row) {
                    self.follow(f, pane);
                }
                Ok(String::new())
            }
            (Kind::Keywords, "edit") => {
                let id: i64 = row.key.parse().map_err(|_| "not a watch")?;
                let (kind, v) = (value("kind"), value("value"));
                if v.trim().is_empty() {
                    return Err("a watch needs a value".into());
                }
                let s = self.shared.borrow();
                let c = s.client();
                c.add_interest(&kind, v.trim()).map_err(e)?;
                c.remove_interest(id).map_err(e)?;
                drop(s);
                self.reload();
                Ok(format!("{kind} {v}"))
            }
            (Kind::Keywords, "delete") => {
                let id: i64 = row.key.parse().map_err(|_| "not a watch")?;
                self.shared
                    .borrow()
                    .client()
                    .remove_interest(id)
                    .map_err(e)?;
                let _ = self.table.apply(&json!({"remove": [row.key]}), &now());
                Ok(format!("stopped watching {}", text_of(row, "value")))
            }
            (Kind::Sources, action) => {
                let url = row.key.clone();
                {
                    let s = self.shared.borrow();
                    let c = s.client();
                    match action {
                        "pause" => c.pause(Some(&url)).map(drop).map_err(e)?,
                        "resume" => c.resume(Some(&url)).map(drop).map_err(e)?,
                        "crawl now" => c.crawl_now(Some(&url)).map(drop).map_err(e)?,
                        "reject" => c
                            .reject_source(&url, &value("reason"), false)
                            .map(drop)
                            .map_err(e)?,
                        "approve" => c.approve_source(&url).map(drop).map_err(e)?,
                        _ => return Err(format!("no action {action}")),
                    }
                }
                self.reload();
                Ok(format!("{action}: {}", text_of(row, "site")))
            }
            (_, other) => Err(format!("no action {other}")),
        }
    }

    /// Takes what the table did since the last key.
    fn events(&mut self, pane: &mut PaneCtx<'_>) -> Outcome<Rnews> {
        let mut out = Outcome::Handled;
        for ev in self.table.take_events() {
            match ev {
                Event::Pick(row) => {
                    if let Some(f) = self.pick(&row) {
                        self.follow(f, pane);
                    }
                }
                Event::Action {
                    name, row, values, ..
                } => match self.action(&name, &row, &values, pane) {
                    Ok(said) if !said.is_empty() => pane.say(said),
                    Ok(_) => {}
                    Err(why) => pane.fail(why),
                },
                Event::Say(text) => pane.say(text),
                Event::Source { .. } => {}
            }
        }
        if let Some(s) = self.said.take() {
            pane.say(s);
        }
        if self.slide.is_open() {
            out = Outcome::Handled;
        }
        out
    }

    /// Goes `by` tabs on, round to the first after the last.
    fn goto(&self, by: usize) -> Outcome<Rnews> {
        Outcome::Send(Msg::Goto {
            from: self.index,
            to: (self.index + by) % TABS.len(),
        })
    }

    /// The keys every tab has: tabs, find, quit.
    fn own_key(&mut self, chord: Chord) -> Option<Outcome<Rnews>> {
        let c = typed(chord);
        if std::mem::take(&mut self.g) {
            match c {
                Some('t') => return Some(self.goto(1)),
                Some('T') => return Some(self.goto(TABS.len() - 1)),
                Some('g') => {
                    self.table.key(chord);
                    return Some(Outcome::Handled);
                }
                _ => {}
            }
        }
        match (chord.key, c) {
            (Key::Tab, _) if !chord.ctrl => {
                Some(self.goto(if chord.shift { TABS.len() - 1 } else { 1 }))
            }
            (_, Some('g')) => {
                self.g = true;
                Some(Outcome::Handled)
            }
            (_, Some(d @ '1'..='6')) => Some(Outcome::Send(Msg::Goto {
                from: self.index,
                to: d as usize - '1' as usize,
            })),
            (_, Some('q')) => Some(Outcome::Host("quit".into())),
            (_, Some(':')) => Some(Outcome::Run(ctm::Command::CommandLine(String::new()))),
            (_, Some('R')) => {
                self.reload();
                Some(Outcome::Handled)
            }
            (_, Some('/')) => {
                let line = match self.kind {
                    Kind::Entities => "search ",
                    _ => "find ",
                };
                Some(Outcome::CommandLine(line.into()))
            }
            (_, Some('n')) if self.kind == Kind::Keywords => {
                Some(Outcome::CommandLine("add keyword ".into()))
            }
            _ => None,
        }
    }

    fn draw_header(&self, area: Rect, buf: &mut Buffer) -> Rect {
        let line = match self.kind {
            Kind::Entities => format!(
                " Search: {}  (/ to search, Enter to open)",
                if self.search.is_empty() {
                    "the most named"
                } else {
                    &self.search
                }
            ),
            Kind::News => {
                let q = &self.paging.query;
                let mut f = Vec::new();
                if !q.text.is_empty() {
                    f.push(format!("find {}", q.text));
                }
                if let Some(t) = &q.topic {
                    f.push(format!("topic {t}"));
                }
                if let Some(e) = &q.entity {
                    f.push(format!("entity {e}"));
                }
                if self.paging.archived {
                    f.push("archived shown".into());
                }
                if f.is_empty() {
                    return area;
                }
                format!(" {} (:all clears)", f.join(" · "))
            }
            Kind::Keywords => " n or :add keyword|regex|topic|entity <value> to watch".into(),
            _ => return area,
        };
        if area.height < 3 {
            return area;
        }
        buf.set_stringn(
            area.x,
            area.y,
            line,
            usize::from(area.width),
            Style::default().add_modifier(Modifier::DIM),
        );
        Rect::new(area.x, area.y + 1, area.width, area.height - 1)
    }
}

fn make_name(kind: Kind) -> &'static str {
    match kind {
        Kind::News => "news",
        Kind::Entities => "entities",
        Kind::Topics => "topics",
        Kind::Keywords => "keywords",
        Kind::Sources => "sources",
        Kind::Stats => "statistics",
    }
}

fn news_row(key: &str, a: &pb::Article, read: bool) -> Value {
    json!({
        "key": key,
        "title": if a.title.is_empty() { &a.url } else { &a.title },
        "author": a.authors.join(", "),
        "published": day_time(&a.publish_date),
        "modified": unix_time(a.updated_at),
        "read": if read { "✓" } else { "" },
        "site": a.site,
    })
}

/// Adds the leaves of a JSON object as rows: `quality.extraction.f1`.
fn flatten(prefix: &str, v: Option<&Value>, add: &mut impl FnMut(&str, &str, String)) {
    fn walk(
        group: &str,
        path: &str,
        v: &Value,
        add: &mut impl FnMut(&str, &str, String),
        depth: u8,
    ) {
        match v {
            Value::Object(m) if depth < 4 => {
                for (k, v) in m {
                    let p = if path.is_empty() {
                        k.clone()
                    } else {
                        format!("{path}.{k}")
                    };
                    walk(group, &p, v, add, depth + 1);
                }
            }
            Value::Array(a) => add(group, path, format!("{} items", a.len())),
            Value::Number(n) => {
                let s = n
                    .as_f64()
                    .filter(|f| f.fract() != 0.0)
                    .map_or_else(|| n.to_string(), |f| format!("{f:.3}"));
                add(group, path, s);
            }
            Value::String(s) => add(group, path, s.clone()),
            Value::Bool(b) => add(group, path, b.to_string()),
            Value::Null => {}
            other => add(group, path, other.to_string()),
        }
    }
    if let Some(v) = v {
        walk(prefix, "", v, add, 0);
    }
}

fn source_detail(row: &Row) -> Detail {
    let t = |k: &str| text_of(row, k);
    Detail {
        kind: "SOURCE",
        title: t("site"),
        meta: vec![
            row.key.clone(),
            format!(
                "{} · {} crawls · {} failing",
                t("status"),
                t("crawls"),
                t("failures")
            ),
            format!("{} articles · score {}", t("articles"), t("score")),
            format!("last crawl {}", t("last_crawl")),
        ],
        description: String::new(),
        body: if t("last_error").is_empty() {
            "No error.".into()
        } else {
            format!("Last error:\n{}", t("last_error"))
        },
        side: Vec::new(),
        url: Some(row.key.clone()),
    }
}

/// What `f` is, from its server.
fn load(shared: &Share, f: &Follow) -> Result<Detail, String> {
    let s = shared.borrow();
    let err = |e: newspaper::Error| e.to_string();
    match f {
        Follow::Article(server, id) => {
            let c = s.pool.client(*server);
            let a = c
                .get_article(*id)
                .map_err(err)?
                .ok_or("the article is gone")?;
            let ins = c.article_insight(*id).unwrap_or_default();
            let mut by = a.authors.join(", ");
            if !ins.publisher.is_empty() {
                if !by.is_empty() {
                    by.push_str(" · ");
                }
                by.push_str(&ins.publisher);
            }
            let mut meta = Vec::new();
            if !by.is_empty() {
                meta.push(by);
            }
            let mut when = Vec::new();
            if !a.publish_date.is_empty() {
                when.push(format!("published {}", day_time(&a.publish_date)));
            }
            if a.updated_at > 0 {
                when.push(format!("modified {}", unix_time(a.updated_at)));
            }
            when.push(a.site.clone());
            meta.push(when.join(" · "));
            meta.push(a.url.clone());
            Ok(Detail {
                kind: "ARTICLE",
                title: a.title.clone(),
                meta,
                description: a.description.clone(),
                body: a.text.clone(),
                side: vec![
                    ("TOPICS".into(), topic_items(&ins.topics)),
                    ("ENTITIES".into(), entity_items(&ins.entities)),
                ],
                url: Some(a.url.clone()),
            })
        }
        Follow::Entity(name) => {
            let c = s.client();
            let server = s.server();
            let found = c.entities(name, "", 1).map_err(err)?;
            let e = found.first().ok_or_else(|| format!("no entity {name}"))?;
            let articles = c
                .list_articles(&ArticleQuery {
                    entity: Some(name.clone()),
                    limit: LISTED,
                    ..Default::default()
                })
                .map_err(err)?;
            let (topics, _) = sample(c, &articles);
            let mut meta = vec![if e.title.is_empty() {
                e.r#type.clone()
            } else {
                format!("{} · {}", e.r#type, e.title)
            }];
            meta.push(format!("{} articles · {} mentions", e.articles, e.mentions));
            if !e.aliases.is_empty() {
                meta.push(format!("also {}", e.aliases.join(", ")));
            }
            Ok(Detail {
                kind: "ENTITY",
                title: e.name.clone(),
                meta,
                description: e.description.clone(),
                body: String::new(),
                side: vec![
                    ("TOPICS".into(), topics),
                    ("ARTICLES".into(), article_items(server, &articles)),
                ],
                url: None,
            })
        }
        Follow::Topic(code, label) => {
            let c = s.client();
            let server = s.server();
            let articles = c
                .list_articles(&ArticleQuery {
                    topic: Some(code.clone()),
                    limit: LISTED,
                    ..Default::default()
                })
                .map_err(err)?;
            let (_, entities) = sample(c, &articles);
            Ok(Detail {
                kind: "TOPIC",
                title: if label.is_empty() {
                    code.clone()
                } else {
                    label.clone()
                },
                meta: vec![
                    format!("IPTC media topic {code}"),
                    format!("{} articles listed", articles.len()),
                ],
                description: String::new(),
                body: String::new(),
                side: vec![
                    ("ARTICLES".into(), article_items(server, &articles)),
                    ("ENTITIES".into(), entities),
                ],
                url: None,
            })
        }
    }
}

fn topic_items(topics: &[pb::TopicInfo]) -> Vec<Item> {
    topics
        .iter()
        .map(|t| Item {
            label: if t.label.is_empty() {
                t.code.clone()
            } else {
                t.label.clone()
            },
            follow: Some(Follow::Topic(t.code.clone(), t.label.clone())),
        })
        .collect()
}

fn entity_items(entities: &[pb::EntityInfo]) -> Vec<Item> {
    entities
        .iter()
        .map(|e| Item {
            label: format!("{} · {}", e.name, e.r#type.to_lowercase()),
            follow: Some(Follow::Entity(format!("{}:{}", e.r#type, e.name))),
        })
        .collect()
}

fn article_items(server: usize, articles: &[pb::Article]) -> Vec<Item> {
    articles
        .iter()
        .map(|a| Item {
            label: if a.title.is_empty() {
                a.url.clone()
            } else {
                a.title.clone()
            },
            follow: Some(Follow::Article(server, a.id)),
        })
        .collect()
}

/// The topics and entities most found in the first articles of a list.
fn sample(c: &newspaper::client::Client, articles: &[pb::Article]) -> (Vec<Item>, Vec<Item>) {
    let mut topics: HashMap<String, (pb::TopicInfo, u32)> = HashMap::new();
    let mut entities: HashMap<String, (pb::EntityInfo, u32)> = HashMap::new();
    for a in articles.iter().take(SAMPLED) {
        let Ok(ins) = c.article_insight(a.id) else {
            continue;
        };
        for t in ins.topics {
            topics.entry(t.code.clone()).or_insert((t, 0)).1 += 1;
        }
        for e in ins.entities {
            entities
                .entry(format!("{}:{}", e.r#type, e.name))
                .or_insert((e, 0))
                .1 += 1;
        }
    }
    let mut t: Vec<_> = topics.into_values().collect();
    t.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.label.cmp(&b.0.label)));
    let mut e: Vec<_> = entities.into_values().collect();
    e.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.name.cmp(&b.0.name)));
    let t: Vec<_> = t.into_iter().take(12).map(|(t, _)| t).collect();
    let e: Vec<_> = e.into_iter().take(12).map(|(e, _)| e).collect();
    (topic_items(&t), entity_items(&e))
}

impl Component<Rnews> for Tab {
    fn title(&self) -> Cow<'_, str> {
        Cow::Borrowed(TABS[self.index].1)
    }

    fn render(&mut self, area: Rect, buf: &mut Buffer, view: &PaneView<'_>) {
        self.freshen();
        self.page_on();
        let rest = self.draw_header(area, buf);
        self.table.show_bar(view.focused && !self.slide.is_open());
        self.table.render(rest, buf);
        if let Some(e) = &self.error
            && self.table.model().is_empty()
            && rest.height > 3
        {
            buf.set_stringn(
                rest.x + 1,
                rest.y + 2,
                format!("could not load: {e}"),
                usize::from(rest.width.saturating_sub(2)),
                Style::default(),
            );
        }
        self.slide.render(area, buf, view.focused);
    }

    fn raw_keys(&self) -> bool {
        true
    }

    fn key(&mut self, chord: Chord, pane: &mut PaneCtx<'_>) -> Outcome<Rnews> {
        if self.slide.is_open() {
            match self.slide.key(chord) {
                Asked::Handled => return Outcome::Handled,
                Asked::Follow(f) => {
                    self.follow(f, pane);
                    return Outcome::Handled;
                }
                Asked::Browse(url) => return Outcome::Browse(url),
                Asked::Ignored => {
                    // `:` and the like stay ctm's; nothing else reaches
                    // the table under the pane.
                    return match chord.key {
                        Key::Char(':') => Outcome::Ignored,
                        _ if typed(chord) == Some(':') => Outcome::Ignored,
                        _ => Outcome::Handled,
                    };
                }
            }
        }
        // A popup of the table (actions, menu, a form) takes every key.
        if !self.table.has_popup()
            && let Some(out) = self.own_key(chord)
        {
            return out;
        }
        if !self.table.key(chord) {
            return Outcome::Ignored;
        }
        let out = self.events(pane);
        self.page_on();
        out
    }

    fn scroll(&mut self, down: bool, _lines: usize, _pane: &mut PaneCtx<'_>) -> Outcome<Rnews> {
        self.table.scroll(down);
        self.page_on();
        Outcome::Handled
    }

    fn animating(&self) -> bool {
        self.slide.moving()
    }

    fn stale(&self) -> bool {
        self.slide.moving()
            || self.table.flash_ended()
            || matches!(self.loaded, Some((_, at)) if matches!(self.kind, Kind::Sources | Kind::Stats) && at.elapsed() >= REFRESH)
    }

    fn position(&self) -> Option<String> {
        Some(self.table.position())
    }

    fn cursor(&self) -> Option<ratatui::layout::Position> {
        self.table.typing()
    }

    fn commands(&self) -> Vec<(String, String)> {
        let mut c = vec![("reload".to_owned(), "load the list again".to_owned())];
        match self.kind {
            Kind::News => c.extend([
                (
                    "find <words>".to_owned(),
                    "articles with these words".to_owned(),
                ),
                (
                    "topic <code>".to_owned(),
                    "articles of an IPTC topic".to_owned(),
                ),
                (
                    "entity <name>".to_owned(),
                    "articles naming an entity".to_owned(),
                ),
                (
                    "archived".to_owned(),
                    "list archived articles too, or not".to_owned(),
                ),
                ("all".to_owned(), "clear the filters".to_owned()),
            ]),
            Kind::Entities => c.push((
                "search <name>".to_owned(),
                "entities by name or alias".to_owned(),
            )),
            Kind::Keywords => c.push((
                "add <keyword|regex|topic|entity> <value>".to_owned(),
                "watch for it".to_owned(),
            )),
            _ => {}
        }
        c
    }

    fn run(&mut self, line: &str, pane: &mut PaneCtx<'_>) -> Outcome<Rnews> {
        let line = line.trim();
        let (verb, rest) = line.split_once(' ').unwrap_or((line, ""));
        let rest = rest.trim();
        let some = |s: &str| (!s.is_empty()).then(|| s.to_string());
        match (self.kind, verb) {
            (_, "reload") => self.reload(),
            (Kind::News, "find") => {
                self.paging.query.text = rest.to_string();
                self.reload();
            }
            (Kind::News, "topic") => {
                self.paging.query.topic = some(rest);
                self.reload();
            }
            (Kind::News, "entity") => {
                self.paging.query.entity = some(rest);
                self.reload();
            }
            (Kind::News, "archived") => {
                self.paging.archived = !self.paging.archived;
                self.reload();
            }
            (Kind::News, "all") => {
                let q = &mut self.paging.query;
                q.text.clear();
                q.topic = None;
                q.entity = None;
                self.reload();
            }
            (Kind::Entities, "search" | "find") => {
                self.search = rest.to_string();
                self.slide.close();
                self.reload();
            }
            (Kind::Keywords, "add") => {
                let (kind, value) = rest.split_once(' ').unwrap_or(("keyword", rest));
                let value = value.trim();
                if value.is_empty() {
                    pane.fail("add keyword|regex|topic|entity <value>");
                    return Outcome::Handled;
                }
                let r = self.shared.borrow().client().add_interest(kind, value);
                match r {
                    Ok((_, true)) => pane.say(format!("watching {kind} {value}")),
                    Ok((_, false)) => pane.say(format!("already watching {kind} {value}")),
                    Err(e) => pane.fail(e.to_string()),
                }
                self.reload();
            }
            _ => return Outcome::Ignored,
        }
        if let Some(s) = self.said.take() {
            pane.say(s);
        }
        Outcome::Handled
    }
}
