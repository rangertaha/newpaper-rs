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
    /// The cores this process used since the last reading.
    pub own_cpu: f64,
    /// The memory this process (or its cgroup) holds, bytes.
    pub own_memory: u64,
}

#[derive(Debug)]
struct State {
    limits: Limits,
    /// For work that uses the CPU (parsing): memory and CPU room.
    share: f64,
    /// For work that waits on the network (downloads, probes, crawls in
    /// flight): memory room only. Another program's CPU load does not
    /// slow a download, so it does not shrink them.
    net: f64,
    paused: bool,
}

static STATE: LazyLock<Mutex<State>> = LazyLock::new(|| {
    Mutex::new(State {
        limits: Limits::default(),
        share: 1.0,
        net: 1.0,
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
            release_free_memory();
            std::thread::sleep(EVERY);
        }
    });
}

/// Free malloc memory past which it is handed back to the system.
#[cfg(all(target_os = "linux", target_env = "gnu"))]
const TRIM_ABOVE: usize = 128 << 20;

/// Reports what malloc holds (`memory.malloc_used_bytes`,
/// `memory.malloc_free_bytes`) and hands free memory back to the system
/// when there is much of it: glibc keeps what a burst of pages freed in
/// its arenas, and the server's memory share, which counts it, stayed
/// low for the rest of the hour.
fn release_free_memory() {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    {
        // SAFETY: mallinfo2 and malloc_trim only read and release
        // malloc's own free memory; both are thread-safe in glibc.
        let m = unsafe { libc::mallinfo2() };
        crate::metrics::set_gauge("memory.malloc_used_bytes", (m.uordblks + m.hblkhd) as f64);
        crate::metrics::set_gauge("memory.malloc_free_bytes", m.fordblks as f64);
        if m.fordblks > TRIM_ABOVE {
            let t = std::time::Instant::now();
            unsafe {
                libc::malloc_trim(0);
            }
            crate::metrics::incr("memory.malloc_trims");
            crate::metrics::observe("memory.malloc_trim", t.elapsed());
        }
    }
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
    let own_memory = cgroup_memory()
        .map(|(_, current)| current)
        .or_else(|| {
            let st = std::fs::read_to_string("/proc/self/status").ok()?;
            st.lines()
                .find(|l| l.starts_with("VmRSS:"))
                .and_then(|l| l.split_whitespace().nth(1))
                .and_then(|v| v.parse::<u64>().ok())
                .map(|v| v * 1024)
        })
        .unwrap_or(0);
    Some(Reading {
        available,
        total,
        load,
        cores: std::thread::available_parallelism().map_or(1, |n| n.get()),
        limited,
        own_cpu: own_cpu(),
        own_memory,
    })
}

/// CPU seconds used by this process, read last, and when.
static CPU: Mutex<Option<(f64, std::time::Instant)>> = Mutex::new(None);

/// The cores this process used since the last call, from /proc/self/stat
/// (utime + stime, in clock ticks of 1/100 s).
fn own_cpu() -> f64 {
    let Some(secs) = std::fs::read_to_string("/proc/self/stat")
        .ok()
        .and_then(|s| {
            // Fields after the command name in parentheses.
            let rest = &s[s.rfind(')')? + 2..];
            let f: Vec<&str> = rest.split_whitespace().collect();
            let ticks = f.get(11)?.parse::<f64>().ok()? + f.get(12)?.parse::<f64>().ok()?;
            Some(ticks / 100.0)
        })
    else {
        return 0.0;
    };
    let now = std::time::Instant::now();
    let mut last = CPU.lock().unwrap_or_else(|e| e.into_inner());
    let used = last.map_or(0.0, |(s0, t0)| {
        let dt = now.duration_since(t0).as_secs_f64();
        if dt > 0.0 {
            ((secs - s0) / dt).max(0.0)
        } else {
            0.0
        }
    });
    *last = Some((secs, now));
    used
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
    // How much more (above 1) or less (below 1) work the machine has room
    // for, from this process's own use: what the others use is not ours
    // to shrink, so a busy machine leaves us what it leaves, never none
    // (half a core, a quarter of what we hold).
    const MB64: f64 = (64u64 << 20) as f64;
    let mem = floor(&l, r.total, r.limited).map(|f| {
        let own = r.own_memory as f64;
        let budget = r.available as f64 - 2.0 * f as f64 + own;
        budget.max(own / 4.0) / own.max(MB64)
    });
    let load = (l.max_load_per_core >= 0.0).then(|| {
        let others = (r.load - r.own_cpu).max(0.0);
        let budget = (0.75 * l.max_load_per_core * r.cores as f64 - others).max(0.5);
        budget / r.own_cpu.max(0.05)
    });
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
    // The network share follows memory only, and not by compounding down:
    // memory a burst left behind does not come back when fewer downloads
    // run (downloaded pages already wait in bounded queues), so shrinking
    // the share for it every reading drove downloads to 2 of 128 for the
    // rest of an hour (iteration 19). With room it grows; short of the
    // floor it is the share of the floor still free; in between, the
    // configured count.
    let room = mem.unwrap_or(f64::INFINITY);
    let short = floor(&l, r.total, r.limited)
        .filter(|&f| r.available < f)
        .map(|f| r.available as f64 / f as f64);
    let mut net = match short {
        Some(part) => part,
        None if room >= 1.0 => s.net * room.min(4.0),
        None => 1.0,
    };
    if !waiting {
        net = net.min(s.net.max(1.0));
    }
    let net = net.clamp(MIN_SHARE, l.max_scale.max(1.0));
    s.net += GAIN * (net - s.net);
    s.paused = false;
}

/// The network share now: 1 is the configured counts.
pub fn net_share() -> f64 {
    state().net
}

/// How many of `configured` network workers may take new work now.
pub fn net_slots(configured: usize) -> usize {
    let s = state();
    if s.paused {
        0
    } else {
        ((configured.max(1) as f64 * s.net).ceil() as usize).max(1)
    }
}

/// [`gate`] for network workers, by the network share.
pub fn net_gate(index: usize, configured: usize) {
    loop {
        if index < net_slots(configured) {
            return;
        }
        if index < most(configured) && net_slots(configured) > 0 {
            WAITING.store(true, Ordering::SeqCst);
        }
        std::thread::sleep(Duration::from_millis(500));
    }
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
        // Every reported kind waits on the network.
        let v = if *kind == "per_host" {
            ((*n as f64 * s.net.min(1.0)).round() as usize).max(1)
        } else if s.paused {
            0
        } else {
            ((*n as f64 * s.net).ceil() as usize).max(1)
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
            own_cpu: 0.0,
            own_memory: 0,
        }
    }

    #[test]
    fn others_cpu_load_does_not_shrink_downloads() {
        let mut s = State {
            limits: Limits::default(),
            share: 1.0,
            net: 1.0,
            paused: false,
        };
        // Our CPU follows the CPU share (a tenth of a core per unit).
        for _ in 0..60 {
            let own_cpu = s.share * 0.1;
            let r = Reading {
                available: 12 * GB,
                load: 9.0 + own_cpu,
                own_cpu,
                own_memory: 300 << 20,
                ..at(0, 0.0)
            };
            next(&mut s, r, true);
        }
        assert!(s.net > 15.0, "{}", s.net);
        assert!(s.share < 5.5, "half a core: {}", s.share);
        // Memory short: the network share comes down too.
        for _ in 0..60 {
            let r = Reading {
                available: 1 << 30,
                load: 0.5,
                own_cpu: 0.2,
                own_memory: 3 << 30,
                ..at(0, 0.0)
            };
            next(&mut s, r, true);
        }
        assert!(s.net < 2.0, "{}", s.net);
    }

    #[test]
    fn memory_held_but_not_short_keeps_the_configured_downloads() {
        let mut s = State {
            limits: Limits::default(),
            share: 1.0,
            net: 1.0,
            paused: false,
        };
        // A 4 GB cgroup with 3.1 GB ours and 500 MB free: above the
        // floor (a tenth), however long it lasts.
        for _ in 0..300 {
            let r = Reading {
                available: 500 << 20,
                total: 4 * GB,
                limited: true,
                load: 0.5,
                own_cpu: 0.2,
                own_memory: 3100 << 20,
                ..at(0, 0.0)
            };
            next(&mut s, r, true);
        }
        assert!((s.net - 1.0).abs() < 0.01, "{}", s.net);
        // Short of the floor: the part of it still free.
        for _ in 0..60 {
            let r = Reading {
                available: 200 << 20,
                total: 4 * GB,
                limited: true,
                load: 0.5,
                own_cpu: 0.2,
                own_memory: 3400 << 20,
                ..at(0, 0.0)
            };
            next(&mut s, r, true);
        }
        assert!(s.net > 0.4 && s.net < 0.6, "{}", s.net);
    }

    #[test]
    fn the_share_follows_the_machine() {
        let mut s = State {
            limits: Limits::default(),
            share: 1.0,
            net: 1.0,
            paused: false,
        };
        // Each unit of share uses a tenth of a core and 200 MB; `free` is
        // what the others leave, `others` their run queue.
        let mut step = |free: u64, others: f64, waiting: bool| {
            let own_memory = (s.share * (200u64 << 20) as f64) as u64;
            let own_cpu = s.share * 0.1;
            let r = Reading {
                available: free.saturating_sub(own_memory),
                load: others + own_cpu,
                own_cpu,
                own_memory,
                ..at(0, 0.0)
            };
            next(&mut s, r, waiting);
            slots_of(&s, 16)
        };
        // A quiet machine with work waiting: up to max_scale.
        let mut n = 0;
        for _ in 0..60 {
            n = step(12 * GB, 0.5, true);
        }
        assert_eq!(n, 256);
        // The others take every core: we keep half of one, not none
        // (5 shares at a tenth of a core each), and don't sink further.
        for _ in 0..60 {
            n = step(12 * GB, 9.0, true);
        }
        assert!((64..=96).contains(&n), "{n}");
        // The pressure ends: back up.
        for _ in 0..60 {
            n = step(12 * GB, 0.5, true);
        }
        assert_eq!(n, 256);
        // Memory short (under twice the 1.6 GB floor): down toward one
        // of each, never none.
        for _ in 0..60 {
            n = step(GB, 0.5, true);
        }
        assert!((1..=2).contains(&n), "{n}");
        // No floor, no load limit: never held back.
        let mut s = State {
            limits: Limits {
                min_free_memory_mb: -1,
                max_load_per_core: -1.0,
                max_scale: 4.0,
            },
            share: 1.0,
            net: 1.0,
            paused: false,
        };
        next(&mut s, at(GB / 10, 50.0), false);
        assert_eq!(slots_of(&s, 16), 16);
    }
}
