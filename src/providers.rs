//! Providers: news search services a client uses to find news sites and
//! articles, whose results it adds to a newspaperd server
//! ([`crate::client::Client::add_source`]). They run in the client only;
//! servers crawl what they are given.
//!
//! Built in: [`GNews`], the RSS feeds of Google News. Plugins are commands
//! ([`CommandProvider`], `[[providers]]` in the client's configuration):
//! newspaper runs one with the search in its environment and reads the
//! results from its output, one JSON object per line:
//!
//! ```text
//! {"url": "https://news.example/2024/05/01/story", "title": "A story",
//!  "publisher": "Example News", "site": "https://news.example/",
//!  "published": "2024-05-01T10:00:00Z"}
//! ```
//!
//! Only `url` is required; `site` defaults to the home page of `url`.
//!
//! The client's configuration holds the providers' settings:
//!
//! ```toml
//! [[providers]]
//! name = "gnews"
//! language = "en"
//! country = "GB"
//!
//! [[providers]]
//! name = "mysearch"
//! command = "/usr/local/bin/mysearch-newspaper"
//! options = { api_key = "..." }   # NEWSPAPER_OPTION_API_KEY
//! ```

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Read};
use std::process::{Command, Stdio};
use std::sync::LazyLock;
use std::time::{Duration, Instant};

use regex::Regex;
use serde::{Deserialize, Serialize};

use crate::config_file::ProviderEntry;
use crate::{Config, Error, Result};

/// What to look for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Search {
    /// Words to search for; empty for the top stories.
    pub query: String,
    /// Language code, e.g. `en`; empty for the provider's.
    pub language: String,
    /// Country code, e.g. `US`; empty for the provider's.
    pub country: String,
    /// Most results wanted.
    pub limit: usize,
}

impl Default for Search {
    fn default() -> Self {
        Search {
            query: String::new(),
            language: String::new(),
            country: String::new(),
            limit: 100,
        }
    }
}

/// An article a provider found.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Lead {
    /// The article; may be a link through the provider.
    pub url: String,
    pub title: String,
    /// Name of the publication.
    pub publisher: String,
    /// The publication's home page.
    pub site: String,
    /// When it was published, as the provider says it.
    pub published: String,
    /// The provider that found it.
    pub provider: String,
}

/// A news site found by providers: the home page and the leads on it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SiteLead {
    /// Home page, to crawl as a source.
    pub site: String,
    pub publisher: String,
    /// Leads found on it.
    pub articles: usize,
    /// Some of their titles.
    pub titles: Vec<String>,
}

/// A news search service.
pub trait Provider: Send + Sync {
    /// Short name, for `--provider NAME`.
    fn name(&self) -> &str;
    /// Articles matching `q`, at most `q.limit`.
    fn search(&self, q: &Search) -> Result<Vec<Lead>>;
    /// Replaces links through the provider by the articles' own URLs,
    /// before they are sent to a server; how many could not be.
    fn resolve(&self, _leads: &mut [Lead]) -> usize {
        0
    }
}

/// A provider with the settings of its `[[providers]]` entry: its language,
/// country and limit fill in what a search leaves out.
pub struct Configured {
    pub provider: Box<dyn Provider>,
    pub entry: ProviderEntry,
}

impl Configured {
    /// True unless its entry says `enabled = false`.
    pub fn enabled(&self) -> bool {
        self.entry.enabled.unwrap_or(true)
    }

    /// `q` with the provider's settings where it has none.
    pub fn search_for(&self, q: &Search) -> Search {
        let pick = |asked: &str, mine: &Option<String>, default: &str| {
            if !asked.is_empty() {
                asked.to_string()
            } else {
                mine.clone()
                    .filter(|v| !v.is_empty())
                    .unwrap_or_else(|| default.into())
            }
        };
        Search {
            query: q.query.clone(),
            language: pick(&q.language, &self.entry.language, "en"),
            country: pick(&q.country, &self.entry.country, "US"),
            limit: self.entry.limit.map_or(q.limit, |l| l.min(q.limit)).max(1),
        }
    }
}

impl Provider for Configured {
    fn name(&self) -> &str {
        self.provider.name()
    }

    fn search(&self, q: &Search) -> Result<Vec<Lead>> {
        self.provider.search(&self.search_for(q))
    }

    fn resolve(&self, leads: &mut [Lead]) -> usize {
        self.provider.resolve(leads)
    }
}

/// Resolves each lead with the provider that found it (see
/// [`Provider::resolve`]); how many could not be.
pub fn resolve(providers: &[Configured], leads: &mut [Lead]) -> usize {
    let mut failed = 0;
    for p in providers {
        let mut mine: Vec<usize> = (0..leads.len())
            .filter(|&i| leads[i].provider == p.name())
            .collect();
        if mine.is_empty() {
            continue;
        }
        let mut batch: Vec<Lead> = mine.iter().map(|&i| leads[i].clone()).collect();
        failed += p.resolve(&mut batch);
        for (i, l) in mine.drain(..).zip(batch) {
            leads[i] = l;
        }
    }
    failed
}

/// The home page of `url`: `scheme://host/`.
pub fn home_page(url: &str) -> Option<String> {
    let u = url::Url::parse(url).ok()?;
    let host = u.host_str()?;
    if !matches!(u.scheme(), "http" | "https") {
        return None;
    }
    Some(match u.port() {
        Some(p) => format!("{}://{host}:{p}/", u.scheme()),
        None => format!("{}://{host}/", u.scheme()),
    })
}

/// Leads grouped by site, the sites with most leads first.
pub fn sites(leads: &[Lead]) -> Vec<SiteLead> {
    let mut by: BTreeMap<String, SiteLead> = BTreeMap::new();
    for l in leads {
        let Some(site) = home_page(&l.site).or_else(|| home_page(&l.url)) else {
            continue;
        };
        let key = crate::feedback::site_of(&site);
        let s = by.entry(key).or_insert_with(|| SiteLead {
            site: site.clone(),
            publisher: l.publisher.clone(),
            ..Default::default()
        });
        s.articles += 1;
        if s.publisher.is_empty() {
            s.publisher = l.publisher.clone();
        }
        if s.titles.len() < 3 && !l.title.is_empty() {
            s.titles.push(l.title.clone());
        }
    }
    let mut v: Vec<SiteLead> = by.into_values().collect();
    v.sort_by(|a, b| b.articles.cmp(&a.articles).then(a.site.cmp(&b.site)));
    v
}

/// Decodes the XML entities RSS text uses.
fn unescape(s: &str) -> String {
    static ENTITY: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"&(#x[0-9a-fA-F]+|#[0-9]+|amp|lt|gt|quot|apos|nbsp);").unwrap()
    });
    let s = s.trim();
    let s = s
        .strip_prefix("<![CDATA[")
        .and_then(|x| x.strip_suffix("]]>"))
        .unwrap_or(s);
    ENTITY
        .replace_all(s, |c: &regex::Captures| {
            let e = &c[1];
            let ch = match e {
                "amp" => Some('&'),
                "lt" => Some('<'),
                "gt" => Some('>'),
                "quot" => Some('"'),
                "apos" => Some('\''),
                "nbsp" => Some('\u{a0}'),
                _ if e.starts_with("#x") => u32::from_str_radix(&e[2..], 16)
                    .ok()
                    .and_then(char::from_u32),
                _ => e[1..].parse().ok().and_then(char::from_u32),
            };
            ch.map_or_else(|| c[0].to_string(), String::from)
        })
        .into_owned()
}

/// Google News, through its RSS feeds: a search, or the top stories.
#[derive(Debug, Clone)]
pub struct GNews {
    config: Config,
    /// Where the feeds are; for tests.
    pub base: String,
}

impl GNews {
    pub fn new(config: Config) -> Self {
        GNews {
            config,
            base: "https://news.google.com".into(),
        }
    }

    /// The feed URL of a search.
    pub fn feed_url(&self, q: &Search) -> String {
        let lang = if q.language.is_empty() {
            "en"
        } else {
            &q.language
        };
        let country = if q.country.is_empty() {
            "US"
        } else {
            &q.country
        };
        let locale = format!("hl={lang}-{country}&gl={country}&ceid={country}:{lang}");
        if q.query.trim().is_empty() {
            format!("{}/rss?{locale}", self.base)
        } else {
            let words: String =
                url::form_urlencoded::byte_serialize(q.query.trim().as_bytes()).collect();
            format!("{}/rss/search?q={words}&{locale}", self.base)
        }
    }

    /// The items of a Google News feed.
    pub fn parse(xml: &str) -> Vec<Lead> {
        static ITEM: LazyLock<Regex> =
            LazyLock::new(|| Regex::new(r"(?s)<item\b.*?</item>").unwrap());
        let tag = |item: &str, name: &str| -> String {
            let re = Regex::new(&format!(r"(?s)<{name}\b[^>]*>(.*?)</{name}>")).unwrap();
            re.captures(item)
                .map(|c| unescape(&c[1]))
                .unwrap_or_default()
        };
        static SOURCE: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(r#"(?s)<source\b[^>]*\burl="([^"]*)"[^>]*>(.*?)</source>"#).unwrap()
        });
        ITEM.find_iter(xml)
            .filter_map(|m| {
                let item = m.as_str();
                let url = tag(item, "link");
                if url.is_empty() {
                    return None;
                }
                let (site, publisher) = SOURCE
                    .captures(item)
                    .map(|c| (unescape(&c[1]), unescape(&c[2])))
                    .unwrap_or_default();
                // Titles end with " - Publisher".
                let mut title = tag(item, "title");
                if !publisher.is_empty()
                    && let Some(t) = title.strip_suffix(&format!(" - {publisher}"))
                {
                    title = t.to_string();
                }
                Some(Lead {
                    url,
                    title,
                    publisher,
                    site,
                    published: tag(item, "pubDate"),
                    provider: "gnews".into(),
                })
            })
            .collect()
    }
}

impl GNews {
    /// The publisher's URL of a Google News link (`.../articles/ID`), which
    /// Google gives only through its web app: the article page holds a
    /// signature and a time, which a `batchexecute` call trades for the
    /// URL. Other URLs come back as they are.
    pub fn resolve_link(&self, url: &str) -> Result<String> {
        let Some(id) = url
            .contains("news.google.com/")
            .then(|| url.split("/articles/").nth(1))
            .flatten()
            .map(|r| r.split(['?', '#']).next().unwrap_or(r).to_string())
            .filter(|id| !id.is_empty())
        else {
            return Ok(url.to_string());
        };
        let fail = |m: &str| Error::Config(format!("gnews link {url}: {m}"));
        let http = reqwest::blocking::Client::builder()
            .user_agent(crate::network::random_user_agent())
            .timeout(self.config.request_timeout.max(Duration::from_secs(5)))
            .build()?;
        let page = http
            .get(format!("{}/articles/{id}", self.base))
            .send()?
            .text()?;
        static SG: LazyLock<Regex> =
            LazyLock::new(|| Regex::new(r#"data-n-a-sg="([^"]+)""#).unwrap());
        static TS: LazyLock<Regex> =
            LazyLock::new(|| Regex::new(r#"data-n-a-ts="([0-9]+)""#).unwrap());
        let (Some(sg), Some(ts)) = (SG.captures(&page), TS.captures(&page)) else {
            return Err(fail("no signature on its page"));
        };
        let inner = serde_json::json!([
            "garturlreq",
            [
                [
                    "X",
                    "X",
                    ["X", "X"],
                    null,
                    null,
                    1,
                    1,
                    "US:en",
                    null,
                    1,
                    null,
                    null,
                    null,
                    null,
                    null,
                    0,
                    1
                ],
                "X",
                "X",
                1,
                [1, 1, 1],
                1,
                1,
                null,
                0,
                0,
                null,
                0
            ],
            id,
            ts[1].parse::<u64>().unwrap_or(0),
            &sg[1]
        ]);
        let req = serde_json::json!([[["Fbv4je", inner.to_string(), null, "generic"]]]);
        let form: String = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("f.req", &req.to_string())
            .finish();
        let body = http
            .post(format!("{}/_/DotsSplashUi/data/batchexecute", self.base))
            .header(
                "Content-Type",
                "application/x-www-form-urlencoded;charset=UTF-8",
            )
            .body(form)
            .send()?
            .text()?;
        // Lines of JSON after a ")]}'" guard; the reply is a JSON string
        // in the "wrb.fr" entry: ["garturlres", URL, 1].
        for line in body.lines().filter(|l| l.starts_with('[')) {
            let Ok(v) = serde_json::from_str::<serde_json::Value>(line) else {
                continue;
            };
            for e in v.as_array().into_iter().flatten() {
                if e[0] == "wrb.fr"
                    && let Some(inner) = e[2].as_str()
                    && let Ok(r) = serde_json::from_str::<serde_json::Value>(inner)
                    && r[0] == "garturlres"
                    && let Some(u) = r[1].as_str()
                {
                    return Ok(u.to_string());
                }
            }
        }
        Err(fail("no URL in Google's answer"))
    }

    /// Resolves the Google News links of `leads` in place, a few at a
    /// time; those that fail keep their link and are counted.
    pub fn resolve_all(&self, leads: &mut [Lead]) -> usize {
        Provider::resolve(self, leads)
    }
}

impl Provider for GNews {
    fn name(&self) -> &str {
        "gnews"
    }

    fn search(&self, q: &Search) -> Result<Vec<Lead>> {
        let xml = crate::network::get_html(&self.feed_url(q), &self.config)?;
        let mut leads = Self::parse(&xml);
        leads.truncate(q.limit.max(1));
        Ok(leads)
    }

    fn resolve(&self, leads: &mut [Lead]) -> usize {
        use rayon::prelude::*;
        let failed = std::sync::atomic::AtomicUsize::new(0);
        let work = |leads: &mut [Lead]| {
            leads
                .par_iter_mut()
                .for_each(|l| match self.resolve_link(&l.url) {
                    Ok(u) => l.url = u,
                    Err(e) => {
                        log::warn!("{e}");
                        failed.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    }
                })
        };
        match rayon::ThreadPoolBuilder::new().num_threads(6).build() {
            Ok(p) => p.install(|| work(leads)),
            Err(_) => work(leads),
        }
        failed.into_inner()
    }
}

/// How long a plugin may run.
const PLUGIN_TIMEOUT: Duration = Duration::from_secs(60);

/// A plugin: a command run by `sh -c` with the search in `NEWSPAPER_QUERY`,
/// `NEWSPAPER_LANGUAGE`, `NEWSPAPER_COUNTRY` and `NEWSPAPER_LIMIT`, printing
/// one JSON [`Lead`] per line.
#[derive(Debug, Clone)]
pub struct CommandProvider {
    pub name: String,
    pub command: String,
    /// In the environment as `NEWSPAPER_OPTION_<KEY>`.
    pub options: BTreeMap<String, String>,
}

impl Provider for CommandProvider {
    fn name(&self) -> &str {
        &self.name
    }

    fn search(&self, q: &Search) -> Result<Vec<Lead>> {
        let fail = |m: String| Error::Config(format!("provider {}: {m}", self.name));
        let mut cmd = Command::new("sh");
        for (k, v) in &self.options {
            let key: String = k
                .chars()
                .map(|c| {
                    if c.is_ascii_alphanumeric() {
                        c.to_ascii_uppercase()
                    } else {
                        '_'
                    }
                })
                .collect();
            cmd.env(format!("NEWSPAPER_OPTION_{key}"), v);
        }
        let mut child = cmd
            .arg("-c")
            .arg(&self.command)
            .env("NEWSPAPER_QUERY", &q.query)
            .env("NEWSPAPER_LANGUAGE", &q.language)
            .env("NEWSPAPER_COUNTRY", &q.country)
            .env("NEWSPAPER_LIMIT", q.limit.to_string())
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| fail(e.to_string()))?;
        let out = child
            .stdout
            .take()
            .ok_or_else(|| fail("no output".into()))?;
        let mut err = child
            .stderr
            .take()
            .ok_or_else(|| fail("no output".into()))?;
        let errors = std::thread::spawn(move || {
            let mut s = String::new();
            let _ = err.read_to_string(&mut s);
            s
        });
        let limit = q.limit.max(1);
        let name = self.name.clone();
        let reader = std::thread::spawn(move || {
            let mut leads = Vec::new();
            let mut bad = 0;
            for line in BufReader::new(out)
                .lines()
                .map_while(std::result::Result::ok)
            {
                let line = line.trim();
                if line.is_empty() {
                    continue;
                }
                match serde_json::from_str::<Lead>(line) {
                    Ok(mut l) if !l.url.is_empty() => {
                        l.provider = name.clone();
                        if leads.len() < limit {
                            leads.push(l);
                        }
                    }
                    _ => bad += 1,
                }
            }
            (leads, bad)
        });
        let started = Instant::now();
        let status = loop {
            if let Some(s) = child.try_wait()? {
                break s;
            }
            if started.elapsed() > PLUGIN_TIMEOUT {
                let _ = child.kill();
                let _ = child.wait();
                return Err(fail(format!("no answer in {}s", PLUGIN_TIMEOUT.as_secs())));
            }
            std::thread::sleep(Duration::from_millis(20));
        };
        let (leads, bad) = reader.join().map_err(|_| fail("reader failed".into()))?;
        let stderr = errors.join().unwrap_or_default();
        if !status.success() {
            let why = stderr.trim();
            return Err(fail(if why.is_empty() {
                status.to_string()
            } else {
                why.to_string()
            }));
        }
        if bad > 0 {
            log::warn!("provider {}: {bad} lines were not results", self.name);
        }
        Ok(leads)
    }
}

/// The built-in providers' names.
pub const BUILT_IN: &[&str] = &["gnews"];

/// The providers of a client: the built-in ones, then the plugins, with the
/// settings of the configuration's `[[providers]]`. Errors on an entry that
/// names no built-in provider and has no command.
pub fn providers(config: &Config, entries: &[ProviderEntry]) -> Result<Vec<Configured>> {
    let mut v = Vec::new();
    for name in BUILT_IN {
        let entry = entries
            .iter()
            .find(|e| e.name == *name && e.command.is_none())
            .cloned()
            .unwrap_or_else(|| ProviderEntry {
                name: name.to_string(),
                ..Default::default()
            });
        v.push(Configured {
            provider: Box::new(GNews::new(config.clone())),
            entry,
        });
    }
    for e in entries {
        match &e.command {
            Some(command) => {
                // A plugin named like a built-in provider replaces it.
                v.retain(|c| c.name() != e.name);
                v.push(Configured {
                    provider: Box::new(CommandProvider {
                        name: e.name.clone(),
                        command: command.clone(),
                        options: e.options.clone(),
                    }),
                    entry: e.clone(),
                });
            }
            None if BUILT_IN.contains(&e.name.as_str()) => {}
            None => {
                return Err(Error::Config(format!(
                    "provider {}: not a built-in one ({}), so it needs a command",
                    e.name,
                    BUILT_IN.join(", ")
                )));
            }
        }
    }
    Ok(v)
}

/// A provider that failed, and why.
pub type ProviderError = (String, String);

/// Searches with every provider of `use_` (the enabled ones with an empty
/// list), each lead once by URL. Providers that fail are left out, with their errors.
pub fn search(
    providers: &[Configured],
    use_: &[String],
    q: &Search,
) -> Result<(Vec<Lead>, Vec<ProviderError>)> {
    for name in use_ {
        if !providers.iter().any(|p| p.name() == name) {
            let names: Vec<&str> = providers.iter().map(|p| p.name()).collect();
            return Err(Error::Config(format!(
                "no provider {name}; providers: {}",
                names.join(", ")
            )));
        }
    }
    let mut leads = Vec::new();
    let mut errors = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let chosen = |p: &&Configured| {
        if use_.is_empty() {
            p.enabled()
        } else {
            use_.iter().any(|n| n == p.name())
        }
    };
    for p in providers.iter().filter(chosen) {
        match p.search(q) {
            Ok(found) => leads.extend(found.into_iter().filter(|l| seen.insert(l.url.clone()))),
            Err(e) => errors.push((p.name().to_string(), e.to_string())),
        }
    }
    Ok((leads, errors))
}

#[cfg(test)]
mod tests {
    use super::*;

    const FEED: &str = r#"<?xml version="1.0" encoding="UTF-8"?><rss version="2.0"><channel>
<title>"climate" - Google News</title>
<item><title>Storms &amp; floods hit the coast - Example News</title>
<link>https://news.google.com/rss/articles/CBMiA?oc=5</link><guid isPermaLink="false">CBMiA</guid>
<pubDate>Wed, 01 May 2024 10:00:00 GMT</pubDate><description>&lt;a href="x"&gt;x&lt;/a&gt;</description>
<source url="https://www.example-news.com">Example News</source></item>
<item><title><![CDATA[Heat records fall - The Daily]]></title>
<link>https://news.google.com/rss/articles/CBMiB?oc=5</link>
<pubDate>Wed, 01 May 2024 09:00:00 GMT</pubDate>
<source url="https://daily.example">The Daily</source></item>
<item><title>Rain returns - Example News</title>
<link>https://news.google.com/rss/articles/CBMiC?oc=5</link>
<source url="https://www.example-news.com">Example News</source></item>
</channel></rss>"#;

    #[test]
    fn reads_google_news() {
        let leads = GNews::parse(FEED);
        assert_eq!(leads.len(), 3);
        assert_eq!(leads[0].title, "Storms & floods hit the coast");
        assert_eq!(leads[0].publisher, "Example News");
        assert_eq!(leads[0].site, "https://www.example-news.com");
        assert_eq!(leads[0].published, "Wed, 01 May 2024 10:00:00 GMT");
        assert_eq!(leads[1].title, "Heat records fall");
        let s = sites(&leads);
        assert_eq!(s.len(), 2);
        assert_eq!(s[0].site, "https://www.example-news.com/");
        assert_eq!((s[0].articles, s[0].titles.len()), (2, 2));

        let g = GNews::new(Config::default());
        let q = Search {
            query: "rate cut".into(),
            language: "fr".into(),
            country: "FR".into(),
            ..Default::default()
        };
        assert_eq!(
            g.feed_url(&q),
            "https://news.google.com/rss/search?q=rate+cut&hl=fr-FR&gl=FR&ceid=FR:fr"
        );
        assert_eq!(
            g.feed_url(&Search::default()),
            "https://news.google.com/rss?hl=en-US&gl=US&ceid=US:en"
        );
    }

    #[test]
    fn resolves_google_news_links() {
        use std::io::{BufRead, BufReader, Read as _, Write};
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", l.local_addr().unwrap());
        std::thread::spawn(move || {
            for stream in l.incoming().flatten() {
                let mut r = BufReader::new(&stream);
                let mut first = String::new();
                r.read_line(&mut first).unwrap();
                let mut len = 0;
                loop {
                    let mut h = String::new();
                    r.read_line(&mut h).unwrap();
                    if h == "\r\n" || h.is_empty() {
                        break;
                    }
                    if let Some(v) = h.to_ascii_lowercase().strip_prefix("content-length:") {
                        len = v.trim().parse().unwrap();
                    }
                }
                let mut body = vec![0; len];
                r.read_exact(&mut body).unwrap();
                let body = String::from_utf8(body).unwrap();
                let reply = if first.starts_with("GET /articles/CBMiA ") {
                    r#"<c-wiz><div jscontroller="x" data-n-a-sg="SIG1" data-n-a-ts="1700000000"></div></c-wiz>"#.to_string()
                } else if first.starts_with("POST /_/DotsSplashUi/data/batchexecute") {
                    let req: String = url::form_urlencoded::parse(body.as_bytes())
                        .find(|(k, _)| k == "f.req")
                        .map(|(_, v)| v.into_owned())
                        .unwrap();
                    assert!(
                        req.contains("CBMiA") && req.contains("SIG1") && req.contains("1700000000"),
                        "{req}"
                    );
                    ")]}'\n\n[[\"wrb.fr\",\"Fbv4je\",\"[\\\"garturlres\\\",\\\"https://www.example-news.com/2024/05/01/storms\\\",1]\",null,null,null,\"generic\"]]".to_string()
                } else {
                    "nothing".to_string()
                };
                let _ = write!(
                    &stream,
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}",
                    reply.len()
                );
            }
        });
        let mut c = Config::default();
        c.allow_private_hosts = true;
        let mut g = GNews::new(c);
        g.base = base;
        assert_eq!(
            g.resolve_link("https://news.google.com/rss/articles/CBMiA?oc=5")
                .unwrap(),
            "https://www.example-news.com/2024/05/01/storms"
        );
        assert_eq!(
            g.resolve_link("https://a.example/x").unwrap(),
            "https://a.example/x"
        );
        let mut leads = GNews::parse(FEED);
        assert_eq!(g.resolve_all(&mut leads), 2, "only CBMiA is known here");
        assert_eq!(
            leads[0].url,
            "https://www.example-news.com/2024/05/01/storms"
        );
    }

    #[test]
    fn plugins_are_commands() {
        let p = CommandProvider {
            name: "mine".into(),
            command: r#"printf '{"url":"https://a.example/x","title":"%s"}\nnot json\n{"title":"no url"}\n{"url":"https://b.example/y"}\n' "$NEWSPAPER_QUERY""#.into(),
            options: BTreeMap::new(),
        };
        let q = Search {
            query: "storm".into(),
            ..Default::default()
        };
        let leads = p.search(&q).unwrap();
        assert_eq!(leads.len(), 2);
        assert_eq!(
            (leads[0].title.as_str(), leads[0].provider.as_str()),
            ("storm", "mine")
        );
        assert_eq!(sites(&leads)[1].site, "https://b.example/");
        let bad = CommandProvider {
            name: "bad".into(),
            command: "echo broken >&2; exit 3".into(),
            options: BTreeMap::new(),
        };
        assert!(bad.search(&q).unwrap_err().to_string().contains("broken"));
    }

    #[test]
    fn settings_from_the_configuration() {
        // gnews' country and switched off; a plugin's command, country and
        // options; a plugin that fails.
        let file: crate::config_file::ConfigFile = toml::from_str(
            r##"
            [[providers]]
            name = "gnews"
            country = "GB"
            enabled = false

            [[providers]]
            name = "mine"
            command = 'printf "{\"url\":\"https://a.example/x\",\"title\":\"%s %s %s\"}\n" "$NEWSPAPER_QUERY" "$NEWSPAPER_COUNTRY" "$NEWSPAPER_OPTION_API_KEY"'
            country = "DE"
            options = { api-key = "k1" }

            [[providers]]
            name = "bad"
            command = "echo broken >&2; exit 3"
            "##,
        )
        .unwrap();
        let all = providers(&Config::default(), &file.providers).unwrap();
        let names: Vec<&str> = all.iter().map(|p| p.name()).collect();
        assert_eq!(names, ["gnews", "mine", "bad"]);
        let q = Search {
            query: "storm".into(),
            ..Default::default()
        };
        assert_eq!(all[0].search_for(&q).country, "GB");
        assert_eq!(all[0].search_for(&q).language, "en");
        let (leads, errors) = search(&all, &[], &q).unwrap();
        assert_eq!(leads.len(), 1, "gnews is off and bad fails: {leads:?}");
        assert_eq!(leads[0].title, "storm DE k1");
        assert_eq!(errors.len(), 1);
        let asked = Search {
            country: "FR".into(),
            ..q.clone()
        };
        let (named, _) = search(&all, &["mine".into()], &asked).unwrap();
        assert_eq!(named[0].title, "storm FR k1");
        let e = search(&all, &["nope".into()], &q).unwrap_err().to_string();
        assert!(e.contains("gnews, mine, bad"), "{e}");
        let unknown = vec![ProviderEntry {
            name: "other".into(),
            ..Default::default()
        }];
        assert!(providers(&Config::default(), &unknown).is_err());
    }
}
