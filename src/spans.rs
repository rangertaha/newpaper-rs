//! Per-article traces: each article's way through the service, from the
//! link found to the row saved, as spans with start and end times.
//!
//! An article's trace is opened when its link is queued ([`begin`]), gets
//! a span for each stage ([`span`], [`Timer`]) and is closed with its
//! outcome ([`finish`]). Closed traces are kept at the configured sample
//! rate, and always when the outcome is an error; kept ones are written
//! as JSON lines to a file and, when an endpoint is set, sent in the
//! OpenTelemetry format (OTLP/HTTP JSON) to `<endpoint>/v1/traces`.
//!
//! One line per span:
//! `{"trace_id","span_id","parent_id","name","start_unix_nano","end_unix_nano","attrs":{..}}`,
//! `parent_id` empty for the root, named `article`. Stages: `discover`,
//! `queue_wait`, `throttle_wait`, `fetch`, `extract`, `enrich`, `match`,
//! `save`. Attributes: `site`, `page_type`, `outcome`, `cache`.
//!
//! Without [`install`] every call does nothing.

use std::collections::HashMap;
use std::io::Write;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock, mpsc};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Where and how much to trace.
#[derive(Debug, Clone, Default)]
pub struct TraceSettings {
    /// Share of articles traced, 0 to 1; errors are always kept.
    pub sample: f64,
    /// File the spans are appended to, one JSON object a line.
    pub file: Option<PathBuf>,
    /// OTLP/HTTP collector, e.g. `http://localhost:4318`.
    pub endpoint: Option<String>,
}

/// Open traces kept at most; the oldest are dropped past it.
const MAX_OPEN: usize = 100_000;
/// An open trace left this long is dropped unwritten.
const MAX_AGE: Duration = Duration::from_secs(3600);

#[derive(Debug, Clone)]
struct Span {
    span_id: String,
    name: String,
    start: u128,
    end: u128,
    attrs: Vec<(String, String)>,
}

#[derive(Debug)]
struct Trace {
    trace_id: String,
    root_id: String,
    site: String,
    start: u128,
    spans: Vec<Span>,
}

struct Tracer {
    sample: f64,
    open: Mutex<HashMap<String, Trace>>,
    out: Mutex<mpsc::Sender<Vec<serde_json::Value>>>,
}

static TRACER: OnceLock<Tracer> = OnceLock::new();

fn nanos(t: SystemTime) -> u128 {
    t.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_nanos())
}

fn hex_id(bytes: usize) -> String {
    (0..bytes)
        .map(|_| format!("{:02x}", rand::random::<u8>()))
        .collect()
}

/// Starts tracing; later calls change nothing. Off when `sample` is 0
/// and nothing is to be written.
pub fn install(s: TraceSettings) {
    if s.file.is_none() && s.endpoint.is_none() {
        return;
    }
    let (tx, rx) = mpsc::channel::<Vec<serde_json::Value>>();
    let sample = s.sample.clamp(0.0, 1.0);
    if TRACER
        .set(Tracer {
            sample,
            open: Mutex::new(HashMap::new()),
            out: Mutex::new(tx),
        })
        .is_err()
    {
        return;
    }
    let _ = std::thread::Builder::new()
        .name("spans".into())
        .spawn(move || writer(rx, s.file, s.endpoint));
}

/// Whether traces are being taken.
pub fn enabled() -> bool {
    TRACER.get().is_some()
}

fn writer(
    rx: mpsc::Receiver<Vec<serde_json::Value>>,
    file: Option<PathBuf>,
    endpoint: Option<String>,
) {
    let mut f = file.and_then(|p| {
        if let Some(dir) = p.parent().filter(|d| !d.as_os_str().is_empty()) {
            let _ = std::fs::create_dir_all(dir);
        }
        std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&p)
            .map_err(|e| log::warn!("cannot write traces to {}: {e}", p.display()))
            .ok()
    });
    let http = endpoint.as_ref().and_then(|_| {
        reqwest::blocking::Client::builder()
            .timeout(Duration::from_secs(10))
            .build()
            .ok()
    });
    let mut batch: Vec<serde_json::Value> = Vec::new();
    loop {
        let got = rx.recv_timeout(Duration::from_secs(5));
        let closed = matches!(got, Err(mpsc::RecvTimeoutError::Disconnected));
        if let Ok(spans) = got {
            if let Some(f) = f.as_mut() {
                let mut buf = Vec::new();
                for s in &spans {
                    let _ = serde_json::to_writer(&mut buf, s);
                    buf.push(b'\n');
                }
                let _ = f.write_all(&buf);
            }
            if http.is_some() {
                batch.extend(spans);
            }
            if batch.len() < 512 && !closed {
                continue;
            }
        }
        if let (Some(c), Some(e)) = (&http, &endpoint)
            && !batch.is_empty()
        {
            let body = otlp(&batch);
            let url = format!("{}/v1/traces", e.trim_end_matches('/'));
            if let Err(err) = c
                .post(&url)
                .header("content-type", "application/json")
                .body(body.to_string())
                .send()
            {
                log::debug!("cannot send traces to {url}: {err}");
                crate::metrics::incr("spans.export_errors");
            }
            batch.clear();
        }
        if closed {
            return;
        }
    }
}

/// Spans as an OTLP/HTTP JSON request body.
fn otlp(spans: &[serde_json::Value]) -> serde_json::Value {
    use serde_json::json;
    let spans: Vec<_> = spans
        .iter()
        .map(|s| {
            let attrs: Vec<_> = s["attrs"]
                .as_object()
                .map(|m| {
                    m.iter()
                        .map(|(k, v)| json!({"key": k, "value": {"stringValue": v.as_str().unwrap_or_default()}}))
                        .collect()
                })
                .unwrap_or_default();
            let error = s["attrs"]["outcome"]
                .as_str()
                .is_some_and(is_error);
            json!({
                "traceId": s["trace_id"], "spanId": s["span_id"],
                "parentSpanId": s["parent_id"], "name": s["name"], "kind": 1,
                "startTimeUnixNano": s["start_unix_nano"].to_string().trim_matches('"'),
                "endTimeUnixNano": s["end_unix_nano"].to_string().trim_matches('"'),
                "attributes": attrs,
                "status": {"code": if error { 2 } else { 1 }},
            })
        })
        .collect();
    json!({"resourceSpans": [{
        "resource": {"attributes": [{"key": "service.name", "value": {"stringValue": "newspaperd"}}]},
        "scopeSpans": [{"scope": {"name": "newsr"}, "spans": spans}],
    }]})
}

/// Outcomes kept whatever the sample rate.
fn is_error(outcome: &str) -> bool {
    outcome.starts_with("error") || outcome.starts_with("fetch_") || outcome.starts_with("http_")
}

/// Opens the trace of the article at `url`, unless it is open already.
pub fn begin(url: &str, site: &str) {
    let Some(t) = TRACER.get() else { return };
    let now = nanos(SystemTime::now());
    let mut open = t.open.lock().unwrap_or_else(|e| e.into_inner());
    if open.contains_key(url) {
        return;
    }
    if open.len() >= MAX_OPEN {
        let cutoff = now.saturating_sub(MAX_AGE.as_nanos());
        open.retain(|_, tr| tr.start > cutoff);
        if open.len() >= MAX_OPEN {
            crate::metrics::incr("spans.dropped");
            return;
        }
    }
    open.insert(
        url.to_string(),
        Trace {
            trace_id: hex_id(16),
            root_id: hex_id(8),
            site: site.to_string(),
            start: now,
            spans: Vec::new(),
        },
    );
}

/// Adds a finished stage to the open trace of `url`; nothing if none.
pub fn span(url: &str, name: &str, start: SystemTime, end: SystemTime, attrs: &[(&str, &str)]) {
    let Some(t) = TRACER.get() else { return };
    let mut open = t.open.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(tr) = open.get_mut(url) {
        tr.spans.push(Span {
            span_id: hex_id(8),
            name: name.to_string(),
            start: nanos(start),
            end: nanos(end).max(nanos(start)),
            attrs: attrs
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
        });
    }
}

/// Times a stage of the article at `url` until dropped (or [`Timer::end`]).
pub struct Timer {
    url: String,
    name: &'static str,
    start: SystemTime,
    attrs: Vec<(&'static str, String)>,
}

impl Timer {
    pub fn new(url: &str, name: &'static str) -> Self {
        Timer {
            url: if enabled() {
                url.to_string()
            } else {
                String::new()
            },
            name,
            start: SystemTime::now(),
            attrs: Vec::new(),
        }
    }

    /// Adds an attribute to the span.
    pub fn attr(&mut self, k: &'static str, v: impl Into<String>) {
        self.attrs.push((k, v.into()));
    }

    pub fn end(self) {}
}

impl Drop for Timer {
    fn drop(&mut self) {
        if !enabled() {
            return;
        }
        let attrs: Vec<(&str, &str)> = self.attrs.iter().map(|(k, v)| (*k, v.as_str())).collect();
        span(&self.url, self.name, self.start, SystemTime::now(), &attrs);
    }
}

/// Closes the trace of `url` with its outcome (`saved`, `duplicate`,
/// `rejected`, `fetch_error`, `http_404`, `error`...) and writes it if
/// sampled. Nothing if it is not open.
pub fn finish(url: &str, outcome: &str) {
    let Some(t) = TRACER.get() else { return };
    let Some(tr) = t.open.lock().unwrap_or_else(|e| e.into_inner()).remove(url) else {
        return;
    };
    crate::metrics::incr(&format!("spans.outcome.{outcome}"));
    if !is_error(outcome) && rand::random::<f64>() >= t.sample {
        return;
    }
    let end = nanos(SystemTime::now()).max(tr.spans.iter().map(|s| s.end).max().unwrap_or(0));
    let line = |id: &str,
                parent: &str,
                name: &str,
                start: u128,
                end: u128,
                attrs: serde_json::Map<String, serde_json::Value>| {
        serde_json::json!({
            "trace_id": tr.trace_id, "span_id": id, "parent_id": parent, "name": name,
            "start_unix_nano": start as u64, "end_unix_nano": end as u64, "attrs": attrs,
        })
    };
    let mut root = serde_json::Map::new();
    root.insert("site".into(), tr.site.clone().into());
    root.insert("page_type".into(), "article".into());
    root.insert("outcome".into(), outcome.into());
    let mut out = vec![line(&tr.root_id, "", "article", tr.start, end, root)];
    for s in &tr.spans {
        let mut a = serde_json::Map::new();
        a.insert("site".into(), tr.site.clone().into());
        for (k, v) in &s.attrs {
            a.insert(k.clone(), v.clone().into());
        }
        out.push(line(&s.span_id, &tr.root_id, &s.name, s.start, s.end, a));
    }
    let _ = t.out.lock().unwrap_or_else(|e| e.into_inner()).send(out);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_article_trace_is_written_as_spans_under_one_root() {
        let dir = std::env::temp_dir().join(format!("np-spans-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let file = dir.join("spans.jsonl");
        install(TraceSettings {
            sample: 1.0,
            file: Some(file.clone()),
            endpoint: None,
        });
        // Other tests may trace at the same time: only this site counts.
        let url = "https://spans-test.example/2026/12/16/story.html";
        begin(url, "spans-test.example");
        let t0 = SystemTime::now();
        span(url, "queue_wait", t0, t0 + Duration::from_millis(5), &[]);
        {
            let mut f = Timer::new(url, "fetch");
            f.attr("cache", "miss");
        }
        finish(url, "saved");
        // Not open: ignored.
        span("https://ex.com/other", "fetch", t0, t0, &[]);
        finish("https://ex.com/other", "saved");
        let mut text = String::new();
        for _ in 0..100 {
            text = std::fs::read_to_string(&file).unwrap_or_default();
            if text.matches("spans-test.example").count() >= 3 {
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        let lines: Vec<serde_json::Value> = text
            .lines()
            .map(|l| serde_json::from_str::<serde_json::Value>(l).unwrap())
            .filter(|v| v["attrs"]["site"] == "spans-test.example")
            .collect();
        assert_eq!(lines.len(), 3, "{text}");
        let root = &lines[0];
        assert_eq!(root["name"], "article");
        assert_eq!(root["parent_id"], "");
        assert_eq!(root["trace_id"].as_str().unwrap().len(), 32);
        assert_eq!(root["span_id"].as_str().unwrap().len(), 16);
        assert_eq!(root["attrs"]["outcome"], "saved");
        for s in &lines[1..] {
            assert_eq!(s["trace_id"], root["trace_id"]);
            assert_eq!(s["parent_id"], root["span_id"]);
            assert_eq!(s["attrs"]["site"], "spans-test.example");
        }
        assert_eq!(lines[2]["attrs"]["cache"], "miss");
        let body = otlp(&lines);
        assert_eq!(
            body["resourceSpans"][0]["scopeSpans"][0]["spans"]
                .as_array()
                .unwrap()
                .len(),
            3
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
