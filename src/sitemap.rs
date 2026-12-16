//! Crawl paths from a site's robots.txt and sitemaps.
//!
//! robots.txt is read for its `Sitemap:` lines (and [`robots_paths`] also
//! lists the section paths its rules name, which crawls do not use).
//! Whether its rules are obeyed is a separate setting,
//! [`crate::Config::honor_robots_txt`].
//!
//! Sitemaps (`<urlset>`, Google News sitemaps with
//! `<news:publication_date>`, and `<sitemapindex>` lists of them) give a
//! site's recent articles with their dates.

use std::sync::LazyLock;

use chrono::{DateTime, Datelike, Utc};
use regex::Regex;

/// What robots.txt says about where to crawl.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RobotsPaths {
    /// `Sitemap:` URLs.
    pub sitemaps: Vec<String>,
    /// Section paths (`/world/`, `/news/politics`) from its rules.
    pub sections: Vec<String>,
    /// `Crawl-delay` of the `*` group or newspaper's, in seconds.
    pub crawl_delay: Option<f64>,
}

/// Paths that are never sections worth crawling.
const NOT_SECTIONS: &[&str] = &[
    "admin",
    "login",
    "logout",
    "signin",
    "signup",
    "register",
    "account",
    "accounts",
    "auth",
    "oauth",
    "user",
    "users",
    "profile",
    "search",
    "api",
    "cgi-bin",
    "cart",
    "checkout",
    "basket",
    "wp-admin",
    "wp-includes",
    "wp-content",
    "wp-json",
    "private",
    "preview",
    "print",
    "ajax",
    "static",
    "assets",
    "img",
    "images",
    "css",
    "js",
    "fonts",
    "embed",
    "share",
    "email",
    "comments",
    "feedback",
    "subscribe",
    "newsletter",
    "newsletters",
    "settings",
    "tmp",
    "test",
    "_next",
    "cdn-cgi",
    "amp",
    "rss",
    "feed",
    "feeds",
    "xml",
    "json",
];

/// Reads `body`, a robots.txt.
pub fn robots_paths(body: &str) -> RobotsPaths {
    let mut out = RobotsPaths::default();
    // Whether the current group is for every crawler or for newspaper.
    let (mut ours, mut in_agents) = (false, false);
    for line in body.lines() {
        let line = line.split('#').next().unwrap_or("").trim();
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        let value = value.trim();
        let key = key.trim().to_ascii_lowercase();
        if key == "user-agent" {
            let a = value.to_ascii_lowercase();
            let mine = a == "*" || a.starts_with("rnews") || a.starts_with("newspaper");
            ours = if in_agents { ours || mine } else { mine };
            in_agents = true;
            continue;
        }
        in_agents = false;
        match key.as_str() {
            "crawl-delay" if ours => {
                if let Ok(d) = value.parse::<f64>() {
                    out.crawl_delay = Some(out.crawl_delay.map_or(d, |c: f64| c.max(d)));
                }
            }
            "sitemap" if value.starts_with("http") => {
                if !out.sitemaps.iter().any(|s| s == value) {
                    out.sitemaps.push(value.to_string());
                }
            }
            "allow" | "disallow" => {
                if let Some(p) = section_path(value)
                    && !out.sections.contains(&p)
                {
                    out.sections.push(p);
                }
            }
            _ => {}
        }
    }
    out
}

/// `/world/` or `/news/politics`: one or two segments of words, no
/// patterns, queries or files.
fn section_path(p: &str) -> Option<String> {
    if !p.starts_with('/') || p.contains(['*', '?', '$', '=', '&', '.', '%']) {
        return None;
    }
    let segs: Vec<&str> = p.split('/').filter(|s| !s.is_empty()).collect();
    if segs.is_empty() || segs.len() > 2 {
        return None;
    }
    for s in &segs {
        let lower = s.to_ascii_lowercase();
        if s.len() < 3
            || s.len() > 30
            || !s
                .chars()
                .all(|c| c.is_ascii_alphabetic() || c == '-' || c == '_')
            || NOT_SECTIONS.contains(&lower.as_str())
        {
            return None;
        }
    }
    Some(format!("/{}/", segs.join("/")))
}

/// An article URL from a sitemap.
#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    pub url: String,
    /// `news:publication_date`, else `lastmod`.
    pub published: Option<DateTime<Utc>>,
    /// `news:title`, if given.
    pub title: String,
}

/// A parsed sitemap.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Sitemap {
    /// Child sitemaps, for a `<sitemapindex>`, with their `lastmod`.
    pub children: Vec<(String, Option<DateTime<Utc>>)>,
    pub entries: Vec<Entry>,
}

fn re(p: &str) -> Regex {
    Regex::new(p).unwrap()
}

/// Largest sitemap read once unzipped: the sitemap protocol's limit is
/// 50 MB; a small gzip file can unzip to far more.
pub const MAX_UNZIPPED: u64 = 64 << 20;

/// A downloaded sitemap as text: unzipped when it is a gzip file (as
/// `sitemap.xml.gz` files are, not gzip transfer encoding), at most
/// [`MAX_UNZIPPED`] bytes of it. `content_type` is the response's, for
/// its charset.
pub fn body_text(body: &[u8], content_type: Option<&str>) -> String {
    use std::io::Read;
    if body.starts_with(&[0x1f, 0x8b]) {
        let mut out = Vec::new();
        if flate2::read::GzDecoder::new(body)
            .take(MAX_UNZIPPED)
            .read_to_end(&mut out)
            .is_ok()
        {
            return crate::network::decode_html(&out, None);
        }
    }
    crate::network::decode_html(body, content_type)
}

/// Parses a sitemap or sitemap index.
pub fn parse(xml: &str) -> Sitemap {
    static SITEMAP: LazyLock<Regex> = LazyLock::new(|| re(r"(?is)<sitemap\b[^>]*>(.*?)</sitemap>"));
    static URL: LazyLock<Regex> = LazyLock::new(|| re(r"(?is)<url\b[^>]*>(.*?)</url>"));
    let mut out = Sitemap::default();
    for c in SITEMAP.captures_iter(xml) {
        if let Some(loc) = tag(&c[1], "loc") {
            out.children
                .push((loc, tag(&c[1], "lastmod").and_then(|d| date(&d))));
        }
    }
    for c in URL.captures_iter(xml) {
        let Some(loc) = tag(&c[1], "loc") else {
            continue;
        };
        let published = tag(&c[1], "news:publication_date")
            .or_else(|| tag(&c[1], "lastmod"))
            .and_then(|d| date(&d));
        out.entries.push(Entry {
            url: loc,
            published,
            title: tag(&c[1], "news:title").unwrap_or_default(),
        });
    }
    out
}

/// The text of the first `<name>` element in `xml`, unescaped.
pub(crate) fn tag(xml: &str, name: &str) -> Option<String> {
    let open = format!("<{name}");
    let start = xml.find(&open)?;
    let after = xml[start..].find('>')? + start + 1;
    let end = xml[after..].find(&format!("</{name}>"))? + after;
    let t = xml[after..end].trim();
    let t = t
        .strip_prefix("<![CDATA[")
        .and_then(|x| x.strip_suffix("]]>"))
        .unwrap_or(t)
        .trim();
    // Feeds escape the HTML of titles even inside CDATA.
    let t = unescape(t);
    (!t.is_empty()).then_some(t)
}

/// XML entities and character references replaced, in one pass, so that
/// `&amp;lt;` is `&lt;`, not `<`.
pub(crate) fn unescape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        rest = &rest[i..];
        let decoded = rest.find(';').filter(|&e| e <= 10).and_then(|e| {
            let c = match &rest[1..e] {
                "amp" => '&',
                "lt" => '<',
                "gt" => '>',
                "quot" => '"',
                "apos" => '\'',
                n => {
                    let code = match n.strip_prefix("#x").or_else(|| n.strip_prefix("#X")) {
                        Some(h) => u32::from_str_radix(h, 16).ok()?,
                        None => n.strip_prefix('#')?.parse().ok()?,
                    };
                    char::from_u32(code)?
                }
            };
            Some((c, e + 1))
        });
        match decoded {
            Some((c, len)) => {
                out.push(c);
                rest = &rest[len..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

pub(crate) fn date(s: &str) -> Option<DateTime<Utc>> {
    let s = s.trim();
    if let Ok(d) = DateTime::parse_from_rfc3339(s) {
        return Some(d.with_timezone(&Utc));
    }
    // "2026-12-15T10:00+00:00" (no seconds), "+0000" offsets without a colon.
    for f in [
        "%Y-%m-%dT%H:%M%:z",
        "%Y-%m-%dT%H:%M:%S%.f%z",
        "%Y-%m-%d %H:%M:%S%.f%:z",
        "%Y-%m-%d %H:%M:%S%.f%z",
    ] {
        if let Ok(d) = DateTime::parse_from_str(s, f) {
            return Some(d.with_timezone(&Utc));
        }
    }
    // A time without a zone is taken as UTC, not dropped.
    for f in [
        "%Y-%m-%dT%H:%M:%S%.f",
        "%Y-%m-%d %H:%M:%S%.f",
        "%Y-%m-%dT%H:%M",
    ] {
        if let Ok(d) = chrono::NaiveDateTime::parse_from_str(s, f) {
            return Some(d.and_utc());
        }
    }
    // "2026-12-15".
    chrono::NaiveDate::parse_from_str(s.get(..10)?, "%Y-%m-%d")
        .ok()
        .and_then(|d| d.and_hms_opt(12, 0, 0))
        .map(|d| d.and_utc())
}

/// Whether a sitemap lists only media, tags or authors (no articles):
/// `video`, `image`, `podcast`, `audio`, `tag` or `author` in its path.
pub fn media_sitemap(url: &str) -> bool {
    let path = url.split_once("://").map_or(url, |(_, r)| r);
    let path = path
        .split_once('/')
        .map_or("", |(_, p)| p)
        .to_ascii_lowercase();
    ["video", "image", "podcast", "audio", "tag", "author"]
        .iter()
        .any(|w| path.contains(w))
}

/// The month a sitemap's URL names (`sitemap-202401.xml`,
/// `articles-2026-12.xml`, `sitemap_standard_01-Jan-24.xml`), if any.
pub fn url_month(url: &str) -> Option<(i32, u32)> {
    static YM: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?:^|[^0-9])(20[0-9]{2})[-/_]?(0[1-9]|1[0-2])(?:[^0-9]|$)").unwrap()
    });
    static DMY: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)[0-3][0-9]-(jan|feb|mar|apr|may|jun|jul|aug|sep|oct|nov|dec)-([0-9]{2})(?:[^0-9]|$)")
            .unwrap()
    });
    let name = url.rsplit('/').next().unwrap_or(url);
    if let Some(c) = YM.captures(name) {
        return Some((c[1].parse().ok()?, c[2].parse().ok()?));
    }
    let c = DMY.captures(name)?;
    let months = [
        "jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec",
    ];
    let m = months.iter().position(|m| c[1].eq_ignore_ascii_case(m))? as u32 + 1;
    Some((2000 + c[2].parse::<i32>().ok()?, m))
}

/// Whether a sitemap lists pages that are not articles: sections,
/// programs, topics, static or external pages.
fn page_sitemap(url: &str) -> bool {
    let name = url.rsplit('/').next().unwrap_or(url).to_ascii_lowercase();
    [
        "pages", "program", "categor", "section", "topic", "static", "external", "lettered",
    ]
    .iter()
    .any(|w| name.contains(w))
        || url.to_ascii_lowercase().contains("lettered-pages")
}

/// Which children of a sitemap index to read: news sitemaps first, then
/// the most recently changed, at most `n`. Media sitemaps and those not
/// changed for 45 days are left out.
pub fn pick_children(children: &[(String, Option<DateTime<Utc>>)], n: usize) -> Vec<String> {
    let now = Utc::now();
    let old = now - chrono::Duration::days(45);
    let ym = now.format("%Y-%m").to_string();
    let ym2 = now.format("%Y/%m").to_string();
    let score = |(u, d): &(String, Option<DateTime<Utc>>)| {
        let l = u.to_ascii_lowercase();
        let mut s = 0i64;
        if l.contains("news") {
            s += 1_000_000_000_000;
        }
        if l.contains(&ym) || l.contains(&ym2) {
            s += 100_000_000_000;
        }
        if l.contains("video") || l.contains("image") || l.contains("tag") || l.contains("author") {
            s -= 1_000_000_000_000;
        }
        s + d.map_or(0, |d| d.timestamp())
    };
    let mut v: Vec<&(String, Option<DateTime<Utc>>)> = children
        .iter()
        .filter(|(u, d)| {
            let recent = url_month(u).is_none_or(|(y, m)| (y, m) >= (old.year(), old.month()));
            !media_sitemap(u) && !page_sitemap(u) && recent && d.is_none_or(|d| d >= old)
        })
        .collect();
    v.sort_by_key(|c| std::cmp::Reverse(score(c)));
    v.into_iter().take(n).map(|(u, _)| u.clone()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn robots() {
        let r = robots_paths(
            "User-agent: *\nDisallow: /search\nDisallow: /world/\nAllow: /news/politics\nDisallow: /*?share=\nDisallow: /a\nDisallow: /2024/old/stuff/x\n\
             Sitemap: https://x.example/sitemap.xml\nsitemap: https://x.example/news-sitemap.xml # news\nDisallow: /wp-admin/\n",
        );
        assert_eq!(
            r.sitemaps,
            [
                "https://x.example/sitemap.xml",
                "https://x.example/news-sitemap.xml"
            ]
        );
        assert_eq!(r.sections, ["/world/", "/news/politics/"]);
        assert_eq!(r.crawl_delay, None);
        let r = robots_paths(
            "User-agent: Googlebot\nCrawl-delay: 1\n\nUser-agent: bingbot\nUser-agent: *\nCrawl-delay: 3\n",
        );
        assert_eq!(r.crawl_delay, Some(3.0));
    }

    #[test]
    fn news_sitemap() {
        let s = parse(
            r#"<?xml version="1.0"?><urlset xmlns="http://www.sitemaps.org/schemas/sitemap/0.9" xmlns:news="http://www.google.com/schemas/sitemap-news/0.9">
            <url><loc>https://x.example/world/2026/dec/15/a?x=1&amp;y=2</loc><news:news><news:publication><news:name>X</news:name></news:publication>
            <news:publication_date>2026-12-15T10:00:00Z</news:publication_date><news:title><![CDATA[A & B]]></news:title></news:news></url>
            <url><loc> https://x.example/b </loc><lastmod>2026-12-14</lastmod></url><url><lastmod>2026-12-14</lastmod></url></urlset>"#,
        );
        assert!(s.children.is_empty());
        assert_eq!(s.entries.len(), 2);
        assert_eq!(
            s.entries[0].url,
            "https://x.example/world/2026/dec/15/a?x=1&y=2"
        );
        assert_eq!(s.entries[0].title, "A & B");
        assert_eq!(
            s.entries[0].published.unwrap().to_rfc3339(),
            "2026-12-15T10:00:00+00:00"
        );
        assert_eq!(s.entries[1].url, "https://x.example/b");
        assert!(s.entries[1].published.is_some());
    }

    #[test]
    fn entities_are_unescaped_once() {
        // `&amp;lt=` is the text `&lt=`: a query parameter named `lt`.
        assert_eq!(
            tag(
                "<loc>https://x.example/a?b=1&amp;lt=2&amp;gt=3</loc>",
                "loc"
            )
            .unwrap(),
            "https://x.example/a?b=1&lt=2&gt=3"
        );
        assert_eq!(
            tag(
                "<title>R&amp;D &#38; more &#x2014; &lt;b&gt; &bogus; & x</title>",
                "title"
            )
            .unwrap(),
            "R&D & more \u{2014} <b> &bogus; & x"
        );
    }

    #[test]
    fn dates_without_a_zone_or_colon() {
        let at = |s: &str| date(s).map(|d| d.to_rfc3339());
        assert_eq!(
            at("2026-12-15T10:30:00+0100").as_deref(),
            Some("2026-12-15T09:30:00+00:00")
        );
        assert_eq!(
            at("2026-12-15T23:45:00").as_deref(),
            Some("2026-12-15T23:45:00+00:00")
        );
        assert_eq!(
            at("2026-12-15 23:45:00").as_deref(),
            Some("2026-12-15T23:45:00+00:00")
        );
        assert_eq!(
            at("2026-12-15").as_deref(),
            Some("2026-12-15T12:00:00+00:00")
        );
        assert_eq!(at("yesterday"), None);
    }

    #[test]
    fn index() {
        let s = parse(
            "<sitemapindex><sitemap><loc>https://x.example/s/2019-01.xml</loc><lastmod>2019-02-01</lastmod></sitemap>\
             <sitemap><loc>https://x.example/s/video.xml</loc><lastmod>2026-12-15</lastmod></sitemap>\
             <sitemap><loc>https://x.example/s/news.xml</loc></sitemap>\
             <sitemap><loc>https://x.example/s/2026-11.xml</loc><lastmod>2026-11-30</lastmod></sitemap></sitemapindex>",
        );
        assert_eq!(s.children.len(), 4);
        let p = pick_children(&s.children, 2);
        assert_eq!(p[0], "https://x.example/s/news.xml");
        // The video sitemap and the one unchanged since 2019 are never read.
        let all = pick_children(&s.children, 10);
        assert!(
            !all.iter()
                .any(|u| u.contains("video") || u.contains("2019"))
        );
    }

    #[test]
    fn old_and_page_sitemaps_are_left_out() {
        assert_eq!(
            url_month("https://x.example/live-updates/sitemap-202401.xml"),
            Some((2024, 1))
        );
        assert_eq!(
            url_month("https://x.example/s/articles-2026-12.xml"),
            Some((2026, 12))
        );
        assert_eq!(
            url_month("https://g.example/standard/sitemap_standard_01-Jan-24.xml"),
            Some((2024, 1))
        );
        assert_eq!(url_month("https://x.example/news.xml"), None);
        let now = Utc::now();
        let this = format!("https://x.example/s/sitemap-{}.xml", now.format("%Y%m"));
        let children = vec![
            ("https://x.example/s/sitemap-202401.xml".to_string(), None),
            (
                "https://x.example/sitemap/internal-pages.xml".to_string(),
                None,
            ),
            (
                "https://x.example/sitemap/lettered-pages/programs.xml".to_string(),
                None,
            ),
            (this.clone(), None),
        ];
        assert_eq!(pick_children(&children, 10), [this]);
    }

    #[test]
    fn media_sitemaps() {
        assert!(media_sitemap(
            "https://googlecrawl.npr.org/video/sitemap_index.xml"
        ));
        assert!(media_sitemap("https://x.example/image-sitemap.xml"));
        assert!(!media_sitemap(
            "https://googlecrawl.npr.org/news/sitemap_news.xml"
        ));
        assert!(!media_sitemap("https://video.example/sitemap.xml"));
    }
}
