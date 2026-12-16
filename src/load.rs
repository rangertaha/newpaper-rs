//! The service's own brake: how much work it takes on, from the machine's
//! free memory and load, read every two seconds.
//!
//! A share multiplies the configured crawl workers, fetchers and feed
//! readers. Under pressure (memory under the floor, or load over the
//! limit) it halves at each reading, down to one of each; healthy, it grows
//! back by 0.1 a reading; with room to spare and work waiting, it grows
//! past 1, up to `max_scale`, and drifts back to 1 when the room goes.
//! Under half the floor new work pauses until memory is back over it.
//! Work already running always finishes.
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
            max_scale: 4.0,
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

const EVERY: Duration = Duration::from_secs(2);
const STEP: f64 = 0.1;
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
    let load = std::fs::read_to_string("/proc/loadavg")
        .ok()
        .and_then(|s| s.split_whitespace().next().and_then(|v| v.parse().ok()))
        .unwrap_or(0.0);
    Some(Reading {
        available: kb("MemAvailable:")?,
        total: kb("MemTotal:")?,
        load,
        cores: std::thread::available_parallelism().map_or(1, |n| n.get()),
    })
}

/// The memory floor in bytes, if any.
fn floor(l: &Limits, total: u64) -> Option<u64> {
    match l.min_free_memory_mb {
        n if n < 0 => None,
        0 => Some((1536u64 << 20).max(total / 10)),
        n => Some((n as u64) << 20),
    }
}

/// One reading: updates the share and the pause.
pub fn step(r: Reading) {
    let waiting = WAITING.swap(false, Ordering::SeqCst);
    let mut s = state();
    next(&mut s, r, waiting);
    crate::metrics::set_gauge("load.share", if s.paused { 0.0 } else { s.share });
    crate::metrics::set_gauge("memory.available_bytes", r.available as f64);
}

/// The share and pause after a reading.
fn next(s: &mut State, r: Reading, waiting: bool) {
    let l = s.limits;
    let floor = floor(&l, r.total);
    let limit = (l.max_load_per_core >= 0.0).then_some(l.max_load_per_core * r.cores as f64);
    let low = floor.is_some_and(|f| r.available < f);
    if s.paused {
        if !low {
            s.paused = false;
            log::info!("memory is back: work goes on");
        }
    } else if floor.is_some_and(|f| r.available < f / 2) {
        s.paused = true;
        crate::metrics::incr("load.pauses");
        log::warn!(
            "{} MB of memory left: no new work until it is back over the floor",
            r.available >> 20
        );
    }
    let pressure = low || limit.is_some_and(|m| r.load > m);
    let room =
        floor.is_none_or(|f| r.available >= 2 * f) && limit.is_none_or(|m| r.load < 0.75 * m);
    s.share = if pressure {
        (s.share / 2.0).max(MIN_SHARE)
    } else if s.share < 1.0 {
        (s.share + STEP).min(1.0)
    } else if room && waiting {
        (s.share + STEP).min(l.max_scale.max(1.0))
    } else if !room {
        (s.share - STEP).max(1.0)
    } else {
        s.share
    };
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
        // Floor: 1.6 GB (a tenth of 16 GB); load limit 6.
        assert_eq!(step(at(8 * GB, 1.0), false), 16);
        // Pressure halves it at each reading, down to one.
        assert_eq!(step(at(GB + GB / 2, 1.0), false), 8);
        assert_eq!(step(at(8 * GB, 7.0), false), 4);
        let mut n = 0;
        for _ in 0..20 {
            n = step(at(8 * GB, 9.0), false);
        }
        assert_eq!(n, 1);
        // Healthy: back by a tenth a reading.
        for _ in 0..12 {
            n = step(at(8 * GB, 1.0), false);
        }
        assert_eq!(n, 16);
        // Work waiting with room: past 1, up to max_scale.
        for _ in 0..50 {
            n = step(at(8 * GB, 1.0), true);
        }
        assert_eq!(n, 64);
        // Room gone (load over three quarters of the limit): back to 1.
        for _ in 0..40 {
            n = step(at(8 * GB, 5.0), false);
        }
        assert_eq!(n, 16);
        // Under half the floor: paused until over the floor.
        assert_eq!(step(at(GB / 2, 1.0), false), 0);
        assert_eq!(step(at(GB + GB / 4, 1.0), false), 0);
        assert!(step(at(4 * GB, 1.0), false) >= 1);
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
