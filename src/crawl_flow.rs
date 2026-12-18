//! A crawl's articles on [`crate::flow`]: each page goes from the frontier
//! through
//!
//! - `dom`: the page parsed once;
//! - `meta`: the pipeline's steps before `body` (site rules, title,
//!   authors, metadata, publish date);
//! - `gate`: pages that are not articles (section and listing pages) are
//!   dropped here, before the costly body work;
//! - `body`: the rest of the pipeline (body, media, text, block model,
//!   field rules, cleanup, classify); the tree is let go after it;
//! - `check`: validation and duplicates;
//! - `enrich`: entities, topics, watch rules (CPU);
//! - `store`: rows written in batches, one transaction each;
//!
//! as soon as it arrives, instead of every page of the crawl downloading
//! before any is parsed, and every one parsing before any is stored. A
//! crawl waits only for its own items.
//!
//! Each node's replicas are set by the supervisor from what it measures,
//! within the CPU share of [`crate::load`]; every node reports its metrics
//! and a span per article.

use std::collections::HashSet;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, Weak};
use std::time::{Duration, Instant};

use super::{CrawlResult, Daemon, lock};
use crate::Article;
use crate::db::Store;
use crate::flow::{Batched, Bounds, Graph, Traced};
use crate::metrics;

/// Articles waiting to be parsed, at most: each holds its page.
const PARSE_QUEUE: usize = 256;
/// Articles waiting to be enriched or stored, at most.
const KEEP_QUEUE: usize = 256;
/// Storing replicas: one, since they share one database connection;
/// it stores what is waiting in batches instead.
const STORE_REPLICAS: usize = 1;
/// Articles stored in one transaction, at most.
const STORE_BATCH: usize = 32;
/// How often the supervisor looks.
const SUPERVISE: Duration = Duration::from_secs(1);
/// Nodes doing CPU work, one replica each at least: parse, the extract
/// steps with the listing filter and finish, validate and enrich.
const CPU_NODES: usize = EXTRACT_STEPS.len() + 5;
/// The longest a crawl waits for its articles.
pub(crate) const CRAWL_WAIT: Duration = Duration::from_secs(900);

/// What the items of one crawl share: its site, the duplicates it saw,
/// its counts and result, and how many of its items are still on the way.
pub(crate) struct Ctx {
    site: String,
    seen: Mutex<HashSet<String>>,
    pub(crate) kept: AtomicU64,
    pub(crate) result: Mutex<CrawlResult>,
    /// Feeds the kept pages link: (feed, page).
    pub(crate) linked: Mutex<Vec<(String, String)>>,
    left: Mutex<usize>,
    done: Condvar,
    /// The graph's edges, to learn from each item's outcome.
    weights: Arc<crate::flow::Weights>,
}

impl Ctx {
    pub(crate) fn new(site: &str, weights: Arc<crate::flow::Weights>) -> Arc<Self> {
        Arc::new(Ctx {
            weights,
            site: site.to_string(),
            seen: Mutex::new(HashSet::new()),
            kept: AtomicU64::new(0),
            result: Mutex::new(CrawlResult::default()),
            linked: Mutex::new(Vec::new()),
            left: Mutex::new(0),
            done: Condvar::new(),
        })
    }

    /// Waits until every item of the crawl has left the graph; false if
    /// some were still on their way after `wait`.
    pub(crate) fn wait(&self, wait: Duration) -> bool {
        let deadline = Instant::now() + wait;
        let mut n = lock(&self.left);
        while *n > 0 {
            let now = Instant::now();
            if now >= deadline {
                return false;
            }
            n = self
                .done
                .wait_timeout(n, deadline - now)
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
        true
    }
}

/// One article on its way, and its crawl.
pub(crate) struct Work {
    article: Mutex<Option<Article>>,
    /// The parsed page between `dom` and `body`.
    state: Mutex<Option<crate::pipeline::ParseState>>,
    /// What `enrich` worked out for `store`: the writes to make once the
    /// row is stored, and the watch rules matched.
    checked: Mutex<Option<(Option<crate::insight::Enrichment>, Vec<String>)>>,
    url: String,
    ctx: Arc<Ctx>,
    /// The edges it crossed, its outcome (none: rejected or lost, 0), and
    /// whether an edge held it back (then nothing is learned from it).
    path: Mutex<Vec<crate::flow::Hit>>,
    outcome: Mutex<Option<f32>>,
    /// The pipeline step to run next.
    next_step: Mutex<usize>,
    held: std::sync::atomic::AtomicBool,
}

/// Outcomes: a stored article naming entities, one naming none, a page
/// whose text was another's, and a page rejected (or lost).
const STORED_WITH_ENTITIES: f32 = 1.0;
const STORED: f32 = 0.7;
const DUPLICATE: f32 = 0.2;

impl Drop for Work {
    /// Kept, dropped as invalid, or lost to a panic: the crawl has one
    /// item fewer to wait for, and its edges learn from how it ended.
    fn drop(&mut self) {
        let path = std::mem::take(&mut *lock(&self.path));
        if !path.is_empty() && !self.held.load(Ordering::Relaxed) {
            let y = lock(&self.outcome).unwrap_or(0.0);
            let loss = self.ctx.weights.backprop(&path, y);
            let _ = loss;
            metrics::incr("flow.outcomes");
        }
        let mut n = lock(&self.ctx.left);
        *n = n.saturating_sub(1);
        if *n == 0 {
            self.ctx.done.notify_all();
        }
    }
}

/// What flows between the nodes.
#[derive(Clone)]
pub(crate) struct Item(Arc<Work>);

impl Item {
    pub(crate) fn new(a: Article, ctx: &Arc<Ctx>) -> Self {
        *lock(&ctx.left) += 1;
        Item(Arc::new(Work {
            url: a.url.clone(),
            article: Mutex::new(Some(a)),
            state: Mutex::new(None),
            checked: Mutex::new(None),
            ctx: Arc::clone(ctx),
            path: Mutex::new(Vec::new()),
            outcome: Mutex::new(None),
            next_step: Mutex::new(0),
            held: std::sync::atomic::AtomicBool::new(false),
        }))
    }
}

impl Traced for Item {
    fn trace_key(&self) -> Option<&str> {
        Some(&self.0.url)
    }

    fn features(&self) -> Vec<f32> {
        let mut f = url_features(&self.0.url).to_vec();
        let a = lock(&self.0.article);
        let (title, authors, dated, words) = a.as_ref().map_or((0.0, 0.0, 0.0, 0.0), |a| {
            (
                f32::from(!a.title.trim().is_empty()),
                f32::from(!a.authors.is_empty()),
                f32::from(a.publish_date.is_some()),
                (a.text.split_whitespace().count() as f32 / 1000.0).min(1.0),
            )
        });
        f.extend([title, authors, dated, words]);
        f
    }

    fn crossed(&self, hit: crate::flow::Hit) {
        lock(&self.0.path).push(hit);
    }

    fn held_back(&self) {
        self.0.held.store(true, Ordering::Relaxed);
    }

    fn weight(&self) -> f32 {
        lock(&self.0.path).last().map_or(0.5, |h| h.p)
    }
}

/// What a page's address says, each 0..1: path depth, a date in it, the
/// longest slug (in words), and a long number (an article id).
pub(crate) fn url_features(url: &str) -> [f32; 4] {
    let path = url
        .split_once("://")
        .map_or(url, |(_, r)| r)
        .split_once('/')
        .map_or("", |(_, p)| p);
    let path = path.split(['?', '#']).next().unwrap_or("");
    let segs: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
    let dated = segs.windows(2).any(|w| {
        w[0].len() == 4
            && w[0].starts_with("20")
            && w[0].bytes().all(|b| b.is_ascii_digit())
            && w[1].bytes().all(|b| b.is_ascii_digit())
    });
    let slug = segs
        .iter()
        .map(|s| {
            s.split(['-', '_'])
                .filter(|w| w.chars().any(char::is_alphabetic))
                .count()
        })
        .max()
        .unwrap_or(0);
    let id = segs.iter().any(|s| {
        let mut run = 0;
        let mut best = 0;
        for b in s.bytes() {
            run = if b.is_ascii_digit() { run + 1 } else { 0 };
            best = best.max(run);
        }
        best >= 5
    });
    [
        (segs.len() as f32 / 5.0).min(1.0),
        f32::from(dated),
        (slug as f32 / 8.0).min(1.0),
        f32::from(id),
    ]
}

/// The crawl's graph, parse → enrich → store, with its supervisor.
pub(crate) fn build(d: Weak<Daemon>) -> Arc<Graph<Item>> {
    let cores = std::thread::available_parallelism().map_or(1, usize::from);
    let g = Arc::new(Graph::new());
    let cpu = Bounds {
        min: 1,
        max: (cores * 2).max(2),
        queue: PARSE_QUEUE,
    };
    let filter = |f: fn(&Item) -> bool| {
        move |it: Item, emit: &mut dyn FnMut(Item)| {
            if f(&it) {
                emit(it);
            }
        }
    };
    // collect: the page's tree.
    g.node("collect/parse", cpu, filter(dom));
    // extract: one node per step of the pipeline, a filter before the body.
    let mut path = vec!["collect/parse".to_string()];
    for name in EXTRACT_STEPS {
        if *name == "body" {
            g.node("extract/listing", cpu, filter(gate));
            path.push("extract/listing".into());
        }
        let node = format!("extract/{name}");
        g.node(&node, cpu, step(name));
        path.push(node);
    }
    g.node("extract/finish", cpu, filter(finish));
    path.push("extract/finish".into());
    // keep: valid, not seen before.
    g.node("keep/validate", cpu, filter(check));
    path.push("keep/validate".into());
    // understand: topics, entities, publisher, watch rules.
    g.node(
        "understand/enrich",
        Bounds {
            queue: KEEP_QUEUE,
            ..cpu
        },
        {
            let d = d.clone();
            move |it: Item, emit: &mut dyn FnMut(Item)| {
                if let Some(d) = d.upgrade()
                    && d.enrich_item(&it)
                {
                    emit(it);
                }
            }
        },
    );
    path.push("understand/enrich".into());
    // keep: written in batches.
    g.batch_node(
        "keep/store",
        Bounds {
            min: STORE_REPLICAS,
            max: STORE_REPLICAS,
            queue: KEEP_QUEUE,
        },
        STORE_BATCH,
        Batched(move |items: Vec<Item>, _: &mut dyn FnMut(Item)| {
            if let Some(d) = d.upgrade() {
                d.store_items(&items);
            }
        }),
    );
    path.push("keep/store".into());
    for w in path.windows(2) {
        g.edge(&w[0], &w[1]);
    }
    let w = Arc::downgrade(&g);
    let started = std::thread::Builder::new()
        .name("flow-supervisor".into())
        .spawn(move || {
            loop {
                std::thread::sleep(SUPERVISE);
                let Some(g) = w.upgrade() else { break };
                // Parsing and enriching are CPU work: past their one
                // replica each, they share the machine's CPU share, but
                // never less than half the cores. On a busy machine the
                // share falls to its floor (the fetchers' CPU counts as
                // ours), and three replicas for three nodes left parsing
                // at one with 256 pages waiting while downloads went on.
                // Storing gets its own on top.
                let extra = crate::load::slots(cores).max(cores.div_ceil(2));
                g.supervise(CPU_NODES + extra + STORE_REPLICAS);
                g.compress();
                g.weights().export();
            }
        });
    if let Err(e) = started {
        log::warn!("no flow supervisor ({e}): nodes keep their first replicas");
    }
    g
}

/// Parses the page once.
fn dom(it: &Item) -> bool {
    let w = &it.0;
    let mut slot = lock(&w.article);
    let Some(a) = slot.as_mut() else {
        return false;
    };
    let _t = crate::spans::Timer::new(&a.url, "dom");
    match a.begin_parse() {
        Ok(state) => {
            *lock(&w.state) = Some(state);
            true
        }
        Err(e) => {
            log::debug!("parse failed for {}: {e}", a.url);
            crate::spans::finish(&a.url, "rejected");
            false
        }
    }
}

/// The pipeline's steps, each a node of the `extract` group (the steps a
/// site's pipeline adds are run by the node of the next step, or by
/// `extract/finish`).
pub(crate) const EXTRACT_STEPS: &[&str] = &[
    "site_rules",
    "title",
    "authors",
    "metadata",
    "publish_date",
    "body",
    "videos",
    "images",
    "text",
    "block_model",
    "field_rules",
    "cleanup",
    "classify",
];

/// A node that runs one step of the article's pipeline (and any step
/// before it not yet run).
fn step(name: &'static str) -> impl Fn(Item, &mut dyn FnMut(Item)) + Send + Sync {
    move |it: Item, emit: &mut dyn FnMut(Item)| {
        if run_to(&it, Some(name)) {
            emit(it);
        }
    }
}

/// Runs the article's pipeline from where it stopped up to and including
/// step `upto` (to the end for `None`): false when the item has nothing
/// left to work on.
fn run_to(it: &Item, upto: Option<&'static str>) -> bool {
    let w = &it.0;
    let mut slot = lock(&w.article);
    let Some(a) = slot.as_mut() else {
        return false;
    };
    let mut st = lock(&w.state);
    let Some(state) = st.as_mut() else {
        return false;
    };
    let mut next = lock(&w.next_step);
    let end = match upto {
        Some(name) => match a.pipeline().position(name) {
            Some(i) => i + 1,
            // The site's pipeline has no such step.
            None => return true,
        },
        None => a.pipeline().names().len(),
    };
    if end > *next {
        let _t = crate::spans::Timer::new(&a.url, upto.unwrap_or("finish"));
        a.run_steps(state, *next..end);
        *next = end;
    }
    true
}

/// Runs what is left of the pipeline, ends the parse and frees the tree.
fn finish(it: &Item) -> bool {
    if !run_to(it, None) {
        return false;
    }
    let w = &it.0;
    let mut slot = lock(&w.article);
    let Some(a) = slot.as_mut() else {
        return false;
    };
    let Some(state) = lock(&w.state).take() else {
        return false;
    };
    a.finish_parse(state);
    a.release_doc();
    true
}

/// Drops pages that are not articles before the body work: true to go on.
fn gate(it: &Item) -> bool {
    let w = &it.0;
    let slot = lock(&w.article);
    let Some(a) = slot.as_ref() else {
        return false;
    };
    let st = lock(&w.state);
    let og = st
        .as_ref()
        .and_then(|s| s.metadata.as_ref())
        .map(|m| m.og_type.as_str())
        .unwrap_or("");
    match listing_page(&a.url, og, a.publish_date.is_some()) {
        Some(why) => {
            metrics::incr(&format!("gate.rejected{{reason=\"{why}\"}}"));
            crate::spans::finish(&a.url, "not_an_article");
            if let Some(from) = a.discovered_from.as_deref() {
                a.config
                    .profiles
                    .record_link(&w.ctx.site, from, &a.url, false);
            }
            false
        }
        None => {
            metrics::incr("gate.passed");
            true
        }
    }
}

/// Why a page is a section or listing page, not an article; `None` if it
/// may be an article. Only clear cases: a dated page, or one the page
/// calls an article, always goes on.
pub(crate) fn listing_page(url: &str, og_type: &str, dated: bool) -> Option<&'static str> {
    if dated || og_type.eq_ignore_ascii_case("article") {
        return None;
    }
    let path = url::Url::parse(url).ok()?.path().to_ascii_lowercase();
    let segs: Vec<&str> = path
        .split('/')
        .filter(|s| !s.is_empty() && *s != "index.php" && *s != "index.html")
        .collect();
    // A slug: words joined by hyphens or underscores, three or more.
    let slug = segs
        .iter()
        .any(|s| s.split(['-', '_']).filter(|w| !w.is_empty()).count() >= 3);
    // A long number (an article id) also names one page.
    let id = segs
        .iter()
        .any(|s| s.chars().filter(char::is_ascii_digit).count() >= 5);
    if segs.is_empty() {
        Some("home")
    } else if !slug && !id && segs.len() <= 2 {
        Some("section")
    } else {
        None
    }
}

/// Validates the article and drops duplicates: true to keep it.
fn check(it: &Item) -> bool {
    let w = &it.0;
    let mut slot = lock(&w.article);
    let Some(a) = slot.as_mut() else {
        return false;
    };
    let valid = a.is_parsed && a.is_valid_body().unwrap_or(false);
    if let Some(from) = a.discovered_from.clone() {
        a.config
            .profiles
            .record_link(&w.ctx.site, &from, &a.url, valid);
    }
    if !valid {
        crate::spans::finish(&a.url, "rejected");
        return false;
    }
    if !lock(&w.ctx.seen).insert(crate::source::Source::fingerprint(a)) {
        *lock(&w.outcome) = Some(DUPLICATE);
        metrics::incr("source.duplicate_content");
        crate::spans::finish(&a.url, "duplicate");
        return false;
    }
    w.ctx.kept.fetch_add(1, Ordering::Relaxed);
    true
}

impl Daemon {
    /// Enriches a parsed article of a crawl and checks it against the
    /// watch rules; true to store it.
    fn enrich_item(&self, it: &Item) -> bool {
        let w = &it.0;
        let mut slot = lock(&w.article);
        let Some(a) = slot.as_mut() else {
            return false;
        };
        {
            let mut linked = lock(&w.ctx.linked);
            for u in crate::feeds::linked_feeds(&a.html, &a.url) {
                // An article's own feed (of its comments) is not news.
                if !u.starts_with(a.url.trim_end_matches('/')) {
                    linked.push((u, a.url.clone()));
                }
            }
        }
        let learner = self.learner();
        let watch = self.watch();
        let checked = self.check_one(&w.ctx.site, a, learner.as_deref(), &watch);
        *lock(&w.checked) = Some(checked);
        true
    }

    /// Stores a batch of enriched articles in one transaction and adds
    /// each to its crawl's result.
    fn store_items(&self, items: &[Item]) {
        let mut slots: Vec<_> = items.iter().map(|it| lock(&it.0.article)).collect();
        let present: Vec<usize> = (0..slots.len()).filter(|&i| slots[i].is_some()).collect();
        let saved = {
            let refs: Vec<&Article> = present.iter().filter_map(|&i| slots[i].as_ref()).collect();
            let _t = metrics::Timer::new("daemon.store_batch");
            metrics::add("daemon.store_batched", refs.len() as u64);
            self.store.save_rows(&refs)
        };
        for (i, saved) in present.into_iter().zip(saved) {
            let w = &items[i].0;
            let Some(a) = slots[i].take() else { continue };
            let (prepared, rules) = lock(&w.checked).take().unwrap_or_default();
            let named = prepared.as_ref().is_some_and(|e| !e.entities.is_empty());
            *lock(&w.outcome) = Some(if named { STORED_WITH_ENTITIES } else { STORED });
            let mut r = CrawlResult::default();
            self.record_saved(&a, saved, prepared, rules, &mut r);
            let mut all = lock(&w.ctx.result);
            all.new += r.new;
            all.errors += r.errors;
            all.titles.append(&mut r.titles);
            all.hits.append(&mut r.hits);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::listing_page;

    #[test]
    fn section_and_listing_pages_are_stopped_at_the_gate() {
        // From the quality check: a section page saved as an article.
        assert_eq!(
            listing_page("https://ainsworthnews.com/index.php/news", "website", false),
            Some("section")
        );
        assert_eq!(listing_page("https://a.example/", "", false), Some("home"));
        assert_eq!(
            listing_page("https://a.example/sports/local", "", false),
            Some("section")
        );
        // Articles go on: a slug, an id, a date, or the page says so.
        assert_eq!(
            listing_page("https://a.example/news/council-votes-on-budget", "", false),
            None
        );
        assert_eq!(
            listing_page("https://a.example/story/1234567", "", false),
            None
        );
        assert_eq!(listing_page("https://a.example/news", "", true), None);
        assert_eq!(
            listing_page("https://a.example/news", "article", false),
            None
        );
    }
}
