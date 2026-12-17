//! The service-wide URL frontier: one pool of downloads for every crawl
//! and feed read. Each fetcher takes the highest-priority URL of any site
//! with a free request slot (`[http] max_per_site`), so many sites are
//! downloaded at once and no busy site holds the others up.
//!
//! Crawls and feed reads still find and rank their links; they hand them
//! here and wait for their own batch. Without an installed frontier
//! (tests, the library, the CLI) downloads run where they are asked for.

use std::collections::{BinaryHeap, HashMap};
use std::sync::mpsc;
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::Duration;

use crate::config::Config;
use crate::network::{self, FetchRequest, FetchResponse};
use crate::urls;

/// Priority of a link whose title names a watched term.
pub const WATCHED: i64 = 1_000_000;
/// Priority of the pages a crawl reads to find links: home, sections,
/// feeds, sitemaps. They gate whole batches of articles.
pub const DISCOVERY: i64 = 500_000;
/// Priority added to the links of a site whose last crawl found watched
/// articles.
pub const PRODUCTIVE: i64 = 100_000;
/// Priority added to a feed's new items: fresh by definition.
pub const FEED_ITEM: i64 = 50_000;
/// Most priority added for being new: a link published just now gets all
/// of it, one a day old half, two days or older none. Real-time news goes
/// before the productive sites' older links.
pub const REALTIME: i64 = 200_000;
/// Hours over which `REALTIME` falls to nothing.
const REALTIME_HOURS: f64 = 48.0;
/// Pages one asker's fetchers may have waiting for it.
const REPLY_BUFFER: usize = 8;

/// The priority a link gets for having been published `age` ago.
pub fn freshness(age: chrono::Duration) -> i64 {
    let h = age.num_seconds().max(0) as f64 / 3600.0;
    (REALTIME as f64 * (1.0 - h / REALTIME_HOURS)).max(0.0) as i64
}

struct Job {
    url: String,
    site: String,
    /// The URL's host, for its politeness limit.
    host: String,
    priority: i64,
    seq: u64,
    /// When it was queued: its time waiting is traced.
    queued: std::time::SystemTime,
    config: Arc<Config>,
    index: usize,
    reply: mpsc::SyncSender<(usize, Option<FetchResponse>)>,
}

impl PartialEq for Job {
    fn eq(&self, o: &Self) -> bool {
        self.seq == o.seq
    }
}
impl Eq for Job {}
impl PartialOrd for Job {
    fn partial_cmp(&self, o: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(o))
    }
}
impl Ord for Job {
    /// Higher priority first, then the oldest.
    fn cmp(&self, o: &Self) -> std::cmp::Ordering {
        (self.priority, std::cmp::Reverse(self.seq)).cmp(&(o.priority, std::cmp::Reverse(o.seq)))
    }
}

/// The queued downloads: one heap per site, and a heap of sites by their
/// best job, so a pick looks at the best sites only, never at every job
/// (the old scan parsed each queued URL and took two locks per job, under
/// the queue's lock, on every pick).
#[derive(Default)]
struct Queue {
    sites: HashMap<String, BinaryHeap<Job>>,
    /// (priority, -seq, site) of each site's best job when it was queued;
    /// entries that no longer match the site's best are skipped.
    ready: BinaryHeap<(i64, std::cmp::Reverse<u64>, String)>,
    seq: u64,
    len: usize,
}

impl Queue {
    fn push(&mut self, job: Job) {
        let key = (job.priority, std::cmp::Reverse(job.seq), job.site.clone());
        let heap = self.sites.entry(job.site.clone()).or_default();
        let better = heap.peek().is_none_or(|b| job > *b);
        heap.push(job);
        self.len += 1;
        if better {
            self.ready.push(key);
        }
    }

    /// Whether the entry still names its site's best job.
    fn current(&self, e: &(i64, std::cmp::Reverse<u64>, String)) -> bool {
        self.sites
            .get(&e.2)
            .and_then(|h| h.peek())
            .is_some_and(|j| j.seq == e.1.0)
    }

    fn pop_site(&mut self, site: &str) -> Option<Job> {
        let heap = self.sites.get_mut(site)?;
        let job = heap.pop()?;
        self.len -= 1;
        match heap.peek() {
            Some(n) => {
                let key = (n.priority, std::cmp::Reverse(n.seq), site.to_string());
                self.ready.push(key);
            }
            None => {
                self.sites.remove(site);
            }
        }
        Some(job)
    }

    /// The best job of a site with a free slot (or paused: its links are
    /// answered at once with the pause, so the crawl that asked is not
    /// held up).
    fn pick(&mut self) -> Option<Job> {
        let mut full = Vec::new();
        let mut found = None;
        while let Some(e) = self.ready.pop() {
            if !self.current(&e) {
                continue;
            }
            let site = e.2.clone();
            let open = |q: &Queue| {
                let j = q.sites[&site].peek().expect("current");
                let max = network::hosts::limit(&j.host, j.config.max_per_site);
                network::hosts::paused(&site)
                    || max == 0
                    || network::hosts::open_requests(&site) < max
            };
            if open(self) {
                found = self.pop_site(&site);
                break;
            }
            full.push(e);
        }
        self.ready.extend(full);
        found
    }
}

/// Downloads waiting, and the fetchers that take them.
pub struct Frontier {
    queue: Mutex<Queue>,
    added: Condvar,
}

static GLOBAL: OnceLock<Arc<Frontier>> = OnceLock::new();

/// Starts the frontier with `fetchers` download threads, once per
/// process; 0 leaves downloads where they are asked for.
pub fn install(fetchers: usize) {
    if fetchers == 0 || GLOBAL.get().is_some() {
        return;
    }
    let f = Arc::new(Frontier::new());
    if GLOBAL.set(Arc::clone(&f)).is_err() {
        return;
    }
    // Enough threads for the load share's growth; those past the share
    // wait ([`crate::load::gate`]).
    for i in 0..crate::load::most(fetchers) {
        let f = Arc::clone(&f);
        std::thread::Builder::new()
            .name(format!("fetch-{i}"))
            .spawn(move || f.run(i, fetchers))
            .expect("fetch thread");
    }
    log::info!("URL frontier: {fetchers} fetchers");
}

/// The installed frontier, if any.
pub fn global() -> Option<&'static Arc<Frontier>> {
    GLOBAL.get()
}

/// The registrable domain of a URL, for its site's slots.
fn site_of(url: &str) -> String {
    urls::get_domain(url)
}

impl Default for Frontier {
    fn default() -> Self {
        Self::new()
    }
}

impl Frontier {
    pub fn new() -> Self {
        Frontier {
            queue: Mutex::new(Queue::default()),
            added: Condvar::new(),
        }
    }

    /// Downloads waiting now.
    pub fn len(&self) -> usize {
        self.queue.lock().unwrap_or_else(|e| e.into_inner()).len
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Queues `urls`, each with its priority (higher first), and waits for
    /// all of them; answers come back in the order asked.
    pub fn fetch_all(&self, urls: &[(String, i64)], config: &Config) -> Vec<Option<FetchResponse>> {
        let mut out: Vec<Option<FetchResponse>> = (0..urls.len()).map(|_| None).collect();
        self.fetch_each(urls, config, |i, r| out[i] = r);
        out
    }

    /// [`Frontier::fetch_all`], handing each response to `each` (with its
    /// index in `urls`) as soon as it comes, in the order they come.
    pub fn fetch_each(
        &self,
        urls: &[(String, i64)],
        config: &Config,
        mut each: impl FnMut(usize, Option<FetchResponse>),
    ) {
        // Bounded: a fetcher whose asker is not taking its pages (its
        // parsing has fallen behind) waits with one page instead of
        // downloading more into memory.
        let (tx, rx) = mpsc::sync_channel(REPLY_BUFFER);
        let config = Arc::new(config.clone());
        {
            let mut q = self.queue.lock().unwrap_or_else(|e| e.into_inner());
            for (index, (url, priority)) in urls.iter().enumerate() {
                q.seq += 1;
                let seq = q.seq;
                q.push(Job {
                    site: site_of(url),
                    host: url::Url::parse(url)
                        .ok()
                        .and_then(|u| u.host_str().map(str::to_string))
                        .unwrap_or_default(),
                    url: url.clone(),
                    priority: *priority,
                    seq,
                    queued: std::time::SystemTime::now(),
                    config: Arc::clone(&config),
                    index,
                    reply: tx.clone(),
                });
            }
        }
        drop(tx);
        self.added.notify_all();
        for (i, r) in rx {
            each(i, r);
        }
    }

    /// The best job whose site has a free slot: highest priority, then
    /// the oldest.
    fn take(&self) -> Job {
        let mut q = self.queue.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            if let Some(job) = q.pick() {
                return job;
            }
            // Nothing queued, or every queued site is busy: wait for new
            // work or a slot to free up.
            q = self
                .added
                .wait_timeout(q, Duration::from_millis(50))
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
    }

    fn run(&self, index: usize, fetchers: usize) {
        loop {
            crate::load::net_gate(index, fetchers);
            let job = self.take();
            if self.queue.lock().unwrap_or_else(|e| e.into_inner()).len > fetchers {
                crate::load::waiting();
            }
            crate::spans::span(
                &job.url,
                "queue_wait",
                job.queued,
                std::time::SystemTime::now(),
                &[],
            );
            let r = match network::fetch(&FetchRequest::get(&job.url), &job.config) {
                Ok(r) => Some(r),
                Err(e) => {
                    log::warn!("download error {e} on URL: {}", job.url);
                    None
                }
            };
            crate::metrics::incr("frontier.fetched");
            // The asker may have gone; nothing to do then.
            let _ = job.reply.send((job.index, r));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::network::{FetchResponse, Fetcher};

    #[test]
    fn the_best_link_of_a_free_site_goes_first() {
        let f = Frontier::new();
        let mut c = Config::default();
        c.max_per_site = 1;
        let tx = mpsc::sync_channel(64).0;
        let job = |url: &str, priority, seq| Job {
            url: url.into(),
            site: site_of(url),
            host: site_of(url),
            priority,
            seq,
            queued: std::time::SystemTime::now(),
            config: Arc::new(c.clone()),
            index: 0,
            reply: tx.clone(),
        };
        {
            let mut q = f.queue.lock().unwrap();
            q.push(job("https://busy.example/a", 10, 1));
            q.push(job("https://calm.example/b", 5, 2));
            q.push(job("https://calm.example/c", 5, 3));
            q.push(job("https://calm.example/d", 7, 4));
        }
        assert_eq!(f.take().url, "https://busy.example/a");
        // busy.example's one slot is taken: its site is passed over.
        let _slot = network::hosts::slot("busy.example", 1);
        f.queue
            .lock()
            .unwrap()
            .push(job("https://busy.example/e", 99, 5));
        assert_eq!(f.take().url, "https://calm.example/d");
        // Same priority: the oldest first.
        assert_eq!(f.take().url, "https://calm.example/b");
        assert_eq!(f.len(), 2);
    }

    #[test]
    fn picks_stay_cheap_with_thousands_of_sites() {
        let f = Frontier::new();
        let c = Arc::new(Config::default());
        let tx = mpsc::sync_channel(64).0;
        {
            let mut q = f.queue.lock().unwrap();
            for i in 0..20_000u64 {
                let url = format!("https://site{}.example/a{i}", i % 4000);
                q.seq += 1;
                let seq = q.seq;
                q.push(Job {
                    site: site_of(&url),
                    host: site_of(&url),
                    url,
                    priority: (i % 97) as i64,
                    seq,
                    queued: std::time::SystemTime::now(),
                    config: Arc::clone(&c),
                    index: 0,
                    reply: tx.clone(),
                });
            }
        }
        let start = std::time::Instant::now();
        let mut last = i64::MAX;
        for _ in 0..2000 {
            let j = f.take();
            assert!(j.priority <= last, "best first");
            last = j.priority;
        }
        assert_eq!(f.len(), 18_000);
        assert!(
            start.elapsed() < Duration::from_secs(2),
            "{:?}",
            start.elapsed()
        );
    }

    #[test]
    fn newer_links_get_more() {
        let h = chrono::Duration::hours;
        assert_eq!(freshness(h(0)), REALTIME);
        assert_eq!(freshness(h(24)), REALTIME / 2);
        assert_eq!(freshness(h(48)), 0);
        assert_eq!(freshness(h(500)), 0);
        assert!(freshness(h(1)) > freshness(h(2)));
    }

    #[derive(Debug)]
    struct Echo;
    impl Fetcher for Echo {
        fn fetch(&self, req: &FetchRequest, _: &Config) -> crate::Result<FetchResponse> {
            Ok(FetchResponse {
                url: req.url.clone(),
                status: 200,
                ..Default::default()
            })
        }
    }

    #[test]
    fn answers_come_back_in_the_order_asked() {
        let f = Arc::new(Frontier::new());
        for _ in 0..3 {
            let f = Arc::clone(&f);
            std::thread::spawn(move || f.run(0, 3));
        }
        let mut c = Config::default();
        c.fetcher = Some(Arc::new(Echo));
        let urls: Vec<(String, i64)> = (0..20)
            .map(|i| (format!("https://s{}.example/{i}", i % 4), i % 3))
            .collect();
        let got = f.fetch_all(&urls, &c);
        for ((u, _), r) in urls.iter().zip(&got) {
            assert_eq!(&r.as_ref().unwrap().url, u);
        }
    }
}
