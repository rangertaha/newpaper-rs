//! `rnews tui`: the articles, entities, topics, watches, sources and
//! numbers of newspaperd in the terminal, through [`newspaper::client`].
//!
//! Built on ctm: each tab (NEWS, ENTITIES, TOPICS, KEYWORDS, SOURCES,
//! STATS) is a pane of a tabbed layout, ctm's command line (`:`) and status
//! bar below them. Lists are ctm tables, with their row actions (`a`) and
//! menu (`m`: hide, move and sort columns). Enter on a row slides a pane in
//! from the right with what it is: an article's text with its topics and
//! entities, an entity's or a topic's articles.

mod slide;
mod tabs;
#[cfg(all(test, feature = "daemon"))]
mod tests;

use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap};
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Instant;

use ctm::{Components, Config, Effect, Manager};
use ctm_app::{Application, Flow};
use newspaper::client::{Client, Pool};
use newspaper::config_file::ServerEntry;
use serde::{Deserialize, Serialize};

type Res<T> = Result<T, Box<dyn std::error::Error>>;

/// Rows fetched from a server at a time.
const PAGE: u64 = 100;

/// The tabs: their component's name and title, in order.
const TABS: [(&str, &str); 6] = [
    ("news", "NEWS"),
    ("entities", "ENTITIES"),
    ("topics", "TOPICS"),
    ("keywords", "KEYWORDS"),
    ("sources", "SOURCES"),
    ("statistics", "STATS"),
];

/// ctm's config: the bar (status and command line) along the bottom.
const CONFIG: &str = "bar {\n    position bottom\n}\n";

/// What is said over the status bar.
const HINT: &str =
    "Tab/gt next tab · Enter open · a actions · m columns · / find · : command · q quit";

/// What a tab asks of the application.
#[derive(Debug)]
pub enum Msg {
    /// Go from tab `from` to tab `to` (indexes in [`TABS`]).
    Goto { from: usize, to: usize },
}

/// The application's type, for ctm.
pub struct Rnews;

impl ctm::App for Rnews {
    type Msg = Msg;
}

/// Articles read and archived, by server URL: the reader's own, kept on
/// this machine (a server is shared by its users).
#[derive(Debug, Default, Serialize, Deserialize)]
struct Marks {
    #[serde(default)]
    servers: HashMap<String, Seen>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct Seen {
    #[serde(default)]
    read: BTreeSet<i64>,
    #[serde(default)]
    archived: BTreeSet<i64>,
}

/// What every tab shares: the servers and the reader's marks.
pub(crate) struct Shared {
    pool: Pool,
    servers: Vec<ServerEntry>,
    /// The server shown, or `None` for all of them (NEWS merges them; the
    /// other tabs show the first).
    view: Option<usize>,
    /// Who reviews, stored with each review.
    #[allow(dead_code)]
    source: String,
    page: u64,
    marks: Marks,
    /// Where the marks are kept; `None` keeps them in memory only.
    marks_path: Option<PathBuf>,
    /// Bumped when the server shown changes: tabs load again.
    generation: u64,
}

impl Shared {
    /// The server the single-server tabs use.
    fn server(&self) -> usize {
        self.view.unwrap_or(0)
    }

    fn client(&self) -> &Client {
        self.pool.client(self.server())
    }

    /// The name of what is shown: a server, or all of them.
    fn view_name(&self) -> String {
        match self.view {
            Some(i) => self.pool.client(i).name().to_string(),
            None => "all servers".into(),
        }
    }

    fn seen(&mut self, server: usize) -> &mut Seen {
        let url = self.pool.client(server).url().to_string();
        self.marks.servers.entry(url).or_default()
    }

    fn is_read(&self, server: usize, id: i64) -> bool {
        let url = self.pool.client(server).url();
        self.marks
            .servers
            .get(url)
            .is_some_and(|s| s.read.contains(&id))
    }

    fn is_archived(&self, server: usize, id: i64) -> bool {
        let url = self.pool.client(server).url();
        self.marks
            .servers
            .get(url)
            .is_some_and(|s| s.archived.contains(&id))
    }

    /// Marks an article read (or not), and keeps the marks.
    fn mark_read(&mut self, server: usize, id: i64, read: bool) {
        let seen = self.seen(server);
        if read {
            seen.read.insert(id);
        } else {
            seen.read.remove(&id);
        }
        self.keep_marks();
    }

    fn mark_archived(&mut self, server: usize, id: i64) {
        self.seen(server).archived.insert(id);
        self.keep_marks();
    }

    fn keep_marks(&self) {
        let Some(path) = &self.marks_path else { return };
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        if let Ok(text) = serde_json::to_string(&self.marks) {
            let _ = std::fs::write(path, text);
        }
    }

    /// Shows server `name`, or `all`; why not, when there is none.
    fn use_server(&mut self, name: &str) -> Result<String, String> {
        let view = if name == "all" {
            None
        } else {
            match self.servers.iter().position(|s| s.name == name) {
                Some(i) => Some(i),
                None => {
                    let names: Vec<&str> = self.servers.iter().map(|s| s.name.as_str()).collect();
                    return Err(format!(
                        "no server {name}; servers: {}, all",
                        names.join(", ")
                    ));
                }
            }
        };
        self.view = view;
        self.generation += 1;
        Ok(format!("showing {}", self.view_name()))
    }
}

type Share = Rc<RefCell<Shared>>;

/// The tabs, made by name.
struct Registry {
    shared: Share,
}

impl Components<Rnews> for Registry {
    fn names(&self) -> Vec<String> {
        TABS.iter().map(|(name, _)| (*name).to_owned()).collect()
    }

    fn default_name(&self) -> String {
        TABS[0].0.to_owned()
    }

    fn commands(&self) -> Vec<String> {
        vec!["server".to_owned(), "quit".to_owned()]
    }

    /// Every tab takes its keys as typed (INPUT): its table's keys, then
    /// ctm's (`:`) for those it leaves.
    fn typed_in(&self, _name: &str) -> bool {
        true
    }

    fn title(&self, name: &str) -> Option<String> {
        TABS.iter()
            .find(|(n, _)| *n == name)
            .map(|(_, title)| (*title).to_owned())
    }

    fn create(
        &mut self,
        name: &str,
        _saved: Option<&serde_json::Value>,
    ) -> Option<Box<dyn ctm::Component<Rnews>>> {
        tabs::make(name, Rc::clone(&self.shared))
    }
}

/// The interface: ctm's manager over the tabs.
pub struct App {
    manager: Manager<Rnews>,
    shared: Share,
    exiting: bool,
    hint: String,
}

impl App {
    /// The interface on `servers`: one of them, or all with `start` `None`.
    pub fn new(servers: Vec<ServerEntry>, start: Option<usize>, source: String) -> Res<Self> {
        let marks = newspaper::paths::data_dir().join("tui.json");
        Self::build(servers, start, source, PAGE, Some(marks))
    }

    fn build(
        servers: Vec<ServerEntry>,
        start: Option<usize>,
        source: String,
        page: u64,
        marks_path: Option<PathBuf>,
    ) -> Res<Self> {
        let pool = Pool::new(&servers)?;
        let view = match start {
            Some(i) => Some(i.min(servers.len() - 1)),
            None if servers.len() > 1 => None,
            None => Some(0),
        };
        let marks = marks_path
            .as_ref()
            .and_then(|p| std::fs::read_to_string(p).ok())
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_default();
        let shared = Rc::new(RefCell::new(Shared {
            pool,
            servers,
            view,
            source,
            page,
            marks,
            marks_path,
            generation: 0,
        }));
        let registry = Registry {
            shared: Rc::clone(&shared),
        };
        let config = Config::parse(CONFIG).unwrap_or_default();
        let mut manager = Manager::new(config, Box::new(registry));
        for (name, _) in TABS {
            manager
                .command(&format!("open {name}"))
                .map_err(|e| format!("open {name}: {e}"))?;
        }
        manager
            .command("layout tabbed")
            .map_err(|e| format!("layout: {e}"))?;
        // The first tab shown: the last one opened has the focus.
        let _ = manager.command("tab next");
        // Keys go to the tab's table first (INPUT), ctm's after.
        let _ = manager.command("mode input");
        let hint = format!("{} · {HINT}", shared.borrow().view_name());
        Ok(App {
            manager,
            shared,
            exiting: false,
            hint,
        })
    }

    /// Back to the tab's own keys once ctm is done (a tab gone to, a
    /// command run, which end INPUT): ctm's COMMAND keys would take the
    /// table's.
    fn typing(&mut self) {
        if !self.exiting && !self.manager.overlay_open() && self.manager.mode() == "default" {
            let _ = self.manager.command("mode input");
        }
    }

    /// Runs a host command (`:server`, `:quit`).
    fn host(&mut self, line: &str) {
        let mut words = line.split_whitespace();
        match words.next() {
            Some("quit") => self.exiting = true,
            Some("server") => {
                let said = match words.next() {
                    Some(name) => {
                        let r = self.shared.borrow_mut().use_server(name);
                        r.unwrap_or_else(|e| e)
                    }
                    None => {
                        let s = self.shared.borrow();
                        let names: Vec<&str> = s.servers.iter().map(|s| s.name.as_str()).collect();
                        format!("{} · servers: {}, all", s.view_name(), names.join(", "))
                    }
                };
                self.hint = format!("{said} · {HINT}");
            }
            _ => {}
        }
    }
}

impl Application for App {
    type App = Rnews;

    fn manager(&mut self) -> &mut Manager<Rnews> {
        &mut self.manager
    }

    fn event(&mut self, event: ctm::Event, _now: Instant) -> Flow {
        self.typing();
        for effect in self.manager.update(event) {
            match effect {
                Effect::Exit => self.exiting = true,
                Effect::Host(line) => self.host(&line),
                Effect::Send(Msg::Goto { from, to }) => {
                    let n = TABS.len();
                    for _ in 0..(to + n - from) % n {
                        let _ = self.manager.command("tab next");
                    }
                }
                _ => {}
            }
        }
        self.typing();
        if self.exiting {
            Flow::Exit
        } else {
            Flow::Continue
        }
    }

    fn exiting(&self) -> bool {
        self.exiting
    }

    fn exit(&mut self) {
        self.exiting = true;
    }

    fn notice(&self) -> Option<&str> {
        Some(&self.hint)
    }
}

/// Runs the interface on the terminal until the reader leaves.
pub fn run(servers: Vec<ServerEntry>, start: Option<usize>, source: String) -> Res<()> {
    let mut app = App::new(servers, start, source)?;
    ctm_app::run(&mut app).map_err(|e| format!("{e:?}"))?;
    Ok(())
}
