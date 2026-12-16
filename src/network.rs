//! HTTP downloads behind the [`Fetcher`] trait, with a guard against
//! private hosts, binary content detection and charset decoding.

use std::collections::HashMap;
use std::fmt::Debug;
use std::io::Read;
use std::net::{IpAddr, ToSocketAddrs};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

use rayon::prelude::*;
use regex::bytes::Regex as BytesRegex;

use crate::config::Config;
use crate::error::{Error, Result};
use crate::metrics;
use crate::urls;

/// Largest page body read, in bytes.
pub const MAX_BODY_BYTES: usize = 20 * 1024 * 1024;
const MAX_REDIRECTS: usize = 10;

/// What to download.
#[derive(Debug, Clone, Default)]
pub struct FetchRequest {
    pub url: String,
    /// Extra headers for this request only (e.g. `Referer`).
    pub headers: Vec<(String, String)>,
    /// Stop reading the body after this many bytes.
    pub max_bytes: Option<usize>,
    /// Override the configured timeout.
    pub timeout: Option<Duration>,
    /// Accept bodies that are not text.
    pub allow_binary: bool,
}

impl FetchRequest {
    pub fn get(url: &str) -> Self {
        FetchRequest {
            url: url.to_string(),
            ..Default::default()
        }
    }
}

/// A downloaded response.
#[derive(Debug, Clone, Default)]
pub struct FetchResponse {
    /// The URL after redirects.
    pub url: String,
    pub status: u16,
    /// Header names are lowercase.
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
    /// URLs redirected through, in order.
    pub history: Vec<String>,
    pub elapsed: Duration,
}

impl FetchResponse {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }

    pub fn content_type(&self) -> Option<&str> {
        self.header("content-type")
    }

    /// The body decoded to text; see [`decode_html`].
    pub fn text(&self) -> String {
        decode_html(&self.body, self.content_type())
    }
}

/// Downloads pages. Implement it to use another HTTP client, a cache, a
/// headless browser or fixtures in tests, and set it in
/// [`Config::fetcher`].
pub trait Fetcher: Send + Sync + Debug {
    fn fetch(&self, req: &FetchRequest, config: &Config) -> Result<FetchResponse>;
}

/// The default [`Fetcher`], on reqwest with rustls.
#[derive(Debug, Default, Clone)]
pub struct HttpFetcher;

type ClientKey = (u128, Option<String>, bool, Option<std::path::PathBuf>);

static CLIENTS: LazyLock<Mutex<HashMap<ClientKey, reqwest::blocking::Client>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

fn client(config: &Config, timeout: Duration) -> Result<reqwest::blocking::Client> {
    let key = (
        timeout.as_millis(),
        config.proxy.clone(),
        config.verify_ssl,
        config.ca_certificate.clone(),
    );
    let mut cache = CLIENTS.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(c) = cache.get(&key) {
        return Ok(c.clone());
    }
    let mut b = reqwest::blocking::Client::builder()
        .timeout(timeout)
        .redirect(reqwest::redirect::Policy::none())
        .danger_accept_invalid_certs(!config.verify_ssl);
    if let Some(p) = &config.proxy {
        b = b.proxy(reqwest::Proxy::all(p)?);
    }
    // Also the variable most TLS clients read for extra authorities.
    let env_ca = std::env::var_os("SSL_CERT_FILE").map(std::path::PathBuf::from);
    if let Some(path) = config.ca_certificate.as_ref().or(env_ca.as_ref()) {
        let pem = std::fs::read(path)?;
        for cert in reqwest::Certificate::from_pem_bundle(&pem)? {
            b = b.add_root_certificate(cert);
        }
    }
    let c = b.build()?;
    cache.insert(key, c.clone());
    Ok(c)
}

fn is_global_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let o = v4.octets();
            !(v4.is_private()
                || v4.is_loopback()
                || v4.is_link_local()
                || v4.is_broadcast()
                || v4.is_documentation()
                || v4.is_unspecified()
                || o[0] == 0
                || (o[0] == 100 && (o[1] & 0xc0) == 64) // shared address space
                || (o[0] == 192 && o[1] == 0 && o[2] == 0)
                || (o[0] == 198 && (o[1] & 0xfe) == 18) // benchmarking
                || o[0] >= 240)
        }
        IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                return is_global_ip(IpAddr::V4(v4));
            }
            let s = v6.segments();
            !(v6.is_loopback()
                || v6.is_unspecified()
                || (s[0] & 0xfe00) == 0xfc00 // unique local
                || (s[0] & 0xffc0) == 0xfe80 // link local
                || (s[0] == 0x2001 && s[1] == 0x0db8) // documentation
                || (s[0] & 0xff00) == 0xff00) // multicast
        }
    }
}

/// True if `url` is http(s) and every address its host resolves to is a
/// public one.
pub fn is_public_url(url: &str) -> bool {
    let Ok(u) = url::Url::parse(url) else {
        return false;
    };
    if !matches!(u.scheme(), "http" | "https") {
        return false;
    }
    let Some(host) = u.host_str() else {
        return false;
    };
    let host = host.trim_start_matches('[').trim_end_matches(']');
    if let Ok(ip) = host.parse::<IpAddr>() {
        return is_global_ip(ip);
    }
    let port = u.port_or_known_default().unwrap_or(80);
    match (host, port).to_socket_addrs() {
        Ok(addrs) => {
            let addrs: Vec<_> = addrs.collect();
            !addrs.is_empty() && addrs.iter().all(|a| is_global_ip(a.ip()))
        }
        Err(_) => false,
    }
}

/// Returns an error unless `url` is public or private hosts are allowed.
pub fn ensure_public(url: &str, config: &Config) -> Result<()> {
    if config.allow_private_hosts || is_public_url(url) {
        Ok(())
    } else {
        metrics::incr("fetch.blocked_private");
        Err(Error::PrivateHost(url.to_string()))
    }
}

/// True if the response holds binary data (PDF, images, archives...).
pub fn is_binary(resp: &FetchResponse) -> bool {
    if let Some(ct) = resp.content_type() {
        let ct = ct.to_ascii_lowercase();
        if ct.starts_with("application")
            && !ct.contains("json")
            && !ct.contains("xml")
            && !ct.contains("javascript")
        {
            return true;
        }
        if ["image", "video", "audio", "font"]
            .iter()
            .any(|p| ct.starts_with(p))
        {
            return true;
        }
    }
    if resp
        .header("content-disposition")
        .is_some_and(|d| d.to_ascii_lowercase().contains("attachment"))
    {
        return true;
    }
    let head = &resp.body[..resp.body.len().min(1000)];
    if head.is_empty() {
        return false;
    }
    let text = String::from_utf8_lossy(head);
    if text.contains("<html") || text.contains("<HTML") {
        return false;
    }
    let chars: Vec<char> = text.chars().collect();
    let printable = chars
        .iter()
        .filter(|&&c| (31 < c as u32 && (c as u32) < 128) || matches!(c, '\t' | '\n' | '\r'))
        .count();
    let non_ascii_text = chars
        .iter()
        .filter(|&&c| c as u32 >= 128 && c != '\u{fffd}')
        .count();
    // Unlike newspaper4k, letters outside ASCII count as text, so pages in
    // other scripts are not taken for binary data.
    ((printable + non_ascii_text) as f64 / chars.len() as f64) < 0.6
}

impl Fetcher for HttpFetcher {
    fn fetch(&self, req: &FetchRequest, config: &Config) -> Result<FetchResponse> {
        let start = Instant::now();
        let timeout = req.timeout.unwrap_or(config.request_timeout);
        let client = client(config, timeout)?;
        let mut url = req.url.clone();
        let mut history = Vec::new();
        loop {
            ensure_public(&url, config)?;
            let mut rb = client.get(&url);
            for (k, v) in &config.headers {
                if k.eq_ignore_ascii_case("user-agent") && v == crate::config::RANDOM_USER_AGENT {
                    rb = rb.header(k.as_str(), browser_user_agent(&url));
                } else {
                    rb = rb.header(k.as_str(), v.as_str());
                }
            }
            for (k, v) in &req.headers {
                rb = rb.header(k.as_str(), v.as_str());
            }
            if !config.cookies.is_empty() {
                let c: Vec<String> = config
                    .cookies
                    .iter()
                    .map(|(k, v)| format!("{k}={v}"))
                    .collect();
                rb = rb.header("Cookie", c.join("; "));
            }
            let resp = rb.send()?;
            let status = resp.status().as_u16();
            if resp.status().is_redirection()
                && config.allow_redirects
                && history.len() < MAX_REDIRECTS
                && let Some(loc) = resp.headers().get("location").and_then(|v| v.to_str().ok())
            {
                let next = urls::urljoin(&url, loc);
                history.push(url);
                url = next;
                continue;
            }
            let headers: Vec<(String, String)> = resp
                .headers()
                .iter()
                .map(|(k, v)| {
                    (
                        k.as_str().to_ascii_lowercase(),
                        String::from_utf8_lossy(v.as_bytes()).to_string(),
                    )
                })
                .collect();
            let limit = req.max_bytes.unwrap_or(MAX_BODY_BYTES);
            let mut body = Vec::new();
            resp.take(limit as u64).read_to_end(&mut body)?;
            let out = FetchResponse {
                url,
                status,
                headers,
                body,
                history,
                elapsed: start.elapsed(),
            };
            if !req.allow_binary && !config.allow_binary_content && is_binary(&out) {
                metrics::incr("fetch.binary");
                return Err(Error::BinaryData(out.url));
            }
            return Ok(out);
        }
    }
}

/// Downloads with the configured fetcher, recording metrics and the
/// latency and status per host in the site profiles.
pub fn fetch(req: &FetchRequest, config: &Config) -> Result<FetchResponse> {
    let fetcher: Arc<dyn Fetcher> = config
        .fetcher
        .clone()
        .unwrap_or_else(|| Arc::new(HttpFetcher));
    let host = urls::tld_extract(&req.url);
    let site = format!("{}.{}", host.domain, host.suffix);
    let mut req = req.clone();
    if req.timeout.is_none()
        && let Some(t) = config.profiles.fetch_timeout(&site, config.request_timeout)
    {
        req.timeout = Some(t);
    }
    let start = Instant::now();
    let res = fetcher.fetch(&req, config);
    let elapsed = start.elapsed();
    metrics::observe("fetch", elapsed);
    match &res {
        Ok(r) => {
            metrics::incr("fetch.ok");
            if r.status >= 400 {
                metrics::incr(&format!("fetch.status_{}xx", r.status / 100));
            }
            metrics::add("fetch.bytes", r.body.len() as u64);
            config.profiles.record_fetch(&site, elapsed, Some(r.status));
        }
        Err(e) => {
            metrics::incr("fetch.error");
            if !matches!(e, Error::PrivateHost(_) | Error::Robots(_)) {
                config.profiles.record_fetch(&site, elapsed, None);
            }
        }
    }
    res
}

/// Decodes HTML bytes: a byte order mark, then the `charset` of the
/// Content-Type header, then a `<meta charset>` in the first 4 KiB, then a
/// guess from the bytes.
pub fn decode_html(body: &[u8], content_type: Option<&str>) -> String {
    if let Some((enc, bom)) = encoding_rs::Encoding::for_bom(body) {
        return enc.decode_without_bom_handling(&body[bom..]).0.into_owned();
    }
    static CHARSET: LazyLock<regex::Regex> =
        LazyLock::new(|| regex::Regex::new(r#"(?i)charset\s*=\s*["']?([\w\-:]+)"#).unwrap());
    static META: LazyLock<BytesRegex> = LazyLock::new(|| {
        BytesRegex::new(r#"(?i)<meta[^>]+charset\s*=\s*["']?([\w\-:]+)"#).unwrap()
    });
    let label = content_type
        .and_then(|ct| CHARSET.captures(ct).map(|c| c[1].to_string()))
        .or_else(|| {
            META.captures(&body[..body.len().min(4096)])
                .map(|c| String::from_utf8_lossy(&c[1]).to_string())
        });
    let enc = label
        .and_then(|l| encoding_rs::Encoding::for_label(l.as_bytes()))
        .unwrap_or_else(|| {
            if std::str::from_utf8(body).is_ok() {
                encoding_rs::UTF_8
            } else {
                let mut d = chardetng::EncodingDetector::new(chardetng::Iso2022JpDetection::Deny);
                d.feed(body, true);
                d.guess(None, chardetng::Utf8Detection::Allow)
            }
        });
    enc.decode_without_bom_handling(body).0.into_owned()
}

fn html_from(resp: &FetchResponse, config: &Config) -> String {
    if let Some(ct) = resp.content_type()
        && let Some(html) = config.ignored_content_types_defaults.get(ct)
    {
        return html.clone();
    }
    resp.text()
}

/// The page at `url` as text with its status and redirect history.
pub fn get_html_status(url: &str, config: &Config) -> Result<(String, u16, Vec<String>)> {
    let resp = fetch(&FetchRequest::get(url), config)?;
    if resp.status != 200 {
        log::warn!("bad status code {} on URL: {url}", resp.status);
    }
    Ok((html_from(&resp, config), resp.status, resp.history))
}

/// The page at `url` as text. HTTP errors give an error when
/// `http_success_only` is set and an empty string otherwise.
pub fn get_html(url: &str, config: &Config) -> Result<String> {
    let (html, status, _) = get_html_status(url, config)?;
    if status >= 400 {
        if config.http_success_only {
            return Err(Error::Article(format!(
                "http error when downloading {url}. Status code: {status}"
            )));
        }
        return Ok(String::new());
    }
    Ok(html)
}

/// The text of a response already downloaded, or `None` for HTTP errors.
pub fn response_html(resp: &FetchResponse, config: &Config) -> Option<String> {
    (resp.status < 400).then(|| html_from(resp, config))
}

/// Downloads `urls` on `config.number_threads` threads; failed downloads
/// are `None`. The order of the results is that of `urls`.
pub fn multithread_request(urls: &[String], config: &Config) -> Vec<Option<FetchResponse>> {
    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(config.number_threads.max(1))
        .build();
    let run = || {
        urls.par_iter()
            .map(|u| match fetch(&FetchRequest::get(u), config) {
                Ok(r) => Some(r),
                Err(e) => {
                    log::warn!("download error {e} on URL: {u}");
                    None
                }
            })
            .collect()
    };
    match pool {
        Ok(p) => p.install(run),
        Err(_) => run(),
    }
}

/// Current desktop browsers' User-Agents: Chrome, Edge, Firefox and Safari
/// on Windows, macOS and Linux.
const BROWSERS: &[&str] = &[
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/143.0.0.0 Safari/537.36",
    "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/143.0.0.0 Safari/537.36",
    "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/143.0.0.0 Safari/537.36",
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/142.0.0.0 Safari/537.36",
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/143.0.0.0 Safari/537.36 Edg/143.0.0.0",
    "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/143.0.0.0 Safari/537.36 Edg/143.0.0.0",
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64; rv:146.0) Gecko/20100101 Firefox/146.0",
    "Mozilla/5.0 (Macintosh; Intel Mac OS X 10.15; rv:146.0) Gecko/20100101 Firefox/146.0",
    "Mozilla/5.0 (X11; Linux x86_64; rv:146.0) Gecko/20100101 Firefox/146.0",
    "Mozilla/5.0 (X11; Ubuntu; Linux x86_64; rv:145.0) Gecko/20100101 Firefox/145.0",
    "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/26.1 Safari/605.1.15",
    "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/26.0 Safari/605.1.15",
];

/// The browser User-Agent sent to `url`'s host: picked at random once per
/// host and process, so a site sees one browser, not a new one per request.
pub fn browser_user_agent(url: &str) -> &'static str {
    static SEED: LazyLock<u64> = LazyLock::new(rand::random);
    let host = crate::urls::get_domain(url);
    let h = host.bytes().fold(*SEED ^ 0xcbf29ce484222325, |h, b| {
        (h ^ u64::from(b)).wrapping_mul(0x100000001b3)
    });
    BROWSERS[(h % BROWSERS.len() as u64) as usize]
}

/// A random browser User-Agent string.
pub fn random_user_agent() -> String {
    use rand::seq::IndexedRandom;
    BROWSERS
        .choose(&mut rand::rng())
        .map(|s| s.to_string())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn private_hosts() {
        assert!(!is_public_url("http://127.0.0.1/x"));
        assert!(!is_public_url("http://10.1.2.3/"));
        assert!(!is_public_url("http://[::1]/"));
        assert!(!is_public_url("http://169.254.169.254/latest"));
        assert!(!is_public_url("ftp://8.8.8.8/"));
        assert!(is_public_url("http://8.8.8.8/"));
        assert!(!is_global_ip("::ffff:192.168.1.1".parse().unwrap()));
    }

    #[test]
    fn blocks_private_by_default() {
        let c = Config::new();
        assert!(matches!(
            ensure_public("http://localhost/", &c),
            Err(Error::PrivateHost(_))
        ));
        let mut c = Config::new();
        c.allow_private_hosts = true;
        assert!(ensure_public("http://localhost/", &c).is_ok());
    }

    #[test]
    fn decodes() {
        let latin1 = b"<meta charset=\"iso-8859-1\"><p>caf\xe9</p>";
        assert!(decode_html(latin1, None).contains("café"));
        assert!(decode_html("<p>café</p>".as_bytes(), None).contains("café"));
        assert!(
            decode_html(b"<p>caf\xe9</p>", Some("text/html; charset=windows-1252"))
                .contains("café")
        );
        assert!(decode_html(b"\xef\xbb\xbf<p>x</p>", None).starts_with("<p>"));
    }

    #[test]
    fn binary_detection() {
        let mut r = FetchResponse {
            headers: vec![("content-type".into(), "application/pdf".into())],
            ..Default::default()
        };
        assert!(is_binary(&r));
        r.headers = vec![("content-type".into(), "text/html".into())];
        r.body = b"<html><body>x</body></html>".to_vec();
        assert!(!is_binary(&r));
        r.body = vec![0u8, 1, 2, 3, 200, 201, 5, 6, 7, 8];
        assert!(is_binary(&r));
    }

    #[test]
    fn one_browser_per_host() {
        let a = browser_user_agent("https://www.example.com/a");
        assert_eq!(a, browser_user_agent("https://www.example.com/b/c"));
        assert!(a.starts_with("Mozilla/5.0 ("));
        let all: std::collections::HashSet<&str> = (0..200)
            .map(|i| browser_user_agent(&format!("https://site{i}.example/")))
            .collect();
        assert!(all.len() > 5, "{all:?}");
    }

    #[test]
    fn user_agents() {
        let ua = random_user_agent();
        assert!(BROWSERS.contains(&ua.as_str()));
    }
}
