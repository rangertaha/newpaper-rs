//! The server's control graph: what used to be its loops and thread pools,
//! as nodes on the kernel ([`crate::flow`]), in groups:
//!
//! - `discover`: sources that find work on a timer: sites due for a crawl
//!   (`discover/schedule`), sites to probe (`discover/probe`), feeds due
//!   for a read (`discover/feeds`);
//! - `collect`: the workers that do it: `collect/crawl` (each crawl
//!   streams its pages through the crawl graph), `collect/probe`,
//!   `collect/feed`;
//! - `learn`: `learn/tick` and `learn/rules` (learn, compress, promote);
//! - `enrich`: `enrich/due`, entities to look up, and `enrich/profile`;
//! - `maintain`: `maintain/tick` with `maintain/expire` and
//!   `maintain/stories`.
//!
//! Workers' replicas follow the load governor ([`crate::load`]) through
//! [`Graph::limit`]; the supervisor scales them within it.

use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use super::Daemon;
use crate::flow::{Bounds, Graph, Traced};

/// What flows in the control graph.
#[derive(Clone, Debug)]
pub(crate) enum Task {
    Tick,
    Crawl(String),
    Probe,
    Feed(Box<crate::db::Feed>),
    Profile(Box<crate::db::Entity>),
}

impl Traced for Task {}

/// How often the timers look for work.
const SCHEDULE_EVERY: Duration = Duration::from_secs(1);
const FEEDS_EVERY: Duration = Duration::from_secs(15);
const LEARN_EVERY: Duration = Duration::from_secs(600);
const MAINTAIN_EVERY: Duration = Duration::from_secs(600);
const ENTITY_REPAIR_EVERY: Duration = Duration::from_secs(180);
/// A second between Wikidata lookups.
const LOOKUP_GAP: Duration = Duration::from_secs(1);

fn worker(max: usize) -> Bounds {
    Bounds {
        min: 1,
        max: max.max(1),
        queue: max.max(1) * 2,
    }
}

/// Builds and starts the control graph of `d`.
pub(crate) fn build(d: &Arc<Daemon>) -> Arc<Graph<Task>> {
    let s = d.settings();
    let workers = s.workers.max(1);
    let fetchers = s.fetchers.max(1);
    let most_workers = crate::load::most(workers);
    let most_fetchers = crate::load::most(fetchers);
    let g: Arc<Graph<Task>> = Arc::new(Graph::new());
    let w = Arc::downgrade(d);
    let with = |f: fn(&Daemon, Task, &mut dyn FnMut(Task))| {
        let w: Weak<Daemon> = w.clone();
        move |t: Task, emit: &mut dyn FnMut(Task)| {
            if let Some(d) = w.upgrade() {
                f(&d, t, emit);
            }
        }
    };

    // discover → collect
    {
        let w = w.clone();
        g.source(
            "discover/schedule",
            most_workers * 2,
            || SCHEDULE_EVERY,
            move || {
                w.upgrade()
                    .map(|d| d.due_sites().into_iter().map(Task::Crawl).collect())
                    .unwrap_or_default()
            },
        );
    }
    g.node(
        "collect/crawl",
        worker(most_workers),
        with(|d, t, _| {
            if let Task::Crawl(url) = t {
                d.run_crawl(&url);
            }
        }),
    );
    g.edge("discover/schedule", "collect/crawl");
    {
        // As many probes waiting as there are fetchers: each takes the
        // next site never crawled nor probed.
        let w = w.clone();
        g.source(
            "discover/probe",
            most_fetchers,
            || Duration::from_secs(1),
            move || {
                // One probe for each site waiting for one, as many as the
                // fetchers at most (the queue holds that many).
                let n = w.upgrade().map_or(0, |d| d.probes_wanted());
                vec![Task::Probe; n.min(most_fetchers)]
            },
        );
    }
    g.node(
        "collect/probe",
        worker(most_fetchers),
        with(|d, _, _| {
            d.probe_next();
        }),
    );
    g.edge("discover/probe", "collect/probe");
    {
        let w = w.clone();
        g.source(
            "discover/feeds",
            most_workers * 4,
            || FEEDS_EVERY,
            move || {
                w.upgrade()
                    .map(|d| {
                        d.feeds_due()
                            .into_iter()
                            .map(|f| Task::Feed(Box::new(f)))
                            .collect()
                    })
                    .unwrap_or_default()
            },
        );
    }
    g.node(
        "collect/feed",
        worker(most_workers),
        with(|d, t, _| {
            if let Task::Feed(f) = t {
                d.read_feed(*f);
            }
        }),
    );
    g.edge("discover/feeds", "collect/feed");

    // learn
    g.source("learn/tick", 1, || LEARN_EVERY, || vec![Task::Tick]);
    g.node(
        "learn/rules",
        worker(1),
        with(|d, _, _| {
            if let Err(e) = d.learn_rules() {
                log::warn!("cannot learn rules: {e}");
            }
            // The types names ending with a word have had.
            if let Err(e) = crate::typeprior::learn(&d.store) {
                log::warn!("cannot learn type priors: {e}");
            }
            // First names from the bylines kept: who is a person.
            match crate::givennames::learn(&d.store) {
                Ok(n) if n > 0 => log::info!("learned {n} given names"),
                Ok(_) => {}
                Err(e) => log::warn!("cannot learn given names: {e}"),
            }
            d.save_edges();
        }),
    );
    g.edge("learn/tick", "learn/rules");

    // enrich
    {
        let w = w.clone();
        g.source(
            "enrich/due",
            1024,
            || LEARN_EVERY,
            move || {
                w.upgrade()
                    .map(|d| {
                        d.profiles_due()
                            .into_iter()
                            .map(|e| Task::Profile(Box::new(e)))
                            .collect()
                    })
                    .unwrap_or_default()
            },
        );
    }
    let wikidata: Arc<Mutex<Option<crate::profiles::Wikidata>>> = Arc::new(Mutex::new(None));
    {
        let w = w.clone();
        g.node(
            "enrich/profile",
            worker(1),
            move |t: Task, _: &mut dyn FnMut(Task)| {
                let (Some(d), Task::Profile(e)) = (w.upgrade(), t) else {
                    return;
                };
                let mut client = wikidata.lock().unwrap_or_else(|e| e.into_inner());
                if client.is_none() {
                    match crate::profiles::Wikidata::new(crate::profiles::API) {
                        Ok(c) => *client = Some(c),
                        Err(err) => {
                            log::warn!("no Wikidata client: {err}");
                            return;
                        }
                    }
                }
                if let Some(c) = client.as_ref() {
                    d.profile_one(c, &e);
                }
                std::thread::sleep(LOOKUP_GAP);
            },
        );
    }
    g.edge("enrich/due", "enrich/profile");

    // maintain
    g.source("maintain/tick", 1, || MAINTAIN_EVERY, || vec![Task::Tick]);
    g.node(
        "maintain/expire",
        worker(1),
        with(|d, _, _| d.expire_once()),
    );
    g.edge("maintain/tick", "maintain/expire");
    if let Some((_, every)) = s.stories.clone() {
        g.source(
            "maintain/stories_tick",
            1,
            move || every,
            || vec![Task::Tick],
        );
        g.node(
            "maintain/stories",
            worker(1),
            with(|d, _, _| d.stories_once()),
        );
        g.edge("maintain/stories_tick", "maintain/stories");
    }

    // The stored entities' gauges, once a minute.
    g.source(
        "maintain/entity_tick",
        1,
        || Duration::from_secs(60),
        || vec![Task::Tick],
    );
    g.node(
        "maintain/entity_stats",
        worker(1),
        with(|d, _, _| {
            if let Err(e) = d.store.entity_gauges() {
                log::debug!("entity gauges: {e}");
            }
        }),
    );
    g.edge("maintain/entity_tick", "maintain/entity_stats");

    // Entity repairs on their own clock: the rules learned beside them can
    // wait on the connection for minutes, and the duplicates must not.
    g.source(
        "maintain/entity_repair_tick",
        1,
        || ENTITY_REPAIR_EVERY,
        || vec![Task::Tick],
    );
    g.node(
        "maintain/entity_repair",
        worker(1),
        with(|d, _, _| {
            // A name stored under two types joins the one most of its
            // articles gave it.
            match d.store.retype_entities() {
                Ok(n) if n > 0 => log::info!("joined {n} entities into their main type"),
                Ok(_) => {}
                Err(e) => log::warn!("cannot retype entities: {e}"),
            }
            // People stored as MISC by earlier builds: typed PERSON again,
            // a batch at a time.
            match d.store.repair_misc_people(2000) {
                Ok(n) if n > 0 => log::info!("typed {n} MISC entities as people"),
                Ok(_) => {}
                Err(e) => log::warn!("cannot repair MISC people: {e}"),
            }
            // One-word people beside full names: joined to the one
            // person with the surname, or typed MISC when no name.
            match d.store.repair_lone_people(5000) {
                Ok(n) if n > 0 => log::info!("repaired {n} one-word people"),
                Ok(_) => {}
                Err(e) => log::warn!("cannot repair one-word people: {e}"),
            }
        }),
    );
    g.edge("maintain/entity_repair_tick", "maintain/entity_repair");

    // Workers wait on the network: as many as the load governor's share
    // of sites and requests, crawls and feeds kept at it, probes up to it.
    g.supervisor(
        Duration::from_secs(1),
        move || crate::load::net_slots(workers) * 2 + crate::load::net_slots(fetchers) + 16,
        move |g| {
            let sites = crate::load::net_slots(workers);
            // A few kept ready; the supervisor adds more while sites wait.
            g.size("collect/crawl", sites.min(8), sites);
            g.size("collect/feed", 1, sites);
            g.size("collect/probe", 1, crate::load::net_slots(fetchers));
        },
    );
    g
}
