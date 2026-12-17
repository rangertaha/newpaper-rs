//! A crawl's articles on [`crate::flow`]: each page goes from the frontier
//! to `parse` (extract, validate, drop duplicates), `enrich` (entities,
//! topics, watch rules: CPU) and `store` (rows written in batches, one
//! transaction each) as soon as it arrives, instead of every page
//! of the crawl downloading before any is parsed, and every one parsing
//! before any is stored. A crawl waits only for its own items.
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
/// Nodes doing CPU work, one replica each at least: parse and enrich.
const CPU_NODES: usize = 2;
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
}

impl Ctx {
    pub(crate) fn new(site: &str) -> Arc<Self> {
        Arc::new(Ctx {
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
    /// What `enrich` worked out for `store`: the writes to make once the
    /// row is stored, and the watch rules matched.
    checked: Mutex<Option<(Option<crate::insight::Enrichment>, Vec<String>)>>,
    url: String,
    ctx: Arc<Ctx>,
}

impl Drop for Work {
    /// Kept, dropped as invalid, or lost to a panic: the crawl has one
    /// item fewer to wait for.
    fn drop(&mut self) {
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
            checked: Mutex::new(None),
            ctx: Arc::clone(ctx),
        }))
    }
}

impl Traced for Item {
    fn trace_key(&self) -> Option<&str> {
        Some(&self.0.url)
    }
}

/// The crawl's graph, parse → enrich → store, with its supervisor.
pub(crate) fn build(d: Weak<Daemon>) -> Arc<Graph<Item>> {
    let cores = std::thread::available_parallelism().map_or(1, usize::from);
    let g = Arc::new(Graph::new());
    g.node(
        "parse",
        Bounds {
            min: 1,
            max: (cores * 2).max(2),
            queue: PARSE_QUEUE,
        },
        |it: Item, emit: &mut dyn FnMut(Item)| {
            if parse(&it) {
                emit(it);
            }
        },
    )
    .node(
        "enrich",
        Bounds {
            min: 1,
            max: (cores * 2).max(2),
            queue: KEEP_QUEUE,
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
    )
    .batch_node(
        "store",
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
    )
    .edge("parse", "enrich")
    .edge("enrich", "store");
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
            }
        });
    if let Err(e) = started {
        log::warn!("no flow supervisor ({e}): nodes keep their first replicas");
    }
    g
}

/// Extracts the article and checks it: true to keep it.
fn parse(it: &Item) -> bool {
    let w = &it.0;
    let mut slot = lock(&w.article);
    let Some(a) = slot.as_mut() else {
        return false;
    };
    {
        let _t = crate::spans::Timer::new(&a.url, "extract");
        if let Err(e) = a.parse() {
            log::debug!("parse failed for {}: {e}", a.url);
        }
    }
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
