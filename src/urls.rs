//! URL helpers: joining, splitting, registered domains and the heuristics
//! that tell article URLs from other links.

use std::sync::LazyLock;

use regex::Regex;

/// A date in a URL path, such as `/2013/12/17/` or `-2013-dec-17`.
pub const DATE_REGEX: &str = r"([\./\-_\s]?(19|20)\d{2})[\./\-_\s]?(([0-3]?[0-9][\./\-_\s])|(\w{3,5}[\./\-_\s]))([0-3]?[0-9]([\./\-\+\?]|$))";

pub(crate) static DATE_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(DATE_REGEX).unwrap());

/// [`DATE_REGEX`] preceded by a non-word character.
pub(crate) static STRICT_DATE_RE: LazyLock<fancy_regex::Regex> =
    LazyLock::new(|| fancy_regex::Regex::new(&format!(r"(?<=\W){DATE_REGEX}")).unwrap());

const ALLOWED_TYPES: &[&str] = &[
    "html", "htm", "md", "rst", "aspx", "jsp", "rhtml", "cgi", "xhtml", "jhtml", "asp", "shtml",
];

const GOOD_PATHS: &[&str] = &[
    "story",
    "article",
    "feature",
    "featured",
    "slides",
    "slideshow",
    "gallery",
    "news",
    "video",
    "media",
    "v",
    "radio",
    "press",
];

const BAD_CHUNKS: &[&str] = &[
    "careers",
    "contact",
    "about",
    "faq",
    "terms",
    "privacy",
    "advert",
    "preferences",
    "feedback",
    "info",
    "browse",
    "howto",
    "account",
    "subscribe",
    "donate",
    "shop",
    "admin",
    "auth_user",
    "emploi",
    "annonces",
    "blog",
    "courrierdeslecteurs",
    "page_newsletters",
    "adserver",
    "clicannonces",
    "services",
    "contribution",
    "boutique",
    "espaceclient",
];

const BAD_DOMAINS: &[&str] = &[
    "amazon",
    "doubleclick",
    "twitter",
    "facebook",
    "google",
    "youtube",
    "instagram",
    "pinterest",
];

/// The parts of a URL, split like Python's `urlsplit`. Relative URLs have
/// an empty scheme and host.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UrlParts {
    pub scheme: String,
    pub netloc: String,
    pub path: String,
    pub query: String,
    pub fragment: String,
}

impl UrlParts {
    /// The host name, lowercased, without user info or port.
    pub fn hostname(&self) -> String {
        let host = self.netloc.rsplit('@').next().unwrap_or("");
        let host = if let Some(rest) = host.strip_prefix('[') {
            rest.split(']').next().unwrap_or("")
        } else {
            host.split(':').next().unwrap_or("")
        };
        host.to_ascii_lowercase()
    }
}

/// Splits a URL into scheme, host, path, query and fragment. With
/// `allow_fragments` false a `#` stays part of the path or query.
pub fn split(url: &str, allow_fragments: bool) -> UrlParts {
    let mut parts = UrlParts::default();
    let mut rest = url.trim();
    if let Some(i) = rest.find(':') {
        let s = &rest[..i];
        if !s.is_empty()
            && s.starts_with(|c: char| c.is_ascii_alphabetic())
            && s.chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
        {
            parts.scheme = s.to_ascii_lowercase();
            rest = &rest[i + 1..];
        }
    }
    if let Some(r) = rest.strip_prefix("//") {
        let end = r.find(['/', '?', '#']).unwrap_or(r.len());
        parts.netloc = r[..end].to_string();
        rest = &r[end..];
    }
    if allow_fragments && let Some(i) = rest.find('#') {
        parts.fragment = rest[i + 1..].to_string();
        rest = &rest[..i];
    }
    if let Some(i) = rest.find('?') {
        parts.query = rest[i + 1..].to_string();
        rest = &rest[..i];
    }
    parts.path = rest.to_string();
    parts
}

/// The host part (`netloc`) of a URL.
pub fn get_domain(url: &str) -> String {
    split(url, true).netloc
}

pub fn get_scheme(url: &str) -> String {
    split(url, true).scheme
}

pub fn get_path(url: &str) -> String {
    split(url, true).path
}

/// Resolves `url` against `base`, like Python's `urljoin`. Returns `url`
/// unchanged when `base` is not an absolute URL.
pub fn urljoin(base: &str, url: &str) -> String {
    match url::Url::parse(base) {
        Ok(b) => match b.join(url.trim()) {
            Ok(u) => u.to_string(),
            Err(_) => url.to_string(),
        },
        Err(_) => url.to_string(),
    }
}

/// Like [`urljoin`], returning an empty string when the join fails.
pub fn urljoin_if_valid(base: &str, url: &str) -> String {
    match url::Url::parse(base).and_then(|b| b.join(url.trim())) {
        Ok(u) => u.to_string(),
        Err(_) => {
            if url::Url::parse(url).is_ok() {
                url.to_string()
            } else {
                String::new()
            }
        }
    }
}

/// When a link points to another domain and carries the real address in a
/// `url=` query parameter (a redirect service), returns that address.
pub fn redirect_back(url: &str, source_domain: &str) -> String {
    let parts = split(url, true);
    let domain = &parts.netloc;
    if domain.contains(source_domain) || source_domain.contains(domain.as_str()) {
        return url.to_string();
    }
    for (k, v) in url::form_urlencoded::parse(parts.query.as_bytes()) {
        if k == "url" && !v.is_empty() {
            return v.into_owned();
        }
    }
    url.to_string()
}

/// Makes `url` absolute against `source_url` and undoes redirect links.
pub fn prepare_url(url: &str, source_url: Option<&str>) -> String {
    match source_url {
        Some(src) if !src.is_empty() => {
            let source_domain = get_domain(src);
            let proper = urljoin(src, url);
            redirect_back(&proper, &source_domain)
        }
        _ => url.to_string(),
    }
}

/// A host split into subdomain, registered name and public suffix, like
/// `tldextract`: `www.bbc.co.uk` gives `("www", "bbc", "co.uk")`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DomainParts {
    pub subdomain: String,
    pub domain: String,
    pub suffix: String,
}

/// Splits the host of `url` (or a bare host name) into its parts.
pub fn tld_extract(url: &str) -> DomainParts {
    let parts = split(url, true);
    let host = if parts.netloc.is_empty() && parts.scheme.is_empty() {
        // A bare host name such as "www.cnn.com".
        let p = &parts.path;
        p.split('/').next().unwrap_or("").to_ascii_lowercase()
    } else {
        parts.hostname()
    };
    let host = host.trim_end_matches('.');
    if host.is_empty() {
        return DomainParts::default();
    }
    if host.parse::<std::net::IpAddr>().is_ok() {
        return DomainParts {
            domain: host.to_string(),
            ..Default::default()
        };
    }
    let suffix = psl::suffix_str(host).unwrap_or("");
    let registered = psl::domain_str(host);
    match registered {
        Some(reg) => {
            let domain = reg
                .strip_suffix(suffix)
                .unwrap_or(reg)
                .trim_end_matches('.')
                .to_string();
            let sub = host
                .strip_suffix(reg)
                .unwrap_or("")
                .trim_end_matches('.')
                .to_string();
            DomainParts {
                subdomain: sub,
                domain,
                suffix: suffix.to_string(),
            }
        }
        None => {
            // No known suffix: the last label is the name.
            let mut labels: Vec<&str> = host.split('.').collect();
            let domain = labels.pop().unwrap_or("").to_string();
            DomainParts {
                subdomain: labels.join("."),
                domain,
                suffix: String::new(),
            }
        }
    }
}

/// The file extension of the last path segment, if it looks like one.
pub fn url_to_filetype(abs_url: &str) -> Option<String> {
    let path = get_path(abs_url);
    let path = path.strip_suffix('/').unwrap_or(&path);
    let last = path.split('/').rfind(|x| !x.is_empty())?;
    let pieces: Vec<&str> = last.split('.').collect();
    if pieces.len() < 2 {
        return None;
    }
    let ft = pieces[pieces.len() - 1];
    if ft.chars().count() <= 5 || ALLOWED_TYPES.contains(&ft.to_lowercase().as_str()) {
        return Some(ft.to_lowercase());
    }
    None
}

/// Guesses from its shape whether a URL is a news article: a date in the
/// path, a long slug, a numeric id or a path segment such as `story` or
/// `news` count for it; pages like `about` or `careers`, files that are not
/// HTML and a few big non-news domains count against it.
pub fn valid_url(url: &str) -> bool {
    if url.chars().count() < 11 {
        return false;
    }
    if url.contains("mailto:") || (!url.contains("http://") && !url.contains("https://")) {
        return false;
    }
    let path = get_path(url);
    if !path.starts_with('/') {
        return false;
    }
    let path = path.strip_suffix('/').unwrap_or(&path);
    let mut chunks: Vec<String> = path
        .split('/')
        .filter(|x| !x.is_empty())
        .map(str::to_string)
        .collect();
    if !chunks.is_empty() {
        if let Some(ft) = url_to_filetype(url)
            && !ALLOWED_TYPES.contains(&ft.as_str())
        {
            return false;
        }
        let last = chunks.last().unwrap().clone();
        let pieces: Vec<&str> = last.split('.').collect();
        if pieces.len() > 1 {
            *chunks.last_mut().unwrap() = pieces[pieces.len() - 2].to_string();
        }
    }
    if let Some(i) = chunks.iter().position(|c| c == "index") {
        chunks.remove(i);
    }
    let tld = tld_extract(url);
    let domain = tld.domain.to_lowercase();
    let slug = chunks.last().cloned().unwrap_or_default();
    if BAD_DOMAINS.contains(&domain.as_str()) {
        return false;
    }
    let (dashes, underscores) = if chunks.is_empty() {
        (0, 0)
    } else {
        (slug.matches('-').count(), slug.matches('_').count())
    };
    if !slug.is_empty() && (dashes > 4 || underscores > 4) {
        if dashes >= underscores && !slug.split('-').any(|x| x.to_lowercase() == domain) {
            return true;
        }
        if underscores > dashes && !slug.split('_').any(|x| x.to_lowercase() == domain) {
            return true;
        }
    }
    if chunks.len() <= 1 {
        return false;
    }
    for b in BAD_CHUNKS {
        if chunks.iter().any(|c| c == b) || *b == tld.subdomain {
            return false;
        }
    }
    if DATE_RE.is_match(url) {
        return true;
    }
    static TRAILING_DIGITS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\d{3,}$").unwrap());
    if (2..=3).contains(&chunks.len()) && TRAILING_DIGITS.is_match(&chunks[chunks.len() - 1]) {
        return true;
    }
    if chunks.len() == 3 && TRAILING_DIGITS.is_match(&chunks[1]) {
        return true;
    }
    GOOD_PATHS
        .iter()
        .any(|g| chunks.iter().any(|p| p.to_lowercase() == *g))
}

/// True for absolute http(s) and ftp(s) URLs with a plausible host.
pub fn is_abs_url(url: &str) -> bool {
    static RE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
            r"(?i)^(?:http|ftp)s?://",
            r"(?:(?:[A-Z0-9](?:[A-Z0-9-]{0,61}[A-Z0-9])?\.)+(?:[A-Z]{2,6}\.?|[A-Z0-9-]{2,}\.?)|",
            r"localhost|",
            r"\d{1,3}\.\d{1,3}\.\d{1,3}\.\d{1,3}|",
            r"\[?[A-F0-9]*:[A-F0-9:]+\]?)",
            r"(?::\d+)?",
            r"(?:/?|[/?]\S+)$"
        ))
        .unwrap()
    });
    RE.is_match(url)
}

/// Query parameters that only tell a site where a reader came from;
/// dropping them never changes the page.
pub fn is_tracking_param(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    n.starts_with("utm_")
        || n.starts_with("at_")
        || matches!(
            n.as_str(),
            "fbclid"
                | "gclid"
                | "dclid"
                | "msclkid"
                | "mc_cid"
                | "mc_eid"
                | "cmpid"
                | "ocid"
                | "smid"
                | "traffic_source"
                | "ito"
                | "ns_mchannel"
                | "ns_source"
                | "ns_campaign"
                | "ns_linkname"
                | "ns_fee"
        )
}

/// `url` without tracking parameters ([`is_tracking_param`]) and without
/// its fragment: the address a site expects, and its robots.txt allows.
pub fn strip_tracking(url: &str) -> String {
    let Ok(mut u) = url::Url::parse(url) else {
        return url.to_string();
    };
    u.set_fragment(None);
    if u.query().is_some() {
        let kept: Vec<(String, String)> = u
            .query_pairs()
            .filter(|(k, _)| !is_tracking_param(k))
            .map(|(k, v)| (k.into_owned(), v.into_owned()))
            .collect();
        if kept.is_empty() {
            u.set_query(None);
        } else {
            u.query_pairs_mut().clear().extend_pairs(kept);
        }
    }
    u.to_string()
}

/// A key that is the same for URLs differing only in case of the host, a
/// `www.` prefix, a trailing slash or the fragment.
pub fn normalize_url(url: &str) -> String {
    let p = split(url, true);
    let mut host = p.netloc.to_lowercase();
    if let Some(h) = host.strip_prefix("www.") {
        host = h.to_string();
    }
    let path = p.path.trim_end_matches('/');
    let path = if path.is_empty() { "/" } else { path };
    let query = if p.query.is_empty() {
        String::new()
    } else {
        format!("?{}", p.query)
    };
    format!("{host}{path}{query}")
}

/// The home page of `url`: `scheme://host/`, with its port.
pub fn home_page(url: &str) -> Option<String> {
    let u = url::Url::parse(url).ok()?;
    let host = u.host_str()?;
    if !matches!(u.scheme(), "http" | "https") {
        return None;
    }
    Some(match u.port() {
        Some(p) => format!("{}://{host}:{p}/", u.scheme()),
        None => format!("{}://{host}/", u.scheme()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tracking_is_dropped() {
        assert_eq!(
            strip_tracking("https://www.aljazeera.com/news/2026/12/15/story?traffic_source=rss"),
            "https://www.aljazeera.com/news/2026/12/15/story"
        );
        assert_eq!(
            strip_tracking("https://a.example/x?id=7&utm_source=f&at_medium=rss#top"),
            "https://a.example/x?id=7"
        );
        assert_eq!(
            strip_tracking("https://a.example/x?page=2"),
            "https://a.example/x?page=2"
        );
        assert_eq!(strip_tracking("not a url"), "not a url");
    }

    #[test]
    fn splits() {
        let p = split("https://User@Ex.com:80/a/b?x=1#frag", true);
        assert_eq!(p.scheme, "https");
        assert_eq!(p.netloc, "User@Ex.com:80");
        assert_eq!(p.hostname(), "ex.com");
        assert_eq!(p.path, "/a/b");
        assert_eq!(p.query, "x=1");
        assert_eq!(p.fragment, "frag");
        let r = split("/world#top", false);
        assert_eq!(r.scheme, "");
        assert_eq!(r.path, "/world#top");
    }

    #[test]
    fn joins_and_redirects() {
        assert_eq!(
            prepare_url("/a/b.html", Some("http://cnn.com/x/")),
            "http://cnn.com/a/b.html"
        );
        assert_eq!(
            prepare_url(
                "http://redirect.com/?url=http%3A%2F%2Fcnn.com%2Fa",
                Some("http://cnn.com")
            ),
            "http://cnn.com/a"
        );
        assert_eq!(urljoin_if_valid("not a url", "/x"), "");
    }

    #[test]
    fn tld() {
        let t = tld_extract("http://www.bbc.co.uk/news");
        assert_eq!(t.subdomain, "www");
        assert_eq!(t.domain, "bbc");
        assert_eq!(t.suffix, "co.uk");
        assert_eq!(tld_extract("http://cnn.com").subdomain, "");
        assert_eq!(tld_extract("http://127.0.0.1/x").domain, "127.0.0.1");
    }

    #[test]
    fn filetypes() {
        assert_eq!(
            url_to_filetype("http://a.com/x/y.html").as_deref(),
            Some("html")
        );
        assert_eq!(url_to_filetype("http://a.com/x/y"), None);
    }

    #[test]
    fn abs_and_normalize() {
        assert!(is_abs_url("https://www.cnn.com/2013/a"));
        assert!(!is_abs_url("/2013/a"));
        assert_eq!(
            normalize_url("https://WWW.Cnn.com/a/b/?q=1"),
            "cnn.com/a/b?q=1"
        );
    }

    #[test]
    fn upstream_url_cases() {
        let data = include_str!("../tests/data/test_urls.txt");
        let mut failures = Vec::new();
        for line in data.lines().filter(|l| !l.trim().is_empty()) {
            let (expect, url) = line.split_once(' ').unwrap();
            if valid_url(url.trim()) != (expect == "1") {
                failures.push(url.to_string());
            }
        }
        assert!(failures.is_empty(), "{failures:#?}");
    }
}
