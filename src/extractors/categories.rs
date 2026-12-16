//! Category pages of a news site (`/world`, `/sports`, `sports.site.com`),
//! found in the links of its home page.

use std::collections::BTreeSet;
use std::sync::LazyLock;

use regex::Regex;

use crate::dom::Document;
use crate::parsers;
use crate::urls::{self, DomainParts};

const URL_STOPWORDS: &[&str] = &[
    "about",
    "academy",
    "account",
    "admin",
    "advert",
    "advertise",
    "adverts",
    "archive",
    "archives",
    "author",
    "authors",
    "bebo",
    "board",
    "boards",
    "browse",
    "career",
    "careers",
    "charts",
    "comment",
    "comments",
    "contact",
    "contacts",
    "coupons",
    "developer",
    "developers",
    "donate",
    "download",
    "downloads",
    "edit",
    "event",
    "events",
    "facebook",
    "faq",
    "faqs",
    "feed",
    "feeds",
    "feedback",
    "flickr",
    "forum",
    "forums",
    "friendster",
    "help",
    "how-to",
    "howto",
    "imgur",
    "info",
    "itunes",
    "jobs",
    "legal",
    "linkedin",
    "login",
    "mail",
    "map",
    "maps",
    "mobile",
    "myspace",
    "newsletter",
    "newsletters",
    "password",
    "plus",
    "preference",
    "preferences",
    "privacy",
    "privacy-policy",
    "product",
    "products",
    "profile",
    "profiles",
    "proxy",
    "purchase",
    "register",
    "search",
    "services",
    "shop",
    "shopping",
    "signup",
    "site-map",
    "siteindex",
    "sitemap",
    "sitemaps",
    "stop",
    "store",
    "stumbleupon",
    "subscribe",
    "subscription",
    "tag",
    "terms",
    "tickets",
    "toc",
    "twitter",
    "upload",
    "uploads",
    "vimeo",
    "wp-admin",
    "wp-includes",
    "wp-content",
    "wp-json",
    "wp-login",
    "xmlrpc",
    "xmlrpc.php",
    "youtube",
];

const CATEGORY_URL_PREFIXES: &[&str] = &[
    "category",
    "categories",
    "topic",
    "topics",
    "subject",
    "subjects",
    "section",
    "sections",
    "cat",
    "cats",
];

#[derive(Debug, Clone)]
struct Candidate {
    scheme: String,
    domain: String,
    path: String,
    tld: DomainParts,
}

fn path_chunks(path: &str) -> Vec<&str> {
    let mut c: Vec<&str> = path.split('/').filter(|x| !x.is_empty()).collect();
    if let Some(i) = c.iter().position(|x| *x == "index.html") {
        c.remove(i);
    }
    c
}

fn is_valid_link(url: &str, source_domain: &str, source_url: &str) -> Option<Candidate> {
    let p = urls::split(url, false);
    let mut c = Candidate {
        scheme: p.scheme.clone(),
        domain: p.netloc.clone(),
        path: p.path.clone(),
        tld: DomainParts::default(),
    };
    let mut full = url.to_string();
    if !source_url.is_empty() && c.scheme.is_empty() && c.domain.is_empty() {
        c.scheme = urls::get_scheme(source_url);
        c.domain = urls::get_domain(source_url);
        full = urls::urljoin(source_url, &c.path);
    }
    if c.domain.is_empty() || c.path.is_empty() || c.path.starts_with('#') {
        return None;
    }
    if !c.scheme.is_empty() && c.scheme != "http" && c.scheme != "https" {
        return None;
    }
    let chunks = path_chunks(&c.path);
    let child = urls::tld_extract(&full);
    c.tld = child.clone();
    let sub_parts: Vec<&str> = child.subdomain.split('.').collect();
    if child.domain != source_domain && !sub_parts.contains(&source_domain) {
        return None;
    }
    if child.subdomain == "m" || child.subdomain == "i" {
        return None;
    }
    let subd = if child.subdomain == "www" {
        ""
    } else {
        child.subdomain.as_str()
    };
    if !subd.is_empty() && chunks.is_empty() {
        return Some(c);
    }
    if chunks.len() > 2 || chunks.is_empty() {
        return None;
    }
    if chunks
        .iter()
        .any(|x| x.starts_with('_') || x.starts_with('#'))
    {
        return None;
    }
    if chunks.len() == 2 && CATEGORY_URL_PREFIXES.contains(&chunks[0]) {
        return Some(c);
    }
    let n = chunks[0].chars().count();
    (chunks.len() == 1 && n > 1 && n < 20).then_some(c)
}

/// Subdomains of services, not news: shops, subscriptions, accounts,
/// lotteries, jobs, help, ads... Seen costing crawls requests for nothing.
const SERVICE_SUBDOMAINS: &[&str] = &[
    "abo",
    "abonnement",
    "abonnements",
    "account",
    "accounts",
    "ads",
    "advertising",
    "akademie",
    "api",
    "boutique",
    "careers",
    "cdn",
    "checkout",
    "commercial",
    "compte",
    "corporate",
    "crosswords",
    "coupons",
    "deals",
    "doc",
    "docs",
    "events",
    "games",
    "gem",
    "googlecrawl",
    "gluecksspirale",
    "gruppenkonto",
    "gutscheine",
    "help",
    "hotels",
    "id",
    "jeux",
    "jobs",
    "kaufradar",
    "learning",
    "liberties",
    "licensing",
    "livesessions",
    "login",
    "lotto",
    "manage",
    "membership",
    "moncompte",
    "myaccount",
    "newsletter",
    "newsletters",
    "partner",
    "partners",
    "puzzles",
    "podcasts",
    "reisewelt",
    "sat",
    "secure",
    "shop",
    "signin",
    "sportdaten",
    "static",
    "store",
    "streaming-guide",
    "studies",
    "subscribe",
    "subscription",
    "subscriptions",
    "support",
    "training",
    "trust",
    "usadvertising",
    "webapi",
    "workwithus",
];

/// Subdomains of editions in other languages.
const LANGUAGE_SUBDOMAINS: &[&str] = &[
    "arabic",
    "balkans",
    "chinese",
    "deutsch",
    "espanol",
    "farsi",
    "francais",
    "mundo",
    "parsi",
    "persian",
    "portugues",
    "russian",
    "turkce",
    "ukrainian",
    "urdu",
];

/// True if a section on this subdomain may be news of the same site: not a
/// service, not another language's edition (`fr.`, `arabic.`).
pub(crate) fn news_subdomain(sub: &str) -> bool {
    let sub = sub.to_ascii_lowercase();
    sub.split('.').all(|w| {
        w.is_empty()
            || w == "www"
            || !(SERVICE_SUBDOMAINS.contains(&w)
                || LANGUAGE_SUBDOMAINS.contains(&w)
                || (w.len() == 2 && w.chars().all(|c| c.is_ascii_alphabetic())))
    })
}

fn no_stopwords(c: &Candidate) -> bool {
    let path = c.path.to_lowercase();
    let sub = c.tld.subdomain.to_lowercase();
    news_subdomain(&sub)
        && path
            .split('/')
            .chain(sub.split('.'))
            .all(|w| !URL_STOPWORDS.contains(&w))
}

/// Absolute links to the same site that appear as strings in the page's
/// scripts and attributes.
fn other_links(doc: &Document, source_domain: &str) -> BTreeSet<String> {
    static QUOTED: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r#""(https?:\\?/\\?/[^"]*)""#).unwrap());
    static ASSET: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)\.(css|js|json|xml|rss|jpg|jpeg|png|)$").unwrap());
    let html = doc.outer_html(doc.root());
    QUOTED
        .captures_iter(&html)
        .map(|c| c[1].replace("\\/", "/").replace("/\\\\", "/"))
        .filter(|c| {
            if urls::tld_extract(c).domain != source_domain || ASSET.is_match(c) {
                return false;
            }
            let path = urls::split(c, false).path;
            let n = path_chunks(&path).len();
            (1..=2).contains(&n)
        })
        .collect()
}

/// `scheme://domain/path`, with the slash a relative path (`features/`)
/// lacks.
fn join(scheme: &str, domain: &str, path: &str) -> String {
    if path.is_empty() || path.starts_with('/') {
        format!("{scheme}://{domain}{path}")
    } else {
        format!("{scheme}://{domain}/{path}")
    }
}

/// The category URLs of the site at `source_url`, sorted.
/// True if the link is on the source's registrable domain: `bbc.co.uk` is
/// not `bbc.com`.
fn same_site(c: &Candidate, source: &urls::DomainParts) -> bool {
    c.tld.suffix.is_empty() || c.tld.suffix.eq_ignore_ascii_case(&source.suffix)
}

pub fn extract(source_url: &str, doc: &Document) -> Vec<String> {
    let source_tld = urls::tld_extract(source_url);
    let links: BTreeSet<String> = parsers::tags(doc, doc.root(), "a")
        .into_iter()
        .filter_map(|a| doc.attr(a, "href").map(str::to_string))
        .collect();
    let mut valid: BTreeSet<String> = BTreeSet::new();
    for link in &links {
        if let Some(mut c) = is_valid_link(link, &source_tld.domain, source_url)
            && same_site(&c, &source_tld)
            && no_stopwords(&c)
        {
            if c.scheme.is_empty() {
                c.scheme = "http".to_string();
            }
            let path = c.path.strip_suffix('/').unwrap_or(&c.path);
            valid.insert(join(&c.scheme, &c.domain, path));
        }
    }
    if valid.is_empty() {
        for link in other_links(doc, &source_tld.domain) {
            if let Some(c) = is_valid_link(&link, &source_tld.domain, source_url)
                && same_site(&c, &source_tld)
                && no_stopwords(&c)
            {
                valid.insert(join(&c.scheme, &c.domain, &c.path));
            }
        }
    }
    valid.insert("/".to_string());
    let mut out: Vec<String> = valid
        .into_iter()
        .map(|u| urls::prepare_url(&u, Some(source_url)))
        .collect();
    out.sort();
    out.dedup();
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_news_sections_of_the_same_site() {
        let doc = Document::parse(
            r#"<html><body>
            <a href="https://www.spiegel.de/politik/">Politik</a>
            <a href="https://lotto.spiegel.de/">Lotto</a>
            <a href="https://abo.spiegel.de/">Abo</a>
            <a href="https://gutscheine.spiegel.de/">Gutscheine</a>
            <a href="https://fr.spiegel.de/">FR</a>
            <a href="https://arabic.spiegel.de/">Arabic</a>
            <a href="https://www.spiegel.co.uk/news">UK</a>
            <a href="https://wirtschaft.spiegel.de/">Wirtschaft</a>
            </body></html>"#,
        );
        let got = extract("https://www.spiegel.de/", &doc);
        assert!(got.iter().any(|u| u.contains("/politik")), "{got:?}");
        assert!(
            got.iter().any(|u| u.contains("wirtschaft.spiegel.de")),
            "{got:?}"
        );
        for bad in [
            "lotto.",
            "abo.",
            "gutscheine.",
            "fr.spiegel",
            "arabic.",
            "spiegel.co.uk",
        ] {
            assert!(!got.iter().any(|u| u.contains(bad)), "{bad} in {got:?}");
        }
    }

    #[test]
    fn relative_paths_get_their_slash() {
        assert_eq!(
            join("https", "www.digitalfoundry.net", "features/"),
            "https://www.digitalfoundry.net/features/"
        );
        assert_eq!(
            join("https", "a.example", "/news"),
            "https://a.example/news"
        );
        assert_eq!(join("https", "a.example", ""), "https://a.example");
        // A page whose only section links are relative, without a slash.
        let doc = Document::parse(r#"<a href="features/">F</a><a href="videos/">V</a>"#);
        let c = extract("https://www.digitalfoundry.net/", &doc);
        assert!(
            c.iter()
                .all(|u| !u.contains(".netfeatures") && !u.contains(".netvideos")),
            "{c:?}"
        );
    }

    #[test]
    fn categories() {
        let doc = Document::parse(
            r##"<a href="/world">W</a><a href="/world/">W</a><a href="http://sports.cnn.com/">S</a>
            <a href="/2013/12/17/politics/story.html">A</a><a href="/about">x</a>
            <a href="http://m.cnn.com">m</a><a href="http://other.com/x">o</a>
            <a href="/topics/money">t</a><a href="#top">#</a><a href="mailto:a@b.c">m</a>"##,
        );
        let c = extract("http://cnn.com", &doc);
        assert_eq!(
            c,
            vec![
                "http://cnn.com/",
                "http://cnn.com/topics/money",
                "http://cnn.com/world",
                "http://sports.cnn.com/",
            ]
        );
    }
}
