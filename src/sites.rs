//! A catalogue of known news sites: 14,000+ registrable domains with their
//! country and home page, from the GNS spider catalogue.
//!
//! It tells whether a URL is on a known news site ([`find`],
//! [`is_news_site`]) and lists sites by country or name ([`search`]), for
//! seeding a server with sources to crawl.

use std::collections::HashMap;
use std::sync::LazyLock;

/// A known news site.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub struct NewsSite {
    /// Its registrable domain, e.g. `bbc.co.uk`.
    pub domain: &'static str,
    /// Its ISO 3166 country code in lower case, empty if unknown.
    pub country: &'static str,
    /// Its home page.
    pub home: &'static str,
}

static SITES: LazyLock<Vec<NewsSite>> = LazyLock::new(|| {
    include_str!("../resources/sites/news_sites.tsv")
        .lines()
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .filter_map(|l| {
            let mut f = l.split('\t');
            Some(NewsSite {
                domain: f.next()?,
                country: f.next().unwrap_or(""),
                home: f.next().filter(|h| !h.is_empty())?,
            })
        })
        .collect()
});

static BY_DOMAIN: LazyLock<HashMap<&'static str, usize>> = LazyLock::new(|| {
    SITES
        .iter()
        .enumerate()
        .map(|(i, s)| (s.domain, i))
        .collect()
});

/// Every known news site, by domain.
pub fn all() -> &'static [NewsSite] {
    &SITES
}

/// The known news site of a URL or host name (`https://www.bbc.co.uk/news`,
/// `edition.cnn.com`), matched by the host or any of its parent domains.
pub fn find(url_or_host: &str) -> Option<&'static NewsSite> {
    let p = crate::urls::tld_extract(url_or_host);
    if p.domain.is_empty() {
        return None;
    }
    let mut host = [p.subdomain.as_str(), p.domain.as_str(), p.suffix.as_str()]
        .iter()
        .filter(|s| !s.is_empty())
        .copied()
        .collect::<Vec<_>>()
        .join(".");
    loop {
        if let Some(&i) = BY_DOMAIN.get(host.as_str()) {
            return Some(&SITES[i]);
        }
        match host.split_once('.') {
            Some((_, rest)) if rest.contains('.') => host = rest.to_string(),
            _ => return None,
        }
    }
}

/// True if the URL or host is on a known news site.
pub fn is_news_site(url_or_host: &str) -> bool {
    find(url_or_host).is_some()
}

/// Known news sites of `country` (ISO code, any case; empty for all) whose
/// domain contains `text` (empty for all), at most `limit` (0 for all).
pub fn search(country: &str, text: &str, limit: usize) -> Vec<&'static NewsSite> {
    let cc = country.to_ascii_lowercase();
    let text = text.to_ascii_lowercase();
    let it = SITES
        .iter()
        .filter(|s| cc.is_empty() || s.country == cc)
        .filter(|s| text.is_empty() || s.domain.contains(&text));
    if limit == 0 {
        it.collect()
    } else {
        it.take(limit).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_catalogue_is_large_and_well_formed() {
        assert!(all().len() > 10_000, "{}", all().len());
        assert!(
            all()
                .iter()
                .all(|s| s.home.starts_with("http") && s.domain.contains('.'))
        );
        assert!(
            all()
                .iter()
                .all(|s| s.country.is_empty() || s.country.len() == 2)
        );
    }

    #[test]
    fn urls_are_matched_by_their_site() {
        let s = all()[all().len() / 2];
        assert_eq!(
            find(&format!("https://www.{}/news/x.html", s.domain)),
            Some(&s)
        );
        assert_eq!(find(s.domain), Some(&s));
        assert!(!is_news_site("https://no-such-news-site-xyz.example/"));
        assert!(find("").is_none());
    }

    #[test]
    fn sites_are_found_by_country_and_name() {
        let us = search("US", "", 0);
        assert!(us.len() > 500, "{}", us.len());
        assert!(us.iter().all(|s| s.country == "us"));
        assert_eq!(search("", "", 5).len(), 5);
        let s = all()[0];
        assert!(search("", s.domain, 0).contains(&&s));
    }
}
