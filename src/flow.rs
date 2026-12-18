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

/// A bounded queue many threads push to and pop from: the highest
/// priority first, and in order of arrival among equals.
pub struct Queue<T> {
    items: Mutex<(VecDeque<(f32, T)>, bool)>,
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
        self.push_with(t, 0.5)
    }

    /// Adds an item with a priority (the weight of the edge it came by).
    pub fn push_with(&self, t: T, priority: f32) -> Result<(), T> {
        let mut q = lock(&self.items);
        while q.0.len() >= self.cap && !q.1 {
            q = self.not_full.wait(q).unwrap_or_else(|e| e.into_inner());
        }
        if q.1 {
            return Err(t);
        }
        // After every item of the same or a higher priority.
        let at = q.0.partition_point(|(p, _)| *p >= priority);
        q.0.insert(at, (priority, t));
        self.not_empty.notify_one();
        Ok(())
    }

    /// The next item, waiting up to `wait`; `None` on time out or when
    /// closed and empty.
    pub fn pop(&self, wait: Duration) -> Option<T> {
        let deadline = Instant::now() + wait;
        let mut q = lock(&self.items);
        loop {
            if let Some((_, t)) = q.0.pop_front() {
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

    /// What edges weigh: a few numbers about the item, each about 0..1.
    /// Empty (the default): an edge's weight is its bias alone.
    fn features(&self) -> Vec<f32> {
        Vec::new()
    }

    /// The item crossed an edge (see [`Weights::backprop`]).
    fn crossed(&self, _hit: Hit) {}

    /// An edge held the item back: its outcome must not be learned from.
    fn held_back(&self) {}

    /// The item's weight on the last edge it crossed (0.5 before any).
    fn weight(&self) -> f32 {
        0.5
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
    /// The group the node belongs to: what its name has before a `/`.
    pub group: String,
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
    /// Most replicas now (its bound, or the load's cap), and its queue's
    /// capacity.
    pub max: usize,
    pub capacity: usize,
    /// Items a worker takes at once, at most.
    pub batch: usize,
    /// Smoothed arrivals (items/s) and service time (ms an item) the
    /// supervisor sizes it by.
    pub rate: f64,
    pub recent_service_ms: f64,
    /// Share of its replicas' time busy: rate × service ÷ replicas.
    pub utilization: f64,
    /// Items it passed on per item it took (1 for a filter that drops
    /// none, more for a node that fans out).
    pub yield_ratio: f64,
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
    /// Where it sends items, and by which edge of `weights`.
    outs: Mutex<Vec<(Arc<Stage<T>>, usize)>>,
    weights: Arc<Weights>,
    bounds: Bounds,
    /// Items a worker takes at once, at most.
    batch: usize,
    /// Replicas wanted, and replicas running.
    target: AtomicUsize,
    /// Most replicas now: `bounds.max`, or less while a limit holds (see
    /// [`Graph::limit`]).
    max: AtomicUsize,
    /// Fewest replicas now: `bounds.min`, or more while a floor holds.
    min: AtomicUsize,
    live: AtomicUsize,
    stats: Stats,
    /// The supervisor's last look: (time, arrived, done, busy_us), and
    /// the smoothed arrival rate (items/s) and service time (s).
    last: Mutex<(Instant, u64, u64, u64)>,
    rate: Mutex<(f64, f64)>,
}

// ---------------------------------------------------------------- weights

/// An edge's settings.
#[derive(Debug, Clone, Copy, serde::Serialize, serde::Deserialize)]
pub struct EdgeConfig {
    /// Items whose weight on the edge is below this are held back (0:
    /// none are), once the edge has learned from [`WARMUP`] outcomes.
    pub threshold: f32,
    /// Share of held-back items passed anyway, so the edge keeps learning
    /// what it would hold back.
    pub explore: f32,
    /// Learning rate; 0 freezes the edge.
    pub rate: f32,
    /// Carries only unfamiliar items (weight below [`CONFIDENT`] on the
    /// edge before): a branch the graph grows for what it has not learned.
    #[serde(default)]
    pub novel: bool,
    /// Alternatives: edges from one node with the same non-zero group
    /// compete, and each item takes one of them (see [`Weights::choose`]).
    #[serde(default)]
    pub alt: u32,
}

impl Default for EdgeConfig {
    fn default() -> Self {
        EdgeConfig {
            threshold: 0.0,
            explore: 0.1,
            rate: 0.05,
            novel: false,
            alt: 0,
        }
    }
}

/// Outcomes an edge learns from before it may hold items back or fuse.
pub const WARMUP: u64 = 500;
/// An item's weight from which it counts as familiar: it may run inline
/// on a fused edge, and skips `novel` edges.
pub const CONFIDENT: f32 = 0.9;
/// Highest smoothed loss of an edge that may fuse: one still learning
/// stays apart.
pub const FUSE_LOSS: f32 = 0.35;
/// Share of items an edge must let on to fuse.
pub const FUSE_PASSED: f32 = 0.98;
/// Most mean service time (ms an item) of a node an edge fuses into.
pub const FUSE_MS: f64 = 2.0;
/// Largest step of one weight in one update.
const CLIP: f32 = 0.5;

/// One edge crossed by an item: the edge, its inputs (the item's
/// features, then the item's weight on the edge before) and its output.
#[derive(Debug, Clone, PartialEq)]
pub struct Hit {
    pub edge: usize,
    pub x: Vec<f32>,
    pub p: f32,
}

/// An edge's parameters and counters.
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct EdgeState {
    pub from: String,
    pub to: String,
    pub w: Vec<f32>,
    pub b: f32,
    #[serde(default)]
    pub config: EdgeConfig,
    /// Outcomes learned from.
    #[serde(default)]
    pub learned: u64,
    /// Smoothed loss (binary cross-entropy) of its outcomes.
    #[serde(default)]
    pub loss: f32,
    /// Smoothed share of items let on, and whether the edge is fused
    /// (see [`Weights::compress`]).
    #[serde(default)]
    pub passed: f32,
    /// Smoothed weight of the items it carried.
    #[serde(default)]
    pub weight: f32,
    #[serde(default)]
    pub fused: bool,
    /// Items it carried that ended, and their outcomes added: what an
    /// alternative is judged on, with the cost of the node it leads to
    /// (mean ms an item).
    #[serde(default)]
    pub tries: u64,
    #[serde(default)]
    pub wins: f64,
    #[serde(default)]
    pub cost_ms: f64,
}

fn sigmoid(z: f32) -> f32 {
    1.0 / (1.0 + (-z).exp())
}

/// The weights and biases of a graph's edges, shared by its workers and
/// by whatever reports items' outcomes.
///
/// Forward: an item's weight on an edge is `sigmoid(w·x + b)`, where `x`
/// is the item's features followed by its weight on the edge before (0.5
/// at the first). The weight orders the next node's queue (heaviest
/// first) and, past [`WARMUP`], holds back items below the edge's
/// threshold.
///
/// Backward: an item's outcome `y` (0..1, say 1 for a stored article with
/// entities, 0 for a page rejected as junk) is the target of its last
/// weight; the error goes back along the path the item took, through each
/// edge's input from the edge before (the chain rule), and each edge's
/// `w` and `b` take a step against it.
#[derive(Default)]
pub struct Weights {
    edges: Mutex<Vec<EdgeState>>,
}

impl Weights {
    /// Adds an edge, or gives the index of one already there (as loaded).
    pub fn add(&self, from: &str, to: &str, config: EdgeConfig) -> usize {
        let mut e = lock(&self.edges);
        if let Some(i) = e.iter().position(|x| x.from == from && x.to == to) {
            return i;
        }
        e.push(EdgeState {
            from: from.into(),
            to: to.into(),
            w: Vec::new(),
            // Everything passes at first: sigmoid(2) = 0.88.
            b: 2.0,
            config,
            learned: 0,
            loss: 0.0,
            passed: 1.0,
            weight: 0.5,
            fused: false,
            tries: 0,
            wins: 0.0,
            cost_ms: 0.0,
        });
        e.len() - 1
    }

    /// The item's weight on edge `i`, given its features and its weight
    /// on the edge before; and whether the edge lets it on.
    pub fn forward(&self, i: usize, features: &[f32], before: f32) -> (Vec<f32>, f32, bool) {
        let mut x = features.to_vec();
        x.push(before);
        let mut e = lock(&self.edges);
        let Some(edge) = e.get_mut(i) else {
            return (x, 1.0, true);
        };
        if edge.w.len() != x.len() {
            edge.w.resize(x.len(), 0.0);
        }
        let z: f32 = edge.w.iter().zip(&x).map(|(w, x)| w * x).sum::<f32>() + edge.b;
        let p = sigmoid(z);
        let pass = edge.learned < WARMUP
            || edge.config.threshold <= 0.0
            || p >= edge.config.threshold
            || fastrand_f32() < edge.config.explore;
        edge.passed = 0.999 * edge.passed + 0.001 * f32::from(pass);
        edge.weight = 0.99 * edge.weight + 0.01 * p;
        (x, p, pass)
    }

    /// Learns from an item's outcome `y` along its path (see the type's
    /// documentation). Gives the loss.
    pub fn backprop(&self, path: &[Hit], y: f32) -> f32 {
        let Some(last) = path.last() else {
            return 0.0;
        };
        let y = y.clamp(0.0, 1.0);
        let p = last.p.clamp(1e-6, 1.0 - 1e-6);
        let loss = -(y * p.ln() + (1.0 - y) * (1.0 - p).ln());
        let mut e = lock(&self.edges);
        // d loss / d z at the last edge, for a sigmoid and cross-entropy.
        let mut delta = last.p - y;
        for (k, hit) in path.iter().enumerate().rev() {
            let Some(edge) = e.get_mut(hit.edge) else {
                break;
            };
            // The error for the edge before, through this edge's input
            // from it (the last input), before this edge's weights move.
            let w_before = edge.w.last().copied().unwrap_or(0.0);
            let rate = edge.config.rate;
            if rate > 0.0 {
                if edge.w.len() != hit.x.len() {
                    edge.w.resize(hit.x.len(), 0.0);
                }
                for (w, x) in edge.w.iter_mut().zip(&hit.x) {
                    *w -= (rate * delta * x).clamp(-CLIP, CLIP);
                }
                edge.b -= (rate * delta).clamp(-CLIP, CLIP);
            }
            edge.learned += 1;
            edge.tries += 1;
            edge.wins += f64::from(y);
            edge.loss = if edge.learned == 1 {
                loss
            } else {
                0.99 * edge.loss + 0.01 * loss
            };
            if k > 0 {
                let p0 = path[k - 1].p;
                delta *= w_before * p0 * (1.0 - p0);
            }
        }
        loss
    }

    /// Whether edge `i` is fused: its items run inline in the worker
    /// that emitted them.
    pub fn fused(&self, i: usize) -> bool {
        lock(&self.edges).get(i).is_some_and(|e| e.fused)
    }

    /// Which of the alternative edges `among` an item takes: each draws a
    /// guess at its outcome from what it has seen (Thompson sampling, the
    /// mean outcome plus noise as wide as its uncertainty), divided by its
    /// cost, and the best guess wins. New alternatives are tried often,
    /// clear losers seldom: the graph grows a branch, and keeps it if it
    /// does better per unit of work.
    pub fn choose(&self, among: &[usize]) -> Option<usize> {
        let e = lock(&self.edges);
        among
            .iter()
            .filter_map(|&i| e.get(i).map(|x| (i, x)))
            .map(|(i, x)| {
                let n = x.tries as f64;
                let mean = (x.wins + 1.0) / (n + 2.0);
                let sd = (mean * (1.0 - mean) / (n + 3.0)).sqrt();
                let guess = mean + sd * normal();
                (i, guess / (1.0 + x.cost_ms / 100.0))
            })
            .max_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(i, _)| i)
    }

    /// Alternative group of edge `i` (0: none).
    pub fn alt(&self, i: usize) -> u32 {
        lock(&self.edges).get(i).map_or(0, |e| e.config.alt)
    }

    /// Whether edge `i` carries only unfamiliar items.
    pub fn novel(&self, i: usize) -> bool {
        lock(&self.edges).get(i).is_some_and(|e| e.config.novel)
    }

    /// Compresses the graph as it learns: an edge that lets on nearly every
    /// item ([`FUSE_PASSED`]), after [`WARMUP`] outcomes, into a node that
    /// is quick ([`FUSE_MS`] an item) and fed by it alone, is fused, so the
    /// two run as one; it comes apart when that no longer holds. `nodes`
    /// gives each node's mean service time, in-edges, and whether it may
    /// run inline (not a batching node, nor one held to one replica).
    /// Gives the fused edges' count.
    pub fn compress(&self, nodes: &HashMap<String, (f64, usize, bool)>) -> usize {
        let mut fused = 0;
        for e in lock(&self.edges).iter_mut() {
            let (ms, ins, inline) = nodes.get(&e.to).copied().unwrap_or((f64::MAX, 0, false));
            if ms.is_finite() {
                e.cost_ms = ms;
            }
            e.fused = !e.config.novel
                && e.learned >= WARMUP
                && e.passed >= FUSE_PASSED
                && e.loss <= FUSE_LOSS
                && ms <= FUSE_MS
                && ins == 1
                && inline;
            fused += usize::from(e.fused);
        }
        fused
    }

    /// Every edge's state, for reports and to save.
    pub fn states(&self) -> Vec<EdgeState> {
        lock(&self.edges).clone()
    }

    /// Takes the learned parameters of saved edges that exist here too;
    /// an edge's settings stay as the graph gives them.
    pub fn load(&self, saved: &[EdgeState]) {
        let mut e = lock(&self.edges);
        for s in saved {
            if let Some(x) = e.iter_mut().find(|x| x.from == s.from && x.to == s.to) {
                x.w = s.w.clone();
                x.b = s.b;
                x.learned = s.learned;
                x.loss = s.loss;
                x.passed = s.passed;
                x.tries = s.tries;
                x.wins = s.wins;
            }
        }
    }

    /// Saves the edges as JSON, atomically.
    pub fn save(&self, path: &std::path::Path) -> std::io::Result<()> {
        let json = serde_json::to_vec_pretty(&self.states())?;
        let tmp = path.with_extension("tmp");
        std::fs::write(&tmp, json)?;
        std::fs::rename(tmp, path)
    }

    /// Loads edges saved by [`Weights::save`], if any.
    pub fn restore(&self, path: &std::path::Path) {
        if let Some(saved) = std::fs::read(path)
            .ok()
            .and_then(|b| serde_json::from_slice::<Vec<EdgeState>>(&b).ok())
        {
            self.load(&saved);
        }
    }

    /// Exports each edge's bias, loss, outcomes, pass share and fusion.
    pub fn export(&self) {
        for e in lock(&self.edges).iter() {
            let l = format!("{{edge=\"{}->{}\"}}", e.from, e.to);
            crate::metrics::set_gauge(&format!("flow.edge_bias{l}"), e.b as f64);
            crate::metrics::set_gauge(&format!("flow.edge_loss{l}"), e.loss as f64);
            crate::metrics::set_gauge(&format!("flow.edge_learned{l}"), e.learned as f64);
            let norm: f32 = e.w.iter().map(|w| w * w).sum::<f32>().sqrt();
            crate::metrics::set_gauge(&format!("flow.edge_weight_norm{l}"), norm as f64);
            crate::metrics::set_gauge(&format!("flow.edge_passed{l}"), e.passed as f64);
            crate::metrics::set_gauge(&format!("flow.edge_weight{l}"), e.weight as f64);
            crate::metrics::set_gauge(&format!("flow.edge_tries{l}"), e.tries as f64);
            let mean = if e.tries == 0 {
                0.0
            } else {
                e.wins / e.tries as f64
            };
            crate::metrics::set_gauge(&format!("flow.edge_outcome{l}"), mean);
            crate::metrics::set_gauge(&format!("flow.edge_cost_ms{l}"), e.cost_ms);
            crate::metrics::set_gauge(&format!("flow.edge_fused{l}"), f64::from(u8::from(e.fused)));
        }
    }
}

/// A standard normal number (Box-Muller).
fn normal() -> f64 {
    let u = (fastrand_f32() as f64).max(1e-9);
    let v = fastrand_f32() as f64;
    (-2.0 * u.ln()).sqrt() * (std::f64::consts::TAU * v).cos()
}

/// A number in 0..1 from a cheap generator: enough for exploring.
fn fastrand_f32() -> f32 {
    use std::cell::Cell;
    // Seeded per thread (its stack address and the clock), so replicas do
    // not all draw the same numbers.
    thread_local!(static S: Cell<u64> = Cell::new({
        let here = 0u8;
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.subsec_nanos() as u64);
        (0x9e37_79b9_7f4a_7c15 ^ (&here as *const u8 as u64) ^ (nanos << 20)) | 1
    }));
    S.with(|s| {
        let mut x = s.get();
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        s.set(x);
        (x >> 40) as f32 / (1u64 << 24) as f32
    })
}

// ------------------------------------------------------------------ graph

/// Nodes and the edges between them.
pub struct Graph<T> {
    stages: Mutex<Vec<Arc<Stage<T>>>>,
    weights: Arc<Weights>,
    /// The sources' wake flags.
    wakes: Mutex<HashMap<String, Arc<AtomicBool>>>,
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
            weights: Arc::new(Weights::default()),
            wakes: Mutex::new(HashMap::new()),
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
            weights: Arc::clone(&self.weights),
            bounds,
            batch: batch.max(1),
            target: AtomicUsize::new(bounds.min.max(1)),
            max: AtomicUsize::new(bounds.max.max(1)),
            min: AtomicUsize::new(bounds.min.max(1)),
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

    /// Sends what `from` emits to `to` too, by an edge with the default
    /// settings.
    pub fn edge(&self, from: &str, to: &str) -> &Self {
        self.edge_with(from, to, EdgeConfig::default())
    }

    /// Sends what `from` emits to `to` too, by an edge with these
    /// settings (see [`Weights`]).
    pub fn edge_with(&self, from: &str, to: &str, config: EdgeConfig) -> &Self {
        let i = self.weights.add(from, to, config);
        let to = self.stage(to);
        lock(&self.stage(from).outs).push((to, i));
        self
    }

    /// The edges' weights and biases: to report outcomes to
    /// ([`Weights::backprop`]), save and export.
    pub fn weights(&self) -> Arc<Weights> {
        Arc::clone(&self.weights)
    }

    /// Feeds an item to a node, waiting while its queue is full; gives it
    /// back when the graph is stopping.
    pub fn send(&self, to: &str, item: T) -> Result<(), T> {
        deliver(&self.stage(to), item)
    }

    fn spawn(&self, s: &Arc<Stage<T>>) {
        s.live.fetch_add(1, Ordering::SeqCst);
        let s2 = Arc::clone(s);
        let (s, stop) = (Arc::clone(s), Arc::clone(&self.stop));
        let name = format!("flow-{}", s.name);
        let started = std::thread::Builder::new().name(name).spawn(move || {
            worker(&s, &stop);
        });
        if let Err(e) = started {
            // No thread to be had: run with fewer replicas, and count only
            // those running.
            s2.live.fetch_sub(1, Ordering::SeqCst);
            log::warn!("flow: cannot start a worker: {e}");
        }
    }

    /// Each node's state now.
    pub fn snapshot(&self) -> Vec<Snapshot> {
        lock(&self.stages)
            .iter()
            .map(|s| {
                let done = s.stats.done.load(Ordering::Relaxed);
                // Read once: a second lock in the same expression would
                // wait on the first.
                let (rate, service) = *lock(&s.rate);
                let per = |us: u64| {
                    if done == 0 {
                        0.0
                    } else {
                        us as f64 / done as f64 / 1000.0
                    }
                };
                Snapshot {
                    name: s.name.clone(),
                    group: group_of(&s.name).to_string(),
                    replicas: s.live.load(Ordering::SeqCst),
                    target: s.target.load(Ordering::SeqCst),
                    queued: s.input.len(),
                    arrived: s.stats.arrived.load(Ordering::Relaxed),
                    done,
                    emitted: s.stats.emitted.load(Ordering::Relaxed),
                    service_ms: per(s.stats.busy_us.load(Ordering::Relaxed)),
                    wait_ms: per(s.stats.wait_us.load(Ordering::Relaxed)),
                    max: s.max.load(Ordering::SeqCst),
                    capacity: s.input.capacity(),
                    batch: s.batch,
                    rate,
                    recent_service_ms: service * 1000.0,
                    utilization: {
                        let live = s.live.load(Ordering::SeqCst).max(1) as f64;
                        (rate * service / live).min(1.0)
                    },
                    yield_ratio: if done == 0 {
                        0.0
                    } else {
                        s.stats.emitted.load(Ordering::Relaxed) as f64 / done as f64
                    },
                }
            })
            .collect()
    }

    /// Sets each node's replicas from what it did since the last call:
    /// enough to keep up with arrivals at 80% busy (rates smoothed over
    /// calls), plus enough to clear any backlog within [`DRAIN`], moving at
    /// most halfway there per call, never fewer while a backlog waits,
    /// within the node's bounds and `budget` replicas in all.
    /// Caps a node's replicas at `max` (within its bounds), as the load on
    /// the machine allows: the supervisor scales it within the cap.
    pub fn limit(&self, name: &str, max: usize) {
        let s = self.stage(name);
        let max = max.clamp(1, s.bounds.max.max(1));
        s.max.store(max, Ordering::SeqCst);
        if s.target.load(Ordering::SeqCst) > max {
            s.target.store(max, Ordering::SeqCst);
        }
    }

    /// Sets a node's fewest and most replicas now: for workers that wait
    /// on the network, sized by the load's share rather than by their
    /// service time. The supervisor keeps them within it.
    pub fn size(&self, name: &str, min: usize, max: usize) {
        let s = self.stage(name);
        let max = max.max(1);
        s.max.store(max, Ordering::SeqCst);
        s.min.store(min.clamp(1, max), Ordering::SeqCst);
        // Start the floor's replicas now.
        let mut live = s.live.load(Ordering::SeqCst);
        s.target.store(
            s.target
                .load(Ordering::SeqCst)
                .clamp(min.clamp(1, max), max),
            Ordering::SeqCst,
        );
        while live < min.min(max) {
            self.spawn(&s);
            live += 1;
        }
    }

    /// Adds a source: a node fed by a timer, not by edges. Every `every()`
    /// (read each time, so settings can change it), or at once after
    /// [`Graph::wake`], `make()` gives items, sent on by the source's
    /// edges; while its queue (`queue` items) is full, the timer waits.
    pub fn source(
        self: &Arc<Self>,
        name: &str,
        queue: usize,
        every: impl Fn() -> Duration + Send + 'static,
        make: impl Fn() -> Vec<T> + Send + 'static,
    ) -> &Arc<Self> {
        self.node(
            name,
            Bounds {
                min: 1,
                max: 1,
                queue: queue.max(1),
            },
            |t: T, emit: &mut dyn FnMut(T)| emit(t),
        );
        let s = self.stage(name);
        let wake = Arc::new(AtomicBool::new(false));
        lock(&self.wakes).insert(name.to_string(), Arc::clone(&wake));
        let stop = Arc::clone(&self.stop);
        let tick = format!("flow.ticks{{source=\"{name}\"}}");
        let started = std::thread::Builder::new()
            .name(format!("tick-{name}"))
            .spawn(move || {
                loop {
                    let due = Instant::now() + every();
                    while Instant::now() < due && !wake.swap(false, Ordering::SeqCst) {
                        if stop.load(Ordering::SeqCst) {
                            return;
                        }
                        std::thread::sleep(Duration::from_millis(100));
                    }
                    if stop.load(Ordering::SeqCst) {
                        return;
                    }
                    crate::metrics::incr(&tick);
                    for t in make() {
                        if deliver(&s, t).is_err() {
                            return;
                        }
                    }
                }
            });
        if let Err(e) = started {
            log::warn!("flow: no timer for {name}: {e}");
        }
        self
    }

    /// Runs source `name` now rather than at its next tick.
    pub fn wake(&self, name: &str) {
        if let Some(w) = lock(&self.wakes).get(name) {
            w.store(true, Ordering::SeqCst);
        }
    }

    /// Starts a supervisor thread for the graph: every `every`, `before`
    /// (to set limits), then [`Graph::supervise`] within `budget()`,
    /// [`Graph::compress`] and the metrics. It ends with the graph.
    pub fn supervisor(
        self: &Arc<Self>,
        every: Duration,
        budget: impl Fn() -> usize + Send + 'static,
        before: impl Fn(&Graph<T>) + Send + 'static,
    ) {
        let w = Arc::downgrade(self);
        let started = std::thread::Builder::new()
            .name("flow-supervisor".into())
            .spawn(move || {
                loop {
                    std::thread::sleep(every);
                    let Some(g) = w.upgrade() else { break };
                    if g.stop.load(Ordering::SeqCst) {
                        break;
                    }
                    before(&g);
                    g.supervise(budget());
                    g.compress();
                    g.weights.export();
                    g.export();
                }
            });
        if let Err(e) = started {
            log::warn!("no flow supervisor ({e}): nodes keep their first replicas");
        }
    }

    /// Fuses edges the graph has learned to pass nearly everything into
    /// quick nodes, and unfuses those that no longer do (see
    /// [`Weights::compress`]). Gives the fused edges' count.
    pub fn compress(&self) -> usize {
        let stages = lock(&self.stages).clone();
        let mut ins: HashMap<String, usize> = HashMap::new();
        for s in &stages {
            for (o, _) in lock(&s.outs).iter() {
                *ins.entry(o.name.clone()).or_default() += 1;
            }
        }
        // A batching node, or one held to a single replica (a writer),
        // keeps its own workers: run inline, every caller would be one.
        let inline: HashMap<String, bool> = stages
            .iter()
            .map(|s| (s.name.clone(), s.batch <= 1 && s.bounds.max != 1))
            .collect();
        let nodes: HashMap<String, (f64, usize, bool)> = self
            .snapshot()
            .into_iter()
            .map(|n| {
                let i = ins.get(&n.name).copied().unwrap_or(0);
                let ok = inline.get(&n.name).copied().unwrap_or(false);
                (n.name, (n.service_ms, i, ok))
            })
            .collect();
        let fused = self.weights.compress(&nodes);
        crate::metrics::set_gauge("flow.fused_edges", fused as f64);
        fused
    }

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
            let most = s.max.load(Ordering::SeqCst).max(1);
            let least = s.min.load(Ordering::SeqCst).clamp(1, most);
            let need = need.clamp(least, most);
            let step = if need > cur {
                cur + (need - cur).div_ceil(2)
            } else if backlog > cur {
                // Still behind: keep what it has.
                cur
            } else {
                cur - (cur - need).div_ceil(2)
            };
            want.push(step.max(s.min.load(Ordering::SeqCst).max(1)));
        }
        // Over the budget: every node keeps its minimum, and the rest go
        // one at a time to the node with the most work per replica (the
        // bottleneck), up to what it wants.
        let total: usize = want.iter().sum();
        if total > budget {
            let mut got: Vec<usize> = stages
                .iter()
                .map(|s| s.min.load(Ordering::SeqCst).max(1))
                .collect();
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
    /// Each group's state, and whether it has compressed into one node.
    pub fn groups(&self) -> Vec<GroupSnapshot> {
        let mut out = groups(&self.snapshot());
        let edges = self.weights.states();
        for g in &mut out {
            let inside: Vec<&EdgeState> = edges
                .iter()
                .filter(|e| group_of(&e.from) == g.group && group_of(&e.to) == g.group)
                .collect();
            g.compressed = !inside.is_empty() && inside.iter().all(|e| e.fused);
        }
        out
    }

    pub fn export(&self) {
        let nodes = self.snapshot();
        for g in self.groups() {
            let l = format!("{{group=\"{}\"}}", g.group);
            crate::metrics::set_gauge(&format!("flow.group_replicas{l}"), g.replicas as f64);
            crate::metrics::set_gauge(&format!("flow.group_queued{l}"), g.queued as f64);
            crate::metrics::set_gauge(&format!("flow.group_service_ms{l}"), g.service_ms);
            crate::metrics::set_gauge(
                &format!("flow.group_compressed{l}"),
                f64::from(u8::from(g.compressed)),
            );
        }
        for n in nodes {
            let l = format!("{{node=\"{}\",group=\"{}\"}}", n.name, n.group);
            let fill = if n.capacity == 0 {
                0.0
            } else {
                n.queued as f64 / n.capacity as f64
            };
            for (k, v) in [
                ("replicas", n.replicas as f64),
                ("target", n.target as f64),
                ("max_replicas", n.max as f64),
                ("queued", n.queued as f64),
                ("queue_capacity", n.capacity as f64),
                ("queue_fill", fill),
                ("arrived", n.arrived as f64),
                ("done", n.done as f64),
                ("emitted", n.emitted as f64),
                ("yield_ratio", n.yield_ratio),
                ("rate", n.rate),
                ("service_ms", n.recent_service_ms),
                ("mean_service_ms", n.service_ms),
                ("mean_wait_ms", n.wait_ms),
                ("utilization", n.utilization),
                ("batch", n.batch as f64),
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
    deliver_with(s, item, 0.5)
}

/// [`deliver`] with a priority in the node's queue.
fn deliver_with<T>(s: &Stage<T>, item: T, priority: f32) -> Result<(), T> {
    s.stats.arrived.fetch_add(1, Ordering::SeqCst);
    s.input
        .push_with((Instant::now(), item), priority)
        .map_err(|(_, t)| {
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
        run_items(s, taken);
    }
}

/// Runs a node on items taken from its queue (or handed to it inline by
/// a fused edge): its stats, spans, and what it emits sent on.
fn run_items<T: Clone + Traced>(s: &Stage<T>, taken: Vec<(Instant, T)>) {
    {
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
                // Fan-out: a copy to every branch, weighed by its edge.
                let features = if outs.is_empty() {
                    Vec::new()
                } else {
                    t.features()
                };
                let before = t.weight();
                // Of each group of alternatives, the one this item takes.
                let mut taken_alt: Vec<(u32, usize)> = Vec::new();
                for (_, edge) in outs.iter() {
                    let a = s.weights.alt(*edge);
                    if a != 0 && !taken_alt.iter().any(|(g, _)| *g == a) {
                        let group: Vec<usize> = outs
                            .iter()
                            .map(|(_, e)| *e)
                            .filter(|e| s.weights.alt(*e) == a)
                            .collect();
                        if let Some(c) = s.weights.choose(&group) {
                            taken_alt.push((a, c));
                        }
                    }
                }
                let last = outs
                    .iter()
                    .rposition(|(_, e)| {
                        let a = s.weights.alt(*e);
                        a == 0 || taken_alt.contains(&(a, *e))
                    })
                    .unwrap_or(0);
                let mut t = Some(t);
                for (k, (o, edge)) in outs.iter().enumerate() {
                    let a = s.weights.alt(*edge);
                    if a != 0 && !taken_alt.contains(&(a, *edge)) {
                        continue;
                    }
                    // A branch for the unseen: familiar items skip it.
                    if s.weights.novel(*edge) && before >= CONFIDENT {
                        continue;
                    }
                    let (x, p, pass) = s.weights.forward(*edge, &features, before);
                    let item = if k >= last { t.take() } else { t.clone() };
                    let Some(item) = item else { break };
                    if pass {
                        item.crossed(Hit { edge: *edge, x, p });
                        if p >= CONFIDENT && s.weights.fused(*edge) {
                            // Fused: the next node runs here, no queue.
                            // Its time is its own, not this node's: it
                            // counts as handing on.
                            o.stats.arrived.fetch_add(1, Ordering::SeqCst);
                            run_items(o, vec![(Instant::now(), item)]);
                            continue;
                        }
                        let _ = deliver_with(o, item, p);
                    } else {
                        item.held_back();
                        crate::metrics::incr(&format!("flow.held_back{{node=\"{}\"}}", o.name));
                    }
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

/// A node's group: its name up to the first `/` (`extract/title` is in
/// `extract`); a name without one is its own group.
pub fn group_of(name: &str) -> &str {
    name.split_once('/').map_or(name, |(g, _)| g)
}

/// Each group's nodes summed: replicas, queued, done, and mean service
/// time per item (ms).
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct GroupSnapshot {
    pub group: String,
    pub nodes: usize,
    pub replicas: usize,
    pub queued: usize,
    pub done: u64,
    pub service_ms: f64,
    /// Every edge inside the group is fused: it runs as one node, and its
    /// entry node's replicas are its worker groups.
    pub compressed: bool,
}

/// The groups of a graph's nodes, in the order their first node was added.
pub fn groups(nodes: &[Snapshot]) -> Vec<GroupSnapshot> {
    let mut out: Vec<GroupSnapshot> = Vec::new();
    for n in nodes {
        let i = match out.iter().position(|g| g.group == n.group) {
            Some(i) => i,
            None => {
                out.push(GroupSnapshot {
                    group: n.group.clone(),
                    nodes: 0,
                    replicas: 0,
                    queued: 0,
                    done: 0,
                    service_ms: 0.0,
                    compressed: false,
                });
                out.len() - 1
            }
        };
        let g = &mut out[i];
        g.nodes += 1;
        g.replicas += n.replicas;
        g.queued += n.queued;
        g.done += n.done;
        // Time per item through the whole group: its nodes' times added.
        g.service_ms += n.service_ms;
    }
    out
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
    fn a_queue_serves_the_heaviest_first_and_equals_in_order() {
        let q = Queue::new(8);
        q.push_with("low", 0.2).unwrap();
        q.push_with("a", 0.9).unwrap();
        q.push_with("b", 0.9).unwrap();
        q.push("mid").unwrap();
        let got: Vec<_> = std::iter::from_fn(|| q.pop(Duration::ZERO)).collect();
        assert_eq!(got, ["a", "b", "mid", "low"]);
    }

    #[test]
    fn an_edge_learns_which_items_end_well() {
        let w = Weights::default();
        let e = w.add(
            "a",
            "b",
            EdgeConfig {
                threshold: 0.3,
                explore: 0.0,
                rate: 0.5,
                ..EdgeConfig::default()
            },
        );
        // Items with the first feature on end well; the others do not.
        for i in 0..2000 {
            let good = i % 2 == 0;
            let f = [f32::from(good), 0.5];
            let (x, p, _) = w.forward(e, &f, 0.5);
            w.backprop(&[Hit { edge: e, x, p }], f32::from(good));
        }
        let (_, good, pass_good) = w.forward(e, &[1.0, 0.5], 0.5);
        let (_, bad, pass_bad) = w.forward(e, &[0.0, 0.5], 0.5);
        assert!(good > 0.9 && bad < 0.1, "{good} {bad}");
        // Past the warm-up the edge holds back what it expects to fail.
        assert!(pass_good && !pass_bad);
        assert!(w.states()[e].loss < 0.2, "{:?}", w.states()[e]);
    }

    #[test]
    fn the_error_goes_back_through_the_chain() {
        let w = Weights::default();
        let cfg = EdgeConfig {
            threshold: 0.0,
            explore: 0.0,
            rate: 0.5,
            ..EdgeConfig::default()
        };
        let (e1, e2) = (w.add("a", "b", cfg), w.add("b", "c", cfg));
        // Only the first edge sees the feature that decides the outcome;
        // the second learns through its input from the first.
        for i in 0..4000 {
            let good = i % 2 == 0;
            let (x1, p1, _) = w.forward(e1, &[f32::from(good)], 0.5);
            let (x2, p2, _) = w.forward(e2, &[0.0], p1);
            w.backprop(
                &[
                    Hit {
                        edge: e1,
                        x: x1,
                        p: p1,
                    },
                    Hit {
                        edge: e2,
                        x: x2,
                        p: p2,
                    },
                ],
                f32::from(good),
            );
        }
        let run = |good: bool| {
            let (_, p1, _) = w.forward(e1, &[f32::from(good)], 0.5);
            w.forward(e2, &[0.0], p1).1
        };
        assert!(run(true) > run(false) + 0.3, "{} {}", run(true), run(false));
        // A frozen edge does not move.
        let f = w.add("c", "d", EdgeConfig { rate: 0.0, ..cfg });
        let (x, p, _) = w.forward(f, &[1.0], 0.5);
        w.backprop(&[Hit { edge: f, x, p }], 0.0);
        assert_eq!(w.states()[f].b, 2.0);
    }

    #[test]
    fn the_better_alternative_per_unit_of_work_wins_the_traffic() {
        let w = Weights::default();
        let cfg = EdgeConfig {
            alt: 1,
            ..EdgeConfig::default()
        };
        let (good, bad, slow) = (
            w.add("a", "good", cfg),
            w.add("a", "bad", cfg),
            w.add("a", "slow", cfg),
        );
        let mut nodes = HashMap::new();
        nodes.insert("good".to_string(), (1.0, 1, true));
        nodes.insert("bad".to_string(), (1.0, 1, true));
        // As good as `good`, at fifty times the work.
        nodes.insert("slow".to_string(), (500.0, 1, true));
        w.compress(&nodes);
        for _ in 0..300 {
            for (e, y) in [(good, 0.9), (bad, 0.2), (slow, 0.9)] {
                let (x, p, _) = w.forward(e, &[], 0.5);
                w.backprop(&[Hit { edge: e, x, p }], y);
            }
        }
        let mut n = HashMap::new();
        for _ in 0..1000 {
            *n.entry(w.choose(&[good, bad, slow]).unwrap()).or_insert(0) += 1;
        }
        assert!(n.get(&good).copied().unwrap_or(0) > 950, "{n:?}");
    }

    #[test]
    fn a_learned_quick_edge_fuses_and_comes_apart_when_it_fails() {
        let w = Weights::default();
        let e = w.add("a", "b", EdgeConfig::default());
        let mut nodes = HashMap::new();
        nodes.insert("b".to_string(), (0.5, 1, true));
        for _ in 0..WARMUP {
            let (x, p, _) = w.forward(e, &[1.0], 0.5);
            w.backprop(&[Hit { edge: e, x, p }], 1.0);
        }
        // Not yet: it has let on few items so far by its smoothed count.
        for _ in 0..5000 {
            w.forward(e, &[1.0], 0.5);
        }
        assert_eq!(w.compress(&nodes), 1);
        assert!(w.fused(e));
        // A slow node, or a second way in, keeps them apart.
        nodes.insert("b".to_string(), (50.0, 1, true));
        assert_eq!(w.compress(&nodes), 0);
        nodes.insert("b".to_string(), (0.5, 2, true));
        assert_eq!(w.compress(&nodes), 0);
        // Never into a batching or single-replica node.
        nodes.insert("b".to_string(), (0.5, 1, false));
        assert_eq!(w.compress(&nodes), 0);
        // Unseen outcomes: its loss rises and it comes apart (until it
        // has learned them too).
        nodes.insert("b".to_string(), (0.5, 1, true));
        for _ in 0..40 {
            let (x, p, _) = w.forward(e, &[1.0], 0.5);
            w.backprop(&[Hit { edge: e, x, p }], 0.0);
        }
        assert_eq!(w.compress(&nodes), 0);
    }

    #[derive(Clone, Debug)]
    struct Probe(u32, Arc<Mutex<Vec<Hit>>>);
    impl Traced for Probe {
        fn crossed(&self, hit: Hit) {
            lock(&self.1).push(hit);
        }
        fn weight(&self) -> f32 {
            lock(&self.1).last().map_or(0.5, |h| h.p)
        }
    }

    #[test]
    fn familiar_items_skip_the_branch_for_the_unseen() {
        let g: Graph<Probe> = Graph::new();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let novel = Arc::new(Mutex::new(Vec::new()));
        let (s2, n2) = (Arc::clone(&seen), Arc::clone(&novel));
        g.node(
            "first",
            Bounds::default(),
            |it: Probe, emit: &mut dyn FnMut(Probe)| emit(it),
        )
        .node(
            "in",
            Bounds::default(),
            |it: Probe, emit: &mut dyn FnMut(Probe)| emit(it),
        )
        .node(
            "main",
            Bounds::default(),
            move |it: Probe, _: &mut dyn FnMut(Probe)| lock(&s2).push(it.0),
        )
        .node(
            "learn",
            Bounds::default(),
            move |it: Probe, _: &mut dyn FnMut(Probe)| lock(&n2).push(it.0),
        )
        .edge("first", "in")
        .edge("in", "main")
        .edge_with(
            "in",
            "learn",
            EdgeConfig {
                novel: true,
                ..EdgeConfig::default()
            },
        );
        // Item 1 comes with a confident weight, item 2 an unsure one.
        for (i, p) in [(1, 0.95), (2, 0.4)] {
            let path = Arc::new(Mutex::new(vec![Hit {
                edge: 99,
                x: vec![],
                p,
            }]));
            g.send("in", Probe(i, path)).unwrap();
        }
        assert!(g.drain(Duration::from_secs(5)));
        let mut s = lock(&seen).clone();
        s.sort();
        assert_eq!(s, [1, 2]);
        assert_eq!(*lock(&novel), [2]);
    }

    #[test]
    fn edges_are_saved_and_restored() {
        let dir = std::env::temp_dir().join(format!("flow-edges-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("edges.json");
        let w = Weights::default();
        let e = w.add("a", "b", EdgeConfig::default());
        let (x, p, _) = w.forward(e, &[1.0], 0.5);
        w.backprop(&[Hit { edge: e, x, p }], 0.0);
        w.save(&path).unwrap();
        let w2 = Weights::default();
        w2.add("a", "b", EdgeConfig::default());
        w2.restore(&path);
        assert_eq!(w2.states()[0].b, w.states()[0].b);
        assert_eq!(w2.states()[0].learned, 1);
        std::fs::remove_dir_all(dir).ok();
    }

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
