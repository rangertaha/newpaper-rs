//! newspaperd: crawls news sites on a schedule, stores new articles in the
//! database, and is controlled over gRPC (`proto/newspaperd.proto`).
//!
//! Each site is crawled again after [`Profiles::next_interval`]: sooner
//! when its last crawls found many new articles, later after empty ones.
//! Crawls run on worker threads; the gRPC server only reads and changes
//! the schedule.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use chrono::Utc;
use serde::{Deserialize, Serialize};

use crate::db::{NewCrawlRun, SqliteStore, Store};
use crate::feedback::site_of;
use crate::{Config, Feedback, Profiles, Result, Source, metrics};

/// Generated gRPC code.
#[allow(clippy::all, missing_docs)]
pub mod pb {
    tonic::include_proto!("newspaperd.v1");
}

/// Default address of the gRPC server.
pub const DEFAULT_LISTEN: &str = "127.0.0.1:7171";

/// How the daemon runs.
#[derive(Debug, Clone)]
pub struct Settings {
    pub db: PathBuf,
    /// The sources and their schedule, kept across restarts.
    pub state: PathBuf,
    /// Wait between crawls of a site without history.
    pub interval: Duration,
    pub min_interval: Duration,
    pub max_interval: Duration,
    /// Crawls running at once.
    pub workers: usize,
    /// Most articles downloaded per crawl, unless the source says.
    pub limit: u32,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            db: crate::paths::database(),
            state: crate::paths::daemon_state(),
            interval: Duration::from_secs(3600),
            min_interval: Duration::from_secs(600),
            max_interval: Duration::from_secs(86400),
            workers: 2,
            limit: 50,
        }
    }
}

/// A site to crawl and where its schedule stands.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SourceState {
    pub url: String,
    #[serde(default)]
    pub only_homepage: bool,
    /// 0: the daemon's default.
    #[serde(default)]
    pub limit: u32,
    #[serde(default)]
    pub paused: bool,
    /// Unix seconds, 0 when never.
    #[serde(default)]
    pub last_crawl: i64,
    #[serde(default)]
    pub next_crawl: i64,
    #[serde(default)]
    pub last_found: u64,
    #[serde(default)]
    pub last_new: u64,
    #[serde(default)]
    pub crawls: u64,
    #[serde(default)]
    pub last_error: String,
    #[serde(skip)]
    pub crawling: bool,
}

impl SourceState {
    fn info(&self) -> pb::SourceInfo {
        pb::SourceInfo {
            url: self.url.clone(),
            site: site_of(&self.url),
            paused: self.paused,
            only_homepage: self.only_homepage,
            limit: self.limit,
            last_crawl: self.last_crawl,
            next_crawl: self.next_crawl,
            last_found: self.last_found,
            last_new: self.last_new,
            crawls: self.crawls,
            last_error: self.last_error.clone(),
            crawling: self.crawling,
        }
    }
}

/// What a crawl did.
#[derive(Debug, Clone, Copy, Default)]
pub struct CrawlResult {
    pub found: u64,
    pub new: u64,
    pub errors: u64,
}

struct State {
    sources: BTreeMap<String, SourceState>,
    paused: bool,
    stop: bool,
}

/// The daemon: its sources, schedule, store and crawl workers.
pub struct Daemon {
    pub settings: Settings,
    pub config: Config,
    pub store: Arc<SqliteStore>,
    state: Mutex<State>,
    /// Wakes the scheduler when the schedule changes.
    changed: Condvar,
    jobs: Mutex<Option<mpsc::Sender<String>>>,
    started: i64,
    running: AtomicBool,
}

fn now() -> i64 {
    Utc::now().timestamp()
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl Daemon {
    /// Opens the database and the saved sources. `config.profiles` is where
    /// what is learned goes; it is saved after every crawl.
    pub fn new(settings: Settings, config: Config) -> Result<Arc<Self>> {
        let store = Arc::new(SqliteStore::open(&settings.db)?);
        let sources: BTreeMap<String, SourceState> = match std::fs::read(&settings.state) {
            Ok(b) => {
                let list: Vec<SourceState> = serde_json::from_slice(&b)?;
                list.into_iter().map(|s| (s.url.clone(), s)).collect()
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => BTreeMap::new(),
            Err(e) => return Err(e.into()),
        };
        Ok(Arc::new(Daemon {
            settings,
            config,
            store,
            state: Mutex::new(State {
                sources,
                paused: false,
                stop: false,
            }),
            changed: Condvar::new(),
            jobs: Mutex::new(None),
            started: now(),
            running: AtomicBool::new(false),
        }))
    }

    fn profiles(&self) -> &Profiles {
        &self.config.profiles
    }

    fn save_state(&self, st: &State) {
        let list: Vec<&SourceState> = st.sources.values().collect();
        let write = || -> std::io::Result<()> {
            if let Some(dir) = self
                .settings
                .state
                .parent()
                .filter(|d| !d.as_os_str().is_empty())
            {
                std::fs::create_dir_all(dir)?;
            }
            let tmp = self.settings.state.with_extension("tmp");
            std::fs::write(&tmp, serde_json::to_vec_pretty(&list)?)?;
            std::fs::rename(tmp, &self.settings.state)
        };
        if let Err(e) = write() {
            log::error!("cannot save {}: {e}", self.settings.state.display());
        }
    }

    /// Starts the scheduler and the crawl workers.
    pub fn start(self: &Arc<Self>) {
        if self.running.swap(true, Ordering::SeqCst) {
            return;
        }
        let (tx, rx) = mpsc::channel::<String>();
        *lock(&self.jobs) = Some(tx);
        let rx = Arc::new(Mutex::new(rx));
        for i in 0..self.settings.workers.max(1) {
            let d = Arc::clone(self);
            let rx = Arc::clone(&rx);
            std::thread::Builder::new()
                .name(format!("crawl-{i}"))
                .spawn(move || {
                    loop {
                        let job = lock(&rx).recv();
                        match job {
                            Ok(url) => d.run_crawl(&url),
                            Err(_) => break,
                        }
                    }
                })
                .expect("crawl thread");
        }
        let d = Arc::clone(self);
        std::thread::Builder::new()
            .name("scheduler".into())
            .spawn(move || d.schedule_loop())
            .expect("scheduler thread");
    }

    /// Stops scheduling; running crawls finish.
    pub fn stop(&self) {
        let mut st = lock(&self.state);
        st.stop = true;
        self.save_state(&st);
        self.changed.notify_all();
        lock(&self.jobs).take();
    }

    fn schedule_loop(&self) {
        let mut st = lock(&self.state);
        loop {
            if st.stop {
                return;
            }
            let t = now();
            let mut due = Vec::new();
            let mut next = t + 60;
            if !st.paused {
                for s in st.sources.values_mut() {
                    if s.paused || s.crawling {
                        continue;
                    }
                    if s.next_crawl <= t {
                        s.crawling = true;
                        due.push(s.url.clone());
                    } else {
                        next = next.min(s.next_crawl);
                    }
                }
            }
            if !due.is_empty()
                && let Some(tx) = lock(&self.jobs).as_ref()
            {
                for u in due {
                    let _ = tx.send(u);
                }
            }
            let wait = Duration::from_secs((next - t).clamp(1, 60) as u64);
            st = self
                .changed
                .wait_timeout(st, wait)
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
    }

    fn run_crawl(&self, url: &str) {
        let spec = match lock(&self.state).sources.get(url) {
            Some(s) => s.clone(),
            None => return,
        };
        log::info!("crawling {url}");
        let started = Utc::now();
        let before = metrics::snapshot();
        let res = self.crawl(&spec);
        let finished = Utc::now();
        let site = site_of(url);
        let (r, err) = match res {
            Ok(r) => (r, String::new()),
            Err(e) => {
                log::warn!("crawl of {url} failed: {e}");
                metrics::incr("daemon.crawl_errors");
                (
                    CrawlResult {
                        errors: 1,
                        ..Default::default()
                    },
                    e.to_string(),
                )
            }
        };
        let after = metrics::snapshot();
        let delta: BTreeMap<&String, u64> = after
            .counters
            .iter()
            .map(|(k, v)| (k, v.saturating_sub(before.counter(k))))
            .filter(|(_, v)| *v > 0)
            .collect();
        let run = NewCrawlRun {
            site: site.clone(),
            started_at: started,
            finished_at: finished,
            found: r.found as i64,
            new_articles: r.new as i64,
            errors: r.errors as i64,
            metrics: serde_json::json!({"url": url, "counters": delta, "error": err}),
        };
        if let Err(e) = self.store.record_crawl(&run) {
            log::error!("cannot record the crawl of {url}: {e}");
        }
        if let Err(e) = self.profiles().save() {
            log::error!("cannot save the profiles: {e}");
        }
        let s = &self.settings;
        let wait = self
            .profiles()
            .next_interval(&site, s.interval, s.min_interval, s.max_interval);
        let mut st = lock(&self.state);
        if let Some(src) = st.sources.get_mut(url) {
            src.crawling = false;
            src.crawls += 1;
            src.last_crawl = started.timestamp();
            src.last_found = r.found;
            src.last_new = r.new;
            src.last_error = err;
            src.next_crawl = now() + wait.as_secs() as i64;
            log::info!(
                "{url}: {} found, {} new; next crawl in {}s",
                r.found,
                r.new,
                wait.as_secs()
            );
        }
        self.save_state(&st);
        self.changed.notify_all();
    }

    /// Crawls one source and stores the articles not stored yet. The
    /// database, not the URL memo, says what was seen before.
    pub fn crawl(&self, spec: &SourceState) -> Result<CrawlResult> {
        let _t = metrics::Timer::new("daemon.crawl");
        let mut c = self.config.clone();
        c.memorize_articles = false;
        let mut src = Source::new(&spec.url, c)?;
        src.build(None, spec.only_homepage, false)?;
        let found = src.size() as u64;
        let mut fresh = Vec::new();
        for a in std::mem::take(&mut src.articles) {
            if self.store.get_by_url(&a.url)?.is_none() {
                fresh.push(a);
            }
        }
        metrics::add("daemon.articles_known", found - fresh.len() as u64);
        let limit = if spec.limit > 0 {
            spec.limit
        } else {
            self.settings.limit
        } as usize;
        fresh.truncate(limit);
        src.articles = fresh;
        src.download_articles();
        src.parse_articles();
        let mut r = CrawlResult {
            found,
            ..Default::default()
        };
        for a in src.articles.iter_mut().filter(|a| a.is_parsed) {
            if let Err(e) = a.nlp() {
                log::debug!("nlp of {} failed: {e}", a.url);
            }
            match self.store.save(a) {
                Ok(_) => r.new += 1,
                Err(e) => {
                    r.errors += 1;
                    log::warn!("cannot store {}: {e}", a.url);
                }
            }
        }
        metrics::add("daemon.articles_new", r.new);
        Ok(r)
    }

    pub fn add_source(&self, url: &str, only_homepage: bool, limit: u32) -> Result<SourceState> {
        let url = crate::urls::prepare_url(url, None);
        if !url.starts_with("http") {
            return Err(crate::Error::Url(format!("not a web address: {url}")));
        }
        let mut st = lock(&self.state);
        let s = st
            .sources
            .entry(url.clone())
            .or_insert_with(|| SourceState {
                url: url.clone(),
                ..Default::default()
            });
        s.only_homepage = only_homepage;
        s.limit = limit;
        let out = s.clone();
        self.save_state(&st);
        self.changed.notify_all();
        Ok(out)
    }

    /// Adds a source with default settings unless it is there already, so
    /// settings changed with [`Daemon::add_source`] survive restarts.
    pub fn ensure_source(&self, url: &str) -> Result<()> {
        let key = crate::urls::prepare_url(url, None);
        if lock(&self.state).sources.contains_key(&key) {
            return Ok(());
        }
        self.add_source(url, false, 0).map(|_| ())
    }

    pub fn remove_source(&self, url: &str) -> bool {
        let mut st = lock(&self.state);
        let removed = st.sources.remove(url).is_some()
            || st
                .sources
                .remove(&crate::urls::prepare_url(url, None))
                .is_some();
        self.save_state(&st);
        removed
    }

    /// Makes sources due now; all of them when `url` is empty.
    pub fn crawl_now(&self, url: &str) -> Vec<String> {
        let mut st = lock(&self.state);
        let mut queued = Vec::new();
        for s in st.sources.values_mut() {
            if url.is_empty() || s.url == url || site_of(&s.url) == url {
                s.next_crawl = 0;
                s.paused = false;
                queued.push(s.url.clone());
            }
        }
        st.paused = false;
        self.changed.notify_all();
        queued
    }

    /// Pauses (or resumes) one source, or the whole daemon when `url` is empty.
    pub fn set_paused(&self, url: &str, paused: bool) {
        let mut st = lock(&self.state);
        if url.is_empty() {
            st.paused = paused;
        } else {
            for s in st.sources.values_mut() {
                if s.url == url || site_of(&s.url) == url {
                    s.paused = paused;
                }
            }
        }
        self.save_state(&st);
        self.changed.notify_all();
    }

    pub fn status(&self) -> pb::StatusReply {
        let articles = self.store.stats().map(|s| s.articles).unwrap_or(0);
        let st = lock(&self.state);
        pb::StatusReply {
            version: env!("CARGO_PKG_VERSION").into(),
            started: self.started,
            paused: st.paused,
            db: self.settings.db.display().to_string(),
            articles,
            sources: st.sources.values().map(SourceState::info).collect(),
        }
    }
}

/// Refuses addresses other machines could reach: the interface has no
/// authentication, so it serves local clients only.
pub fn check_listen(addr: &std::net::SocketAddr) -> std::result::Result<(), String> {
    if addr.ip().is_loopback() {
        Ok(())
    } else {
        Err(format!(
            "cannot listen on {addr}: the gRPC interface has no authentication and listens on \
             loopback addresses only (127.0.0.1 or [::1])"
        ))
    }
}

/// Most articles one list returns.
pub const MAX_LIST: u64 = 1000;

/// A stored article as a gRPC message; `with_text` false leaves the text out.
pub fn article_message(m: &crate::db::StoredArticle, with_text: bool) -> pb::Article {
    pb::Article {
        id: m.id,
        url: m.url.clone(),
        site: m.site.clone(),
        title: m.title.clone(),
        description: m.description.clone(),
        authors: m
            .authors
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|v| v.as_str().map(String::from))
                    .collect()
            })
            .unwrap_or_default(),
        publish_date: m.publish_date.clone().unwrap_or_default(),
        kind: m.kind.clone(),
        review_status: m.review_status.clone(),
        article_score: m.article_score,
        summary: m.summary.clone(),
        text: if with_text {
            m.text.clone()
        } else {
            String::new()
        },
        top_image: m.top_image.clone(),
        language: m.language.clone(),
        words: m.text.split_whitespace().count() as u32,
        updated_at: m.updated_at.timestamp(),
    }
}

/// A review message as [`Feedback`], checked.
pub fn review_feedback(r: pb::Review) -> std::result::Result<Feedback, String> {
    if r.url.is_empty() {
        return Err("the review needs the article's URL".into());
    }
    let kind = if r.kind.is_empty() {
        None
    } else {
        Some(r.kind.parse::<crate::PageKind>()?)
    };
    let rating = match r.rating {
        0 => None,
        n @ 1..=5 => Some(n as u8),
        n => return Err(format!("rating {n}: give 1 to 5")),
    };
    let mut fb = Feedback {
        url: r.url,
        source: if r.source.is_empty() {
            "client:grpc".into()
        } else {
            r.source
        },
        is_article: r.is_article.or(kind.map(|k| k == crate::PageKind::Article)),
        kind,
        rating,
        note: r.note,
        corrections: r.corrections.into_iter().collect(),
        selectors: r.selectors.into_iter().collect(),
        ..Default::default()
    };
    fb.cleaning.remove_selectors = r.remove_selectors;
    for p in r.strip_patterns {
        fb.cleaning
            .strip_patterns
            .entry(p.field)
            .or_default()
            .push(p.pattern);
    }
    Ok(fb)
}

impl Daemon {
    fn list_articles(&self, r: pb::ListArticlesRequest) -> Result<pb::ListArticlesReply> {
        let some = |s: String| (!s.is_empty()).then_some(s);
        let q = crate::db::Query {
            text: r.text,
            site: some(r.site),
            kind: some(r.kind),
            review_status: some(r.review_status),
            limit: Some(if r.limit == 0 {
                50
            } else {
                r.limit.min(MAX_LIST)
            }),
            offset: Some(r.offset),
        };
        let articles = self
            .store
            .search(&q)?
            .iter()
            .map(|m| article_message(m, false))
            .collect();
        Ok(pb::ListArticlesReply { articles })
    }

    fn review_queue(&self, r: pb::ReviewQueueRequest) -> Result<pb::ListArticlesReply> {
        let limit = if r.limit == 0 {
            50
        } else {
            r.limit.min(MAX_LIST)
        };
        let articles = self
            .store
            .review_queue(r.offset + limit)?
            .iter()
            .skip(r.offset as usize)
            .map(|m| article_message(m, false))
            .collect();
        Ok(pb::ListArticlesReply { articles })
    }

    fn get_article(&self, r: pb::GetArticleRequest) -> Result<Option<pb::Article>> {
        let m = if r.id != 0 {
            self.store.get(r.id)?
        } else {
            self.store.get_by_url(&r.url)?
        };
        Ok(m.map(|m| article_message(&m, true)))
    }

    fn submit_review(&self, fb: Feedback) -> Result<pb::ReviewReply> {
        let r = crate::db::submit(self.store.as_ref(), &self.config, &fb)?;
        if let Err(e) = self.profiles().save() {
            log::error!("cannot save the profiles: {e}");
        }
        let article = self
            .store
            .get_by_url(&fb.url)?
            .map(|m| article_message(&m, true));
        let mut reply = pb::ReviewReply {
            article,
            revisions: r.review.revisions,
            ..Default::default()
        };
        if let Some(l) = r.learned {
            reply.wrong_fields = l
                .accuracy
                .into_iter()
                .filter(|(_, ok)| !ok)
                .map(|(f, _)| f)
                .collect();
            reply.learned_selectors = l.learned_selectors.into_iter().collect();
            reply.trained_classifier = l.trained_classifier;
        }
        Ok(reply)
    }
}

/// The gRPC service.
pub struct Service(pub Arc<Daemon>);

impl Service {
    /// Runs `f` on the daemon on a blocking thread: the database and the
    /// parser must not hold up the server.
    async fn blocking<T: Send + 'static>(
        &self,
        f: impl FnOnce(&Daemon) -> Result<T> + Send + 'static,
    ) -> std::result::Result<T, tonic::Status> {
        let d = Arc::clone(&self.0);
        tokio::task::spawn_blocking(move || f(&d))
            .await
            .map_err(|e| tonic::Status::internal(e.to_string()))?
            .map_err(|e| tonic::Status::internal(e.to_string()))
    }
}

type Reply<T> = std::result::Result<tonic::Response<T>, tonic::Status>;

#[tonic::async_trait]
impl pb::newspaperd_server::Newspaperd for Service {
    async fn status(&self, _: tonic::Request<pb::StatusRequest>) -> Reply<pb::StatusReply> {
        Ok(tonic::Response::new(self.0.status()))
    }

    async fn add_source(&self, r: tonic::Request<pb::AddSourceRequest>) -> Reply<pb::SourceInfo> {
        let r = r.into_inner();
        self.0
            .add_source(&r.url, r.only_homepage, r.limit)
            .map(|s| tonic::Response::new(s.info()))
            .map_err(|e| tonic::Status::invalid_argument(e.to_string()))
    }

    async fn remove_source(
        &self,
        r: tonic::Request<pb::RemoveSourceRequest>,
    ) -> Reply<pb::RemoveSourceReply> {
        let removed = self.0.remove_source(&r.into_inner().url);
        Ok(tonic::Response::new(pb::RemoveSourceReply { removed }))
    }

    async fn crawl_now(&self, r: tonic::Request<pb::CrawlNowRequest>) -> Reply<pb::CrawlNowReply> {
        let queued = self.0.crawl_now(&r.into_inner().url);
        Ok(tonic::Response::new(pb::CrawlNowReply { queued }))
    }

    async fn pause(&self, r: tonic::Request<pb::PauseRequest>) -> Reply<pb::StatusReply> {
        self.0.set_paused(&r.into_inner().url, true);
        Ok(tonic::Response::new(self.0.status()))
    }

    async fn resume(&self, r: tonic::Request<pb::PauseRequest>) -> Reply<pb::StatusReply> {
        self.0.set_paused(&r.into_inner().url, false);
        Ok(tonic::Response::new(self.0.status()))
    }

    async fn metrics(&self, r: tonic::Request<pb::MetricsRequest>) -> Reply<pb::MetricsReply> {
        let text = if r.into_inner().prometheus {
            metrics::prometheus()
        } else {
            metrics::report(&metrics::snapshot())
        };
        Ok(tonic::Response::new(pb::MetricsReply { text }))
    }

    async fn list_articles(
        &self,
        r: tonic::Request<pb::ListArticlesRequest>,
    ) -> Reply<pb::ListArticlesReply> {
        let r = r.into_inner();
        self.blocking(move |d| d.list_articles(r))
            .await
            .map(tonic::Response::new)
    }

    async fn review_queue(
        &self,
        r: tonic::Request<pb::ReviewQueueRequest>,
    ) -> Reply<pb::ListArticlesReply> {
        let r = r.into_inner();
        self.blocking(move |d| d.review_queue(r))
            .await
            .map(tonic::Response::new)
    }

    async fn get_article(&self, r: tonic::Request<pb::GetArticleRequest>) -> Reply<pb::Article> {
        let r = r.into_inner();
        let what = if r.id != 0 {
            format!("article {}", r.id)
        } else {
            r.url.clone()
        };
        match self.blocking(move |d| d.get_article(r)).await? {
            Some(a) => Ok(tonic::Response::new(a)),
            None => Err(tonic::Status::not_found(format!("{what} is not stored"))),
        }
    }

    async fn submit_review(&self, r: tonic::Request<pb::Review>) -> Reply<pb::ReviewReply> {
        let fb = review_feedback(r.into_inner()).map_err(tonic::Status::invalid_argument)?;
        self.blocking(move |d| d.submit_review(fb))
            .await
            .map(tonic::Response::new)
    }
}

/// Serves gRPC on `addr` until `shutdown` completes, then stops the daemon.
pub async fn serve(
    daemon: Arc<Daemon>,
    addr: std::net::SocketAddr,
    shutdown: impl std::future::Future<Output = ()>,
) -> std::result::Result<(), tonic::transport::Error> {
    daemon.start();
    let res = tonic::transport::Server::builder()
        .add_service(pb::newspaperd_server::NewspaperdServer::new(Service(
            Arc::clone(&daemon),
        )))
        .serve_with_shutdown(addr, shutdown)
        .await;
    daemon.stop();
    res
}

/// A daemon served on a thread of its own; dropping it stops both.
pub struct Background {
    /// The address it listens on.
    pub addr: std::net::SocketAddr,
    stop: Option<tokio::sync::oneshot::Sender<()>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl std::fmt::Debug for Background {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Background")
            .field("addr", &self.addr)
            .finish()
    }
}

/// Serves `daemon` on `addr` (port 0 for a free one) in the background,
/// for programs that embed it. Returns once it accepts connections.
pub fn serve_background(daemon: Arc<Daemon>, addr: std::net::SocketAddr) -> Result<Background> {
    check_listen(&addr).map_err(crate::Error::Daemon)?;
    let listener = std::net::TcpListener::bind(addr)?;
    let addr = listener.local_addr()?;
    listener.set_nonblocking(true)?;
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let (ready_tx, ready) = mpsc::channel();
    let thread = std::thread::Builder::new()
        .name("newspaperd-grpc".into())
        .spawn(move || {
            let rt = match tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()
            {
                Ok(rt) => rt,
                Err(e) => {
                    let _ = ready_tx.send(Err(e.to_string()));
                    return;
                }
            };
            rt.block_on(async move {
                let listener = match tokio::net::TcpListener::from_std(listener) {
                    Ok(l) => l,
                    Err(e) => {
                        let _ = ready_tx.send(Err(e.to_string()));
                        return;
                    }
                };
                let _ = ready_tx.send(Ok(()));
                daemon.start();
                let res = tonic::transport::Server::builder()
                    .add_service(pb::newspaperd_server::NewspaperdServer::new(Service(
                        Arc::clone(&daemon),
                    )))
                    .serve_with_incoming_shutdown(
                        tokio_stream::wrappers::TcpListenerStream::new(listener),
                        async {
                            let _ = stopped.await;
                        },
                    )
                    .await;
                daemon.stop();
                if let Err(e) = res {
                    log::error!("gRPC server: {e}");
                }
            });
        })?;
    ready
        .recv()
        .map_err(|e| crate::Error::Daemon(e.to_string()))?
        .map_err(crate::Error::Daemon)?;
    Ok(Background {
        addr,
        stop: Some(stop),
        thread: Some(thread),
    })
}

impl Drop for Background {
    fn drop(&mut self) {
        if let Some(s) = self.stop.take() {
            let _ = s.send(());
        }
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn daemon(dir: &std::path::Path) -> Arc<Daemon> {
        let settings = Settings {
            db: dir.join("a.db"),
            state: dir.join("sources.json"),
            ..Default::default()
        };
        let mut c = Config::default();
        c.profiles = Profiles::new();
        Daemon::new(settings, c).unwrap()
    }

    #[test]
    fn sources_persist() {
        let dir = std::env::temp_dir().join(format!("newspaperd-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let d = daemon(&dir);
        d.add_source("https://example.com", true, 5).unwrap();
        d.ensure_source("https://example.com").unwrap();
        assert!(
            d.status().sources.iter().any(|s| s.limit == 5),
            "ensure_source keeps settings"
        );
        assert!(
            d.add_source("not a url at all", false, 0).is_err() || d.status().sources.len() == 2
        );
        d.set_paused("example.com", true);
        assert_eq!(d.crawl_now("example.com").len(), 1, "crawl now unpauses");
        let st = d.status();
        assert!(
            st.sources
                .iter()
                .any(|s| s.url.starts_with("https://example.com")
                    && s.limit == 5
                    && s.next_crawl == 0)
        );
        drop(d);
        let d = daemon(&dir);
        assert!(
            d.status()
                .sources
                .iter()
                .any(|s| s.url.starts_with("https://example.com"))
        );
        assert!(d.remove_source("https://example.com") || d.remove_source("https://example.com/"));
        assert!(
            d.status()
                .sources
                .iter()
                .all(|s| !s.url.starts_with("https://example.com"))
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
