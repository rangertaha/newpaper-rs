//! A news site: its home page, category pages, feeds and articles.

use std::collections::{BTreeSet, HashMap};
use std::path::PathBuf;
use std::sync::LazyLock;
use std::time::{Duration, SystemTime};

use rayon::prelude::*;
use regex::Regex;
use sha1::{Digest, Sha1};
use sha2::Sha256;

use crate::article::Article;
use crate::config::Config;
use crate::dom::Document;
use crate::error::{Error, Result};
use crate::extractors::{self, categories, metadata};
use crate::feedback::site_of;
use crate::metrics;
use crate::network::{self, FetchResponse};
use crate::urls;

/// Most category pages visited per build.
pub const MAX_CATEGORIES: usize = 100;
/// Extra category pages found below productive ones.
const MAX_DEEPER_CATEGORIES: usize = 20;
const CATEGORY_CACHE_SECONDS: u64 = 86_400;

/// A category (section) page of a site.
#[derive(Debug, Clone)]
pub struct Category {
    pub url: String,
    pub html: Option<String>,
    pub doc: Option<Document>,
}

impl Category {
    pub fn new(url: &str) -> Self {
        Category {
            url: url.to_string(),
            html: None,
            doc: None,
        }
    }
}

/// A feed of a site: RSS, Atom or a news sitemap.
#[derive(Debug, Clone, Default)]
pub struct Feed {
    pub url: String,
    pub rss: Option<String>,
    pub title: Option<String>,
    /// One of [`crate::feeds::kind`], once downloaded.
    pub kind: String,
}

/// Most links that look like feeds (`/rss`, `feed.xml`...) checked per site.
const MAX_FEED_LINKS: usize = 15;
/// Most feeds kept per site.
pub const MAX_FEEDS: usize = 30;

/// Where newspaper keeps its caches: the memo of seen article URLs and
/// category lists. See [`crate::paths::cache_dir`].
pub fn cache_dir() -> PathBuf {
    crate::paths::cache_dir()
}

/// The cache directory; the name newspaper4k used.
#[deprecated(
    since = "0.2.0",
    note = "use `cache_dir` (the caches are in the XDG cache directory now)"
)]
pub fn data_dir() -> PathBuf {
    cache_dir()
}

fn domain_to_filename(domain: &str) -> String {
    let f = domain.replace('/', "-");
    format!("{}.txt", f.trim_end_matches('-'))
}

/// Keeps the last `max` URLs of a memo: the newest, appended last. (Cutting
/// its end instead forgot every URL seen once the memo was full, so they
/// were all new again on every build.)
fn keep_newest(seen: &mut Vec<String>, max: usize) {
    if seen.len() > max {
        seen.drain(..seen.len() - max);
    }
}

/// Sitemaps read per level (robots.txt's, then children of indexes).
const MAX_SITEMAPS: usize = 6;
/// Sitemap entries kept, and how recent they must be when dated.
const MAX_SITEMAP_ENTRIES: usize = 400;
const SITEMAP_DAYS: i64 = 3;

/// Requests at once to one site.
pub const MAX_PER_SITE: usize = 4;
/// Downloads refused as too many (429) tried again, one at a time, per batch.
const MAX_RETRIES: usize = 20;
const RETRY_WAIT: std::time::Duration = std::time::Duration::from_millis(1500);

/// A news site.
#[derive(Debug, Clone)]
pub struct Source {
    pub config: Config,
    /// Download priorities of `articles`, in their order, for the URL
    /// frontier; empty: the order of `articles`.
    pub link_priority: Vec<i64>,
    pub url: String,
    pub domain: String,
    pub scheme: String,
    pub categories: Vec<Category>,
    pub feeds: Vec<Feed>,
    pub articles: Vec<Article>,
    pub html: String,
    pub doc: Option<Document>,
    pub brand: String,
    pub description: String,
    pub favicon: String,
    /// CSS selector of "read more" links on the articles.
    pub read_more_link: String,
    pub is_parsed: bool,
    pub is_downloaded: bool,
    robots: Option<std::sync::Arc<texting_robots::Robot>>,
    /// The site's robots.txt, read for its sitemaps.
    pub robots_txt: Option<String>,
    /// Recent articles from the site's sitemaps, newest first.
    pub sitemap_entries: Vec<crate::sitemap::Entry>,
    /// Sitemaps (not indexes) that listed articles of the last days: news
    /// sitemaps, worth reading on their own schedule like feeds.
    pub news_sitemaps: Vec<String>,
    /// Feed links found but not downloaded, past [`Config::max_feeds`].
    pub unchecked_feeds: Vec<String>,
}

/// Whether a section's path names a year before this one
/// (`/rugby-world-cup-2023/`): its articles are old.
fn past_year_section(url: &str) -> bool {
    use chrono::Datelike;
    static YEAR: LazyLock<regex::Regex> =
        LazyLock::new(|| regex::Regex::new(r"(?:^|[^0-9])(20[0-9]{2})(?:[^0-9]|$)").unwrap());
    let this = chrono::Utc::now().year();
    let path = urls::split(url, false).path;
    YEAR.captures_iter(&path)
        .filter_map(|c| c[1].parse::<i32>().ok())
        .any(|y| y < this)
}

/// The common feed paths to try on a site: none when its home page
/// (`doc`) links a feed already, since a site that links its feeds rarely
/// has others there, and each guess is a request.
fn feed_guesses(url: &str, doc: Option<&Document>) -> &'static [&'static str] {
    if doc.is_some_and(|d| !extractors::feed_urls(url, &[d]).is_empty()) {
        &[]
    } else {
        &["/feed", "/feeds", "/rss"]
    }
}

impl Source {
    /// A site at `url` (http or https).
    pub fn new(url: &str, config: Config) -> Result<Self> {
        if !url.contains("://") || !url.starts_with("http") {
            return Err(Error::Url(url.to_string()));
        }
        let url = urls::prepare_url(url, None);
        Ok(Source {
            domain: urls::get_domain(&url),
            scheme: urls::get_scheme(&url),
            brand: urls::tld_extract(&url).domain,
            url,
            config,
            categories: Vec::new(),
            feeds: Vec::new(),
            articles: Vec::new(),
            link_priority: Vec::new(),
            html: String::new(),
            doc: None,
            description: String::new(),
            favicon: String::new(),
            read_more_link: String::new(),
            is_parsed: false,
            is_downloaded: false,
            robots: None,
            robots_txt: None,
            sitemap_entries: Vec::new(),
            news_sitemaps: Vec::new(),
            unchecked_feeds: Vec::new(),
        })
    }

    /// The site key for profiles and metrics.
    pub fn site(&self) -> String {
        site_of(&self.url)
    }

    /// Downloads the home page, categories and feeds, and lists the
    /// articles (without downloading them). `input_html` is used as the
    /// home page when given. With `only_homepage`, only links on the home
    /// page are used; with `only_in_path`, only articles below the
    /// source's path are kept.
    pub fn build(
        &mut self,
        input_html: Option<&str>,
        only_homepage: bool,
        only_in_path: bool,
    ) -> Result<()> {
        let _t = metrics::Timer::new("source.build");
        self.init_robots();
        match input_html {
            Some(h) => self.html = h.to_string(),
            None => self.download()?,
        }
        self.parse();
        if only_homepage {
            self.categories = vec![Category {
                url: self.url.clone(),
                html: Some(self.html.clone()),
                doc: self.doc.clone(),
            }];
        } else {
            self.set_categories();
            self.download_categories();
            self.traverse_deeper();
            self.keep_own_page();
        }
        self.parse_categories();
        // Feeds come first: one request lists a site's newest articles.
        if self.config.discover_feeds {
            self.set_feeds();
            self.download_feeds();
            if !only_homepage {
                self.download_sitemaps();
            }
        }
        self.generate_articles(5000, only_in_path);
        metrics::add("source.articles_found", self.articles.len() as u64);
        Ok(())
    }

    /// Reads robots.txt: always for its sitemaps, and for its
    /// rules when [`Config::honor_robots_txt`] is set.
    fn init_robots(&mut self) {
        if self.robots_txt.is_some() {
            return;
        }
        let url = format!("{}://{}/robots.txt", self.scheme, self.domain);
        match network::fetch(&network::FetchRequest::get(&url), &self.config) {
            Ok(r) if r.status < 400 && !self.config.honor_robots_txt => {
                self.robots_txt = Some(r.text());
                self.use_crawl_delay();
            }
            Ok(r) if r.status < 400 => {
                self.robots_txt = Some(r.text());
                self.use_crawl_delay();
                // Rules are looked up under the crawler's own name, whatever
                // User-Agent is sent.
                let agent = match self.config.user_agent() {
                    Some(ua)
                        if ua != crate::config::RANDOM_USER_AGENT
                            && !ua.starts_with("Mozilla/") =>
                    {
                        ua
                    }
                    _ => crate::config::ROBOTS_NAME,
                }
                .to_string();
                match texting_robots::Robot::new(&agent, &r.body) {
                    Ok(robot) => self.robots = Some(std::sync::Arc::new(robot)),
                    Err(e) => log::warn!("bad robots.txt at {url}: {e}"),
                }
            }
            Ok(r) => log::warn!("no robots.txt at {url} (status {})", r.status),
            Err(e) => log::warn!("failed to fetch robots.txt from {url}: {e}"),
        }
    }

    /// robots.txt's `Crawl-delay`, kept even when its rules are not.
    fn use_crawl_delay(&self) {
        if let Some(d) = self
            .robots_txt
            .as_deref()
            .and_then(|b| crate::sitemap::robots_paths(b).crawl_delay)
        {
            network::hosts::set_crawl_delay(&self.domain, d);
        }
    }

    /// True unless robots.txt forbids `url`.
    pub fn allowed(&self, url: &str) -> bool {
        match &self.robots {
            Some(r) => {
                let ok = r.allowed(url);
                if !ok {
                    metrics::incr("source.robots_blocked");
                    log::warn!("blocked by robots.txt: {url}");
                }
                ok
            }
            None => true,
        }
    }

    /// Downloads `urls` that robots.txt allows; others give `None`.
    /// At most [`MAX_PER_SITE`] at a time.
    fn fetch_all(&self, urls: &[String]) -> Vec<Option<FetchResponse>> {
        self.fetch_all_with(urls, &self.config)
    }

    /// [`Source::fetch_all`] at the given priorities, one per URL, for
    /// the URL frontier when one runs.
    fn fetch_all_ranked(&self, urls: &[String], priority: &[i64]) -> Vec<Option<FetchResponse>> {
        self.fetch_with(urls, Some(priority), &self.config)
    }

    /// [`Source::fetch_all`] with another configuration.
    fn fetch_all_with(&self, urls: &[String], config: &Config) -> Vec<Option<FetchResponse>> {
        self.fetch_with(urls, None, config)
    }

    fn fetch_with(
        &self,
        urls: &[String],
        priority: Option<&[i64]>,
        config: &Config,
    ) -> Vec<Option<FetchResponse>> {
        let allowed: Vec<bool> = urls.iter().map(|u| self.allowed(u)).collect();
        let to_get: Vec<(String, i64)> = urls
            .iter()
            .enumerate()
            .zip(&allowed)
            .filter(|(_, a)| **a)
            .map(|((i, u), _)| {
                let p = priority
                    .and_then(|p| p.get(i).copied())
                    .unwrap_or(crate::frontier::DISCOVERY - i as i64);
                (u.clone(), p)
            })
            .collect();
        // With the service's frontier, its fetchers download; else one
        // site at a time: a few requests at once. Those it refuses as too
        // many (429) are asked once more, slowly.
        let mut got = match crate::frontier::global().filter(|_| config.fetcher.is_none()) {
            Some(f) => f.fetch_all(&to_get, config),
            None => {
                let mut polite = config.clone();
                polite.number_threads = polite.number_threads.clamp(1, MAX_PER_SITE);
                let urls: Vec<String> = to_get.iter().map(|(u, _)| u.clone()).collect();
                network::multithread_request(&urls, &polite)
            }
        };
        let to_get: Vec<String> = to_get.into_iter().map(|(u, _)| u).collect();
        let mut retries = 0;
        for (r, u) in got.iter_mut().zip(&to_get) {
            if retries >= MAX_RETRIES || !r.as_ref().is_some_and(|x| x.status == 429) {
                continue;
            }
            retries += 1;
            std::thread::sleep(RETRY_WAIT);
            metrics::incr("source.retry_429");
            if let Ok(again) = network::fetch(&network::FetchRequest::get(u), config) {
                *r = Some(again);
            }
        }
        let mut got = got.into_iter();
        allowed
            .into_iter()
            .map(|a| if a { got.next().flatten() } else { None })
            .collect()
    }

    pub fn download(&mut self) -> Result<()> {
        if !self.allowed(&self.url) {
            return Err(Error::Robots(self.url.clone()));
        }
        self.html = network::get_html(&self.url, &self.config)?;
        self.is_downloaded = true;
        Ok(())
    }

    /// Parses the home page and reads its description and favicon.
    pub fn parse(&mut self) {
        let doc = Document::parse(&self.html);
        self.description = metadata::meta_field(&doc, &["description", "og:description"]);
        let m = metadata::extract(&self.url, &doc);
        if self.description.is_empty() {
            self.description = m.description;
        }
        self.favicon = doc
            .descendants(doc.root())
            .find(|&n| {
                doc.tag(n) == "link" && doc.attr(n, "rel").is_some_and(|r| r.contains("icon"))
            })
            .and_then(|n| doc.attr(n, "href"))
            .map(|h| urls::urljoin_if_valid(&self.url, h))
            .unwrap_or_default();
        self.doc = Some(doc);
        self.is_parsed = true;
    }

    fn category_cache_file(&self) -> PathBuf {
        let mut h = Sha1::new();
        h.update(self.domain.as_bytes());
        let name: String = h.finalize().iter().map(|b| format!("{b:02x}")).collect();
        cache_dir().join("category_cache").join(name)
    }

    fn category_urls_cached(&self) -> Vec<String> {
        let file = self.category_cache_file();
        if !self.config.disable_category_cache
            && let Ok(meta) = std::fs::metadata(&file)
            && let Ok(modified) = meta.modified()
            && SystemTime::now()
                .duration_since(modified)
                .unwrap_or(Duration::MAX)
                < Duration::from_secs(CATEGORY_CACHE_SECONDS)
            && let Ok(b) = std::fs::read(&file)
            && let Ok(v) = serde_json::from_slice::<Vec<String>>(&b)
        {
            metrics::incr("source.category_cache_hit");
            return v;
        }
        let v = match &self.doc {
            Some(doc) => categories::extract(&self.url, doc),
            None => Vec::new(),
        };
        if !self.config.disable_category_cache {
            if let Some(dir) = file.parent() {
                let _ = std::fs::create_dir_all(dir);
            }
            let _ = std::fs::write(&file, serde_json::to_vec(&v).unwrap_or_default());
        }
        v
    }

    /// Finds the category pages, ordered and limited by what the site
    /// profile learned about their yield.
    /// Reads the sitemaps robots.txt names (else `/news-sitemap.xml` and
    /// `/sitemap.xml`), and in
    /// sitemap indexes the news sitemaps and the latest ones, keeping the
    /// entries of the last three days.
    pub fn download_sitemaps(&mut self) {
        let _t = metrics::Timer::new("source.sitemaps");
        let mut queue: Vec<String> = self
            .robots_txt
            .as_deref()
            .map(|b| crate::sitemap::robots_paths(b).sitemaps)
            .unwrap_or_default();
        // News sitemaps first; media ones list no articles.
        queue.retain(|u| !crate::sitemap::media_sitemap(u));
        queue.sort_by_key(|u| !u.to_ascii_lowercase().contains("news"));
        if queue.is_empty() {
            for p in [
                "news-sitemap.xml",
                "sitemap-google-news.xml",
                "sitemap_news.xml",
                "sitemap.xml",
            ] {
                queue.push(format!("{}://{}/{p}", self.scheme, self.domain));
            }
        }
        queue.truncate(MAX_SITEMAPS);
        let mut read = BTreeSet::new();
        let mut entries: Vec<crate::sitemap::Entry> = Vec::new();
        // Sitemaps are often gzip files (`sitemap.xml.gz`), which are not text.
        let mut zipped = self.config.clone();
        zipped.allow_binary_content = true;
        for _level in 0..3 {
            queue.retain(|u| read.insert(u.clone()));
            if queue.is_empty() {
                break;
            }
            let mut next = Vec::new();
            let since = chrono::Utc::now() - chrono::Duration::days(SITEMAP_DAYS);
            for (r, u) in self.fetch_all_with(&queue, &zipped).into_iter().zip(&queue) {
                let Some(r) = r.filter(|r| r.status < 300) else {
                    continue;
                };
                let s =
                    crate::sitemap::parse(&crate::sitemap::body_text(&r.body, r.content_type()));
                next.extend(crate::sitemap::pick_children(&s.children, 3));
                if s.entries
                    .iter()
                    .any(|e| e.published.is_some_and(|d| d >= since))
                    && self.news_sitemaps.len() < MAX_SITEMAPS
                    && !self.news_sitemaps.contains(u)
                {
                    self.news_sitemaps.push(u.clone());
                }
                entries.extend(s.entries);
            }
            queue = next;
            queue.truncate(MAX_SITEMAPS);
        }
        let since = chrono::Utc::now() - chrono::Duration::days(SITEMAP_DAYS);
        let site = crate::feedback::site_of(&self.url);
        let mut seen = BTreeSet::new();
        entries.retain(|e| {
            e.published.is_none_or(|d| d >= since)
                && crate::feedback::site_of(&e.url) == site
                && seen.insert(e.url.clone())
        });
        // Dated entries newest first, then the undated in their order.
        entries.sort_by_key(|e| std::cmp::Reverse(e.published));
        entries.truncate(MAX_SITEMAP_ENTRIES);
        metrics::add("source.sitemap_entries", entries.len() as u64);
        self.sitemap_entries = entries;
    }

    /// Articles from the sitemaps.
    pub fn sitemap_to_articles(&self) -> Vec<Article> {
        let list: Vec<Article> = self
            .sitemap_entries
            .iter()
            .filter(|e| self.worth(&e.url))
            .filter_map(|e| {
                let from = format!("{}://{}/sitemap", self.scheme, self.domain);
                self.new_article(&e.url, &from, &e.title)
            })
            .collect();
        self.memorize(list)
    }

    pub fn set_categories(&mut self) {
        // Sections on service subdomains (help., licensing.) list no news,
        // nor those of a past year's event (`/paris-olympics-2024/`).
        let urls: Vec<String> = self
            .category_urls_cached()
            .into_iter()
            .filter(|u| extractors::categories::news_subdomain(&urls::tld_extract(u).subdomain))
            .filter(|u| !past_year_section(u))
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        let planned =
            self.config
                .profiles
                .plan_traversal(&self.site(), urls, self.config.max_categories);
        self.categories = planned.iter().map(|u| Category::new(u)).collect();
    }

    /// The page the source was given (`https://www.dw.com/en`) is one of
    /// its categories even when the site's root (`/`) is another page, such
    /// as a language picker; its HTML is already here.
    fn keep_own_page(&mut self) {
        if self.html.is_empty() {
            return;
        }
        let me = urls::normalize_url(&self.url);
        if self
            .categories
            .iter()
            .any(|c| urls::normalize_url(&c.url) == me)
        {
            return;
        }
        self.categories.insert(
            0,
            Category {
                url: self.url.clone(),
                html: Some(self.html.clone()),
                doc: self.doc.clone(),
            },
        );
    }

    pub fn download_categories(&mut self) {
        let urls = self.category_urls();
        let responses = self.fetch_all(&urls);
        for (resp, cat) in responses.into_iter().zip(self.categories.iter_mut()) {
            if let Some(r) = resp {
                cat.html = network::response_html(&r, &self.config);
            }
        }
        self.categories
            .retain(|c| c.html.as_deref().is_some_and(|h| !h.is_empty()));
    }

    /// Follows category links found on the category pages that gave many
    /// valid articles before.
    fn traverse_deeper(&mut self) {
        let productive: BTreeSet<String> = self
            .config
            .profiles
            .productive_sources(&self.site())
            .into_iter()
            .collect();
        if productive.is_empty() {
            return;
        }
        let known: BTreeSet<String> = self.categories.iter().map(|c| c.url.clone()).collect();
        let mut deeper = BTreeSet::new();
        for c in &self.categories {
            if !productive.contains(&c.url) {
                continue;
            }
            if let Some(h) = &c.html {
                let doc = Document::parse(h);
                for u in categories::extract(&c.url, &doc) {
                    if !known.contains(&u) && urls::get_domain(&u) == self.domain {
                        deeper.insert(u);
                    }
                }
            }
        }
        let deeper: Vec<String> = self.config.profiles.plan_traversal(
            &self.site(),
            deeper.into_iter().collect(),
            MAX_DEEPER_CATEGORIES,
        );
        if deeper.is_empty() {
            return;
        }
        metrics::add("source.deeper_categories", deeper.len() as u64);
        for (resp, u) in self.fetch_all(&deeper).into_iter().zip(&deeper) {
            if let Some(h) = resp.and_then(|r| network::response_html(&r, &self.config))
                && !h.is_empty()
            {
                self.categories.push(Category {
                    url: u.clone(),
                    html: Some(h),
                    doc: None,
                });
            }
        }
    }

    pub fn parse_categories(&mut self) {
        for c in &mut self.categories {
            if c.doc.is_none()
                && let Some(h) = &c.html
            {
                c.doc = Some(Document::parse(h));
            }
        }
        self.categories.retain(|c| c.doc.is_some());
    }

    /// Finds feed URLs on the home and category pages and at common feed
    /// paths (`/feed`, `/rss`...).
    pub fn set_feeds(&mut self) {
        let suffixes = feed_guesses(&self.url, self.doc.as_ref());
        let mut candidates: Vec<String> = suffixes
            .iter()
            .map(|s| urls::urljoin(&self.url, s))
            .collect();
        let split = urls::split(&self.url, true);
        if matches!(split.netloc.as_str(), "medium.com" | "www.medium.com")
            && split.path.starts_with("/@")
        {
            let user = split.path.split('/').nth(1).unwrap_or("");
            candidates.push(format!("{}://{}/feed/{user}", split.scheme, split.netloc));
        }
        // Feeds are guessed only at the site's root: guessing them under
        // every category cost three requests a category and almost never
        // found one. Feeds the pages link to are still found below.
        let candidates: Vec<String> = candidates
            .into_iter()
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        let mut docs: Vec<Document> = Vec::new();
        for r in self.fetch_all(&candidates).into_iter().flatten() {
            if r.status <= 299 {
                docs.push(Document::parse(&r.text()));
            }
        }
        let mut refs: Vec<&Document> = self
            .categories
            .iter()
            .filter_map(|c| c.doc.as_ref())
            .collect();
        refs.extend(docs.iter());
        if let Some(d) = &self.doc {
            refs.push(d);
        }
        let mut found = extractors::feed_urls(&self.url, &refs);
        // Links that look like feeds: on the pages, and on a feed index
        // page such as /rss that lists the site's feeds.
        let site = crate::feedback::site_of(&self.url);
        let mut guesses = 0;
        for d in &refs {
            for a in d.find_all(d.root(), "a") {
                let Some(h) = d
                    .attr(a, "href")
                    .filter(|h| crate::feeds::looks_like_feed(h))
                else {
                    continue;
                };
                let u = urls::prepare_url(h, Some(&self.url));
                let host = urls::split(&u, true).netloc;
                let ours = crate::feedback::site_of(&u) == site
                    || host.starts_with("feeds.")
                    || host.starts_with("rss.");
                if ours && guesses < MAX_FEED_LINKS && !found.contains(&u) {
                    found.push(u);
                    guesses += 1;
                }
            }
        }
        found.truncate(MAX_FEEDS + MAX_FEED_LINKS);
        self.feeds = found
            .into_iter()
            .map(|url| Feed {
                url,
                ..Default::default()
            })
            .collect();
    }

    pub fn download_feeds(&mut self) {
        if self.feeds.len() > self.config.max_feeds {
            self.unchecked_feeds = self
                .feeds
                .split_off(self.config.max_feeds)
                .into_iter()
                .map(|f| f.url)
                .collect();
        }
        let urls = self.feed_urls();
        for (resp, feed) in self.fetch_all(&urls).into_iter().zip(self.feeds.iter_mut()) {
            if let Some(r) = resp {
                feed.rss = network::response_html(&r, &self.config);
            }
        }
        // Only real feeds with items are kept: a link that looked like a
        // feed may be a page.
        let brand = self.brand.clone();
        self.feeds.retain_mut(|f| {
            let Some(p) = f.rss.as_deref().and_then(crate::feeds::parse) else {
                return false;
            };
            if p.items.is_empty() {
                return false;
            }
            f.kind = p.kind.to_string();
            f.title = Some(if p.title.is_empty() {
                brand.clone()
            } else {
                p.title
            });
            true
        });
        self.feeds.truncate(MAX_FEEDS);
        metrics::add("source.feeds", self.feeds.len() as u64);
    }

    fn memorize(&self, articles: Vec<Article>) -> Vec<Article> {
        if articles.is_empty() || !self.config.memorize_articles {
            return articles;
        }
        let file = cache_dir()
            .join("memoized")
            .join(domain_to_filename(&self.domain));
        let mut seen: Vec<String> = std::fs::read_to_string(&file)
            .map(|s| {
                s.lines()
                    .map(str::trim)
                    .filter(|l| !l.is_empty())
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();
        let known: BTreeSet<String> = seen.iter().cloned().collect();
        let mut fresh = Vec::new();
        let mut added = BTreeSet::new();
        for a in articles {
            if !known.contains(&a.url) && added.insert(a.url.clone()) {
                seen.push(a.url.clone());
                fresh.push(a);
            }
        }
        keep_newest(&mut seen, self.config.max_file_memo);
        if let Some(dir) = file.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let _ = std::fs::write(&file, seen.join("\n") + "\n");
        fresh
    }

    /// Forgets the article URLs seen by earlier builds of this site.
    pub fn clean_memo_cache(&self) {
        let file = cache_dir()
            .join("memoized")
            .join(domain_to_filename(&self.domain));
        let _ = std::fs::remove_file(file);
    }

    /// An article of this site found at `from` (a page or feed), with the
    /// link's text as its provisional title.
    pub fn new_article(&self, url: &str, from: &str, title: &str) -> Option<Article> {
        let url = urls::strip_tracking(url);
        let mut a =
            Article::with_source(&url, from, title, &self.read_more_link, self.config.clone())
                .ok()?;
        a.discovered_from = Some(from.to_string());
        Some(a)
    }

    /// True if the address may be an article worth downloading.
    pub fn worth(&self, url: &str) -> bool {
        if !urls::valid_url(url) {
            return false;
        }
        if !self.config.profiles.url_worth_fetching(url) {
            metrics::incr("source.url_skipped_by_profile");
            return false;
        }
        true
    }

    /// Articles linked from the feeds.
    pub fn feeds_to_articles(&self) -> Vec<Article> {
        static TAGS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"<[^<]+?>").unwrap());
        static URL: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(
                r"https?://(?:[a-zA-Z]|[0-9]|[$-_@.&+]|[!*\(\),]|(?:%[0-9a-fA-F][0-9a-fA-F]))+",
            )
            .unwrap()
        });
        let mut out = Vec::new();
        for f in &self.feeds {
            let body = f.rss.as_deref().unwrap_or("");
            // The feed's items, with their titles; any address in it when
            // it does not parse.
            let items: Vec<(String, String)> = match crate::feeds::parse(body) {
                Some(p) if !p.items.is_empty() => {
                    p.items.into_iter().map(|i| (i.url, i.title)).collect()
                }
                _ => URL
                    .find_iter(&TAGS.replace_all(body, " "))
                    .map(|m| (m.as_str().trim().to_string(), String::new()))
                    .collect(),
            };
            let list: Vec<Article> = items
                .into_iter()
                .filter(|(u, _)| self.worth(u))
                .filter_map(|(u, t)| self.new_article(&u, &f.url, &t))
                .collect();
            out.extend(self.memorize(list));
        }
        out
    }

    /// Articles linked from the category pages, with the link text as
    /// provisional title.
    pub fn categories_to_articles(&self) -> Vec<Article> {
        let mut out = Vec::new();
        for c in &self.categories {
            let Some(doc) = &c.doc else { continue };
            let list: Vec<Article> = doc
                .find_all(doc.root(), "a")
                .into_iter()
                .filter_map(|a| {
                    let href = doc.attr(a, "href")?;
                    let url = if urls::is_abs_url(href) {
                        href.to_string()
                    } else {
                        urls::urljoin_if_valid(&self.url, href)
                    };
                    Some((url, doc.leading_text(a).unwrap_or("").trim().to_string()))
                })
                // Links to other hosts are rarely the site's news: another
                // company, an app store, a sister site's subdomain.
                .filter(|(u, _)| on_host(u, &self.url) || on_host(u, &c.url))
                .filter(|(u, _)| self.worth(u))
                .filter_map(|(u, t)| self.new_article(&u, &c.url, &t))
                .collect();
            out.extend(self.memorize(list));
        }
        out
    }

    /// Lists the articles of the categories and feeds, without duplicates.
    pub fn generate_articles(&mut self, limit: usize, only_in_path: bool) {
        let mut all = self.feeds_to_articles();
        all.extend(self.sitemap_to_articles());
        all.extend(self.categories_to_articles());
        let mut seen_url = BTreeSet::new();
        let mut seen_norm = BTreeSet::new();
        let mut articles: Vec<Article> = all
            .into_iter()
            .filter(|a| seen_url.insert(a.url.clone()))
            .filter(|a| seen_norm.insert(urls::normalize_url(&a.url)))
            .collect();
        if only_in_path {
            let path_of = |u: &str| {
                let p = urls::split(u, false).path;
                let mut chunks: Vec<&str> = p.split('/').filter(|x| !x.is_empty()).collect();
                if chunks
                    .last()
                    .is_some_and(|l| l.ends_with(".html") || l.ends_with(".php"))
                {
                    chunks.pop();
                }
                chunks.join("/")
            };
            let base = format!("{}/", path_of(&self.url));
            let domain = self.domain.clone();
            articles.retain(|a| {
                urls::get_domain(&a.url) == domain && path_of(&a.url).starts_with(&base)
            });
        }
        articles.truncate(limit);
        self.articles = articles;
    }

    /// Downloads every article.
    /// The articles' download priorities: the ranking set by the caller,
    /// else their order.
    fn article_priority(&self) -> Vec<i64> {
        if self.link_priority.len() == self.articles.len() {
            self.link_priority.clone()
        } else {
            (0..self.articles.len()).map(|i| -(i as i64)).collect()
        }
    }

    /// Opens each article's trace with where its link was found.
    fn begin_spans(&self) {
        if !crate::spans::enabled() {
            return;
        }
        let site = self.site();
        let now = std::time::SystemTime::now();
        for a in &self.articles {
            crate::spans::begin(&a.url, &site);
            let from = a.discovered_from.as_deref().unwrap_or_default();
            let kind = if from.contains("sitemap") {
                "sitemap"
            } else if ["rss", "feed", "atom"].iter().any(|k| from.contains(k)) {
                "feed"
            } else if from.is_empty() {
                "other"
            } else {
                "section"
            };
            crate::spans::span(&a.url, "discover", now, now, &[("page_type", kind)]);
        }
    }

    /// Gives the article its page from `resp`; false when there is none.
    fn take_response(a: &mut Article, resp: Option<FetchResponse>) -> bool {
        if let Some(r) = &resp
            && r.status >= 400
        {
            metrics::incr(&format!("source.http_{}", r.status));
            log::warn!("status {} for {}", r.status, a.url);
            crate::spans::finish(&a.url, &format!("http_{}", r.status));
        }
        match resp.and_then(|r| network::response_html(&r, &a.config).map(|h| (h, r.history))) {
            Some((html, history)) => {
                a.history = history;
                a.download_html(&html);
                metrics::incr("source.articles_downloaded");
                true
            }
            None => {
                a.download_html("");
                crate::spans::finish(&a.url, "fetch_error");
                metrics::incr("source.article_download_failed");
                false
            }
        }
    }

    pub fn download_articles(&mut self) -> &mut Vec<Article> {
        let urls = self.article_urls();
        let priority = self.article_priority();
        self.begin_spans();
        let responses = self.fetch_all_ranked(&urls, &priority);
        let mut failed = 0;
        for (resp, a) in responses.into_iter().zip(self.articles.iter_mut()) {
            if !Self::take_response(a, resp) {
                failed += 1;
            }
        }
        if failed > 0 {
            log::warn!("{failed} articles failed to download");
        }
        self.is_downloaded = true;
        &mut self.articles
    }

    /// [`Source::download_articles`], handing each article to `each` as
    /// soon as its page comes (or fails), not when all have: the caller
    /// parses and stores one while the others download. Takes the articles
    /// out of `self.articles`.
    pub fn stream_articles(&mut self, mut each: impl FnMut(Article)) {
        let urls = self.article_urls();
        let priority = self.article_priority();
        self.begin_spans();
        let config = self.config.clone();
        let mut slots: Vec<Option<Article>> = std::mem::take(&mut self.articles)
            .into_iter()
            .map(Some)
            .collect();
        let mut give = |i: usize, resp: Option<FetchResponse>| {
            if let Some(mut a) = slots.get_mut(i).and_then(Option::take) {
                Self::take_response(&mut a, resp);
                each(a);
            }
        };
        match crate::frontier::global().filter(|_| config.fetcher.is_none()) {
            Some(f) => {
                let mut to_get = Vec::new();
                let mut index = Vec::new();
                for (i, u) in urls.iter().enumerate() {
                    if self.allowed(u) {
                        to_get.push((u.clone(), priority[i]));
                        index.push(i);
                    } else {
                        give(i, None);
                    }
                }
                let mut retries = 0;
                f.fetch_each(&to_get, &config, |j, mut r| {
                    // Refused as too many (429): asked once more, slowly.
                    if retries < MAX_RETRIES && r.as_ref().is_some_and(|x| x.status == 429) {
                        retries += 1;
                        std::thread::sleep(RETRY_WAIT);
                        metrics::incr("source.retry_429");
                        if let Ok(again) =
                            network::fetch(&network::FetchRequest::get(&to_get[j].0), &config)
                        {
                            r = Some(again);
                        }
                    }
                    give(index[j], r);
                });
            }
            None => {
                let got = self.fetch_with(&urls, Some(&priority), &config);
                for (i, r) in got.into_iter().enumerate() {
                    give(i, r);
                }
            }
        }
        self.is_downloaded = true;
    }

    pub(crate) fn fingerprint(a: &Article) -> String {
        static NONWORD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[^\w\s]").unwrap());
        static SPACES: LazyLock<Regex> = LazyLock::new(|| Regex::new(" +").unwrap());
        let c = format!("{}{}", a.title, a.text).replace(['\t', '\u{a0}'], " ");
        let c = SPACES.replace_all(&c, " ");
        let c = NONWORD.replace_all(&c, "").to_lowercase();
        let mut h = Sha256::new();
        h.update(c.as_bytes());
        h.finalize().iter().map(|b| format!("{b:02x}")).collect()
    }

    /// Parses the downloaded articles in parallel, keeps the valid ones
    /// without duplicate content, and feeds back which category pages and
    /// URL shapes gave valid articles.
    pub fn parse_articles(&mut self) {
        let _t = metrics::Timer::new("source.parse_articles");
        // Parsing is CPU work: as many threads as the CPU share allows.
        let cores = std::thread::available_parallelism().map_or(1, usize::from);
        let pool = rayon::ThreadPoolBuilder::new()
            .num_threads(
                self.config
                    .number_threads
                    .min(crate::load::slots(cores))
                    .max(1),
            )
            .build();
        let work = |articles: &mut Vec<Article>| {
            articles.par_iter_mut().for_each(|a| {
                let _t = crate::spans::Timer::new(&a.url, "extract");
                if let Err(e) = a.parse() {
                    log::debug!("parse failed for {}: {e}", a.url);
                }
            })
        };
        match pool {
            Ok(p) => p.install(|| work(&mut self.articles)),
            Err(_) => work(&mut self.articles),
        }
        let site = self.site();
        let mut seen: HashMap<String, String> = HashMap::new();
        let mut kept = Vec::new();
        for a in std::mem::take(&mut self.articles) {
            let valid = a.is_parsed && a.is_valid_body().unwrap_or(false);
            if let Some(from) = &a.discovered_from {
                self.config.profiles.record_link(&site, from, &a.url, valid);
            }
            if !valid {
                crate::spans::finish(&a.url, "rejected");
                continue;
            }
            let fp = Self::fingerprint(&a);
            if seen.contains_key(&fp) {
                metrics::incr("source.duplicate_content");
                crate::spans::finish(&a.url, "duplicate");
                continue;
            }
            seen.insert(fp, a.url.clone());
            kept.push(a);
        }
        self.config.profiles.record_crawl(&site, kept.len() as u64);
        metrics::add("source.articles_kept", kept.len() as u64);
        self.articles = kept;
        self.is_parsed = true;
    }

    pub fn size(&self) -> usize {
        self.articles.len()
    }

    pub fn category_urls(&self) -> Vec<String> {
        self.categories.iter().map(|c| c.url.clone()).collect()
    }

    pub fn feed_urls(&self) -> Vec<String> {
        self.feeds.iter().map(|f| f.url.clone()).collect()
    }

    pub fn article_urls(&self) -> Vec<String> {
        self.articles.iter().map(|a| a.url.clone()).collect()
    }
}

impl std::fmt::Display for Source {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let desc: String = self.description.chars().take(50).collect();
        writeln!(
            f,
            "Source (\n\turl={}\n\tbrand={}\n\tdomain={}\n\tlen(articles)={}\n\tdescription={desc}\n)",
            self.url,
            self.brand,
            self.domain,
            self.articles.len()
        )?;
        writeln!(f, "10 sample articles:")?;
        for a in self.articles.iter().take(10) {
            writeln!(f, "{a}\n{}", "=".repeat(40))?;
        }
        writeln!(f, "category_urls:\n{:?}", self.category_urls())?;
        write!(f, "feed_urls:\n{:?}", self.feed_urls())
    }
}

/// Whether `url` is on the host of `page`, `www.` aside.
fn on_host(url: &str, page: &str) -> bool {
    let host = |u: &str| {
        url::Url::parse(u).ok().and_then(|u| {
            u.host_str()
                .map(|h| h.trim_start_matches("www.").to_ascii_lowercase())
        })
    };
    matches!((host(url), host(page)), (Some(a), Some(b)) if a == b)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sections_of_past_years_are_left_out() {
        use chrono::Datelike;
        let this = chrono::Utc::now().year();
        assert!(past_year_section(
            "https://www.lemonde.fr/en/paris-olympics-2024/"
        ));
        assert!(!past_year_section(&format!(
            "https://x.example/us-midterm-elections-{this}"
        )));
        assert!(!past_year_section(
            "https://www.dw.com/en/top-stories/s-9097"
        ));
    }

    #[test]
    fn feeds_are_guessed_only_when_none_is_linked() {
        let linked = Document::parse(
            r#"<html><head><link rel="alternate" type="application/rss+xml" href="/international/rss"></head><body></body></html>"#,
        );
        let bare = Document::parse("<html><body><p>News</p></body></html>");
        let u = "https://www.example.com/";
        assert!(feed_guesses(u, Some(&linked)).is_empty());
        assert_eq!(feed_guesses(u, Some(&bare)), ["/feed", "/feeds", "/rss"]);
        assert_eq!(feed_guesses(u, None).len(), 3);
    }

    const HOME: &str = r#"<html><head><meta name="description" content="All the news">
        <link rel="alternate" type="application/rss+xml" href="/rss.xml"></head><body>
        <a href="/world">World</a>
        <a href="/2024/01/02/world/big-story.html">Big story</a>
        <a href="https://news.example.com/2024/01/03/politics/vote-count-continues-in-the-state.html">Vote</a>
        <a href="/about">About</a></body></html>"#;

    fn offline_config() -> Config {
        let mut c = Config::new();
        c.memorize_articles = false;
        c.disable_category_cache = true;
        c.number_threads = 2;
        c
    }

    #[test]
    fn rejects_bad_urls() {
        assert!(Source::new("example.com", Config::new()).is_err());
        assert!(Source::new("ftp://example.com", Config::new()).is_err());
    }

    #[test]
    fn homepage_only_build() {
        let mut s = Source::new("https://news.example.com", offline_config()).unwrap();
        s.build(Some(HOME), true, false).unwrap();
        assert_eq!(s.description, "All the news");
        assert_eq!(s.brand, "example");
        assert_eq!(
            s.article_urls(),
            vec![
                "https://news.example.com/2024/01/02/world/big-story.html",
                "https://news.example.com/2024/01/03/politics/vote-count-continues-in-the-state.html",
            ]
        );
        assert_eq!(s.articles[0].title, "Big story");
        assert!(s.to_string().contains("news.example.com"));
    }

    #[test]
    fn section_links_stay_on_the_site() {
        let home = "https://www.time.com/";
        assert!(on_host("https://time.com/7000/story/", home));
        assert!(on_host("https://www.time.com/7000/story/", home));
        assert!(!on_host("https://africa.time.com/x/", home));
        assert!(!on_host("https://apps.apple.com/app/time/id1", home));
    }

    #[test]
    fn fingerprints_ignore_punctuation() {
        let mut a = Article::new("http://a.com/x").unwrap();
        a.title = "Hello, World".into();
        let mut b = a.clone();
        b.title = "hello world".into();
        assert_eq!(Source::fingerprint(&a), Source::fingerprint(&b));
    }

    #[test]
    fn a_full_memo_keeps_the_newest_urls() {
        let mut seen: Vec<String> = (0..5).map(|i| format!("u{i}")).collect();
        keep_newest(&mut seen, 3);
        assert_eq!(seen, ["u2", "u3", "u4"]);
        keep_newest(&mut seen, 10);
        assert_eq!(seen.len(), 3);
    }

    #[test]
    fn filenames() {
        assert_eq!(domain_to_filename("cnn.com/"), "cnn.com.txt");
    }
}
