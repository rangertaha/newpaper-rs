//! News feeds: RSS, Atom and news sitemaps. Parses them into items and
//! works out how often each should be read again.
//!
//! A feed lists a site's newest articles in one small request, so a crawler
//! that keeps its feeds and reads each on its own schedule sees new articles
//! sooner and with fewer requests than one that crawls the site's pages.

use std::sync::LazyLock;
use std::time::Duration;

use chrono::{DateTime, Utc};
use regex::Regex;

use crate::sitemap::{date, tag};

/// What kind of feed a document is.
pub mod kind {
    pub const RSS: &str = "rss";
    pub const ATOM: &str = "atom";
    pub const SITEMAP: &str = "sitemap";
    /// JSON Feed (jsonfeed.org).
    pub const JSON: &str = "json";
}

/// An article listed by a feed.
#[derive(Debug, Clone, PartialEq)]
pub struct Item {
    pub url: String,
    pub title: String,
    pub published: Option<DateTime<Utc>>,
}

/// A parsed feed.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Parsed {
    /// One of [`kind`].
    pub kind: &'static str,
    pub title: String,
    pub items: Vec<Item>,
}

fn re(p: &str) -> Regex {
    Regex::new(p).unwrap()
}

/// Parses an RSS, Atom or sitemap document; `None` if it is none of them
/// (an HTML page, say).
pub fn parse(body: &str) -> Option<Parsed> {
    let t = body.trim_start_matches('\u{feff}').trim_start();
    if t.starts_with('{') {
        return json(t);
    }
    let head: String = body
        .chars()
        .take(2048)
        .collect::<String>()
        .to_ascii_lowercase();
    if head.contains("<html") && !head.contains("<rss") && !head.contains("<feed") {
        return None;
    }
    if head.contains("<rss") || head.contains("<rdf:rdf") {
        Some(rss(body))
    } else if head.contains("<feed") {
        Some(atom(body))
    } else if head.contains("<urlset") {
        let s = crate::sitemap::parse(body);
        Some(Parsed {
            kind: kind::SITEMAP,
            title: String::new(),
            items: s
                .entries
                .into_iter()
                .map(|e| Item {
                    url: e.url,
                    title: e.title,
                    published: e.published,
                })
                .collect(),
        })
    } else {
        None
    }
}

/// The text of the first `<name>` that is not inside an item.
fn channel_title(xml: &str, item: &str) -> String {
    let end = xml.find(&format!("<{item}")).unwrap_or(xml.len());
    tag(&xml[..end], "title").unwrap_or_default()
}

fn rss(xml: &str) -> Parsed {
    static ITEM: LazyLock<Regex> = LazyLock::new(|| re(r"(?is)<item\b[^>]*>(.*?)</item>"));
    static GUID: LazyLock<Regex> =
        LazyLock::new(|| re(r#"(?is)<guid\b([^>]*)>\s*(?:<!\[CDATA\[)?\s*(https?://[^<\s\]]+)"#));
    let mut items = Vec::new();
    for c in ITEM.captures_iter(xml) {
        let x = &c[1];
        let link = tag(x, "link")
            .filter(|l| l.starts_with("http"))
            .or_else(|| {
                GUID.captures(x)
                    .filter(|g| !g[1].contains("isPermaLink=\"false\""))
                    .map(|g| g[2].to_string())
            });
        let Some(url) = link else { continue };
        let published = tag(x, "pubDate")
            .and_then(|d| rss_date(&d))
            .or_else(|| tag(x, "dc:date").and_then(|d| date(&d)));
        items.push(Item {
            url,
            title: tag(x, "title").map(|t| strip_tags(&t)).unwrap_or_default(),
            published,
        });
    }
    Parsed {
        kind: kind::RSS,
        title: channel_title(xml, "item"),
        items,
    }
}

/// An RSS `pubDate`: RFC 2822, else the same without a zone (taken as
/// UTC), else an ISO date as some feeds write.
fn rss_date(d: &str) -> Option<DateTime<Utc>> {
    let d = d.trim();
    if let Ok(t) = DateTime::parse_from_rfc2822(d) {
        return Some(t.with_timezone(&Utc));
    }
    let no_day = d.split_once(',').map_or(d, |(_, r)| r).trim();
    let no_zone = no_day
        .strip_suffix("UTC")
        .or_else(|| no_day.strip_suffix('Z'))
        .unwrap_or(no_day)
        .trim();
    ["%d %b %Y %H:%M:%S", "%d %b %Y %H:%M"]
        .iter()
        .find_map(|f| chrono::NaiveDateTime::parse_from_str(no_zone, f).ok())
        .map(|t| t.and_utc())
        .or_else(|| date(d))
}

fn atom(xml: &str) -> Parsed {
    static ENTRY: LazyLock<Regex> = LazyLock::new(|| re(r"(?is)<entry\b[^>]*>(.*?)</entry>"));
    static LINK: LazyLock<Regex> = LazyLock::new(|| re(r"(?is)<link\b([^>]*)/?>"));
    static HREF: LazyLock<Regex> = LazyLock::new(|| re(r#"(?is)\bhref\s*=\s*["']([^"']+)["']"#));
    static REL: LazyLock<Regex> = LazyLock::new(|| re(r#"(?is)\brel\s*=\s*["']([^"']+)["']"#));
    let mut items = Vec::new();
    for c in ENTRY.captures_iter(xml) {
        let x = &c[1];
        // The alternate link (no rel means alternate), else the first.
        let mut first = None;
        let mut alternate = None;
        for l in LINK.captures_iter(x) {
            let Some(h) = HREF.captures(&l[1]).map(|h| h[1].to_string()) else {
                continue;
            };
            let rel = REL.captures(&l[1]).map(|r| r[1].to_ascii_lowercase());
            if alternate.is_none() && rel.as_deref().is_none_or(|r| r == "alternate") {
                alternate = Some(h.clone());
            }
            first.get_or_insert(h);
        }
        let Some(url) = alternate.or(first).filter(|u| u.starts_with("http")) else {
            continue;
        };
        let published = tag(x, "published")
            .or_else(|| tag(x, "updated"))
            .and_then(|d| date(&d));
        items.push(Item {
            url: url.replace("&amp;", "&"),
            title: tag(x, "title").map(|t| strip_tags(&t)).unwrap_or_default(),
            published,
        });
    }
    Parsed {
        kind: kind::ATOM,
        title: channel_title(xml, "entry"),
        items,
    }
}

fn json(body: &str) -> Option<Parsed> {
    let v: serde_json::Value = serde_json::from_str(body).ok()?;
    if !v.get("version")?.as_str()?.contains("jsonfeed.org") {
        return None;
    }
    let s = |x: &serde_json::Value, k: &str| {
        x.get(k).and_then(|y| y.as_str()).unwrap_or("").to_string()
    };
    let items = v
        .get("items")
        .and_then(|i| i.as_array())
        .map(|a| {
            a.iter()
                .filter_map(|i| {
                    let url = Some(s(i, "url"))
                        .filter(|u| u.starts_with("http"))
                        .or_else(|| Some(s(i, "external_url")).filter(|u| u.starts_with("http")))?;
                    Some(Item {
                        url,
                        title: s(i, "title"),
                        published: date(&s(i, "date_published")),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    Some(Parsed {
        kind: kind::JSON,
        title: s(&v, "title"),
        items,
    })
}

fn strip_tags(s: &str) -> String {
    static TAGS: LazyLock<Regex> = LazyLock::new(|| re(r"<[^<]+?>"));
    TAGS.replace_all(s, "").trim().to_string()
}

/// How a feed is scheduled.
#[derive(Debug, Clone, Copy)]
pub struct Schedule {
    /// The wait after a feed is found.
    pub start: Duration,
    pub min: Duration,
    pub max: Duration,
}

impl Default for Schedule {
    fn default() -> Self {
        Schedule {
            start: Duration::from_secs(10 * 60),
            min: Duration::from_secs(5 * 60),
            max: Duration::from_secs(6 * 3600),
        }
    }
}

impl Schedule {
    /// The wait before the next read: halved when the last read brought new
    /// articles, half as long again when it brought none, doubled after
    /// each failure; always within `min..=max`.
    pub fn next(&self, current: Duration, new: u64, failed: bool) -> Duration {
        let cur = if current.is_zero() {
            self.start
        } else {
            current
        };
        let next = if failed {
            cur.saturating_mul(2)
        } else if new > 0 {
            cur / 2
        } else {
            cur.saturating_mul(3) / 2
        };
        // `clamp` panics when min > max; min wins.
        next.clamp(self.min, self.max.max(self.min))
    }
}

/// Feeds linked with `<link rel="alternate" type="application/rss+xml">`
/// (or Atom, JSON Feed) in a page's HTML, made absolute against `base`.
/// A regular expression, not a parse: it runs on every downloaded page.
pub fn linked_feeds(html: &str, base: &str) -> Vec<String> {
    static LINK: LazyLock<Regex> = LazyLock::new(|| {
        re(
            r#"(?is)<link\b[^>]*\btype\s*=\s*["']application/(?:rss\+xml|atom\+xml|feed\+json)["'][^>]*>"#,
        )
    });
    static HREF: LazyLock<Regex> = LazyLock::new(|| re(r#"(?is)\bhref\s*=\s*["']([^"']+)["']"#));
    let head = &html[..html.len().min(html.find("</head>").unwrap_or(html.len()))];
    let mut out: Vec<String> = Vec::new();
    for l in LINK.find_iter(head) {
        if let Some(h) = HREF.captures(l.as_str()) {
            let u = crate::urls::prepare_url(&h[1].replace("&amp;", "&"), Some(base));
            if u.starts_with("http") && !out.contains(&u) {
                out.push(u);
            }
        }
    }
    out
}

/// True if a link's address or text looks like a feed's (`/rss`, `feed.xml`,
/// `atom`...); such links are checked by downloading them.
pub fn looks_like_feed(href: &str) -> bool {
    let h = href.to_ascii_lowercase();
    let path = h.split(['?', '#']).next().unwrap_or("");
    let last = path.trim_end_matches('/').rsplit('/').next().unwrap_or("");
    if h.starts_with("mailto:") || h.starts_with("javascript:") {
        return false;
    }
    last.ends_with(".rss")
        || last.ends_with(".atom")
        || ((last.ends_with(".xml") || !last.contains('.'))
            && ["rss", "feed", "atom"].iter().any(|w| last.contains(w)))
        || path.contains("/rss/")
        || path.contains("/feeds/")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_rss() {
        let x = r#"<?xml version="1.0"?><rss version="2.0"><channel><title>World</title>
            <item><title><![CDATA[Rates <b>rise</b>]]></title><link>https://ex.com/a/1</link>
            <pubDate>Tue, 15 Dec 2026 10:00:00 GMT</pubDate></item>
            <item><title>No link</title><guid isPermaLink="true">https://ex.com/a/2</guid></item>
            <item><title>Opaque guid</title><guid isPermaLink="false">https://ex.com/x</guid></item>
            </channel></rss>"#;
        let p = parse(x).unwrap();
        assert_eq!(p.kind, kind::RSS);
        assert_eq!(p.title, "World");
        assert_eq!(p.items.len(), 2);
        assert_eq!(p.items[0].url, "https://ex.com/a/1");
        assert_eq!(p.items[0].title, "Rates rise");
        assert_eq!(
            p.items[0].published.unwrap().to_rfc3339(),
            "2026-12-15T10:00:00+00:00"
        );
        assert_eq!(p.items[1].url, "https://ex.com/a/2");
    }

    #[test]
    fn rss_dates_without_a_zone() {
        let x = r#"<rss><channel><title>W</title>
            <item><link>https://ex.com/1</link><pubDate>Tue, 15 Dec 2026 23:10:00</pubDate></item>
            <item><link>https://ex.com/2</link><pubDate>Tue, 15 Dec 2026 23:10:00 UTC</pubDate></item>
            <item><link>https://ex.com/3</link><pubDate>2026-12-15T23:10:00+0000</pubDate></item>
            <item><link>https://ex.com/4</link><pubDate>Tue, 15 Dec 2026 23:10:00 +0000</pubDate></item>
            </channel></rss>"#;
        let p = parse(x).unwrap();
        for i in &p.items {
            assert_eq!(
                i.published.map(|d| d.to_rfc3339()).as_deref(),
                Some("2026-12-15T23:10:00+00:00"),
                "{}",
                i.url
            );
        }
    }

    #[test]
    fn parses_atom() {
        let x = r#"<feed xmlns="http://www.w3.org/2005/Atom"><title>Site</title>
            <entry><title>One</title><link rel="self" href="https://ex.com/self"/>
            <link rel="alternate" type="text/html" href="https://ex.com/one?a=1&amp;b=2"/>
            <published>2026-12-15T09:00:00Z</published></entry>
            <entry><title>Two</title><link href="https://ex.com/two"/><updated>2026-12-14</updated></entry>
            </feed>"#;
        let p = parse(x).unwrap();
        assert_eq!(p.kind, kind::ATOM);
        assert_eq!(p.title, "Site");
        let urls: Vec<_> = p.items.iter().map(|i| i.url.as_str()).collect();
        assert_eq!(urls, ["https://ex.com/one?a=1&b=2", "https://ex.com/two"]);
        assert!(p.items[1].published.is_some());
    }

    #[test]
    fn parses_sitemaps_and_rejects_pages() {
        let x = r#"<urlset xmlns:news="http://www.google.com/schemas/sitemap-news/0.9"><url>
            <loc>https://ex.com/n/1</loc><news:news><news:title>T</news:title>
            <news:publication_date>2026-12-15T08:00:00Z</news:publication_date></news:news></url></urlset>"#;
        let p = parse(x).unwrap();
        assert_eq!(p.kind, kind::SITEMAP);
        assert_eq!(p.items[0].title, "T");
        assert!(parse("<!doctype html><html><head><title>x</title></head></html>").is_none());
        assert!(parse("not xml at all").is_none());
    }

    #[test]
    fn parses_json_feeds() {
        let x = r#"{"version":"https://jsonfeed.org/version/1.1","title":"J",
            "items":[{"id":"1","url":"https://ex.com/j/1","title":"One","date_published":"2026-12-15T07:00:00Z"},
            {"id":"2","content_text":"no url"}]}"#;
        let p = parse(x).unwrap();
        assert_eq!(
            (p.kind, p.title.as_str(), p.items.len()),
            (kind::JSON, "J", 1)
        );
        assert!(parse(r#"{"a":1}"#).is_none());
    }

    #[test]
    fn schedules_adapt() {
        let s = Schedule::default();
        let m = |x: u64| Duration::from_secs(x * 60);
        assert_eq!(s.next(Duration::ZERO, 0, false), m(15));
        assert_eq!(s.next(m(20), 3, false), m(10));
        assert_eq!(s.next(m(6), 3, false), m(5), "never below min");
        assert_eq!(s.next(m(300), 0, false), m(360), "never above max");
        assert_eq!(s.next(m(20), 0, true), m(40));
    }

    #[test]
    fn schedules_with_odd_bounds_do_not_panic() {
        let m = |x: u64| Duration::from_secs(x * 60);
        let s = Schedule {
            start: m(10),
            min: m(30),
            max: m(20),
        };
        assert_eq!(s.next(m(10), 0, false), m(30));
        let s = Schedule {
            start: m(10),
            min: m(1),
            max: Duration::MAX,
        };
        assert_eq!(s.next(Duration::MAX, 0, true), Duration::MAX);
        assert_eq!(s.next(Duration::MAX, 0, false), Duration::MAX / 2);
    }

    #[test]
    fn finds_linked_feeds() {
        let h = r#"<html><head><link rel="alternate" type="application/rss+xml" href="/world/rss.xml">
            <link type='application/atom+xml' rel='alternate' href='https://ex.com/atom?a=1&amp;b=2'>
            <link rel="stylesheet" href="/s.css"></head><body>
            <link type="application/rss+xml" href="/not-in-head.xml"></body></html>"#;
        assert_eq!(
            linked_feeds(h, "https://ex.com/a/b"),
            [
                "https://ex.com/world/rss.xml",
                "https://ex.com/atom?a=1&b=2"
            ]
        );
    }

    #[test]
    fn feed_like_links() {
        for y in [
            "https://ex.com/rss",
            "/feed/",
            "/world/rss.xml",
            "https://ex.com/feeds/news",
            "/index.atom",
            "/rss/world",
            "https://ex.com/atom.xml",
        ] {
            assert!(looks_like_feed(y), "{y}");
        }
        for n in [
            "/news/feedback-on-x.html",
            "/world",
            "/sitemap.xml",
            "mailto:rss@ex.com",
            "/a.jpg",
        ] {
            assert!(!looks_like_feed(n), "{n}");
        }
    }
}
