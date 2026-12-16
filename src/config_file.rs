//! Configuration files.
//!
//! The client (`rnews`) and the service (`newspaperd`) have files of
//! their own, both created with a commented template on first run:
//!
//! - the client reads `/etc/newspaper/config.toml`, then the user's
//!   `~/.config/newspaper/config.toml` ([`TEMPLATE`]): the servers it
//!   connects to (`[[servers]]`) and how it downloads and extracts;
//! - the service reads `newspaperd.toml` in its configuration directory,
//!   `/etc/newspaper` under systemd or `~/.config/newspaper` for a user
//!   ([`DAEMON_TEMPLATE`]): `[daemon]`, `[notifications]`, `[watch]` and how it
//!   downloads, extracts, learns and stores.
//!
//! Environment variables and command line flags override the files;
//! `--config FILE` reads that one file instead. Every key is optional;
//! unknown keys, and sections of the other program, are errors, so a typo
//! does not go unnoticed.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::{Config, Error, Result};

/// A commented template of the client's settings.
pub const TEMPLATE: &str = include_str!("../resources/config.toml");

/// A commented template of the service's settings.
pub const DAEMON_TEMPLATE: &str = include_str!("../resources/newspaperd.toml");

macro_rules! section {
    ($(#[$m:meta])* $name:ident { $($(#[$fm:meta])* $f:ident : $t:ty),* $(,)? }) => {
        $(#[$m])*
        #[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
        #[serde(deny_unknown_fields)]
        pub struct $name {
            $($(#[$fm])* #[serde(default, skip_serializing_if = "Option::is_none")] pub $f: Option<$t>,)*
        }
        impl $name {
            /// Values of `other` replace those of `self`.
            pub fn merge(&mut self, other: $name) {
                $(if other.$f.is_some() { self.$f = other.$f; })*
            }
        }
    };
}

section!(
    /// `[http]`: downloading.
    Http {
        /// User-Agent header.
        user_agent: String,
        /// Seconds to wait for a response.
        request_timeout: u64,
        /// Proxy URL for HTTP and HTTPS.
        proxy: String,
        /// PEM file of certificate authorities to trust besides the usual ones.
        ca_certificate: String,
        /// Least milliseconds between two requests to one host.
        host_delay_ms: u64,
        /// Most requests open at once to one site; 0 for no limit.
        max_per_site: usize,
        /// Random share of the wait between requests to one host (0 to 1).
        host_delay_jitter: f64,
        verify_ssl: bool,
        honor_robots_txt: bool,
        allow_private_hosts: bool,
        follow_meta_refresh: bool,
        /// Parallel downloads.
        threads: usize,
        /// Extra request headers.
        headers: BTreeMap<String, String>,
        cookies: BTreeMap<String, String>,
        /// Keep downloaded pages in the cache directory (default true).
        cache: bool,
        /// Seconds a cached page is used without asking the site (default
        /// 0: always ask, and use the copy when it has not changed).
        cache_ttl: u64,
        /// Most megabytes the cache keeps (default 1024).
        cache_max_mb: u64,
    }
);

section!(
    /// `[extract]`: parsing.
    Extract {
        /// Language code; detected from the page when not set.
        language: String,
        /// Download images to find the top image.
        fetch_images: bool,
        /// Keywords and summary.
        nlp: bool,
        max_keywords: usize,
        max_summary_sentences: usize,
        min_word_count: usize,
        min_sentence_count: usize,
        /// Use the trained block model next to the heuristic.
        block_model: bool,
    }
);

section!(
    /// `[learning]`: per site profiles and the article classifier.
    Learning {
        enabled: bool,
        /// File of the profiles; default `$XDG_DATA_HOME/newspaper/profiles.json`.
        profiles: PathBuf,
    }
);

section!(
    /// `[storage]`: the article database.
    Storage {
        /// SQLite file; default `$XDG_DATA_HOME/newspaper/articles.db`.
        database: PathBuf,
    }
);

section!(
    /// `[daemon]`: newspaperd.
    Daemon {
        /// Address of the gRPC API, for clients on this machine: a loopback
        /// address.
        listen: String,
        /// Address of the HTTP/JSON API for remote clients; off when unset.
        public: String,
        /// Minutes between crawls of a site without history.
        interval: u64,
        min_interval: u64,
        max_interval: u64,
        /// Crawls running at once.
        workers: usize,
        /// Downloads running at once across all sites (the URL frontier);
        /// 0 turns the frontier off.
        fetchers: usize,
        /// Longest wait, in hours, between tries of a site or feed that is
        /// down; it is never dropped.
        down_retry_max_hours: u64,
        /// Days extracted articles are kept (default 90); 0: for ever.
        article_ttl_days: u64,
        /// Most articles downloaded per crawl.
        limit: u32,
        /// Minutes before a feed found while crawling is read again, and
        /// the bounds of each feed's adaptive interval.
        feed_interval: u64,
        feed_min_interval: u64,
        feed_max_interval: u64,
        /// File of the sources and their schedule.
        state: PathBuf,
        /// Sites added on start, besides those added with `rnews daemon add`.
        sources: Vec<String>,
    }
);

section!(
    /// `[load]`: how much work newspaperd takes on, from the machine's free
    /// memory and load, read every two seconds.
    Load {
        /// Memory to keep free, MB: 0 (default) for the larger of 1536 MB
        /// and a tenth of the memory; -1 for none. Under it the work
        /// halves at each reading; under half of it, new work pauses.
        min_free_memory_mb: i64,
        /// Highest one-minute load per core (default 1.5); -1 for none.
        max_load_per_core: f64,
        /// With room to spare and work waiting, the work grows up to this
        /// many times the configured workers and fetchers (default 4).
        max_scale: f64,
    }
);

section!(
    /// `[tracing]`: per-article traces of newspaperd, each stage timed
    /// (queue wait, throttle, fetch, extract, enrich, match, save).
    Tracing {
        /// Share of articles traced, 0 to 1 (default 0.01); errors are
        /// always kept.
        sample: f64,
        /// File the spans are appended to as JSON lines; default
        /// `spans.jsonl` next to the daemon's state file.
        file: PathBuf,
        /// An OpenTelemetry collector (OTLP/HTTP), e.g.
        /// `http://localhost:4318`; spans are also sent there.
        endpoint: String,
    }
);

section!(
    /// `[notifications]`: desktop notifications of newspaperd, sent only
    /// for new articles that match `[watch]`.
    Notifications {
        enabled: bool,
        /// Command run instead of `notify-send`, by `sh -c`, with the
        /// notification in `NEWSPAPER_TITLE`, `NEWSPAPER_BODY`,
        /// `NEWSPAPER_SOURCE`, `NEWSPAPER_MATCHES` (the rules matched) and
        /// `NEWSPAPER_URLS` (one per line).
        command: String,
    }
);

section!(
    /// `[watch]`: what newspaperd watches new articles for. Matches are
    /// notified and teach each site's profile what to crawl first.
    Watch {
        /// Words or phrases: whole words, any case.
        keywords: Vec<String>,
        /// Regular expressions, any case (`(?-i)` to match case).
        patterns: Vec<String>,
    }
);

section!(
    /// `[backfill]`: downloading a site's articles of past dates.
    Backfill {
        /// Also find URLs in the Wayback Machine's index (web.archive.org).
        wayback: bool,
        /// Most pages a run handles.
        pages_per_run: usize,
    }
);

section!(
    /// `[stories]`: AI-written stories of groups of articles about the same
    /// thing, by a local Ollama.
    Stories {
        /// Write stories in newspaperd (off by default).
        enabled: bool,
        /// Minutes between runs.
        interval: u64,
        /// Ollama's URL.
        ollama: String,
        embed_model: String,
        chat_model: String,
        /// Group articles fetched in the last hours.
        hours: i64,
        /// How similar articles must be to share a story (0 to 1).
        threshold: f32,
        /// Sites a group needs to become a story.
        min_sites: usize,
        /// Most stories written in one run.
        per_run: usize,
        /// IPTC topics each story is tagged with.
        topics: usize,
    }
);

#[cfg(feature = "db")]
impl Stories {
    /// The settings, with defaults for those not set.
    pub fn options(&self) -> crate::stories::Options {
        let d = crate::stories::Options::default();
        crate::stories::Options {
            ollama: crate::stories::Ollama::new(
                self.ollama.as_deref().unwrap_or(&d.ollama.url),
                self.embed_model.as_deref().unwrap_or(&d.ollama.embed_model),
                self.chat_model.as_deref().unwrap_or(&d.ollama.chat_model),
            ),
            hours: self.hours.unwrap_or(d.hours),
            threshold: self.threshold.unwrap_or(d.threshold),
            min_sites: self.min_sites.unwrap_or(d.min_sites),
            per_run: self.per_run.unwrap_or(d.per_run),
            topics: self.topics.unwrap_or(d.topics),
            watch: crate::watch::Watch::default(),
        }
    }
}

/// `[[servers]]`: a newspaperd the client connects to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ServerEntry {
    /// Short name, for `--server NAME`.
    pub name: String,
    /// `grpc://127.0.0.1:7171` for a server on this machine (gRPC),
    /// `http://newsbox.lan:8080` for a remote one (HTTP/JSON).
    pub url: String,
}

/// `[[providers]]`: settings of a provider of the client (see
/// [`crate::providers`]): of a built-in one, such as `gnews`, or of a
/// plugin, a command that prints search results.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProviderEntry {
    /// Short name, for `--provider NAME`: `gnews`, or a plugin's.
    pub name: String,
    /// A plugin's command, run by `sh -c` with the search in
    /// `NEWSPAPER_QUERY`, `NEWSPAPER_LANGUAGE`, `NEWSPAPER_COUNTRY` and
    /// `NEWSPAPER_LIMIT`; none for a built-in provider.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    /// False to leave it out of searches that do not name it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    /// Language and country of its results, unless a search says.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub country: Option<String>,
    /// Most results per search.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<usize>,
    /// Settings of a plugin, such as an API key: each in the environment
    /// as `NEWSPAPER_OPTION_<KEY>`, the key in upper case.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub options: BTreeMap<String, String>,
}

/// The contents of configuration files.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConfigFile {
    /// Servers of the client, the default first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub servers: Vec<ServerEntry>,
    /// Provider plugins of the client.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub providers: Vec<ProviderEntry>,
    #[serde(default, skip_serializing_if = "is_default")]
    pub http: Http,
    #[serde(default, skip_serializing_if = "is_default")]
    pub extract: Extract,
    #[serde(default, skip_serializing_if = "is_default")]
    pub learning: Learning,
    #[serde(default, skip_serializing_if = "is_default")]
    pub storage: Storage,
    #[serde(default, skip_serializing_if = "is_default")]
    pub daemon: Daemon,
    #[serde(default, skip_serializing_if = "is_default")]
    pub notifications: Notifications,
    #[serde(default, skip_serializing_if = "is_default")]
    pub tracing: Tracing,
    #[serde(default, skip_serializing_if = "is_default")]
    pub load: Load,
    #[serde(default, skip_serializing_if = "is_default")]
    pub watch: Watch,
    #[serde(default, skip_serializing_if = "is_default")]
    pub stories: Stories,
    #[serde(default, skip_serializing_if = "is_default")]
    pub backfill: Backfill,
}

/// `addr` as a full URL: `grpc://` for a bare loopback `host:port`,
/// `http://` for other bare ones.
fn endpoint_url(addr: &str) -> String {
    let a = addr.trim().trim_end_matches('/');
    if a.contains("://") {
        return a.to_string();
    }
    let host = match a.strip_prefix('[') {
        Some(rest) => rest.split(']').next().unwrap_or(""),
        None => a.rsplit_once(':').map_or(a, |(h, _)| h),
    };
    let host = host.trim_start_matches('[').trim_end_matches(']');
    let local = host.eq_ignore_ascii_case("localhost")
        || host
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback());
    format!("{}://{a}", if local { "grpc" } else { "http" })
}

/// Writes `template` to `path` if there is no file there yet, creating its
/// directory. True if it wrote it.
pub fn ensure_file(path: &Path, template: &str) -> Result<bool> {
    if path.exists() {
        return Ok(false);
    }
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    match std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
    {
        Ok(mut f) => {
            std::io::Write::write_all(&mut f, template.as_bytes())?;
            Ok(true)
        }
        // Another process made it first.
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Ok(false),
        Err(e) => Err(e.into()),
    }
}

fn is_default<T: Default + PartialEq>(v: &T) -> bool {
    *v == T::default()
}

/// `~/` at the start of a path is the home directory.
fn expand(p: &Path) -> PathBuf {
    match (p.strip_prefix("~"), std::env::var_os("HOME")) {
        (Ok(rest), Some(h)) => PathBuf::from(h).join(rest),
        _ => p.to_path_buf(),
    }
}

impl ConfigFile {
    /// Parses one file's text.
    pub fn parse(text: &str) -> std::result::Result<Self, String> {
        let mut c: ConfigFile = toml::from_str(text).map_err(|e| e.to_string())?;
        for p in [
            &mut c.learning.profiles,
            &mut c.storage.database,
            &mut c.daemon.state,
        ]
        .into_iter()
        .flatten()
        {
            *p = expand(p);
        }
        Ok(c)
    }

    /// Reads one file.
    pub fn read(path: &Path) -> Result<Self> {
        let text = std::fs::read_to_string(path)?;
        Self::parse(&text).map_err(|e| Error::Config(format!("{}: {e}", path.display())))
    }

    /// Values of `other` replace those of `self`.
    pub fn merge(&mut self, other: ConfigFile) {
        self.http.merge(other.http);
        self.extract.merge(other.extract);
        self.learning.merge(other.learning);
        self.storage.merge(other.storage);
        self.daemon.merge(other.daemon);
        self.notifications.merge(other.notifications);
        self.tracing.merge(other.tracing);
        self.load.merge(other.load);
        self.watch.merge(other.watch);
        self.stories.merge(other.stories);
        self.backfill.merge(other.backfill);
        if !other.servers.is_empty() {
            self.servers = other.servers;
        }
        if !other.providers.is_empty() {
            self.providers = other.providers;
        }
    }

    /// Errors if a client's file has sections of the service.
    fn check_client(&self, path: &Path) -> Result<()> {
        if !is_default(&self.daemon)
            || !is_default(&self.notifications)
            || !is_default(&self.watch)
            || !is_default(&self.stories)
        {
            return Err(Error::Config(format!(
                "{}: [daemon], [notifications], [watch] and [stories] belong in newspaperd's own file, {}",
                path.display(),
                crate::paths::daemon_config().display()
            )));
        }
        Ok(())
    }

    /// Errors if the service's file has sections of the client.
    fn check_daemon(&self, path: &Path) -> Result<()> {
        if !self.servers.is_empty() || !self.providers.is_empty() {
            return Err(Error::Config(format!(
                "{}: [[servers]] and [[providers]] belong in the client's file, {}",
                path.display(),
                crate::paths::user_config().display()
            )));
        }
        Ok(())
    }

    /// The client's servers, the default first: those of the file, or one
    /// named `local` at `grpc://127.0.0.1:7171`.
    pub fn servers(&self) -> Vec<ServerEntry> {
        if self.servers.is_empty() {
            vec![ServerEntry {
                name: "local".into(),
                url: "grpc://127.0.0.1:7171".into(),
            }]
        } else {
            self.servers.clone()
        }
    }

    /// The server `which` names, by name or URL (`host:port` or
    /// `http://...`); the default server for `None`.
    pub fn server(&self, which: Option<&str>) -> Result<ServerEntry> {
        let all = self.servers();
        let Some(w) = which.filter(|w| !w.is_empty()) else {
            return Ok(all[0].clone());
        };
        if let Some(s) = all.iter().find(|s| s.name == w) {
            return Ok(s.clone());
        }
        if w.contains(':') {
            let url = endpoint_url(w);
            let name = all
                .iter()
                .find(|s| endpoint_url(&s.url) == url)
                .map_or_else(|| url.clone(), |s| s.name.clone());
            return Ok(ServerEntry { name, url });
        }
        let names: Vec<&str> = all.iter().map(|s| s.name.as_str()).collect();
        Err(Error::Config(format!(
            "no server named {w:?}; the configuration has {}",
            names.join(", ")
        )))
    }

    /// Reads `explicit` alone, or else the system and user files that
    /// exist ([`crate::paths::config_files`]). Returns the settings and
    /// the files read.
    pub fn load(explicit: Option<&Path>) -> Result<(Self, Vec<PathBuf>)> {
        if let Some(p) = explicit {
            let c = Self::read(p)?;
            c.check_client(p)?;
            return Ok((c, vec![p.to_path_buf()]));
        }
        let mut c = ConfigFile::default();
        let mut read = Vec::new();
        for p in crate::paths::config_files() {
            match Self::read(&p) {
                Ok(f) => {
                    f.check_client(&p)?;
                    c.merge(f);
                    read.push(p);
                }
                Err(Error::Io(e)) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(e),
            }
        }
        Ok((c, read))
    }

    /// The client's settings, as [`ConfigFile::load`], after writing the
    /// user's file from [`TEMPLATE`] if it has none yet. The second value
    /// is the file written, if any.
    pub fn load_client(explicit: Option<&Path>) -> Result<(Self, Vec<PathBuf>, Option<PathBuf>)> {
        let mut created = None;
        if explicit.is_none() {
            let user = crate::paths::user_config();
            match ensure_file(&user, TEMPLATE) {
                Ok(true) => created = Some(user),
                Ok(false) => {}
                Err(e) => log::warn!("cannot create {}: {e}", user.display()),
            }
        }
        let (c, read) = Self::load(explicit)?;
        Ok((c, read, created))
    }

    /// The service's settings: `explicit`, or else
    /// [`crate::paths::daemon_config`], written from [`DAEMON_TEMPLATE`]
    /// first if missing. Returns the settings, the file, and whether it
    /// was written.
    pub fn load_daemon(explicit: Option<&Path>) -> Result<(Self, PathBuf, bool)> {
        let path = explicit.map_or_else(crate::paths::daemon_config, Path::to_path_buf);
        let created = match ensure_file(&path, DAEMON_TEMPLATE) {
            Ok(c) => c,
            Err(e) => {
                log::warn!("cannot create {}: {e}", path.display());
                false
            }
        };
        let c = match Self::read(&path) {
            Ok(c) => c,
            Err(Error::Io(e)) if e.kind() == std::io::ErrorKind::NotFound => ConfigFile::default(),
            Err(e) => return Err(e),
        };
        c.check_daemon(&path)?;
        Ok((c, path, created))
    }

    /// Sets what the file says on `config`; what it does not say keeps
    /// its value.
    pub fn apply(&self, config: &mut Config) -> Result<()> {
        let h = &self.http;
        if let Some(ua) = &h.user_agent {
            config.set_user_agent(ua);
        }
        if let Some(t) = h.request_timeout {
            config.request_timeout = Duration::from_secs(t);
        }
        if let Some(p) = &h.proxy {
            config.proxy = Some(p.clone()).filter(|p| !p.is_empty());
        }
        if let Some(p) = &h.ca_certificate {
            config.ca_certificate =
                Some(expand(Path::new(p))).filter(|p| !p.as_os_str().is_empty());
        }
        if let Some(v) = h.verify_ssl {
            config.verify_ssl = v;
        }
        config.http_cache = match h.cache {
            Some(false) => None,
            _ => Some(crate::paths::cache_dir().join("http")),
        };
        if let Some(s) = h.cache_ttl {
            config.cache_ttl = Duration::from_secs(s);
        }
        if let Some(mb) = h.cache_max_mb {
            config.cache_max_bytes = mb.saturating_mul(1 << 20);
        }
        if let Some(ms) = h.host_delay_ms {
            config.host_delay = Duration::from_millis(ms);
        }
        if let Some(n) = h.max_per_site {
            config.max_per_site = n;
        }
        if let Some(j) = h.host_delay_jitter {
            config.host_delay_jitter = j.clamp(0.0, 1.0);
        }
        if let Some(v) = h.honor_robots_txt {
            config.honor_robots_txt = v;
        }
        if let Some(v) = h.allow_private_hosts {
            config.allow_private_hosts = v;
        }
        if let Some(v) = h.follow_meta_refresh {
            config.follow_meta_refresh = v;
        }
        if let Some(n) = h.threads {
            config.number_threads = n.max(1);
        }
        if let Some(hs) = &h.headers {
            config.headers.extend(hs.clone());
        }
        if let Some(cs) = &h.cookies {
            config.cookies.extend(cs.clone());
        }
        let e = &self.extract;
        if let Some(l) = &e.language {
            config.set_language(l)?;
        }
        if let Some(v) = e.fetch_images {
            config.fetch_images = v;
        }
        if let Some(n) = e.max_keywords {
            config.max_keywords = n;
        }
        if let Some(n) = e.max_summary_sentences {
            config.max_summary_sent = n;
        }
        if let Some(n) = e.min_word_count {
            config.min_word_count = n;
        }
        if let Some(n) = e.min_sentence_count {
            config.min_sent_count = n;
        }
        if e.block_model == Some(false) {
            config.block_model = None;
        }
        Ok(())
    }

    /// The database file: the file's, or the default.
    pub fn database(&self) -> PathBuf {
        self.storage
            .database
            .clone()
            .unwrap_or_else(crate::paths::database)
    }

    /// The profiles file: the file's, or the default.
    pub fn profiles(&self) -> PathBuf {
        self.learning
            .profiles
            .clone()
            .unwrap_or_else(crate::paths::profiles)
    }

    /// Whether to learn and use what was learned.
    pub fn learning_enabled(&self) -> bool {
        self.learning.enabled.unwrap_or(true)
    }

    /// The settings as TOML.
    pub fn to_toml(&self) -> String {
        toml::to_string_pretty(self).unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn uncomment(t: &str) -> String {
        t.lines()
            .map(|l| {
                l.strip_prefix("# ")
                    .filter(|r| r.contains(" = ") || r.starts_with('['))
                    .unwrap_or(l)
            })
            .map(|l| format!("{l}\n"))
            .collect()
    }

    #[test]
    fn templates_parse_and_change_nothing() {
        // The client's template only spells out the default server.
        let c = ConfigFile::parse(TEMPLATE).unwrap();
        assert_eq!(c.servers(), ConfigFile::default().servers());
        assert_eq!(
            ConfigFile {
                servers: vec![],
                ..c.clone()
            },
            ConfigFile::default()
        );
        c.check_client(Path::new("t")).unwrap();
        // The service's is all comments.
        let d = ConfigFile::parse(DAEMON_TEMPLATE).unwrap();
        assert_eq!(d, ConfigFile::default());
        // Uncommented, both are valid, and each only has its own sections.
        let c = ConfigFile::parse(&uncomment(TEMPLATE)).unwrap();
        c.check_client(Path::new("t")).unwrap();
        let d = ConfigFile::parse(&uncomment(DAEMON_TEMPLATE)).unwrap();
        d.check_daemon(Path::new("t")).unwrap();
        assert!(d.notifications.enabled.is_some() && d.daemon.listen.is_some());
        assert!(c.check_daemon(Path::new("t")).is_err() || c.servers.is_empty());
        assert!(d.check_client(Path::new("t")).is_err());
    }

    #[test]
    fn servers_by_name_or_url() {
        let c = ConfigFile::parse(
            "[[servers]]\nname = \"home\"\nurl = \"grpc://127.0.0.1:7171\"\n\
             [[servers]]\nname = \"mine\"\nurl = \"grpc://127.0.0.1:7272/\"\n\
             [[servers]]\nname = \"far\"\nurl = \"http://news.example:8080\"\n",
        )
        .unwrap();
        assert_eq!(c.server(None).unwrap().name, "home");
        assert_eq!(
            c.server(Some("mine")).unwrap().url,
            "grpc://127.0.0.1:7272/"
        );
        assert_eq!(c.server(Some("127.0.0.1:7272")).unwrap().name, "mine");
        assert_eq!(c.server(Some("news.example:8080")).unwrap().name, "far");
        let adhoc = c.server(Some("localhost:9000")).unwrap();
        assert_eq!(adhoc.url, "grpc://localhost:9000");
        assert_eq!(
            c.server(Some("10.0.0.2:8080")).unwrap().url,
            "http://10.0.0.2:8080"
        );
        let e = c.server(Some("nope")).unwrap_err().to_string();
        assert!(e.contains("home, mine, far"), "{e}");
        assert_eq!(ConfigFile::default().server(None).unwrap().name, "local");
        assert!(
            ConfigFile::parse("[[servers]]\nname = \"x\"").is_err(),
            "url is required"
        );
    }

    #[test]
    fn created_once() {
        let dir = std::env::temp_dir().join(format!("np-cfg-{}", std::process::id()));
        let p = dir.join("sub/newspaperd.toml");
        assert!(ensure_file(&p, DAEMON_TEMPLATE).unwrap());
        std::fs::write(&p, "[daemon]\nworkers = 3\n").unwrap();
        assert!(
            !ensure_file(&p, DAEMON_TEMPLATE).unwrap(),
            "never overwritten"
        );
        let (c, path, created) = ConfigFile::load_daemon(Some(&p)).unwrap();
        assert_eq!(
            (c.daemon.workers, path, created),
            (Some(3), p.clone(), false)
        );
        std::fs::write(
            &p,
            "[[servers]]\nname = \"a\"\nurl = \"http://127.0.0.1:1\"\n",
        )
        .unwrap();
        assert!(ConfigFile::load_daemon(Some(&p)).is_err());
        std::fs::write(&p, "[daemon]\nworkers = 3\n").unwrap();
        assert!(
            ConfigFile::load(Some(&p)).is_err(),
            "the client refuses [daemon]"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn layers_and_apply() {
        let mut a = ConfigFile::parse("[http]\nrequest_timeout = 20\nproxy = \"http://p:1\"\n[storage]\ndatabase = \"~/x.db\"").unwrap();
        let b = ConfigFile::parse(
            "[http]\nrequest_timeout = 5\n[extract]\nlanguage = \"de\"\nblock_model = false",
        )
        .unwrap();
        a.merge(b);
        assert_eq!(a.http.request_timeout, Some(5));
        assert_eq!(a.http.proxy.as_deref(), Some("http://p:1"));
        assert!(!a.database().starts_with("~"));
        let mut c = Config::default();
        a.apply(&mut c).unwrap();
        assert_eq!(c.request_timeout, Duration::from_secs(5));
        assert_eq!(c.language(), "de");
        assert!(c.block_model.is_none());
        assert!(
            ConfigFile::parse("[http]\ntimeout = 3")
                .unwrap_err()
                .contains("unknown field")
        );
        let mut bad = ConfigFile::default();
        bad.extract.language = Some("xx-nope".into());
        assert!(bad.apply(&mut Config::default()).is_err());
    }
}
