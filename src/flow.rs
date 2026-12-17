//! A small streaming engine: nodes joined by bounded queues into a graph
//! (chains, fan-out, fan-in), each node run by a number of worker replicas
//! that a supervisor grows and shrinks from what it measures.
//!
//! - A node takes one item and emits any number (fan-out of one item into
//!   many, or none to drop it).
//! - An edge is a bounded queue. A node with several outgoing edges sends
//!   each emitted item to all of them (fan-out to branches); several nodes
//!   may send to one node (fan-in, a merge). [`Join`] waits for the parts
//!   of one key from several branches.
//! - A full queue blocks the senders: a slow node slows what feeds it
//!   instead of letting memory grow.
//! - Each node keeps its counts and times; [`Graph::supervise`] sets each
//!   node's replicas from them: about arrival rate × service time, more
//!   while a backlog waits, fewer when idle, within its bounds and the
//!   machine's share from [`crate::load`].

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

// ------------------------------------------------------------------ queue

/// A bounded queue many threads push to and pop from.
pub struct Queue<T> {
    items: Mutex<(VecDeque<T>, bool)>,
    cap: usize,
    not_empty: Condvar,
    not_full: Condvar,
}

impl<T> Queue<T> {
    pub fn new(cap: usize) -> Self {
        Queue {
            items: Mutex::new((VecDeque::new(), false)),
            cap: cap.max(1),
            not_empty: Condvar::new(),
            not_full: Condvar::new(),
        }
    }

    /// Adds an item, waiting while the queue is full. Gives it back when
    /// the queue is closed.
    pub fn push(&self, t: T) -> Result<(), T> {
        let mut q = lock(&self.items);
        while q.0.len() >= self.cap && !q.1 {
            q = self.not_full.wait(q).unwrap_or_else(|e| e.into_inner());
        }
        if q.1 {
            return Err(t);
        }
        q.0.push_back(t);
        self.not_empty.notify_one();
        Ok(())
    }

    /// The next item, waiting up to `wait`; `None` on time out or when
    /// closed and empty.
    pub fn pop(&self, wait: Duration) -> Option<T> {
        let deadline = Instant::now() + wait;
        let mut q = lock(&self.items);
        loop {
            if let Some(t) = q.0.pop_front() {
                self.not_full.notify_one();
                return Some(t);
            }
            let now = Instant::now();
            if q.1 || now >= deadline {
                return None;
            }
            q = self
                .not_empty
                .wait_timeout(q, deadline - now)
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
    }

    pub fn len(&self) -> usize {
        lock(&self.items).0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn capacity(&self) -> usize {
        self.cap
    }

    /// Stops pushes; pops drain what is left.
    pub fn close(&self) {
        lock(&self.items).1 = true;
        self.not_empty.notify_all();
        self.not_full.notify_all();
    }

    pub fn is_closed(&self) -> bool {
        lock(&self.items).1
    }
}

// ------------------------------------------------------------------- node

/// An item that may belong to a trace ([`crate::spans`]): its key, the
/// URL of the page it is about. Items with one get a span per node.
pub trait Traced {
    fn trace_key(&self) -> Option<&str> {
        None
    }
}

impl Traced for u64 {}

/// What a node does with one item; `emit` sends an item on.
pub trait Node<T>: Send + Sync {
    fn run(&self, item: T, emit: &mut dyn FnMut(T));

    /// Several items at once (a batch node's work); by default, one by one.
    fn run_batch(&self, items: Vec<T>, emit: &mut dyn FnMut(T)) {
        for item in items {
            self.run(item, emit);
        }
    }
}

/// A node that handles its items in batches, for work that costs less
/// done together: storing many rows in one transaction, say.
pub struct Batched<F>(pub F);

impl<T, F> Node<T> for Batched<F>
where
    F: Fn(Vec<T>, &mut dyn FnMut(T)) + Send + Sync,
{
    fn run(&self, item: T, emit: &mut dyn FnMut(T)) {
        (self.0)(vec![item], emit)
    }

    fn run_batch(&self, items: Vec<T>, emit: &mut dyn FnMut(T)) {
        (self.0)(items, emit)
    }
}

impl<T, F> Node<T> for F
where
    F: Fn(T, &mut dyn FnMut(T)) + Send + Sync,
{
    fn run(&self, item: T, emit: &mut dyn FnMut(T)) {
        self(item, emit)
    }
}

/// Weight of the newest measure in the smoothed rates.
const SMOOTH: f64 = 0.5;
/// Time a backlog should take to clear.
pub const DRAIN: Duration = Duration::from_secs(2);

/// Replicas needed for `rate` items/s taking `service` s each, kept 80%
/// busy (Little's law), plus enough to clear `backlog` within [`DRAIN`].
pub fn demand(rate: f64, service: f64, backlog: usize) -> usize {
    let need = rate * service / 0.8 + backlog as f64 * service / DRAIN.as_secs_f64();
    need.ceil() as usize
}

/// How many replicas a node may have.
#[derive(Debug, Clone, Copy)]
pub struct Bounds {
    pub min: usize,
    pub max: usize,
    /// Items its input queue holds.
    pub queue: usize,
}

impl Default for Bounds {
    fn default() -> Self {
        Bounds {
            min: 1,
            max: 16,
            queue: 1024,
        }
    }
}

/// A node's counters, kept as it runs.
#[derive(Default)]
pub struct Stats {
    pub arrived: AtomicU64,
    pub done: AtomicU64,
    pub emitted: AtomicU64,
    /// Total time in `run`, in microseconds.
    pub busy_us: AtomicU64,
    /// Total time items waited in the queue, in microseconds.
    pub wait_us: AtomicU64,
}

/// A node's state at a moment, for metrics and the supervisor.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct Snapshot {
    pub name: String,
    pub replicas: usize,
    pub target: usize,
    pub queued: usize,
    pub arrived: u64,
    pub done: u64,
    pub emitted: u64,
    /// Mean time in `run` per item, in ms.
    pub service_ms: f64,
    /// Mean wait in the queue per item, in ms.
    pub wait_ms: f64,
}

struct Stage<T> {
    name: String,
    /// Its metric names, labelled with the node.
    m_service: String,
    m_wait: String,
    /// Time handing items on to full queues downstream.
    m_blocked: String,
    node: Arc<dyn Node<T>>,
    input: Arc<Queue<(Instant, T)>>,
    outs: Mutex<Vec<Arc<Stage<T>>>>,
    bounds: Bounds,
    /// Items a worker takes at once, at most.
    batch: usize,
    /// Replicas wanted, and replicas running.
    target: AtomicUsize,
    live: AtomicUsize,
    stats: Stats,
    /// The supervisor's last look: (time, arrived, done, busy_us), and
    /// the smoothed arrival rate (items/s) and service time (s).
    last: Mutex<(Instant, u64, u64, u64)>,
    rate: Mutex<(f64, f64)>,
}

// ------------------------------------------------------------------ graph

/// Nodes and the edges between them.
pub struct Graph<T> {
    stages: Mutex<Vec<Arc<Stage<T>>>>,
    by_name: Mutex<HashMap<String, usize>>,
    stop: Arc<AtomicBool>,
}

impl<T: Clone + Send + Traced + 'static> Default for Graph<T> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T: Clone + Send + Traced + 'static> Graph<T> {
    pub fn new() -> Self {
        Graph {
            stages: Mutex::new(Vec::new()),
            by_name: Mutex::new(HashMap::new()),
            stop: Arc::new(AtomicBool::new(false)),
        }
    }

    /// Adds a node; it starts with `bounds.min` replicas.
    pub fn node(&self, name: &str, bounds: Bounds, node: impl Node<T> + 'static) -> &Self {
        self.batch_node(name, bounds, 1, node)
    }

    /// Adds a node whose workers take up to `batch` queued items at once
    /// (see [`Batched`]): as many as are waiting, never waiting for more.
    pub fn batch_node(
        &self,
        name: &str,
        bounds: Bounds,
        batch: usize,
        node: impl Node<T> + 'static,
    ) -> &Self {
        let s = Arc::new(Stage {
            name: name.to_string(),
            m_service: format!("flow.service{{node=\"{name}\"}}"),
            m_wait: format!("flow.wait{{node=\"{name}\"}}"),
            m_blocked: format!("flow.blocked{{node=\"{name}\"}}"),
            node: Arc::new(node),
            input: Arc::new(Queue::new(bounds.queue)),
            outs: Mutex::new(Vec::new()),
            bounds,
            batch: batch.max(1),
            target: AtomicUsize::new(bounds.min.max(1)),
            live: AtomicUsize::new(0),
            stats: Stats::default(),
            last: Mutex::new((Instant::now(), 0, 0, 0)),
            rate: Mutex::new((0.0, 0.0)),
        });
        let mut stages = lock(&self.stages);
        lock(&self.by_name).insert(name.to_string(), stages.len());
        stages.push(Arc::clone(&s));
        drop(stages);
        for _ in 0..bounds.min.max(1) {
            self.spawn(&s);
        }
        self
    }

    fn stage(&self, name: &str) -> Arc<Stage<T>> {
        let i = *lock(&self.by_name)
            .get(name)
            .unwrap_or_else(|| panic!("no node {name}"));
        Arc::clone(&lock(&self.stages)[i])
    }

    /// Sends what `from` emits to `to` too.
    pub fn edge(&self, from: &str, to: &str) -> &Self {
        let to = self.stage(to);
        lock(&self.stage(from).outs).push(to);
        self
    }

    /// Feeds an item to a node, waiting while its queue is full; gives it
    /// back when the graph is stopping.
    pub fn send(&self, to: &str, item: T) -> Result<(), T> {
        deliver(&self.stage(to), item)
    }

    fn spawn(&self, s: &Arc<Stage<T>>) {
        s.live.fetch_add(1, Ordering::SeqCst);
        let (s, stop) = (Arc::clone(s), Arc::clone(&self.stop));
        let name = format!("flow-{}", s.name);
        let started = std::thread::Builder::new().name(name).spawn(move || {
            worker(&s, &stop);
        });
        if started.is_err() {
            // No thread to be had: run with fewer replicas.
            log::warn!("flow: cannot start a worker");
        }
    }

    /// Each node's state now.
    pub fn snapshot(&self) -> Vec<Snapshot> {
        lock(&self.stages)
            .iter()
            .map(|s| {
                let done = s.stats.done.load(Ordering::Relaxed);
                let per = |us: u64| {
                    if done == 0 {
                        0.0
                    } else {
                        us as f64 / done as f64 / 1000.0
                    }
                };
                Snapshot {
                    name: s.name.clone(),
                    replicas: s.live.load(Ordering::SeqCst),
                    target: s.target.load(Ordering::SeqCst),
                    queued: s.input.len(),
                    arrived: s.stats.arrived.load(Ordering::Relaxed),
                    done,
                    emitted: s.stats.emitted.load(Ordering::Relaxed),
                    service_ms: per(s.stats.busy_us.load(Ordering::Relaxed)),
                    wait_ms: per(s.stats.wait_us.load(Ordering::Relaxed)),
                }
            })
            .collect()
    }

    /// Sets each node's replicas from what it did since the last call:
    /// enough to keep up with arrivals at 80% busy (rates smoothed over
    /// calls), plus enough to clear any backlog within [`DRAIN`], moving at
    /// most halfway there per call, never fewer while a backlog waits,
    /// within the node's bounds and `budget` replicas in all.
    pub fn supervise(&self, budget: usize) {
        let stages: Vec<_> = lock(&self.stages).clone();
        let mut want: Vec<usize> = Vec::with_capacity(stages.len());
        // Each node's work waiting or arriving per second, in seconds of
        // service: what a short budget is shared by.
        let mut work: Vec<f64> = Vec::with_capacity(stages.len());
        for s in &stages {
            let now = Instant::now();
            let arrived = s.stats.arrived.load(Ordering::Relaxed);
            let done = s.stats.done.load(Ordering::Relaxed);
            let busy = s.stats.busy_us.load(Ordering::Relaxed);
            let mut last = lock(&s.last);
            let secs = now.duration_since(last.0).as_secs_f64().max(1e-3);
            let rate_now = (arrived - last.1) as f64 / secs;
            let served = done - last.2;
            let busy_s = (busy - last.3) as f64 / 1e6;
            *last = (now, arrived, done, busy);
            drop(last);
            let (rate, service) = {
                let mut r = lock(&s.rate);
                r.0 = SMOOTH * rate_now + (1.0 - SMOOTH) * r.0;
                if served > 0 {
                    let st = busy_s / served as f64;
                    r.1 = if r.1 == 0.0 {
                        st
                    } else {
                        SMOOTH * st + (1.0 - SMOOTH) * r.1
                    };
                }
                *r
            };
            let backlog = s.input.len();
            work.push((backlog as f64 / DRAIN.as_secs_f64() + rate) * service);
            let cur = s.target.load(Ordering::SeqCst);
            let need = demand(rate, service, backlog);
            let need = need.clamp(s.bounds.min.max(1), s.bounds.max.max(1));
            let step = if need > cur {
                cur + (need - cur).div_ceil(2)
            } else if backlog > cur {
                // Still behind: keep what it has.
                cur
            } else {
                cur - (cur - need).div_ceil(2)
            };
            want.push(step.max(s.bounds.min.max(1)));
        }
        // Over the budget: every node keeps its minimum, and the rest go
        // one at a time to the node with the most work per replica (the
        // bottleneck), up to what it wants.
        let total: usize = want.iter().sum();
        if total > budget {
            let mut got: Vec<usize> = stages.iter().map(|s| s.bounds.min.max(1)).collect();
            let mut room = budget.saturating_sub(got.iter().sum());
            while room > 0 {
                let best = (0..stages.len())
                    .filter(|&i| got[i] < want[i])
                    .max_by(|&a, &b| {
                        (work[a] / got[a] as f64).total_cmp(&(work[b] / got[b] as f64))
                    });
                let Some(i) = best else { break };
                got[i] += 1;
                room -= 1;
            }
            want = got;
        }
        for (s, w) in stages.iter().zip(want) {
            s.target.store(w, Ordering::SeqCst);
            while s.live.load(Ordering::SeqCst) < w {
                self.spawn(s);
            }
            // Extra replicas leave on their own (see `worker`).
        }
        self.export();
    }

    /// Sets each node's gauges in [`crate::metrics`] (and so on the
    /// Prometheus endpoint): replicas, target, queued, arrived, done,
    /// emitted. Service and wait times are kept as items pass.
    pub fn export(&self) {
        for n in self.snapshot() {
            let l = format!("{{node=\"{}\"}}", n.name);
            for (k, v) in [
                ("replicas", n.replicas as f64),
                ("target", n.target as f64),
                ("queued", n.queued as f64),
                ("arrived", n.arrived as f64),
                ("done", n.done as f64),
                ("emitted", n.emitted as f64),
            ] {
                crate::metrics::set_gauge(&format!("flow.{k}{l}"), v);
            }
        }
    }

    /// Waits until every queue is empty and no node is running an item.
    pub fn drain(&self, wait: Duration) -> bool {
        let deadline = Instant::now() + wait;
        loop {
            let idle = lock(&self.stages).iter().all(|s| {
                s.input.is_empty()
                    && s.stats.arrived.load(Ordering::SeqCst) == s.stats.done.load(Ordering::SeqCst)
            });
            if idle {
                return true;
            }
            if Instant::now() >= deadline {
                return false;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// Stops every worker once its queue is empty.
    pub fn stop(&self) {
        self.stop.store(true, Ordering::SeqCst);
        for s in lock(&self.stages).iter() {
            s.input.close();
        }
    }
}

impl<T> Drop for Graph<T> {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        for s in lock(&self.stages).iter() {
            s.input.close();
        }
    }
}

/// Queues an item at a node, counting it as arrived first so that the
/// node is never seen idle with an item on its way (see `Graph::drain`).
fn deliver<T>(s: &Stage<T>, item: T) -> Result<(), T> {
    s.stats.arrived.fetch_add(1, Ordering::SeqCst);
    s.input.push((Instant::now(), item)).map_err(|(_, t)| {
        s.stats.arrived.fetch_sub(1, Ordering::SeqCst);
        t
    })
}

fn worker<T: Clone + Traced>(s: &Stage<T>, stop: &AtomicBool) {
    loop {
        // More replicas than wanted: this one leaves.
        let live = s.live.load(Ordering::SeqCst);
        if live > s.target.load(Ordering::SeqCst).max(1)
            && s.live
                .compare_exchange(live, live - 1, Ordering::SeqCst, Ordering::SeqCst)
                .is_ok()
        {
            return;
        }
        let Some(first) = s.input.pop(Duration::from_millis(200)) else {
            if stop.load(Ordering::SeqCst) && s.input.is_empty() {
                s.live.fetch_sub(1, Ordering::SeqCst);
                return;
            }
            continue;
        };
        // A batch: what is waiting already, up to the batch size.
        let mut taken = vec![first];
        while taken.len() < s.batch {
            match s.input.pop(Duration::ZERO) {
                Some(x) => taken.push(x),
                None => break,
            }
        }
        let started = Instant::now();
        let n = taken.len() as u64;
        let mut items = Vec::with_capacity(taken.len());
        // Wall-clock times for the spans: (key, waited).
        let mut traced = Vec::new();
        let tracing = crate::spans::enabled();
        for (queued, item) in taken {
            let waited = started.duration_since(queued);
            s.stats
                .wait_us
                .fetch_add(waited.as_micros() as u64, Ordering::Relaxed);
            crate::metrics::observe(&s.m_wait, waited);
            if tracing && let Some(k) = item.trace_key() {
                traced.push((k.to_string(), waited));
            }
            items.push(item);
        }
        let at = std::time::SystemTime::now();
        let outs = lock(&s.outs).clone();
        let mut emitted = 0u64;
        // Time spent handing items on to full queues downstream: waiting,
        // not work. Counted as service, it made a node blocked by a full
        // `store` look slow and win replicas from the real bottleneck.
        let mut blocked = Duration::ZERO;
        // A node that panics loses its items, not its replica.
        let ran = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let mut emit = |t: T| {
                emitted += 1;
                let handed = Instant::now();
                // Fan-out: a copy to every branch but the last.
                if let Some((last, rest)) = outs.split_last() {
                    for o in rest {
                        let _ = deliver(o, t.clone());
                    }
                    let _ = deliver(last, t);
                }
                blocked += handed.elapsed();
            };
            if items.len() == 1 {
                s.node.run(items.pop().expect("one item"), &mut emit)
            } else {
                s.node.run_batch(items, &mut emit)
            }
        }));
        if ran.is_err() {
            crate::metrics::incr(&format!("flow.panics{{node=\"{}\"}}", s.name));
            log::warn!("flow: node {} panicked on {n} item(s)", s.name);
        }
        s.stats.emitted.fetch_add(emitted, Ordering::Relaxed);
        let took = started.elapsed().saturating_sub(blocked);
        if !blocked.is_zero() {
            crate::metrics::observe(&s.m_blocked, blocked);
        }
        // Service time per item: a batch's time shared among its items.
        let each = took / n as u32;
        s.stats
            .busy_us
            .fetch_add(took.as_micros() as u64, Ordering::Relaxed);
        for _ in 0..n {
            crate::metrics::observe(&s.m_service, each);
        }
        let size = n.to_string();
        for (key, waited) in traced {
            crate::spans::span(&key, "queue_wait", at - waited, at, &[("node", &s.name)]);
            crate::spans::span(&key, &s.name, at, at + took, &[("batch", &size)]);
        }
        s.stats.done.fetch_add(n, Ordering::SeqCst);
    }
}

// ------------------------------------------------------------------- join

/// Parts by key (with when the first came), and keys oldest first.
type Held<K, V> = (HashMap<K, (Instant, Vec<V>)>, VecDeque<K>);

/// Waits for the parts of one key from several branches (fan-in by key):
/// [`Join::add`] gives back all the parts once `parts` have come, in the
/// order they came. Keys left incomplete longer than `ttl` are dropped,
/// and at most `cap` keys are held (the oldest go first).
pub struct Join<K, V> {
    parts: usize,
    ttl: Duration,
    cap: usize,
    held: Mutex<Held<K, V>>,
    pub dropped: AtomicU64,
}

impl<K: std::hash::Hash + Eq + Clone, V> Join<K, V> {
    pub fn new(parts: usize, ttl: Duration, cap: usize) -> Self {
        Join {
            parts: parts.max(1),
            ttl,
            cap: cap.max(1),
            held: Mutex::new((HashMap::new(), VecDeque::new())),
            dropped: AtomicU64::new(0),
        }
    }

    /// Adds a part; the whole once complete.
    pub fn add(&self, key: K, v: V) -> Option<Vec<V>> {
        let mut h = lock(&self.held);
        let now = Instant::now();
        // Drop what waited too long, or too many keys.
        while let Some(k) = h.1.front().cloned() {
            let stale =
                h.0.get(&k)
                    .is_none_or(|(t, _)| now.duration_since(*t) > self.ttl);
            if !(stale || h.0.len() >= self.cap) {
                break;
            }
            h.1.pop_front();
            if h.0.remove(&k).is_some() {
                self.dropped.fetch_add(1, Ordering::Relaxed);
            }
        }
        let (map, order) = &mut *h;
        let e = map.entry(key.clone()).or_insert_with(|| {
            order.push_back(key.clone());
            (now, Vec::new())
        });
        e.1.push(v);
        if e.1.len() >= self.parts {
            return map.remove(&key).map(|(_, v)| v);
        }
        None
    }

    /// Keys waiting for parts.
    pub fn waiting(&self) -> usize {
        lock(&self.held).0.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_chain_with_fan_out_and_fan_in_delivers_every_item() {
        let g: Graph<u64> = Graph::new();
        let sum = Arc::new(AtomicU64::new(0));
        let count = Arc::new(AtomicU64::new(0));
        let (s, c) = (Arc::clone(&sum), Arc::clone(&count));
        g.node(
            "split",
            Bounds::default(),
            |n: u64, emit: &mut dyn FnMut(u64)| {
                // One item becomes three.
                for i in 0..3 {
                    emit(n * 10 + i);
                }
            },
        )
        .node(
            "double",
            Bounds::default(),
            |n: u64, emit: &mut dyn FnMut(u64)| emit(n * 2),
        )
        .node(
            "keep",
            Bounds::default(),
            |n: u64, emit: &mut dyn FnMut(u64)| emit(n),
        )
        .node(
            "sink",
            Bounds::default(),
            move |n: u64, _: &mut dyn FnMut(u64)| {
                s.fetch_add(n, Ordering::SeqCst);
                c.fetch_add(1, Ordering::SeqCst);
            },
        )
        // split fans out to two branches; both fan in to sink.
        .edge("split", "double")
        .edge("split", "keep")
        .edge("double", "sink")
        .edge("keep", "sink");
        for n in 1..=100 {
            g.send("split", n).unwrap();
        }
        assert!(g.drain(Duration::from_secs(10)));
        assert_eq!(count.load(Ordering::SeqCst), 600);
        // Each n gives 10n, 10n+1, 10n+2 (sum 30n+3), once kept and once
        // doubled: 3 × (30n+3) in all.
        let want: u64 = (1..=100).map(|n| 3 * (30 * n + 3)).sum();
        assert_eq!(sum.load(Ordering::SeqCst), want);
        // Every node reports, labelled with its name.
        g.export();
        let p = crate::metrics::prometheus();
        for node in ["split", "double", "keep", "sink"] {
            assert!(p.contains(&format!("node=\"{node}\"")), "{node} missing");
        }
        let snap = g.snapshot();
        let split = snap.iter().find(|n| n.name == "split").unwrap();
        assert_eq!((split.done, split.emitted), (100, 300));
        g.stop();
    }

    #[test]
    fn a_panicking_node_keeps_its_replica() {
        let g: Graph<u64> = Graph::new();
        let ok = Arc::new(AtomicU64::new(0));
        let o = Arc::clone(&ok);
        g.node(
            "flaky",
            Bounds {
                min: 1,
                max: 1,
                queue: 16,
            },
            move |n: u64, _: &mut dyn FnMut(u64)| {
                assert!(n.is_multiple_of(2), "odd item");
                o.fetch_add(1, Ordering::SeqCst);
            },
        );
        for n in 0..10 {
            g.send("flaky", n).unwrap();
        }
        assert!(g.drain(Duration::from_secs(5)));
        assert_eq!(ok.load(Ordering::SeqCst), 5);
        assert_eq!(g.snapshot()[0].replicas, 1);
        g.stop();
    }

    #[test]
    fn a_batch_node_takes_what_is_waiting() {
        let g: Graph<u64> = Graph::new();
        let sizes = Arc::new(Mutex::new(Vec::new()));
        let z = Arc::clone(&sizes);
        g.batch_node(
            "store",
            Bounds {
                min: 1,
                max: 1,
                queue: 1000,
            },
            32,
            Batched(move |items: Vec<u64>, _: &mut dyn FnMut(u64)| {
                lock(&z).push(items.len());
                std::thread::sleep(Duration::from_millis(5));
            }),
        );
        for n in 0..200 {
            g.send("store", n).unwrap();
        }
        assert!(g.drain(Duration::from_secs(10)));
        let sizes = lock(&sizes).clone();
        assert_eq!(sizes.iter().sum::<usize>(), 200);
        assert!(sizes.iter().all(|&n| n <= 32), "{sizes:?}");
        assert!(sizes.len() < 50, "batched: {sizes:?}");
        assert_eq!(g.snapshot()[0].done, 200);
        g.stop();
    }

    #[test]
    fn a_full_queue_holds_the_sender_back() {
        let q = Arc::new(Queue::new(2));
        q.push(1).unwrap();
        q.push(2).unwrap();
        let q2 = Arc::clone(&q);
        let t = std::thread::spawn(move || q2.push(3));
        std::thread::sleep(Duration::from_millis(50));
        assert_eq!(q.len(), 2, "the third waits");
        assert_eq!(q.pop(Duration::ZERO), Some(1));
        t.join().unwrap().unwrap();
        assert_eq!(q.len(), 2);
        q.close();
        assert_eq!(q.push(4), Err(4));
        assert_eq!(q.pop(Duration::ZERO), Some(2));
        assert_eq!(q.pop(Duration::ZERO), Some(3));
        assert_eq!(q.pop(Duration::ZERO), None);
    }

    #[test]
    fn a_slow_node_gets_more_replicas_and_an_idle_one_fewer() {
        let g: Graph<u64> = Graph::new();
        let b = Bounds {
            min: 1,
            max: 12,
            queue: 10_000,
        };
        g.node("slow", b, |_: u64, _: &mut dyn FnMut(u64)| {
            std::thread::sleep(Duration::from_millis(20));
        })
        .node(
            "idle",
            Bounds {
                min: 1,
                max: 12,
                queue: 10,
            },
            |_: u64, _: &mut dyn FnMut(u64)| {},
        );
        for n in 0..400 {
            g.send("slow", n).unwrap();
        }
        // 400 items of 20 ms on one replica is 8 s; with more, far less.
        let started = Instant::now();
        let mut most = 0;
        while !g.drain(Duration::from_millis(100)) {
            g.supervise(64);
            most = most.max(g.snapshot()[0].target);
            assert!(
                started.elapsed() < Duration::from_secs(5),
                "{:?}",
                g.snapshot()
            );
        }
        assert!(most > 4, "at most {most} replicas");
        // Idle now: replicas go back down to the minimum.
        for _ in 0..8 {
            g.supervise(64);
        }
        let snap = g.snapshot();
        assert_eq!(snap[0].target, 1, "{snap:?}");
        assert_eq!(snap[1].target, 1, "{snap:?}");
        // A budget caps the total.
        g.supervise(3);
        let snap = g.snapshot();
        assert!(
            snap.iter().map(|s| s.target).sum::<usize>() <= 3,
            "{snap:?}"
        );
        g.stop();
    }

    #[test]
    fn a_short_budget_goes_to_the_bottleneck() {
        let g: Graph<u64> = Graph::new();
        let b = Bounds {
            min: 1,
            max: 8,
            queue: 10_000,
        };
        // "fast" sees more items, each cheap; "slow" fewer, each costly.
        g.node("fast", b, |_: u64, _: &mut dyn FnMut(u64)| {
            std::thread::sleep(Duration::from_millis(1));
        })
        .node("slow", b, |_: u64, _: &mut dyn FnMut(u64)| {
            std::thread::sleep(Duration::from_millis(30));
        });
        for n in 0..300 {
            g.send("fast", n).unwrap();
        }
        for n in 0..100 {
            g.send("slow", n).unwrap();
        }
        std::thread::sleep(Duration::from_millis(300));
        g.supervise(4);
        g.supervise(4);
        let snap = g.snapshot();
        let (fast, slow) = (&snap[0], &snap[1]);
        assert!(fast.target + slow.target <= 4, "{snap:?}");
        assert!(slow.target >= 2 && slow.target > fast.target, "{snap:?}");
        g.stop();
    }

    #[test]
    fn a_join_waits_for_every_part_and_forgets_stale_ones() {
        let j: Join<u64, &str> = Join::new(2, Duration::from_millis(50), 100);
        assert_eq!(j.add(1, "entities"), None);
        assert_eq!(j.add(2, "vector"), None);
        assert_eq!(j.add(1, "vector"), Some(vec!["entities", "vector"]));
        std::thread::sleep(Duration::from_millis(80));
        // Key 2 waited too long and is gone; its late part starts over.
        assert_eq!(j.add(3, "entities"), None);
        assert_eq!(j.dropped.load(Ordering::Relaxed), 1);
        assert_eq!(j.add(2, "entities"), None);
        assert_eq!(j.waiting(), 2);
    }
}
