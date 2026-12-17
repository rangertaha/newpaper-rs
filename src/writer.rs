//! Writes an article's topics, publisher and entities in the background,
//! so a crawl moves on to its next download as soon as the article's row
//! is stored.
//!
//! One thread writes, in order. The queue is bounded: when it is full the
//! crawl writes inline, which slows the crawl down to what the database
//! can take instead of letting the queue grow without end.

use std::sync::mpsc::{SyncSender, TrySendError, sync_channel};
use std::sync::{Arc, Condvar, Mutex};

use crate::db::SqliteStore;
use crate::insight::Enrichment;
use crate::metrics;

/// Jobs a writer holds at most before crawls write inline.
pub const QUEUE: usize = 4096;

type Job = (i64, Enrichment, String);

/// The background writer of enrichments.
pub struct Writer {
    store: Arc<SqliteStore>,
    tx: Mutex<Option<SyncSender<Job>>>,
    /// Jobs sent and not yet written.
    pending: Arc<(Mutex<usize>, Condvar)>,
}

fn write(store: &SqliteStore, (id, e, url): &Job) {
    let _t = metrics::Timer::new("daemon.enrich_write");
    if let Err(err) = e.apply(store, *id) {
        log::warn!("cannot enrich {url}: {err}");
    }
}

impl Writer {
    /// A writer of `store` holding at most `queue` jobs.
    pub fn new(store: Arc<SqliteStore>, queue: usize) -> Self {
        let (tx, rx) = sync_channel::<Job>(queue.max(1));
        let pending = Arc::new((Mutex::new(0usize), Condvar::new()));
        let (s, p) = (Arc::clone(&store), Arc::clone(&pending));
        let started = std::thread::Builder::new()
            .name("enrich-writer".into())
            .spawn(move || {
                for job in rx {
                    write(&s, &job);
                    let (m, c) = &*p;
                    let mut n = m.lock().unwrap_or_else(|e| e.into_inner());
                    *n = n.saturating_sub(1);
                    metrics::set_gauge("daemon.enrich_queue", *n as f64);
                    c.notify_all();
                }
            });
        if let Err(e) = &started {
            log::warn!("no background writer ({e}): enrichments are written inline");
        }
        Writer {
            store,
            tx: Mutex::new(started.ok().map(|_| tx)),
            pending,
        }
    }

    /// Writes the enrichment of stored article `id`: in the background
    /// when there is room, else now.
    pub fn send(&self, id: i64, e: Enrichment, url: &str) {
        let tx = self.tx.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let job = (id, e, url.to_string());
        let job = match tx {
            Some(tx) => {
                let (m, _) = &*self.pending;
                *m.lock().unwrap_or_else(|e| e.into_inner()) += 1;
                match tx.try_send(job) {
                    Ok(()) => return,
                    Err(TrySendError::Full(j) | TrySendError::Disconnected(j)) => {
                        *m.lock().unwrap_or_else(|e| e.into_inner()) -= 1;
                        j
                    }
                }
            }
            None => job,
        };
        metrics::incr("daemon.enrich_inline");
        write(&self.store, &job);
    }

    /// Waits until every job sent so far is written.
    pub fn flush(&self) {
        let (m, c) = &*self.pending;
        let mut n = m.lock().unwrap_or_else(|e| e.into_inner());
        while *n > 0 {
            n = c.wait(n).unwrap_or_else(|e| e.into_inner());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Article;
    use crate::db::Store;

    #[test]
    fn writes_in_the_background_and_inline_when_full() {
        let store = Arc::new(SqliteStore::memory().unwrap());
        let w = Writer::new(Arc::clone(&store), 1);
        let mut ids = Vec::new();
        for i in 0..5 {
            let mut c = crate::Config::default();
            c.profiles = crate::Profiles::disabled();
            let mut a =
                Article::with_config(&format!("https://news.example/2026/12/17/story-{i}"), c)
                    .unwrap();
            a.download_html(&format!(
                "<html><head><title>Senator Jane Doe visits Paris {i}</title></head><body>\
                 <article><h1>Senator Jane Doe visits Paris {i}</h1><p>By John Smith</p>\
                 <p>Senator Jane Doe met the mayor of Paris on Tuesday to talk about the \
                 river, the bridges and the trains that cross the city every day.</p>\
                 <p>Jane Doe said the talks in Paris went well and that she would come back \
                 in the spring with a plan for the new bridges.</p></article></body></html>"
            ));
            a.parse().unwrap();
            let id = store.save_row(&a).unwrap();
            w.send(id, crate::insight::prepare(&a).unwrap(), &a.url);
            ids.push(id);
        }
        w.flush();
        for id in ids {
            assert!(
                !store.article_entities(id).unwrap().is_empty(),
                "article {id} has no entities"
            );
        }
    }
}
