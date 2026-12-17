//! HTTP downloads behind the [`Fetcher`] trait, with a guard against
//! private hosts, binary content detection and charset decoding.

use std::collections::HashMap;
use std::fmt::Debug;
use std::io::Read;
use std::net::IpAddr;
use std::sync::{Arc, Condvar, LazyLock, Mutex};
use std::time::{Duration, Instant};

use rayon::prelude::*;
use regex::bytes::Regex as BytesRegex;

use crate::config::Config;
use crate::error::{Error, Result};
use crate::metrics;
use crate::urls;

/// Largest page body read, in bytes.
pub const MAX_BODY_BYTES: usize = 20 * 1024 * 1024;
const MAX_REDIRECTS: usize = 10;

/// What to download.
#[derive(Debug, Clone, Default)]
pub struct FetchRequest {
    pub url: String,
    /// Extra headers for this request only (e.g. `Referer`).
    pub headers: Vec<(String, String)>,
    /// Stop reading the body after this many bytes.
    pub max_bytes: Option<usize>,
    /// Override the configured timeout.
    pub timeout: Option<Duration>,
    /// Accept bodies that are not text.
    pub allow_binary: bool,
}

impl FetchRequest {
    pub fn get(url: &str) -> Self {
        FetchRequest {
            url: url.to_string(),
            ..Default::default()
        }
    }
}

/// The kind of page a response is, for metrics: robots, sitemap, feed,
/// homepage, article, section or other; told from its URL and content.
pub fn page_kind(url: &str, headers: &[(String, String)], body: &[u8]) -> &'static str {
    let path = url::Url::parse(url)
        .map(|u| u.path().to_ascii_lowercase())
        .unwrap_or_default();
    if path.ends_with("/robots.txt") {
        return "robots";
    }
    let ctype = headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("content-type"))
        .map(|(_, v)| v.to_ascii_lowercase())
        .unwrap_or_default();
    let start = &body[..body.len().min(512)];
    let starts = |t: &[u8]| start.windows(t.len()).any(|w| w.eq_ignore_ascii_case(t));
    if ctype.contains("xml") || ctype.contains("json") || starts(b"<?xml") || starts(b"<rss") {
        return if path.contains("sitemap") || starts(b"<urlset") || starts(b"<sitemapindex") {
            "sitemap"
        } else {
            "feed"
        };
    }
    if !ctype.is_empty() && !ctype.contains("html") {
        return "other";
    }
    if path.trim_matches('/').is_empty() {
        "homepage"
    } else if crate::urls::valid_url(url) {
        "article"
    } else {
        "section"
    }
}

/// Where `</head>` ends in an HTML body.
pub fn head_end(body: &[u8]) -> Option<usize> {
    body.windows(7)
        .position(|w| w.eq_ignore_ascii_case(b"</head>"))
        .map(|i| i + 7)
}

/// A downloaded response.
#[derive(Debug, Clone, Default)]
pub struct FetchResponse {
    /// The URL after redirects.
    pub url: String,
    pub status: u16,
    /// Header names are lowercase.
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
    /// URLs redirected through, in order.
    pub history: Vec<String>,
    pub elapsed: Duration,
}

impl FetchResponse {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }

    pub fn content_type(&self) -> Option<&str> {
        self.header("content-type")
    }

    /// The body decoded to text; see [`decode_html`].
    pub fn text(&self) -> String {
        decode_html(&self.body, self.content_type())
    }
}

/// Downloads pages. Implement it to use another HTTP client, a cache, a
/// headless browser or fixtures in tests, and set it in
/// [`Config::fetcher`].
pub trait Fetcher: Send + Sync + Debug {
    fn fetch(&self, req: &FetchRequest, config: &Config) -> Result<FetchResponse>;
}

/// The default [`Fetcher`], on reqwest with rustls.
#[derive(Debug, Default, Clone)]
pub struct HttpFetcher;

/// One client per proxy and TLS setting. The timeout is set per request:
/// a client per timeout kept a thread and its sockets for every site's
/// learned timeout (563 threads within 17 minutes of the live run).
/// Hosts are spread over [`CLIENT_SHARDS`] clients: a blocking client does
/// all its network work (handshakes, reads, decryption) on one thread of
/// its own, so one client for every site made that thread the ceiling.
type ClientKey = (Option<String>, bool, Option<std::path::PathBuf>, usize);

/// Clients per proxy and TLS setting, picked by host.
const CLIENT_SHARDS: usize = 4;

static CLIENTS: LazyLock<Mutex<HashMap<ClientKey, reqwest::blocking::Client>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

fn client(config: &Config, host: &str) -> Result<reqwest::blocking::Client> {
    let shard = host.bytes().fold(0xcbf29ce484222325u64, |h, b| {
        (h ^ u64::from(b)).wrapping_mul(0x100000001b3)
    }) as usize
        % CLIENT_SHARDS;
    let key = (
        config.proxy.clone(),
        config.verify_ssl,
        config.ca_certificate.clone(),
        shard,
    );
    let mut cache = CLIENTS.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(c) = cache.get(&key) {
        return Ok(c.clone());
    }
    let mut b = reqwest::blocking::Client::builder()
        .timeout(None)
        // A dead host fails fast instead of holding a thread for the
        // whole request timeout; idle connections to 10k sites are few
        // and short-lived.
        .connect_timeout(Duration::from_secs(3))
        .pool_idle_timeout(Duration::from_secs(20))
        .pool_max_idle_per_host(2)
        .redirect(reqwest::redirect::Policy::none())
        .dns_resolver(std::sync::Arc::new(crate::dns::Resolver))
        .danger_accept_invalid_certs(!config.verify_ssl);
    if let Some(p) = &config.proxy {
        b = b.proxy(reqwest::Proxy::all(p)?);
    }
    // Also the variable most TLS clients read for extra authorities.
    let env_ca = std::env::var_os("SSL_CERT_FILE").map(std::path::PathBuf::from);
    if let Some(path) = config.ca_certificate.as_ref().or(env_ca.as_ref()) {
        let pem = std::fs::read(path)?;
        for cert in reqwest::Certificate::from_pem_bundle(&pem)? {
            b = b.add_root_certificate(cert);
        }
    }
    let c = b.build()?;
    cache.insert(key, c.clone());
    Ok(c)
}

fn is_global_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let o = v4.octets();
            !(v4.is_private()
                || v4.is_loopback()
                || v4.is_link_local()
                || v4.is_broadcast()
                || v4.is_documentation()
                || v4.is_unspecified()
                || o[0] == 0
                || (o[0] == 100 && (o[1] & 0xc0) == 64) // shared address space
                || (o[0] == 192 && o[1] == 0 && o[2] == 0)
                || (o[0] == 198 && (o[1] & 0xfe) == 18) // benchmarking
                || o[0] >= 240)
        }
        IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                return is_global_ip(IpAddr::V4(v4));
            }
            let s = v6.segments();
            !(v6.is_loopback()
                || v6.is_unspecified()
                || (s[0] & 0xfe00) == 0xfc00 // unique local
                || (s[0] & 0xffc0) == 0xfe80 // link local
                || (s[0] == 0x2001 && s[1] == 0x0db8) // documentation
                || (s[0] & 0xff00) == 0xff00) // multicast
        }
    }
}

/// True if `url` is http(s) and every address its host resolves to is a
/// public one.
pub fn is_public_url(url: &str) -> bool {
    let Ok(u) = url::Url::parse(url) else {
        return false;
    };
    if !matches!(u.scheme(), "http" | "https") {
        return false;
    }
    let Some(host) = u.host_str() else {
        return false;
    };
    let host = host.trim_start_matches('[').trim_end_matches(']');
    if let Ok(ip) = host.parse::<IpAddr>() {
        return is_global_ip(ip);
    }
    crate::dns::lookup(host).is_ok_and(|ips| ips.iter().all(|ip| is_global_ip(*ip)))
}

/// Returns an error unless `url` is public or private hosts are allowed;
/// a name that does not resolve is a [`Error::Dns`].
pub fn ensure_public(url: &str, config: &Config) -> Result<()> {
    if config.allow_private_hosts {
        return Ok(());
    }
    if let Some(host) = url::Url::parse(url)
        .ok()
        .filter(|u| matches!(u.scheme(), "http" | "https"))
        .and_then(|u| u.host_str().map(str::to_string))
        && host.parse::<IpAddr>().is_err()
        && !host.starts_with('[')
        && let Err(e) = crate::dns::lookup(&host)
    {
        metrics::incr("fetch.dns_errors");
        return Err(Error::Dns(e.to_string()));
    }
    if is_public_url(url) {
        Ok(())
    } else {
        metrics::incr("fetch.blocked_private");
        Err(Error::PrivateHost(url.to_string()))
    }
}

/// True if the response holds binary data (PDF, images, archives...).
pub fn is_binary(resp: &FetchResponse) -> bool {
    if let Some(ct) = resp.content_type() {
        let ct = ct.to_ascii_lowercase();
        if ct.starts_with("application")
            && !ct.contains("json")
            && !ct.contains("xml")
            && !ct.contains("javascript")
        {
            return true;
        }
        if ["image", "video", "audio", "font"]
            .iter()
            .any(|p| ct.starts_with(p))
        {
            return true;
        }
    }
    if resp
        .header("content-disposition")
        .is_some_and(|d| d.to_ascii_lowercase().contains("attachment"))
    {
        return true;
    }
    let head = &resp.body[..resp.body.len().min(1000)];
    if head.is_empty() {
        return false;
    }
    let text = String::from_utf8_lossy(head);
    if text.contains("<html") || text.contains("<HTML") {
        return false;
    }
    let chars: Vec<char> = text.chars().collect();
    let printable = chars
        .iter()
        .filter(|&&c| (31 < c as u32 && (c as u32) < 128) || matches!(c, '\t' | '\n' | '\r'))
        .count();
    let non_ascii_text = chars
        .iter()
        .filter(|&&c| c as u32 >= 128 && c != '\u{fffd}')
        .count();
    // Unlike newspaper4k, letters outside ASCII count as text, so pages in
    // other scripts are not taken for binary data.
    ((printable + non_ascii_text) as f64 / chars.len() as f64) < 0.6
}

impl Fetcher for HttpFetcher {
    fn fetch(&self, req: &FetchRequest, config: &Config) -> Result<FetchResponse> {
        let start = Instant::now();
        let timeout = req.timeout.unwrap_or(config.request_timeout);
        let client = client(config, &crate::urls::get_domain(&req.url))?;
        let mut url = req.url.clone();
        let mut history = Vec::new();
        loop {
            ensure_public(&url, config)?;
            let mut rb = client.get(&url).timeout(timeout);
            let random = config.user_agent() == Some(crate::config::RANDOM_USER_AGENT);
            // A host that refused browsers but not the tool's name gets the name.
            let named = random && hosts::named(&urls::get_domain(&url));
            let browser = random && !named;
            for (k, v) in &config.headers {
                if k.eq_ignore_ascii_case("user-agent") && named {
                    rb = rb.header(k.as_str(), crate::config::USER_AGENT);
                } else if k.eq_ignore_ascii_case("user-agent") && browser {
                    rb = rb.header(k.as_str(), browser_user_agent(&url));
                } else {
                    rb = rb.header(k.as_str(), v.as_str());
                }
            }
            // The rest of what a browser sends with its User-Agent.
            if browser {
                let has = |h: &str| config.headers.keys().any(|k| k.eq_ignore_ascii_case(h));
                if !has("accept") {
                    rb = rb.header(
                        "Accept",
                        "text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8",
                    );
                }
                if !has("accept-language") {
                    rb = rb.header("Accept-Language", "en-US,en;q=0.9");
                }
            }
            for (k, v) in &req.headers {
                rb = rb.header(k.as_str(), v.as_str());
            }
            if !config.cookies.is_empty() {
                let c: Vec<String> = config
                    .cookies
                    .iter()
                    .map(|(k, v)| format!("{k}={v}"))
                    .collect();
                rb = rb.header("Cookie", c.join("; "));
            }
            let resp = rb.send()?;
            let status = resp.status().as_u16();
            if resp.status().is_redirection()
                && config.allow_redirects
                && history.len() < MAX_REDIRECTS
                && let Some(loc) = resp.headers().get("location").and_then(|v| v.to_str().ok())
            {
                let next = urls::urljoin(&url, loc);
                history.push(url);
                url = next;
                continue;
            }
            let headers: Vec<(String, String)> = resp
                .headers()
                .iter()
                .map(|(k, v)| {
                    (
                        k.as_str().to_ascii_lowercase(),
                        String::from_utf8_lossy(v.as_bytes()).to_string(),
                    )
                })
                .collect();
            let limit = req.max_bytes.unwrap_or(MAX_BODY_BYTES);
            let mut body = Vec::new();
            resp.take(limit as u64).read_to_end(&mut body)?;
            let out = FetchResponse {
                url,
                status,
                headers,
                body,
                history,
                elapsed: start.elapsed(),
            };
            if !req.allow_binary && !config.allow_binary_content && is_binary(&out) {
                metrics::incr("fetch.binary");
                return Err(Error::BinaryData(out.url));
            }
            return Ok(out);
        }
    }
}

/// Downloads with the configured fetcher, recording metrics and the
/// latency and status per host in the site profiles.
pub fn fetch(req: &FetchRequest, config: &Config) -> Result<FetchResponse> {
    let fetcher: Arc<dyn Fetcher> = config
        .fetcher
        .clone()
        .unwrap_or_else(|| Arc::new(HttpFetcher));
    let host = urls::tld_extract(&req.url);
    let site = format!("{}.{}", host.domain, host.suffix);
    let mut req = req.clone();
    if req.timeout.is_none()
        && let Some(t) = config.profiles.fetch_timeout(&site, config.request_timeout)
    {
        req.timeout = Some(t);
    }
    // Politeness applies to real downloads, not to test fetchers.
    let polite = config.fetcher.is_none();
    let cache = config
        .http_cache
        .as_deref()
        .filter(|_| polite && crate::http_cache::cacheable_with(&req, config));
    let cached = cache.and_then(|d| crate::http_cache::get(d, &req));
    if let Some(e) = &cached
        && e.age < config.cache_ttl
    {
        metrics::incr("fetch.cache_hit");
        let mut t = crate::spans::Timer::new(&req.url, "fetch");
        t.attr("cache", "hit");
        return Ok(e.response.clone());
    }
    let asked = req.clone();
    if let Some(e) = &cached {
        req.headers.extend(e.validators());
    }
    let host = urls::get_domain(&req.url);
    // One of the site's few slots, held until the answer (and its retry
    // under the tool's name) is in.
    let _slot = polite.then(|| hosts::slot(&host, hosts::limit(&host, config.max_per_site)));
    if polite {
        let _t = crate::spans::Timer::new(&asked.url, "throttle_wait");
        hosts::wait_turn_jittered(&host, config.host_delay, config.host_delay_jitter)?;
    }
    let mut traced = crate::spans::Timer::new(&asked.url, "fetch");
    traced.attr(
        "cache",
        if cached.is_some() {
            "revalidated"
        } else {
            "miss"
        },
    );
    let start = Instant::now();
    let mut res = fetcher.fetch(&req, config);
    let mut elapsed = start.elapsed();
    if let Ok(r) = &res {
        traced.attr("status", r.status.to_string());
    }
    traced.end();
    if polite {
        match &res {
            Ok(r) => hosts::answered(&host, r),
            // No answer: not our own doing (a refused robots.txt rule,
            // a private address) but the host or the way to it.
            Err(Error::Http(_)) => hosts::unreachable(&host),
            Err(_) => {}
        }
    }
    // A 403 to a browser user agent is asked once more under the tool's own
    // name; if that gets in, the host keeps the name.
    let random = config.user_agent() == Some(crate::config::RANDOM_USER_AGENT);
    if polite
        && random
        && res.as_ref().is_ok_and(|r| r.status == 403)
        && hosts::first_name_try(&host)
    {
        hosts::set_named(&host, true);
        hosts::wait_turn_jittered(&host, config.host_delay, config.host_delay_jitter)?;
        let start = Instant::now();
        let again = fetcher.fetch(&req, config);
        elapsed = start.elapsed();
        match &again {
            Ok(r) if r.status < 400 => {
                metrics::incr("fetch.named_retry_ok");
                log::info!("{host} refused a browser but let newspaper's own name in");
            }
            _ => {
                metrics::incr("fetch.named_retry_refused");
                hosts::set_named(&host, false);
            }
        }
        if let Ok(r) = &again {
            hosts::answered(&host, r);
        }
        res = again;
    }
    metrics::observe("fetch", elapsed);
    if let Some(d) = cache {
        match (&res, &cached) {
            (Ok(r), Some(e)) if r.status == 304 => {
                metrics::incr("fetch.cache_not_modified");
                crate::http_cache::touch(d, &asked, e);
                return Ok(e.response.clone());
            }
            (Ok(r), _) => crate::http_cache::put(d, &asked, r, config.cache_max_bytes),
            _ => {}
        }
    }
    match &res {
        Ok(r) => {
            metrics::incr("fetch.ok");
            if r.status >= 400 {
                metrics::incr(&format!("fetch.status_{}xx", r.status / 100));
            }
            metrics::add("fetch.bytes", r.body.len() as u64);
            let kind = page_kind(&r.url, &r.headers, &r.body);
            metrics::incr(&format!("fetch.pages.{kind}"));
            metrics::add(&format!("fetch.bytes.{kind}"), r.body.len() as u64);
            // What an early stop after the meta tags would read: the bytes
            // up to `</head>`, or all of them when there is none.
            if matches!(kind, "article" | "section" | "homepage") {
                let head = head_end(&r.body).unwrap_or(r.body.len());
                metrics::add(&format!("fetch.head_bytes.{kind}"), head as u64);
            }
            config.profiles.record_fetch(&site, elapsed, Some(r.status));
        }
        Err(e) => {
            metrics::incr("fetch.error");
            if !matches!(e, Error::PrivateHost(_) | Error::Robots(_)) {
                config.profiles.record_fetch(&site, elapsed, None);
            }
        }
    }
    res
}

/// Per-host pacing and back-off, shared by every download of the process,
/// so a site is not hit faster than it allows and not at all for a while
/// after it refuses.
pub mod hosts {
    use super::*;

    /// Longest wait for a host's turn before giving up on the request.
    const MAX_WAIT: Duration = Duration::from_secs(5);
    const MAX_CRAWL_DELAY: Duration = Duration::from_secs(10);
    const MAX_RETRY_AFTER: Duration = Duration::from_secs(120);
    const DEFAULT_RETRY_AFTER: Duration = Duration::from_secs(30);
    const BOT_CHECK_PAUSE: Duration = Duration::from_secs(600);
    const REFUSALS_PAUSE: Duration = Duration::from_secs(1800);
    const MAX_REFUSALS: u32 = 4;
    /// Failures in a row (no answer, a timeout, a 500, 502 or 504) after
    /// which a host is taken as down.
    const DOWN_AFTER: u32 = 3;
    /// First pause of a host that is down; it doubles while the host stays
    /// down, up to `MAX_DOWN_PAUSE`.
    const DOWN_PAUSE: Duration = Duration::from_secs(30);
    const MAX_DOWN_PAUSE: Duration = Duration::from_secs(1800);

    #[derive(Debug)]
    struct Host {
        next: Instant,
        until: Option<Instant>,
        refusals: u32,
        crawl_delay: Duration,
        /// The host refused the browser user agent and let the tool's
        /// own name in: the name is sent from then on.
        named: bool,
        /// The name was tried already (it is tried once per host).
        name_tried: bool,
        /// When the last requests were sent, the oldest first.
        sent: std::collections::VecDeque<Instant>,
        /// Requests in a row the host did not answer, or answered with a
        /// server error.
        down: u32,
        /// The share of `max_per_site` the site gets now, from 1/4 to 1:
        /// halved when it refuses, errs or times out, back by a tenth a
        /// clean answer.
        health: f64,
    }

    /// Requests open per site, and a signal when one closes.
    static OPEN: LazyLock<(Mutex<HashMap<String, usize>>, Condvar)> =
        LazyLock::new(|| (Mutex::new(HashMap::new()), Condvar::new()));

    /// A request slot of a site, given back when dropped.
    #[derive(Debug)]
    pub struct Slot(Option<String>);

    impl Drop for Slot {
        fn drop(&mut self) {
            let Some(site) = self.0.take() else {
                return;
            };
            let (m, cv) = &*OPEN;
            let mut open = m.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(n) = open.get_mut(&site) {
                *n = n.saturating_sub(1);
                if *n == 0 {
                    open.remove(&site);
                }
            }
            cv.notify_all();
        }
    }

    /// The registrable domain of `host` (`www.bbc.co.uk` -> `bbc.co.uk`).
    fn site_key(host: &str) -> String {
        let t = urls::tld_extract(&format!("https://{host}/"));
        if t.domain.is_empty() || t.suffix.is_empty() {
            host.to_ascii_lowercase()
        } else {
            format!("{}.{}", t.domain, t.suffix).to_ascii_lowercase()
        }
    }

    const MIN_HEALTH: f64 = 0.25;

    /// The requests the site of `host` may have open now: `configured`
    /// times the site's health and the machine's share, never more than
    /// `configured` (out of politeness), at least one; 0 for no limit.
    pub fn limit(host: &str, configured: usize) -> usize {
        if configured == 0 {
            return 0;
        }
        let health = with(host, |h| h.health);
        let share = crate::load::net_share().min(1.0);
        ((configured as f64 * health * share).round() as usize).max(1)
    }

    /// Waits until the site of `host` has fewer than `max` requests open,
    /// then takes a slot; `max` 0 takes none.
    pub fn slot(host: &str, max: usize) -> Slot {
        if max == 0 {
            return Slot(None);
        }
        let site = site_key(host);
        let (m, cv) = &*OPEN;
        let mut open = m.lock().unwrap_or_else(|e| e.into_inner());
        let mut waited = false;
        while open.get(&site).copied().unwrap_or(0) >= max {
            waited = true;
            open = cv.wait(open).unwrap_or_else(|e| e.into_inner());
        }
        if waited {
            metrics::incr("fetch.site_slot_waits");
        }
        *open.entry(site.clone()).or_insert(0) += 1;
        Slot(Some(site))
    }

    /// The requests open now to the site of `host`.
    pub fn open_requests(host: &str) -> usize {
        let (m, _) = &*OPEN;
        let open = m.lock().unwrap_or_else(|e| e.into_inner());
        open.get(&site_key(host)).copied().unwrap_or(0)
    }

    /// How long request times are remembered.
    const SENT_WINDOW: Duration = Duration::from_secs(600);

    /// The requests sent in the last `window` (at most 10 minutes) to the
    /// hosts of `site`: the site itself and its subdomains.
    pub fn recent_requests(site: &str, window: Duration) -> usize {
        let since = Instant::now().checked_sub(window);
        let map = HOSTS.lock().unwrap_or_else(|e| e.into_inner());
        map.iter()
            .filter(|(h, _)| {
                h.as_str() == site || h.strip_suffix(site).is_some_and(|p| p.ends_with('.'))
            })
            .map(|(_, h)| {
                h.sent
                    .iter()
                    .filter(|&&t| since.is_none_or(|s| t >= s))
                    .count()
            })
            .sum()
    }

    static HOSTS: LazyLock<Mutex<HashMap<String, Host>>> =
        LazyLock::new(|| Mutex::new(HashMap::new()));

    fn with<T>(host: &str, f: impl FnOnce(&mut Host) -> T) -> T {
        let mut map = HOSTS.lock().unwrap_or_else(|e| e.into_inner());
        let h = map.entry(host.to_string()).or_insert_with(|| Host {
            next: Instant::now(),
            until: None,
            refusals: 0,
            crawl_delay: Duration::ZERO,
            named: false,
            name_tried: false,
            sent: std::collections::VecDeque::new(),
            down: 0,
            health: 1.0,
        });
        f(h)
    }

    /// True if the host is sent the tool's own name, not a browser's.
    pub fn named(host: &str) -> bool {
        HOSTS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(host)
            .is_some_and(|h| h.named)
    }

    /// True the first time it is asked for a host: the tool's name is tried
    /// once per host.
    pub fn first_name_try(host: &str) -> bool {
        with(host, |h| !std::mem::replace(&mut h.name_tried, true))
    }

    /// Sends the tool's own name to the host from now on (or not).
    pub fn set_named(host: &str, named: bool) {
        with(host, |h| h.named = named);
    }

    /// The host's robots.txt `Crawl-delay`, in seconds (at most 10).
    pub fn set_crawl_delay(host: &str, seconds: f64) {
        if seconds.is_finite() && seconds > 0.0 {
            let d = Duration::from_secs_f64(seconds).min(MAX_CRAWL_DELAY);
            with(host, |h| h.crawl_delay = d);
        }
    }

    /// Waits for the host's turn; an error if it is left alone for longer
    /// than a few seconds.
    pub fn wait_turn(host: &str, delay: Duration) -> Result<()> {
        wait_turn_jittered(host, delay, 0.0)
    }

    /// `delay` drawn at random within `jitter` of it (a share, 0 to 1): the
    /// same on average, never at a fixed beat.
    pub(crate) fn jittered(delay: Duration, jitter: f64) -> Duration {
        if jitter <= 0.0 || delay.is_zero() {
            return delay;
        }
        let j = jitter.min(1.0);
        delay.mul_f64(rand::random_range((1.0 - j)..=(1.0 + j)))
    }

    /// [`wait_turn`] with the wait after this request varying at random
    /// by `jitter`.
    pub fn wait_turn_jittered(host: &str, delay: Duration, jitter: f64) -> Result<()> {
        let now = Instant::now();
        let start = with(host, |h| {
            if let Some(u) = h.until {
                if u > now + MAX_WAIT {
                    return Err((u - now).as_secs());
                }
                h.next = h.next.max(u);
            }
            let start = h.next.max(now);
            h.next = start + jittered(delay.max(h.crawl_delay), jitter);
            while h.sent.front().is_some_and(|&t| t + SENT_WINDOW < now) {
                h.sent.pop_front();
            }
            h.sent.push_back(start);
            Ok(start)
        });
        match start {
            Ok(s) => {
                if s > now {
                    std::thread::sleep(s - now);
                }
                Ok(())
            }
            Err(secs) => {
                metrics::incr("fetch.host_backoff");
                Err(Error::HostBackoff(host.to_string(), secs))
            }
        }
    }

    /// The pause of a host failing `n` times in a row: none below
    /// `DOWN_AFTER`, then 30 s, doubling up to 30 minutes.
    pub(crate) fn down_pause(n: u32) -> Option<Duration> {
        (n >= DOWN_AFTER).then(|| {
            DOWN_PAUSE
                .saturating_mul(1 << (n - DOWN_AFTER).min(10))
                .min(MAX_DOWN_PAUSE)
        })
    }

    /// Learns that the host did not answer (no connection, a timeout) or
    /// answered with a server error: a host failing again and again is
    /// down, and is left alone a while, longer each time, instead of
    /// holding up downloads of other sites.
    pub fn unreachable(host: &str) {
        let now = Instant::now();
        with(host, |h| {
            h.down += 1;
            h.health = (h.health / 2.0).max(MIN_HEALTH);
            if let Some(p) = down_pause(h.down) {
                if h.down == DOWN_AFTER {
                    log::warn!("{host} seems down; trying again in {}s", p.as_secs());
                }
                metrics::incr("fetch.host_down");
                h.until = Some(h.until.map_or(now + p, |u| u.max(now + p)));
            }
        });
    }

    /// Whether the host is left alone now (down, or asked us to wait).
    pub fn paused(host: &str) -> bool {
        let now = Instant::now();
        with(host, |h| h.until.is_some_and(|u| u > now + MAX_WAIT))
    }

    /// Learns from the host's answer: refusals pause it.
    pub fn answered(host: &str, r: &FetchResponse) {
        if matches!(r.status, 500 | 502 | 504 | 520..=524) {
            unreachable(host);
            return;
        }
        with(host, |h| {
            if h.down >= DOWN_AFTER {
                log::info!("{host} is back");
            }
            h.down = 0;
        });
        let pause = match r.status {
            429 | 503 => Some(
                retry_after(r)
                    .unwrap_or(DEFAULT_RETRY_AFTER)
                    .min(MAX_RETRY_AFTER),
            ),
            403 if bot_check(r) => Some(BOT_CHECK_PAUSE),
            403 => Some(Duration::ZERO),
            _ => None,
        };
        let now = Instant::now();
        with(host, |h| match pause {
            None => {
                h.refusals = 0;
                h.health = (h.health + 0.1).min(1.0);
            }
            Some(p) => {
                h.refusals += 1;
                h.health = (h.health / 2.0).max(MIN_HEALTH);
                // One bot check is often one guarded URL (a sitemap, say):
                // the site is left alone only when it checks again.
                let p = if p == BOT_CHECK_PAUSE && h.refusals < 2 {
                    Duration::ZERO
                } else {
                    p
                };
                let p = if h.refusals >= MAX_REFUSALS {
                    log::warn!(
                        "{host} refused {} requests in a row; leaving it alone for 30 minutes",
                        h.refusals
                    );
                    REFUSALS_PAUSE
                } else {
                    p
                };
                if !p.is_zero() {
                    metrics::incr("fetch.host_paused");
                    h.until = Some(h.until.map_or(now + p, |u| u.max(now + p)));
                }
            }
        });
    }

    fn header<'a>(r: &'a FetchResponse, name: &str) -> Option<&'a str> {
        r.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }

    /// `Retry-After`: seconds or an HTTP date.
    fn retry_after(r: &FetchResponse) -> Option<Duration> {
        let v = header(r, "retry-after")?.trim();
        if let Ok(s) = v.parse::<u64>() {
            return Some(Duration::from_secs(s));
        }
        let t = chrono::DateTime::parse_from_rfc2822(v).ok()?;
        let secs = (t.timestamp() - chrono::Utc::now().timestamp()).max(0);
        Some(Duration::from_secs(secs as u64))
    }

    /// A challenge page (Cloudflare, Akamai, a captcha) rather than a plain
    /// refusal.
    fn bot_check(r: &FetchResponse) -> bool {
        if header(r, "cf-mitigated").is_some() {
            return true;
        }
        let head = String::from_utf8_lossy(&r.body[..r.body.len().min(8192)]).to_lowercase();
        [
            "just a moment",
            "captcha",
            "are you a robot",
            "access denied",
            "attention required",
        ]
        .iter()
        .any(|m| head.contains(m))
    }

    /// Forgets every host's state (for tests).
    pub fn reset() {
        HOSTS.lock().unwrap_or_else(|e| e.into_inner()).clear();
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn one_client_whatever_the_timeouts() {
            let c = Config::default();
            let a = client(&c, "example.com").unwrap();
            let _ = client(&c, "example.com").unwrap();
            let n = CLIENTS.lock().unwrap().len();
            let _ = a;
            assert!(n >= 1);
            let _ = client(&c, "example.com").unwrap();
            assert_eq!(
                CLIENTS.lock().unwrap().len(),
                n,
                "no new client for the same settings"
            );
        }

        fn resp(status: u16, headers: &[(&str, &str)], body: &str) -> FetchResponse {
            FetchResponse {
                url: "https://x.example/".into(),
                status,
                headers: headers
                    .iter()
                    .map(|(k, v)| (k.to_string(), v.to_string()))
                    .collect(),
                body: body.as_bytes().to_vec(),
                history: vec![],
                elapsed: Duration::ZERO,
            }
        }

        #[test]
        fn named_retry_after_a_403_to_browsers() {
            // A server that refuses browsers and lets rnews in.
            let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let addr = l.local_addr().unwrap();
            let seen = Arc::new(Mutex::new(Vec::<String>::new()));
            let log = Arc::clone(&seen);
            std::thread::spawn(move || {
                for s in l.incoming().flatten() {
                    use std::io::{BufRead, BufReader, Write};
                    let mut r = BufReader::new(&s);
                    let mut ua = String::new();
                    loop {
                        let mut h = String::new();
                        if r.read_line(&mut h).map_or(true, |n| n == 0) || h == "\r\n" {
                            break;
                        }
                        if let Some(v) = h.to_ascii_lowercase().strip_prefix("user-agent:") {
                            ua = v.trim().to_string();
                        }
                    }
                    let ok = ua.starts_with("rnews");
                    log.lock().unwrap().push(ua);
                    let (st, body) = if ok {
                        ("200 OK", "<html>in</html>")
                    } else {
                        ("403 Forbidden", "no")
                    };
                    let _ = write!(
                        &s,
                        "HTTP/1.1 {st}\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                }
            });
            let mut c = Config::default();
            c.allow_private_hosts = true;
            c.host_delay = Duration::ZERO;
            let url = format!("http://{addr}/a");
            let r = fetch(&FetchRequest::get(&url), &c).unwrap();
            assert_eq!(r.status, 200);
            let r = fetch(&FetchRequest::get(&format!("http://{addr}/b")), &c).unwrap();
            assert_eq!(r.status, 200);
            let seen = seen.lock().unwrap().clone();
            assert_eq!(seen.len(), 3, "browser, name, then the name: {seen:?}");
            assert!(!seen[0].starts_with("rnews"), "a browser first: {seen:?}");
            assert!(seen[1..].iter().all(|u| u.starts_with("rnews")), "{seen:?}");
        }

        #[test]
        fn paces_and_backs_off() {
            let h = "pace.example";
            let t = Instant::now();
            for _ in 0..3 {
                wait_turn(h, Duration::from_millis(50)).unwrap();
            }
            assert!(t.elapsed() >= Duration::from_millis(100));

            let h = "busy.example";
            answered(h, &resp(429, &[("retry-after", "60")], ""));
            assert!(
                matches!(wait_turn(h, Duration::ZERO), Err(Error::HostBackoff(_, s)) if s >= 50)
            );

            let h = "short.example";
            answered(h, &resp(503, &[("retry-after", "1")], ""));
            let t = Instant::now();
            wait_turn(h, Duration::ZERO).unwrap();
            assert!(t.elapsed() >= Duration::from_millis(900));

            // One guarded URL does not stop the site; a second check does.
            let h = "cf.example";
            answered(h, &resp(403, &[], "<title>Just a moment...</title>"));
            assert!(wait_turn(h, Duration::ZERO).is_ok());
            answered(h, &resp(403, &[], "<title>Just a moment...</title>"));
            assert!(wait_turn(h, Duration::ZERO).is_err());

            let h = "plain403.example";
            for i in 0..MAX_REFUSALS {
                assert!(wait_turn(h, Duration::ZERO).is_ok(), "{i}");
                answered(h, &resp(403, &[], "forbidden"));
            }
            assert!(wait_turn(h, Duration::ZERO).is_err());

            let h = "ok.example";
            answered(h, &resp(403, &[], ""));
            answered(h, &resp(200, &[], ""));
            assert!(wait_turn(h, Duration::ZERO).is_ok());
        }
    }
}

/// Decodes HTML bytes: a byte order mark, then the `charset` of the
/// Content-Type header, then a `<meta charset>` in the first 4 KiB, then a
/// guess from the bytes.
pub fn decode_html(body: &[u8], content_type: Option<&str>) -> String {
    if let Some((enc, bom)) = encoding_rs::Encoding::for_bom(body) {
        return enc.decode_without_bom_handling(&body[bom..]).0.into_owned();
    }
    static CHARSET: LazyLock<regex::Regex> =
        LazyLock::new(|| regex::Regex::new(r#"(?i)charset\s*=\s*["']?([\w\-:]+)"#).unwrap());
    static META: LazyLock<BytesRegex> = LazyLock::new(|| {
        BytesRegex::new(r#"(?i)<meta[^>]+charset\s*=\s*["']?([\w\-:]+)"#).unwrap()
    });
    let label = content_type
        .and_then(|ct| CHARSET.captures(ct).map(|c| c[1].to_string()))
        .or_else(|| {
            META.captures(&body[..body.len().min(4096)])
                .map(|c| String::from_utf8_lossy(&c[1]).to_string())
        });
    let enc = label
        .and_then(|l| encoding_rs::Encoding::for_label(l.as_bytes()))
        .unwrap_or_else(|| {
            if std::str::from_utf8(body).is_ok() {
                encoding_rs::UTF_8
            } else {
                let mut d = chardetng::EncodingDetector::new(chardetng::Iso2022JpDetection::Deny);
                d.feed(body, true);
                d.guess(None, chardetng::Utf8Detection::Allow)
            }
        });
    enc.decode_without_bom_handling(body).0.into_owned()
}

fn html_from(resp: &FetchResponse, config: &Config) -> String {
    if let Some(ct) = resp.content_type()
        && let Some(html) = config.ignored_content_types_defaults.get(ct)
    {
        return html.clone();
    }
    resp.text()
}

/// The page at `url` as text with its status and redirect history.
pub fn get_html_status(url: &str, config: &Config) -> Result<(String, u16, Vec<String>)> {
    let resp = fetch(&FetchRequest::get(url), config)?;
    if resp.status != 200 {
        log::warn!("bad status code {} on URL: {url}", resp.status);
    }
    Ok((html_from(&resp, config), resp.status, resp.history))
}

/// The page at `url` as text. HTTP errors give an error when
/// `http_success_only` is set and an empty string otherwise.
pub fn get_html(url: &str, config: &Config) -> Result<String> {
    let (html, status, _) = get_html_status(url, config)?;
    if status >= 400 {
        if config.http_success_only {
            return Err(Error::Article(format!(
                "http error when downloading {url}. Status code: {status}"
            )));
        }
        return Ok(String::new());
    }
    Ok(html)
}

/// The text of a response already downloaded, or `None` for HTTP errors.
pub fn response_html(resp: &FetchResponse, config: &Config) -> Option<String> {
    (resp.status < 400).then(|| html_from(resp, config))
}

/// Downloads `urls` on `config.number_threads` threads; failed downloads
/// are `None`. The order of the results is that of `urls`.
pub fn multithread_request(urls: &[String], config: &Config) -> Vec<Option<FetchResponse>> {
    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(config.number_threads.max(1))
        .build();
    let run = || {
        urls.par_iter()
            .map(|u| match fetch(&FetchRequest::get(u), config) {
                Ok(r) => Some(r),
                Err(e) => {
                    log::warn!("download error {e} on URL: {u}");
                    None
                }
            })
            .collect()
    };
    match pool {
        Ok(p) => p.install(run),
        Err(_) => run(),
    }
}

/// Browser User-Agent strings, one per line, from the BROWSERS list of
/// uagent (github.com/rangertaha/uagent, src/uagent/uastrings.py).
static BROWSERS: LazyLock<Vec<&'static str>> = LazyLock::new(|| {
    include_str!("../resources/misc/useragents.txt")
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect()
});

/// The browser User-Agent sent to `url`'s host: picked at random once per
/// host and process, so a site sees one browser, not a new one per request.
pub fn browser_user_agent(url: &str) -> &'static str {
    static SEED: LazyLock<u64> = LazyLock::new(rand::random);
    let host = crate::urls::get_domain(url);
    let h = host.bytes().fold(*SEED ^ 0xcbf29ce484222325, |h, b| {
        (h ^ u64::from(b)).wrapping_mul(0x100000001b3)
    });
    BROWSERS[(h % BROWSERS.len() as u64) as usize]
}

/// A random browser User-Agent string.
pub fn random_user_agent() -> String {
    use rand::seq::IndexedRandom;
    BROWSERS
        .choose(&mut rand::rng())
        .map(|s| s.to_string())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pages_are_told_apart_for_metrics() {
        let html = vec![("Content-Type".to_string(), "text/html".to_string())];
        let xml = vec![("Content-Type".to_string(), "application/xml".to_string())];
        let k = |u: &str, h: &[(String, String)], b: &str| page_kind(u, h, b.as_bytes());
        assert_eq!(
            k("https://ex.com/robots.txt", &[], "User-agent: *"),
            "robots"
        );
        assert_eq!(k("https://ex.com/sitemap.xml", &xml, "<urlset>"), "sitemap");
        assert_eq!(k("https://ex.com/rss", &xml, "<rss>"), "feed");
        assert_eq!(k("https://ex.com/", &html, "<html>"), "homepage");
        assert_eq!(
            k(
                "https://ex.com/2026/12/16/a-long-story-about-things.html",
                &html,
                "<html>"
            ),
            "article"
        );
        assert_eq!(k("https://ex.com/sports/", &html, "<html>"), "section");
        assert_eq!(
            head_end(b"<html><HEAD><title>x</title></HEAD><body>"),
            Some(35)
        );
    }

    #[test]
    fn waits_between_requests_vary_around_the_delay() {
        let d = Duration::from_millis(1000);
        let w: Vec<Duration> = (0..200).map(|_| hosts::jittered(d, 0.5)).collect();
        assert!(w.iter().all(|x| *x >= d / 2 && *x <= d * 3 / 2));
        let mean = w.iter().sum::<Duration>() / 200;
        assert!(mean > d * 4 / 5 && mean < d * 6 / 5, "{mean:?}");
        assert!(w.iter().any(|x| *x != w[0]), "not fixed");
        assert_eq!(hosts::jittered(d, 0.0), d);
    }

    #[test]
    fn a_site_down_is_left_alone_longer_each_time() {
        assert_eq!(hosts::down_pause(2), None);
        assert_eq!(hosts::down_pause(3), Some(Duration::from_secs(30)));
        assert_eq!(hosts::down_pause(4), Some(Duration::from_secs(60)));
        assert_eq!(hosts::down_pause(40), Some(Duration::from_secs(1800)));
        let host = "down.example";
        for _ in 0..2 {
            hosts::unreachable(host);
        }
        assert!(!hosts::paused(host));
        let gateway = FetchResponse {
            status: 502,
            ..Default::default()
        };
        hosts::answered(host, &gateway);
        assert!(hosts::paused(host));
        assert!(matches!(
            hosts::wait_turn(host, Duration::ZERO),
            Err(Error::HostBackoff(_, s)) if s > 20
        ));
        // A host that answers again is no longer counted as failing.
        let ok = FetchResponse {
            status: 200,
            ..Default::default()
        };
        hosts::answered("up.example", &ok);
        hosts::unreachable("up.example");
        hosts::answered("up.example", &ok);
        hosts::unreachable("up.example");
        hosts::unreachable("up.example");
        assert!(!hosts::paused("up.example"));
    }

    #[test]
    fn requests_to_one_site_stay_within_its_slots() {
        use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
        let peak = Arc::new(AtomicUsize::new(0));
        let threads: Vec<_> = (0..6)
            .map(|i| {
                let peak = Arc::clone(&peak);
                std::thread::spawn(move || {
                    let host = if i % 2 == 0 {
                        "www.slots.example"
                    } else {
                        "feeds.slots.example"
                    };
                    let _s = hosts::slot(host, 2);
                    let open = hosts::open_requests("slots.example");
                    peak.fetch_max(open, SeqCst);
                    std::thread::sleep(Duration::from_millis(30));
                })
            })
            .collect();
        for t in threads {
            t.join().unwrap();
        }
        assert_eq!(peak.load(SeqCst), 2);
        assert_eq!(hosts::open_requests("www.slots.example"), 0);
        // No limit: no slot is taken.
        let _s = hosts::slot("free.example", 0);
        assert_eq!(hosts::open_requests("free.example"), 0);
    }

    #[test]
    fn requests_are_counted_per_site() {
        let w = Duration::from_secs(60);
        for h in ["www.count.example", "feeds.count.example", "count.example"] {
            hosts::wait_turn(h, Duration::ZERO).unwrap();
        }
        hosts::wait_turn("notcount.example", Duration::ZERO).unwrap();
        assert_eq!(hosts::recent_requests("count.example", w), 3);
        assert_eq!(hosts::recent_requests("other.example", w), 0);
    }

    #[test]
    fn private_hosts() {
        assert!(!is_public_url("http://127.0.0.1/x"));
        assert!(!is_public_url("http://10.1.2.3/"));
        assert!(!is_public_url("http://[::1]/"));
        assert!(!is_public_url("http://169.254.169.254/latest"));
        assert!(!is_public_url("ftp://8.8.8.8/"));
        assert!(is_public_url("http://8.8.8.8/"));
        assert!(!is_global_ip("::ffff:192.168.1.1".parse().unwrap()));
    }

    /// A local server answering every request with 200 and `extra`
    /// headers; counts the requests.
    fn counting_server(extra: &'static str) -> (String, Arc<std::sync::atomic::AtomicUsize>) {
        use std::io::{BufRead, BufReader, Write};
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap();
        let n = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let seen = Arc::clone(&n);
        std::thread::spawn(move || {
            for s in l.incoming().flatten() {
                let mut r = BufReader::new(&s);
                loop {
                    let mut h = String::new();
                    if r.read_line(&mut h).map_or(true, |n| n == 0) || h == "\r\n" {
                        break;
                    }
                }
                let i = seen.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                let body = format!("<html>page {i}</html>");
                let _ = write!(
                    &s,
                    "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\n{extra}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
            }
        });
        (format!("http://{addr}/"), n)
    }

    fn caching_config(dir: &std::path::Path) -> Config {
        let mut c = Config::default();
        c.allow_private_hosts = true;
        c.host_delay = Duration::ZERO;
        c.http_cache = Some(dir.to_path_buf());
        c.cache_ttl = Duration::from_secs(3600);
        c
    }

    #[test]
    fn no_cache_for_cookies_credentials_or_no_store() {
        use std::sync::atomic::Ordering::SeqCst;
        let dir = std::env::temp_dir().join(format!("np-cache-auth-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        // A plain page is kept: the second fetch does not reach the site.
        let (url, n) = counting_server("");
        let c = caching_config(&dir);
        fetch(&FetchRequest::get(&url), &c).unwrap();
        fetch(&FetchRequest::get(&url), &c).unwrap();
        assert_eq!(n.load(SeqCst), 1);
        // With cookies, or an Authorization header, it is one user's page.
        let (url, n) = counting_server("");
        let mut c = caching_config(&dir);
        c.cookies.insert("session".into(), "alice".into());
        fetch(&FetchRequest::get(&url), &c).unwrap();
        c.cookies.clear();
        let r = fetch(&FetchRequest::get(&url), &c).unwrap();
        assert_eq!(
            n.load(SeqCst),
            2,
            "a logged-in page was served from the cache"
        );
        assert_eq!(r.body, b"<html>page 1</html>");
        let (url, n) = counting_server("");
        let mut c = caching_config(&dir);
        c.headers.insert("Authorization".into(), "Bearer x".into());
        fetch(&FetchRequest::get(&url), &c).unwrap();
        fetch(&FetchRequest::get(&url), &c).unwrap();
        assert_eq!(n.load(SeqCst), 2);
        // A request with its own validators gets the site's answer.
        let (url, n) = counting_server("");
        let c = caching_config(&dir);
        let mut req = FetchRequest::get(&url);
        req.headers.push(("If-None-Match".into(), "\"v1\"".into()));
        fetch(&req, &c).unwrap();
        fetch(&req, &c).unwrap();
        assert_eq!(n.load(SeqCst), 2);
        // `Cache-Control: no-store` is not kept.
        let (url, n) = counting_server("Cache-Control: private, no-store\r\n");
        fetch(&FetchRequest::get(&url), &c).unwrap();
        fetch(&FetchRequest::get(&url), &c).unwrap();
        assert_eq!(n.load(SeqCst), 2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn blocks_private_by_default() {
        let c = Config::new();
        assert!(matches!(
            ensure_public("http://localhost/", &c),
            Err(Error::PrivateHost(_))
        ));
        let mut c = Config::new();
        c.allow_private_hosts = true;
        assert!(ensure_public("http://localhost/", &c).is_ok());
    }

    #[test]
    fn decodes() {
        let latin1 = b"<meta charset=\"iso-8859-1\"><p>caf\xe9</p>";
        assert!(decode_html(latin1, None).contains("café"));
        assert!(decode_html("<p>café</p>".as_bytes(), None).contains("café"));
        assert!(
            decode_html(b"<p>caf\xe9</p>", Some("text/html; charset=windows-1252"))
                .contains("café")
        );
        assert!(decode_html(b"\xef\xbb\xbf<p>x</p>", None).starts_with("<p>"));
    }

    #[test]
    fn binary_detection() {
        let mut r = FetchResponse {
            headers: vec![("content-type".into(), "application/pdf".into())],
            ..Default::default()
        };
        assert!(is_binary(&r));
        r.headers = vec![("content-type".into(), "text/html".into())];
        r.body = b"<html><body>x</body></html>".to_vec();
        assert!(!is_binary(&r));
        r.body = vec![0u8, 1, 2, 3, 200, 201, 5, 6, 7, 8];
        assert!(is_binary(&r));
    }

    #[test]
    fn one_browser_per_host() {
        let a = browser_user_agent("https://www.example.com/a");
        assert_eq!(a, browser_user_agent("https://www.example.com/b/c"));
        assert!(BROWSERS.contains(&a), "{a}");
        let all: std::collections::HashSet<&str> = (0..200)
            .map(|i| browser_user_agent(&format!("https://site{i}.example/")))
            .collect();
        assert!(all.len() > 5, "{all:?}");
    }

    #[test]
    fn user_agents() {
        let ua = random_user_agent();
        assert!(BROWSERS.contains(&ua.as_str()));
        assert_eq!(BROWSERS.len(), 9371, "uagent's BROWSERS list");
    }
}
