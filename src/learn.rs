//! Continuous training of the body model (the block model that picks the
//! article text) from the pages a crawler meets.
//!
//! Pages whose structured data carries the article's own text
//! (`articleBody`) and reviews that correct an article's text are kept as
//! labelled examples. Once enough new ones have come in, the shipped model
//! is fine-tuned on all of them, and the result replaces the model in use
//! only if it extracts better on the pages of sites it was not trained on.
//! Each accepted model is kept with its scores, so it can be rolled back.
//!
//! The files, in the learner's folder (by default `learning/` in the data
//! folder):
//!
//! - `examples/HASH.json.gz`: one labelled page each;
//! - `models/blocks.json`: the model in use, if one was learned;
//! - `models/blocks-TIME.json`: every accepted model;
//! - `history.jsonl`: every training run, accepted or not.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::blocks::{BlockModel, PageData, page_blocks};
use crate::eval::Sample;
use crate::neural::TrainOptions;
use crate::{Article, Config, Result, metrics};

fn now() -> i64 {
    chrono::Utc::now().timestamp()
}

/// Labelled pages needed before the first training run.
pub const MIN_EXAMPLES: usize = 24;
/// New labelled pages that start another training run, at least.
pub const RETRAIN_AFTER: usize = 12;
/// Growth of the labelled set that starts another run: runs get rarer as
/// it grows, since each one re-reads every page.
pub const RETRAIN_GROWTH: f64 = 0.25;
/// Labelled pages kept; the oldest go first.
pub const MAX_EXAMPLES: usize = 2000;
/// A label's text must be this long, and this much of it must be on the
/// page, to be trusted.
const MIN_WORDS: usize = 150;
const MIN_COVERAGE: f64 = 0.8;
/// How much better a new model must do on unseen sites to be used.
const MIN_GAIN: f64 = 0.002;

/// A page with its known article text.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Example {
    pub url: String,
    pub site: String,
    pub text: String,
    pub html: String,
    /// Where the text came from: `articleBody` or `review`.
    pub source: String,
    /// When it was kept (Unix seconds).
    pub added: i64,
}

/// A training run.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Run {
    pub time: i64,
    pub examples: usize,
    pub train_pages: usize,
    pub test_pages: usize,
    pub test_sites: Vec<String>,
    /// Text F1 on the unseen sites' pages: of the model in use, then of
    /// the new one.
    pub f1_before: f64,
    pub f1_after: f64,
    /// Text F1 on the newest pages of the sites trained on, which training
    /// did not see: of the model in use, then of the new one.
    #[serde(default)]
    pub recent_pages: usize,
    #[serde(default)]
    pub recent_before: f64,
    #[serde(default)]
    pub recent_after: f64,
    pub accepted: bool,
    /// The accepted model's file, if any.
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub note: String,
}

/// What the learner has.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Status {
    pub dir: PathBuf,
    pub examples: usize,
    pub sites: usize,
    pub new_since_run: usize,
    /// The model in use: `shipped` or the learned model's file.
    pub model: String,
    pub last_run: Option<Run>,
}

/// Collects labelled pages and retrains the body model from them.
#[derive(Debug)]
pub struct Learner {
    dir: PathBuf,
    busy: AtomicBool,
    new: AtomicUsize,
    /// Labelled pages kept, about.
    count: AtomicUsize,
}

impl Learner {
    /// A learner keeping its files in `dir`.
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        let dir = dir.into();
        let new = Self::count_new(&dir);
        let count = std::fs::read_dir(dir.join("examples"))
            .map(|rd| rd.count())
            .unwrap_or(0);
        Learner {
            dir,
            busy: AtomicBool::new(false),
            new: AtomicUsize::new(new),
            count: AtomicUsize::new(count),
        }
    }

    /// The default folder: `learning/` in the data folder.
    pub fn default_dir() -> PathBuf {
        crate::paths::data_dir().join("learning")
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    fn examples_dir(&self) -> PathBuf {
        self.dir.join("examples")
    }

    fn example_path(&self, url: &str) -> PathBuf {
        self.examples_dir()
            .join(format!("{:016x}.json.gz", hash(url)))
    }

    fn current_path(&self) -> PathBuf {
        self.dir.join("models").join("blocks.json")
    }

    /// Examples added since the last run, from the files' times.
    fn count_new(dir: &Path) -> usize {
        let last = last_run(dir).map_or(0, |r| r.time);
        read_examples(&dir.join("examples"))
            .iter()
            .filter(|e| e.added > last)
            .count()
    }

    /// The learned model in use, if there is one.
    pub fn current(&self) -> Option<Arc<BlockModel>> {
        let s = std::fs::read_to_string(self.current_path()).ok()?;
        match BlockModel::from_json(&s) {
            Ok(m) => Some(Arc::new(m)),
            Err(e) => {
                log::warn!("ignoring {}: {e}", self.current_path().display());
                None
            }
        }
    }

    /// The model to extract with: the learned one, else the shipped one.
    pub fn model(&self) -> Option<Arc<BlockModel>> {
        self.current().or_else(BlockModel::shipped)
    }

    /// Keeps `a` as an example if its page carries its own text in its
    /// structured data, and that text is on the page. Returns whether it
    /// was kept.
    pub fn collect(&self, a: &Article, config: &Config) -> bool {
        if a.html.is_empty() || self.example_path(&a.url).exists() {
            return false;
        }
        let Some(text) = article_body(&a.html) else {
            return false;
        };
        self.add(&a.url, &a.html, &text, "articleBody", config)
    }

    /// Keeps a page with its known text if the text is long enough and on
    /// the page.
    pub fn add(&self, url: &str, html: &str, text: &str, source: &str, config: &Config) -> bool {
        let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
        if text.split(' ').count() < MIN_WORDS {
            return false;
        }
        let path = self.example_path(url);
        if path.exists() && source != "review" {
            return false;
        }
        let Some(page) = page_blocks(url, html, config) else {
            return false;
        };
        if coverage(&page.training_data(&text), &text) < MIN_COVERAGE {
            metrics::incr("learn.labels_off_page");
            return false;
        }
        let ex = Example {
            url: url.to_string(),
            site: crate::feedback::site_of(url),
            text,
            html: html.to_string(),
            source: source.to_string(),
            added: now(),
        };
        if let Err(e) = write_example(&path, &ex) {
            log::warn!("cannot keep the example {url}: {e}");
            return false;
        }
        metrics::incr("learn.examples");
        self.new.fetch_add(1, Ordering::Relaxed);
        let _ = self
            .count
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |n| {
                Some((n + 1).min(MAX_EXAMPLES))
            });
        self.prune();
        true
    }

    fn prune(&self) {
        let Ok(rd) = std::fs::read_dir(self.examples_dir()) else {
            return;
        };
        let mut files: Vec<(std::time::SystemTime, PathBuf)> = rd
            .flatten()
            .filter_map(|e| Some((e.metadata().ok()?.modified().ok()?, e.path())))
            .collect();
        if files.len() <= MAX_EXAMPLES {
            return;
        }
        files.sort();
        for (_, p) in &files[..files.len() - MAX_EXAMPLES] {
            let _ = std::fs::remove_file(p);
        }
    }

    pub fn examples(&self) -> Vec<Example> {
        read_examples(&self.examples_dir())
    }

    /// Whether enough new examples came in for another run.
    pub fn due(&self) -> bool {
        let new = self.new.load(Ordering::Relaxed);
        if new < RETRAIN_AFTER.min(MIN_EXAMPLES) {
            return false;
        }
        let have_run = last_run(&self.dir).is_some();
        if have_run {
            let have = self.count.load(Ordering::Relaxed);
            new >= RETRAIN_AFTER.max((have as f64 * RETRAIN_GROWTH) as usize)
        } else {
            self.examples().len() >= MIN_EXAMPLES
        }
    }

    pub fn status(&self) -> Status {
        let ex = self.examples();
        let mut sites: Vec<&str> = ex.iter().map(|e| e.site.as_str()).collect();
        sites.sort_unstable();
        sites.dedup();
        Status {
            dir: self.dir.clone(),
            examples: ex.len(),
            sites: sites.len(),
            new_since_run: self.new.load(Ordering::Relaxed),
            model: if self.current_path().exists() {
                self.current_path().display().to_string()
            } else {
                "shipped".into()
            },
            last_run: last_run(&self.dir),
        }
    }

    /// Goes back to the shipped model; the examples are kept.
    pub fn reset(&self) -> std::io::Result<()> {
        match std::fs::remove_file(self.current_path()) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        }
    }

    /// Fine-tunes the shipped model on the examples of most sites and
    /// compares it with the model in use on the others' pages; keeps it if
    /// it does better. Returns the run, with the new model if it was kept.
    pub fn train(&self, config: &Config) -> Result<(Run, Option<Arc<BlockModel>>)> {
        let base = BlockModel::shipped()
            .ok_or_else(|| crate::Error::Config("no shipped body model to start from".into()))?;
        let examples = self.examples();
        let mut run = Run {
            time: now(),
            examples: examples.len(),
            ..Default::default()
        };
        self.new.store(0, Ordering::Relaxed);
        if examples.len() < MIN_EXAMPLES {
            run.note = format!("{} examples, {MIN_EXAMPLES} needed", examples.len());
            self.record(&run);
            return Ok((run, None));
        }
        let (mut train, test) = split_by_site(&examples);
        // The newest quarter of the training sites' pages is held out too:
        // a crawler meets the same sites again.
        train.sort_by_key(|e| e.added);
        let recent = train.split_off(train.len() - train.len() / 4);
        run.train_pages = train.len();
        run.test_pages = test.len();
        let mut sites: Vec<String> = test.iter().map(|e| e.site.clone()).collect();
        sites.dedup();
        run.test_sites = sites;

        // One thread: training runs beside the crawl, which needs the cores.
        let pages: Vec<PageData> = train
            .iter()
            .filter_map(|e| Some(page_blocks(&e.url, &e.html, config)?.training_data(&e.text)))
            .collect();
        let opts = TrainOptions {
            epochs: 12,
            learning_rate: 0.001,
            ..TrainOptions::default()
        };
        let mut tuned = base.fine_tune(
            &pages,
            &opts,
            &format!("shipped + {} crawled pages", pages.len()),
        );

        let samples = |pages: &[&Example]| -> Vec<Sample> {
            pages
                .iter()
                .map(|e| Sample {
                    id: e.url.clone(),
                    url: e.url.clone(),
                    html: e.html.clone(),
                    text: e.text.clone(),
                    site: e.site.clone(),
                })
                .collect()
        };
        let (unseen, newest) = (samples(&test), samples(&recent));
        let score = |set: &[Sample], m: Option<Arc<BlockModel>>| {
            if set.is_empty() {
                return 0.0;
            }
            let mut c = config.clone();
            c.block_model = m;
            crate::eval::evaluate(set, &c).corpus.f1
        };
        // The veto threshold, picked on the training pages.
        let trained_on = samples(&train);
        let mut best = (f64::MIN, 0.0);
        for t in [0.0, 0.02, 0.05, 0.1, 0.2] {
            tuned.prune_below = t;
            let f = score(&trained_on, Some(Arc::new(tuned.clone())));
            if f > best.0 + 1e-9 {
                best = (f, t);
            }
        }
        tuned.prune_below = best.1;
        let candidate = Arc::new(tuned);
        run.recent_pages = newest.len();
        run.f1_before = score(&unseen, self.model());
        run.f1_after = score(&unseen, Some(candidate.clone()));
        run.recent_before = score(&newest, self.model());
        run.recent_after = score(&newest, Some(candidate.clone()));
        run.accepted = accept(&run);
        metrics::incr("learn.runs");
        let kept = if run.accepted {
            let name = format!("blocks-{}.json", run.time);
            let dir = self.dir.join("models");
            std::fs::create_dir_all(&dir)?;
            std::fs::write(dir.join(&name), candidate.to_json())?;
            let tmp = dir.join("blocks.json.tmp");
            std::fs::write(&tmp, candidate.to_json())?;
            std::fs::rename(&tmp, self.current_path())?;
            run.model = Some(name);
            metrics::incr("learn.accepted");
            Some(candidate)
        } else {
            metrics::incr("learn.rejected");
            None
        };
        log::info!(
            "body model: {} pages; unseen sites F1 {:.4} -> {:.4}, newest pages {:.4} -> {:.4}: {}",
            run.train_pages,
            run.f1_before,
            run.f1_after,
            run.recent_before,
            run.recent_after,
            if run.accepted { "kept" } else { "not kept" }
        );
        self.record(&run);
        Ok((run, kept))
    }

    /// Trains on a thread of its own when due and not already training;
    /// `done` gets a kept model.
    pub fn train_in_background(
        self: &Arc<Self>,
        config: Config,
        done: impl FnOnce(Arc<BlockModel>) + Send + 'static,
    ) {
        if !self.due() || self.busy.swap(true, Ordering::AcqRel) {
            return;
        }
        let me = self.clone();
        std::thread::spawn(move || {
            match me.train(&config) {
                Ok((_, Some(m))) => done(m),
                Ok(_) => {}
                Err(e) => log::warn!("training the body model failed: {e}"),
            }
            me.busy.store(false, Ordering::Release);
        });
    }

    fn record(&self, run: &Run) {
        use std::io::Write;
        let res = std::fs::create_dir_all(&self.dir).and_then(|_| {
            let mut f = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(self.dir.join("history.jsonl"))?;
            writeln!(f, "{}", serde_json::to_string(run).unwrap_or_default())
        });
        if let Err(e) = res {
            log::warn!("cannot record the training run: {e}");
        }
    }

    /// Every training run, oldest first.
    pub fn history(&self) -> Vec<Run> {
        history(&self.dir)
    }
}

/// A new model is used if it does better on one test set (unseen sites,
/// or the newest pages of known sites) and no worse, beyond noise, on the
/// other.
fn accept(r: &Run) -> bool {
    const NOISE: f64 = 0.005;
    let unseen = r.f1_after - r.f1_before;
    let recent = r.recent_after - r.recent_before;
    let has_recent = r.recent_pages > 0;
    (unseen >= MIN_GAIN && (!has_recent || recent >= -NOISE))
        || (has_recent && recent >= MIN_GAIN && unseen >= -NOISE)
}

fn history(dir: &Path) -> Vec<Run> {
    std::fs::read_to_string(dir.join("history.jsonl"))
        .unwrap_or_default()
        .lines()
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect()
}

fn last_run(dir: &Path) -> Option<Run> {
    history(dir).pop()
}

fn hash(s: &str) -> u64 {
    // FNV-1a: stable across runs and builds, unlike the std hasher.
    s.bytes().fold(0xcbf29ce484222325, |h, b| {
        (h ^ u64::from(b)).wrapping_mul(0x100000001b3)
    })
}

fn write_example(path: &Path, ex: &Example) -> std::io::Result<()> {
    use std::io::Write;
    if let Some(d) = path.parent() {
        std::fs::create_dir_all(d)?;
    }
    let tmp = path.with_extension("tmp");
    let mut gz =
        flate2::write::GzEncoder::new(std::fs::File::create(&tmp)?, flate2::Compression::default());
    gz.write_all(serde_json::to_string(ex)?.as_bytes())?;
    gz.finish()?;
    std::fs::rename(tmp, path)
}

fn read_examples(dir: &Path) -> Vec<Example> {
    use std::io::Read;
    let Ok(rd) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut out: Vec<Example> = rd
        .flatten()
        .filter(|e| e.path().to_string_lossy().ends_with(".json.gz"))
        .filter_map(|e| {
            let mut s = String::new();
            flate2::read::GzDecoder::new(std::fs::File::open(e.path()).ok()?)
                .read_to_string(&mut s)
                .ok()?;
            serde_json::from_str(&s).ok()
        })
        .collect();
    out.sort_by(|a, b| a.added.cmp(&b.added).then(a.url.cmp(&b.url)));
    out
}

/// Sites for testing, about a third of the pages, chosen in the order of
/// a hash of their name so a site stays on its side from run to run; the
/// rest for training. With fewer than two sites, pages are split instead.
fn split_by_site(ex: &[Example]) -> (Vec<&Example>, Vec<&Example>) {
    let mut count: std::collections::BTreeMap<&str, usize> = Default::default();
    for e in ex {
        *count.entry(e.site.as_str()).or_default() += 1;
    }
    let mut sites: Vec<(&str, usize)> = count.into_iter().collect();
    sites.sort_by_key(|(s, _)| hash(s));
    let total = ex.len();
    let mut test_sites: Vec<&str> = Vec::new();
    let mut n = 0;
    for (site, c) in &sites {
        if n >= total / 3 {
            break;
        }
        // A site that would leave too little to train on is skipped.
        if n + c <= total / 2 && test_sites.len() + 1 < sites.len() {
            test_sites.push(site);
            n += c;
        }
    }
    let (mut tr, mut te): (Vec<&Example>, Vec<&Example>) = ex
        .iter()
        .partition(|e| !test_sites.contains(&e.site.as_str()));
    if te.is_empty() || tr.is_empty() {
        (tr, te) = ex
            .iter()
            .enumerate()
            .fold((vec![], vec![]), |(mut a, mut b), (i, e)| {
                if i % 3 == 0 {
                    b.push(e)
                } else {
                    a.push(e)
                }
                (a, b)
            });
    }
    te.sort_by(|a, b| a.site.cmp(&b.site));
    (tr, te)
}

/// The share of the text's words in blocks labelled as article text.
fn coverage(page: &PageData, text: &str) -> f64 {
    let total = text.split_whitespace().count().max(1) as f64;
    let found: f64 = page
        .labels
        .iter()
        .zip(&page.weights)
        .filter(|(y, _)| **y >= 0.5)
        .map(|(_, w)| w)
        .sum();
    (found / total).min(1.0)
}

/// The `articleBody` of the page's structured data, if any.
pub fn article_body(html: &str) -> Option<String> {
    let doc = crate::dom::Document::parse(html);
    let mut best: Option<String> = None;
    for v in crate::parsers::get_ld_json_objects(&doc, doc.root()) {
        find_body(&v, &mut best);
    }
    best
}

fn find_body(v: &Value, best: &mut Option<String>) {
    match v {
        Value::Object(m) => {
            if let Some(Value::String(s)) = m.get("articleBody") {
                let s = html_text(s);
                if best.as_ref().is_none_or(|b| s.len() > b.len()) {
                    *best = Some(s);
                }
            }
            for (k, x) in m {
                if k != "articleBody" {
                    find_body(x, best);
                }
            }
        }
        Value::Array(a) => a.iter().for_each(|x| find_body(x, best)),
        _ => {}
    }
}

/// Some sites put HTML in `articleBody`.
fn html_text(s: &str) -> String {
    if !s.contains('<') {
        return s.to_string();
    }
    let doc = crate::dom::Document::parse(s);
    doc.text_nodes(doc.root())
        .join(" ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page(site: &str, i: usize) -> (String, String, String) {
        let words: Vec<String> = (0..40)
            .map(|k| format!("Sentence {k} of story {i} on {site} tells what happened next today."))
            .collect();
        let body = words.join(" ");
        let html = format!(
            r#"<html><head><title>Story {i}</title><script type="application/ld+json">{{"@graph":[{{"@type":"NewsArticle","articleBody":{}}}]}}</script></head>
            <body><nav><a href="/">Home</a> <a href="/world">World</a></nav><article><h1>Story {i}</h1>{}</article>
            <footer>Copyright {site}. All rights reserved. Privacy terms cookies.</footer></body></html>"#,
            serde_json::to_string(&body).unwrap(),
            words
                .chunks(5)
                .map(|c| format!("<p>{}</p>", c.join(" ")))
                .collect::<String>()
        );
        (
            format!("https://www.{site}/news/story-{i}-of-the-day"),
            html,
            body,
        )
    }

    #[test]
    fn the_gate() {
        let r = |a: f64, b: f64, c: f64, d: f64| Run {
            f1_before: a,
            f1_after: b,
            recent_pages: 5,
            recent_before: c,
            recent_after: d,
            ..Default::default()
        };
        assert!(accept(&r(0.80, 0.81, 0.90, 0.90)));
        assert!(accept(&r(0.80, 0.80, 0.90, 0.95)));
        assert!(!accept(&r(0.80, 0.85, 0.90, 0.80)));
        assert!(!accept(&r(0.80, 0.70, 0.90, 0.99)));
        assert!(!accept(&r(0.80, 0.80, 0.90, 0.90)));
    }

    #[test]
    fn finds_article_body() {
        let (_, html, body) = page("alphanews.com", 1);
        assert_eq!(article_body(&html).as_deref(), Some(body.as_str()));
        assert_eq!(article_body("<html><body><p>x</p></body></html>"), None);
        assert_eq!(
            article_body(
                r#"<script type="application/ld+json">{"articleBody":"<p>A <b>b</b></p>"}</script>"#
            )
            .as_deref(),
            Some("A b")
        );
    }

    #[test]
    fn keeps_labels_found_on_the_page_and_trains() {
        let dir = std::env::temp_dir().join(format!("newspaper-learn-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let l = Arc::new(Learner::new(&dir));
        let c = Config::default();
        // Text that is not on the page is not a label.
        let (u, html, _) = page("alphanews.com", 0);
        assert!(!l.add(
            &u,
            &html,
            &"other words here ".repeat(80),
            "articleBody",
            &c
        ));
        let mut n = 0;
        for site in [
            "alphanews.com",
            "betadaily.org",
            "gammatimes.net",
            "deltapost.co.uk",
        ] {
            for i in 0..7 {
                let (u, html, _) = page(site, i);
                let mut a = Article::with_config(&u, c.clone()).unwrap();
                a.download_html(&html);
                n += usize::from(l.collect(&a, &c));
            }
        }
        assert_eq!(n, 28);
        assert_eq!(l.examples().len(), 28);
        assert!(l.due());
        let (run, _) = l.train(&c).unwrap();
        assert_eq!(run.examples, 28);
        assert!(run.test_pages > 0 && run.train_pages > 0, "{run:?}");
        assert!(run.f1_after > 0.5, "{run:?}");
        assert!(!l.due());
        assert_eq!(l.history().len(), 1);
        // A large set waits for a quarter more pages, not a dozen.
        l.count.store(1000, Ordering::Relaxed);
        l.new.store(200, Ordering::Relaxed);
        assert!(!l.due());
        l.new.store(250, Ordering::Relaxed);
        assert!(l.due());
        l.new.store(0, Ordering::Relaxed);
        let st = l.status();
        assert_eq!((st.examples, st.sites), (28, 4));
        l.reset().unwrap();
        assert_eq!(l.status().model, "shipped");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
