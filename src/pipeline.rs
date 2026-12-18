//! The extraction pipeline: named [`Extractor`] steps run in order over a
//! parsed page, each filling in part of an [`Article`].
//!
//! The default pipeline is site_rules, title, authors, metadata, publish
//! date, body, videos, images, text, field_rules and classify. Steps can be added, replaced or
//! removed; a custom step can read everything earlier steps found and put
//! its own results in [`Article::extra`]. Every step is timed and its
//! failures counted in [`crate::metrics`].
//!
//! ```
//! use std::sync::Arc;
//! use newspaper::{Article, Pipeline, Extractor, ParseState};
//!
//! struct WordCount;
//! impl Extractor for WordCount {
//!     fn name(&self) -> &str { "word_count" }
//!     fn extract(&self, a: &mut Article, _: &mut ParseState) -> newspaper::Result<()> {
//!         let n = a.text.split_whitespace().count();
//!         a.extra.insert("word_count".into(), n.into());
//!         Ok(())
//!     }
//! }
//!
//! let mut pipeline = Pipeline::default();
//! pipeline.insert_after("text", Arc::new(WordCount));
//! let mut a = Article::new("https://example.com/news/2024/01/01/story").unwrap();
//! a.set_pipeline(Arc::new(pipeline));
//! a.download_html("<html><head><title>Hi</title></head><body><p>One two three.</p></body></html>");
//! a.parse().unwrap();
//! assert!(a.extra.contains_key("word_count"));
//! ```

use std::fmt;
use std::sync::Arc;

use serde_json::Value;

use crate::article::Article;
use crate::blocks;
use crate::classifier::Features;
use crate::cleaners;
use crate::dates::parse_date;
use crate::dom::{Document, NodeId};
use crate::error::Result;
use crate::extractors::{
    self, BodyExtractor, ImageExtractor, Metadata, authors, metadata, pubdate, title, videos,
};
use crate::feedback::site_of;
use crate::metrics;
use crate::nlp;
use crate::output::OutputFormatter;
use crate::parsers;
use crate::selector::{self, Selector};
use crate::text::StopWords;
use crate::urls;

/// The parsed page and what the steps found that is not part of the
/// article itself.
pub struct ParseState {
    /// The page. Steps may annotate it (the body step adds scores).
    pub doc: Document,
    /// The element holding the article text, in `doc`.
    pub top_node: Option<NodeId>,
    /// A copy of the top node and similar elements, inside a `<body>`.
    pub complemented: Option<(Document, NodeId)>,
    pub metadata: Option<Metadata>,
    /// Selector of the top node, for the site profile.
    pub body_signature: Option<String>,
    /// True if the top image was taken from the meta tags without checking.
    pub trusted_meta_image: bool,
}

impl ParseState {
    pub fn new(doc: Document) -> Self {
        ParseState {
            doc,
            top_node: None,
            complemented: None,
            metadata: None,
            body_signature: None,
            trusted_meta_image: false,
        }
    }
}

/// One step of the pipeline.
pub trait Extractor: Send + Sync {
    /// A unique name, used to place other steps around this one.
    fn name(&self) -> &str;
    fn extract(&self, article: &mut Article, state: &mut ParseState) -> Result<()>;
}

/// An ordered list of [`Extractor`]s.
#[derive(Clone)]
pub struct Pipeline {
    steps: Vec<Arc<dyn Extractor>>,
}

impl fmt::Debug for Pipeline {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_list().entries(self.names()).finish()
    }
}

impl Default for Pipeline {
    fn default() -> Self {
        Pipeline {
            steps: vec![
                Arc::new(SiteRulesStep),
                Arc::new(TitleStep),
                Arc::new(AuthorsStep),
                Arc::new(MetadataStep),
                Arc::new(PublishDateStep),
                Arc::new(BodyStep),
                Arc::new(VideosStep),
                Arc::new(ImagesStep),
                Arc::new(TextStep),
                Arc::new(BlockModelStep),
                Arc::new(FieldRulesStep),
                Arc::new(CleanupStep),
                Arc::new(ClassifyStep),
            ],
        }
    }
}

impl Pipeline {
    /// A pipeline with no steps.
    pub fn empty() -> Self {
        Pipeline { steps: Vec::new() }
    }

    pub fn names(&self) -> Vec<&str> {
        self.steps.iter().map(|s| s.name()).collect()
    }

    /// Where the step `name` is, if the pipeline has it.
    pub fn position(&self, name: &str) -> Option<usize> {
        self.steps.iter().position(|s| s.name() == name)
    }

    pub fn push(&mut self, step: Arc<dyn Extractor>) -> &mut Self {
        self.steps.push(step);
        self
    }

    /// Inserts before the step `name`, or at the end if there is none.
    pub fn insert_before(&mut self, name: &str, step: Arc<dyn Extractor>) -> &mut Self {
        let i = self.position(name).unwrap_or(self.steps.len());
        self.steps.insert(i, step);
        self
    }

    /// Inserts after the step `name`, or at the end if there is none.
    pub fn insert_after(&mut self, name: &str, step: Arc<dyn Extractor>) -> &mut Self {
        let i = self.position(name).map_or(self.steps.len(), |i| i + 1);
        self.steps.insert(i, step);
        self
    }

    /// Replaces the step `name`; returns false if there is none.
    pub fn replace(&mut self, name: &str, step: Arc<dyn Extractor>) -> bool {
        match self.position(name) {
            Some(i) => {
                self.steps[i] = step;
                true
            }
            None => false,
        }
    }

    /// Removes the step `name`; returns false if there is none.
    pub fn remove(&mut self, name: &str) -> bool {
        match self.position(name) {
            Some(i) => {
                self.steps.remove(i);
                true
            }
            None => false,
        }
    }

    /// Runs every step. A failing step is logged and counted, and the
    /// others still run.
    pub fn run(&self, article: &mut Article, state: &mut ParseState) {
        self.run_steps(article, state, 0..self.steps.len());
    }

    /// The steps before `name`, and from it on: the two halves a graph
    /// runs in two nodes. Without a step `name`, every step is before.
    pub fn split_at(&self, name: &str) -> (std::ops::Range<usize>, std::ops::Range<usize>) {
        let i = self.position(name).unwrap_or(self.steps.len());
        (0..i, i..self.steps.len())
    }

    /// Runs the steps in `range`, as [`Pipeline::run`] does.
    pub fn run_steps(
        &self,
        article: &mut Article,
        state: &mut ParseState,
        range: std::ops::Range<usize>,
    ) {
        let range = range.start.min(self.steps.len())..range.end.min(self.steps.len());
        for step in &self.steps[range] {
            let name = step.name().to_string();
            let t = metrics::Timer::new(format!("extract.{name}"));
            let r = step.extract(article, state);
            drop(t);
            if let Err(e) = r {
                metrics::incr(&format!("extract.{name}.error"));
                log::warn!("extractor {name} failed on {}: {e}", article.url);
            }
        }
    }
}

fn site_selector(article: &Article, field: &str) -> Option<Selector> {
    let p = &article.config.profiles;
    p.selector(&site_of(&article.url), field)
        .and_then(|s| Selector::parse(&s).ok())
}

fn record_empty(name: &str, empty: bool) {
    if empty {
        metrics::incr(&format!("extract.{name}.empty"));
    }
}

/// `site_rules`: removes the elements of the site's cleaning rules.
pub struct SiteRulesStep;
impl Extractor for SiteRulesStep {
    fn name(&self) -> &str {
        "site_rules"
    }
    fn extract(&self, a: &mut Article, s: &mut ParseState) -> Result<()> {
        let rules = a.config.profiles.cleaning(&site_of(&a.url));
        for sel in &rules.remove_selectors {
            for n in selector::select(&s.doc, s.doc.root(), sel) {
                s.doc.remove(n, &[]);
                metrics::incr("extract.site_rules.removed");
            }
        }
        Ok(())
    }
}

/// `field_rules`: removes the site's strip patterns from the fields.
pub struct FieldRulesStep;
impl Extractor for FieldRulesStep {
    fn name(&self) -> &str {
        "field_rules"
    }
    fn extract(&self, a: &mut Article, _: &mut ParseState) -> Result<()> {
        let rules = a.config.profiles.cleaning(&site_of(&a.url));
        for (field, pats) in &rules.strip_patterns {
            for p in pats {
                let Some(re) = crate::parsers::try_regex(p) else {
                    continue;
                };
                let apply = |s: &str| re.replace_all(s, "").trim().to_string();
                match field.as_str() {
                    "title" => a.title = apply(&a.title),
                    "description" => a.meta_description = apply(&a.meta_description),
                    "text" => {
                        let t: Vec<String> = a
                            .text
                            .split("\n\n")
                            .map(apply)
                            .filter(|p| !p.is_empty())
                            .collect();
                        a.text = t.join("\n\n");
                    }
                    "authors" => {
                        a.authors = a
                            .authors
                            .iter()
                            .map(|x| apply(x))
                            .filter(|x| !x.is_empty())
                            .collect()
                    }
                    _ => {}
                }
            }
        }
        Ok(())
    }
}

/// `title`: the title, from a site selector or the heuristics.
pub struct TitleStep;
impl Extractor for TitleStep {
    fn name(&self) -> &str {
        "title"
    }
    fn extract(&self, a: &mut Article, s: &mut ParseState) -> Result<()> {
        let from_selector = site_selector(a, "title")
            .and_then(|sel| sel.first(&s.doc, s.doc.root()))
            .map(|n| s.doc.text(n))
            .filter(|t| !t.is_empty());
        if from_selector.is_some() {
            metrics::incr("extract.title.selector");
        }
        let t = from_selector.unwrap_or_else(|| title::extract(&s.doc, a.config.language()));
        record_empty("title", t.is_empty());
        a.set_title(&t);
        Ok(())
    }
}

/// `authors`: authors from a site selector, JSON-LD and bylines.
pub struct AuthorsStep;
impl Extractor for AuthorsStep {
    fn name(&self) -> &str {
        "authors"
    }
    fn extract(&self, a: &mut Article, s: &mut ParseState) -> Result<()> {
        let mut list = Vec::new();
        if let Some(sel) = site_selector(a, "authors") {
            for n in sel.select(&s.doc, s.doc.root()) {
                let t = s.doc.text(n);
                if !t.is_empty() && !list.contains(&t) {
                    list.push(t);
                }
            }
        }
        if list.is_empty() {
            list = authors::extract(&s.doc);
        }
        list.truncate(a.config.max_authors);
        record_empty("authors", list.is_empty());
        a.authors = list;
        Ok(())
    }
}

/// `metadata`: meta data, and the language when the page names it.
pub struct MetadataStep;
impl Extractor for MetadataStep {
    fn name(&self) -> &str {
        "metadata"
    }
    fn extract(&self, a: &mut Article, s: &mut ParseState) -> Result<()> {
        let m = metadata::extract(&a.url, &s.doc);
        if let Some(lang) = &m.language
            && crate::languages::is_available(lang)
        {
            a.meta_lang = lang.clone();
            if a.config.use_meta_language() {
                a.config.set_detected_language(lang);
            }
        }
        a.meta_site_name = m.site_name.clone();
        a.meta_description = m.description.clone();
        a.canonical_link = m.canonical_link.clone().unwrap_or_default();
        a.meta_keywords = m.keywords.clone();
        a.tags = m.tags.clone();
        a.meta_data = m.data.clone();
        s.metadata = Some(m);
        Ok(())
    }
}

/// `publish_date`: from a site selector, the URL, JSON-LD and meta tags.
pub struct PublishDateStep;
impl Extractor for PublishDateStep {
    fn name(&self) -> &str {
        "publish_date"
    }
    fn extract(&self, a: &mut Article, s: &mut ParseState) -> Result<()> {
        let from_selector = site_selector(a, "publish_date").and_then(|sel| {
            sel.select(&s.doc, s.doc.root()).into_iter().find_map(|n| {
                ["datetime", "content"]
                    .iter()
                    .find_map(|k| s.doc.attr(n, k).and_then(parse_date))
                    .or_else(|| parse_date(&s.doc.text(n)))
            })
        });
        a.publish_date = from_selector.or_else(|| pubdate::extract(&a.url, &s.doc));
        record_empty("publish_date", a.publish_date.is_none());
        Ok(())
    }
}

fn wrap_in_body(doc: &Document, node: NodeId) -> (Document, NodeId) {
    let mut new = Document::parse("<html><body></body></html>");
    let body = new.body().expect("body");
    let c = new.import(doc, node);
    new.append_child(body, c);
    (new, body)
}

/// `body`: the element holding the text. A site selector wins; otherwise
/// the scoring of [`BodyExtractor`], with a boost for the elements that
/// held the text on earlier pages of the site.
pub struct BodyStep;
impl Extractor for BodyStep {
    fn name(&self) -> &str {
        "body"
    }
    fn extract(&self, a: &mut Article, s: &mut ParseState) -> Result<()> {
        let sw = StopWords::new(a.config.language())?;
        if let Some(sel) = site_selector(a, "body")
            && let Some(n) = sel.first(&s.doc, s.doc.root())
            && !s.doc.text(n).is_empty()
        {
            metrics::incr("extract.body.selector");
            s.top_node = Some(n);
            s.complemented = Some(wrap_in_body(&s.doc, n));
            s.body_signature = Some(selector::signature(&s.doc, n));
            return Ok(());
        }
        let site = site_of(&a.url);
        for hint in a.config.profiles.body_hints(&site) {
            for n in selector::select(&s.doc, s.doc.root(), &hint) {
                let g = parsers::gravity_score(&s.doc, n) + 50.0;
                s.doc.set_attr(n, "gravityScore", &parsers::py_float(g));
                metrics::incr("extract.body.hint_boost");
            }
        }
        let r = BodyExtractor::new(&sw).extract(&mut s.doc);
        s.top_node = r.top_node;
        s.complemented = r.complemented;
        s.body_signature = r.top_node.map(|n| selector::signature(&s.doc, n));
        record_empty("body", r.top_node.is_none());
        Ok(())
    }
}

/// `videos`: videos in the body and JSON-LD.
pub struct VideosStep;
impl Extractor for VideosStep {
    fn name(&self) -> &str {
        "videos"
    }
    fn extract(&self, a: &mut Article, s: &mut ParseState) -> Result<()> {
        a.videos = videos::extract(&s.doc, s.top_node);
        a.movies = a.videos.iter().filter_map(|v| v.src.clone()).collect();
        Ok(())
    }
}

/// `images`: favicon, meta image, images and the top image.
pub struct ImagesStep;
impl Extractor for ImagesStep {
    fn name(&self) -> &str {
        "images"
    }
    fn extract(&self, a: &mut Article, s: &mut ParseState) -> Result<()> {
        let site = site_of(&a.url);
        let mut ex = ImageExtractor::new(&a.config);
        ex.trust_meta_image = a.config.profiles.skip_image_fetch(&site);
        s.trusted_meta_image = ex.trust_meta_image;
        let mut img = ex.extract(&s.doc, s.top_node, &a.url);
        if let Some(sel) = site_selector(a, "top_image")
            && let Some(n) = sel.first(&s.doc, s.doc.root())
            && let Some(src) = ["src", "content", "href", "data-src"]
                .iter()
                .find_map(|k| s.doc.attr(n, k))
        {
            img.top_image = urls::urljoin_if_valid(&a.url, src);
        }
        a.meta_img = img.meta_image;
        a.top_image = img.top_image;
        a.images = img.images;
        a.meta_favicon = img.favicon;
        record_empty("top_image", a.top_image.is_empty());
        Ok(())
    }
}

/// `cleanup`: authors that are the site or a section, a title cut short,
/// a time without a zone, and labels, bylines, "read also" links and
/// promotions at the ends of the body.
pub struct CleanupStep;
impl Extractor for CleanupStep {
    fn name(&self) -> &str {
        "cleanup"
    }
    fn extract(&self, a: &mut Article, s: &mut ParseState) -> Result<()> {
        use crate::extractors::cleanup;
        let ld = crate::parsers::get_ld_json_objects(&s.doc, s.doc.root());
        let publisher = ld
            .iter()
            .flat_map(|o| {
                std::iter::once(o).chain(
                    o.get("@graph")
                        .and_then(serde_json::Value::as_array)
                        .into_iter()
                        .flatten(),
                )
            })
            .find_map(|o| {
                let p = o.get("publisher")?;
                p.get("name")
                    .and_then(serde_json::Value::as_str)
                    .or_else(|| p.as_str())
                    .map(str::to_string)
            })
            .unwrap_or_default();
        a.authors = cleanup::authors(&a.authors, &a.url, &a.meta_site_name, &publisher);
        let og_title = a
            .meta_data
            .get("og")
            .and_then(|o| o.get("title"))
            .and_then(serde_json::Value::as_str)
            .unwrap_or("")
            .to_string();
        let t = cleanup::title(&a.title, &og_title, &a.meta_site_name);
        if t != a.title {
            a.set_title(&t);
        }
        if let Some(p) = a.publish_date
            && let Some(z) = cleanup::zoned(&p, &cleanup::modified_times(&a.meta_data, &ld))
        {
            a.publish_date = Some(z);
        }
        if !a.text.is_empty() {
            let b = cleanup::body(&a.text, &a.title);
            if b != a.text {
                a.set_text(&b);
            }
        }
        Ok(())
    }
}

/// `text`: cleans the body and turns it into text and HTML.
pub struct TextStep;
impl Extractor for TextStep {
    fn name(&self) -> &str {
        "text"
    }
    fn extract(&self, a: &mut Article, s: &mut ParseState) -> Result<()> {
        let Some((doc, node)) = s.complemented.as_mut() else {
            return Ok(());
        };
        cleaners::clean(doc, *node);
        let sw = StopWords::new(a.config.language())?;
        let (text, html) =
            OutputFormatter::new(&sw, a.config.clean_article_html).format(doc, *node, &a.title);
        a.article_html = html;
        a.set_text(&text);
        record_empty("text", a.text.is_empty());
        Ok(())
    }
}

/// `body_model`: the trained block model picks the article text from the
/// blocks of the whole page, using the heuristic result as one of its
/// inputs. Its text replaces the heuristic's when the heuristic found much
/// less ([`blocks::BlockModel::choose`]).
pub struct BlockModelStep;
impl Extractor for BlockModelStep {
    fn name(&self) -> &str {
        "body_model"
    }
    fn extract(&self, a: &mut Article, s: &mut ParseState) -> Result<()> {
        let Some(model) = a.config.block_model.clone() else {
            return Ok(());
        };
        if site_selector(a, "body").is_some() {
            // A selector learned from feedback wins over the model.
            return Ok(());
        }
        let _t = metrics::Timer::new("extract.body_model");
        let sw = StopWords::new(a.config.language())?;
        let page = blocks::PageBlocks::new(&s.doc, s.top_node, &sw, &a.text, &a.title);
        let (text, scores) = model.extract_scored(&page);
        if text.is_empty() {
            metrics::incr("extract.body_model.empty");
            return Ok(());
        }
        match model.choose(&a.text, &text) {
            Some(t) => {
                metrics::incr("extract.body_model.used");
                a.set_text(&t);
            }
            None => match model.prune(&a.text, &page, &scores) {
                Some(t) => {
                    metrics::incr("extract.body_model.pruned");
                    a.set_text(&t);
                }
                None => metrics::incr("extract.body_model.kept_heuristic"),
            },
        }
        Ok(())
    }
}

const LD_ARTICLE_TYPES: &[&str] = &[
    "Article",
    "NewsArticle",
    "BlogPosting",
    "ReportageNewsArticle",
    "AnalysisNewsArticle",
    "OpinionNewsArticle",
    "ScholarlyArticle",
    "TechArticle",
    "Report",
];

fn ld_is_article(v: &Value) -> bool {
    let t = |v: &Value| match v.get("@type") {
        Some(Value::String(s)) => LD_ARTICLE_TYPES.contains(&s.as_str()),
        Some(Value::Array(a)) => a
            .iter()
            .any(|x| x.as_str().is_some_and(|s| LD_ARTICLE_TYPES.contains(&s))),
        _ => false,
    };
    t(v) || v
        .get("@graph")
        .and_then(Value::as_array)
        .is_some_and(|g| g.iter().any(t))
}

/// Measures the features of a parsed article for the classifier.
pub fn features(a: &Article, s: &ParseState) -> Features {
    let word_count = a.text.split_whitespace().count();
    let link_density = match &s.complemented {
        Some((d, n)) => {
            let total = d.text(*n).split_whitespace().count();
            let links: usize = d
                .find_all(*n, "a")
                .into_iter()
                .map(|l| d.text(l).split_whitespace().count())
                .sum();
            if total == 0 {
                1.0
            } else {
                links as f64 / total as f64
            }
        }
        None => 1.0,
    };
    Features {
        word_count,
        sentence_count: nlp::split_sentences(&a.text).len(),
        paragraph_count: a
            .text
            .split("\n\n")
            .filter(|p| !p.trim().is_empty())
            .count(),
        link_density,
        og_type_article: s.metadata.as_ref().is_some_and(|m| m.og_type == "article"),
        ld_json_article: parsers::get_ld_json_objects(&s.doc, s.doc.root())
            .iter()
            .any(ld_is_article),
        has_publish_date: a.publish_date.is_some(),
        has_authors: !a.authors.is_empty(),
        title_words: a.title.split_whitespace().count(),
        url_looks_like_article: urls::valid_url(&a.url),
        media_url: a.is_media_news(),
        site_pattern_rate: a.config.profiles.pattern_rate(&a.url),
    }
}

/// `classify`: the article classifier's score and reasons.
pub struct ClassifyStep;
impl Extractor for ClassifyStep {
    fn name(&self) -> &str {
        "classify"
    }
    fn extract(&self, a: &mut Article, s: &mut ParseState) -> Result<()> {
        let f = features(a, s);
        let assessment = a.config.profiles.assess(&f);
        a.article_score = Some(assessment.score);
        a.score_reasons = assessment.reasons;
        a.features = Some(f);
        Ok(())
    }
}

/// Feed URLs found in documents; see [`extractors::feed_urls`].
pub use extractors::feed_urls;

#[cfg(test)]
mod tests {
    use super::*;

    struct Noop(&'static str);
    impl Extractor for Noop {
        fn name(&self) -> &str {
            self.0
        }
        fn extract(&self, _: &mut Article, _: &mut ParseState) -> Result<()> {
            Err(crate::Error::Article("fails".into()))
        }
    }

    #[test]
    fn edits_steps() {
        let mut p = Pipeline::default();
        assert_eq!(p.names()[1], "title");
        p.insert_before("site_rules", Arc::new(Noop("a")));
        p.insert_after("text", Arc::new(Noop("b")));
        p.push(Arc::new(Noop("c")));
        assert!(p.replace("c", Arc::new(Noop("d"))));
        assert!(p.remove("videos"));
        assert!(!p.remove("videos"));
        let names = p.names();
        assert_eq!(names[0], "a");
        let t = names.iter().position(|n| *n == "text").unwrap();
        assert_eq!(names[t + 1], "b");
        assert_eq!(*names.last().unwrap(), "d");
        assert!(Pipeline::empty().names().is_empty());
        assert!(format!("{p:?}").contains("title"));
    }

    #[test]
    fn failing_step_does_not_stop_others() {
        let mut p = Pipeline::empty();
        p.push(Arc::new(Noop("x"))).push(Arc::new(TitleStep));
        let mut a = Article::new("http://a.com/news/x").unwrap();
        a.set_pipeline(Arc::new(p));
        a.download_html("<title>Hello there world</title>");
        a.parse().unwrap();
        assert_eq!(a.title, "Hello there world");
        assert!(metrics::snapshot().counter("extract.x.error") >= 1);
    }

    #[test]
    fn ld_types() {
        assert!(ld_is_article(&serde_json::json!({"@type": "NewsArticle"})));
        assert!(ld_is_article(
            &serde_json::json!({"@graph": [{"@type": ["Thing", "Article"]}]})
        ));
        assert!(!ld_is_article(&serde_json::json!({"@type": "WebPage"})));
    }
}
