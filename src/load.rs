//! The service's own throttle: how much of the machine it uses, from the
//! free memory and load, read every two seconds.
//!
//! A share multiplies the configured crawl workers, fetchers and feed
//! readers. It tracks the headroom instead of backing off: each reading
//! moves it part of the way to the share that would bring free memory to
//! twice the floor and the load to three quarters of the limit, so it
//! shrinks in step with a busy machine and grows into a quiet one (past 1,
//! up to `max_scale`, when work is waiting). Work never stops: at least one
//! of each keeps going, and work already running always finishes.
//!
//! Without [`start`] the share stays 1: nothing is held back.
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{LazyLock, Mutex};
use std::time::Duration;

/// The limits; changed while running by [`set_limits`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Limits {
    /// Memory to keep free, MB: 0 for the larger of 1536 MB and a tenth of
    /// the memory, below 0 for no floor.
    pub min_free_memory_mb: i64,
    /// Highest one-minute load per core; below 0 for no limit.
    pub max_load_per_core: f64,
    /// Most the share grows to with room to spare.
    pub max_scale: f64,
}

impl Default for Limits {
    fn default() -> Self {
        Limits {
            min_free_memory_mb: 0,
            max_load_per_core: 1.5,
            max_scale: 16.0,
        }
    }
}

/// What the machine looked like, and the share it gave.
#[derive(Debug, Clone, Copy)]
pub struct Reading {
    pub available: u64,
    pub total: u64,
    pub load: f64,
    pub cores: usize,
    /// The memory is a cgroup's limit, not the machine's.
    pub limited: bool,
}

#[derive(Debug)]
struct State {
    limits: Limits,
    share: f64,
    paused: bool,
}

static STATE: LazyLock<Mutex<State>> = LazyLock::new(|| {
    Mutex::new(State {
        limits: Limits::default(),
        share: 1.0,
        paused: false,
    })
});
static STARTED: AtomicBool = AtomicBool::new(false);
/// Set when work waited for a slot since the last reading.
static WAITING: AtomicBool = AtomicBool::new(false);

/// The smoothed run queue; NaN before the first reading.
static RUN_QUEUE: Mutex<f64> = Mutex::new(f64::NAN);
const EVERY: Duration = Duration::from_secs(2);
/// How far each reading moves the share toward its target.
const GAIN: f64 = 0.2;
/// The least share: one of each, whatever their number.
const MIN_SHARE: f64 = 0.01;

fn state() -> std::sync::MutexGuard<'static, State> {
    STATE.lock().unwrap_or_else(|e| e.into_inner())
}

pub fn set_limits(l: Limits) {
    state().limits = l;
}

pub fn limits() -> Limits {
    state().limits
}

/// Starts the readings, once.
pub fn start() {
    if STARTED.swap(true, Ordering::SeqCst) {
        return;
    }
    let _ = std::thread::Builder::new().name("load".into()).spawn(|| {
        loop {
            if let Some(r) = read() {
                step(r);
            }
            std::thread::sleep(EVERY);
        }
    });
}

/// The machine now, from /proc; `None` elsewhere.
fn read() -> Option<Reading> {
    let mem = std::fs::read_to_string("/proc/meminfo").ok()?;
    let kb = |key: &str| {
        mem.lines()
            .find(|l| l.starts_with(key))
            .and_then(|l| l.split_whitespace().nth(1))
            .and_then(|v| v.parse::<u64>().ok())
            .map(|v| v * 1024)
    };
    // The run queue now (field 4, "running/total", less this reading's
    // own thread), smoothed over about 10 s: load1 is a minute old and
    // makes the share overshoot.
    let loadavg = std::fs::read_to_string("/proc/loadavg").ok()?;
    let running = loadavg
        .split_whitespace()
        .nth(3)
        .and_then(|f| f.split('/').next())
        .and_then(|v| v.parse::<f64>().ok())
        .map_or(0.0, |n| (n - 1.0).max(0.0));
    let load = {
        let mut avg = RUN_QUEUE.lock().unwrap_or_else(|e| e.into_inner());
        *avg = if avg.is_nan() {
            running
        } else {
            *avg + 0.2 * (running - *avg)
        };
        *avg
    };
    let (mut available, mut total) = (kb("MemAvailable:")?, kb("MemTotal:")?);
    let mut limited = false;
    // Inside a memory-limited cgroup (a systemd scope with MemoryMax), its
    // limit is the memory there is.
    if let Some((max, current)) = cgroup_memory() {
        limited = max < total;
        total = total.min(max);
        available = available.min(max.saturating_sub(current));
    }
    Some(Reading {
        available,
        total,
        load,
        cores: std::thread::available_parallelism().map_or(1, |n| n.get()),
        limited,
    })
}

/// The limit and use of this process's cgroup (v2), when it has a limit.
fn cgroup_memory() -> Option<(u64, u64)> {
    let cg = std::fs::read_to_string("/proc/self/cgroup").ok()?;
    let path = cg.lines().find_map(|l| l.strip_prefix("0::"))?;
    let dir = format!("/sys/fs/cgroup{path}");
    let num = |f: &str| {
        std::fs::read_to_string(format!("{dir}/{f}"))
            .ok()
            .and_then(|v| v.trim().parse::<u64>().ok())
    };
    Some((num("memory.max")?, num("memory.current")?))
}

/// The memory floor in bytes, if any.
fn floor(l: &Limits, total: u64, limited: bool) -> Option<u64> {
    match l.min_free_memory_mb {
        n if n < 0 => None,
        // In a cgroup the system keeps its own memory: a tenth of the
        // limit is enough.
        0 if limited => Some(total / 10),
        0 => Some((1536u64 << 20).max(total / 10)),
        n => Some((n as u64) << 20),
    }
}

/// One reading: updates the share and the pause.
pub fn step(r: Reading) {
    let waiting = WAITING.swap(false, Ordering::SeqCst);
    let mut s = state();
    next(&mut s, r, waiting);
    crate::metrics::set_gauge("load.share", s.share);
    set_limits_gauges(&s);
    crate::metrics::set_gauge("load.average", r.load);
    crate::metrics::set_gauge("memory.available_bytes", r.available as f64);
}

/// The share after a reading: part of the way to the share the headroom
/// allows.
fn next(s: &mut State, r: Reading, waiting: bool) {
    let l = s.limits;
    // How much more (above 1) or less (below 1) the machine can take.
    let mem = floor(&l, r.total, r.limited).map(|f| r.available as f64 / (2 * f).max(1) as f64);
    let load = (l.max_load_per_core >= 0.0)
        .then(|| 0.75 * l.max_load_per_core * r.cores as f64 / r.load.max(0.05));
    let room = match (mem, load) {
        (Some(m), Some(c)) => m.min(c),
        (Some(m), None) => m,
        (None, Some(c)) => c,
        (None, None) => f64::INFINITY,
    };
    let mut target = s.share * room.min(4.0);
    if !waiting {
        // Nothing waits for a slot: no reason to grow.
        target = target.min(s.share.max(1.0));
    }
    let target = target.clamp(MIN_SHARE, l.max_scale.max(1.0));
    s.share += GAIN * (target - s.share);
    s.paused = false;
}

/// The share now: 1 is the configured counts.
pub fn share() -> f64 {
    state().share
}

/// The configured counts reported as `concurrency.limit{kind=...}`.
static KINDS: LazyLock<Mutex<Vec<(&'static str, usize)>>> =
    LazyLock::new(|| Mutex::new(Vec::new()));

/// Reports the limit of `kind` ("requests", "sites", "feeds", "per_host")
/// at each reading, from its configured count.
pub fn report(kind: &'static str, configured: usize) {
    let mut k = KINDS.lock().unwrap_or_else(|e| e.into_inner());
    k.retain(|(n, _)| *n != kind);
    k.push((kind, configured));
}

fn set_limits_gauges(s: &State) {
    for (kind, n) in KINDS.lock().unwrap_or_else(|e| e.into_inner()).iter() {
        let v = if *kind == "per_host" {
            ((*n as f64 * s.share.min(1.0)).round() as usize).max(1)
        } else {
            slots_of(s, *n)
        };
        crate::metrics::set_gauge(&format!("concurrency.limit{{kind=\"{kind}\"}}"), v as f64);
    }
}

/// How many of `configured` workers may take new work now: 0 while
/// paused, else at least 1.
pub fn slots(configured: usize) -> usize {
    slots_of(&state(), configured)
}

fn slots_of(s: &State, configured: usize) -> usize {
    if s.paused {
        0
    } else {
        ((configured.max(1) as f64 * s.share).ceil() as usize).max(1)
    }
}

/// How many threads to start for `configured`: enough for the share's
/// growth.
pub fn most(configured: usize) -> usize {
    (configured.max(1) as f64 * limits().max_scale.max(1.0)).ceil() as usize
}

/// Waits until the `index`th of `configured` workers may take new work.
pub fn gate(index: usize, configured: usize) {
    loop {
        if index < slots(configured) {
            return;
        }
        // Waiting because the share is under what is asked for counts as
        // work waiting only when the share keeps it back.
        if index < most(configured) && slots(configured) > 0 {
            WAITING.store(true, Ordering::SeqCst);
        }
        std::thread::sleep(Duration::from_millis(500));
    }
}

/// Notes that work is waiting for a slot: the share may grow.
pub fn waiting() {
    WAITING.store(true, Ordering::SeqCst);
}

#[cfg(test)]
mod tests {
    use super::*;

    const GB: u64 = 1 << 30;

    fn at(available: u64, load: f64) -> Reading {
        Reading {
            available,
            total: 16 * GB,
            load,
            cores: 4,
            limited: false,
        }
    }

    #[test]
    fn the_share_follows_the_machine() {
        let mut s = State {
            limits: Limits::default(),
            share: 1.0,
            paused: false,
        };
        let mut step = |r: Reading, waiting: bool| {
            next(&mut s, r, waiting);
            slots_of(&s, 16)
        };
        // Floor 1.6 GB (a tenth of 16 GB), load limit 6: at 3.2 GB free and
        // a load of 4.5 the machine is just right.
        assert_eq!(step(at(8 * GB, 1.0), false), 16);
        // A busy machine: the share shrinks in step, it doesn't stop.
        let mut n = 16;
        for _ in 0..10 {
            n = step(at(8 * GB, 9.0), false);
        }
        assert!((1..16).contains(&n), "{n}");
        // Low memory: down toward one of each, never none.
        for _ in 0..30 {
            n = step(at(GB / 2, 9.0), false);
        }
        assert!((1..=2).contains(&n), "{n}");
        // Quiet again, work waiting: grows past the configured count.
        for _ in 0..40 {
            n = step(at(12 * GB, 0.5), true);
        }
        assert_eq!(n, 256);
        // At the limit's three quarters with nothing waiting: it holds.
        let held = step(at(12 * GB, 4.5), false);
        assert!((128..=256).contains(&held), "{held}");
        // No floor, no load limit: never held back.
        let mut s = State {
            limits: Limits {
                min_free_memory_mb: -1,
                max_load_per_core: -1.0,
                max_scale: 4.0,
            },
            share: 1.0,
            paused: false,
        };
        next(&mut s, at(GB / 10, 50.0), false);
        assert_eq!(slots_of(&s, 16), 16);
    }
}
