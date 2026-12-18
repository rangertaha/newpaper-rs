//! newspaperd: crawls news sites on a schedule, stores new articles in the
//! database, sends notifications, and serves the calls of
//! `proto/newspaperd.proto` two ways (see [`crate::client`]):
//!
//! - gRPC on a loopback address (`listen`, `127.0.0.1:7171`), for clients
//!   on this machine;
//! - HTTP/JSON on a public address (`public`, off unless given), for remote
//!   clients: `POST /v1/<Method>` with JSON bodies, plus `GET /metrics`
//!   (Prometheus) and `GET /healthz`.
//!
//! Each site is crawled again after [`Profiles::next_interval`]: sooner
//! when its last crawls found many new articles, later after empty ones.
//! Crawls run on worker threads; database work of the API runs on blocking
//! threads.
//!
//! Neither has authentication: anyone who reaches them can read the
//! articles, add sources and send reviews. gRPC listens on loopback
//! addresses only. The HTTP API takes only JSON bodies, which browsers
//! cannot send to another origin without a CORS preflight, which it never
//! allows; on a loopback address it also answers only requests to a
//! loopback name, against DNS rebinding.

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Condvar, LazyLock, Mutex, RwLock};
use std::time::Duration;

use chrono::Utc;
use serde::{Deserialize, Serialize};

#[path = "crawl_flow.rs"]
mod crawl_flow;

use crate::blocks::BlockModel;
use crate::client::SourceOptions;
use crate::db::{NewCrawlRun, SqliteStore, Store};
use crate::feedback::site_of;
use crate::learn::Learner;
use crate::{Config, Feedback, Profiles, Result, Source, metrics};
use axum::Router;
use axum::body::Bytes;
use axum::extract::{Request, State as Shared};
use axum::http::{Method, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};

pub use crate::client::pb;

/// Default address of the HTTP API.
pub const DEFAULT_LISTEN: &str = "127.0.0.1:7171";

/// The settings clients can change while the service runs, by name as
/// in the configuration file (`section.key`).
pub mod live {
    use super::Settings;
    use crate::{Config, Error, Result};
    use std::time::Duration;

    /// Name and what it is.
    pub const KEYS: &[(&str, &str)] = &[
        ("daemon.limit", "most articles downloaded per crawl"),
        (
            "daemon.interval",
            "minutes between crawls of a site without history",
        ),
        (
            "daemon.min_interval",
            "shortest wait between crawls of a site, in minutes",
        ),
        (
            "daemon.max_interval",
            "longest wait between crawls of a site, in minutes",
        ),
        (
            "daemon.feed_min_interval",
            "shortest wait between reads of a feed, in minutes",
        ),
        (
            "daemon.feed_max_interval",
            "longest wait between reads of a feed, in minutes",
        ),
        (
            "daemon.down_retry_max_hours",
            "longest wait between tries of a site or feed that is down",
        ),
        (
            "daemon.article_ttl_days",
            "days articles are kept; 0 for ever",
        ),
        (
            "daemon.profile_lookups_per_hour",
            "entities looked up on Wikidata an hour; 0 for none",
        ),
        (
            "http.max_per_site",
            "most requests open at once to one site; 0 for no limit",
        ),
        (
            "http.host_delay_ms",
            "least milliseconds between two requests to one site",
        ),
        (
            "http.host_delay_jitter",
            "random share of that wait, 0 to 1",
        ),
        ("http.request_timeout", "seconds to wait for a response"),
        (
            "notifications.enabled",
            "desktop notifications of watched stories: true or false",
        ),
        (
            "load.min_free_memory_mb",
            "memory kept free, MB; 0: the larger of 1536 and a tenth; -1: none",
        ),
        (
            "load.max_load_per_core",
            "highest one-minute load per core; -1: no limit",
        ),
        (
            "load.max_scale",
            "most the work grows to with room to spare, times the configured",
        ),
    ];

    fn mins(d: Duration) -> String {
        (d.as_secs() / 60).to_string()
    }

    /// The value in force of `key`.
    pub fn get(s: &Settings, c: &Config, key: &str) -> String {
        match key {
            "daemon.limit" => s.limit.to_string(),
            "daemon.interval" => mins(s.interval),
            "daemon.min_interval" => mins(s.min_interval),
            "daemon.max_interval" => mins(s.max_interval),
            "daemon.feed_min_interval" => mins(s.feeds.min),
            "daemon.feed_max_interval" => mins(s.feeds.max),
            "daemon.down_retry_max_hours" => (s.down_retry_max.as_secs() / 3600).to_string(),
            "daemon.article_ttl_days" => {
                s.article_ttl.map_or(0, |t| t.as_secs() / 86400).to_string()
            }
            "daemon.profile_lookups_per_hour" => s.profile_lookups.to_string(),
            "http.max_per_site" => c.max_per_site.to_string(),
            "http.host_delay_ms" => c.host_delay.as_millis().to_string(),
            "http.host_delay_jitter" => c.host_delay_jitter.to_string(),
            "http.request_timeout" => c.request_timeout.as_secs().to_string(),
            "notifications.enabled" => s.notify.enabled.to_string(),
            "load.min_free_memory_mb" => s.load.min_free_memory_mb.to_string(),
            "load.max_load_per_core" => s.load.max_load_per_core.to_string(),
            "load.max_scale" => s.load.max_scale.to_string(),
            _ => String::new(),
        }
    }

    /// Sets `key` to `value` in `s` and `c`; an error for an unknown key
    /// or a value out of range, and nothing changes then.
    pub fn apply(s: &mut Settings, c: &mut Config, key: &str, value: &str) -> Result<()> {
        let v = value.trim();
        let bad = || Error::Config(format!("{key}: bad value {v:?}"));
        let n = || v.parse::<u64>().map_err(|_| bad());
        let positive = || n().and_then(|x| if x > 0 { Ok(x) } else { Err(bad()) });
        match key {
            "daemon.limit" => s.limit = positive()?.min(u32::MAX as u64) as u32,
            "daemon.interval" => s.interval = Duration::from_secs(positive()? * 60),
            "daemon.min_interval" => s.min_interval = Duration::from_secs(positive()? * 60),
            "daemon.max_interval" => s.max_interval = Duration::from_secs(positive()? * 60),
            "daemon.feed_min_interval" => s.feeds.min = Duration::from_secs(positive()? * 60),
            "daemon.feed_max_interval" => s.feeds.max = Duration::from_secs(positive()? * 60),
            "daemon.down_retry_max_hours" => {
                s.down_retry_max = Duration::from_secs(positive()? * 3600)
            }
            "daemon.profile_lookups_per_hour" => s.profile_lookups = n()?.min(3600) as u32,
            "daemon.article_ttl_days" => {
                s.article_ttl = Some(n()?)
                    .filter(|&d| d > 0)
                    .map(|d| Duration::from_secs(d * 86400))
            }
            "http.max_per_site" => c.max_per_site = n()? as usize,
            "http.host_delay_ms" => c.host_delay = Duration::from_millis(n()?),
            "http.host_delay_jitter" => {
                let j: f64 = v.parse().map_err(|_| bad())?;
                if !(0.0..=1.0).contains(&j) {
                    return Err(bad());
                }
                c.host_delay_jitter = j;
            }
            "http.request_timeout" => c.request_timeout = Duration::from_secs(positive()?),
            "notifications.enabled" => {
                s.notify.enabled = v.parse().map_err(|_| bad())?;
            }
            "load.min_free_memory_mb" => {
                s.load.min_free_memory_mb = v.parse().map_err(|_| bad())?;
            }
            "load.max_load_per_core" => {
                s.load.max_load_per_core = v.parse().map_err(|_| bad())?;
            }
            "load.max_scale" => {
                let x: f64 = v.parse().map_err(|_| bad())?;
                if !(1.0..=16.0).contains(&x) {
                    return Err(bad());
                }
                s.load.max_scale = x;
            }
            _ => {
                let known: Vec<&str> = KEYS.iter().map(|(k, _)| *k).collect();
                return Err(Error::Config(format!(
                    "no setting {key} that can change while running: {}",
                    known.join(", ")
                )));
            }
        }
        // Bounds that must stay ordered.
        s.max_interval = s.max_interval.max(s.min_interval);
        s.feeds.max = s.feeds.max.max(s.feeds.min);
        Ok(())
    }
}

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
    /// How long extracted articles are kept; `None` for ever. Reviewed
    /// articles are always kept.
    pub article_ttl: Option<Duration>,
    /// Entities looked up on Wikidata an hour for their profiles; 0: none.
    pub profile_lookups: u32,
    /// Longest wait between tries of a site or feed that is down: one
    /// down for days or weeks is tried less and less often, up to this,
    /// and never dropped.
    pub down_retry_max: Duration,
    /// Downloads running at once across every site (the URL frontier);
    /// 0: each crawl downloads its own links.
    pub fetchers: usize,
    /// Most articles downloaded per crawl, unless the source says.
    pub limit: u32,
    /// Desktop notifications of articles matching `watch`; off by default.
    pub notify: crate::notify::Notifier,
    /// What new articles are watched for: matches are notified and teach
    /// the sites' profiles what to crawl first.
    pub watch: crate::watch::Watch,
    /// How often the sites' feeds are read; each feed adapts within it.
    pub feeds: crate::feeds::Schedule,
    /// Writes AI stories this often, when set (`[stories]`).
    pub stories: Option<(crate::stories::Options, Duration)>,
    /// How far the machine's memory and load let the work grow or shrink.
    pub load: crate::load::Limits,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            db: crate::paths::database(),
            state: crate::paths::daemon_state(),
            interval: Duration::from_secs(3600),
            min_interval: Duration::from_secs(600),
            max_interval: Duration::from_secs(86400),
            // Crawls mostly wait (on each site's politeness); enough of them
            // to keep the fetchers busy at two requests per site.
            workers: 64,
            fetchers: 128,
            down_retry_max: Duration::from_secs(86400),
            article_ttl: None,
            profile_lookups: 0,
            limit: 50,
            notify: crate::notify::Notifier::default(),
            watch: crate::watch::Watch::default(),
            feeds: crate::feeds::Schedule::default(),
            stories: None,
            load: crate::load::Limits::default(),
        }
    }
}

/// Section pages a crawl downloads, the most productive first.
const MAX_SECTIONS_PER_CRAWL: usize = 10;
/// Feed candidates a crawl downloads to check.
const MAX_FEEDS_PER_CRAWL: usize = 6;
/// A site's first crawl looks around cheaply: a few sections and its best
/// links, so that every new site gets a turn before any gets a deep crawl,
/// and later crawls go deep where the site's links proved worth it.
const FIRST_CRAWL_SECTIONS: usize = 3;
const FIRST_CRAWL_LINKS: usize = 20;
/// A key that orders sites differently in each process.
fn rotation(url: &str) -> u64 {
    use std::hash::BuildHasher;
    static SEED: LazyLock<std::collections::hash_map::RandomState> =
        LazyLock::new(std::collections::hash_map::RandomState::new);
    SEED.hash_one(url)
}

/// Language codes that start the paths of a site's editions (`/en/`,
/// `/fr/`). Not `uk` or `us`: country editions in English.
const EDITION_LANGUAGES: &[&str] = &[
    "ar", "cs", "da", "de", "el", "en", "es", "fa", "fi", "fr", "he", "hi", "hu", "id", "it", "ja",
    "ko", "nl", "no", "pl", "pt", "ro", "ru", "sv", "th", "tr", "vi", "zh",
];

/// The language of a site, from its home page's `<html lang>`; kept per
/// site, since later passes do not read the home page.
fn site_language(site: &str, home_html: &str) -> Option<String> {
    static LANGS: LazyLock<Mutex<HashMap<String, String>>> = LazyLock::new(Default::default);
    let mut known = LANGS.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(l) = html_language(home_html) {
        known.insert(site.to_string(), l);
    }
    known.get(site).cloned()
}

/// The two-letter language of `<html lang="...">` in a page's start.
fn html_language(html: &str) -> Option<String> {
    let start = &html[..html.floor_char_boundary(html.len().min(4096))];
    let lower = start.to_ascii_lowercase();
    let tag = lower.find("<html")?;
    let rest = &lower[tag..];
    let rest = &rest[..rest.find('>').unwrap_or(rest.len())];
    let at = rest.find("lang=")? + 5;
    let v: String = rest[at..]
        .trim_start_matches(['"', '\''])
        .chars()
        .take_while(|c| c.is_ascii_alphabetic())
        .collect();
    (v.len() == 2).then_some(v)
}

/// Whether `url` is in the edition of a language other than `lang`: its
/// path starts with another language's code.
fn other_language(url: &str, lang: &str) -> bool {
    let Ok(u) = url::Url::parse(url) else {
        return false;
    };
    let first = u
        .path()
        .trim_start_matches('/')
        .split('/')
        .next()
        .unwrap_or("");
    let code = first
        .split(['-', '_'])
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    code.len() == 2 && code != lang && EDITION_LANGUAGES.contains(&code.as_str())
}

/// The fewest links a crawl takes when it shares the workers with many
/// sites due at once.
const MIN_SHARE_LINKS: usize = 15;

/// A crawl's share of the links and sections when `due` sites wait for
/// `workers` workers: each takes `workers / due` of the limit (at least
/// [`MIN_SHARE_LINKS`] links and 2 sections), so that a backlog (startup,
/// a pause, a long sleep) is first worked through broadly, every site
/// getting a turn, and deeply on the next crawls.
fn fair_share(limit: usize, sections: usize, workers: usize, due: usize) -> (usize, usize) {
    let workers = workers.max(1);
    if due <= workers {
        return (limit, sections);
    }
    let share = |n: usize, min: usize| (n * workers).div_ceil(due).max(min).min(n);
    (share(limit, MIN_SHARE_LINKS), share(sections, 2))
}

/// Where a link goes among links of equal worth when watching: its title
/// (from the link's text or its feed entry) naming a watched term first, a
/// title that names none last.
/// Whether a feed failing `failures` times in a row is dropped: a link
/// that only looked like a feed after 2, a feed gone for good after 8;
/// never one whose site is down (`outage`), however long that lasts.
fn drop_feed(unconfirmed: bool, failures: u32, outage: bool) -> bool {
    !outage && ((unconfirmed && failures >= 2) || failures >= 8)
}

/// Frontier priorities of a batch of links already in order: `base`,
/// above all when the title names a watched term, then the newer the
/// higher (`published`: when a link was published, from its feed or
/// sitemap, else the date in its URL), less the position.
fn link_priority(
    watch: &crate::watch::Watch,
    links: &[crate::Article],
    base: i64,
    published: &HashMap<String, chrono::DateTime<Utc>>,
) -> Vec<i64> {
    let now = Utc::now();
    links
        .iter()
        .enumerate()
        .map(|(i, a)| {
            let watched = !watch.is_empty() && title_rank(watch, &a.title) == 0;
            let when = published.get(&a.url).copied().or_else(|| {
                crate::backfill::date_in_url(&a.url)
                    .and_then(|d| d.and_hms_opt(12, 0, 0))
                    .map(|t| t.and_utc())
            });
            let fresh = when.map_or(0, |t| crate::frontier::freshness(now - t));
            base + if watched { crate::frontier::WATCHED } else { 0 } + fresh - i as i64
        })
        .collect()
}

fn title_rank(watch: &crate::watch::Watch, title: &str) -> u8 {
    if title.split_whitespace().count() < 3 {
        1
    } else if watch.matches_text(title).is_empty() {
        2
    } else {
        0
    }
}
/// Feeds read at a time by the feed reader.
const FEEDS_PER_ROUND: u64 = 64;
/// New items a feed read downloads: the feed is read again soon, and its
/// newest items come first, so the rest are older stories. Without a cap a
/// feed of a thousand items took a site's whole share of requests.
const FEED_ITEMS_PER_READ: usize = 10;
/// Most feeds found on article pages that are kept per crawl; they are
/// checked by their first read.
const MAX_LINKED_FEEDS: usize = 10;

/// A site to crawl and where its schedule stands.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SourceState {
    pub url: String,
    #[serde(default)]
    pub only_homepage: bool,
    /// 0: the daemon's default.
    #[serde(default)]
    pub limit: u32,
    /// Minutes between crawls; 0: the daemon's interval.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub interval: u32,
    /// Crawled every `interval` exactly instead of adapting.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub fixed: bool,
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
    /// Watch matches of its last crawl.
    #[serde(default)]
    pub last_hits: u64,
    #[serde(default)]
    pub last_error: String,
    /// The site's last refusal (401, 403 or 429): up, but not letting us
    /// in. Kept apart from `last_error`, which says it is down.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub blocked: String,
    /// Crawls in a row that failed or found nothing.
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub failures: u32,
    #[serde(skip)]
    pub crawling: bool,
    /// Asked to crawl now while crawling: crawled again when done.
    #[serde(skip)]
    pub again: bool,
    /// Marked invalid ([`Daemon::reject_source`]): paused for good, and
    /// never added again until approved.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub rejected: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub reason: String,
    /// From an imported list.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub title: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub country: String,
    /// Unix seconds of the homepage probe that decided whether the site
    /// is up before its first crawl; 0 when not probed.
    #[serde(default, skip_serializing_if = "is_zero_i")]
    pub probed: i64,
    /// Why the probe failed; empty when the site answered.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub probe_error: String,
    /// What the probe's homepage promised: the link model's value of its
    /// links and its anchors naming watched terms. First crawls go to the
    /// highest first.
    #[serde(default, skip_serializing_if = "is_zero_f")]
    pub probe_score: f64,
    /// Being probed now.
    #[serde(skip)]
    pub probing: bool,
}

/// Whether a fetch error is a TLS failure (handshake, certificate).
fn tls_failure(e: &str) -> bool {
    let e = e.to_ascii_lowercase();
    ["tls", "certificate", "handshake", "close_notify", "ssl"]
        .iter()
        .any(|k| e.contains(k))
}

fn is_zero_i(n: &i64) -> bool {
    *n == 0
}

fn is_zero_f(n: &f64) -> bool {
    *n == 0.0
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
            interval: self.interval,
            fixed: self.fixed,
            rejected: self.rejected,
            reason: self.reason.clone(),
            title: self.title.clone(),
            country: self.country.clone(),
            failures: self.failures,
            articles: 0,
            score: 0.0,
        }
    }
}

fn is_zero(n: &u32) -> bool {
    *n == 0
}

fn options(q: &pb::AddSourceRequest) -> SourceOptions {
    SourceOptions {
        only_homepage: q.only_homepage,
        limit: q.limit,
        interval: q.interval,
        fixed: q.fixed,
    }
}

/// The home page of a site given as a URL or a bare domain
/// (`example.com`, `www.example.com/news`): https unless a scheme is given.
pub fn site_url(input: &str) -> Result<String> {
    let t = input.trim();
    let bad = || crate::Error::Url(format!("not a news site: {input}"));
    let with_scheme = if t.contains("://") {
        t.to_string()
    } else {
        format!("https://{t}")
    };
    let u = url::Url::parse(&with_scheme).map_err(|_| bad())?;
    if !matches!(u.scheme(), "http" | "https") {
        return Err(bad());
    }
    if !u.username().is_empty() || u.password().is_some() {
        return Err(bad());
    }
    let host = u.host_str().ok_or_else(bad)?;
    if !host.contains('.') && host != "localhost" && u.port().is_none() {
        return Err(bad());
    }
    let url = crate::urls::prepare_url(u.as_str(), None);
    if !url.starts_with("http") {
        return Err(bad());
    }
    Ok(url)
}

/// Shortest wait between two crawls of a site, whatever the settings.
const MIN_WAIT: Duration = Duration::from_secs(60);

/// How long the links a crawl left stay pending for the next pass.
/// A site's links per crawl scaled by its score against the mean of
/// the scored sites: 0.25x to 3x of `limit`, `limit` for a site not yet
/// scored, and at least one link.
fn yield_budget(limit: usize, score: Option<f64>, all: &HashMap<String, f64>) -> usize {
    let Some(score) = score else {
        return limit;
    };
    let (sum, n) = all
        .values()
        .filter(|v| v.is_finite() && **v >= 0.0)
        .fold((0.0, 0usize), |(s, n), v| (s + v, n + 1));
    if n < 2 || sum <= 0.0 {
        return limit;
    }
    let factor = (score.max(0.0) / (sum / n as f64)).clamp(0.25, 3.0);
    ((limit as f64 * factor).round() as usize).max(1)
}

/// Most links a site's follow-up pass keeps (the best-ranked).
const PENDING_LINKS: usize = 60;
const PENDING_TTL: i64 = 600;

/// How soon a site or feed is read again when its last pass stored new
/// articles and left more new links than its share: the rest are taken in
/// short passes, not after the whole interval.
const BACKLOG_WAIT: Duration = Duration::from_secs(15);

/// Requests to one site in [`SITE_WINDOW`] past which its passes are not
/// followed up soon: the other sites get their turn first.
const SITE_BURST: usize = 60;
const SITE_WINDOW: Duration = Duration::from_secs(300);

/// Whether `site` sent fewer than [`SITE_BURST`] requests lately.
fn site_has_room(site: &str) -> bool {
    crate::network::hosts::recent_requests(site, SITE_WINDOW) < SITE_BURST
}

/// Whether a pass that stored `new` articles, `hits` of them matching the
/// watch rules, and left `backlog` links is followed by another one soon.
/// When watching, only a pass that found matches is: the links left are
/// ranked below those taken, so a pass without matches predicts no more.
/// One that stored nothing waits the whole interval, so the follow-ups stop
/// by themselves.
/// Links left whose titles name a watched term (`backlog_watched`) are
/// followed up too: a small pass may miss them by its order alone (round
/// 56: a French site's English links came first and found nothing).
fn follow_up(new: u64, hits: u64, backlog: u64, backlog_watched: u64, watching: bool) -> bool {
    backlog > 0
        && if watching {
            hits > 0 || backlog_watched > 0
        } else {
            new > 0
        }
}

/// How long to wait after the `n`th failed crawl in a row: 1 minute, then
/// doubling (capped by the source's normal wait).
fn retry_wait(n: u32) -> Duration {
    Duration::from_secs(60u64 << n.saturating_sub(1).min(11))
}

/// Whether an error is the site refusing us (401, 403 or 429): it is up.
fn refusal(err: &str) -> bool {
    static CODE: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(r"(?i)(status|status code:?)\s*(401|403|429)\b").expect("regex")
    });
    CODE.is_match(err)
}

fn is_zero_u32(n: &u32) -> bool {
    *n == 0
}

/// What streaming a crawl's articles counted.
#[derive(Debug, Default)]
struct Streamed {
    fetched: u64,
    downloaded: u64,
    kept: u64,
    /// Feeds the kept pages link: (feed, page).
    linked: Vec<(String, String)>,
}

/// What a crawl did.
#[derive(Debug, Clone, Default)]
pub struct CrawlResult {
    pub found: u64,
    pub new: u64,
    pub errors: u64,
    /// Titles of the new articles.
    pub titles: Vec<String>,
    /// New articles that match the watch rules.
    pub hits: Vec<crate::notify::Hit>,
    /// New links left for a later pass, over the pass's limit.
    pub backlog: u64,
    /// Of those, the ones whose titles name a watched term.
    pub backlog_watched: u64,
}

struct State {
    sources: BTreeMap<String, SourceState>,
    paused: bool,
    stop: bool,
}

/// The daemon: its sources, schedule, store and crawl workers.
pub struct Daemon {
    /// The settings and download configuration in force: the service's
    /// configuration file, then the changes clients made through the API
    /// ([`Daemon::set_setting`]), kept in the database.
    settings: RwLock<Arc<Settings>>,
    config: RwLock<Arc<Config>>,
    /// As the configuration file has them, before clients' changes.
    base: (Settings, Config),
    profiles: Profiles,
    pub store: Arc<SqliteStore>,
    /// Writes saved articles' topics, publishers and entities off the
    /// crawl's path.
    writer: crate::writer::Writer,
    /// The daemon itself, for the crawl graph's nodes.
    me: std::sync::Weak<Daemon>,
    /// The crawl's graph of nodes, built when first used.
    flow: std::sync::OnceLock<Arc<crate::flow::Graph<crawl_flow::Item>>>,
    state: Mutex<State>,
    /// Wakes the scheduler when the schedule changes.
    changed: Condvar,
    jobs: Mutex<Option<mpsc::Sender<String>>>,
    started: i64,
    running: AtomicBool,
    /// Keeps labelled pages and retrains the body model from them.
    learner: Mutex<Option<Arc<Learner>>>,
    /// The body model crawls extract with; the learner replaces it.
    model: Arc<RwLock<Option<Arc<BlockModel>>>>,
    /// Ranked links a site's last crawl left, by source URL, with when:
    /// a follow-up pass takes the next of them without fetching the home
    /// page and sections again.
    pending: Mutex<BTreeMap<String, (i64, Vec<crate::Article>)>>,
    /// The sites' scores from the ranking in the database, and when they
    /// were read.
    scores: Mutex<(i64, Arc<HashMap<String, f64>>)>,
    /// What is watched now: `[watch]` of the configuration and the
    /// interests clients sent ([`crate::interests`]).
    watch: RwLock<Arc<crate::watch::Watch>>,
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
        let model = Arc::new(RwLock::new(config.block_model.clone()));
        let watch = RwLock::new(Arc::new(settings.watch.clone()));
        let settings = settings;
        let profiles = config.profiles.clone();
        let d = Arc::new_cyclic(|me| Daemon {
            me: me.clone(),
            flow: std::sync::OnceLock::new(),
            settings: RwLock::new(Arc::new(settings.clone())),
            config: RwLock::new(Arc::new(config.clone())),
            base: (settings, config),
            profiles,
            learner: Mutex::new(None),
            pending: Mutex::new(BTreeMap::new()),
            scores: Mutex::new((0, Arc::new(HashMap::new()))),
            watch,
            model,
            writer: crate::writer::Writer::new(
                Arc::clone(&store),
                crate::writer::QUEUE,
                crate::writer::Full::Defer,
            ),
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
        });
        d.apply_settings()?;
        d.reload_watch()?;
        Ok(d)
    }

    /// Applies the changes clients made ([`Daemon::set_setting`]) over
    /// the configuration file's settings.
    fn apply_settings(&self) -> Result<()> {
        let overrides = self.store.settings_overrides()?;
        let (mut s, mut c) = (self.base.0.clone(), self.base.1.clone());
        for (k, v) in &overrides {
            if let Err(e) = live::apply(&mut s, &mut c, k, v) {
                log::warn!("ignoring the setting {k} = {v}: {e}");
            }
        }
        crate::load::set_limits(s.load);
        *self.settings.write().unwrap_or_else(|e| e.into_inner()) = Arc::new(s);
        *self.config.write().unwrap_or_else(|e| e.into_inner()) = Arc::new(c);
        Ok(())
    }

    /// The settings clients can change, with their values in force and
    /// whether a client changed them.
    pub fn live_settings(&self) -> Result<Vec<(String, String, bool)>> {
        let overrides = self.store.settings_overrides()?;
        let (s, c) = (self.settings(), self.config());
        Ok(live::KEYS
            .iter()
            .map(|(k, _)| {
                (
                    k.to_string(),
                    live::get(&s, &c, k),
                    overrides.contains_key(*k),
                )
            })
            .collect())
    }

    /// Changes a setting now and keeps the change across restarts; `None`
    /// goes back to the configuration file's value. Returns the value in
    /// force.
    pub fn set_setting(&self, key: &str, value: Option<&str>) -> Result<String> {
        let (mut s, mut c) = (self.base.0.clone(), self.base.1.clone());
        if let Some(v) = value {
            // Checked before it is kept.
            live::apply(&mut s, &mut c, key, v)?;
        } else if !live::KEYS.iter().any(|(k, _)| *k == key) {
            return Err(crate::Error::Config(format!("no setting {key}")));
        }
        self.store.set_setting_override(key, value)?;
        self.apply_settings()?;
        log::info!(
            "setting {key} = {}",
            live::get(&self.settings(), &self.config(), key)
        );
        self.changed.notify_all();
        Ok(live::get(&self.settings(), &self.config(), key))
    }

    /// The settings in force.
    pub fn settings(&self) -> Arc<Settings> {
        Arc::clone(&self.settings.read().unwrap_or_else(|e| e.into_inner()))
    }

    /// The download configuration in force.
    pub fn config(&self) -> Arc<Config> {
        Arc::clone(&self.config.read().unwrap_or_else(|e| e.into_inner()))
    }

    /// What is watched now.
    pub fn watch(&self) -> Arc<crate::watch::Watch> {
        Arc::clone(&self.watch.read().unwrap_or_else(|e| e.into_inner()))
    }

    /// Builds the watch again from the configuration's and the stored
    /// interests.
    fn reload_watch(&self) -> Result<()> {
        let base = &self.base.0.watch;
        let w = crate::interests::watch(
            Some(self.store.as_ref() as &dyn crate::db::Store),
            base.keywords(),
            &base.patterns(),
            &self.store.interests()?,
        )?;
        if !w.is_empty() {
            log::info!("watching for {} terms and patterns", w.rules().len());
        }
        *self.watch.write().unwrap_or_else(|e| e.into_inner()) = Arc::new(w);
        Ok(())
    }

    /// The interests clients sent.
    pub fn interests(&self) -> Result<Vec<crate::db::Interest>> {
        self.store.interests()
    }

    /// Keeps an interest and watches for it from now on; true if new.
    pub fn add_interest(&self, kind: &str, value: &str) -> Result<(crate::db::Interest, bool)> {
        let (kind, value) = crate::interests::normalize(kind, value)?;
        let r = self.store.add_interest(&kind, &value)?;
        self.reload_watch()?;
        Ok(r)
    }

    /// Stops watching for an interest; true if there was one.
    pub fn remove_interest(&self, id: i64) -> Result<bool> {
        let removed = self.store.remove_interest(id)?;
        if removed {
            self.reload_watch()?;
        }
        Ok(removed)
    }

    fn profiles(&self) -> &Profiles {
        &self.profiles
    }

    fn save_state(&self, st: &State) {
        let list: Vec<&SourceState> = st.sources.values().collect();
        let write = || -> std::io::Result<()> {
            if let Some(dir) = self
                .settings()
                .state
                .parent()
                .filter(|d| !d.as_os_str().is_empty())
            {
                std::fs::create_dir_all(dir)?;
            }
            let tmp = self.settings().state.with_extension("tmp");
            // Compact: rewritten after every crawl, with thousands of sites.
            std::fs::write(&tmp, serde_json::to_vec(&list)?)?;
            std::fs::rename(tmp, &self.settings().state)
        };
        if let Err(e) = write() {
            log::error!("cannot save {}: {e}", self.settings().state.display());
        }
    }

    /// The sites' scores (the `sites` ranking), read again once a minute.
    fn scores(&self) -> Arc<HashMap<String, f64>> {
        let mut s = lock(&self.scores);
        if now() - s.0 >= 60 {
            match self.store.site_ranking(0) {
                Ok(rows) => {
                    s.1 = Arc::new(rows.into_iter().map(|r| (r.site, r.score)).collect());
                }
                Err(e) => log::warn!("cannot read the site ranking: {e}"),
            }
            s.0 = now();
        }
        Arc::clone(&s.1)
    }

    /// Starts the scheduler and the crawl workers.
    pub fn start(self: &Arc<Self>) {
        if self.running.swap(true, Ordering::SeqCst) {
            return;
        }
        crate::load::set_limits(self.settings().load);
        crate::load::start();
        // The limits reported on /metrics, the same kinds as the Go port's.
        crate::load::report("requests", self.settings().fetchers.max(1));
        crate::load::report("sites", self.settings().workers.max(1));
        crate::load::report("feeds", self.settings().workers.max(1));
        crate::load::report("per_host", self.config().max_per_site);
        crate::frontier::install(self.settings().fetchers);
        let (tx, rx) = mpsc::channel::<String>();
        *lock(&self.jobs) = Some(tx);
        let rx = Arc::new(Mutex::new(rx));
        let workers = self.settings().workers.max(1);
        // Enough threads for the load share's growth; those past the share
        // wait.
        for i in 0..crate::load::most(workers) {
            let d = Arc::clone(self);
            let rx = Arc::clone(&rx);
            std::thread::Builder::new()
                .name(format!("crawl-{i}"))
                .spawn(move || {
                    loop {
                        crate::load::net_gate(i, workers);
                        let job = lock(&rx).recv();
                        match job {
                            Ok(url) => d.run_crawl(&url),
                            Err(_) => break,
                        }
                    }
                })
                .expect("crawl thread");
        }
        // Probes: a homepage fetch for each site never crawled, as many at
        // once as the fetchers' share.
        let fetchers = self.settings().fetchers.max(1);
        for i in 0..crate::load::most(fetchers) {
            let d = Arc::clone(self);
            std::thread::Builder::new()
                .name(format!("probe-{i}"))
                .spawn(move || {
                    loop {
                        crate::load::net_gate(i, fetchers);
                        if !d.probe_next() {
                            std::thread::sleep(Duration::from_secs(5));
                        }
                    }
                })
                .expect("probe thread");
        }
        let d = Arc::clone(self);
        std::thread::Builder::new()
            .name("scheduler".into())
            .spawn(move || d.schedule_loop())
            .expect("scheduler thread");
        let d = Arc::clone(self);
        std::thread::Builder::new()
            .name("expiry".into())
            .spawn(move || d.expiry_loop())
            .expect("expiry thread");
        let d = Arc::clone(self);
        std::thread::Builder::new()
            .name("profiles".into())
            .spawn(move || d.profiles_loop())
            .expect("profiles thread");
        let d = Arc::clone(self);
        std::thread::Builder::new()
            .name("rules".into())
            .spawn(move || d.rules_loop())
            .expect("rules thread");
        let d = Arc::clone(self);
        std::thread::Builder::new()
            .name("feeds".into())
            .spawn(move || d.feed_loop())
            .expect("feed thread");
        if self.settings().stories.is_some() {
            let d = Arc::clone(self);
            std::thread::Builder::new()
                .name("stories".into())
                .spawn(move || d.stories_loop())
                .expect("stories thread");
        }
    }

    /// Learns rules from the site profiles every 10 minutes: stores each
    /// site's, promotes those shared by a platform's sites, and gives the
    /// result back to extraction.
    fn rules_loop(&self) {
        loop {
            if let Err(e) = self.learn_rules() {
                log::warn!("cannot learn rules: {e}");
            }
            let st = lock(&self.state);
            if st.stop {
                return;
            }
            let _ = self.changed.wait_timeout(st, Duration::from_secs(600));
            if lock(&self.state).stop {
                return;
            }
        }
    }

    /// Looks entities up on Wikidata for their profiles, every 10 minutes
    /// a sixth of the hourly number, a second apart: the most named
    /// first, from 3 articles on.
    fn profiles_loop(&self) {
        let mut wikidata: Option<crate::profiles::Wikidata> = None;
        loop {
            let per_hour = self.settings().profile_lookups;
            if per_hour > 0 {
                if wikidata.is_none() {
                    match crate::profiles::Wikidata::new(crate::profiles::API) {
                        Ok(w) => wikidata = Some(w),
                        Err(e) => log::warn!("no Wikidata client: {e}"),
                    }
                }
                if let Some(w) = &wikidata {
                    let todo = self
                        .store
                        .entities_without_profile(3, per_hour.div_ceil(6) as u64)
                        .unwrap_or_default();
                    for e in todo {
                        if lock(&self.state).stop {
                            return;
                        }
                        let found = match w.lookup(&e.entity_type, &e.name) {
                            Ok(f) => f,
                            Err(err) => {
                                // Down or refusing: try again next round.
                                log::debug!("Wikidata lookup of {}: {err}", e.name);
                                metrics::incr("profiles.errors");
                                break;
                            }
                        };
                        match self.store.set_profile(e.id, found.as_ref()) {
                            Ok(true) => metrics::incr("profiles.stored"),
                            Ok(false) => {}
                            Err(err) => log::warn!("cannot store the profile of {}: {err}", e.name),
                        }
                        std::thread::sleep(Duration::from_secs(1));
                    }
                }
            }
            let st = lock(&self.state);
            if st.stop {
                return;
            }
            let _ = self.changed.wait_timeout(st, Duration::from_secs(600));
            if lock(&self.state).stop {
                return;
            }
        }
    }

    /// One round of [`Daemon::rules_loop`].
    pub(crate) fn learn_rules(&self) -> crate::error::Result<usize> {
        let _t = metrics::Timer::new("rules.learn");
        let profiles = self.profiles();
        let learned = profiles.learned_rules();
        for (site, field, pattern, score, pages) in &learned {
            self.store.put_rule(
                &crate::rules::site_scope(site),
                field,
                "css",
                pattern,
                *score,
                *pages,
            )?;
        }
        // Compress: fewer, shorter rules, so more of them are shared.
        let all = self.store.rules(&[])?;
        let compressed = crate::rules::compressions(&all);
        let merged = compressed
            .iter()
            .filter(|c| matches!(c, crate::rules::Change::Remove(_)))
            .count();
        self.store.apply_rule_changes(&compressed)?;
        metrics::add("rules.compressed", merged as u64);
        let all = self.store.rules(&[])?;
        let changes = crate::rules::promotions(&all, &profiles.families());
        let promoted = changes
            .iter()
            .filter(|c| matches!(c, crate::rules::Change::Promote { .. }))
            .count();
        self.store.apply_rule_changes(&changes)?;
        let all = self.store.rules(&[])?;
        metrics::set_gauge("rules.stored", all.len() as f64);
        metrics::add("rules.promoted", promoted as u64);
        let n = all.len();
        profiles.set_rules(all);
        Ok(n)
    }

    /// Deletes articles older than their time to live, every 10 minutes, a
    /// batch at a time so the database is never held long.
    fn expiry_loop(&self) {
        loop {
            if lock(&self.state).stop {
                return;
            }
            // Read each time: a client may change it.
            let Some(ttl) = self.settings().article_ttl else {
                let st = lock(&self.state);
                let _ = self.changed.wait_timeout(st, Duration::from_secs(600));
                continue;
            };
            let before = Utc::now() - chrono::Duration::from_std(ttl).unwrap_or_default();
            let mut gone = 0;
            loop {
                match self.store.expire_articles(before, 500) {
                    Ok(0) => break,
                    Ok(n) => gone += n,
                    Err(e) => {
                        log::warn!("cannot expire articles: {e}");
                        break;
                    }
                }
                if lock(&self.state).stop {
                    return;
                }
            }
            if gone > 0 {
                metrics::add("daemon.articles_expired", gone);
                log::info!("{gone} articles past their time to live deleted");
            }
            let st = lock(&self.state);
            if st.stop {
                return;
            }
            let _ = self.changed.wait_timeout(st, Duration::from_secs(600));
        }
    }

    /// Writes stories every interval: the first run after one interval, so
    /// a starting service crawls first.
    fn stories_loop(&self) {
        let Some((opts, every)) = self.settings().stories.clone() else {
            return;
        };
        loop {
            {
                // `changed` is notified after every crawl, so wait out the
                // whole interval, not just until the next notification.
                let due = std::time::Instant::now() + every;
                let mut st = lock(&self.state);
                loop {
                    if st.stop {
                        return;
                    }
                    let left = due.saturating_duration_since(std::time::Instant::now());
                    if left.is_zero() {
                        break;
                    }
                    st = self.changed.wait_timeout(st, left).unwrap().0;
                }
                if st.paused {
                    continue;
                }
            }
            let _t = metrics::Timer::new("daemon.stories");
            // Stories are matched against what is watched now.
            let mut opts = opts.clone();
            opts.watch = (*self.watch()).clone();
            match crate::stories::run(self.store.as_ref(), &opts) {
                Ok(r) => {
                    metrics::add("daemon.stories_written", r.written.len() as u64);
                    for m in &r.matched {
                        if let Some(n) = self
                            .settings()
                            .notify
                            .story_notice(&m.title, &m.rules, &m.urls)
                        {
                            metrics::incr("daemon.notifications");
                            self.settings().notify.send(&n);
                        }
                    }
                    log::info!(
                        "stories: {} articles embedded, {} tagged, {} groups, {} written",
                        r.embedded,
                        r.tagged,
                        r.groups,
                        r.written.len()
                    );
                }
                Err(e) => {
                    metrics::incr("daemon.stories_errors");
                    log::warn!("stories: {e}");
                }
            }
        }
    }

    /// Reads the feeds as they fall due, each on its own schedule.
    fn feed_loop(&self) {
        loop {
            let paused = {
                let st = lock(&self.state);
                if st.stop {
                    return;
                }
                st.paused
            };
            let due = if paused {
                Vec::new()
            } else {
                self.store
                    .due_feeds(now(), FEEDS_PER_ROUND)
                    .unwrap_or_else(|e| {
                        log::error!("cannot list the feeds due: {e}");
                        Vec::new()
                    })
            };
            if due.is_empty() {
                let st = lock(&self.state);
                if st.stop {
                    return;
                }
                let _ = self.changed.wait_timeout(st, Duration::from_secs(15));
                continue;
            }
            // Feeds of different sites are read at once, as many as the
            // workers; each site's own requests stay within its slots.
            // As many as the load share allows; none while paused.
            let n = crate::load::net_slots(self.settings().workers.max(1));
            if n == 0 {
                std::thread::sleep(Duration::from_secs(2));
                continue;
            }
            if due.len() > n {
                crate::load::waiting();
            }
            let pool = rayon::ThreadPoolBuilder::new().num_threads(n).build();
            let read = |f: crate::db::Feed| {
                if !lock(&self.state).stop {
                    self.read_feed(f);
                }
            };
            match pool {
                Ok(pool) => pool.install(|| {
                    use rayon::prelude::*;
                    due.into_par_iter().for_each(read);
                }),
                Err(_) => due.into_iter().for_each(read),
            }
            if lock(&self.state).stop {
                return;
            }
        }
    }

    /// Keeps the feeds a crawl found: those the site links to and its news
    /// sitemaps (read just now, so next read after the first wait), and
    /// feeds linked from its articles (checked after the first wait too).
    fn keep_feeds(
        &self,
        feeds: &[crate::source::Feed],
        news_sitemaps: &[String],
        linked_feeds: &[(String, String)],
        site: &str,
        from: &str,
    ) {
        let sched = self.settings().feeds;
        let t = now();
        let first = sched.start.as_secs() as i64;
        let mut kept = 0u64;
        let mut keep = |url: &str, kind: &str, title: &str, found_on: &str, next_read: i64| {
            // Feeds of videos, podcasts, puzzles, comments... list no news.
            if crate::feedback::media_link(url) || crate::feedback::comment_feed(url) {
                metrics::incr("daemon.feeds_skipped_media");
                return;
            }
            let f = crate::db::NewFeed {
                url: url.to_string(),
                site: site.to_string(),
                kind: kind.to_string(),
                title: title.to_string(),
                found_on: found_on.to_string(),
                next_read,
                interval: first,
            };
            match self.store.add_feed(&f, false) {
                Ok((_, true)) => {
                    kept += 1;
                    log::info!(
                        "{site}: new feed {url} ({})",
                        if kind.is_empty() { "to check" } else { kind }
                    );
                }
                Ok(_) => {}
                Err(e) => log::warn!("cannot keep the feed {url}: {e}"),
            }
        };
        for f in feeds {
            keep(
                &f.url,
                &f.kind,
                f.title.as_deref().unwrap_or(""),
                from,
                t + first,
            );
        }
        for u in news_sitemaps {
            keep(u, crate::feeds::kind::SITEMAP, "", from, t + first);
        }
        let known: std::collections::BTreeSet<&str> = feeds
            .iter()
            .map(|f| f.url.as_str())
            .chain(news_sitemaps.iter().map(String::as_str))
            .collect();
        let mut linked: Vec<(String, String)> = Vec::new();
        for (u, page) in linked_feeds {
            if !known.contains(u.as_str()) && !linked.iter().any(|(x, _)| x == u) {
                linked.push((u.clone(), page.clone()));
            }
        }
        // Checked after the first wait: the site's own feeds and other
        // sites' first passes go first.
        for (u, page) in linked.into_iter().take(MAX_LINKED_FEEDS) {
            keep(&u, "", "", &page, t + first);
        }
        metrics::add("daemon.feeds_found", kept);
    }

    /// Keeps feed links a crawl did not check, to be read when due: the feed
    /// reader checks them then, and drops those that are not feeds.
    fn keep_unchecked_feeds(&self, urls: &[String], site: &str, from: &str) {
        let next = now() + self.settings().feeds.start.as_secs() as i64;
        for u in urls
            .iter()
            .filter(|u| !crate::feedback::media_link(u) && !crate::feedback::comment_feed(u))
        {
            let f = crate::db::NewFeed {
                url: u.clone(),
                site: site.to_string(),
                kind: String::new(),
                title: String::new(),
                found_on: from.to_string(),
                next_read: next,
                interval: self.settings().feeds.start.as_secs() as i64,
            };
            if let Err(e) = self.store.add_feed(&f, false) {
                log::error!("cannot save the feed {u}: {e}");
            }
        }
    }

    /// Reads a feed: its new articles are downloaded and stored, and its
    /// next read is scheduled from how many it brought.
    fn read_feed(&self, mut f: crate::db::Feed) {
        use crate::network;
        // The feeds of a paused site wait with it.
        let paused = lock(&self.state)
            .sources
            .values()
            .any(|s| s.paused && site_of(&s.url) == f.site);
        if paused {
            f.next_read = now() + 600;
            if let Err(e) = self.store.update_feed(&f) {
                log::error!("cannot save the feed {}: {e}", f.url);
            }
            return;
        }
        // Kept before comment feeds were told apart: dropped now.
        if crate::feedback::comment_feed(&f.url) {
            f.disabled = true;
            if let Err(e) = self.store.update_feed(&f) {
                log::error!("cannot save the feed {}: {e}", f.url);
            }
            return;
        }
        let _t = metrics::Timer::new("daemon.feed_read");
        let mut req = network::FetchRequest::get(&f.url);
        // News sitemaps may be gzip files.
        req.allow_binary = f.kind == crate::feeds::kind::SITEMAP || f.url.ends_with(".gz");
        if !f.etag.is_empty() {
            req.headers.push(("If-None-Match".into(), f.etag.clone()));
        }
        if !f.last_modified.is_empty() {
            req.headers
                .push(("If-Modified-Since".into(), f.last_modified.clone()));
        }
        let sched = self.settings().feeds;
        let cur = Duration::from_secs(f.interval.max(0) as u64);
        let mut new = 0;
        let mut backlog = 0;
        let mut backlog_watched = 0;
        let mut failed = false;
        let mut outage = false;
        let mut hits = Vec::new();
        match network::fetch(&req, &self.config()) {
            Err(crate::Error::HostBackoff(_, secs)) => {
                // The site asked us to wait: not the feed's fault.
                f.next_read = now() + secs as i64 + 5;
                if let Err(e) = self.store.update_feed(&f) {
                    log::error!("cannot save the feed {}: {e}", f.url);
                }
                return;
            }
            Err(e) => {
                failed = true;
                outage = true;
                f.last_status = 0;
                f.last_error = e.to_string();
            }
            Ok(r) if r.status == 304 => {
                f.last_status = 304;
                metrics::incr("daemon.feed_not_modified");
            }
            Ok(r) if r.status >= 400 => {
                failed = true;
                outage = r.status >= 500;
                f.last_status = r.status as i64;
                f.last_error = format!("HTTP {}", r.status);
            }
            Ok(r) => {
                f.last_status = r.status as i64;
                match crate::feeds::parse(&crate::sitemap::body_text(&r.body, r.content_type())) {
                    None => {
                        failed = true;
                        f.last_error = "not a feed".into();
                    }
                    Some(p) => {
                        f.kind = p.kind.to_string();
                        if f.title.is_empty() {
                            f.title = p.title;
                        }
                        f.etag = r.header("etag").unwrap_or_default().to_string();
                        f.last_modified = r.header("last-modified").unwrap_or_default().to_string();
                        f.last_items = p.items.len() as i64;
                        match self.read_items(&f, p.items) {
                            Ok(res) => {
                                new = res.new;
                                backlog = res.backlog;
                                backlog_watched = res.backlog_watched;
                                hits = res.hits;
                            }
                            Err(e) => {
                                failed = true;
                                f.last_error = e.to_string();
                            }
                        }
                    }
                }
            }
        }
        f.reads += 1;
        f.last_read = Some(Utc::now());
        if failed {
            f.failures += 1;
            metrics::incr("daemon.feed_errors");
            // A link that only looked like a feed, and a feed gone for good,
            // are not read again; one whose site is down (no answer, a
            // server error) is kept however long that lasts.
            if drop_feed(f.kind.is_empty(), f.failures.max(0) as u32, outage) {
                f.disabled = true;
                log::info!("feed {} dropped: {}", f.url, f.last_error);
            }
        } else {
            if f.failures >= 3 {
                log::info!("feed {} is back after {} failed reads", f.url, f.failures);
            }
            f.failures = 0;
            f.last_error.clear();
        }
        // Items left for the next read must be fetched again: a 304 to
        // the conditional request would hide them until the feed changed.
        if backlog > 0 {
            f.etag.clear();
            f.last_modified.clear();
        }
        f.last_new = new as i64;
        f.new_total += new as i64;
        let watching = !self.watch().is_empty();
        let wait = if !failed
            && follow_up(new, hits.len() as u64, backlog, backlog_watched, watching)
            && site_has_room(&f.site)
        {
            BACKLOG_WAIT
        } else if outage && f.failures >= 3 {
            // Down for a while: tried less and less often, up to a day.
            retry_wait(f.failures.max(0) as u32).min(self.settings().down_retry_max)
        } else {
            sched.next(cur, new, failed)
        };
        f.interval = wait.as_secs() as i64;
        f.next_read = now() + f.interval;
        if let Err(e) = self.store.update_feed(&f) {
            log::error!("cannot save the feed {}: {e}", f.url);
        }
        log::info!(
            "feed {}: {} items, {new} new; next read in {}s",
            f.url,
            f.last_items,
            f.interval
        );
        metrics::add("daemon.feed_articles_new", new);
        if self.settings().stories.is_some() {
        } else if let Some(n) = self.settings().notify.notice(&f.url, &f.site, &hits) {
            metrics::incr("daemon.notifications");
            self.settings().notify.send(&n);
        }
    }

    /// Downloads and stores the articles of a feed not stored yet, the
    /// newest first, at most the daemon's limit.
    fn read_items(
        &self,
        f: &crate::db::Feed,
        items: Vec<crate::feeds::Item>,
    ) -> Result<CrawlResult> {
        let home = crate::urls::home_page(&f.found_on)
            .or_else(|| crate::urls::home_page(&f.url))
            .unwrap_or_else(|| f.url.clone());
        let mut c = (*self.config()).clone();
        c.memorize_articles = false;
        c.block_model = self.model.read().unwrap().clone();
        let mut src = Source::new(&home, c)?;
        let mut items = items;
        items.sort_by_key(|i| std::cmp::Reverse(i.published));
        let published: HashMap<String, chrono::DateTime<Utc>> = items
            .iter()
            .filter_map(|i| Some((crate::urls::prepare_url(&i.url, Some(&f.url)), i.published?)))
            .collect();
        let found = items.len() as u64;
        let mut seen = std::collections::BTreeSet::new();
        let mut candidates = Vec::new();
        for i in items {
            let url = crate::urls::prepare_url(&i.url, Some(&f.url));
            if !seen.insert(url.clone()) || !crate::urls::valid_url(&url) {
                continue;
            }
            // Videos, galleries and podcasts are not articles.
            if !crate::feedback::skip_link(&url) {
                candidates.push((url, i));
            }
        }
        let urls: Vec<&str> = candidates.iter().map(|(u, _)| u.as_str()).collect();
        let known = self.store.known_urls(&urls)?;
        let mut fresh = Vec::new();
        for (url, i) in &candidates {
            if known.contains(url) {
                continue;
            }
            if let Some(a) = src.new_article(url, &f.url, &i.title) {
                fresh.push(a);
            }
        }
        // The newest first; when watching, those whose titles name a
        // watched term before them all.
        let watch = self.watch();
        let watch = &*watch;
        if !watch.is_empty() {
            fresh.sort_by_key(|a| title_rank(watch, &a.title));
        }
        let take = FEED_ITEMS_PER_READ.min(self.settings().limit.max(1) as usize);
        let backlog = fresh.len().saturating_sub(take) as u64;
        let backlog_watched = if watch.is_empty() {
            0
        } else {
            fresh
                .iter()
                .skip(take)
                .filter(|a| title_rank(watch, &a.title) == 0)
                .count() as u64
        };
        fresh.truncate(take);
        if fresh.is_empty() {
            return Ok(CrawlResult {
                found,
                ..Default::default()
            });
        }
        src.link_priority = link_priority(watch, &fresh, crate::frontier::FEED_ITEM, &published);
        src.articles = fresh;
        let (mut r, _) = self.stream_articles(&f.site, &mut src);
        r.found = found;
        r.backlog = backlog;
        r.backlog_watched = backlog_watched;
        Ok(r)
    }

    /// Waits until saved articles' topics, publishers and entities are
    /// written.
    pub fn flush_writes(&self) {
        self.writer.flush();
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
                    // A site never crawled waits for its probe.
                    if s.paused || s.crawling || (s.crawls == 0 && s.probed == 0) {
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
            // The best-ranked sites first (by score, in coarse steps), then
            // the least recently crawled; among those never crawled, an
            // order that differs from one start to the next, so no site is
            // always last.
            let scores = self.scores();
            due.sort_by_key(|u| {
                let s = &st.sources[u];
                let score = scores.get(&site_of(u)).copied().unwrap_or(0.0);
                (
                    std::cmp::Reverse((score.ln_1p() * 4.0) as i64),
                    s.last_crawl,
                    std::cmp::Reverse((s.probe_score * 10.0) as i64),
                    rotation(u),
                )
            });
            if due.len() > self.settings().workers {
                crate::load::waiting();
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

    /// Probes the next site never crawled nor probed: one fetch of its
    /// homepage says whether it is up, and how promising (see
    /// [`SourceState::probe_score`]). False when none is left.
    fn probe_next(&self) -> bool {
        static PROBES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let url = {
            let mut st = lock(&self.state);
            if st.stop || st.paused {
                return false;
            }
            let Some(s) = st
                .sources
                .values_mut()
                .find(|s| !s.paused && !s.probing && s.crawls == 0 && s.probed == 0)
            else {
                return false;
            };
            s.probing = true;
            s.url.clone()
        };
        let config = self.config();
        let mut res = crate::network::fetch(&crate::network::FetchRequest::get(&url), &config);
        // A failed TLS handshake: the site may serve plain http only.
        if let (Err(e), Some(plain)) = (&res, url.strip_prefix("https://"))
            && tls_failure(&e.to_string())
        {
            let again = crate::network::fetch(
                &crate::network::FetchRequest::get(&format!("http://{plain}")),
                &config,
            );
            if again.as_ref().is_ok_and(|r| r.status < 400) {
                metrics::incr("daemon.probes_plain_http");
                res = again;
            }
        }
        let (err, score) = match res {
            Ok(r) if (200..400).contains(&r.status) => {
                (String::new(), self.probe_score(&url, &r.text()))
            }
            Ok(r) => (format!("status {}", r.status), 0.0),
            Err(e) => (e.to_string(), 0.0),
        };
        metrics::incr(if err.is_empty() {
            "daemon.probes_up"
        } else {
            "daemon.probes_down"
        });
        let mut st = lock(&self.state);
        if let Some(s) = st.sources.get_mut(&url) {
            s.probing = false;
            s.probed = now().max(1);
            s.probe_score = score;
            if !err.is_empty() {
                // Down, or up and refusing: counted as a failed crawl,
                // tried again later.
                s.probe_error = err.clone();
                if refusal(&err) {
                    s.blocked = err;
                    s.last_error.clear();
                } else {
                    s.last_error = err;
                }
                s.failures += 1;
                s.next_crawl = now() + 6 * 3600;
            } else {
                s.blocked.clear();
            }
        }
        let n = PROBES.fetch_add(1, Ordering::Relaxed) + 1;
        if n.is_multiple_of(100) {
            self.save_state(&st);
        }
        self.changed.notify_all();
        true
    }

    /// What a homepage promises: the sum of the link model's best twenty
    /// values of its links on the same site, and two for each anchor whose
    /// text names a watched term.
    fn probe_score(&self, url: &str, html: &str) -> f64 {
        let doc = crate::dom::Document::parse(html);
        let site = site_of(url);
        let watch = self.watch();
        let watching = !watch.is_empty();
        let mut values = Vec::new();
        let mut watched = 0.0;
        for a in doc.find_all(doc.root(), "a") {
            let Some(href) = doc.attr(a, "href") else {
                continue;
            };
            let link = crate::urls::urljoin_if_valid(url, href);
            if link.is_empty() || site_of(&link) != site || link == url {
                continue;
            }
            values.push(self.profiles.link_value(&link, url, watching));
            if watching && !watch.matches_text(&doc.text(a)).is_empty() {
                watched += 2.0;
            }
        }
        values.sort_by(|a, b| b.total_cmp(a));
        values.iter().take(20).sum::<f64>() + watched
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
        // A site that is down, or asked us to wait, is crawled again when
        // its pause ends.
        let mut paused = None;
        let (r, err) = match res {
            Ok(r) => (r, String::new()),
            Err(e) => {
                if let crate::Error::HostBackoff(_, secs) = &e {
                    paused = Some(Duration::from_secs(secs + 5));
                }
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
            hits: r.hits.len() as i64,
            metrics: serde_json::json!({"url": url, "counters": delta, "error": err}),
        };
        if let Err(e) = self.store.record_crawl(&run) {
            log::error!("cannot record the crawl of {url}: {e}");
        }
        if !self.watch().is_empty() && err.is_empty() {
            self.profiles()
                .record_crawl_matches(&site, r.hits.len() as u64);
        }
        let settings = self.settings();
        let notify = &settings.notify;
        // With stories on, users are notified of matching stories; matching
        // articles still teach the crawler (above).
        if self.settings().stories.is_some() {
        } else if let Some(n) = notify.notice(url, &site, &r.hits) {
            metrics::incr("daemon.notifications");
            notify.send(&n);
        }
        if let Err(e) = self.profiles().save() {
            log::error!("cannot save the profiles: {e}");
        }
        self.save_edges();
        let s = self.settings();
        let (own, fixed) = lock(&self.state)
            .sources
            .get(url)
            .map(|x| (x.interval, x.fixed))
            .unwrap_or_default();
        let base = if own > 0 {
            Duration::from_secs(own as u64 * 60)
        } else {
            s.interval
        };
        let wait = if fixed {
            base.max(s.min_interval)
        } else {
            // The site's own interval widens the upper bound if above it;
            // it is never below the lower one (`clamp` panics then).
            let max = s.max_interval.max(base).max(s.min_interval);
            self.profiles()
                .next_interval(&site, base, s.min_interval, max)
        };
        let mut st = lock(&self.state);
        if let Some(src) = st.sources.get_mut(url) {
            // A crawl that failed or found nothing (the network or the site
            // was down) is tried again soon, then less and less often.
            let failed = !err.is_empty() || r.found == 0;
            if !failed && src.failures >= 3 {
                log::info!("{url} is back after {} failed crawls", src.failures);
            }
            src.failures = if failed { src.failures + 1 } else { 0 };
            // A site that did not answer may be down for minutes or
            // weeks: tried again soon, then less and less often, up to
            // `down_retry_max`, and never dropped. One that answered but
            // had nothing new keeps within its usual interval.
            let wait = match paused {
                Some(p) => p,
                None if !err.is_empty() => {
                    retry_wait(src.failures).min(self.settings().down_retry_max)
                }
                None if failed => retry_wait(src.failures).min(wait),
                None => wait,
            };
            // Zero intervals would crawl the site over and over; a pass
            // that left new links is followed by another soon.
            let watching = !self.watch().is_empty();
            let wait = if !failed
                && follow_up(
                    r.new,
                    r.hits.len() as u64,
                    r.backlog,
                    r.backlog_watched,
                    watching,
                )
                && site_has_room(&site)
            {
                BACKLOG_WAIT
            } else {
                wait.max(MIN_WAIT)
            };
            src.crawling = false;
            src.crawls += 1;
            src.last_crawl = started.timestamp();
            src.last_found = r.found;
            src.last_new = r.new;
            src.last_hits = r.hits.len() as u64;
            if refusal(&err) {
                src.blocked = err;
                src.last_error.clear();
            } else {
                if err.is_empty() {
                    src.blocked.clear();
                }
                src.last_error = err;
            }
            src.next_crawl = if std::mem::take(&mut src.again) {
                now()
            } else {
                now() + wait.as_secs() as i64
            };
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

    /// Learns the body model from the pages crawled from now on, and
    /// extracts with the model it learned before, if any.
    pub fn set_learner(&self, learner: Arc<Learner>) {
        if let Some(m) = learner.current() {
            log::info!("body model: {}", m.trained_on);
            *self.model.write().unwrap() = Some(m);
        }
        *self.learner.lock().unwrap() = Some(learner);
    }

    /// Retrains the body model on a thread of its own if enough new
    /// labelled pages came in; crawls use a kept model from then on.
    fn train_body_model(&self, l: &Arc<Learner>) {
        let model = self.model.clone();
        l.train_in_background((*self.config()).clone(), move |m| {
            log::info!("body model replaced: {}", m.trained_on);
            *model.write().unwrap() = Some(m);
        });
    }

    fn learner(&self) -> Option<Arc<Learner>> {
        self.learner.lock().unwrap().clone()
    }

    /// Crawls one source and stores the articles not stored yet. The
    /// database, not the URL memo, says what was seen before.
    pub fn crawl(&self, spec: &SourceState) -> Result<CrawlResult> {
        let _t = metrics::Timer::new("daemon.crawl");
        let mut c = (*self.config()).clone();
        c.memorize_articles = false;
        c.block_model = self.model.read().unwrap().clone();
        // A crawl's requests go first to articles: a few sections, the most
        // productive, and a few feeds checked; the other feeds are kept for
        // the feed reader, which checks them on its own schedule.
        let first = spec.crawls == 0;
        // Sites due now or soon (within the shortest interval), this one
        // included: they share the workers' time, so a crawl of one takes
        // its share and every site gets its turn before the first is
        // crawled deeply.
        let due = {
            let soon = now() + self.settings().min_interval.as_secs() as i64;
            lock(&self.state)
                .sources
                .values()
                .filter(|s| !s.paused && (s.crawling || s.next_crawl <= soon))
                .count()
        };
        // A site whose last crawl found no watched article takes half.
        let quiet = !self.watch().is_empty() && spec.crawls > 0 && spec.last_hits == 0;
        let due = if quiet { due * 2 } else { due };
        let (_, sections) = fair_share(
            0,
            if first {
                FIRST_CRAWL_SECTIONS
            } else {
                MAX_SECTIONS_PER_CRAWL
            },
            self.settings().workers,
            due,
        );
        c.max_categories = c.max_categories.min(sections);
        c.max_feeds = c.max_feeds.min(MAX_FEEDS_PER_CRAWL);
        // A site crawled before has its feeds and sitemaps stored, read on
        // their own schedule: looking for them again on every pass cost
        // more requests than the articles it found (round 38: 181 of 500).
        c.discover_feeds = spec.crawls == 0
            || self
                .store
                .feeds(Some(&site_of(&spec.url)), 1)
                .map_or(true, |f| f.is_empty());
        let site = site_of(&spec.url);
        // A follow-up pass takes the links the last one left, ranked
        // already; otherwise the home page and sections are read.
        let pending = lock(&self.pending)
            .remove(&spec.url)
            .filter(|(t, _)| !first && now() - t < PENDING_TTL);
        let resumed = pending.is_some();
        let mut src = Source::new(&spec.url, c)?;
        match pending {
            Some((_, links)) => src.articles = links,
            None => {
                src.build(None, spec.only_homepage, false)?;
                self.keep_feeds(&src.feeds, &src.news_sitemaps, &[], &site, &spec.url);
                self.keep_unchecked_feeds(&src.unchecked_feeds, &site, &spec.url);
            }
        }
        let found = src.size() as u64;
        let links: Vec<crate::Article> = std::mem::take(&mut src.articles)
            .into_iter()
            .filter(|a| !crate::feedback::skip_link(&a.url))
            .collect();
        let urls: Vec<&str> = links.iter().map(|a| a.url.as_str()).collect();
        let known = self.store.known_urls(&urls)?;
        let mut fresh: Vec<crate::Article> = links
            .into_iter()
            .filter(|a| !known.contains(&a.url))
            .collect();
        metrics::add("daemon.articles_known", found - fresh.len() as u64);
        let limit = if spec.limit > 0 {
            spec.limit
        } else {
            self.settings().limit
        } as usize;
        let limit = if first {
            limit.min(FIRST_CRAWL_LINKS)
        } else if spec.limit == 0 {
            // A yield budget: sites that give more relevant articles get
            // more of their links fetched, quiet ones fewer.
            let scores = self.scores();
            yield_budget(limit, scores.get(&site_of(&spec.url)).copied(), &scores)
        } else {
            limit
        };
        let (limit, _) = fair_share(limit, 0, self.settings().workers, due);
        // Within the limit, the links worth most go first: likely
        // articles, likely matches of the watch rules, fresh; when
        // watching, those whose titles name a watched term before all.
        let watch = self.watch();
        let watch = &*watch;
        let profiles = &self.profiles;
        if fresh.len() > limit && !resumed {
            profiles.rank_links(&mut fresh, !watch.is_empty());
            if !watch.is_empty() {
                fresh.sort_by_key(|a| title_rank(watch, &a.title));
            }
        }
        // Links into the edition of another language go last (round 56: a
        // French site's English edition took most of its requests).
        if let Some(lang) = site_language(&site, &src.html)
            && !resumed
        {
            fresh.sort_by_key(|a| other_language(&a.url, &lang));
        }
        let left = fresh.split_off(limit.min(fresh.len()));
        let backlog = left.len() as u64;
        let backlog_watched = if watch.is_empty() {
            0
        } else {
            left.iter()
                .filter(|a| title_rank(watch, &a.title) == 0)
                .count() as u64
        };
        if !left.is_empty() {
            // Bounded with many sites: the best-ranked links of each, and
            // none older than PENDING_TTL.
            let mut left = left;
            left.truncate(PENDING_LINKS);
            let mut p = lock(&self.pending);
            let t = now();
            p.retain(|_, (at, _)| t - *at < PENDING_TTL);
            p.insert(spec.url.clone(), (t, left));
            metrics::set_gauge("daemon.pending_sites", p.len() as f64);
        }
        let new_links = fresh.len();
        // The better the site ranks, the sooner its links: up to
        // PRODUCTIVE, half of it at a score of 5 (one watched match per
        // crawl).
        let score = self
            .scores()
            .get(&site_of(&spec.url))
            .copied()
            .unwrap_or(0.0);
        let base = (crate::frontier::PRODUCTIVE as f64 * score / (score + 5.0)) as i64;
        let published: HashMap<String, chrono::DateTime<Utc>> = src
            .sitemap_entries
            .iter()
            .filter_map(|e| Some((e.url.clone(), e.published?)))
            .collect();
        src.link_priority = link_priority(watch, &fresh, base, &published);
        src.articles = fresh;
        let (mut r, s) = self.stream_articles(&site, &mut src);
        let (downloaded, parsed) = (s.downloaded, s.kept);
        log::info!(
            "{}: {found} links{}, {new_links} new, {} fetched, {downloaded} downloaded, {parsed} parsed",
            spec.url,
            if resumed {
                " (left by the last pass)"
            } else {
                ""
            },
            s.fetched
        );
        // Article pages link feeds too (a section's, say): kept to check.
        self.keep_feeds(&[], &[], &s.linked, &site, &spec.url);
        r.found = found;
        r.backlog = backlog;
        r.backlog_watched = backlog_watched;
        Ok(r)
    }

    /// Where the graph's learned edges are kept: beside the profiles.
    pub(crate) fn edges_path(&self) -> Option<std::path::PathBuf> {
        let p = self.profiles();
        p.path().map(|p| p.with_file_name("edges.json"))
    }

    /// Saves the graph's edges, if it has run.
    fn save_edges(&self) {
        if let (Some(g), Some(path)) = (self.flow.get(), self.edges_path())
            && let Err(e) = g.weights().save(&path)
        {
            log::warn!("cannot save the edges: {e}");
        }
    }

    /// Downloads the articles of `src` and sends each through the crawl's
    /// graph (parse → keep) as its page comes; returns when all are stored
    /// or dropped.
    fn stream_articles(&self, site: &str, src: &mut Source) -> (CrawlResult, Streamed) {
        let g = self.flow();
        let ctx = crawl_flow::Ctx::new(site, g.weights());
        let (mut fetched, mut downloaded) = (0, 0);
        src.stream_articles(|a| {
            fetched += 1;
            if !a.html.is_empty() {
                downloaded += 1;
            }
            // Refused only when the graph stops; the item counts itself out.
            let _ = g.send("collect/parse", crawl_flow::Item::new(a, &ctx));
        });
        if !ctx.wait(crawl_flow::CRAWL_WAIT) {
            log::warn!(
                "{site}: articles still on their way after {:?}",
                crawl_flow::CRAWL_WAIT
            );
        }
        let kept = ctx.kept.load(Ordering::Relaxed);
        src.config.profiles.record_crawl(site, kept);
        metrics::add("source.articles_kept", kept);
        let r = std::mem::take(&mut *lock(&ctx.result));
        metrics::add("daemon.articles_new", r.new);
        if let Some(l) = self.learner() {
            self.train_body_model(&l);
        }
        let linked = std::mem::take(&mut *lock(&ctx.linked));
        (
            r,
            Streamed {
                fetched,
                downloaded,
                kept,
                linked,
            },
        )
    }

    /// Enriches one parsed article of `site` and checks it against the
    /// watch rules (CPU only): what storing it then needs.
    fn check_one(
        &self,
        site: &str,
        a: &mut crate::Article,
        learner: Option<&Learner>,
        watch: &crate::watch::Watch,
    ) -> (Option<crate::insight::Enrichment>, Vec<String>) {
        let enrich = crate::spans::Timer::new(&a.url, "enrich");
        if let Err(e) = a.nlp() {
            log::debug!("nlp of {} failed: {e}", a.url);
        }
        if let Some(l) = learner {
            l.collect(a, &self.config());
        }
        // Worked out here; written by the background writer.
        let prepared = crate::insight::prepare(a);
        enrich.end();
        // Every article checked trains the site's interest model.
        let matching = crate::spans::Timer::new(&a.url, "match");
        let rules = watch.matches(a);
        matching.end();
        if !watch.is_empty() {
            let from = a.discovered_from.as_deref().unwrap_or_default();
            self.profiles
                .learn_interest(site, &a.url, from, !rules.is_empty());
        }
        (prepared, rules)
    }

    /// Hands a stored article's enrichment to the writer and adds it to
    /// `r`.
    fn record_saved(
        &self,
        a: &crate::Article,
        saved: Result<i64>,
        prepared: Option<crate::insight::Enrichment>,
        rules: Vec<String>,
        r: &mut CrawlResult,
    ) {
        if let (Ok(id), Some(e)) = (&saved, prepared) {
            self.writer.send(*id, e, &a.url);
        }
        crate::spans::finish(
            &a.url,
            match &saved {
                Ok(_) if !rules.is_empty() => "saved_watched",
                Ok(_) => "saved",
                Err(_) => "error_store",
            },
        );
        match saved {
            Ok(_) => {
                r.new += 1;
                r.titles.push(a.title.clone());
                if !rules.is_empty() {
                    metrics::incr("daemon.watch_matches");
                    r.hits.push(crate::notify::Hit {
                        title: a.title.clone(),
                        url: a.url.clone(),
                        rules,
                    });
                }
            }
            Err(e) => {
                r.errors += 1;
                metrics::incr("daemon.store_errors");
                log::warn!("cannot store {}: {e}", a.url);
            }
        }
    }

    /// The crawl's graph of nodes (parse → enrich → store), built when
    /// first used.
    fn flow(&self) -> Arc<crate::flow::Graph<crawl_flow::Item>> {
        Arc::clone(self.flow.get_or_init(|| {
            let g = crawl_flow::build(self.me.clone());
            if let Some(p) = self.edges_path() {
                g.weights().restore(&p);
            }
            g
        }))
    }

    /// Adds a site to crawl, or changes the settings of one already there.
    /// `url` may be a bare domain such as `example.com`.
    pub fn add_source(&self, url: &str, o: &SourceOptions) -> Result<SourceState> {
        let url = site_url(url)?;
        let mut st = lock(&self.state);
        if let Some(s) = st.sources.get(&url).filter(|s| s.rejected) {
            return Err(crate::Error::Daemon(format!(
                "{url} is rejected{}; approve it first",
                if s.reason.is_empty() {
                    String::new()
                } else {
                    format!(" ({})", s.reason)
                }
            )));
        }
        let s = st
            .sources
            .entry(url.clone())
            .or_insert_with(|| SourceState {
                url: url.clone(),
                ..Default::default()
            });
        s.only_homepage = o.only_homepage;
        s.limit = o.limit;
        let was = s.interval;
        s.interval = o.interval;
        s.fixed = o.fixed;
        // A shorter interval than before takes effect now, not after the
        // wait already scheduled.
        if s.interval > 0 && (was == 0 || s.interval < was) && s.next_crawl > 0 {
            let min = self.settings().min_interval.as_secs() as i64;
            let at = s.last_crawl + (s.interval as i64 * 60).max(min);
            s.next_crawl = s.next_crawl.min(at.max(now()));
        }
        let out = s.clone();
        self.save_state(&st);
        self.changed.notify_all();
        Ok(out)
    }

    /// Downloads and stores articles a client sends, and adds their sites
    /// as sources unless `no_sources`.
    pub fn add_articles(&self, q: pb::AddArticlesRequest) -> Result<pb::AddArticlesReply> {
        use rayon::prelude::*;
        if q.articles.len() > MAX_ADD_ARTICLES {
            return Err(crate::Error::Daemon(format!(
                "{} articles; send at most {MAX_ADD_ARTICLES} at a time",
                q.articles.len()
            )));
        }
        let _t = metrics::Timer::new("daemon.add_articles");
        let mut reply = pb::AddArticlesReply::default();
        let mut todo: Vec<(usize, crate::Article)> = Vec::new();
        let mut sites: Vec<String> = Vec::new();
        for lead in &q.articles {
            let url = crate::urls::prepare_url(&lead.url, None);
            let mut done = pb::AddedArticle {
                url: url.clone(),
                ..Default::default()
            };
            let site = crate::urls::home_page(&lead.site).or_else(|| crate::urls::home_page(&url));
            if let Some(s) = site
                && !sites.contains(&s)
            {
                sites.push(s);
            }
            if !url.starts_with("http") {
                done.status = "failed".into();
                done.error = "not a web address".into();
            } else if self.is_rejected(&url) {
                done.status = "rejected".into();
                done.error = format!("{} is rejected", site_of(&url));
            } else if let Some(m) = self.store.get_by_url(&url)? {
                done.status = "known".into();
                done.id = m.id;
            } else {
                match crate::Article::with_config(&url, (*self.config()).clone()) {
                    Ok(a) => todo.push((reply.articles.len(), a)),
                    Err(e) => {
                        done.status = "failed".into();
                        done.error = e.to_string();
                    }
                }
            }
            reply.articles.push(done);
        }
        let threads = self.config().number_threads.max(1);
        let work = |v: &mut Vec<(usize, crate::Article)>| {
            v.par_iter_mut().for_each(|(_, a)| {
                a.download();
                if let Err(e) = a.parse() {
                    log::debug!("parse of {} failed: {e}", a.url);
                }
            })
        };
        match rayon::ThreadPoolBuilder::new().num_threads(threads).build() {
            Ok(p) => p.install(|| work(&mut todo)),
            Err(_) => work(&mut todo),
        }
        let watch = self.watch();
        let watch = &*watch;
        for (i, mut a) in todo {
            let done = &mut reply.articles[i];
            if !a.is_parsed {
                done.status = "failed".into();
                done.error = a
                    .download_exception_msg
                    .clone()
                    .unwrap_or_else(|| "not downloaded".into());
                continue;
            }
            if let Err(e) = a.nlp() {
                log::debug!("nlp of {} failed: {e}", a.url);
            }
            if !watch.is_empty() {
                let matched = !watch.matches(&a).is_empty();
                self.profiles()
                    .learn_interest(&site_of(&a.url), &a.url, "", matched);
            }
            match self.store.save(&a) {
                Ok(id) => {
                    done.status = "stored".into();
                    done.id = id;
                    metrics::incr("daemon.articles_added");
                }
                Err(e) => {
                    done.status = "failed".into();
                    done.error = e.to_string();
                }
            }
        }
        if !q.no_sources {
            for site in sites {
                let Ok(key) = site_url(&site) else { continue };
                if lock(&self.state).sources.contains_key(&key) {
                    continue;
                }
                match self.add_source(&site, &SourceOptions::default()) {
                    Ok(s) => reply.sources_added.push(s.url),
                    Err(e) => log::warn!("cannot add {site}: {e}"),
                }
            }
        }
        if let Err(e) = self.profiles().save() {
            log::error!("cannot save the profiles: {e}");
        }
        Ok(reply)
    }

    /// Adds a source with default settings unless it is there already, so
    /// settings changed with [`Daemon::add_source`] survive restarts.
    pub fn ensure_source(&self, url: &str) -> Result<()> {
        let key = site_url(url)?;
        if lock(&self.state).sources.contains_key(&key) || self.is_rejected(&key) {
            return Ok(());
        }
        self.add_source(url, &SourceOptions::default()).map(|_| ())
    }

    pub fn remove_source(&self, url: &str) -> bool {
        let mut st = lock(&self.state);
        let removed = st.sources.remove(url).is_some()
            || st
                .sources
                .remove(&crate::urls::prepare_url(url, None))
                .is_some()
            || site_url(url).is_ok_and(|k| st.sources.remove(&k).is_some());
        self.save_state(&st);
        drop(st);
        if removed {
            // Its feeds go with it.
            let site = site_of(&site_url(url).unwrap_or_else(|_| url.to_string()));
            for f in self.store.feeds(Some(&site), 10_000).unwrap_or_default() {
                let _ = self.store.disable_feed(&f.url);
            }
        }
        removed
    }

    /// Whether a site (any URL of it) is rejected.
    pub fn is_rejected(&self, url: &str) -> bool {
        let site = site_of(url);
        lock(&self.state)
            .sources
            .values()
            .any(|s| s.rejected && site_of(&s.url) == site)
    }

    /// Adds many sites with one write of the state: crawled with
    /// `approve`, else paused to approve later. Rejected sites stay so.
    pub fn import_sources(&self, q: &pb::ImportSourcesRequest) -> pb::ImportSourcesReply {
        let mut r = pb::ImportSourcesReply::default();
        let mut st = lock(&self.state);
        for site in &q.sites {
            let Ok(url) = site_url(site.url.trim()) else {
                r.invalid.push(site.url.clone());
                continue;
            };
            match st.sources.get_mut(&url) {
                Some(s) if s.rejected => r.rejected += 1,
                Some(s) => {
                    r.known += 1;
                    if q.approve {
                        s.paused = false;
                    }
                    if s.title.is_empty() {
                        s.title = site.title.trim().to_string();
                    }
                    if s.country.is_empty() {
                        s.country = site.country.trim().to_uppercase();
                    }
                }
                None => {
                    st.sources.insert(
                        url.clone(),
                        SourceState {
                            url,
                            paused: !q.approve,
                            title: site.title.trim().to_string(),
                            country: site.country.trim().to_uppercase(),
                            ..Default::default()
                        },
                    );
                    if q.approve {
                        r.active += 1;
                    } else {
                        r.paused += 1;
                    }
                }
            }
        }
        self.save_state(&st);
        drop(st);
        metrics::add("daemon.sources_imported", (r.active + r.paused) as u64);
        self.changed.notify_all();
        r
    }

    /// Marks a site invalid: kept, but never crawled, its feeds no longer
    /// read, and never added again (by imports or articles clients send)
    /// until approved. `purge` deletes its stored articles too. False if
    /// the server did not have it; it is rejected all the same.
    pub fn reject_source(
        &self,
        url: &str,
        reason: &str,
        purge: bool,
    ) -> Result<pb::RejectSourceReply> {
        let key = site_url(url)?;
        let mut st = lock(&self.state);
        let had = st.sources.contains_key(&key);
        let s = st
            .sources
            .entry(key.clone())
            .or_insert_with(|| SourceState {
                url: key.clone(),
                ..Default::default()
            });
        s.rejected = true;
        s.paused = true;
        s.reason = reason.trim().to_string();
        self.save_state(&st);
        drop(st);
        let site = site_of(&key);
        for f in self.store.feeds(Some(&site), 10_000).unwrap_or_default() {
            let _ = self.store.disable_feed(&f.url);
        }
        lock(&self.pending).remove(&key);
        let mut purged = 0;
        if purge {
            loop {
                let page = self.store.search(&crate::db::Query {
                    site: Some(site.clone()),
                    limit: Some(500),
                    ..Default::default()
                })?;
                if page.is_empty() {
                    break;
                }
                for a in page {
                    self.store.delete(a.id)?;
                    purged += 1;
                }
            }
        }
        metrics::incr("daemon.sources_rejected");
        log::info!(
            "{key} rejected{}",
            if reason.is_empty() {
                String::new()
            } else {
                format!(": {reason}")
            }
        );
        Ok(pb::RejectSourceReply {
            rejected: had,
            purged,
        })
    }

    /// Crawls a site again: undoes a rejection, or resumes one imported
    /// paused. False if the server does not have it.
    pub fn approve_source(&self, url: &str) -> Result<bool> {
        let key = site_url(url)?;
        let mut st = lock(&self.state);
        let Some(s) = st.sources.get_mut(&key) else {
            return Ok(false);
        };
        s.rejected = false;
        s.reason.clear();
        s.paused = false;
        self.save_state(&st);
        self.changed.notify_all();
        Ok(true)
    }

    /// Reads a feed on its own schedule from now on (and right away);
    /// a feed removed before is read again.
    pub fn add_feed(&self, url: &str) -> Result<crate::db::Feed> {
        let url = crate::urls::prepare_url(url.trim(), None);
        if !url.starts_with("http") {
            return Err(crate::Error::Url(url));
        }
        if self.is_rejected(&url) {
            return Err(crate::Error::Daemon(format!(
                "{} is rejected",
                site_of(&url)
            )));
        }
        let f = crate::db::NewFeed {
            site: site_of(&url),
            found_on: String::new(),
            next_read: now(),
            interval: self.settings().feeds.start.as_secs() as i64,
            url,
            ..Default::default()
        };
        let (m, _) = self.store.add_feed(&f, true)?;
        self.changed.notify_all();
        Ok(m)
    }

    /// The feeds kept (of one site), the most productive first.
    pub fn feeds(&self, site: Option<&str>, limit: u64) -> Result<Vec<crate::db::Feed>> {
        let site = site.filter(|s| !s.is_empty()).map(|s| {
            site_url(s)
                .map(|u| site_of(&u))
                .unwrap_or_else(|_| s.to_string())
        });
        self.store
            .feeds(site.as_deref(), if limit == 0 { 500 } else { limit })
    }

    /// Stops reading a feed; true if it was kept.
    pub fn remove_feed(&self, url: &str) -> Result<bool> {
        let url = url.trim();
        Ok(self.store.disable_feed(url)?
            || self
                .store
                .disable_feed(&crate::urls::prepare_url(url, None))?)
    }

    /// Makes sources due now; all of them when `url` is empty.
    pub fn crawl_now(&self, url: &str) -> Vec<String> {
        let mut st = lock(&self.state);
        let mut queued = Vec::new();
        for s in st.sources.values_mut().filter(|s| !s.rejected) {
            if url.is_empty() || s.url == url || site_of(&s.url) == url {
                s.next_crawl = 0;
                // The running crawl sets the next one when it ends.
                s.again = s.crawling;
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
            for s in st.sources.values_mut().filter(|s| !s.rejected) {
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
        // Each site's stored articles and score, from its rank.
        let ranks: HashMap<String, (u64, f64)> = self
            .store
            .site_ranking(0)
            .unwrap_or_default()
            .into_iter()
            .map(|r| (r.site, (r.articles.max(0) as u64, r.score)))
            .collect();
        let st = lock(&self.state);
        let sources = st
            .sources
            .values()
            .map(|s| {
                let mut i = s.info();
                if let Some((articles, score)) = ranks.get(&i.site) {
                    i.articles = *articles;
                    i.score = *score;
                }
                i
            })
            .collect();
        pb::StatusReply {
            version: env!("CARGO_PKG_VERSION").into(),
            started: self.started,
            paused: st.paused,
            db: self.settings().db.display().to_string(),
            articles,
            sources,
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

/// True if other machines may reach `addr`.
pub fn is_remote(addr: &std::net::SocketAddr) -> bool {
    !addr.ip().is_loopback()
}

/// Logs what serving the HTTP API on `addr` means.
fn warn_if_remote(addr: &std::net::SocketAddr) {
    if is_remote(addr) {
        log::warn!(
            "the HTTP/JSON API listens on {addr}, which other machines may reach, and has no \
             authentication: anyone who reaches it can read the articles, add sources and \
             send reviews"
        );
    }
}

/// Most articles one AddArticles call takes.
pub const MAX_ADD_ARTICLES: usize = 200;

/// Largest offset or limit passed to the database: SQLite's are signed,
/// and larger ones panicked in the query builder.
const MAX_OFFSET: u64 = i64::MAX as u64;

/// Most articles one list returns.
pub const MAX_LIST: u64 = crate::client::MAX_PAGE;

/// A stored article as a protobuf message; `with_text` false leaves the text out.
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
            entity: some(r.entity),
            topic: some(r.topic),
            limit: Some(if r.limit == 0 {
                50
            } else {
                r.limit.min(MAX_LIST)
            }),
            offset: Some(r.offset.min(MAX_OFFSET)),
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
            .review_queue(r.offset.saturating_add(limit).min(MAX_OFFSET))?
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
        let r = crate::db::submit(self.store.as_ref(), &self.config(), &fb)?;
        // A corrected text teaches the body model.
        if let (Some(l), Some(text)) = (self.learner(), fb.corrections.get("text")) {
            let html = self
                .store
                .get_by_url(&fb.url)?
                .and_then(|m| self.store.html(m.id).ok().flatten());
            if let Some(html) = html
                && l.add(&fb.url, &html, text, "review", &self.config())
            {
                self.train_body_model(&l);
            }
        }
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

/// An error of the HTTP API: a status and `{"error": "..."}`.
#[derive(Debug)]
struct ApiError(StatusCode, String);

impl From<crate::Error> for ApiError {
    fn from(e: crate::Error) -> Self {
        ApiError(StatusCode::INTERNAL_SERVER_ERROR, e.to_string())
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (
            self.0,
            [(header::CONTENT_TYPE, crate::client::JSON_CONTENT_TYPE)],
            serde_json::json!({ "error": self.1 }).to_string(),
        )
            .into_response()
    }
}

/// A kept feed as the API shows it.
fn interest_info(d: &Daemon, i: &crate::db::Interest) -> pb::Interest {
    let (k, p) = crate::interests::expand(Some(d.store.as_ref() as &dyn crate::db::Store), i);
    let label = if i.kind == "topic" {
        crate::topics::vocabulary()
            .into_iter()
            .find(|t| t.code == i.value)
            .map(|t| t.label)
            .unwrap_or_default()
    } else {
        String::new()
    };
    pb::Interest {
        id: i.id,
        kind: i.kind.clone(),
        value: i.value.clone(),
        label,
        matches: k.into_iter().chain(p).collect(),
        created_at: i.created_at.to_rfc3339(),
    }
}

fn setting_info(key: &str, value: String, changed: bool) -> pb::Setting {
    pb::Setting {
        key: key.into(),
        value,
        about: live::KEYS
            .iter()
            .find(|(k, _)| *k == key)
            .map(|(_, a)| a.to_string())
            .unwrap_or_default(),
        changed,
    }
}

fn list_settings(d: &Daemon) -> Result<pb::ListSettingsReply> {
    Ok(pb::ListSettingsReply {
        settings: d
            .live_settings()?
            .into_iter()
            .map(|(k, v, c)| setting_info(&k, v, c))
            .collect(),
    })
}

fn set_setting(d: &Daemon, q: &pb::SetSettingRequest) -> Result<pb::Setting> {
    let value = d.set_setting(&q.key, (!q.reset).then_some(q.value.as_str()))?;
    Ok(setting_info(&q.key, value, !q.reset))
}

/// An entity as the API sends it; `count`, its mentions in one article.
fn entity_info(e: &crate::db::Entity, count: u64) -> pb::EntityInfo {
    pb::EntityInfo {
        id: e.id,
        r#type: e.entity_type.clone(),
        name: e.name.clone(),
        title: e.title.clone(),
        description: e.description.clone(),
        aliases: serde_json::from_str(&e.aliases).unwrap_or_default(),
        articles: e.articles.max(0) as u64,
        mentions: e.mentions.max(0) as u64,
        count,
    }
}

/// IPTC media topic labels by code.
fn topic_labels() -> &'static HashMap<String, String> {
    static LABELS: std::sync::LazyLock<HashMap<String, String>> = std::sync::LazyLock::new(|| {
        crate::topics::vocabulary()
            .into_iter()
            .map(|t| (t.code, t.label))
            .collect()
    });
    &LABELS
}

fn list_entities(d: &Daemon, q: pb::ListEntitiesRequest) -> Result<pb::ListEntitiesReply> {
    let limit = if q.limit == 0 {
        100
    } else {
        q.limit.min(MAX_LIST)
    };
    let some = (!q.r#type.is_empty()).then_some(q.r#type.as_str());
    let mut found = if q.query.trim().is_empty() {
        d.store.top_entities(some, limit)?
    } else {
        d.store.find_entities(q.query.trim())?
    };
    if let Some(t) = some {
        found.retain(|e| e.entity_type.eq_ignore_ascii_case(t));
    }
    found.truncate(limit as usize);
    Ok(pb::ListEntitiesReply {
        entities: found.iter().map(|e| entity_info(e, 0)).collect(),
    })
}

fn list_topics(d: &Daemon, q: pb::ListTopicsRequest) -> Result<pb::ListTopicsReply> {
    let labels = topic_labels();
    Ok(pb::ListTopicsReply {
        topics: d
            .store
            .topic_counts(q.limit)?
            .into_iter()
            .map(|(code, articles)| pb::TopicInfo {
                label: labels.get(&code).cloned().unwrap_or_default(),
                code,
                articles,
                score: 0.0,
            })
            .collect(),
    })
}

fn article_insight(d: &Daemon, q: pb::ArticleInsightRequest) -> Result<pb::ArticleInsightReply> {
    let labels = topic_labels();
    let publisher = d.store.get(q.id)?.map(|a| a.publisher).unwrap_or_default();
    Ok(pb::ArticleInsightReply {
        publisher,
        topics: d
            .store
            .article_topics(q.id)?
            .into_iter()
            .map(|t| pb::TopicInfo {
                label: labels.get(&t.code).cloned().unwrap_or_default(),
                code: t.code,
                articles: 0,
                score: t.score,
            })
            .collect(),
        entities: d
            .store
            .article_entities(q.id)?
            .iter()
            .map(|(e, n)| entity_info(e, (*n).max(0) as u64))
            .collect(),
    })
}

fn store_stats(d: &Daemon) -> Result<pb::StatsReply> {
    let json = serde_json::json!({
        "store": d.store.stats()?,
        "quality": d.store.quality()?,
    });
    Ok(pb::StatsReply {
        json: json.to_string(),
    })
}

fn list_interests(d: &Daemon) -> Result<pb::ListInterestsReply> {
    Ok(pb::ListInterestsReply {
        interests: d.interests()?.iter().map(|i| interest_info(d, i)).collect(),
    })
}

fn add_interest(d: &Daemon, q: &pb::AddInterestRequest) -> Result<pb::AddInterestReply> {
    let (i, added) = d.add_interest(&q.kind, &q.value)?;
    Ok(pb::AddInterestReply {
        interest: Some(interest_info(d, &i)),
        added,
    })
}

fn feed_info(f: &crate::db::Feed) -> pb::FeedInfo {
    pb::FeedInfo {
        url: f.url.clone(),
        site: f.site.clone(),
        kind: f.kind.clone(),
        title: f.title.clone(),
        found_on: f.found_on.clone(),
        last_read: f.last_read.map(|d| d.to_rfc3339()).unwrap_or_default(),
        next_read: f.next_read,
        interval_secs: f.interval,
        last_status: f.last_status,
        last_items: f.last_items,
        last_new: f.last_new,
        new_total: f.new_total,
        reads: f.reads,
        failures: f.failures,
        disabled: f.disabled,
        last_error: f.last_error.clone(),
    }
}

fn bad(msg: impl Into<String>) -> ApiError {
    ApiError(StatusCode::BAD_REQUEST, msg.into())
}

/// Decodes the JSON request, runs `f` on a blocking thread and encodes its
/// reply as JSON.
/// Whether a header names the protobuf content type.
fn names_protobuf(headers: &axum::http::HeaderMap, name: header::HeaderName) -> bool {
    headers
        .get(name)
        .and_then(|h| h.to_str().ok())
        .is_some_and(|v| v.contains(crate::client::PROTOBUF_CONTENT_TYPE))
}

/// Replies over this many bytes are gzipped for clients that accept it.
const GZIP_OVER: usize = 1024;

async fn call<Q, R>(
    d: Arc<Daemon>,
    headers: axum::http::HeaderMap,
    body: Bytes,
    f: impl FnOnce(&Daemon, Q) -> std::result::Result<R, ApiError> + Send + 'static,
) -> Response
where
    Q: Default + serde::de::DeserializeOwned + prost::Message + Send + 'static,
    R: Serialize + prost::Message + Send + 'static,
{
    crate::metrics::incr("api.requests");
    crate::metrics::add("api.bytes_in", body.len() as u64);
    if names_protobuf(&headers, header::ACCEPT) {
        crate::metrics::incr("api.protobuf_replies");
    }
    // A gzipped request body.
    let body: Vec<u8> = if headers
        .get(header::CONTENT_ENCODING)
        .and_then(|h| h.to_str().ok())
        .is_some_and(|v| v.trim().eq_ignore_ascii_case("gzip"))
    {
        let mut out = Vec::new();
        if let Err(e) =
            std::io::Read::read_to_end(&mut flate2::read::GzDecoder::new(&body[..]), &mut out)
        {
            return bad(format!("bad gzip body: {e}")).into_response();
        }
        out
    } else {
        body.to_vec()
    };
    let q = if names_protobuf(&headers, header::CONTENT_TYPE) {
        match Q::decode(&body[..]) {
            Ok(q) => q,
            Err(e) => return bad(format!("bad protobuf body: {e}")).into_response(),
        }
    } else if body.iter().all(u8::is_ascii_whitespace) {
        Q::default()
    } else {
        match serde_json::from_slice(&body) {
            Ok(q) => q,
            Err(e) => return bad(format!("bad JSON body: {e}")).into_response(),
        }
    };
    let proto = names_protobuf(&headers, header::ACCEPT);
    let gzip = headers
        .get(header::ACCEPT_ENCODING)
        .and_then(|h| h.to_str().ok())
        .is_some_and(|v| v.split(',').any(|e| e.trim().starts_with("gzip")));
    match tokio::task::spawn_blocking(move || f(&d, q)).await {
        Ok(Ok(r)) => {
            let (kind, b) = if proto {
                (crate::client::PROTOBUF_CONTENT_TYPE, r.encode_to_vec())
            } else {
                match serde_json::to_vec(&r) {
                    Ok(b) => (crate::client::JSON_CONTENT_TYPE, b),
                    Err(e) => {
                        return ApiError(StatusCode::INTERNAL_SERVER_ERROR, e.to_string())
                            .into_response();
                    }
                }
            };
            if gzip && b.len() > GZIP_OVER {
                use std::io::Write;
                let mut z = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
                if z.write_all(&b).is_ok()
                    && let Ok(zb) = z.finish()
                {
                    crate::metrics::add("api.bytes_out", zb.len() as u64);
                    crate::metrics::add(
                        "api.bytes_saved",
                        (b.len() - zb.len().min(b.len())) as u64,
                    );
                    return (
                        [
                            (header::CONTENT_TYPE, kind),
                            (header::CONTENT_ENCODING, "gzip"),
                        ],
                        zb,
                    )
                        .into_response();
                }
            }
            crate::metrics::add("api.bytes_out", b.len() as u64);
            ([(header::CONTENT_TYPE, kind)], b).into_response()
        }
        Ok(Err(e)) => e.into_response(),
        Err(e) => ApiError(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    }
}

/// True for `localhost`, `127.0.0.1`, `[::1]`..., with or without a port.
fn loopback_host(host: &str) -> bool {
    let name = match host.strip_prefix('[') {
        Some(rest) => rest.split(']').next().unwrap_or(""),
        None => host.split(':').next().unwrap_or(""),
    };
    name.eq_ignore_ascii_case("localhost")
        || name
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback())
}

/// Checks requests before the API sees them: see the module documentation.
/// `local` is true when the server listens on a loopback address.
async fn guard(local: bool, req: Request, next: Next) -> Response {
    if local {
        let host = req
            .headers()
            .get(header::HOST)
            .and_then(|h| h.to_str().ok())
            .unwrap_or("");
        if !loopback_host(host) {
            return ApiError(StatusCode::FORBIDDEN, "local clients only".into()).into_response();
        }
    }
    let json = req
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|h| h.to_str().ok())
        .and_then(|v| v.split(';').next())
        .is_some_and(|v| {
            let v = v.trim();
            v == crate::client::JSON_CONTENT_TYPE || v == crate::client::PROTOBUF_CONTENT_TYPE
        });
    // Both kinds make a browser ask first (CORS), so a web page cannot
    // send requests to a local server unseen.
    if req.method() == Method::POST && !json {
        return ApiError(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            format!(
                "send {} or {}",
                crate::client::JSON_CONTENT_TYPE,
                crate::client::PROTOBUF_CONTENT_TYPE
            ),
        )
        .into_response();
    }
    next.run(req).await
}

macro_rules! rpc {
    ($router:expr, $name:literal, |$d:ident, $q:ident: $Q:ty| $body:expr) => {
        $router.route(
            concat!("/v1/", $name),
            post(
                |Shared(d): Shared<Arc<Daemon>>, headers: axum::http::HeaderMap, body: Bytes| {
                    call(d, headers, body, |$d: &Daemon, $q: $Q| $body)
                },
            ),
        )
    };
}

/// The HTTP/JSON API: `POST /v1/<Method>` with JSON bodies, as declared in
/// `proto/newspaperd.proto`, `GET /metrics` in the Prometheus format and
/// `GET /healthz`. `local`: it listens on a loopback address, so it
/// answers only requests to a loopback name.
pub fn router(daemon: Arc<Daemon>, local: bool) -> Router {
    let r = Router::new();
    let r = rpc!(r, "Status", |d, _q: pb::StatusRequest| Ok(d.status()));
    let r = rpc!(r, "AddSource", |d, q: pb::AddSourceRequest| d
        .add_source(&q.url, &options(&q))
        .map(|s| s.info())
        .map_err(|e| bad(e.to_string())));
    let r = rpc!(r, "ImportSources", |d, q: pb::ImportSourcesRequest| Ok(
        d.import_sources(&q)
    ));
    let r = rpc!(r, "RejectSource", |d, q: pb::RejectSourceRequest| Ok(
        d.reject_source(&q.url, &q.reason, q.purge)?
    ));
    let r = rpc!(r, "ApproveSource", |d, q: pb::ApproveSourceRequest| Ok(
        pb::ApproveSourceReply {
            approved: d.approve_source(&q.url)?
        }
    ));
    let r = rpc!(r, "RemoveSource", |d, q: pb::RemoveSourceRequest| Ok(
        pb::RemoveSourceReply {
            removed: d.remove_source(&q.url)
        }
    ));
    let r = rpc!(r, "ListFeeds", |d, q: pb::ListFeedsRequest| Ok(
        pb::ListFeedsReply {
            feeds: d
                .feeds(Some(&q.site), q.limit)?
                .iter()
                .map(feed_info)
                .collect()
        }
    ));
    let r = rpc!(r, "AddFeed", |d, q: pb::AddFeedRequest| d
        .add_feed(&q.url)
        .map(|f| feed_info(&f))
        .map_err(|e| bad(e.to_string())));
    let r = rpc!(r, "RemoveFeed", |d, q: pb::RemoveFeedRequest| Ok(
        pb::RemoveFeedReply {
            removed: d.remove_feed(&q.url)?
        }
    ));
    let r = rpc!(r, "ListInterests", |d, _q: pb::ListInterestsRequest| {
        Ok(list_interests(d)?)
    });
    let r = rpc!(r, "AddInterest", |d, q: pb::AddInterestRequest| {
        Ok(add_interest(d, &q)?)
    });
    let r = rpc!(r, "ListSettings", |d, _q: pb::ListSettingsRequest| {
        Ok(list_settings(d)?)
    });
    let r = rpc!(r, "SetSetting", |d, q: pb::SetSettingRequest| {
        Ok(set_setting(d, &q)?)
    });
    let r = rpc!(r, "ListEntities", |d, q: pb::ListEntitiesRequest| {
        Ok(list_entities(d, q)?)
    });
    let r = rpc!(r, "ListTopics", |d, q: pb::ListTopicsRequest| {
        Ok(list_topics(d, q)?)
    });
    let r = rpc!(r, "ArticleInsight", |d, q: pb::ArticleInsightRequest| {
        Ok(article_insight(d, q)?)
    });
    let r = rpc!(r, "DeleteArticle", |d, q: pb::DeleteArticleRequest| Ok(
        pb::DeleteArticleReply {
            deleted: d.store.delete(q.id)?
        }
    ));
    let r = rpc!(r, "Stats", |d, _q: pb::StatsRequest| {
        Ok(store_stats(d)?)
    });
    let r = rpc!(r, "RemoveInterest", |d, q: pb::RemoveInterestRequest| Ok(
        pb::RemoveInterestReply {
            removed: d.remove_interest(q.id)?
        }
    ));
    let r = rpc!(r, "CrawlNow", |d, q: pb::CrawlNowRequest| Ok(
        pb::CrawlNowReply {
            queued: d.crawl_now(&q.url)
        }
    ));
    let r = rpc!(r, "Pause", |d, q: pb::PauseRequest| {
        d.set_paused(&q.url, true);
        Ok(d.status())
    });
    let r = rpc!(r, "Resume", |d, q: pb::PauseRequest| {
        d.set_paused(&q.url, false);
        Ok(d.status())
    });
    let r = rpc!(r, "Metrics", |_d, q: pb::MetricsRequest| Ok(
        pb::MetricsReply {
            text: if q.prometheus {
                metrics::prometheus()
            } else {
                metrics::report(&metrics::snapshot())
            }
        }
    ));
    let r = rpc!(r, "ListArticles", |d, q: pb::ListArticlesRequest| Ok(
        d.list_articles(q)?
    ));
    let r = rpc!(r, "ReviewQueue", |d, q: pb::ReviewQueueRequest| Ok(
        d.review_queue(q)?
    ));
    let r = rpc!(r, "GetArticle", |d, q: pb::GetArticleRequest| {
        let what = if q.id != 0 {
            format!("article {}", q.id)
        } else {
            q.url.clone()
        };
        d.get_article(q)?
            .ok_or_else(|| ApiError(StatusCode::NOT_FOUND, format!("{what} is not stored")))
    });
    let r = rpc!(r, "AddArticles", |d, q: pb::AddArticlesRequest| {
        if q.articles.len() > MAX_ADD_ARTICLES {
            return Err(bad(format!(
                "send at most {MAX_ADD_ARTICLES} articles at a time"
            )));
        }
        Ok(d.add_articles(q)?)
    });
    let r = rpc!(r, "SubmitReview", |d, q: pb::Review| {
        let fb = review_feedback(q).map_err(bad)?;
        Ok(d.submit_review(fb)?)
    });
    r.route(
        "/metrics",
        get(|| async {
            (
                [(header::CONTENT_TYPE, "text/plain; version=0.0.4")],
                metrics::prometheus(),
            )
        }),
    )
    .route("/healthz", get(|| async { "ok" }))
    .route("/readyz", get(|| async { "ok" }))
    .layer(middleware::from_fn(move |req, next| {
        guard(local, req, next)
    }))
    .with_state(daemon)
}

/// Where the metrics are served: their own address, or none (served on
/// the HTTP API, or off). `listen` is `[metrics] listen`.
pub fn metrics_address(
    listen: &str,
    http: Option<std::net::SocketAddr>,
) -> std::result::Result<Option<std::net::SocketAddr>, String> {
    match listen.trim() {
        "off" => Ok(None),
        "" if http.is_some() => Ok(None),
        "" => Ok(Some(std::net::SocketAddr::from(([127, 0, 0, 1], 7393)))),
        a => a
            .parse()
            .map(Some)
            .map_err(|e| format!("bad [metrics] listen {a:?}: {e}")),
    }
}

/// Prometheus metrics, /healthz and /readyz on a port of their own.
pub fn metrics_router() -> Router {
    Router::new()
        .route(
            "/metrics",
            get(|| async {
                (
                    [(header::CONTENT_TYPE, "text/plain; version=0.0.4")],
                    metrics::prometheus(),
                )
            }),
        )
        .route("/healthz", get(|| async { "ok" }))
        .route("/readyz", get(|| async { "ok" }))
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
            .add_source(&r.url, &options(&r))
            .map(|s| tonic::Response::new(s.info()))
            .map_err(|e| tonic::Status::invalid_argument(e.to_string()))
    }

    async fn import_sources(
        &self,
        r: tonic::Request<pb::ImportSourcesRequest>,
    ) -> Reply<pb::ImportSourcesReply> {
        Ok(tonic::Response::new(self.0.import_sources(&r.into_inner())))
    }

    async fn reject_source(
        &self,
        r: tonic::Request<pb::RejectSourceRequest>,
    ) -> Reply<pb::RejectSourceReply> {
        let q = r.into_inner();
        self.0
            .reject_source(&q.url, &q.reason, q.purge)
            .map(tonic::Response::new)
            .map_err(|e| tonic::Status::invalid_argument(e.to_string()))
    }

    async fn approve_source(
        &self,
        r: tonic::Request<pb::ApproveSourceRequest>,
    ) -> Reply<pb::ApproveSourceReply> {
        let approved = self
            .0
            .approve_source(&r.into_inner().url)
            .map_err(|e| tonic::Status::invalid_argument(e.to_string()))?;
        Ok(tonic::Response::new(pb::ApproveSourceReply { approved }))
    }

    async fn remove_source(
        &self,
        r: tonic::Request<pb::RemoveSourceRequest>,
    ) -> Reply<pb::RemoveSourceReply> {
        let removed = self.0.remove_source(&r.into_inner().url);
        Ok(tonic::Response::new(pb::RemoveSourceReply { removed }))
    }

    async fn list_feeds(
        &self,
        r: tonic::Request<pb::ListFeedsRequest>,
    ) -> Reply<pb::ListFeedsReply> {
        let q = r.into_inner();
        self.blocking(move |d| {
            Ok(pb::ListFeedsReply {
                feeds: d
                    .feeds(Some(&q.site), q.limit)?
                    .iter()
                    .map(feed_info)
                    .collect(),
            })
        })
        .await
        .map(tonic::Response::new)
    }

    async fn add_feed(&self, r: tonic::Request<pb::AddFeedRequest>) -> Reply<pb::FeedInfo> {
        let q = r.into_inner();
        self.blocking(move |d| d.add_feed(&q.url).map(|f| feed_info(&f)))
            .await
            .map(tonic::Response::new)
    }

    async fn list_settings(
        &self,
        _r: tonic::Request<pb::ListSettingsRequest>,
    ) -> Reply<pb::ListSettingsReply> {
        self.blocking(list_settings).await.map(tonic::Response::new)
    }

    async fn set_setting(&self, r: tonic::Request<pb::SetSettingRequest>) -> Reply<pb::Setting> {
        let q = r.into_inner();
        self.blocking(move |d| set_setting(d, &q))
            .await
            .map(tonic::Response::new)
    }

    async fn list_interests(
        &self,
        _r: tonic::Request<pb::ListInterestsRequest>,
    ) -> Reply<pb::ListInterestsReply> {
        self.blocking(list_interests)
            .await
            .map(tonic::Response::new)
    }

    async fn add_interest(
        &self,
        r: tonic::Request<pb::AddInterestRequest>,
    ) -> Reply<pb::AddInterestReply> {
        let q = r.into_inner();
        self.blocking(move |d| add_interest(d, &q))
            .await
            .map(tonic::Response::new)
    }

    async fn list_entities(
        &self,
        r: tonic::Request<pb::ListEntitiesRequest>,
    ) -> Reply<pb::ListEntitiesReply> {
        let q = r.into_inner();
        self.blocking(move |d| list_entities(d, q))
            .await
            .map(tonic::Response::new)
    }

    async fn list_topics(
        &self,
        r: tonic::Request<pb::ListTopicsRequest>,
    ) -> Reply<pb::ListTopicsReply> {
        let q = r.into_inner();
        self.blocking(move |d| list_topics(d, q))
            .await
            .map(tonic::Response::new)
    }

    async fn article_insight(
        &self,
        r: tonic::Request<pb::ArticleInsightRequest>,
    ) -> Reply<pb::ArticleInsightReply> {
        let q = r.into_inner();
        self.blocking(move |d| article_insight(d, q))
            .await
            .map(tonic::Response::new)
    }

    async fn delete_article(
        &self,
        r: tonic::Request<pb::DeleteArticleRequest>,
    ) -> Reply<pb::DeleteArticleReply> {
        let q = r.into_inner();
        self.blocking(move |d| {
            Ok(pb::DeleteArticleReply {
                deleted: d.store.delete(q.id)?,
            })
        })
        .await
        .map(tonic::Response::new)
    }

    async fn stats(&self, _r: tonic::Request<pb::StatsRequest>) -> Reply<pb::StatsReply> {
        self.blocking(store_stats).await.map(tonic::Response::new)
    }

    async fn remove_interest(
        &self,
        r: tonic::Request<pb::RemoveInterestRequest>,
    ) -> Reply<pb::RemoveInterestReply> {
        let q = r.into_inner();
        self.blocking(move |d| {
            Ok(pb::RemoveInterestReply {
                removed: d.remove_interest(q.id)?,
            })
        })
        .await
        .map(tonic::Response::new)
    }

    async fn remove_feed(
        &self,
        r: tonic::Request<pb::RemoveFeedRequest>,
    ) -> Reply<pb::RemoveFeedReply> {
        let q = r.into_inner();
        self.blocking(move |d| {
            Ok(pb::RemoveFeedReply {
                removed: d.remove_feed(&q.url)?,
            })
        })
        .await
        .map(tonic::Response::new)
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

    async fn add_articles(
        &self,
        r: tonic::Request<pb::AddArticlesRequest>,
    ) -> Reply<pb::AddArticlesReply> {
        let q = r.into_inner();
        if q.articles.len() > MAX_ADD_ARTICLES {
            return Err(tonic::Status::invalid_argument(format!(
                "send at most {MAX_ADD_ARTICLES} articles at a time"
            )));
        }
        self.blocking(move |d| d.add_articles(q))
            .await
            .map(tonic::Response::new)
    }

    async fn submit_review(&self, r: tonic::Request<pb::Review>) -> Reply<pb::ReviewReply> {
        let fb = review_feedback(r.into_inner()).map_err(tonic::Status::invalid_argument)?;
        self.blocking(move |d| d.submit_review(fb))
            .await
            .map(tonic::Response::new)
    }
}

/// Where newspaperd serves: gRPC on a loopback address, and HTTP/JSON on
/// another if given.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Listen {
    pub grpc: std::net::SocketAddr,
    pub http: Option<std::net::SocketAddr>,
}

/// Serves on the bound listeners until `shutdown` completes, then stops
/// the daemon.
async fn serve_listeners(
    daemon: Arc<Daemon>,
    grpc: tokio::net::TcpListener,
    http: Option<tokio::net::TcpListener>,
    shutdown: impl std::future::Future<Output = ()> + Send + 'static,
) -> Result<()> {
    let (stop_tx, stop_rx) = tokio::sync::watch::channel(false);
    tokio::spawn(async move {
        shutdown.await;
        let _ = stop_tx.send(true);
    });
    let stopped = |mut rx: tokio::sync::watch::Receiver<bool>| async move {
        let _ = rx.wait_for(|s| *s).await;
    };
    daemon.start();
    let grace = stopped(stop_rx.clone());
    let grpc_server = tonic::transport::Server::builder()
        .add_service(pb::newspaperd_server::NewspaperdServer::new(Service(
            Arc::clone(&daemon),
        )))
        .serve_with_incoming_shutdown(
            tokio_stream::wrappers::TcpListenerStream::new(grpc),
            stopped(stop_rx.clone()),
        );
    let app = http.as_ref().map(|l| {
        let local = l.local_addr().is_ok_and(|a| !is_remote(&a));
        router(Arc::clone(&daemon), local)
    });
    let servers = async move {
        match http.zip(app) {
            Some((l, app)) => {
                let http_server = axum::serve(l, app).with_graceful_shutdown(stopped(stop_rx));
                let (g, h) = tokio::join!(grpc_server, http_server);
                g.map_err(|e| crate::Error::Daemon(e.to_string()))
                    .and(h.map_err(crate::Error::from))
            }
            None => grpc_server
                .await
                .map_err(|e| crate::Error::Daemon(e.to_string())),
        }
    };
    // Idle clients may keep connections open: wait for them a little, not
    // for ever.
    let res = tokio::select! {
        r = servers => r,
        _ = async {
            grace.await;
            tokio::time::sleep(SHUTDOWN_GRACE).await;
        } => {
            log::info!("closing the connections still open");
            Ok(())
        }
    };
    daemon.stop();
    res
}

/// How long stopping waits for open connections to close.
const SHUTDOWN_GRACE: Duration = Duration::from_secs(3);

/// Serves gRPC on `listen.grpc` (a loopback address) and HTTP/JSON on
/// `listen.http` until `shutdown` completes, then stops the daemon.
pub async fn serve(
    daemon: Arc<Daemon>,
    listen: Listen,
    shutdown: impl std::future::Future<Output = ()> + Send + 'static,
) -> Result<()> {
    check_listen(&listen.grpc).map_err(crate::Error::Daemon)?;
    let grpc = tokio::net::TcpListener::bind(listen.grpc).await?;
    let http = match listen.http {
        Some(a) => {
            warn_if_remote(&a);
            Some(tokio::net::TcpListener::bind(a).await?)
        }
        None => None,
    };
    serve_listeners(daemon, grpc, http, shutdown).await
}

/// A daemon served on a thread of its own; dropping it stops both.
pub struct Background {
    /// Where it listens, with the ports chosen.
    pub listen: Listen,
    stop: Option<tokio::sync::oneshot::Sender<()>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Background {
    /// The gRPC URL, for clients on this machine.
    pub fn url(&self) -> String {
        format!("grpc://{}", self.listen.grpc)
    }

    /// The HTTP/JSON URL, if it serves one (with a loopback host when it
    /// listens on every address).
    pub fn http_url(&self) -> Option<String> {
        self.listen.http.map(|a| {
            if a.ip().is_unspecified() {
                format!("http://127.0.0.1:{}", a.port())
            } else {
                format!("http://{a}")
            }
        })
    }
}

impl std::fmt::Debug for Background {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Background")
            .field("listen", &self.listen)
            .finish()
    }
}

/// Serves `daemon` in the background, for programs that embed it: port 0
/// picks a free one. Returns once it accepts connections.
pub fn serve_background(daemon: Arc<Daemon>, listen: Listen) -> Result<Background> {
    check_listen(&listen.grpc).map_err(crate::Error::Daemon)?;
    let bind = |a: std::net::SocketAddr| -> Result<std::net::TcpListener> {
        let l = std::net::TcpListener::bind(a)?;
        l.set_nonblocking(true)?;
        Ok(l)
    };
    let grpc = bind(listen.grpc)?;
    let http = match listen.http {
        Some(a) => {
            warn_if_remote(&a);
            Some(bind(a)?)
        }
        None => None,
    };
    let bound = Listen {
        grpc: grpc.local_addr()?,
        http: http.as_ref().map(|l| l.local_addr()).transpose()?,
    };
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let (ready_tx, ready) = mpsc::channel();
    let thread = std::thread::Builder::new()
        .name("newspaperd-serve".into())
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
                let listeners = (|| {
                    let g = tokio::net::TcpListener::from_std(grpc)?;
                    let h = http.map(tokio::net::TcpListener::from_std).transpose()?;
                    std::io::Result::Ok((g, h))
                })();
                let (g, h) = match listeners {
                    Ok(x) => x,
                    Err(e) => {
                        let _ = ready_tx.send(Err(e.to_string()));
                        return;
                    }
                };
                let _ = ready_tx.send(Ok(()));
                let shutdown = async {
                    let _ = stopped.await;
                };
                if let Err(e) = serve_listeners(daemon, g, h, shutdown).await {
                    log::error!("serving: {e}");
                }
            });
        })?;
    ready
        .recv()
        .map_err(|e| crate::Error::Daemon(e.to_string()))?
        .map_err(crate::Error::Daemon)?;
    Ok(Background {
        listen: bound,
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
    #[test]
    fn links_into_another_languages_edition_go_last() {
        assert_eq!(
            html_language("<!DOCTYPE html><html lang=\"fr-FR\" class=x><head>").as_deref(),
            Some("fr")
        );
        assert_eq!(html_language("<html><head>"), None);
        assert!(other_language(
            "https://www.lemonde.fr/en/international/a.html",
            "fr"
        ));
        assert!(!other_language(
            "https://www.lemonde.fr/international/a.html",
            "fr"
        ));
        assert!(!other_language("https://www.theguardian.com/uk/news", "en"));
        assert!(!other_language("https://www.dw.com/en/story/a-1", "en"));
        assert_eq!(
            site_language("lang-test.example", "<html lang='de'>").as_deref(),
            Some("de")
        );
        // Later passes, without the home page, remember it.
        assert_eq!(
            site_language("lang-test.example", "").as_deref(),
            Some("de")
        );
    }

    #[test]
    fn a_pass_that_left_links_is_followed_soon() {
        assert!(follow_up(3, 0, 40, 0, false));
        assert!(follow_up(3, 1, 40, 0, true));
        // No matches yet, but watched titles left: soon too.
        assert!(follow_up(0, 0, 40, 2, true));
        // Nothing left, nothing stored, or no matches when watching: the
        // whole interval.
        assert!(!follow_up(3, 1, 0, 0, true));
        assert!(!follow_up(0, 0, 40, 0, false));
        assert!(!follow_up(3, 0, 40, 0, true));
        assert!(BACKLOG_WAIT < MIN_WAIT);
    }

    #[test]
    fn a_backlog_of_sites_is_crawled_broadly_first() {
        // Two workers, four sites due: each takes half.
        assert_eq!(fair_share(50, 10, 2, 4), (25, 5));
        // No backlog: the whole limit.
        assert_eq!(fair_share(50, 10, 2, 2), (50, 10));
        // Never below the floor, never above the limit.
        assert_eq!(fair_share(50, 10, 2, 200), (MIN_SHARE_LINKS, 2));
        assert_eq!(fair_share(5, 1, 2, 12), (5, 1));
        assert_eq!(fair_share(50, 10, 0, 12), (MIN_SHARE_LINKS, 2));
    }

    #[test]
    fn titles_naming_watched_terms_go_first() {
        let w = crate::watch::Watch::new(["election"], Vec::<String>::new()).unwrap();
        assert_eq!(title_rank(&w, "Polls open as the election nears"), 0);
        assert_eq!(title_rank(&w, "Read more"), 1);
        assert_eq!(title_rank(&w, "A new recipe for summer salads"), 2);
    }

    use super::*;

    #[test]
    fn a_refusal_is_told_from_a_site_being_down() {
        assert!(refusal("status 403"));
        assert!(refusal("status 429"));
        assert!(refusal(
            "http error when downloading https://a.example/. Status code: 401"
        ));
        assert!(!refusal("status 404"));
        assert!(!refusal("status 503"));
        assert!(!refusal("dns error: no such host"));
        assert!(!refusal(""));
    }

    #[test]
    fn budgets_follow_the_site_yield() {
        let all: HashMap<String, f64> = [("a", 1.0), ("b", 3.0), ("c", 0.0), ("d", 100.0)]
            .into_iter()
            .map(|(k, v)| (k.to_string(), v))
            .collect();
        // Mean 26.
        assert_eq!(yield_budget(20, None, &all), 20);
        assert_eq!(yield_budget(20, Some(0.0), &all), 5);
        assert_eq!(yield_budget(20, Some(26.0), &all), 20);
        assert_eq!(yield_budget(20, Some(100.0), &all), 60);
        assert_eq!(yield_budget(1, Some(0.0), &all), 1);
        assert_eq!(yield_budget(20, Some(5.0), &HashMap::new()), 20);
    }

    #[test]
    fn metrics_have_a_port_unless_the_api_serves_them() {
        let api: std::net::SocketAddr = "127.0.0.1:8080".parse().unwrap();
        let own = Some("127.0.0.1:7393".parse().unwrap());
        assert_eq!(metrics_address("", None).unwrap(), own);
        assert_eq!(metrics_address("", Some(api)).unwrap(), None);
        assert_eq!(metrics_address("off", None).unwrap(), None);
        assert_eq!(
            metrics_address("0.0.0.0:9100", Some(api)).unwrap(),
            Some("0.0.0.0:9100".parse().unwrap())
        );
        assert!(metrics_address("nowhere", None).is_err());
    }

    #[test]
    fn settings_change_live_and_last_until_reset() {
        let dir = std::env::temp_dir().join(format!("np-live-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let d = daemon(&dir);
        assert_eq!(d.config().max_per_site, 2);
        assert_eq!(d.set_setting("http.max_per_site", Some("4")).unwrap(), "4");
        assert_eq!(d.config().max_per_site, 4);
        assert_eq!(
            d.set_setting("daemon.article_ttl_days", Some("30"))
                .unwrap(),
            "30"
        );
        assert_eq!(
            d.settings().article_ttl,
            Some(Duration::from_secs(30 * 86400))
        );
        // Bad values and unknown keys change nothing.
        assert!(d.set_setting("http.host_delay_jitter", Some("3")).is_err());
        assert!(d.set_setting("daemon.workers", Some("8")).is_err());
        assert!(d.set_setting("daemon.limit", Some("0")).is_err());
        let listed = d.live_settings().unwrap();
        assert!(
            listed.contains(&("http.max_per_site".into(), "4".into(), true)),
            "{listed:?}"
        );
        assert!(listed.iter().any(|(k, _, c)| k == "daemon.limit" && !c));
        drop(d);
        // Kept across a restart.
        let d = daemon(&dir);
        assert_eq!(d.config().max_per_site, 4);
        // Reset: the configuration's value again.
        assert_eq!(d.set_setting("http.max_per_site", None).unwrap(), "2");
        assert_eq!(d.config().max_per_site, 2);
        let _ = std::fs::remove_dir_all(&dir);
    }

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

    /// A news site on a free loopback port: a home page linking to the
    /// articles of `links`, which can grow, each served from `page`.
    fn site(links: Arc<Mutex<Vec<String>>>) -> String {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", l.local_addr().unwrap());
        let home = base.clone();
        std::thread::spawn(move || {
            for stream in l.incoming().flatten() {
                let links = Arc::clone(&links);
                let base = home.clone();
                std::thread::spawn(move || {
                    use std::io::{BufRead, BufReader, Write};
                    let mut r = BufReader::new(&stream);
                    let mut line = String::new();
                    if r.read_line(&mut line).is_err() {
                        return;
                    }
                    let path = line.split_whitespace().nth(1).unwrap_or("/").to_string();
                    let mut if_none_match = String::new();
                    loop {
                        let mut h = String::new();
                        if r.read_line(&mut h).map_or(true, |n| n == 0) || h == "\r\n" {
                            break;
                        }
                        if let Some(v) = h.to_ascii_lowercase().strip_prefix("if-none-match:") {
                            if_none_match = v.trim().to_string();
                        }
                    }
                    let links = links.lock().unwrap().clone();
                    // Sites with /feedtest/ stories have an RSS feed of them.
                    let feed = links.iter().any(|l| l.starts_with("/feedtest/"));
                    let etag = format!("\"v{}\"", links.len());
                    if feed && path == "/rss.xml" {
                        let (status, body) = if if_none_match == etag {
                            ("304 Not Modified", String::new())
                        } else {
                            let items: String = links
                                .iter()
                                .map(|l| format!("<item><title>Story {l}</title><link>{base}{l}</link></item>"))
                                .collect();
                            (
                                "200 OK",
                                format!(
                                    "<?xml version=\"1.0\"?><rss version=\"2.0\"><channel><title>Example feed</title>{items}</channel></rss>"
                                ),
                            )
                        };
                        let _ = write!(
                            &stream,
                            "HTTP/1.1 {status}\r\nContent-Type: application/rss+xml\r\nETag: {etag}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                            body.len()
                        );
                        return;
                    }
                    let feed_link = if feed {
                        "<link rel=\"alternate\" type=\"application/rss+xml\" href=\"/rss.xml\">"
                    } else {
                        ""
                    };
                    let (status, body) = if path == "/" {
                        let items: String = links
                            .iter()
                            .map(|l| {
                                format!(
                                    "<li><a href=\"{l}\">{}</a></li>",
                                    l.replace(['/', '-'], " ")
                                )
                            })
                            .collect();
                        (
                            "200 OK",
                            format!(
                                "<html><head><title>Example News</title>{feed_link}</head><body><ul>{items}</ul></body></html>"
                            ),
                        )
                    } else if links.contains(&path) {
                        // Story pages link their section's feed, which is
                        // not one (it is missing).
                        let section_feed = if feed {
                            "<link rel=\"alternate\" type=\"application/atom+xml\" href=\"/section/atom.xml\">"
                        } else {
                            ""
                        };
                        let security = path.starts_with("/security/");
                        let topic = if security {
                            "A flaw tracked as CVE-2024-3094 lets attackers take over home routers"
                        } else {
                            "The home side won the final after a late goal in extra time"
                        };
                        let paras: String = (0..14)
                            .map(|i| format!("<p>{topic}, reporters said on day {i} about {path}. Officials and experts described what happened, what comes next and why it matters for readers across the region this week.</p>"))
                            .collect();
                        (
                            "200 OK",
                            format!(
                                "<html><head><title>{topic}</title><meta name=\"description\" content=\"{topic}\">{section_feed}</head>\
                             <body><article><h1>{topic}</h1>{paras}</article></body></html>"
                            ),
                        )
                    } else {
                        ("404 Not Found", String::from("not found"))
                    };
                    let _ = write!(
                        &stream,
                        "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                });
            }
        });
        base
    }

    #[test]
    fn a_feed_read_downloads_a_few_items_and_no_videos() {
        let dir = std::env::temp_dir().join(format!("np-feedcap-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let slug = |i: usize| format!("/feedtest/2024/05/01/story-number-{i}-of-the-week.html");
        let links: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new((0..25).map(slug).collect()));
        let base = site(Arc::clone(&links));
        let settings = Settings {
            db: dir.join("a.db"),
            state: dir.join("sources.json"),
            ..Default::default()
        };
        let mut c = Config::default();
        c.profiles = Profiles::new();
        c.allow_private_hosts = true;
        let d = Daemon::new(settings, c).unwrap();
        let mut items: Vec<crate::feeds::Item> = (0..25)
            .map(|i| crate::feeds::Item {
                url: format!("{base}{}", slug(i)),
                title: format!("Story {i}"),
                published: None,
            })
            .collect();
        items.extend((0..3).map(|i| crate::feeds::Item {
            url: format!("{base}/video/2024/05/01/clip-{i}"),
            title: format!("Clip {i}"),
            published: None,
        }));
        let feed = crate::db::Feed {
            id: 0,
            url: format!("{base}/rss.xml"),
            site: site_of(&base),
            kind: "rss".into(),
            title: String::new(),
            found_on: base.clone(),
            added_at: Utc::now(),
            last_read: None,
            next_read: 0,
            interval: 300,
            etag: String::new(),
            last_modified: String::new(),
            last_status: 0,
            last_items: 0,
            last_new: 0,
            new_total: 0,
            reads: 0,
            failures: 0,
            disabled: false,
            last_error: String::new(),
        };
        let r = d.read_items(&feed, items).unwrap();
        assert_eq!(r.found, 28);
        assert!(r.new as usize <= FEED_ITEMS_PER_READ, "{r:?}");
        assert!(r.new > 0, "{r:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_follow_up_takes_the_links_the_last_pass_left() {
        let dir = std::env::temp_dir().join(format!("np-pending-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let links: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(
            (0..30)
                .map(|i| {
                    format!(
                        "/news/2024/05/0{}/story-number-{i}-of-the-week.html",
                        1 + i % 9
                    )
                })
                .collect(),
        ));
        let base = site(Arc::clone(&links));
        let settings = Settings {
            db: dir.join("a.db"),
            state: dir.join("sources.json"),
            ..Default::default()
        };
        let mut c = Config::default();
        c.profiles = Profiles::new();
        c.allow_private_hosts = true;
        let d = Daemon::new(settings, c).unwrap();
        let spec = d
            .add_source(
                &base,
                &SourceOptions {
                    only_homepage: true,
                    limit: 5,
                    ..Default::default()
                },
            )
            .unwrap();
        let r = d.crawl(&spec).unwrap();
        assert_eq!((r.new, r.backlog), (5, 25), "{r:?}");
        // The follow-up reads no home page: its links are the 25 left, not
        // the 30 the page lists.
        let mut again = spec.clone();
        again.crawls = 1;
        let r = d.crawl(&again).unwrap();
        assert_eq!((r.found, r.new, r.backlog), (25, 5, 20), "{r:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_site_down_for_weeks_is_kept_and_tried_less_often() {
        // Feeds of a site that is down are never dropped; gone ones are.
        assert!(!drop_feed(false, 500, true));
        assert!(!drop_feed(true, 500, true));
        assert!(drop_feed(false, 8, false));
        assert!(drop_feed(true, 2, false));
        // Retries spread out, up to the cap (a day by default).
        let cap = Settings::default().down_retry_max;
        let waits: Vec<u64> = (1..=20).map(|n| retry_wait(n).min(cap).as_secs()).collect();
        assert_eq!(&waits[..4], &[60, 120, 240, 480]);
        assert!(waits.windows(2).all(|w| w[0] <= w[1]));
        assert_eq!(*waits.last().unwrap(), 86400);
        // Two weeks down: tried about two dozen times, not thousands.
        let mut t = 0;
        let mut tries = 0;
        while t < 14 * 86400 {
            tries += 1;
            t += retry_wait(tries).min(cap).as_secs();
        }
        assert!(tries < 30, "{tries}");
    }

    #[test]
    fn feeds_found_while_crawling_are_read_on_their_own_schedule() {
        let dir = std::env::temp_dir().join(format!("np-feeds-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let slug = |i: usize| {
            format!(
                "/feedtest/2024/05/0{}/story-number-{i}-of-the-week.html",
                1 + i
            )
        };
        let links: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new((0..3).map(slug).collect()));
        let base = site(Arc::clone(&links));
        let settings = Settings {
            db: dir.join("a.db"),
            state: dir.join("sources.json"),
            ..Default::default()
        };
        let mut c = Config::default();
        c.profiles = Profiles::new();
        c.allow_private_hosts = true;
        let d = Daemon::new(settings, c).unwrap();
        let spec = d
            .add_source(
                &base,
                &SourceOptions {
                    only_homepage: true,
                    ..Default::default()
                },
            )
            .unwrap();
        let r = d.crawl(&spec).unwrap();
        assert_eq!(r.new, 3, "{r:?}");

        // The feed the home page links to is kept, read again later; the
        // one the stories link to is kept to check.
        let feeds = d.feeds(None, 0).unwrap();
        let rss = feeds
            .iter()
            .find(|f| f.url.ends_with("/rss.xml"))
            .unwrap_or_else(|| panic!("{feeds:#?}"))
            .clone();
        assert_eq!(rss.kind, "rss");
        assert!(rss.next_read > now() + 540, "{rss:?}");
        let section = feeds
            .iter()
            .find(|f| f.url.ends_with("/section/atom.xml"))
            .unwrap_or_else(|| panic!("{feeds:#?}"))
            .clone();
        // Linked from an article: checked after the first wait.
        assert!(
            section.kind.is_empty() && section.next_read > now() + 540,
            "{section:?}"
        );
        assert_eq!(d.store.stats().unwrap().feeds, 2);

        // A new story: the feed brings it, and is read sooner.
        links.lock().unwrap().push(slug(3));
        d.read_feed(rss.clone());
        let read = |url: &str| {
            d.feeds(None, 0)
                .unwrap()
                .into_iter()
                .find(|f| f.url == url)
                .unwrap()
        };
        let f = read(&rss.url);
        assert_eq!((f.last_new, f.new_total, f.last_items), (1, 1, 4), "{f:?}");
        assert!(
            d.store
                .get_by_url(&format!("{base}{}", slug(3)))
                .unwrap()
                .is_some()
        );
        assert_eq!(f.interval, 300, "half of 10 minutes");
        assert_eq!(f.etag, "\"v4\"");

        // Nothing new (304): read less often.
        d.read_feed(f.clone());
        let f = read(&rss.url);
        assert_eq!((f.last_status, f.last_new, f.reads), (304, 0, 2), "{f:?}");
        assert_eq!(f.interval, 450);

        // The section's feed is missing: dropped after two tries.
        d.read_feed(section.clone());
        let s = read(&section.url);
        assert!(!s.disabled && s.failures == 1, "{s:?}");
        d.read_feed(s);
        assert!(read(&section.url).disabled);

        // Added by hand, removed by hand; removing the site stops its feeds.
        let added = d.add_feed(&format!("{base}/other.xml")).unwrap();
        assert!(added.next_read <= now());
        assert!(d.remove_feed(&added.url).unwrap());
        assert!(d.remove_source(&spec.url));
        assert!(read(&rss.url).disabled);
        assert_eq!(d.store.stats().unwrap().feeds, 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn watch_rules_learn_what_to_crawl_first() {
        let dir = std::env::temp_dir().join(format!("np-watch-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let slug = |s: &str, i: usize| {
            format!(
                "/{s}/2024/05/0{}/story-number-{i}-of-the-week.html",
                1 + i % 9
            )
        };
        let links: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(
            (0..4)
                .flat_map(|i| [slug("security", i), slug("sport", i)])
                .collect(),
        ));
        let base = site(Arc::clone(&links));
        let settings = Settings {
            db: dir.join("a.db"),
            state: dir.join("sources.json"),
            watch: crate::watch::Watch::new(Vec::<String>::new(), [r"\bCVE-\d{4}-\d+\b"]).unwrap(),
            ..Default::default()
        };
        let mut c = Config::default();
        c.profiles = Profiles::new();
        c.allow_private_hosts = true;
        c.fetch_images = false;
        let d = Daemon::new(settings, c).unwrap();
        let spec = d
            .add_source(
                &base,
                &SourceOptions {
                    only_homepage: true,
                    ..Default::default()
                },
            )
            .unwrap();
        let site = site_of(&spec.url);

        let r = d.crawl(&spec).unwrap();
        assert_eq!(r.new, 8, "{r:?}");
        assert_eq!(r.hits.len(), 4);
        assert!(
            r.hits
                .iter()
                .all(|h| h.url.contains("/security/") && h.rules == [r"/\bCVE-\d{4}-\d+\b/"])
        );
        let n = crate::notify::Notifier {
            enabled: true,
            ..Default::default()
        }
        .notice(&spec.url, &site, &r.hits)
        .expect("matches are notified");
        assert!(n.title.contains("4 articles"), "{}", n.title);
        let profile = d.profiles().get(&site).unwrap();
        assert_eq!(
            (profile.interest.seen.tries, profile.interest.seen.hits),
            (8, 4)
        );

        // Eight new stories, room for two: the security ones go first.
        links
            .lock()
            .unwrap()
            .extend((4..8).flat_map(|i| [slug("sport", i), slug("security", i)]));
        let spec = SourceState { limit: 2, ..spec };
        let r = d.crawl(&spec).unwrap();
        assert_eq!(r.new, 2);
        assert_eq!(
            r.hits.len(),
            2,
            "both downloads were security stories: {:?}",
            r.titles
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn articles_sent_are_stored_and_their_sites_crawled() {
        use crate::client::{Client, pb};
        let dir = std::env::temp_dir().join(format!("np-add-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = |s: &str, i: usize| {
            format!("/{s}/2024/05/0{}/story-number-{i}-of-the-week.html", 1 + i)
        };
        let links = Arc::new(Mutex::new(vec![path("security", 1), path("sport", 2)]));
        let base = site(Arc::clone(&links));
        let mut c = Config::default();
        c.profiles = Profiles::new();
        c.allow_private_hosts = true;
        c.fetch_images = false;
        let settings = Settings {
            db: dir.join("a.db"),
            state: dir.join("sources.json"),
            ..Default::default()
        };
        let d = Daemon::new(settings, c).unwrap();
        let server = serve_background(
            Arc::clone(&d),
            Listen {
                grpc: "127.0.0.1:0".parse().unwrap(),
                http: Some("127.0.0.1:0".parse().unwrap()),
            },
        )
        .unwrap();
        let lead = |p: &str| pb::Lead {
            url: format!("{base}{p}"),
            provider: "test".into(),
            ..Default::default()
        };
        let g = Client::connect(&server.url()).unwrap();
        let r = g
            .add_articles(
                vec![
                    lead(&path("security", 1)),
                    lead("/nope"),
                    pb::Lead {
                        url: "mailto:x".into(),
                        ..Default::default()
                    },
                ],
                false,
            )
            .unwrap();
        let st: Vec<&str> = r.articles.iter().map(|a| a.status.as_str()).collect();
        assert_eq!(st, ["stored", "failed", "failed"], "{r:?}");
        assert!(r.articles[0].id > 0);
        assert_eq!(r.sources_added, [format!("{base}/")], "the site, once");
        assert_eq!(d.status().sources.len(), 1);

        // Over HTTP/JSON too; the first is known now, the site already added.
        let h = Client::connect(&server.http_url().unwrap()).unwrap();
        let r = h
            .add_articles(
                vec![lead(&path("security", 1)), lead(&path("sport", 2))],
                false,
            )
            .unwrap();
        let st: Vec<&str> = r.articles.iter().map(|a| a.status.as_str()).collect();
        assert_eq!(st, ["known", "stored"]);
        assert!(r.sources_added.is_empty());
        assert_eq!(g.status().unwrap().articles, 2);
        let too_many = vec![lead("/x"); MAX_ADD_ARTICLES + 1];
        assert!(g.add_articles(too_many.clone(), true).is_err());
        assert!(h.add_articles(too_many, true).is_err());
        drop((g, h, server));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn failed_crawls_retry_soon() {
        assert_eq!(retry_wait(1), Duration::from_secs(60));
        assert_eq!(retry_wait(2), Duration::from_secs(120));
        assert_eq!(retry_wait(4), Duration::from_secs(480));
        assert_eq!(
            retry_wait(40),
            Duration::from_secs(60 << 11),
            "capped, no overflow"
        );
    }

    #[test]
    fn sites_by_domain() {
        assert_eq!(site_url("example.com").unwrap(), "https://example.com/");
        assert_eq!(
            site_url(" www.bbc.co.uk/news ").unwrap(),
            "https://www.bbc.co.uk/news"
        );
        assert_eq!(
            site_url("http://example.com").unwrap(),
            "http://example.com/"
        );
        assert_eq!(
            site_url("127.0.0.1:8080").unwrap(),
            "https://127.0.0.1:8080/"
        );
        for bad in ["", "news", "ftp://example.com", "mailto:a@b.c", "https://"] {
            assert!(site_url(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_site_on_its_own_schedule() {
        let dir = std::env::temp_dir().join(format!("np-sched-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let links = Arc::new(Mutex::new(vec![
            "/news/2024/05/01/a-story-of-the-week.html".to_string(),
        ]));
        let base = site(Arc::clone(&links));
        let mut c = Config::default();
        c.profiles = Profiles::new();
        c.allow_private_hosts = true;
        c.fetch_images = false;
        let settings = Settings {
            db: dir.join("a.db"),
            state: dir.join("sources.json"),
            interval: Duration::from_secs(3600),
            min_interval: Duration::from_secs(600),
            max_interval: Duration::from_secs(86400),
            ..Default::default()
        };
        let d = Daemon::new(settings, c).unwrap();
        let host = base.trim_start_matches("http://").to_string();
        let o = |interval, fixed| SourceOptions {
            only_homepage: true,
            interval,
            fixed,
            ..Default::default()
        };
        // A bare host:port, every 2 hours exactly.
        let s = d.add_source(&host, &o(120, true)).unwrap();
        assert_eq!(s.url, format!("https://{host}/"));
        // The test site is plain http.
        d.remove_source(&s.url);
        let s = d.add_source(&base, &o(120, true)).unwrap();
        assert_eq!((s.interval, s.fixed), (120, true));
        d.run_crawl(&s.url);
        let st = d
            .status()
            .sources
            .into_iter()
            .find(|x| x.url == s.url)
            .unwrap();
        assert_eq!((st.interval, st.fixed), (120, true));
        let every = |st: &pb::SourceInfo| st.next_crawl - st.last_crawl;
        // A crawl takes a moment: the wait starts when it ends.
        assert!(
            (7200..7210).contains(&every(&st)),
            "exactly every 2h: {}",
            every(&st)
        );

        // Never more often than min_interval, even when fixed.
        d.add_source(&base, &o(1, true)).unwrap();
        d.run_crawl(&s.url);
        let st = d
            .status()
            .sources
            .into_iter()
            .find(|x| x.url == s.url)
            .unwrap();
        assert!((600..610).contains(&every(&st)), "{}", every(&st));

        // Adapting from 3 days: above max_interval, which it widens.
        d.add_source(&base, &o(3 * 1440, false)).unwrap();
        d.run_crawl(&s.url);
        let st = d
            .status()
            .sources
            .into_iter()
            .find(|x| x.url == s.url)
            .unwrap();
        let wait = st.next_crawl - st.last_crawl;
        assert!(wait > 86400 && wait <= 16 * 3 * 86400, "{wait}");

        // A shorter interval applies to the crawl already scheduled.
        let s2 = d.add_source(&base, &o(30, true)).unwrap();
        assert!(
            s2.next_crawl <= st.last_crawl + 1800 || s2.next_crawl <= now() + 1,
            "{s2:?}"
        );

        // Kept across restarts.
        drop(d);
        let mut c = Config::default();
        c.profiles = Profiles::new();
        let d = Daemon::new(
            Settings {
                db: dir.join("a.db"),
                state: dir.join("sources.json"),
                ..Default::default()
            },
            c,
        )
        .unwrap();
        let st = d
            .status()
            .sources
            .into_iter()
            .find(|x| x.url == s.url)
            .unwrap();
        assert_eq!((st.interval, st.fixed), (30, true));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn odd_interval_settings_neither_panic_nor_spin() {
        let dir = std::env::temp_dir().join(format!("np-odd-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let links = Arc::new(Mutex::new(vec![
            "/news/2024/05/01/a-story-of-the-week.html".to_string(),
        ]));
        let base = site(Arc::clone(&links));
        let run = |name: &str, interval: u64, min: u64, max: u64| {
            let mut c = Config::default();
            c.profiles = Profiles::new();
            c.allow_private_hosts = true;
            c.fetch_images = false;
            let settings = Settings {
                db: dir.join(format!("{name}.db")),
                state: dir.join(format!("{name}.json")),
                interval: Duration::from_secs(interval),
                min_interval: Duration::from_secs(min),
                max_interval: Duration::from_secs(max),
                ..Default::default()
            };
            let d = Daemon::new(settings, c).unwrap();
            let o = SourceOptions {
                only_homepage: true,
                ..Default::default()
            };
            let s = d.add_source(&base, &o).unwrap();
            d.run_crawl(&s.url);
            let st = d
                .status()
                .sources
                .into_iter()
                .find(|x| x.url == s.url)
                .unwrap();
            st.next_crawl - st.last_crawl
        };
        // All zero: the site is not crawled again at once, for ever.
        let wait = run("zero", 0, 0, 0);
        assert!(wait >= 60, "{wait}");
        // A lower bound above the upper one (`clamp` panicked).
        let wait = run("inverted", 3600, 7200, 1800);
        assert!(wait >= 7200, "{wait}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn crawl_now_during_a_crawl_is_kept() {
        let dir = std::env::temp_dir().join(format!("np-again-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let links = Arc::new(Mutex::new(vec![
            "/news/2024/05/01/a-story-of-the-week.html".to_string(),
        ]));
        let base = site(Arc::clone(&links));
        let mut c = Config::default();
        c.profiles = Profiles::new();
        c.allow_private_hosts = true;
        c.fetch_images = false;
        let settings = Settings {
            db: dir.join("a.db"),
            state: dir.join("sources.json"),
            ..Default::default()
        };
        let d = Daemon::new(settings, c).unwrap();
        let o = SourceOptions {
            only_homepage: true,
            ..Default::default()
        };
        let s = d.add_source(&base, &o).unwrap();
        // The scheduler handed it to a worker; then a user asks for a crawl.
        lock(&d.state).sources.get_mut(&s.url).unwrap().crawling = true;
        assert_eq!(d.crawl_now(""), std::slice::from_ref(&s.url));
        d.run_crawl(&s.url);
        let st = lock(&d.state).sources[&s.url].clone();
        assert!(st.next_crawl <= now(), "the request was lost: {st:?}");
        assert!(!st.again);
        // An ordinary crawl waits as usual.
        lock(&d.state).sources.get_mut(&s.url).unwrap().crawling = true;
        d.run_crawl(&s.url);
        let st = lock(&d.state).sources[&s.url].clone();
        assert!(st.next_crawl > now() + 60, "{st:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn review_queue_offsets_do_not_overflow() {
        let dir = std::env::temp_dir().join(format!("np-rq-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let d = daemon(&dir);
        let r = d
            .review_queue(pb::ReviewQueueRequest {
                offset: u64::MAX,
                limit: 10,
            })
            .unwrap();
        assert!(r.articles.is_empty());
        let r = d
            .list_articles(pb::ListArticlesRequest {
                offset: u64::MAX,
                ..Default::default()
            })
            .unwrap();
        assert!(r.articles.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn sources_persist() {
        let dir = std::env::temp_dir().join(format!("newspaperd-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let d = daemon(&dir);
        d.add_source(
            "https://example.com",
            &SourceOptions {
                only_homepage: true,
                limit: 5,
                ..Default::default()
            },
        )
        .unwrap();
        d.ensure_source("https://example.com").unwrap();
        assert!(
            d.status().sources.iter().any(|s| s.limit == 5),
            "ensure_source keeps settings"
        );
        assert!(
            d.add_source("not a url at all", &SourceOptions::default())
                .is_err()
        );
        d.add_source("example.org", &SourceOptions::default())
            .unwrap();
        assert!(d.remove_source("example.org"), "by domain");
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
