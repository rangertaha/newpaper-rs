//! Built-in instrumentation.
//!
//! Counters and timings are recorded in a process-wide registry: every
//! extraction step, every fetch, every article parsed. [`snapshot`] returns
//! them as data (for the CLI, gRPC and MCP) and [`prometheus`] in the
//! Prometheus text format. The daemon stores per-site results of each crawl
//! and uses them to schedule the next one.

use std::collections::BTreeMap;
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

/// Upper bounds, in seconds, of the timing histogram buckets.
const BUCKETS: &[f64] = &[0.001, 0.005, 0.01, 0.05, 0.1, 0.5, 1.0, 5.0, 10.0, 30.0];

/// Summary of the durations recorded under one name.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Timing {
    pub count: u64,
    pub sum_seconds: f64,
    pub min_seconds: f64,
    pub max_seconds: f64,
    /// Count of observations at or below each bucket bound.
    pub buckets: Vec<u64>,
}

impl Timing {
    pub fn mean_seconds(&self) -> f64 {
        if self.count == 0 {
            0.0
        } else {
            self.sum_seconds / self.count as f64
        }
    }

    fn observe(&mut self, secs: f64) {
        if self.count == 0 || secs < self.min_seconds {
            self.min_seconds = secs;
        }
        if secs > self.max_seconds {
            self.max_seconds = secs;
        }
        self.count += 1;
        self.sum_seconds += secs;
        if self.buckets.len() != BUCKETS.len() {
            self.buckets = vec![0; BUCKETS.len()];
        }
        for (i, b) in BUCKETS.iter().enumerate() {
            if secs <= *b {
                self.buckets[i] += 1;
            }
        }
    }
}

/// A copy of the registry at one moment.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Snapshot {
    pub counters: BTreeMap<String, u64>,
    pub timings: BTreeMap<String, Timing>,
}

impl Snapshot {
    pub fn counter(&self, name: &str) -> u64 {
        self.counters.get(name).copied().unwrap_or(0)
    }

    /// `numerator / denominator` of two counters, 0 when the denominator is.
    pub fn ratio(&self, numerator: &str, denominator: &str) -> f64 {
        let d = self.counter(denominator);
        if d == 0 {
            0.0
        } else {
            self.counter(numerator) as f64 / d as f64
        }
    }
}

static REGISTRY: LazyLock<Mutex<Snapshot>> = LazyLock::new(|| Mutex::new(Snapshot::default()));

fn with<R>(f: impl FnOnce(&mut Snapshot) -> R) -> R {
    let mut g = REGISTRY.lock().unwrap_or_else(|e| e.into_inner());
    f(&mut g)
}

/// Adds `n` to a counter.
pub fn add(name: &str, n: u64) {
    with(|s| *s.counters.entry(name.to_string()).or_default() += n);
}

static GAUGES: LazyLock<Mutex<std::collections::BTreeMap<String, f64>>> =
    LazyLock::new(Default::default);

/// Sets a gauge: a value that goes up and down.
pub fn set_gauge(name: &str, v: f64) {
    GAUGES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(name.to_string(), v);
}

/// A gauge's last value.
pub fn gauge(name: &str) -> Option<f64> {
    GAUGES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(name)
        .copied()
}

/// Adds one to a counter.
pub fn incr(name: &str) {
    add(name, 1);
}

/// Records a duration.
pub fn observe(name: &str, d: Duration) {
    let secs = d.as_secs_f64();
    with(|s| s.timings.entry(name.to_string()).or_default().observe(secs));
}

/// Times `f` under `name`.
pub fn time<R>(name: &str, f: impl FnOnce() -> R) -> R {
    let start = Instant::now();
    let r = f();
    observe(name, start.elapsed());
    r
}

/// Records the time from its creation to its drop.
pub struct Timer {
    name: String,
    start: Instant,
}

impl Timer {
    pub fn new(name: impl Into<String>) -> Self {
        Timer {
            name: name.into(),
            start: Instant::now(),
        }
    }
}

impl Drop for Timer {
    fn drop(&mut self) {
        observe(&self.name, self.start.elapsed());
    }
}

/// A copy of all counters and timings.
pub fn snapshot() -> Snapshot {
    with(|s| s.clone())
}

/// Clears the registry.
pub fn reset() {
    with(|s| *s = Snapshot::default());
}

fn prom_name(name: &str) -> String {
    let n: String = name
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect();
    format!("newspaper_{n}")
}

/// The registry in the Prometheus text exposition format.
pub fn prometheus() -> String {
    // "name{label=\"x\"}": the labels go after the metric's full name.
    fn split(k: &str) -> (&str, &str) {
        k.split_at(k.find('{').unwrap_or(k.len()))
    }
    // The labels inside the braces, to join with another.
    fn inner(labels: &str) -> &str {
        labels.trim_start_matches('{').trim_end_matches('}')
    }
    let s = snapshot();
    let mut out = String::new();
    let mut last = String::new();
    let mut kind = |out: &mut String, n: &str, t: &str| {
        if n != last {
            out.push_str(&format!("# TYPE {n} {t}\n"));
            last = n.to_string();
        }
    };
    for (k, v) in &s.counters {
        let (name, labels) = split(k);
        let n = format!("{}_total", prom_name(name));
        kind(&mut out, &n, "counter");
        out.push_str(&format!("{n}{labels} {v}\n"));
    }
    for (k, v) in GAUGES.lock().unwrap_or_else(|e| e.into_inner()).iter() {
        let (name, labels) = split(k);
        let n = prom_name(name);
        kind(&mut out, &n, "gauge");
        out.push_str(&format!("{n}{labels} {v}\n"));
    }
    for (k, t) in &s.timings {
        let (name, labels) = split(k);
        let n = format!("{}_seconds", prom_name(name));
        kind(&mut out, &n, "histogram");
        let l = inner(labels);
        let with = |le: &str| {
            if l.is_empty() {
                format!("{{le=\"{le}\"}}")
            } else {
                format!("{{{l},le=\"{le}\"}}")
            }
        };
        for (i, b) in BUCKETS.iter().enumerate() {
            let c = t.buckets.get(i).copied().unwrap_or(0);
            out.push_str(&format!("{n}_bucket{} {c}\n", with(&b.to_string())));
        }
        out.push_str(&format!("{n}_bucket{} {}\n", with("+Inf"), t.count));
        out.push_str(&format!(
            "{n}_sum{labels} {}\n{n}_count{labels} {}\n",
            t.sum_seconds, t.count
        ));
    }
    out
}

/// Plain text report of the registry: counters, then timings with their
/// mean and maximum.
pub fn report(s: &Snapshot) -> String {
    let mut out = String::new();
    if !s.counters.is_empty() {
        out.push_str("counters:\n");
        for (k, v) in &s.counters {
            out.push_str(&format!("  {k:<40} {v}\n"));
        }
    }
    if !s.timings.is_empty() {
        out.push_str("timings:                                    count    mean ms     max ms\n");
        for (k, t) in &s.timings {
            out.push_str(&format!(
                "  {k:<40} {:>7} {:>10.2} {:>10.2}\n",
                t.count,
                t.mean_seconds() * 1000.0,
                t.max_seconds * 1000.0
            ));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn records() {
        incr("test.metrics.counter");
        add("test.metrics.counter", 2);
        observe("test.metrics.timing", Duration::from_millis(3));
        time("test.metrics.timing", || ());
        {
            let _t = Timer::new("test.metrics.timer");
        }
        let s = snapshot();
        assert_eq!(s.counter("test.metrics.counter"), 3);
        let t = &s.timings["test.metrics.timing"];
        assert_eq!(t.count, 2);
        assert!(t.max_seconds >= 0.003);
        assert!(s.timings.contains_key("test.metrics.timer"));
        let p = prometheus();
        assert!(p.contains("newspaper_test_metrics_counter_total 3"));
        set_gauge("test.limit{kind=\"a\"}", 2.0);
        set_gauge("test.limit{kind=\"b\"}", 3.0);
        let p = prometheus();
        assert!(p.contains("newspaper_test_limit{kind=\"a\"} 2\n"), "{p}");
        assert_eq!(p.matches("# TYPE newspaper_test_limit gauge").count(), 1);
        assert!(p.contains("newspaper_test_metrics_timing_seconds_count 2"));
        // Labels go after the full name, joined with the bucket's.
        observe("test.wait{node=\"x\"}", Duration::from_millis(5));
        incr("test.panics{node=\"x\"}");
        let p = prometheus();
        assert!(
            p.contains("newspaper_test_wait_seconds_count{node=\"x\"} 1\n"),
            "{p}"
        );
        assert!(
            p.contains("newspaper_test_wait_seconds_bucket{node=\"x\",le=\"+Inf\"} 1\n"),
            "{p}"
        );
        assert!(
            p.contains("newspaper_test_panics_total{node=\"x\"} 1\n"),
            "{p}"
        );
        assert!(report(&s).contains("test.metrics.counter"));
        assert_eq!(s.ratio("test.metrics.counter", "nope"), 0.0);
    }
}
