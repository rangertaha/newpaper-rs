//! A disk cache of downloaded pages, used by [`crate::network::fetch`].
//!
//! Each successful GET is kept as one gzip file named by the SHA-256 of its
//! URL and request headers. A copy younger than [`crate::Config::cache_ttl`]
//! is used without asking the site; an older one is checked with
//! `If-None-Match` / `If-Modified-Since`, and a `304 Not Modified` answer
//! uses the copy. With a zero TTL (the default) every use is checked, so
//! pages are never stale but are not downloaded twice when unchanged.

use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::network::{FetchRequest, FetchResponse};

/// Largest body kept.
const MAX_BODY: usize = 10 << 20;
/// Headers kept with a copy.
const KEPT: &[&str] = &[
    "content-type",
    "content-language",
    "etag",
    "last-modified",
    "date",
];
/// The cache is trimmed after this many writes.
const TRIM_EVERY: u64 = 256;

static WRITES: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Serialize, Deserialize)]
struct Head {
    url: String,
    final_url: String,
    status: u16,
    headers: Vec<(String, String)>,
    history: Vec<String>,
    /// Seconds since 1970 when it was downloaded or last confirmed.
    at: u64,
}

/// A copy of a page.
#[derive(Debug, Clone)]
pub struct Entry {
    pub response: FetchResponse,
    /// How old it is.
    pub age: Duration,
}

impl Entry {
    /// Headers asking the site whether the page changed since this copy.
    pub fn validators(&self) -> Vec<(String, String)> {
        let mut v = Vec::new();
        if let Some(e) = self.response.header("etag") {
            v.push(("If-None-Match".to_string(), e.to_string()));
        }
        if let Some(m) = self.response.header("last-modified") {
            v.push(("If-Modified-Since".to_string(), m.to_string()));
        }
        v
    }
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// Request headers whose answer is not kept: it may be one user's page
/// (credentials) or not the whole page (conditions, ranges).
const PERSONAL: &[&str] = &[
    "authorization",
    "proxy-authorization",
    "cookie",
    "if-none-match",
    "if-modified-since",
    "if-match",
    "if-unmodified-since",
    "if-range",
    "range",
];

fn personal(name: &str) -> bool {
    PERSONAL.iter().any(|p| name.eq_ignore_ascii_case(p))
}

/// Only plain GETs of pages are kept: no byte limits, which would keep a
/// cut-off body, and no credentials or conditions of the caller's.
pub fn cacheable(req: &FetchRequest) -> bool {
    req.max_bytes.is_none()
        && (req.url.starts_with("http://") || req.url.starts_with("https://"))
        && !req.headers.iter().any(|(k, _)| personal(k))
}

/// [`cacheable`], and no cookies or credentials in the configuration
/// either: what a logged-in user sees is not kept for others.
pub fn cacheable_with(req: &FetchRequest, config: &crate::Config) -> bool {
    cacheable(req) && config.cookies.is_empty() && !config.headers.keys().any(|k| personal(k))
}

/// True if the site asked that the response not be stored.
fn no_store(r: &FetchResponse) -> bool {
    r.header("cache-control").is_some_and(|c| {
        c.split(',')
            .map(|d| d.trim().to_ascii_lowercase())
            .any(|d| d == "no-store" || d == "private")
    })
}

fn path(dir: &Path, req: &FetchRequest) -> PathBuf {
    let mut h = Sha256::new();
    h.update(req.url.as_bytes());
    for (k, v) in &req.headers {
        h.update([0]);
        h.update(k.to_ascii_lowercase().as_bytes());
        h.update([1]);
        h.update(v.as_bytes());
    }
    let hex: String = h.finalize().iter().map(|b| format!("{b:02x}")).collect();
    dir.join(&hex[..2]).join(format!("{}.gz", &hex[2..]))
}

/// The copy of this request's page, if any.
pub fn get(dir: &Path, req: &FetchRequest) -> Option<Entry> {
    let f = std::fs::File::open(path(dir, req)).ok()?;
    let mut r = BufReader::new(flate2::read::GzDecoder::new(f));
    let mut line = String::new();
    r.read_line(&mut line).ok()?;
    let head: Head = serde_json::from_str(&line).ok()?;
    if head.url != req.url {
        return None;
    }
    let mut body = Vec::new();
    r.read_to_end(&mut body).ok()?;
    Some(Entry {
        age: Duration::from_secs(now().saturating_sub(head.at)),
        response: FetchResponse {
            url: head.final_url,
            status: head.status,
            headers: head.headers,
            body,
            history: head.history,
            elapsed: Duration::ZERO,
        },
    })
}

/// Keeps a successful response. Errors are ignored: the cache is optional.
pub fn put(dir: &Path, req: &FetchRequest, r: &FetchResponse, max_bytes: u64) {
    if r.status != 200 || r.body.len() > MAX_BODY || no_store(r) {
        return;
    }
    let head = Head {
        url: req.url.clone(),
        final_url: r.url.clone(),
        status: r.status,
        headers: r
            .headers
            .iter()
            .filter(|(k, _)| KEPT.iter().any(|x| k.eq_ignore_ascii_case(x)))
            .cloned()
            .collect(),
        history: r.history.clone(),
        at: now(),
    };
    let p = path(dir, req);
    let write = || -> std::io::Result<()> {
        std::fs::create_dir_all(p.parent().expect("cache subdirectory"))?;
        // Written aside and renamed, so a reader never sees half a file.
        let tmp = p.with_extension(format!("tmp{}", std::process::id()));
        let mut gz = flate2::write::GzEncoder::new(
            std::fs::File::create(&tmp)?,
            flate2::Compression::fast(),
        );
        serde_json::to_writer(&mut gz, &head)?;
        gz.write_all(b"\n")?;
        gz.write_all(&r.body)?;
        gz.finish()?;
        std::fs::rename(&tmp, &p)
    };
    if let Err(e) = write() {
        log::debug!("cannot cache {}: {e}", req.url);
        return;
    }
    if WRITES.fetch_add(1, Ordering::Relaxed) % TRIM_EVERY == TRIM_EVERY - 1 {
        trim(dir, max_bytes);
    }
}

/// Marks a copy as confirmed now, after a `304 Not Modified`.
pub fn touch(dir: &Path, req: &FetchRequest, e: &Entry) {
    put(dir, req, &e.response, u64::MAX);
}

/// Deletes the oldest copies until the cache holds 90% of `max_bytes`.
pub fn trim(dir: &Path, max_bytes: u64) {
    let mut files: Vec<(SystemTime, u64, PathBuf)> = Vec::new();
    let Ok(subs) = std::fs::read_dir(dir) else {
        return;
    };
    for sub in subs.flatten() {
        let Ok(entries) = std::fs::read_dir(sub.path()) else {
            continue;
        };
        for e in entries.flatten() {
            if let Ok(m) = e.metadata() {
                files.push((m.modified().unwrap_or(UNIX_EPOCH), m.len(), e.path()));
            }
        }
    }
    let mut total: u64 = files.iter().map(|f| f.1).sum();
    if total <= max_bytes {
        return;
    }
    files.sort();
    let goal = max_bytes / 10 * 9;
    for (_, len, p) in files {
        if total <= goal {
            break;
        }
        if std::fs::remove_file(&p).is_ok() {
            total = total.saturating_sub(len);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn response(body: &str) -> FetchResponse {
        FetchResponse {
            url: "https://x.com/a?final".into(),
            status: 200,
            headers: vec![
                ("Content-Type".into(), "text/html".into()),
                ("ETag".into(), "\"v1\"".into()),
                ("Set-Cookie".into(), "secret".into()),
            ],
            body: body.as_bytes().to_vec(),
            history: vec!["https://x.com/a".into()],
            elapsed: Duration::from_millis(5),
        }
    }

    #[test]
    fn keeps_and_returns_pages() {
        let dir = std::env::temp_dir().join(format!("newspaper-cache-{}", std::process::id()));
        let req = FetchRequest::get("https://x.com/a");
        assert!(get(&dir, &req).is_none());
        put(&dir, &req, &response("<p>hello</p>"), u64::MAX);
        let e = get(&dir, &req).unwrap();
        assert_eq!(e.response.body, b"<p>hello</p>");
        assert_eq!(e.response.url, "https://x.com/a?final");
        assert!(e.age < Duration::from_secs(5));
        // Only the headers that matter are kept, never cookies.
        assert!(e.response.header("set-cookie").is_none());
        assert_eq!(
            e.validators(),
            vec![("If-None-Match".to_string(), "\"v1\"".to_string())]
        );
        // Other headers are another page.
        let mut other = req.clone();
        other.headers.push(("Accept-Language".into(), "de".into()));
        assert!(get(&dir, &other).is_none());
        // Errors and cut-off bodies are not kept.
        let mut gone = response("x");
        gone.status = 404;
        put(&dir, &FetchRequest::get("https://x.com/b"), &gone, u64::MAX);
        assert!(get(&dir, &FetchRequest::get("https://x.com/b")).is_none());
        let mut part = req.clone();
        part.max_bytes = Some(10);
        assert!(!cacheable(&part));
        // Trimming deletes the oldest copies.
        trim(&dir, 1);
        assert!(get(&dir, &req).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
