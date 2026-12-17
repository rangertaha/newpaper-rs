//! One resolver for every fetch: answers and missing names are kept five
//! minutes, and the lookups in flight follow the resolver's health the way
//! a TCP window does (halved when it times out, grown by `1/limit` per
//! answer, between 4 and 256), so thousands of new sites don't drown a home
//! router's resolver and get called dead for it.

use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr, ToSocketAddrs};
use std::sync::{Arc, Condvar, LazyLock, Mutex};
use std::time::{Duration, Instant};

use crate::metrics;

/// How long an answer, or a name that does not exist, is kept.
const TTL: Duration = Duration::from_secs(300);
const MIN_WINDOW: f64 = 4.0;
const MAX_WINDOW: f64 = 256.0;

/// Why a lookup failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Failure {
    /// The name does not exist (or has no address).
    NoName(String),
    /// The resolver failed to answer: worth asking again later.
    Resolver(String),
}

impl std::fmt::Display for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Failure::NoName(e) => write!(f, "dns: no such host: {e}"),
            Failure::Resolver(e) => write!(f, "dns: resolver failed: {e}"),
        }
    }
}

type Answer = Result<Arc<Vec<IpAddr>>, Failure>;

struct Window {
    limit: f64,
    in_flight: usize,
}

static CACHE: LazyLock<Mutex<HashMap<String, (Instant, Answer)>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));
static WINDOW: LazyLock<(Mutex<Window>, Condvar)> = LazyLock::new(|| {
    (
        Mutex::new(Window {
            limit: 32.0,
            in_flight: 0,
        }),
        Condvar::new(),
    )
});

/// The addresses of `host`, from the cache when fresh.
pub fn lookup(host: &str) -> Answer {
    let host = host.trim_start_matches('[').trim_end_matches(']');
    if let Ok(ip) = host.parse::<IpAddr>() {
        return Ok(Arc::new(vec![ip]));
    }
    let key = host.to_ascii_lowercase();
    if let Some((at, a)) = CACHE.lock().unwrap_or_else(|e| e.into_inner()).get(&key)
        && at.elapsed() < TTL
    {
        metrics::incr("dns.cached");
        return a.clone();
    }
    let mut a = ask(&key);
    if matches!(a, Err(Failure::Resolver(_))) {
        // The resolver, not the name: once more after it had a moment.
        std::thread::sleep(Duration::from_secs(2));
        a = ask(&key);
    }
    if !matches!(a, Err(Failure::Resolver(_))) {
        let mut c = CACHE.lock().unwrap_or_else(|e| e.into_inner());
        if c.len() > 100_000 {
            c.retain(|_, (at, _)| at.elapsed() < TTL);
        }
        c.insert(key, (Instant::now(), a.clone()));
    }
    a
}

/// One lookup through the window.
fn ask(host: &str) -> Answer {
    let (m, cv) = &*WINDOW;
    {
        let mut w = m.lock().unwrap_or_else(|e| e.into_inner());
        while w.in_flight as f64 >= w.limit.floor() {
            w = cv.wait(w).unwrap_or_else(|e| e.into_inner());
        }
        w.in_flight += 1;
    }
    let res = (host, 0u16).to_socket_addrs();
    let a = match res {
        Ok(addrs) => {
            let ips: Vec<IpAddr> = addrs.map(|s| s.ip()).collect();
            if ips.is_empty() {
                Err(Failure::NoName(host.to_string()))
            } else {
                Ok(Arc::new(ips))
            }
        }
        Err(e) => Err(classify(&e.to_string())),
    };
    let mut w = m.lock().unwrap_or_else(|e| e.into_inner());
    w.in_flight -= 1;
    w.limit = step(w.limit, &a);
    metrics::set_gauge("dns.window", w.limit);
    cv.notify_all();
    metrics::incr(match &a {
        Ok(_) => "dns.answers",
        Err(Failure::NoName(_)) => "dns.no_name",
        Err(Failure::Resolver(_)) => "dns.resolver_failures",
    });
    a
}

/// The window after one lookup.
fn step(limit: f64, a: &Answer) -> f64 {
    match a {
        Err(Failure::Resolver(_)) => (limit / 2.0).max(MIN_WINDOW),
        _ => (limit + 1.0 / limit).min(MAX_WINDOW),
    }
}

/// getaddrinfo's messages: a missing name, or a resolver that failed.
fn classify(msg: &str) -> Failure {
    let m = msg.to_ascii_lowercase();
    if m.contains("temporary failure")
        || m.contains("try again")
        || m.contains("timed out")
        || m.contains("server failure")
        || m.contains("system error")
    {
        Failure::Resolver(msg.to_string())
    } else {
        Failure::NoName(msg.to_string())
    }
}

/// reqwest's side: its connections resolve through [`lookup`].
pub struct Resolver;

impl reqwest::dns::Resolve for Resolver {
    fn resolve(&self, name: reqwest::dns::Name) -> reqwest::dns::Resolving {
        let host = name.as_str().to_string();
        // Nearly always a cache hit (the guard looked the host up just
        // before); a miss runs on a thread of its own, since this runs on
        // the client's one network thread and a slow lookup would stall
        // every request on it.
        if let Some(a) = cached(&host) {
            return Box::pin(std::future::ready(addrs(a)));
        }
        let slot = Arc::new(Mutex::new(Pending::default()));
        let theirs = Arc::clone(&slot);
        std::thread::spawn(move || {
            let a = lookup(&host);
            let mut p = theirs.lock().unwrap_or_else(|e| e.into_inner());
            p.answer = Some(a);
            if let Some(w) = p.waker.take() {
                w.wake();
            }
        });
        Box::pin(Lookup(slot))
    }
}

#[derive(Default)]
struct Pending {
    answer: Option<Answer>,
    waker: Option<std::task::Waker>,
}

struct Lookup(Arc<Mutex<Pending>>);

impl std::future::Future for Lookup {
    type Output = Result<reqwest::dns::Addrs, Box<dyn std::error::Error + Send + Sync>>;

    fn poll(
        self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Self::Output> {
        let mut p = self.0.lock().unwrap_or_else(|e| e.into_inner());
        match p.answer.take() {
            Some(a) => std::task::Poll::Ready(addrs(a)),
            None => {
                p.waker = Some(cx.waker().clone());
                std::task::Poll::Pending
            }
        }
    }
}

fn addrs(a: Answer) -> Result<reqwest::dns::Addrs, Box<dyn std::error::Error + Send + Sync>> {
    match a {
        Ok(ips) => {
            let addrs: Vec<SocketAddr> = ips.iter().map(|ip| SocketAddr::new(*ip, 0)).collect();
            Ok(Box::new(addrs.into_iter()) as reqwest::dns::Addrs)
        }
        Err(e) => Err(Box::new(std::io::Error::other(e.to_string()))),
    }
}

/// A fresh cached answer for `host`, if any.
fn cached(host: &str) -> Option<Answer> {
    let host = host.trim_start_matches('[').trim_end_matches(']');
    if let Ok(ip) = host.parse::<IpAddr>() {
        return Some(Ok(Arc::new(vec![ip])));
    }
    let c = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    c.get(&host.to_ascii_lowercase())
        .filter(|(at, _)| at.elapsed() < TTL)
        .map(|(_, a)| a.clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_window_halves_on_failures_and_grows_slowly() {
        let fail: Answer = Err(Failure::Resolver("timed out".into()));
        let ok: Answer = Ok(Arc::new(vec![]));
        assert_eq!(step(32.0, &fail), 16.0);
        assert_eq!(step(5.0, &fail), MIN_WINDOW);
        let mut l = 4.0;
        for _ in 0..100 {
            l = step(l, &ok);
        }
        assert!(l > 14.0 && l < 16.0, "{l}");
        assert_eq!(step(MAX_WINDOW, &ok), MAX_WINDOW);
    }

    #[test]
    fn missing_names_differ_from_failing_resolvers() {
        assert!(matches!(
            classify("failed to lookup address information: Name or service not known"),
            Failure::NoName(_)
        ));
        assert!(matches!(
            classify("failed to lookup address information: Temporary failure in name resolution"),
            Failure::Resolver(_)
        ));
    }

    #[test]
    fn addresses_need_no_lookup() {
        assert_eq!(
            *lookup("127.0.0.1").unwrap(),
            vec!["127.0.0.1".parse::<IpAddr>().unwrap()]
        );
        assert_eq!(lookup("[::1]").unwrap().len(), 1);
        assert!(lookup("no-such-host.invalid").is_err());
    }
}
