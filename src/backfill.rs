//! Backfill: a site's articles from past dates, found in its archive
//! sitemaps (and, when asked, the Wayback Machine's index), then downloaded,
//! extracted and stored like crawled articles.
//!
//! A job is kept in the `backfills` table with the URLs it found and how far
//! it got, so it resumes where it stopped.

use chrono::{DateTime, Datelike, NaiveDate, TimeZone, Utc};
use std::collections::BTreeSet;

use crate::db::{Backfill, Store};
use crate::network::{self, FetchRequest};
use crate::{Article, Config, Result, metrics};

/// Most sitemaps a job reads.
pub const MAX_SITEMAPS: usize = 200;
/// Pages downloaded at once from the site.
const AT_ONCE: usize = 4;
/// How long a backfill uses cached pages without asking the site.
pub const CACHE_TTL: std::time::Duration = std::time::Duration::from_secs(30 * 86_400);
/// Pause between batches, to stay polite with the site.
const PAUSE: std::time::Duration = std::time::Duration::from_millis(500);

/// The start of a day, in UTC.
pub fn day_start(d: NaiveDate) -> DateTime<Utc> {
    Utc.from_utc_datetime(&d.and_hms_opt(0, 0, 0).expect("midnight"))
}

/// The date in a URL's path: `/2026/11/15/`, `/2026-11-15` or `/20261115/`.
pub fn date_in_url(url: &str) -> Option<NaiveDate> {
    use regex::Regex;
    use std::sync::LazyLock;
    static RE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?:^|[/_-])((?:19|20)\d\d)[/_-]?(0[1-9]|1[0-2])[/_-]?(0[1-9]|[12]\d|3[01])(?:$|[/_.-])")
            .expect("date regex")
    });
    let path = url.split_once("://").map_or(url, |(_, r)| r);
    let path = path.find('/').map_or("", |i| &path[i..]);
    let c = RE.captures(path)?;
    NaiveDate::from_ymd_opt(c[1].parse().ok()?, c[2].parse().ok()?, c[3].parse().ok()?)
}

/// The month a sitemap's URL is for, as in `sitemap-2026-11.xml` or
/// `/2026/11/`.
fn month_in_url(url: &str) -> Option<(i32, u32)> {
    use regex::Regex;
    use std::sync::LazyLock;
    static RE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?:^|[^0-9])((?:19|20)\d\d)[/_-](0[1-9]|1[0-2])(?:$|[^0-9])")
            .expect("month regex")
    });
    let c = RE.captures(url)?;
    Some((c[1].parse().ok()?, c[2].parse().ok()?))
}

/// Whether a child sitemap may list articles of `from..to`: not when it last
/// changed before `from`, nor when its URL names another month, nor when it
/// lists videos, images, tags or authors.
pub fn child_may_hold(
    url: &str,
    lastmod: Option<DateTime<Utc>>,
    from: DateTime<Utc>,
    to: DateTime<Utc>,
) -> bool {
    let l = url.to_ascii_lowercase();
    if ["video", "image", "tag", "author", "topic", "category"]
        .iter()
        .any(|w| l.contains(w))
    {
        return false;
    }
    if lastmod.is_some_and(|d| d < from) {
        return false;
    }
    match month_in_url(&l) {
        Some((y, m)) => {
            let month = y * 12 + m as i32;
            let start = from.year() * 12 + from.month() as i32;
            let end = to.year() * 12 + to.month() as i32;
            (start..=end).contains(&month)
        }
        None => true,
    }
}

/// When an entry was published, from the sitemap or else its URL.
fn entry_date(e: &crate::sitemap::Entry) -> Option<DateTime<Utc>> {
    e.published.or_else(|| date_in_url(&e.url).map(day_start))
}

use crate::sitemap::body_text;

fn get(url: &str, config: &Config) -> Option<String> {
    // Sitemaps are often gzip files, which are not text.
    let req = FetchRequest {
        allow_binary: true,
        ..FetchRequest::get(url)
    };
    let r = network::fetch(&req, config).ok()?;
    (r.status < 300).then(|| body_text(&r.body, r.content_type()))
}

/// The site's article URLs of `from..to` in its sitemaps, oldest first.
pub fn sitemap_urls(
    base: &str,
    from: DateTime<Utc>,
    to: DateTime<Utc>,
    config: &Config,
) -> Vec<String> {
    let _t = metrics::Timer::new("backfill.sitemaps");
    let base = base.trim_end_matches('/');
    let site = crate::feedback::site_of(base);
    let mut queue: Vec<String> = get(&format!("{base}/robots.txt"), config)
        .map(|b| crate::sitemap::robots_paths(&b).sitemaps)
        .unwrap_or_default();
    for p in ["sitemap.xml", "sitemap_index.xml", "news-sitemap.xml"] {
        queue.push(format!("{base}/{p}"));
    }
    let mut read = BTreeSet::new();
    let mut found: Vec<(DateTime<Utc>, String)> = Vec::new();
    let mut seen = BTreeSet::new();
    while let Some(u) = queue.pop() {
        if read.len() >= MAX_SITEMAPS || !read.insert(u.clone()) {
            continue;
        }
        let Some(xml) = get(&u, config) else { continue };
        let s = crate::sitemap::parse(&xml);
        for (c, lastmod) in s.children {
            if child_may_hold(&c, lastmod, from, to) && !read.contains(&c) {
                queue.push(c);
            }
        }
        for e in s.entries {
            if let Some(d) = entry_date(&e)
                && d >= from
                && d < to
                && crate::feedback::site_of(&e.url) == site
                && seen.insert(e.url.clone())
            {
                found.push((d, e.url));
            }
        }
    }
    metrics::add("backfill.sitemaps_read", read.len() as u64);
    found.sort();
    found.into_iter().map(|(_, u)| u).collect()
}

/// Article-like URLs of the site the Wayback Machine captured in
/// `from..to`, with their capture times, oldest first.
pub fn wayback_urls(
    domain: &str,
    from: DateTime<Utc>,
    to: DateTime<Utc>,
    limit: usize,
    config: &Config,
) -> Vec<String> {
    let _t = metrics::Timer::new("backfill.wayback");
    let url = format!(
        "https://web.archive.org/cdx/search/cdx?url={domain}/*&output=json&fl=timestamp,original\
         &filter=statuscode:200&filter=mimetype:text/html&collapse=urlkey&from={}&to={}&limit={limit}",
        from.format("%Y%m%d"),
        to.format("%Y%m%d"),
    );
    let Some(body) = get(&url, config) else {
        return Vec::new();
    };
    let rows: Vec<Vec<String>> = serde_json::from_str(&body).unwrap_or_default();
    let mut seen = BTreeSet::new();
    let mut out: Vec<(String, String)> = rows
        .into_iter()
        .skip(1)
        .filter_map(|r| Some((r.first()?.clone(), r.get(1)?.clone())))
        .filter(|(_, u)| crate::urls::valid_url(u))
        // A date in the URL must agree with the range too.
        .filter(|(_, u)| date_in_url(u).is_none_or(|d| (from..to).contains(&day_start(d))))
        .filter(|(_, u)| seen.insert(u.trim_end_matches('/').to_string()))
        .collect();
    out.sort();
    out.into_iter().map(|(_, u)| u).collect()
}

/// What a step of a job did.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize)]
pub struct Step {
    pub saved: u64,
    pub skipped: u64,
    pub failed: u64,
}

/// Downloads, extracts and stores these URLs; those stored already are
/// skipped.
pub fn fetch_and_save(store: &dyn Store, urls: &[String], config: &Config) -> Step {
    let mut step = Step::default();
    let todo: Vec<String> = urls
        .iter()
        .filter(|u| {
            let known = store.get_by_url(u).ok().flatten().is_some();
            step.skipped += u64::from(known);
            !known
        })
        .cloned()
        .collect();
    let mut polite = config.clone();
    polite.number_threads = polite.number_threads.clamp(1, AT_ONCE);
    let got = network::multithread_request(&todo, &polite);
    for (u, r) in todo.iter().zip(got) {
        let saved = r.filter(|r| r.status < 300).and_then(|r| {
            let mut a = Article::with_config(u, config.clone()).ok()?;
            a.download_html(&r.text());
            a.parse().ok()?;
            if !a.is_valid_body().unwrap_or(false) {
                return None;
            }
            store.save(&a).ok()
        });
        match saved {
            Some(_) => step.saved += 1,
            None => step.failed += 1,
        }
    }
    metrics::add("backfill.saved", step.saved);
    metrics::add("backfill.failed", step.failed);
    step
}

/// Runs a job: finds its URLs if not done yet, then works through them in
/// batches, saving its progress after each, until done or `max_pages` pages
/// were handled in this call. Calls `progress` after each batch.
pub fn run(
    store: &dyn Store,
    mut job: Backfill,
    config: &Config,
    max_pages: usize,
    progress: &mut dyn FnMut(&Backfill),
) -> Result<Backfill> {
    // Past articles and archive sitemaps rarely change: a resumed or
    // repeated job uses its copies without asking again.
    let mut config = config.clone();
    config.cache_ttl = config.cache_ttl.max(CACHE_TTL);
    let config = &config;
    if job.status == status::NEW {
        let mut urls = sitemap_urls(&job.site, job.from_date, job.to_date, config);
        if job.wayback {
            let domain = crate::feedback::site_of(&job.site);
            let have: BTreeSet<String> = urls.iter().cloned().collect();
            urls.extend(
                wayback_urls(&domain, job.from_date, job.to_date, 10_000, config)
                    .into_iter()
                    .filter(|u| !have.contains(u)),
            );
        }
        job.found = urls.len() as i64;
        job.queue = serde_json::to_string(&urls).unwrap_or_default();
        job.status = status::RUNNING.into();
        job = store.update_backfill(&job)?;
        progress(&job);
    }
    let urls: Vec<String> = serde_json::from_str(&job.queue).unwrap_or_default();
    let mut handled = 0;
    while (job.done as usize) < urls.len() && handled < max_pages {
        let start = job.done as usize;
        let end = (start + AT_ONCE * 4).min(urls.len());
        let step = fetch_and_save(store, &urls[start..end], config);
        handled += end - start;
        job.done = end as i64;
        job.saved += step.saved as i64;
        job.skipped += step.skipped as i64;
        job.failed += step.failed as i64;
        job = store.update_backfill(&job)?;
        progress(&job);
        std::thread::sleep(PAUSE);
    }
    if job.done as usize >= urls.len() {
        job.status = status::DONE.into();
        job = store.update_backfill(&job)?;
    }
    Ok(job)
}

/// A job's states.
pub mod status {
    /// Its URLs are not found yet.
    pub const NEW: &str = "new";
    pub const RUNNING: &str = "running";
    pub const DONE: &str = "done";
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(s: &str) -> DateTime<Utc> {
        day_start(NaiveDate::parse_from_str(s, "%Y-%m-%d").unwrap())
    }

    #[test]
    fn dates_in_urls() {
        let cases = [
            ("https://x.com/2026/11/15/some-story", Some("2026-11-15")),
            (
                "https://x.com/news/2026-11-15-some-story",
                Some("2026-11-15"),
            ),
            ("https://x.com/a/20261115/story.html", Some("2026-11-15")),
            ("https://x.com/story-123456789", None),
            ("https://x.com/2026/13/40/bad", None),
            ("https://2026-11-15.x.com/a", None),
        ];
        for (u, want) in cases {
            let want = want.map(|s| NaiveDate::parse_from_str(s, "%Y-%m-%d").unwrap());
            assert_eq!(date_in_url(u), want, "{u}");
        }
    }

    #[test]
    fn only_sitemaps_that_may_hold_the_range() {
        let (from, to) = (d("2026-11-01"), d("2026-12-01"));
        assert!(child_may_hold(
            "https://x.com/sitemap-2026-11.xml",
            None,
            from,
            to
        ));
        assert!(!child_may_hold(
            "https://x.com/sitemap-2025-03.xml",
            None,
            from,
            to
        ));
        assert!(child_may_hold(
            "https://x.com/sitemaps/2026/11/posts.xml",
            None,
            from,
            to
        ));
        assert!(!child_may_hold(
            "https://x.com/sitemap-video.xml",
            None,
            from,
            to
        ));
        assert!(!child_may_hold(
            "https://x.com/sitemap-3.xml",
            Some(d("2026-10-02")),
            from,
            to
        ));
        assert!(child_may_hold(
            "https://x.com/sitemap-3.xml",
            Some(d("2026-12-10")),
            from,
            to
        ));
        assert!(child_may_hold(
            "https://x.com/sitemap-3.xml",
            None,
            from,
            to
        ));
    }

    #[test]
    fn gzip_sitemaps_are_read() {
        use std::io::Write;
        let mut e = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        e.write_all(b"<urlset></urlset>").unwrap();
        assert_eq!(body_text(&e.finish().unwrap(), None), "<urlset></urlset>");
        assert_eq!(body_text(b"plain", None), "plain");
    }

    #[test]
    fn gzip_sitemaps_are_downloaded() {
        // Served as gzip files are: application/x-gzip, which is binary.
        use std::io::{BufRead, BufReader, Write};
        let mut e = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        e.write_all(b"<urlset><url><loc>https://x.example/a</loc></url></urlset>")
            .unwrap();
        let gz = e.finish().unwrap();
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap();
        std::thread::spawn(move || {
            for s in l.incoming().flatten() {
                let mut r = BufReader::new(&s);
                loop {
                    let mut h = String::new();
                    if r.read_line(&mut h).map_or(true, |n| n == 0) || h == "\r\n" {
                        break;
                    }
                }
                let mut w = &s;
                let _ = write!(
                    w,
                    "HTTP/1.1 200 OK\r\nContent-Type: application/x-gzip\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    gz.len()
                );
                let _ = w.write_all(&gz);
            }
        });
        let mut c = Config::default();
        c.allow_private_hosts = true;
        c.host_delay = std::time::Duration::ZERO;
        let xml = get(&format!("http://{addr}/sitemap.xml.gz"), &c).expect("downloaded");
        assert!(xml.contains("<loc>https://x.example/a</loc>"), "{xml}");
    }

    #[test]
    fn gzip_bombs_are_cut() {
        use std::io::Write;
        let mut e = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::best());
        let zeros = vec![b' '; 1 << 20];
        for _ in 0..(crate::sitemap::MAX_UNZIPPED >> 20) + 8 {
            e.write_all(&zeros).unwrap();
        }
        let gz = e.finish().unwrap();
        assert_eq!(
            body_text(&gz, None).len() as u64,
            crate::sitemap::MAX_UNZIPPED
        );
    }
}
