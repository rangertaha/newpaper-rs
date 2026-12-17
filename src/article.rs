//! A news article: download, parse, NLP and feedback.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use indexmap::IndexMap;
use serde::Serialize;
use serde_json::{Map, Value};

use crate::classifier::Features;
use crate::config::Config;
use crate::dates::{PublishDate, parse_date};
use crate::dom::Document;
use crate::error::{Error, Result};
use crate::extractors::Video;
use crate::feedback::{ArticleOutcome, Feedback, site_of};
use crate::metrics;
use crate::network;
use crate::nlp;
use crate::pipeline::{ParseState, Pipeline};
use crate::selector::{self, Selector};
use crate::text::{StopWords, inner_trim};
use crate::urls;

/// Where an article is in its download.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DownloadState {
    #[default]
    NotStarted,
    FailedResponse,
    Success,
}

/// Fields of [`Article::to_json`], in order.
pub const ARTICLE_JSON_FIELDS: &[&str] = &[
    "url",
    "read_more_link",
    "language",
    "title",
    "top_image",
    "meta_img",
    "images",
    "movies",
    "keywords",
    "meta_keywords",
    "tags",
    "authors",
    "publish_date",
    "summary",
    "meta_description",
    "meta_lang",
    "meta_favicon",
    "meta_site_name",
    "canonical_link",
    "text",
];

/// A news article. Call [`Article::download`] (or
/// [`Article::download_html`]), then [`Article::parse`], then optionally
/// [`Article::nlp`].
#[derive(Debug, Clone)]
pub struct Article {
    pub config: Config,
    /// Home page of the site the article belongs to.
    pub source_url: String,
    /// The URL, changed by meta refresh or "read more" links.
    pub url: String,
    pub original_url: String,
    pub title: String,
    /// CSS selector of a "read more" link to the full text.
    pub read_more_link: String,
    pub top_image: String,
    pub meta_img: String,
    pub images: Vec<String>,
    /// Video URLs.
    pub movies: Vec<String>,
    pub videos: Vec<Video>,
    pub text: String,
    pub keywords: Vec<String>,
    pub keyword_scores: IndexMap<String, f64>,
    pub meta_keywords: Vec<String>,
    pub tags: BTreeSet<String>,
    pub authors: Vec<String>,
    pub publish_date: Option<PublishDate>,
    pub summary: String,
    pub html: String,
    /// HTML of the article body.
    pub article_html: String,
    pub is_parsed: bool,
    pub download_state: DownloadState,
    pub download_exception_msg: Option<String>,
    /// URLs redirected through.
    pub history: Vec<String>,
    pub meta_description: String,
    pub meta_lang: String,
    pub meta_favicon: String,
    pub meta_site_name: String,
    pub meta_data: Map<String, Value>,
    pub canonical_link: String,
    /// Probability the page is a news article, from the classifier.
    pub article_score: Option<f64>,
    pub score_reasons: Vec<String>,
    pub features: Option<Features>,
    /// Results of custom pipeline steps.
    pub extra: BTreeMap<String, Value>,
    /// The category page or feed the article was found on.
    pub discovered_from: Option<String>,
    pipeline: Arc<Pipeline>,
    doc: Option<Arc<Document>>,
}

/// What [`Article::learn`] did with feedback.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct LearnReport {
    /// Field -> whether the extracted value matched the correction.
    pub accuracy: BTreeMap<String, bool>,
    /// Field -> selector learned from a correction.
    pub learned_selectors: BTreeMap<String, String>,
    /// True if the article classifier was trained on the label.
    pub trained_classifier: bool,
}

fn detect_protection(html: &str) -> Option<&'static str> {
    if html.contains("cloudflare")
        || html.contains("/cdn-cgi/challenge-platform/h/b/orchestrate/chl_page")
        || html.contains("cloud-flare")
    {
        Some("Cloudflare")
    } else if html.contains("CloudFront") {
        Some("CloudFront")
    } else if html.contains("perimeterx") || html.contains("geo.captcha-delivery.com") {
        Some("PerimeterX")
    } else {
        None
    }
}

/// The URL of a `<meta http-equiv="refresh" content="0; url=...">`.
pub fn meta_refresh_url(html: &str) -> Option<String> {
    let doc = Document::parse(html);
    let m = doc.descendants(doc.root()).find(|&n| {
        doc.tag(n) == "meta"
            && doc
                .attr(n, "http-equiv")
                .is_some_and(|v| v.eq_ignore_ascii_case("refresh"))
    })?;
    let content = doc.attr(m, "content")?;
    let (_, part) = content.split_once(';')?;
    let part = part.trim();
    // `get` and not `[..4]`: the value need not be ASCII.
    match part.get(..4) {
        Some(k) if k.eq_ignore_ascii_case("url=") => Some(part[4..].replace(['"', '\''], "")),
        _ => None,
    }
}

fn truncate_chars(s: &str, max: usize) -> String {
    match s.char_indices().nth(max) {
        Some((i, _)) => s[..i].to_string(),
        None => s.to_string(),
    }
}

fn norm_text(s: &str) -> String {
    inner_trim(s).to_lowercase()
}

/// Fewest words of a page that declares itself an article.
const DECLARED_MIN_WORDS: usize = 80;

/// Whether the page's JSON-LD names an article type (NewsArticle,
/// ReportageNewsArticle, BlogPosting...), at its top or in `@graph`.
fn declares_article(html: &str) -> bool {
    fn is_article(v: &Value, depth: usize) -> bool {
        if depth > 4 {
            return false;
        }
        match v {
            Value::Array(a) => a.iter().any(|x| is_article(x, depth + 1)),
            Value::Object(o) => {
                let typed = match o.get("@type") {
                    Some(Value::String(t)) => article_type(t),
                    Some(Value::Array(ts)) => ts.iter().filter_map(Value::as_str).any(article_type),
                    _ => false,
                };
                typed || o.get("@graph").is_some_and(|g| is_article(g, depth + 1))
            }
            _ => false,
        }
    }
    fn article_type(t: &str) -> bool {
        let t = t.rsplit('/').next().unwrap_or(t);
        t == "Article" || t.ends_with("NewsArticle") || t.ends_with("BlogPosting") || t == "Report"
    }
    let mut rest = html;
    while let Some(i) = rest.find("application/ld+json") {
        rest = &rest[i..];
        let Some(open) = rest.find('>') else {
            break;
        };
        let end = rest.find("</script").unwrap_or(rest.len());
        if open < end
            && let Ok(v) = serde_json::from_str::<Value>(rest[open + 1..end].trim())
            && is_article(&v, 0)
        {
            return true;
        }
        rest = &rest[end..];
    }
    false
}

impl Article {
    /// An article at `url` with the default configuration.
    pub fn new(url: &str) -> Result<Self> {
        Self::with_config(url, Config::default())
    }

    /// An article at `url`.
    pub fn with_config(url: &str, config: Config) -> Result<Self> {
        Self::build_article(url, "", "", "", config)
    }

    /// An article found on the site at `source_url`, with the link text as
    /// a provisional title.
    pub fn with_source(
        url: &str,
        source_url: &str,
        title: &str,
        read_more_link: &str,
        config: Config,
    ) -> Result<Self> {
        Self::build_article(url, source_url, title, read_more_link, config)
    }

    fn build_article(
        url: &str,
        source_url: &str,
        title: &str,
        read_more_link: &str,
        config: Config,
    ) -> Result<Self> {
        let source_url = if source_url.is_empty() {
            let scheme = urls::get_scheme(url);
            let scheme = if scheme.is_empty() {
                "http".to_string()
            } else {
                scheme
            };
            format!("{scheme}://{}", urls::get_domain(url))
        } else {
            source_url.to_string()
        };
        if source_url.ends_with("://") && !url.starts_with("file:") {
            return Err(Error::Url(url.to_string()));
        }
        let prepared = urls::prepare_url(url, Some(&source_url));
        let mut a = Article {
            config,
            source_url,
            url: prepared.clone(),
            original_url: prepared,
            title: String::new(),
            read_more_link: read_more_link.to_string(),
            top_image: String::new(),
            meta_img: String::new(),
            images: Vec::new(),
            movies: Vec::new(),
            videos: Vec::new(),
            text: String::new(),
            keywords: Vec::new(),
            keyword_scores: IndexMap::new(),
            meta_keywords: Vec::new(),
            tags: BTreeSet::new(),
            authors: Vec::new(),
            publish_date: None,
            summary: String::new(),
            html: String::new(),
            article_html: String::new(),
            is_parsed: false,
            download_state: DownloadState::NotStarted,
            download_exception_msg: None,
            history: Vec::new(),
            meta_description: String::new(),
            meta_lang: String::new(),
            meta_favicon: String::new(),
            meta_site_name: String::new(),
            meta_data: Map::new(),
            canonical_link: String::new(),
            article_score: None,
            score_reasons: Vec::new(),
            features: None,
            extra: BTreeMap::new(),
            discovered_from: None,
            pipeline: Arc::new(Pipeline::default()),
            doc: None,
        };
        a.set_title(title);
        Ok(a)
    }

    /// Uses another extraction pipeline.
    pub fn set_pipeline(&mut self, pipeline: Arc<Pipeline>) {
        self.pipeline = pipeline;
    }

    pub fn pipeline(&self) -> &Pipeline {
        &self.pipeline
    }

    /// Sets the title, cut to `max_title` characters.
    pub fn set_title(&mut self, t: &str) {
        self.title = truncate_chars(t, self.config.max_title);
    }

    /// Sets the text, cut to `max_text` characters.
    pub fn set_text(&mut self, t: &str) {
        let t = drop_stamps(t);
        self.text = truncate_chars(&t, self.config.max_text);
    }

    fn set_summary(&mut self, t: &str) {
        self.summary = truncate_chars(t, self.config.max_summary);
    }

    /// The parsed page, after [`Article::parse`].
    pub fn doc(&self) -> Option<&Document> {
        self.doc.as_deref()
    }

    /// Lets go of the parsed page: an article waiting to be stored needs
    /// its fields and HTML, not the tree, which is several times the size
    /// of the HTML.
    pub fn release_doc(&mut self) {
        self.doc = None;
    }

    fn fail(&mut self, msg: String) {
        self.download_state = DownloadState::FailedResponse;
        self.download_exception_msg = Some(msg);
    }

    fn fetch_http(&mut self, url: &str) -> Option<String> {
        match network::get_html_status(url, &self.config) {
            Ok((html, status, history)) => {
                self.history = history;
                if status >= 400 {
                    let msg = match detect_protection(&html) {
                        Some(p) => format!("Website protected with {p}, url: {url}"),
                        None => format!("Status code {status} for url {url}"),
                    };
                    self.fail(msg);
                    return None;
                }
                Some(html)
            }
            Err(e) => {
                self.fail(e.to_string());
                None
            }
        }
    }

    /// Downloads the article. Failures are recorded in `download_state`
    /// and `download_exception_msg` rather than returned.
    pub fn download(&mut self) -> &mut Self {
        let _t = metrics::Timer::new("article.download");
        let html = if let Some(path) = self.url.strip_prefix("file://") {
            match std::fs::read(path) {
                Ok(b) => Some(network::decode_html(&b, None)),
                Err(e) => {
                    self.fail(e.to_string());
                    None
                }
            }
        } else {
            let url = self.url.clone();
            self.fetch_http(&url)
        };
        match html {
            Some(h) => self.finish_download(h, 0),
            None => {
                metrics::incr("article.download_failed");
                log::debug!(
                    "download failed on URL {} because of {:?}",
                    self.url,
                    self.download_exception_msg
                );
            }
        }
        self
    }

    /// Uses `html` as the downloaded page; nothing is fetched except meta
    /// refresh and "read more" targets when configured.
    pub fn download_html(&mut self, html: &str) -> &mut Self {
        self.finish_download(html.to_string(), 0);
        self
    }

    fn finish_download(&mut self, mut html: String, depth: u8) {
        if self.config.follow_meta_refresh
            && depth < 1
            && let Some(u) = meta_refresh_url(&html)
        {
            let target = urls::urljoin(&self.url, &u);
            match network::get_html(&target, &self.config) {
                Ok(h) => return self.finish_download(h, depth + 1),
                Err(e) => log::info!("meta refresh to {target} failed: {e}"),
            }
        }
        if !self.read_more_link.is_empty() {
            let doc = Document::parse(&html);
            let href = Selector::parse(&self.read_more_link).ok().and_then(|s| {
                s.select(&doc, doc.root())
                    .into_iter()
                    .find_map(|n| doc.attr(n, "href").map(str::to_string))
            });
            if let Some(href) = href {
                let new_url = urls::prepare_url(&href, Some(&self.url));
                log::info!(
                    "after downloading {}, found read more link: {new_url}",
                    self.url
                );
                if let Ok((h, status, _)) = network::get_html_status(&new_url, &self.config)
                    && status < 400
                {
                    html = h;
                    self.url = new_url;
                }
            }
        }
        self.html = html;
        self.download_state = DownloadState::Success;
    }

    fn ensure_downloaded(&self) -> Result<()> {
        match self.download_state {
            DownloadState::NotStarted => Err(Error::Article(
                "you must `download()` an article first".into(),
            )),
            DownloadState::FailedResponse => Err(Error::Article(format!(
                "article `download()` failed with {} on URL {}",
                self.download_exception_msg.as_deref().unwrap_or("an error"),
                self.url
            ))),
            DownloadState::Success => Ok(()),
        }
    }

    fn ensure_parsed(&self) -> Result<()> {
        if self.is_parsed {
            Ok(())
        } else {
            Err(Error::Article("you must `parse()` an article first".into()))
        }
    }

    /// Extracts everything from the downloaded HTML with the pipeline, and
    /// feeds the outcome back to the site profile.
    pub fn parse(&mut self) -> Result<&mut Self> {
        let _t = metrics::Timer::new("article.parse");
        let mut state = self.begin_parse()?;
        let pipeline = self.pipeline.clone();
        pipeline.run(self, &mut state);
        self.finish_parse(state);
        Ok(self)
    }

    /// The first part of [`Article::parse`], for running its steps in
    /// separate places (the nodes of a graph): the page parsed once.
    pub fn begin_parse(&mut self) -> Result<ParseState> {
        self.ensure_downloaded()?;
        let doc = metrics::time("article.parse_html", || Document::parse(&self.html));
        Ok(ParseState::new(doc))
    }

    /// Runs the steps of the article's pipeline in `range` (see
    /// [`Pipeline::split_at`]).
    pub fn run_steps(&mut self, state: &mut ParseState, range: std::ops::Range<usize>) {
        let pipeline = self.pipeline.clone();
        pipeline.run_steps(self, state, range);
    }

    /// The last part of [`Article::parse`], after every step ran.
    pub fn finish_parse(&mut self, state: ParseState) {
        self.is_parsed = true;
        metrics::incr("article.parsed");
        let valid = self.is_valid_body().unwrap_or(false);
        metrics::incr(if valid {
            "article.valid"
        } else {
            "article.invalid"
        });
        let meta_image_won = (self.config.fetch_images && !state.trusted_meta_image)
            .then(|| !self.meta_img.is_empty() && self.top_image == self.meta_img);
        self.config.profiles.record_article(&ArticleOutcome {
            url: self.url.clone(),
            valid,
            text_len: self.text.chars().count(),
            body_signature: state.body_signature.clone(),
            meta_image_won,
            family: crate::rules::family_of(&self.html),
        });
        self.doc = Some(Arc::new(state.doc));
    }

    /// Download and parse, then [`Article::nlp`].
    pub fn build(&mut self) -> Result<&mut Self> {
        self.download();
        self.parse()?;
        self.nlp()?;
        Ok(self)
    }

    /// Keywords and summary from the title and text.
    pub fn nlp(&mut self) -> Result<&mut Self> {
        self.ensure_downloaded()?;
        self.ensure_parsed()?;
        let _t = metrics::Timer::new("article.nlp");
        let sw = StopWords::new(self.config.language())?;
        let max = self.config.max_keywords;
        let mut kw = nlp::keywords(&self.text, &sw, Some(max));
        for (k, v) in nlp::keywords(&self.title, &sw, Some(max)) {
            kw.entry(k).and_modify(|x| *x = (*x + v) / 2.0).or_insert(v);
        }
        let mut v: Vec<(String, f64)> = kw.into_iter().collect();
        v.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
        v.truncate(max);
        self.keywords = v.iter().map(|x| x.0.clone()).collect();
        self.keyword_scores = v.into_iter().collect();
        let sents = nlp::summarize(&self.title, &self.text, &sw, self.config.max_summary_sent);
        self.set_summary(&sents.join("\n"));
        Ok(self)
    }

    /// True if the URL looks like an article URL.
    pub fn is_valid_url(&self) -> bool {
        urls::valid_url(&self.url)
    }

    /// True if the URL is that of a video, slide show or gallery page.
    pub fn is_media_news(&self) -> bool {
        [
            "/video",
            "/slide",
            "/gallery",
            "/powerpoint",
            "/fashion",
            "/glamour",
            "/cloth",
        ]
        .iter()
        .any(|s| self.url.contains(s))
    }

    /// True if the parsed page is a news article by newspaper4k's rules:
    /// enough words and sentences and a real title, unless marked up as an
    /// article with enough words.
    pub fn is_valid_body(&self) -> Result<bool> {
        self.ensure_parsed()?;
        let words = self.text.split(' ').count();
        let sentences = self.text.split('.').count();
        // A page that says it is an article (og:type, JSON-LD) is one from
        // DECLARED_MIN_WORDS words: short news items are news too.
        let og_article =
            self.meta_data.get("og").and_then(|o| o.get("type")) == Some(&Value::from("article"));
        let declared = og_article || declares_article(&self.html);
        if declared
            && words >= DECLARED_MIN_WORDS.min(self.config.min_word_count)
            && self.title.split(' ').count() >= 2
        {
            return Ok(true);
        }
        if !self.is_media_news() && self.text.is_empty() {
            return Ok(false);
        }
        if self.title.split(' ').count() < 2 {
            return Ok(false);
        }
        if words < self.config.min_word_count || sentences < self.config.min_sent_count {
            return Ok(false);
        }
        Ok(!self.html.is_empty())
    }

    /// The fields of [`ARTICLE_JSON_FIELDS`] as a JSON object.
    pub fn to_value(&self) -> Result<Value> {
        self.ensure_parsed()?;
        let mut m = Map::new();
        for f in ARTICLE_JSON_FIELDS {
            let v = match *f {
                "url" => Value::from(self.url.clone()),
                "read_more_link" => Value::from(self.read_more_link.clone()),
                "language" => Value::from(self.config.language()),
                "title" => Value::from(self.title.clone()),
                "top_image" => Value::from(self.top_image.clone()),
                "meta_img" => Value::from(self.meta_img.clone()),
                "images" => Value::from(self.images.clone()),
                "movies" => Value::from(self.movies.clone()),
                "keywords" => Value::from(self.keywords.clone()),
                "meta_keywords" => Value::from(self.meta_keywords.clone()),
                "tags" => Value::from(self.tags.iter().cloned().collect::<Vec<_>>()),
                "authors" => Value::from(self.authors.clone()),
                "publish_date" => self
                    .publish_date
                    .map_or(Value::Null, |d| Value::from(d.to_iso())),
                "summary" => Value::from(self.summary.clone()),
                "meta_description" => Value::from(self.meta_description.clone()),
                "meta_lang" => Value::from(self.meta_lang.clone()),
                "meta_favicon" => Value::from(self.meta_favicon.clone()),
                "meta_site_name" => Value::from(self.meta_site_name.clone()),
                "canonical_link" => Value::from(self.canonical_link.clone()),
                "text" => Value::from(self.text.clone()),
                _ => Value::Null,
            };
            m.insert(f.to_string(), v);
        }
        if let Some(s) = self.article_score {
            m.insert(
                "article_score".into(),
                Value::from((s * 1000.0).round() / 1000.0),
            );
        }
        if !self.extra.is_empty() {
            m.insert(
                "extra".into(),
                Value::Object(self.extra.clone().into_iter().collect()),
            );
        }
        Ok(Value::Object(m))
    }

    /// [`Article::to_value`] as indented JSON.
    pub fn to_json(&self) -> Result<String> {
        Ok(serde_json::to_string_pretty(&self.to_value()?)?)
    }

    /// Trains on feedback about this (parsed) article: the label trains the
    /// classifier and the site's URL shapes, given selectors are stored,
    /// and each correction is scored against what was extracted; when it
    /// is wrong and no selector was given, the element holding the right
    /// value is looked up in the page and its selector stored.
    pub fn learn(&self, fb: &Feedback) -> Result<LearnReport> {
        self.ensure_parsed()?;
        let profiles = &self.config.profiles;
        let site = site_of(&self.url);
        let mut fb = fb.clone();
        if fb.url.is_empty() {
            fb.url = self.url.clone();
        }
        profiles.apply_feedback(&fb);
        let mut report = LearnReport::default();
        if let (Some(is_article), Some(f)) = (fb.is_article, &self.features) {
            profiles.train(f, is_article);
            report.trained_classifier = true;
            metrics::incr("feedback.classifier_trained");
        }
        let doc = self.doc.as_deref();
        for (field, expected) in &fb.corrections {
            let field = if field == "body" {
                "text"
            } else {
                field.as_str()
            };
            let correct = match field {
                "title" => norm_text(&self.title) == norm_text(expected),
                "text" => {
                    let a = norm_text(&self.text);
                    let b = norm_text(expected);
                    !b.is_empty()
                        && (a == b
                            || (a.len() * 10 >= b.len() * 9
                                && b.len() * 10 >= a.len() * 9
                                && a.contains(&b[..b.floor_char_boundary(200)])))
                }
                "authors" => {
                    let want: BTreeSet<String> = expected
                        .split(',')
                        .map(norm_text)
                        .filter(|s| !s.is_empty())
                        .collect();
                    let got: BTreeSet<String> = self.authors.iter().map(|a| norm_text(a)).collect();
                    want == got
                }
                "publish_date" => match (parse_date(expected), self.publish_date) {
                    (Some(e), Some(g)) => e.date() == g.date(),
                    _ => false,
                },
                "top_image" => self.top_image == *expected,
                _ => continue,
            };
            profiles.record_accuracy(&site, field, correct);
            report.accuracy.insert(field.to_string(), correct);
            metrics::incr(&format!(
                "feedback.{field}.{}",
                if correct { "correct" } else { "wrong" }
            ));
            let sel_field = if field == "text" { "body" } else { field };
            if correct || fb.selectors.contains_key(sel_field) || fb.selectors.contains_key(field) {
                continue;
            }
            if let Some(doc) = doc
                && let Some(sel) = find_selector(doc, sel_field, expected)
            {
                profiles.set_selector(&site, sel_field, &sel);
                report.learned_selectors.insert(sel_field.to_string(), sel);
                metrics::incr("feedback.selector_learned");
            }
        }
        Ok(report)
    }
}

/// A selector for the element of `doc` that holds `expected` for `field`.
fn find_selector(doc: &Document, field: &str, expected: &str) -> Option<String> {
    let want = norm_text(expected);
    if want.is_empty() {
        return None;
    }
    let elements = doc.descendant_elements(doc.root());
    let node = match field {
        "title" | "publish_date" => elements.into_iter().rev().find(|&n| {
            !matches!(doc.tag(n), "title" | "html" | "head" | "body")
                && (norm_text(&doc.text(n)) == want
                    || (field == "publish_date"
                        && ["datetime", "content"]
                            .iter()
                            .any(|k| doc.attr(n, k).is_some_and(|v| norm_text(v) == want))))
        }),
        "authors" => {
            let first = want.split(',').next().unwrap_or("").trim().to_string();
            elements.into_iter().rev().find(|&n| {
                doc.tag(n) != "body"
                    && norm_text(&doc.text(n)).contains(&first)
                    && doc.text(n).chars().count() < first.chars().count() * 4 + 20
            })
        }
        "top_image" => elements.into_iter().find(|&n| {
            ["src", "content", "href"]
                .iter()
                .any(|k| doc.attr(n, k) == Some(expected))
        }),
        "body" => {
            let head: String = want.chars().take(80).collect();
            let tail: String = want
                .chars()
                .rev()
                .take(80)
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .collect();
            // The smallest element holding both the start and the end.
            elements
                .into_iter()
                .filter(|&n| !matches!(doc.tag(n), "html" | "body"))
                .filter(|&n| {
                    let t = norm_text(&doc.text(n));
                    t.contains(&head) && t.contains(&tail)
                })
                .min_by_key(|&n| doc.text(n).len())
        }
        _ => None,
    }?;
    let sel = selector::signature(doc, node);
    Selector::parse(&sel).ok().map(|_| sel)
}

impl std::fmt::Display for Article {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "__Title__: {}\n\n", self.title)?;
        let n = self.text.chars().count();
        if n > 100 {
            let head: String = self.text.chars().take(50).collect();
            let tail: String = self.text.chars().skip(n - 50).collect();
            write!(f, " {head} [...] {tail}")
        } else {
            write!(f, " {}", self.text)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pages_declaring_an_article() {
        let ld = r#"<script type="application/ld+json">{"@context":"https://schema.org","@type":"NewsArticle","headline":"x"}</script>"#;
        assert!(declares_article(&format!("<html><head>{ld}</head></html>")));
        let site =
            r#"<script type="application/ld+json">{"@type":"WebSite","name":"Article"}</script>"#;
        assert!(!declares_article(site));
        assert!(!declares_article("<p>\"NewsArticle\"</p>"));
    }

    const HTML: &str = r#"<html lang="en"><head><title>Storm passes over the city | Daily</title>
        <meta property="og:type" content="article"><meta name="author" content="Jane Doe">
        <meta property="article:published_time" content="2013-11-27T08:00:00Z"></head>
        <body><h1>Storm passes over the city</h1><div class="byline">By Jane Doe</div>
        <div id="story"><p>The storm passed over the city on Tuesday night and left a trail of damage that the people who live there will be cleaning up for many days.</p>
        <p>Officials said that there were no deaths but that many of the roads in the area are still closed and that it could be a while before they are open.</p>
        <p>The weather service said that it was one of the worst storms to hit the area in the last ten years and that more rain is on the way for the weekend.</p></div>
        <div id="footer"><a href="/a">About</a> <a href="/b">Contact</a></div></body></html>"#;

    fn parsed() -> Article {
        let mut c = Config::new();
        c.fetch_images = false;
        let mut a = Article::with_config("http://daily.com/2013/11/27/storm.html", c).unwrap();
        a.download_html(HTML);
        a.parse().unwrap();
        a
    }

    #[test]
    fn order_is_enforced() {
        let mut a = Article::new("http://a.com/x").unwrap();
        assert!(a.parse().is_err());
        assert!(a.nlp().is_err());
        a.download_html("<p>x</p>");
        assert!(a.nlp().is_err());
        assert!(a.to_json().is_err());
    }

    #[test]
    fn parses() {
        let mut a = parsed();
        assert_eq!(a.title, "Storm passes over the city");
        assert_eq!(a.authors, vec!["Jane Doe"]);
        assert_eq!(a.publish_date.unwrap().to_iso(), "2013-11-27T00:00:00");
        assert!(a.text.starts_with("The storm passed over the city"));
        assert_eq!(a.text.split("\n\n").count(), 3);
        assert!(!a.text.contains("About"));
        assert_eq!(a.meta_lang, "en");
        assert!(a.article_score.unwrap() > 0.5);
        a.nlp().unwrap();
        assert!(a.keywords.contains(&"storm".to_string()));
        assert!(!a.summary.is_empty());
        let v = a.to_value().unwrap();
        assert_eq!(v["title"], "Storm passes over the city");
        assert_eq!(v.as_object().unwrap().keys().next().unwrap(), "url");
        assert!(a.to_string().starts_with("__Title__: Storm"));
    }

    #[test]
    fn missing_file() {
        let mut a = Article::new("file:///nonexistent/x.html").unwrap();
        a.download();
        assert_eq!(a.download_state, DownloadState::FailedResponse);
        assert!(
            a.download_exception_msg
                .as_deref()
                .unwrap()
                .contains("No such file")
        );
        assert!(a.parse().is_err());
    }

    #[test]
    fn meta_refresh() {
        assert_eq!(
            meta_refresh_url(r#"<meta http-equiv="Refresh" content="0; URL='http://x.com/a'">"#)
                .as_deref(),
            Some("http://x.com/a")
        );
        assert!(meta_refresh_url("<p>x</p>").is_none());
        // Not ASCII where "url=" would be: no panic.
        assert!(meta_refresh_url(r#"<meta http-equiv="refresh" content="0;aé€b">"#).is_none());
    }

    #[test]
    fn learns_from_feedback() {
        let a = parsed();
        let mut fb = Feedback {
            is_article: Some(true),
            ..Default::default()
        };
        fb.corrections
            .insert("title".into(), "Storm passes over the city".into());
        fb.corrections.insert("authors".into(), "Jane Doe".into());
        // A wrong extraction: the reviewer says the date is in the byline.
        fb.corrections
            .insert("publish_date".into(), "2013-11-28".into());
        let r = a.learn(&fb).unwrap();
        assert!(r.trained_classifier);
        assert!(r.accuracy["title"]);
        assert!(r.accuracy["authors"]);
        assert!(!r.accuracy["publish_date"]);
        let prof = a.config.profiles.get("daily.com").unwrap();
        assert_eq!(prof.field_accuracy["title"].hits, 1);
        assert_eq!(a.config.profiles.model().trained, 1);
    }

    #[test]
    fn learns_body_selector() {
        let a = parsed();
        let text = a.text.clone();
        let mut fb = Feedback::default();
        // Pretend only the first paragraph is the article.
        let first = text.split("\n\n").next().unwrap().to_string();
        fb.corrections.insert("text".into(), first);
        let r = a.learn(&fb).unwrap();
        assert!(!r.accuracy["text"]);
        let sel = &r.learned_selectors["body"];
        assert!(sel.contains('p'), "{sel}");
        // The next page of the site uses the selector.
        let mut c = Config::new();
        c.fetch_images = false;
        c.profiles = a.config.profiles.clone();
        let mut b = Article::with_config("http://daily.com/2013/11/28/x.html", c).unwrap();
        b.download_html(HTML);
        b.parse().unwrap();
        assert!(b.text.starts_with("The storm passed"));
        assert!(
            !b.text.contains("Officials"),
            "{sel} {:?} {}",
            b.config.profiles.selector("daily.com", "body"),
            b.text
        );
    }
}

/// The text without paragraphs that are only a time ("02:40", "9.15 pm"),
/// as live blogs put before each post.
fn drop_stamps(t: &str) -> std::borrow::Cow<'_, str> {
    static STAMP: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(
            r"(?i)^\s*\d{1,2}[:.]\d{2}(?:[:.]\d{2})?\s*(?:[ap]\.?m\.?)?\s*(?:[A-Z]{2,4})?\s*$",
        )
        .unwrap()
    });
    if !t.split("\n\n").any(|p| STAMP.is_match(p)) {
        return std::borrow::Cow::Borrowed(t);
    }
    std::borrow::Cow::Owned(
        t.split("\n\n")
            .filter(|p| !STAMP.is_match(p))
            .collect::<Vec<_>>()
            .join("\n\n"),
    )
}

#[cfg(test)]
mod stamp_tests {
    #[test]
    fn time_stamps_are_not_text() {
        let t = "02:40\n\nThe council changed hands.\n\n9.15 pm\n\nA recount: 3:2 for the leader.\n\n23:10 GMT";
        assert_eq!(
            super::drop_stamps(t),
            "The council changed hands.\n\nA recount: 3:2 for the leader."
        );
        assert_eq!(
            super::drop_stamps("No stamps 12:30 here."),
            "No stamps 12:30 here."
        );
    }
}
#[test]
fn blogger_posts_of_br_lines_keep_their_text() {
    // Dragnet R547: a Blogger post written as lines between <br>s, next
    // to a few empty <p>s and reader comments. The text was dropped.
    let para = "and the riders, the teams and the officials said what they had to say about it";
    let lines: String = (0..8)
        .map(|i| format!("Line {i} of the post {para}.<br/><br/>"))
        .collect();
    let comments: String = (0..12)
            .map(|i| format!("<div class='comment-body'><p>Reader {i} wrote that {para} and more, at length.</p></div>"))
            .collect();
    let html = format!(
        "<html><body><p></p><div class='post'><h3>A post</h3>\
             <div class='post-body entry-content'>{lines}</div></div><p></p>\
             <div class='comments'>{comments}</div></body></html>"
    );
    let mut a = Article::new("https://blog.example.com/2012/10/post.html").unwrap();
    a.download_html(&html);
    a.parse().unwrap();
    assert!(
        a.text.contains("Line 0 of the post") && a.text.contains("Line 7"),
        "{}",
        a.text
    );
}
