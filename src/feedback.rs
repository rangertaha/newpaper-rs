//! Per-site profiles learned from the metrics of earlier work, read back by
//! every stage of the pipeline:
//!
//! * fetching: timeouts follow each host's latency, and a host that keeps
//!   refusing the default User-Agent gets a browser one;
//! * discovery: category pages and feeds are ranked by the valid new
//!   articles they gave, and barren ones are skipped;
//! * URL filtering: URL shapes (first path segment) that kept giving pages
//!   that are not articles are skipped;
//! * body extraction: the element that held the text on earlier pages of a
//!   site gets a score boost;
//! * top image: image downloads are skipped where the meta image always
//!   won;
//! * site traversal: category and section pages are visited best first,
//!   the productive ones a level deeper, and barren ones not at all;
//! * scheduling: the daemon crawls productive sites more often;
//! * interest: with watch rules ([`crate::watch::Watch`]), a model of which
//!   links lead to matching articles, trained online on each article
//!   checked, puts likely matches first among the links a crawl downloads;
//!   sections that gave matches are visited first and a level deeper, and
//!   sites with recent matches are crawled sooner.
//!
//! People and AI agents train it further with [`Feedback`]: whether a page
//! is an article, the right title, authors, date or text, or CSS selectors
//! for them. Selectors are used before the heuristics on later pages of the
//! site; corrections are scored against what was extracted (per field
//! accuracy) and, through [`crate::Article::learn`], turned into selectors.
//!
//! [`Profiles`] is a shared handle; clones see the same data. Save it to a
//! JSON file with [`Profiles::save`] to keep what was learned.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::classifier::{Assessment, Features, Model};
use crate::urls;

/// Successes out of tries.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct Yield {
    pub tries: u64,
    pub hits: u64,
}

impl Yield {
    pub fn record(&mut self, hit: bool) {
        self.tries += 1;
        if hit {
            self.hits += 1;
        }
    }

    /// Hit rate with a weak prior of one hit in two tries, so a source
    /// seen once is neither trusted nor written off.
    pub fn rate(&self) -> f64 {
        (self.hits as f64 + 1.0) / (self.tries as f64 + 2.0)
    }
}

/// What has been learned about one site (registered domain).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SiteProfile {
    /// Fetches made.
    pub fetches: u64,
    /// Exponentially weighted mean latency in seconds.
    pub latency_ewma: f64,
    /// Fetches that failed to connect or timed out.
    pub fetch_errors: u64,
    /// Responses with 403 or 429.
    pub refusals: u64,
    /// Use a browser User-Agent for this site.
    pub browser_user_agent: bool,
    /// Valid new articles per category page or feed URL.
    pub discovery: BTreeMap<String, Yield>,
    /// Valid articles per URL shape.
    pub url_patterns: BTreeMap<String, Yield>,
    /// Times each element signature held the text of a valid article.
    pub body_signatures: BTreeMap<String, u64>,
    /// The publishing platform its pages show ([`crate::rules::family_of`]),
    /// empty if none.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub family: String,
    /// Whether the meta image ended up as the top image.
    pub meta_image_wins: Yield,
    /// Articles parsed and how many were valid.
    pub articles: Yield,
    /// Mean length of valid article texts, in characters.
    pub mean_text_len: f64,
    /// Valid new articles found by each of the last crawls.
    pub crawl_yields: Vec<u64>,
    /// CSS selectors per field (`title`, `body`, `authors`,
    /// `publish_date`, `top_image`), given or learned from feedback.
    #[serde(default)]
    pub selectors: BTreeMap<String, String>,
    /// Whether extracted fields matched corrections, per field.
    #[serde(default)]
    pub field_accuracy: BTreeMap<String, Yield>,
    /// Feedback received.
    #[serde(default)]
    pub feedback_count: u64,
    /// Mean of the 1-5 ratings received.
    #[serde(default)]
    pub mean_rating: f64,
    #[serde(default)]
    ratings: u64,
    /// Cleaning rules suggested for the site.
    #[serde(default)]
    pub cleaning: CleaningRules,
    /// Which links lead to articles matching the watch rules.
    #[serde(default, skip_serializing_if = "Interest::is_empty")]
    pub interest: Interest,
    /// Articles matching the watch rules per category page or feed URL.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub interest_sources: BTreeMap<String, Yield>,
    /// Articles matching the watch rules in each of the last crawls.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub crawl_matches: Vec<u64>,
}

/// Learning rate of [`Interest`].
const INTEREST_RATE: f64 = 0.2;
/// Weight decay per update, which forgets old evidence slowly.
const INTEREST_DECAY: f64 = 1e-3;
/// Most features an [`Interest`] keeps; the weakest go first.
const MAX_INTEREST_FEATURES: usize = 2000;

/// A logistic model of whether a link leads to an article that matches the
/// watch rules, trained online by gradient steps on the log loss. Its
/// features are known before downloading: the words of the URL's path, the
/// URL's shape and the page the link was found on.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Interest {
    pub weights: BTreeMap<String, f64>,
    pub bias: f64,
    /// Articles trained on, and those that matched.
    pub seen: Yield,
}

/// The features of a link for [`Interest`].
pub fn interest_features(url: &str, source: &str) -> Vec<String> {
    const SKIP: &[&str] = &["html", "htm", "php", "aspx", "index", "amp", "www"];
    let path = crate::urls::split(url, true).path;
    let mut f: Vec<String> = path
        .split(|c: char| !c.is_alphanumeric())
        .map(str::to_lowercase)
        .filter(|w| w.chars().count() >= 3 && !w.chars().all(|c| c.is_ascii_digit()))
        .filter(|w| !SKIP.contains(&w.as_str()))
        .map(|w| format!("w:{w}"))
        .collect();
    f.sort_unstable();
    f.dedup();
    f.push(format!("p:{}", url_pattern(url)));
    if !source.is_empty() {
        f.push(format!("s:{source}"));
    }
    f
}

impl Interest {
    fn is_empty(&self) -> bool {
        self.seen.tries == 0
    }

    /// The chance that a link with features `f` leads to a match.
    pub fn score(&self, f: &[String]) -> f64 {
        let z = self.bias + f.iter().filter_map(|x| self.weights.get(x)).sum::<f64>();
        1.0 / (1.0 + (-z).exp())
    }

    /// One gradient step towards `matched` for a link with features `f`.
    pub fn train(&mut self, f: &[String], matched: bool) {
        let y = if matched { 1.0 } else { 0.0 };
        // d(log loss)/dz = p - y, and dz/dw = 1 for each feature present.
        let g = y - self.score(f);
        for x in f {
            let w = self.weights.entry(x.clone()).or_insert(0.0);
            *w = *w * (1.0 - INTEREST_DECAY) + INTEREST_RATE * g;
        }
        self.bias += INTEREST_RATE * g;
        self.seen.record(matched);
        if self.weights.len() > MAX_INTEREST_FEATURES {
            let mut v: Vec<(String, f64)> = std::mem::take(&mut self.weights).into_iter().collect();
            v.sort_by(|a, b| b.1.abs().total_cmp(&a.1.abs()));
            v.truncate(MAX_INTEREST_FEATURES * 3 / 4);
            self.weights = v.into_iter().collect();
        }
    }

    /// True once there is something to go by: a match among a few tries.
    pub fn trained(&self) -> bool {
        self.seen.hits > 0 && self.seen.tries >= 5
    }
}

/// Site cleaning rules suggested by people and agents.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct CleaningRules {
    /// CSS selectors of elements removed before extraction.
    #[serde(default)]
    pub remove_selectors: Vec<String>,
    /// Field (`title`, `description`, `text`, `authors`) -> regexes whose
    /// matches are removed from it after extraction.
    #[serde(default)]
    pub strip_patterns: BTreeMap<String, Vec<String>>,
}

impl CleaningRules {
    pub fn is_empty(&self) -> bool {
        self.remove_selectors.is_empty() && self.strip_patterns.values().all(Vec::is_empty)
    }

    fn merge(&mut self, other: &CleaningRules) {
        for s in &other.remove_selectors {
            let s = s.trim();
            if !s.is_empty()
                && crate::selector::Selector::parse(s).is_ok()
                && !self.remove_selectors.iter().any(|x| x == s)
            {
                self.remove_selectors.push(s.to_string());
            }
        }
        for (field, pats) in &other.strip_patterns {
            let field = if field == "body" {
                "text"
            } else {
                field.as_str()
            };
            let list = self.strip_patterns.entry(field.to_string()).or_default();
            for p in pats {
                if !p.is_empty() && regex::Regex::new(p).is_ok() && !list.contains(p) {
                    list.push(p.clone());
                }
            }
        }
    }
}

/// Feedback on one article from a person or an AI agent.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Feedback {
    pub url: String,
    /// Who gave it, e.g. `human:alice` or `agent:claude`.
    #[serde(default)]
    pub source: String,
    /// Whether the page is a news article.
    #[serde(default)]
    pub is_article: Option<bool>,
    /// CSS selectors for fields of this site's articles.
    #[serde(default)]
    pub selectors: BTreeMap<String, String>,
    /// The right values of fields: `title`, `text`, `authors` (comma
    /// separated), `publish_date`, `top_image`.
    #[serde(default)]
    pub corrections: BTreeMap<String, String>,
    /// Overall quality of the extraction, 1 to 5.
    #[serde(default)]
    pub rating: Option<u8>,
    /// What the page is, when it is not an article (`listing`, `video`...).
    #[serde(default)]
    pub kind: Option<crate::classifier::PageKind>,
    /// Cleaning rules suggested for the whole site.
    #[serde(default)]
    pub cleaning: CleaningRules,
    #[serde(default)]
    pub note: String,
}

/// Fields that take selectors and corrections.
pub const FEEDBACK_FIELDS: &[&str] = &[
    "title",
    "description",
    "body",
    "text",
    "authors",
    "publish_date",
    "top_image",
];

/// The shape of a URL for [`SiteProfile::url_patterns`]: its first path
/// segment, with `#` for numbers, a mark for a date in the path, and the
/// shape of its last segment (`:id` for one ending in a number, `:slug`
/// for several words, `:page` otherwise), which tells articles from
/// section and video pages on sites whose URLs all start alike.
pub fn url_pattern(url: &str) -> String {
    format!("{}{}", url_pattern_head(url), last_segment_shape(url))
}

fn last_segment_shape(url: &str) -> String {
    static WORD_ID: std::sync::LazyLock<regex::Regex> =
        std::sync::LazyLock::new(|| regex::Regex::new(r"^([a-z]{1,8})-\d{5,}$").unwrap());
    let path = urls::get_path(url);
    let last = path
        .trim_end_matches('/')
        .rsplit('/')
        .next()
        .unwrap_or("")
        .trim_end_matches(".html")
        .trim_end_matches(".htm")
        .to_lowercase();
    // "a-80229498", "video-80231559": the word tells the kind of page.
    if let Some(c) = WORD_ID.captures(&last) {
        return format!(":{}-#", &c[1]);
    }
    let tail_digits = last
        .rsplit(['-', '_', '.'])
        .next()
        .is_some_and(|t| t.len() >= 5 && t.chars().all(|c| c.is_ascii_digit()));
    let words = last
        .split(['-', '_'])
        .filter(|w| w.chars().any(char::is_alphabetic))
        .count();
    if tail_digits || (last.len() >= 6 && last.chars().all(|c| c.is_ascii_digit())) {
        ":id".into()
    } else if words >= 3 {
        ":slug".into()
    } else {
        ":page".into()
    }
}

/// Whether a feed lists readers' comments, not articles (WordPress's
/// `/comments/feed/`, `?feed=comments-rss2`, `/comments/rss`).
pub(crate) fn comment_feed(url: &str) -> bool {
    let u = url.to_ascii_lowercase();
    u.contains("/comments/feed")
        || u.contains("feed=comments")
        || u.contains("/comments/rss")
        || u.contains("/comments.xml")
        || u.contains("/comments/atom")
}

/// Video, audio, gallery, live and puzzle pages: rarely articles to read.
/// True if the address is of a video, gallery, podcast, puzzle... page or
/// section rather than of news.
pub(crate) fn media_link(url: &str) -> bool {
    static MEDIA: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(
            r"(?i)/(?:videos?|live|gallery|galleries|photos?|(?:in)?pictures|podcasts?|audio|watch|programs?|puzzles?(?:-and-games)?|crosswords?|quiz(?:zes)?|newsletters?)(?:[/-]|$)",
        )
        .unwrap()
    });
    MEDIA.is_match(&urls::get_path(url))
}

/// True if a link is not worth downloading as an article: media (videos,
/// galleries, podcasts, puzzles) or on a service subdomain of the site
/// (accounts, shops, puzzles, crawler mirrors).
#[cfg_attr(not(feature = "daemon"), allow(dead_code))]
/// Links to files no article is: icons, images, styles, scripts, fonts,
/// documents and archives.
fn asset_link(url: &str) -> bool {
    let path = urls::get_path(url).to_ascii_lowercase();
    let ext = path.rsplit_once('.').map_or("", |(_, e)| e);
    matches!(
        ext,
        "ico"
            | "png"
            | "jpg"
            | "jpeg"
            | "gif"
            | "webp"
            | "svg"
            | "avif"
            | "bmp"
            | "css"
            | "js"
            | "json"
            | "woff"
            | "woff2"
            | "ttf"
            | "otf"
            | "eot"
            | "pdf"
            | "zip"
            | "gz"
            | "rar"
            | "7z"
            | "doc"
            | "docx"
            | "xls"
            | "xlsx"
            | "ppt"
            | "pptx"
            | "exe"
            | "dmg"
            | "apk"
    )
}

pub(crate) fn skip_link(url: &str) -> bool {
    media_link(url)
        || asset_link(url)
        || !crate::extractors::categories::news_subdomain(&urls::tld_extract(url).subdomain)
}

fn url_pattern_head(url: &str) -> String {
    let path = urls::get_path(url);
    let first = path.split('/').find(|s| !s.is_empty()).unwrap_or("");
    let first: String = if !first.is_empty() && first.chars().all(|c| c.is_ascii_digit()) {
        "#".to_string()
    } else {
        first.to_lowercase()
    };
    let dated = if urls::DATE_RE.is_match(url) {
        "+date"
    } else {
        ""
    };
    format!("/{first}{dated}")
}

/// The site key of a URL: registered domain and suffix.
pub fn site_of(url: &str) -> String {
    let t = urls::tld_extract(url);
    if t.suffix.is_empty() {
        t.domain
    } else {
        format!("{}.{}", t.domain, t.suffix)
    }
}

/// The outcome of parsing one article, fed back by [`crate::Article`].
#[derive(Debug, Clone, Default)]
pub struct ArticleOutcome {
    pub url: String,
    pub valid: bool,
    pub text_len: usize,
    pub body_signature: Option<String>,
    /// `Some(true)` if the top image is the meta image, `None` if images
    /// were not checked.
    pub meta_image_won: Option<bool>,
    /// The publishing platform the page shows.
    pub family: Option<&'static str>,
}

const MAX_CRAWL_HISTORY: usize = 20;
const MIN_SAMPLES: u64 = 5;

/// "site", "cms" or "global": a rule scope without its name, for metrics.
fn scope_kind(scope: &str) -> &str {
    scope.split(':').next().unwrap_or(scope)
}

/// Shared, thread-safe set of [`SiteProfile`]s.
#[derive(Debug, Clone, Default)]
pub struct Profiles {
    inner: Arc<RwLock<BTreeMap<String, SiteProfile>>>,
    /// The stored rules ([`crate::rules`]), loaded by the learner.
    rules: Arc<RwLock<Vec<crate::rules::Rule>>>,
    model: Arc<RwLock<Model>>,
    path: Option<Arc<PathBuf>>,
    disabled: bool,
}

/// The site profiles shipped in the binary (`make promote` folds a run's
/// learning into them); empty if none.
fn seed() -> Saved {
    use std::io::Read;
    static SEED: &[u8] = include_bytes!("../resources/model/profiles.json.gz");
    let mut json = Vec::new();
    if flate2::read::GzDecoder::new(SEED)
        .read_to_end(&mut json)
        .is_err()
    {
        return Saved::default();
    }
    serde_json::from_slice(&json).unwrap_or_default()
}

/// The file format of [`Profiles::save`].
#[derive(Debug, Default, Serialize, Deserialize)]
struct Saved {
    #[serde(default)]
    sites: BTreeMap<String, SiteProfile>,
    #[serde(default)]
    model: Model,
}

impl Profiles {
    /// Empty profiles kept in memory.
    pub fn new() -> Self {
        Self::default()
    }

    /// Profiles that learn and suggest nothing.
    pub fn disabled() -> Self {
        Profiles {
            disabled: true,
            ..Default::default()
        }
    }

    /// Profiles read from `path` if it exists, saved there by
    /// [`Profiles::save`].
    pub fn open(path: impl AsRef<Path>) -> std::io::Result<Self> {
        let path = path.as_ref().to_path_buf();
        let saved: Saved = match std::fs::read(&path) {
            Ok(b) => serde_json::from_slice(&b).unwrap_or_default(),
            // A first run starts from what earlier runs learned.
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => seed(),
            Err(e) => return Err(e),
        };
        Ok(Profiles {
            inner: Arc::new(RwLock::new(saved.sites)),
            rules: Arc::default(),
            model: Arc::new(RwLock::new(saved.model)),
            path: Some(Arc::new(path)),
            disabled: false,
        })
    }

    pub fn is_enabled(&self) -> bool {
        !self.disabled
    }

    /// Writes the profiles to the file they were opened from, if any.
    pub fn save(&self) -> std::io::Result<()> {
        let Some(path) = &self.path else {
            return Ok(());
        };
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let saved = Saved {
            sites: self.all(),
            model: self.model(),
        };
        let json = serde_json::to_vec_pretty(&saved)?;
        let tmp = path.with_extension("tmp");
        std::fs::write(&tmp, json)?;
        std::fs::rename(tmp, path.as_path())
    }

    /// The file the profiles are saved to.
    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref().map(PathBuf::as_path)
    }

    /// A copy of the article classifier.
    pub fn model(&self) -> Model {
        self.model.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Scores a page with the article classifier.
    pub fn assess(&self, f: &Features) -> Assessment {
        self.model
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .assess(f)
    }

    /// Trains the article classifier on a reviewed page.
    pub fn train(&self, f: &Features, is_article: bool) {
        if self.disabled {
            return;
        }
        self.model
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .train(f, is_article);
    }

    /// How much a link is worth downloading first, from 0 to 1: how likely
    /// it is an article (the rate of its URL shape on the site once known,
    /// else a prior from the shape), how likely it matches the watch rules
    /// (the site's interest model, once trained) and how fresh it is (a
    /// date in the URL).
    pub fn link_value(&self, url: &str, source: &str, watching: bool) -> f64 {
        let site = site_of(url);
        let pattern = url_pattern(url);
        let known = self
            .read(&site, |p| p.url_patterns.get(&pattern).copied())
            .flatten()
            .filter(|y| y.tries >= 3);
        let article = match known {
            // Smoothed towards the prior.
            Some(y) => (y.hits as f64 + 1.0) / (y.tries as f64 + 2.0),
            None if media_link(url) => 0.15,
            // A feed or a news sitemap lists articles, newest first.
            None if listed_by_feed(source) => 0.9,
            None => match last_segment_shape(url).as_str() {
                ":id" | ":slug" => 0.7,
                ":a-#" | ":article-#" | ":story-#" | ":news-#" => 0.8,
                s if s.ends_with("-#") => 0.4,
                _ if urls::DATE_RE.is_match(url) => 0.8,
                _ => 0.25,
            },
        };
        let interest = if watching {
            self.read(&site, |p| {
                p.interest
                    .trained()
                    .then(|| p.interest.score(&interest_features(url, source)))
            })
            .flatten()
            .unwrap_or(0.5)
        } else {
            1.0
        };
        article * interest * freshness(url, chrono::Utc::now().date_naive())
    }

    /// Orders `articles` (links not downloaded yet) by [`Profiles::link_value`],
    /// best first; ties keep their order.
    pub fn rank_links(&self, articles: &mut Vec<crate::Article>, watching: bool) {
        let mut keyed: Vec<(f64, usize, crate::Article)> = std::mem::take(articles)
            .into_iter()
            .enumerate()
            .map(|(i, a)| {
                let from = a.discovered_from.as_deref().unwrap_or_default();
                (self.link_value(&a.url, from, watching), i, a)
            })
            .collect();
        keyed.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)));
        *articles = keyed.into_iter().map(|(_, _, a)| a).collect();
    }

    /// Article rate of the URL's shape on its site, 0.5 when unknown.
    pub fn pattern_rate(&self, url: &str) -> f64 {
        let pattern = url_pattern(url);
        self.read(&site_of(url), |p| {
            p.url_patterns.get(&pattern).map(Yield::rate)
        })
        .flatten()
        .unwrap_or(0.5)
    }

    /// A copy of every profile.
    pub fn all(&self) -> BTreeMap<String, SiteProfile> {
        self.inner.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// A copy of one site's profile.
    pub fn get(&self, site: &str) -> Option<SiteProfile> {
        self.inner
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(site)
            .cloned()
    }

    fn update(&self, site: &str, f: impl FnOnce(&mut SiteProfile)) {
        if self.disabled || site.is_empty() {
            return;
        }
        let mut g = self.inner.write().unwrap_or_else(|e| e.into_inner());
        f(g.entry(site.to_string()).or_default());
    }

    fn read<R>(&self, site: &str, f: impl FnOnce(&SiteProfile) -> R) -> Option<R> {
        if self.disabled {
            return None;
        }
        let g = self.inner.read().unwrap_or_else(|e| e.into_inner());
        g.get(site).map(f)
    }

    // ----- fetching -----

    /// Records one fetch; `status` is `None` when it failed.
    pub fn record_fetch(&self, site: &str, elapsed: Duration, status: Option<u16>) {
        self.update(site, |p| {
            p.fetches += 1;
            let secs = elapsed.as_secs_f64();
            p.latency_ewma = if p.fetches == 1 {
                secs
            } else {
                0.8 * p.latency_ewma + 0.2 * secs
            };
            match status {
                None => p.fetch_errors += 1,
                Some(403) | Some(429) => {
                    p.refusals += 1;
                    if p.refusals >= 3 && p.refusals * 2 > p.fetches {
                        p.browser_user_agent = true;
                    }
                }
                _ => {}
            }
        });
    }

    /// A timeout fitted to the site's latency: four times its mean plus
    /// two seconds, between 3 seconds and twice `default`.
    pub fn fetch_timeout(&self, site: &str, default: Duration) -> Option<Duration> {
        self.read(site, |p| {
            (p.fetches >= MIN_SAMPLES).then(|| {
                let secs =
                    (p.latency_ewma * 4.0 + 2.0).clamp(3.0, (default.as_secs_f64() * 2.0).max(3.0));
                Duration::from_secs_f64(secs)
            })
        })
        .flatten()
    }

    /// True if the site refuses the default User-Agent.
    pub fn wants_browser_user_agent(&self, site: &str) -> bool {
        self.read(site, |p| p.browser_user_agent).unwrap_or(false)
    }

    // ----- discovery and URL filtering -----

    /// Records whether a link from `source` (a category or feed URL) gave a
    /// valid new article.
    pub fn record_link(&self, site: &str, source: &str, article_url: &str, valid: bool) {
        let pattern = url_pattern(article_url);
        self.update(site, |p| {
            p.discovery
                .entry(source.to_string())
                .or_default()
                .record(valid);
            p.url_patterns.entry(pattern).or_default().record(valid);
        });
    }

    /// Discovery URLs of `site` ordered best first; those with enough
    /// tries and almost no valid articles are left out.
    pub fn rank_sources(&self, site: &str, sources: Vec<String>) -> Vec<String> {
        let Some((table, interest)) =
            self.read(site, |p| (p.discovery.clone(), p.interest_sources.clone()))
        else {
            return sources;
        };
        // Sections that gave articles matching the watch rules come first,
        // and are kept however few valid articles they give.
        let matched = |s: &str| {
            interest
                .get(s)
                .map_or(0.0, |y| y.hits as f64 / y.tries.max(1) as f64)
        };
        let mut scored: Vec<(f64, String)> = sources
            .into_iter()
            .filter(|s| {
                table.get(s).is_none_or(|y| y.tries < 20 || y.rate() > 0.05)
                    || interest.get(s).is_some_and(|y| y.hits > 0)
            })
            .map(|s| {
                (
                    table.get(&s).map_or(0.5, Yield::rate) + 2.0 * matched(&s),
                    s,
                )
            })
            .collect();
        scored.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
        scored.into_iter().map(|(_, s)| s).collect()
    }

    /// False for URLs whose shape kept giving pages that are not articles.
    pub fn url_worth_fetching(&self, url: &str) -> bool {
        let pattern = url_pattern(url);
        self.read(&site_of(url), |p| {
            p.url_patterns
                .get(&pattern)
                .is_none_or(|y| y.tries < 10 || y.rate() > 0.05)
        })
        .unwrap_or(true)
    }

    // ----- extraction -----

    /// Element signatures that held the text of at least two valid
    /// articles of the site, most frequent first.
    pub fn body_hints(&self, site: &str) -> Vec<String> {
        self.read(site, |p| {
            let mut v: Vec<(&String, &u64)> =
                p.body_signatures.iter().filter(|(_, n)| **n >= 2).collect();
            v.sort_by(|a, b| b.1.cmp(a.1));
            v.into_iter().take(3).map(|(s, _)| s.clone()).collect()
        })
        .unwrap_or_default()
    }

    /// True if the meta image was the top image of nearly every article of
    /// the site, so downloading images to compare sizes can be skipped.
    pub fn skip_image_fetch(&self, site: &str) -> bool {
        self.read(site, |p| {
            p.meta_image_wins.tries >= MIN_SAMPLES * 2 && p.meta_image_wins.rate() >= 0.9
        })
        .unwrap_or(false)
    }

    /// Feeds back the result of parsing one article.
    pub fn record_article(&self, o: &ArticleOutcome) {
        self.update(&site_of(&o.url), |p| {
            p.articles.record(o.valid);
            if o.valid {
                let n = p.articles.hits as f64;
                p.mean_text_len += (o.text_len as f64 - p.mean_text_len) / n;
                if let Some(sig) = &o.body_signature {
                    *p.body_signatures.entry(sig.clone()).or_default() += 1;
                }
            }
            if let Some(won) = o.meta_image_won {
                p.meta_image_wins.record(won);
            }
            if let Some(f) = o.family {
                p.family = f.to_string();
            }
        });
    }

    // ----- rules -----

    /// Replaces the stored rules the profiles use.
    pub fn set_rules(&self, rules: Vec<crate::rules::Rule>) {
        *self.rules.write().unwrap_or_else(|e| e.into_inner()) = rules;
    }

    /// Each site's platform, for promoting rules.
    pub fn families(&self) -> std::collections::HashMap<String, String> {
        let g = self.inner.read().unwrap_or_else(|e| e.into_inner());
        g.iter()
            .filter(|(_, p)| !p.family.is_empty())
            .map(|(s, p)| (s.clone(), p.family.clone()))
            .collect()
    }

    /// Rules learned from the profiles: a site's body is in the element
    /// that held the text of most of its valid articles (`share`), after
    /// at least [`crate::rules::LEARN_PAGES`] of them. As (site, field,
    /// selector, share, pages).
    pub fn learned_rules(&self) -> Vec<(String, String, String, f64, i64)> {
        let g = self.inner.read().unwrap_or_else(|e| e.into_inner());
        let mut out = Vec::new();
        for (site, p) in g.iter() {
            let valid = p.articles.hits;
            if valid < crate::rules::LEARN_PAGES {
                continue;
            }
            if let Some((sig, n)) = p.body_signatures.iter().max_by_key(|(_, n)| **n)
                && crate::rules::specific(sig)
            {
                let share = *n as f64 / valid as f64;
                if share >= crate::rules::MIN_SCORE {
                    out.push((
                        site.clone(),
                        "body".into(),
                        sig.clone(),
                        share.min(1.0),
                        valid as i64,
                    ));
                }
            }
        }
        out
    }

    // ----- traversal -----

    /// Orders category pages for a crawl: best yield first, barren ones
    /// out, at most `limit`. Without history the order is kept.
    pub fn plan_traversal(&self, site: &str, categories: Vec<String>, limit: usize) -> Vec<String> {
        let mut v = self.rank_sources(site, categories);
        v.truncate(limit);
        v
    }

    /// Category pages worth a second level of traversal: those whose
    /// articles were valid at least half of the time over 10 tries.
    pub fn productive_sources(&self, site: &str) -> Vec<String> {
        self.read(site, |p| {
            let mut v: Vec<String> = p
                .discovery
                .iter()
                .filter(|(_, y)| y.tries >= 10 && y.rate() >= 0.5)
                .map(|(s, _)| s.clone())
                .collect();
            // And those that gave matches of the watch rules.
            for (s, y) in &p.interest_sources {
                if y.hits >= 2 && !v.contains(s) {
                    v.push(s.clone());
                }
            }
            v
        })
        .unwrap_or_default()
    }

    // ----- feedback from people and agents -----

    /// The selector for a field of the site's articles, if one was given or
    /// learned.
    pub fn selector(&self, site: &str, field: &str) -> Option<String> {
        if let Some(s) = self
            .read(site, |p| p.selectors.get(field).cloned())
            .flatten()
        {
            return Some(s);
        }
        // A stored rule of the site, its platform or all sites, good enough
        // to go straight to the element.
        let rules = self.rules.read().unwrap_or_else(|e| e.into_inner());
        if rules.is_empty() {
            return None;
        }
        let family = self.read(site, |p| p.family.clone()).unwrap_or_default();
        let family = (!family.is_empty()).then_some(family.as_str());
        crate::rules::effective(&rules, site, family)
            .into_iter()
            .find(|r| {
                r.field == field
                    && r.kind == "css"
                    && r.score >= crate::rules::FAST_SCORE
                    && r.pages >= crate::rules::FAST_PAGES
            })
            .map(|r| {
                crate::metrics::incr(&format!("rules.used{{scope=\"{}\"}}", scope_kind(&r.scope)));
                r.pattern
            })
    }

    /// Stores a selector for a field of the site's articles.
    pub fn set_selector(&self, site: &str, field: &str, selector: &str) {
        let field = if field == "text" { "body" } else { field };
        self.update(site, |p| {
            p.selectors.insert(field.to_string(), selector.to_string());
        });
    }

    /// Records whether an extracted field matched a correction.
    pub fn record_accuracy(&self, site: &str, field: &str, correct: bool) {
        self.update(site, |p| {
            p.field_accuracy
                .entry(field.to_string())
                .or_default()
                .record(correct);
        });
    }

    /// Applies feedback: the article label goes into the URL shape and
    /// discovery tables (with the weight of ten observations, as it is
    /// certain), selectors are stored, and the rating is averaged.
    pub fn apply_feedback(&self, fb: &Feedback) {
        let site = site_of(&fb.url);
        let pattern = url_pattern(&fb.url);
        self.update(&site, |p| {
            p.feedback_count += 1;
            if let Some(is_article) = fb.is_article {
                let y = p.url_patterns.entry(pattern).or_default();
                for _ in 0..10 {
                    y.record(is_article);
                }
            }
            for (field, sel) in &fb.selectors {
                let field = if field == "text" {
                    "body"
                } else {
                    field.as_str()
                };
                if !sel.trim().is_empty() {
                    p.selectors
                        .insert(field.to_string(), sel.trim().to_string());
                }
            }
            p.cleaning.merge(&fb.cleaning);
            if let Some(r) = fb.rating {
                let r = r.clamp(1, 5) as f64;
                p.ratings += 1;
                p.mean_rating += (r - p.mean_rating) / p.ratings as f64;
            }
        });
    }

    /// The cleaning rules of a site.
    pub fn cleaning(&self, site: &str) -> CleaningRules {
        self.read(site, |p| p.cleaning.clone()).unwrap_or_default()
    }

    /// Removes every profile, or one site's.
    pub fn clear(&self, site: Option<&str>) {
        let mut g = self.inner.write().unwrap_or_else(|e| e.into_inner());
        match site {
            Some(s) => {
                g.remove(s);
            }
            None => g.clear(),
        }
    }

    // ----- scheduling -----

    /// Records how many valid new articles a crawl of the site found.
    pub fn record_crawl(&self, site: &str, new_articles: u64) {
        self.update(site, |p| {
            p.crawl_yields.push(new_articles);
            if p.crawl_yields.len() > MAX_CRAWL_HISTORY {
                p.crawl_yields.remove(0);
            }
        });
    }

    // ----- interest: what matches the watch rules -----

    /// Learns from an article checked against the watch rules: whether the
    /// link `url`, found on `source`, led to a match.
    pub fn learn_interest(&self, site: &str, url: &str, source: &str, matched: bool) {
        let f = interest_features(url, source);
        self.update(site, |p| {
            p.interest.train(&f, matched);
            if !source.is_empty() {
                p.interest_sources
                    .entry(source.to_string())
                    .or_default()
                    .record(matched);
            }
        });
    }

    /// The chance that the link `url`, found on `source`, leads to an
    /// article matching the watch rules; `None` before anything matched.
    pub fn interest(&self, site: &str, url: &str, source: &str) -> Option<f64> {
        let f = interest_features(url, source);
        self.read(site, |p| p.interest.trained().then(|| p.interest.score(&f)))
            .flatten()
    }

    /// Puts the articles likeliest to match the watch rules first, the
    /// order kept among equals and when nothing matched yet.
    pub fn order_by_interest(&self, site: &str, articles: &mut Vec<crate::Article>) {
        let Some(model) = self.read(site, |p| p.interest.clone()) else {
            return;
        };
        if !model.trained() {
            return;
        }
        let mut keyed: Vec<(f64, usize, crate::Article)> = std::mem::take(articles)
            .into_iter()
            .enumerate()
            .map(|(i, a)| {
                let from = a.discovered_from.as_deref().unwrap_or_default();
                (model.score(&interest_features(&a.url, from)), i, a)
            })
            .collect();
        keyed.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)));
        *articles = keyed.into_iter().map(|(_, _, a)| a).collect();
    }

    /// Records how many articles of a crawl matched the watch rules.
    pub fn record_crawl_matches(&self, site: &str, matches: u64) {
        self.update(site, |p| {
            p.crawl_matches.push(matches);
            if p.crawl_matches.len() > MAX_CRAWL_HISTORY {
                p.crawl_matches.remove(0);
            }
        });
    }

    /// The wait before the next crawl of a site: shorter when recent
    /// crawls found many new articles, longer after empty ones, between
    /// `min` and `max` and `base` without history.
    pub fn next_interval(
        &self,
        site: &str,
        base: Duration,
        min: Duration,
        max: Duration,
    ) -> Duration {
        let (recent, matches) = self
            .read(site, |p| {
                let n = p.crawl_yields.len().min(5);
                let m = p.crawl_matches.len().min(5);
                (
                    p.crawl_yields[p.crawl_yields.len() - n..].to_vec(),
                    p.crawl_matches[p.crawl_matches.len() - m..]
                        .iter()
                        .sum::<u64>(),
                )
            })
            .unwrap_or_default();
        // Recent matches of the watch rules: twice as often.
        let sooner = if matches > 0 { 0.5 } else { 1.0 };
        if recent.is_empty() {
            return base.mul_f64(sooner).clamp(min, max);
        }
        let mean = recent.iter().sum::<u64>() as f64 / recent.len() as f64;
        let empty_streak = recent.iter().rev().take_while(|&&n| n == 0).count() as i32;
        let factor = if mean >= 1.0 {
            // About ten new articles per crawl keeps the base interval.
            (10.0 / mean).clamp(0.25, 1.0)
        } else {
            2f64.powi(empty_streak.max(1)).min(16.0)
        };
        base.mul_f64(factor * sooner).clamp(min, max)
    }
}

/// True if a link was found in a feed or a sitemap rather than on a page.
fn listed_by_feed(source: &str) -> bool {
    !source.is_empty()
        && (crate::feeds::looks_like_feed(source)
            || source.to_ascii_lowercase().contains("sitemap"))
}

#[cfg(test)]
mod tests {
    #[test]
    fn service_subdomains_and_media_are_skipped() {
        for u in [
            "https://secure.lemonde.fr/sfuser/connexion",
            "https://moncompte.lemonde.fr/x",
            "https://googlecrawl.npr.org/2024/01/01/story",
            "https://puzzles.independent.co.uk/games/x",
            "https://www.bbc.com/news/videos/c123",
        ] {
            assert!(skip_link(u), "{u}");
        }
        for u in [
            "https://www.lemonde.fr/international/article/2024/01/01/x_1.html",
            "https://edition.cnn.com/2024/01/01/world/story/index.html",
            "https://www.npr.org/2024/01/01/123/story",
        ] {
            assert!(!skip_link(u), "{u}");
        }
    }

    use super::*;

    #[test]
    fn asset_links_are_skipped() {
        assert!(skip_link("https://x.blogspot.com/favicon.ico"));
        assert!(skip_link("https://x.example/a/report.PDF"));
        assert!(!skip_link("https://x.example/2026/12/16/story.html"));
        assert!(!skip_link("https://x.example/news/story-1.2345"));
    }

    #[test]
    fn comment_feeds_are_not_news() {
        assert!(comment_feed(
            "https://eurofocus.adnkronos.com/comments/feed/"
        ));
        assert!(comment_feed("https://x.example/?feed=comments-rss2"));
        assert!(!comment_feed("https://x.example/feed/"));
        assert!(!comment_feed("https://x.example/news/comment-is-free/rss"));
    }

    #[test]
    fn patterns() {
        assert_eq!(url_pattern("http://a.com/News/x.html"), "/news:page");
        assert_eq!(url_pattern("http://a.com/2013/12/17/x"), "/#+date:page");
        assert_eq!(site_of("http://www.bbc.co.uk/x"), "bbc.co.uk");
    }

    #[test]
    fn fetch_feedback() {
        let p = Profiles::new();
        assert!(p.fetch_timeout("a.com", Duration::from_secs(7)).is_none());
        for _ in 0..5 {
            p.record_fetch("a.com", Duration::from_millis(500), Some(403));
        }
        let t = p.fetch_timeout("a.com", Duration::from_secs(7)).unwrap();
        assert!((t.as_secs_f64() - 4.0).abs() < 0.01);
        assert!(p.wants_browser_user_agent("a.com"));
        assert!(!Profiles::disabled().wants_browser_user_agent("a.com"));
    }

    #[test]
    fn interest_learns_what_matches() {
        let p = Profiles::new();
        let site = "news.example";
        let sec = "https://news.example/security/";
        let sport = "https://news.example/sport/";
        assert!(
            p.interest(site, "https://news.example/security/x", sec)
                .is_none()
        );
        // Security stories match the watch rules; sport ones do not.
        for i in 0..30 {
            p.learn_interest(
                site,
                &format!("https://news.example/security/flaw-{i}"),
                sec,
                true,
            );
            p.learn_interest(
                site,
                &format!("https://news.example/sport/match-{i}"),
                sport,
                false,
            );
            p.learn_interest(
                site,
                &format!("https://news.example/sport/goal-{i}"),
                sport,
                false,
            );
        }
        let hit = p
            .interest(site, "https://news.example/security/new-flaw", sec)
            .unwrap();
        let miss = p
            .interest(site, "https://news.example/sport/final", sport)
            .unwrap();
        assert!(hit > 0.8 && miss < 0.2, "{hit} {miss}");
        // Words of the URL count wherever the link was found.
        let elsewhere = p
            .interest(site, "https://news.example/world/flaw-in-routers", "")
            .unwrap();
        assert!(elsewhere > miss, "{elsewhere} {miss}");

        // Downloads: likely matches first, the rest in their order.
        let mut arts: Vec<crate::Article> = [
            ("https://news.example/sport/a", sport),
            ("https://news.example/sport/b", sport),
            ("https://news.example/security/c", sec),
        ]
        .iter()
        .map(|(u, s)| {
            let mut a = crate::Article::new(u).unwrap();
            a.discovered_from = Some(s.to_string());
            a
        })
        .collect();
        p.order_by_interest(site, &mut arts);
        let urls: Vec<&str> = arts.iter().map(|a| a.url.as_str()).collect();
        assert_eq!(
            urls,
            [
                "https://news.example/security/c",
                "https://news.example/sport/a",
                "https://news.example/sport/b"
            ]
        );

        // Traversal: the matching section first and a level deeper, even
        // though sport gives as many valid articles.
        for _ in 0..20 {
            p.record_link(site, sport, "https://news.example/sport/x", true);
            p.record_link(site, sec, "https://news.example/security/x", true);
        }
        assert_eq!(
            p.rank_sources(site, vec![sport.into(), sec.into()]),
            [sec, sport]
        );
        assert!(p.productive_sources(site).contains(&sec.to_string()));

        // Scheduling: recent matches, twice as often.
        let (base, min, max) = (
            Duration::from_secs(3600),
            Duration::from_secs(60),
            Duration::from_secs(86400),
        );
        p.record_crawl(site, 10);
        let before = p.next_interval(site, base, min, max);
        p.record_crawl_matches(site, 2);
        assert_eq!(p.next_interval(site, base, min, max), before / 2);
        // Saved and loaded with the profile.
        let back: SiteProfile =
            serde_json::from_str(&serde_json::to_string(&p.get(site).unwrap()).unwrap()).unwrap();
        assert_eq!(back.interest, p.get(site).unwrap().interest);
    }

    #[test]
    fn interest_forgets_the_weakest_features() {
        let mut m = Interest::default();
        for i in 0..(MAX_INTEREST_FEATURES + 10) {
            m.train(&[format!("w:f{i}")], i % 2 == 0);
        }
        assert!(m.weights.len() <= MAX_INTEREST_FEATURES);
    }

    #[test]
    fn discovery_feedback() {
        let p = Profiles::new();
        for i in 0..30 {
            p.record_link(
                "a.com",
                "http://a.com/world",
                &format!("http://a.com/news/{i}"),
                true,
            );
            p.record_link(
                "a.com",
                "http://a.com/shop",
                &format!("http://a.com/shop/{i}"),
                false,
            );
        }
        let ranked = p.rank_sources(
            "a.com",
            vec![
                "http://a.com/new".into(),
                "http://a.com/shop".into(),
                "http://a.com/world".into(),
            ],
        );
        assert_eq!(ranked, vec!["http://a.com/world", "http://a.com/new"]);
        assert!(!p.url_worth_fetching("http://a.com/shop/99"));
        assert!(p.url_worth_fetching("http://a.com/news/99"));
    }

    #[test]
    fn extraction_feedback() {
        let p = Profiles::new();
        for _ in 0..10 {
            p.record_article(&ArticleOutcome {
                url: "http://a.com/x".into(),
                valid: true,
                text_len: 1000,
                body_signature: Some("div#story".into()),
                meta_image_won: Some(true),
                family: None,
            });
        }
        assert_eq!(p.body_hints("a.com"), vec!["div#story"]);
        assert!(p.skip_image_fetch("a.com"));
        assert_eq!(p.get("a.com").unwrap().mean_text_len, 1000.0);
    }

    #[test]
    fn scheduling_feedback() {
        let p = Profiles::new();
        let (b, lo, hi) = (
            Duration::from_secs(1800),
            Duration::from_secs(300),
            Duration::from_secs(6 * 3600),
        );
        assert_eq!(p.next_interval("a.com", b, lo, hi), b);
        p.record_crawl("a.com", 40);
        assert_eq!(
            p.next_interval("a.com", b, lo, hi),
            Duration::from_secs(450)
        );
        for _ in 0..5 {
            p.record_crawl("b.com", 0);
        }
        assert_eq!(p.next_interval("b.com", b, lo, hi), hi);
    }

    #[test]
    fn human_feedback() {
        let p = Profiles::new();
        let mut fb = Feedback {
            url: "http://a.com/video/1".into(),
            source: "human:test".into(),
            is_article: Some(false),
            rating: Some(2),
            ..Default::default()
        };
        fb.selectors.insert("text".into(), "div.story".into());
        fb.cleaning.remove_selectors.push("div.share".into());
        fb.cleaning.remove_selectors.push("p[".into());
        fb.cleaning
            .strip_patterns
            .insert("title".into(), vec![r"\s*-\s*A News$".into(), "(".into()]);
        for _ in 0..2 {
            p.apply_feedback(&fb);
        }
        assert!(!p.url_worth_fetching("http://a.com/video/2"));
        assert_eq!(p.selector("a.com", "body").as_deref(), Some("div.story"));
        let prof = p.get("a.com").unwrap();
        assert_eq!(prof.feedback_count, 2);
        assert_eq!(prof.mean_rating, 2.0);
        let rules = p.cleaning("a.com");
        assert_eq!(rules.remove_selectors, vec!["div.share"]);
        assert_eq!(rules.strip_patterns["title"].len(), 1);
        assert!(!rules.is_empty());
        p.record_accuracy("a.com", "title", true);
        assert_eq!(p.get("a.com").unwrap().field_accuracy["title"].hits, 1);
        p.clear(Some("a.com"));
        assert!(p.get("a.com").is_none());
    }

    #[test]
    fn traversal() {
        let p = Profiles::new();
        for i in 0..12 {
            p.record_link(
                "a.com",
                "http://a.com/world",
                &format!("http://a.com/news/{i}"),
                true,
            );
        }
        assert_eq!(p.productive_sources("a.com"), vec!["http://a.com/world"]);
        let plan = p.plan_traversal(
            "a.com",
            vec!["http://a.com/x".into(), "http://a.com/world".into()],
            1,
        );
        assert_eq!(plan, vec!["http://a.com/world"]);
    }

    #[test]
    fn persists() {
        let dir = std::env::temp_dir().join(format!("np-prof-{}", std::process::id()));
        let path = dir.join("p.json");
        let p = Profiles::open(&path).unwrap();
        p.record_crawl("a.com", 3);
        p.train(&Features::default(), false);
        p.save().unwrap();
        let q = Profiles::open(&path).unwrap();
        assert_eq!(q.get("a.com").unwrap().crawl_yields, vec![3]);
        assert_eq!(q.model().trained, 1);
        assert_eq!(q.path(), Some(path.as_path()));
        let _ = std::fs::remove_dir_all(dir);
    }
}

/// How fresh a link looks from a date in its URL (`2026/12/15`,
/// `2026/dec/15`, `2026-12-15`, `20261215`): 1 within two days of `today`,
/// falling to 0.1 at a week and after; 0.6 without a date.
pub fn freshness(url: &str, today: chrono::NaiveDate) -> f64 {
    use chrono::NaiveDate;
    static DATE: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(
            r"(?i)(?:^|[/_-])(20\d{2})[/_-]?(0[1-9]|1[0-2]|jan|feb|mar|apr|may|jun|jul|aug|sep|oct|nov|dec)[/_-]?(0[1-9]|[12]\d|3[01])(?:$|[/_.-])",
        )
        .unwrap()
    });
    let path = urls::get_path(url);
    let Some(c) = DATE.captures(&path) else {
        return 0.6;
    };
    const MONTHS: [&str; 12] = [
        "jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec",
    ];
    let y: i32 = c[1].parse().unwrap_or(0);
    let m = c[2].parse::<u32>().ok().or_else(|| {
        MONTHS
            .iter()
            .position(|x| x.eq_ignore_ascii_case(&c[2]))
            .map(|i| i as u32 + 1)
    });
    let d: u32 = c[3].parse().unwrap_or(0);
    let Some(date) = m.and_then(|m| NaiveDate::from_ymd_opt(y, m, d)) else {
        return 0.6;
    };
    let age = (today - date).num_days();
    match age {
        ..=2 => 1.0,
        3..=6 => 1.0 - 0.15 * (age - 2) as f64,
        _ => 0.1,
    }
}

#[cfg(test)]
mod link_tests {
    use super::*;

    #[test]
    fn shapes() {
        assert_eq!(
            url_pattern("https://www.dw.com/en/germany-afd-rise-democray-test/a-80229498"),
            "/en:a-#"
        );
        assert_eq!(
            url_pattern("https://www.dw.com/en/trump-sidelines-the-global-south/video-80231559"),
            "/en:video-#"
        );
        assert_eq!(
            url_pattern("https://www.dw.com/en/top-stories/s-9097"),
            "/en:page"
        );
        assert_eq!(
            url_pattern("https://www.theguardian.com/world/2026/dec/15/trump-g20-speeches"),
            "/world+date:slug"
        );
        assert_eq!(
            url_pattern("https://www.theguardian.com/world/ukraine"),
            "/world:page"
        );
    }

    #[test]
    fn fresh_links_first() {
        let today = chrono::NaiveDate::from_ymd_opt(2026, 12, 16).unwrap();
        assert_eq!(
            freshness("https://a.example/world/2026/dec/15/x-y-z", today),
            1.0
        );
        assert_eq!(freshness("https://a.example/2026/12/16/story", today), 1.0);
        assert_eq!(
            freshness("https://a.example/news/20261201-story", today),
            0.1
        );
        assert!((freshness("https://a.example/2026-12-11/story", today) - 0.55).abs() < 1e-9);
        assert_eq!(freshness("https://a.example/news/story", today), 0.6);
    }

    #[test]
    fn feed_links_before_page_links() {
        let p = Profiles::new();
        // A shape that says nothing about being an article.
        let url = "https://news.example/world/europe";
        let page = p.link_value(url, "https://news.example/", false);
        let feed = p.link_value(url, "https://news.example/world/rss", false);
        let sitemap = p.link_value(url, "https://news.example/news-sitemap.xml", false);
        assert!(
            feed > 2.0 * page && sitemap == feed,
            "{page} {feed} {sitemap}"
        );
        for media in [
            "crosswords/rss",
            "podcasts/rss",
            "inpictures/rss",
            "us/video/rss",
        ] {
            assert!(
                media_link(&format!("https://www.theguardian.com/{media}")),
                "{media}"
            );
        }
        assert!(!media_link("https://www.theguardian.com/world/rss"));
        // Videos stay low even when a feed lists them.
        assert!(
            p.link_value(
                "https://news.example/video/12345",
                "https://news.example/rss",
                false
            ) < page
        );
    }

    #[test]
    fn articles_before_section_pages() {
        let p = Profiles::new();
        let mut v: Vec<crate::Article> = [
            "https://www.dw.com/en/top-stories/s-9097",
            "https://www.dw.com/en/trump-sidelines-the-global-south/video-80231559",
            "https://www.theguardian.com/puzzles-and-games/logic-puzzles/sudoku-easy/2026-12-16",
            "https://www.dw.com/en/germany-afd-rise-democray-test/a-80229498",
            "https://www.dw.com/en/europe/s-1433",
        ]
        .iter()
        .map(|u| crate::Article::new(u).unwrap())
        .collect();
        p.rank_links(&mut v, false);
        assert!(
            v[0].url.ends_with("a-80229498"),
            "{:?}",
            v.iter().map(|a| &a.url).collect::<Vec<_>>()
        );
        // Once the site shows that its `:page` links are articles, they rise.
        for i in 0..6 {
            p.record_link(
                "dw.com",
                "",
                &format!("https://www.dw.com/en/x/s-{i}"),
                true,
            );
            p.record_link(
                "dw.com",
                "",
                &format!("https://www.dw.com/en/a-b-c/a-{}", 10000 + i),
                false,
            );
        }
        p.rank_links(&mut v, false);
        assert!(v[0].url.contains("/s-"), "learned");
    }
}
