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

use chrono::{DateTime, Utc};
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
            let mine = a == "*" || a.starts_with("newspaper");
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
    let t = t
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'");
    (!t.is_empty()).then_some(t)
}

pub(crate) fn date(s: &str) -> Option<DateTime<Utc>> {
    let s = s.trim();
    if let Ok(d) = DateTime::parse_from_rfc3339(s) {
        return Some(d.with_timezone(&Utc));
    }
    // "2026-12-15T10:00+00:00" (no seconds) and "2026-12-15".
    if let Ok(d) = DateTime::parse_from_str(s, "%Y-%m-%dT%H:%M%:z") {
        return Some(d.with_timezone(&Utc));
    }
    chrono::NaiveDate::parse_from_str(s.get(..10)?, "%Y-%m-%d")
        .ok()
        .and_then(|d| d.and_hms_opt(12, 0, 0))
        .map(|d| d.and_utc())
}

/// Which children of a sitemap index to read: news sitemaps first, then
/// the most recently changed, at most `n`.
pub fn pick_children(children: &[(String, Option<DateTime<Utc>>)], n: usize) -> Vec<String> {
    let now = Utc::now();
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
    let mut v: Vec<&(String, Option<DateTime<Utc>>)> = children.iter().collect();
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
    fn index() {
        let s = parse(
            "<sitemapindex><sitemap><loc>https://x.example/s/2019-01.xml</loc><lastmod>2019-02-01</lastmod></sitemap>\
             <sitemap><loc>https://x.example/s/video.xml</loc><lastmod>2026-12-15</lastmod></sitemap>\
             <sitemap><loc>https://x.example/s/news.xml</loc></sitemap>\
             <sitemap><loc>https://x.example/s/2026-11.xml</loc><lastmod>2026-11-30</lastmod></sitemap></sitemapindex>",
        );
        assert_eq!(s.children.len(), 4);
        let p = pick_children(&s.children, 2);
        assert_eq!(
            p,
            [
                "https://x.example/s/news.xml",
                "https://x.example/s/2026-11.xml"
            ]
        );
    }
}
