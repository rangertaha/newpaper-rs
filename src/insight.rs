//! What articles are about, and who they name: IPTC Media Topics and named
//! entities, for one article or a whole site (`rnews topics`, `rnews
//! entities`), and for every article the server stores.
//!
//! Entities come without a model: the article's authors (people, or an
//! organization for agency bylines), its publisher (JSON-LD, then
//! `og:site_name`, then the domain), and the names in its text, typed by
//! cues: titles and reporting verbs for people, suffixes and acronyms for
//! organizations, a gazetteer for places. `--llm` asks the local Ollama
//! model instead, for harder text.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::LazyLock;

use serde::Serialize;
use serde_json::Value;

use crate::db::{NamedEntity, clean_entity_name, entity_key, entity_type};
use crate::{Article, Config, Error, Result};

// ---------------------------------------------------------------- targets

/// What `-u` names: one article, or a site to crawl from a page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    Article(String),
    Site(String),
}

impl Target {
    pub fn url(&self) -> &str {
        match self {
            Target::Article(u) | Target::Site(u) => u,
        }
    }
}

/// Reads a target: a URL, a domain, or an IPv4/IPv6 address with or
/// without a port. A bare address is reached over `http://`, a bare domain
/// over `https://`. A page that looks like an article is read alone; a home
/// or section page is crawled like the site.
pub fn parse_target(s: &str) -> Result<Target> {
    let s = s.trim();
    if s.is_empty() {
        return Err(Error::Url("empty target".into()));
    }
    let full = if s.contains("://") {
        s.to_string()
    } else if s.parse::<std::net::Ipv6Addr>().is_ok() {
        format!("http://[{s}]/")
    } else {
        let host = s.split(['/', '?', '#']).next().unwrap_or("");
        let scheme = if is_ip_host(host) { "http" } else { "https" };
        format!("{scheme}://{s}")
    };
    let u = url::Url::parse(&full).map_err(|e| Error::Url(format!("{s}: {e}")))?;
    if u.host_str().is_none_or(str::is_empty) {
        return Err(Error::Url(format!("{s}: no host")));
    }
    let path = u.path();
    if (path.is_empty() || path == "/") && u.query().is_none() {
        return Ok(Target::Site(u.to_string()));
    }
    if crate::urls::valid_url(u.as_str()) {
        Ok(Target::Article(u.to_string()))
    } else {
        Ok(Target::Site(u.to_string()))
    }
}

/// Whether a host (with or without a port) is an IP address.
fn is_ip_host(h: &str) -> bool {
    if let Some(rest) = h.strip_prefix('[') {
        return rest
            .split(']')
            .next()
            .is_some_and(|a| a.parse::<std::net::Ipv6Addr>().is_ok());
    }
    if h.parse::<std::net::IpAddr>().is_ok() {
        return true;
    }
    let host = match h.rsplit_once(':') {
        Some((a, p)) if !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()) => a,
        _ => h,
    };
    host.parse::<std::net::Ipv4Addr>().is_ok()
}

// ---------------------------------------------------------------- reading

/// How a site is crawled for its articles.
#[derive(Debug, Clone)]
pub struct Crawl {
    /// Most articles read.
    pub limit: usize,
    /// Most section pages crawled.
    pub max_categories: Option<usize>,
    pub only_homepage: bool,
    pub only_in_path: bool,
    /// Read the site's feeds and news sitemaps too.
    pub feeds: bool,
    /// Skip articles seen in earlier runs.
    pub memo: bool,
    /// Only articles published in this range (articles without a date are
    /// kept).
    pub since: Option<chrono::NaiveDateTime>,
    pub until: Option<chrono::NaiveDateTime>,
}

impl Default for Crawl {
    fn default() -> Self {
        Crawl {
            limit: 20,
            max_categories: None,
            only_homepage: false,
            only_in_path: false,
            feeds: true,
            memo: false,
            since: None,
            until: None,
        }
    }
}

/// The parsed articles of a target: the one article, or up to
/// `crawl.limit` of the site's.
pub fn read(t: &Target, crawl: &Crawl, config: &Config) -> Result<Vec<Article>> {
    match t {
        Target::Article(u) => {
            let mut a = Article::with_config(u, config.clone())?;
            a.download();
            a.parse()?;
            Ok(vec![a])
        }
        Target::Site(u) => {
            let mut c = config.clone();
            c.memorize_articles = crawl.memo;
            c.discover_feeds = crawl.feeds;
            if let Some(m) = crawl.max_categories {
                c.max_categories = m;
            }
            let mut s = crate::Source::new(u, c)?;
            s.build(None, crawl.only_homepage, crawl.only_in_path)?;
            let dated = crawl.since.is_some() || crawl.until.is_some();
            // With a date range, read more: some fall outside it.
            let take = if dated { crawl.limit * 3 } else { crawl.limit };
            s.articles.truncate(take.max(1));
            s.download_articles();
            s.parse_articles();
            let mut out: Vec<Article> = std::mem::take(&mut s.articles)
                .into_iter()
                .filter(|a| a.is_parsed && !a.text.trim().is_empty())
                .filter(|a| in_range(a, crawl))
                .collect();
            out.truncate(crawl.limit);
            Ok(out)
        }
    }
}

fn in_range(a: &Article, c: &Crawl) -> bool {
    let Some(d) = a.publish_date.as_ref().map(|d| d.datetime) else {
        return true;
    };
    c.since.is_none_or(|s| d >= s) && c.until.is_none_or(|u| d <= u)
}

// ---------------------------------------------------------------- storing

/// Topics kept per article without a model.
pub const LEXICAL_TOPICS: usize = 5;

/// Gives a stored article its IPTC topics (from its words; a model's
/// vector tags them again later) and its named entities, the authors and
/// the publisher among them.
pub fn enrich(store: &dyn crate::db::Store, id: i64, a: &Article) -> Result<()> {
    match prepare(a) {
        Some(e) => e.apply(store, id),
        None => Ok(()),
    }
}

/// What enriching an article writes, worked out from the page alone (no
/// database), so the writes can happen later, away from the download.
#[derive(Debug, Clone)]
pub struct Enrichment {
    pub topics: Vec<(String, f64)>,
    pub publisher: String,
    pub entities: Vec<NamedEntity>,
}

/// The enrichment of an article; none for one with no title or text.
pub fn prepare(a: &Article) -> Option<Enrichment> {
    if a.title.trim().is_empty() && a.text.trim().is_empty() {
        return None;
    }
    Some(Enrichment {
        topics: lexical_topics(a, LEXICAL_TOPICS),
        publisher: publisher_of(a),
        entities: entities(a).iter().map(Found::named).collect(),
    })
}

impl Enrichment {
    /// Writes the topics, publisher and entities of stored article `id`.
    pub fn apply(&self, store: &dyn crate::db::Store, id: i64) -> Result<()> {
        store.set_article_topics(id, &self.topics, "lexical")?;
        store.set_publisher(id, &self.publisher)?;
        store.set_article_entities(id, &self.entities)?;
        Ok(())
    }
}

/// An article as stored, enough to enrich it again: its fields and page.
pub fn from_stored(m: &crate::db::StoredArticle, html: Option<String>) -> Result<Article> {
    let mut a = Article::new(&m.url)?;
    let list = |v: &Value| -> Vec<String> {
        v.as_array()
            .map(|x| {
                x.iter()
                    .filter_map(|s| s.as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default()
    };
    a.title = m.title.clone();
    a.text = m.body();
    a.meta_description = m.description.clone();
    a.authors = list(&m.authors);
    a.keywords = list(&m.keywords);
    a.tags = list(&m.tags).into_iter().collect();
    a.meta_lang = m.language.clone();
    a.meta_site_name = m.data["meta_site_name"]
        .as_str()
        .unwrap_or_default()
        .to_string();
    a.meta_keywords = list(&m.data["meta_keywords"]);
    a.html = html.unwrap_or_default();
    Ok(a)
}

// ---------------------------------------------------------------- entities

/// A named entity found in an article.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Found {
    /// PERSON, ORG, LOCATION or MISC.
    #[serde(rename = "type")]
    pub entity_type: String,
    #[serde(rename = "text")]
    pub name: String,
    /// Times the article names it.
    pub count: i64,
    /// "author", "publisher", or none for a name in the text.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
    /// An event (a MISC entity named like one).
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub event: bool,
}

impl Found {
    /// The form [`crate::db::Store::set_article_entities`] takes.
    pub fn named(&self) -> NamedEntity {
        let mut meta = serde_json::json!({});
        if self.event {
            meta["event"] = Value::Bool(true);
        }
        NamedEntity {
            entity_type: self.entity_type.clone(),
            name: self.name.clone(),
            meta,
            mentions: self.count.max(1),
            role: self.role.clone().unwrap_or_default(),
            ..Default::default()
        }
    }

    /// Whether `--type` takes it: person, org, place/location, event,
    /// misc; any case.
    pub fn is(&self, want: &str) -> bool {
        match want.trim().to_ascii_lowercase().as_str() {
            "event" | "events" => self.event,
            w => entity_type::parse(w).is_some_and(|t| t == self.entity_type),
        }
    }
}

/// The entities an article names: its authors, its publisher and the
/// names in its title and text, the most named first.
pub fn entities(a: &Article) -> Vec<Found> {
    let ld = json_ld(&a.html);
    let publisher = publisher(a, &ld);
    let mut out: Vec<Found> = Vec::new();
    let mut seen: HashSet<(String, String)> = HashSet::new();
    let mut push = |out: &mut Vec<Found>, f: Found| {
        let Some(name) = clean_entity_name(&f.entity_type, &f.name) else {
            return;
        };
        if seen.insert((f.entity_type.clone(), entity_key(&name))) {
            out.push(Found { name, ..f });
        }
    };
    // Authors: the article's, else JSON-LD's.
    let mut authors: Vec<(String, bool)> = a
        .authors
        .iter()
        .map(|n| (n.clone(), byline_is_org(n, &publisher)))
        .collect();
    if authors.is_empty() {
        authors = ld_authors(&ld)
            .into_iter()
            .map(|(n, org)| {
                let org = org || byline_is_org(&n, &publisher);
                (n, org)
            })
            .collect();
    }
    for (name, org) in authors {
        let name = if org { name } else { clean_byline(&name) };
        if name.is_empty() {
            continue;
        }
        push(
            &mut out,
            Found {
                entity_type: if org {
                    entity_type::ORG
                } else {
                    entity_type::PERSON
                }
                .into(),
                name,
                count: 1,
                role: Some("author".into()),
                event: false,
            },
        );
    }
    // A bare domain is the article's publisher, not an entity's name.
    let domain = !publisher.contains(' ') && publisher.contains('.');
    if !publisher.is_empty() && !domain {
        push(
            &mut out,
            Found {
                entity_type: entity_type::ORG.into(),
                name: publisher,
                count: 1,
                role: Some("publisher".into()),
                event: false,
            },
        );
    }
    let lang = if a.meta_lang.is_empty() {
        "en"
    } else {
        &a.meta_lang
    };
    // A name of the text that is an organization's byline or the
    // publisher ("Straits Times") counts for it, whatever type the text
    // gave it.
    for f in text_entities(&format!("{}.\n{}", a.title, a.text), lang) {
        let k = masthead_key(&f.name);
        if let Some(o) = out.iter_mut().find(|o| {
            o.entity_type == entity_type::ORG && o.role.is_some() && masthead_key(&o.name) == k
        }) {
            o.count += f.count;
            continue;
        }
        push(&mut out, f);
    }
    out
}

/// The article's publisher: JSON-LD's `publisher`, then `og:site_name`,
/// then the domain.
pub fn publisher(a: &Article, ld: &[Value]) -> String {
    for v in ld {
        if let Some(n) = find_key(v, "publisher", 0).and_then(name_of) {
            return n;
        }
    }
    let site = a.meta_site_name.trim();
    if !site.is_empty() && site.len() < 80 {
        return site.to_string();
    }
    let host = url::Url::parse(&a.url)
        .ok()
        .and_then(|u| u.host_str().map(str::to_string))
        .unwrap_or_default();
    host.strip_prefix("www.").unwrap_or(&host).to_string()
}

/// The article's publisher, read from its page.
pub fn publisher_of(a: &Article) -> String {
    publisher(a, &json_ld(&a.html))
}

/// The JSON-LD objects of a page.
fn json_ld(html: &str) -> Vec<Value> {
    let mut out = Vec::new();
    let lower = html.to_ascii_lowercase();
    let mut at = 0;
    while let Some(i) = lower[at..].find("application/ld+json") {
        let start = at + i;
        let Some(open) = lower[start..].find('>') else {
            break;
        };
        let body = start + open + 1;
        let Some(close) = lower[body..].find("</script") else {
            break;
        };
        let text = html[body..body + close].trim();
        if let Ok(v) = serde_json::from_str::<Value>(text) {
            out.push(v);
        }
        at = body + close;
    }
    out
}

/// The first value of `key` anywhere in `v`, depth first.
fn find_key<'a>(v: &'a Value, key: &str, depth: usize) -> Option<&'a Value> {
    if depth > 6 {
        return None;
    }
    match v {
        Value::Object(m) => m
            .get(key)
            .or_else(|| m.values().find_map(|x| find_key(x, key, depth + 1))),
        Value::Array(a) => a.iter().find_map(|x| find_key(x, key, depth + 1)),
        _ => None,
    }
}

/// A name from a JSON-LD string, object or array.
fn name_of(v: &Value) -> Option<String> {
    let n = match v {
        Value::String(s) => s.clone(),
        Value::Object(m) => m.get("name").and_then(Value::as_str)?.to_string(),
        Value::Array(a) => return a.iter().find_map(name_of),
        _ => return None,
    };
    let n = n.trim();
    (!n.is_empty() && n.len() < 120 && !n.starts_with("http")).then(|| n.to_string())
}

/// JSON-LD authors: (name, is an organization).
fn ld_authors(ld: &[Value]) -> Vec<(String, bool)> {
    let mut out = Vec::new();
    for v in ld {
        let Some(a) = find_key(v, "author", 0) else {
            continue;
        };
        let items: Vec<&Value> = match a {
            Value::Array(x) => x.iter().collect(),
            x => vec![x],
        };
        for it in items {
            let org = it
                .get("@type")
                .and_then(Value::as_str)
                .is_some_and(|t| t.contains("Organization"));
            if let Some(n) = name_of(it) {
                let org = org || byline_is_org(&n, "");
                out.push((n, org));
            }
        }
        if !out.is_empty() {
            break;
        }
    }
    out
}

/// Whether a byline names an organization: a news agency, a desk or the
/// publisher itself.
pub fn byline_is_org(name: &str, publisher: &str) -> bool {
    const ORGS: &[&str] = &[
        "associated press",
        "reuters",
        "agence france",
        "afp",
        "bloomberg",
        "pa media",
        "press association",
        "dpa",
        "xinhua",
        "ansa",
        "efe",
        "kyodo",
        "yonhap",
        "tass",
        "ap ",
        "staff",
        "newsroom",
        "editorial",
        "news desk",
        "desk",
        "wire",
        "team",
        "editors",
        "news service",
        "news agency",
        "redaction",
        "rédaction",
        "redaktion",
        "redação",
        "redacao",
        "redacția",
        "redactia",
        "redazione",
        "redacción",
        "redaccion",
        "redactie",
        "redakcja",
        "redakce",
        "редакция",
        "σύνταξη",
        "agência",
        "agencia",
    ];
    /// Words of a newspaper's name ("The Straits Times", "DER SPIEGEL",
    /// "Fox News Digital").
    const MASTHEAD: &[&str] = &[
        "times",
        "post",
        "journal",
        "gazette",
        "herald",
        "tribune",
        "telegraph",
        "chronicle",
        "spiegel",
        "digital",
        "daily",
        "observer",
        "magazine",
        "radio",
        "tv",
        "television",
        "broadcasting",
        "zeitung",
        "monde",
        "online",
        "news",
    ];
    let n = format!("{} ", name.trim().to_lowercase());
    if !publisher.is_empty() && masthead_key(name) == masthead_key(publisher) {
        return true;
    }
    if entity_key(name).split(' ').any(|w| MASTHEAD.contains(&w)) {
        return true;
    }
    let bare = name.trim();
    if (2..=5).contains(&bare.len()) && bare.chars().all(|c| c.is_ascii_uppercase()) {
        return true;
    }
    ORGS.iter().any(|o| {
        n.starts_with(o)
            || n.contains(&format!(" {o}"))
            || (o.ends_with(' ') && n.contains(&format!(" {}", o.trim())))
    })
}

/// A name compared with a publisher's: its key without a leading article
/// ("The Straits Times" and "Straits Times", "Le Monde" and "Monde").
pub fn masthead_key(name: &str) -> String {
    let k = entity_key(name);
    for a in [
        "the", "der", "die", "das", "le", "la", "les", "el", "il", "lo", "de",
    ] {
        if let Some(rest) = k.strip_prefix(a).and_then(|r| r.strip_prefix(' ')) {
            return rest.to_string();
        }
    }
    k
}

/// A person's byline without "By", roles or places ("By Jane Doe, Paris
/// correspondent" is "Jane Doe").
fn clean_byline(n: &str) -> String {
    let n = n.trim();
    let n = n
        .strip_prefix("By ")
        .or_else(|| n.strip_prefix("by "))
        .unwrap_or(n);
    let n = n.split([',', '|', '(']).next().unwrap_or(n).trim();
    let n = n.split(" in ").next().unwrap_or(n).trim();
    if n.split_whitespace().count() > 5 {
        return String::new();
    }
    n.to_string()
}

// Cues for typing names in text.

const PERSON_TITLES: &[&str] = &[
    "mr",
    "mrs",
    "ms",
    "miss",
    "dr",
    "prof",
    "professor",
    "president",
    "senator",
    "sen",
    "rep",
    "representative",
    "gov",
    "governor",
    "mayor",
    "minister",
    "chancellor",
    "king",
    "queen",
    "prince",
    "princess",
    "pope",
    "judge",
    "justice",
    "general",
    "gen",
    "col",
    "colonel",
    "capt",
    "captain",
    "sir",
    "dame",
    "lord",
    "lady",
    "rev",
    "reverend",
    "coach",
    "ceo",
    "chief",
    "spokesman",
    "spokeswoman",
    "spokesperson",
    "chairman",
    "chairwoman",
    "chair",
    "secretary",
    "ambassador",
    "lt",
    "sgt",
    "officer",
    "detective",
    "inspector",
    "premier",
    "sheikh",
    "emir",
    "director",
    "founder",
    "manager",
    "striker",
    "midfielder",
    "defender",
    "goalkeeper",
    "actor",
    "actress",
    "singer",
    "author",
    "commissioner",
    "speaker",
    "leader",
    "vice",
    "deputy",
    "former",
    "late",
    "cfo",
    "cto",
    "coroner",
    "sheriff",
    "sergeant",
    "lieutenant",
    "det",
    "constable",
    "trooper",
    "attorney",
    "councilmember",
    "councilman",
    "councilwoman",
    "councillor",
    "councilor",
    "superintendent",
    "trustee",
    "alderman",
    "supervisor",
    "presidente",
    "presidenta",
    "ministro",
    "ministra",
    "alcalde",
    "alcaldesa",
    "secretario",
    "secretaria",
    "diputado",
    "diputada",
    "senador",
    "senadora",
    "gobernador",
    "gobernadora",
    "ministre",
    "président",
    "présidente",
    "maire",
    "député",
    "députée",
    "bundeskanzler",
    "bundeskanzlerin",
    "senatore",
    "sindaco",
    "sindaca",
    "senatrice",
    "deputato",
    "deputata",
    "governatore",
    "prefeito",
    "prefeita",
    "deputado",
    "deputada",
    "governador",
    "governadora",
    "vereador",
    "juiz",
    "juíza",
    "onorevole",
    "cardinale",
    "dottor",
    "dottoressa",
    "signor",
    "signora",
    "senhor",
    "senhora",
    "dom",
];

const PERSON_VERBS: &[&str] = &[
    "said",
    "says",
    "told",
    "added",
    "wrote",
    "asked",
    "explained",
    "argued",
    "noted",
    "warned",
    "insisted",
    "claimed",
    "admitted",
    "tweeted",
    "posted",
    "announced",
    "stated",
    "replied",
    "recalled",
    "who",
    "whose",
];

const ORG_WORDS: &[&str] = &[
    "chamber",
    "inc",
    "corp",
    "corporation",
    "co",
    "ltd",
    "llc",
    "plc",
    "gmbh",
    "ag",
    "sa",
    "group",
    "bank",
    "university",
    "college",
    "school",
    "party",
    "ministry",
    "department",
    "agency",
    "council",
    "committee",
    "commission",
    "court",
    "association",
    "institute",
    "foundation",
    "company",
    "union",
    "organization",
    "organisation",
    "federation",
    "police",
    "army",
    "navy",
    "force",
    "forces",
    "parliament",
    "congress",
    "senate",
    "government",
    "fc",
    "club",
    "times",
    "post",
    "journal",
    "news",
    "airlines",
    "airways",
    "motors",
    "systems",
    "technologies",
    "labs",
    "press",
    "network",
    "office",
    "service",
    "services",
    "authority",
    "board",
    "fund",
    "reserve",
    "exchange",
    "industries",
    "holdings",
    "partners",
    "media",
    "hospital",
    "church",
    "assembly",
    "administration",
    "bureau",
    "center",
    "centre",
    "society",
    "trust",
    "alliance",
    "coalition",
    "front",
    "movement",
    "brigade",
    "brigades",
    "guard",
    "unit",
    "team",
    "league",
    "nations",
    "cabinet",
    "tribunal",
    "railways",
    "energy",
    "pharmaceuticals",
    "studios",
    "records",
    "magazine",
    "telegraph",
    "herald",
    "tribune",
    "gazette",
    "broadcasting",
    "television",
    "radio",
    "digital",
    "tv",
    "daily",
    "weekly",
    "observer",
    "chronicle",
    "reuters",
    "spiegel",
    "zeitung",
    "monde",
    "pais",
    "euronews",
];

/// Short forms written for a country, read as its name.
const COUNTRY_FORMS: &[(&str, &str)] = &[
    ("us", "United States"),
    ("u.s", "United States"),
    ("usa", "United States"),
    ("u.s.a", "United States"),
    ("uk", "United Kingdom"),
    ("u.k", "United Kingdom"),
    ("uae", "United Arab Emirates"),
    ("estados unidos", "United States"),
    ("états-unis", "United States"),
    ("etats-unis", "United States"),
    ("stati uniti", "United States"),
    ("vereinigte staaten", "United States"),
    ("reino unido", "United Kingdom"),
    ("royaume-uni", "United Kingdom"),
];

/// Upper-case words that name no organization.
const NOT_ORGS: &[&str] = &[
    "pov",
    "rss",
    "ong",
    "faq",
    "diy",
    "ai",
    "ceo",
    "cfo",
    "coo",
    "cto",
    "gdp",
    "tv",
    "pm",
    "am",
    "ev",
    "evs",
    "ipo",
    "faq",
    "usd",
    "eur",
    "ok",
    "dna",
    "rna",
    "hiv",
    "aids",
    "covid",
    "lgbt",
    "lgbtq",
    "diy",
    "vip",
    "mvp",
    "ufc",
    "pdf",
    "app",
    "apps",
    "gps",
    "led",
    "suv",
    "rpm",
    "mph",
    "kph",
    "phd",
    "llm",
    "api",
    "it",
    "live",
    "mega",
    "video",
    "watch",
    "update",
    "breaking",
    "news",
    "opinion",
    "photos",
    "exclusive",
    "read",
    "more",
    "new",
    "top",
    "best",
    "free",
    "sale",
    "plus",
];

/// Words that end a name when they trail it ("Red Star LIVE").
const TRAILING: &[&str] = &[
    "live",
    "video",
    "videos",
    "update",
    "updates",
    "breaking",
    "exclusive",
    "photos",
    "watch",
];

/// Determiners that start a new name inside a run of capitalized words
/// ("Νότιας Κορέας Η Σύνοδος Κορυφής", "AAA That").
const SPLITTERS: &[&str] = &[
    "the", "that", "this", "these", "those", "our", "their", "his", "her", "its", "ο", "η", "οι",
    "το", "τα", "του", "της", "των", "τον", "την", "στο", "στη", "στην", "στον", "στα",
];

const ORG_NAMES: &[&str] = &[
    "white house",
    "pentagon",
    "kremlin",
    "congress",
    "senate",
    "parliament",
    "supreme court",
    "downing street",
    "elysee",
    "nato",
    "google",
    "apple",
    "microsoft",
    "amazon",
    "meta",
    "facebook",
    "tesla",
    "nvidia",
    "openai",
    "anthropic",
    "samsung",
    "toyota",
    "boeing",
    "airbus",
    "netflix",
    "disney",
    "intel",
    "ibm",
    "oracle",
    "uber",
    "spacex",
    "twitter",
    "youtube",
    "tiktok",
    "reuters",
    "hamas",
    "hezbollah",
    "taliban",
    "fifa",
    "uefa",
    "unesco",
    "unicef",
    "interpol",
    "europol",
    "opec",
    "walmart",
    "pfizer",
    "moderna",
    "huawei",
    "alibaba",
    "tencent",
    "baidu",
    "sony",
    "nissan",
    "volkswagen",
    "bmw",
    "mercedes",
    "shell",
    "chevron",
    "exxonmobil",
    "bp",
    "gazprom",
    "aramco",
    "nasa",
    "pentagon",
    "kremlin",
];

/// Words that make a phrase boilerplate, not a name ("Getty Images",
/// "Independent Membership").
const BOILERPLATE: &[&str] = &[
    "membership",
    "subscription",
    "subscriptions",
    "subscriber",
    "subscribers",
    "newsletter",
    "newsletters",
    "images",
    "photo",
    "photos",
    "photograph",
    "getty",
    "shutterstock",
    "cookie",
    "cookies",
    "advertisement",
    "sponsored",
    "copyright",
    "login",
    "logoff",
    "logout",
    "podcast",
    "podcasts",
    "konto",
    "account",
    "abo",
    "abonnement",
    "anmelden",
    "abonnieren",
];

/// Leading words never part of a name: determiners and calls to action
/// ("The Olympic Games", "Get ST app").
const LEADING: &[&str] = &[
    "how",
    "why",
    "what",
    "when",
    "where",
    "who",
    "which",
    "this",
    "these",
    "those",
    "here",
    "there",
    "the",
    "a",
    "an",
    "by",
    "get",
    "read",
    "watch",
    "listen",
    "subscribe",
    "sign",
    "follow",
    "download",
    "click",
    "share",
    "join",
    "register",
    "login",
    "logoff",
    "logout",
    "log",
    "more",
    "see",
    "view",
    "explore",
    "advertisement",
    "hey",
    "january",
    "february",
    "march",
    "july",
    "september",
    "october",
    "november",
    "december",
];

/// Cue words kept as names on their own.
const LONE_NAMES: &[&str] = &["congress", "parliament", "senate", "reuters", "euronews"];

/// First words of place names ("Los Angeles", "Sri Lanka").
const PLACE_PREFIXES: &[&str] = &[
    "los", "las", "san", "santa", "são", "sao", "port", "fort", "cape", "rio", "puerto", "costa",
    "sri", "hong", "tel", "abu", "kuala", "buenos", "saudi",
];

/// Last words of place names ("Red Sea", "Gaza City").
const PLACE_WORDS: &[&str] = &[
    "sea",
    "ocean",
    "river",
    "island",
    "islands",
    "valley",
    "mountains",
    "lake",
    "bay",
    "coast",
    "gulf",
    "strait",
    "peninsula",
    "city",
    "county",
    "province",
    "region",
    "republic",
    "kingdom",
    "street",
    "avenue",
    "square",
    "airport",
    "states",
];

/// Compass words: a place when they lead ("East Timor") or follow
/// middle, far or near ("Middle East"), not after a first name
/// ("Kanye West").
const COMPASS: &[&str] = &["east", "west", "north", "south"];

/// Single words that are events: holidays and summits.
const EVENT_NAMES: &[&str] = &[
    "christmas",
    "easter",
    "ramadan",
    "eid",
    "thanksgiving",
    "hanukkah",
    "diwali",
    "carnival",
    "cop28",
    "cop29",
    "cop30",
    "cop31",
    "g7",
    "g20",
];

const EVENT_WORDS: &[&str] = &[
    "year",
    "gala",
    "fair",
    "biennale",
    "olympics",
    "olympic",
    "games",
    "cup",
    "championship",
    "championships",
    "war",
    "summit",
    "election",
    "elections",
    "festival",
    "conference",
    "crisis",
    "revolution",
    "prix",
    "open",
    "series",
    "bowl",
    "marathon",
    "expo",
    "week",
    "day",
    "awards",
    "oscars",
    "grammys",
    "referendum",
    "primary",
    "primaries",
    "tournament",
    "derby",
];

/// Places (lower case): continents, regions, countries, US states and big
/// cities.
static PLACES: LazyLock<HashSet<&'static str>> = LazyLock::new(|| {
    include_str!("../resources/places.txt")
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .collect()
});

/// Countries in 27 languages ("alemania", "allemagne"), folded, to their
/// English names: one entity whatever language names it.
static COUNTRIES: LazyLock<HashMap<&'static str, &'static str>> = LazyLock::new(|| {
    include_str!("../resources/countries.tsv")
        .lines()
        .filter(|l| !l.starts_with('#'))
        .filter_map(|l| l.split_once('\t'))
        .collect()
});

/// A country's English name, from its name in any of 27 languages.
pub fn country(name: &str) -> Option<&'static str> {
    COUNTRIES.get(name.trim().to_lowercase().as_str()).copied()
}

/// ISO 3166-1 codes by English country name.
static CODES: LazyLock<HashMap<&'static str, (&'static str, &'static str)>> = LazyLock::new(|| {
    include_str!("../resources/country-codes.tsv")
        .lines()
        .filter(|l| !l.starts_with('#'))
        .filter_map(|l| {
            let mut f = l.split('\t');
            let (a2, a3, name) = (f.next()?, f.next()?, f.next()?);
            Some((name, (a2, a3)))
        })
        .collect()
});

/// A country's ISO 3166-1 alpha-2 and alpha-3 codes, by its name in any
/// of 27 languages or its English name.
pub fn country_code(name: &str) -> Option<(&'static str, &'static str)> {
    let english = country(name).unwrap_or(name.trim());
    CODES.get(english).copied()
}

/// Generic bodies a story names without naming which one.
const GENERIC_ORGS: &[&str] = &[
    "city council",
    "city hall",
    "school board",
    "board of education",
    "police department",
    "fire department",
    "county commission",
    "planning commission",
];

/// Words never names on their own, capitalized or not.
const NOT_NAMES: &[&str] = &[
    // Spanish articles and prepositions quoted in English text.
    "el",
    "los",
    "las",
    "del",
    "por",
    "para",
    "una",
    "con",
    "monday",
    "tuesday",
    "wednesday",
    "thursday",
    "friday",
    "saturday",
    "sunday",
    "january",
    "february",
    "march",
    "april",
    "may",
    "june",
    "july",
    "august",
    "september",
    "october",
    "november",
    "december",
    "i",
    "i'm",
    "i've",
    "i'd",
    "i'll",
    "today",
    "yesterday",
    "tomorrow",
    "mr",
    "mrs",
    "ms",
    "dr",
    "read",
    "watch",
    "click",
    "share",
    "sign",
    "subscribe",
    "photo",
    "video",
    "image",
    "advertisement",
    "getty",
    "images",
    "ap",
    "updated",
    "published",
    "copyright",
    "follow",
    "more",
    "related",
    "also",
    "however",
    "meanwhile",
    "although",
    "according",
    "after",
    "before",
    "but",
    "and",
    "or",
    "the",
    "a",
    "an",
    "it",
    "he",
    "she",
    "they",
    "we",
    "you",
    "his",
    "her",
    "their",
    "our",
    "its",
    "this",
    "that",
    "these",
    "those",
    "there",
    "here",
    "what",
    "when",
    "where",
    "why",
    "how",
    "who",
    "if",
    "in",
    "on",
    "at",
    "for",
    "with",
    "by",
    "from",
    "as",
    "so",
    "yet",
    "not",
    "no",
    "yes",
    "one",
    "two",
    "three",
    "first",
    "last",
    "new",
    "now",
    "then",
    "still",
    "just",
    "some",
    "many",
    "most",
    "all",
];

/// Lower-case words that may sit inside a name ("Bank of England").
const JOINERS: &[&str] = &[
    "of", "de", "del", "della", "da", "di", "du", "la", "le", "van", "von", "der", "den", "al",
    "el", "bin", "ibn", "y", "&",
];

/// A name span in the text, with what stands around it.
struct Span {
    words: Vec<String>,
    /// It starts a sentence (so its first capital proves nothing).
    sentence_start: bool,
    before: String,
    after: String,
}

/// Capitalized runs of words in `text`.
fn spans(text: &str) -> Vec<Span> {
    let mut out = Vec::new();
    let mut cur: Vec<String> = Vec::new();
    let mut cur_start = false;
    let mut before = String::new();
    let mut prev = String::new();
    let mut sentence_start = true;
    let flush =
        |out: &mut Vec<Span>, cur: &mut Vec<String>, start: bool, before: &str, after: &str| {
            while cur.last().is_some_and(|w| JOINERS.contains(&w.as_str())) {
                cur.pop();
            }
            if !cur.is_empty() {
                out.push(Span {
                    words: std::mem::take(cur),
                    sentence_start: start,
                    before: before.to_string(),
                    after: after.to_lowercase(),
                });
            }
            cur.clear();
        };
    for raw in text.split_whitespace() {
        let w = raw.trim_matches(|c: char| {
            !c.is_alphanumeric() && c != '&' && c != '.' && c != '\'' && c != '\u{2019}'
        });
        let w = w.trim_end_matches('.').trim_start_matches('\'');
        // A possessive ends the name: "Donald Trump's G20 plan".
        let possessive = ["'s", "\u{2019}s", "'S", "\u{2019}S"]
            .iter()
            .find_map(|p| w.strip_suffix(p))
            .filter(|b| b.chars().any(char::is_alphabetic));
        // "Nuggets' Jokic": a plural's possessive ends it too.
        let possessive = possessive.or_else(|| {
            ["s'", "s\u{2019}"]
                .iter()
                .any(|p| w.ends_with(p))
                .then(|| &w[..w.len() - w.chars().last().map_or(0, char::len_utf8)])
        });
        let w = possessive.unwrap_or(w);
        let ends = possessive.is_some()
            || (raw.ends_with([
                '.', '!', '?', ':', ';', ',', ')', ']', '"', '\u{201d}', '\u{00bb}', '|',
            ]) && !is_initial(raw));
        let ends_sentence =
            raw.ends_with(['.', '!', '?', ':', '"', '\u{201d}']) && !is_initial(raw);
        let opens = raw.starts_with(['(', '[', '"', '\u{201c}', '\u{00ab}', '\u{201e}']);
        if opens && !cur.is_empty() {
            flush(&mut out, &mut cur, cur_start, &before, w);
        }
        let cap =
            w.chars().next().is_some_and(char::is_uppercase) && w.chars().any(char::is_alphabetic);
        let lw = w.to_lowercase();
        if cap && !cur.is_empty() && SPLITTERS.contains(&lw.as_str()) {
            flush(&mut out, &mut cur, cur_start, &before, "");
        }
        if cap {
            if cur.is_empty() {
                cur_start = sentence_start;
                before = prev.clone();
            }
            cur.push(w.to_string());
        } else if !cur.is_empty() && JOINERS.contains(&lw.as_str()) && !ends {
            cur.push(lw.clone());
        } else if !cur.is_empty() {
            flush(&mut out, &mut cur, cur_start, &before, &lw);
        }
        if ends && !cur.is_empty() {
            flush(&mut out, &mut cur, cur_start, &before, "");
        }
        prev = lw;
        sentence_start = ends_sentence || raw.ends_with('\n');
    }
    flush(&mut out, &mut cur, cur_start, &before, "");
    out
}

/// The places stories are filed from: a paragraph begun by a name in
/// capitals and a comma or a dash ("MACON, Ga. —", "LONDON (Reuters) -"),
/// as entity keys.
fn datelines(text: &str) -> HashSet<String> {
    static STATE: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(r"(?m)^\s*\p{Lu}[\p{Lu}'.\-]+(?: \p{Lu}[\p{Lu}'.\-]+){0,2}, ([A-Z][a-z]{0,4}\.(?:[A-Z]\.)?)")
            .expect("the state pattern compiles")
    });
    static DATELINE: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(r"(?m)^\s*(\p{Lu}[\p{Lu}'.\-]+(?: \p{Lu}[\p{Lu}'.\-]+){0,2})(?:,| \(| [\-\x{2013}\x{2014}])")
            .expect("the dateline pattern compiles")
    });
    let mut out: HashSet<String> = DATELINE
        .captures_iter(text)
        .filter_map(|c| {
            let k = entity_key(c.get(1)?.as_str());
            (k.len() >= 3 && !NOT_ORGS.contains(&k.as_str()) && !ORG_NAMES.contains(&k.as_str()))
                .then_some(k)
        })
        .collect();
    // "MACON, Ga. —": Georgia too, when the text names it.
    out.extend(
        STATE
            .captures_iter(text)
            .filter_map(|c| crate::gazetteer::state(c.get(1)?.as_str()))
            .map(entity_key),
    );
    out
}

/// "NEW" as "New", "MCDONALD'S" as "Mcdonald's".
fn title_case(w: &str) -> String {
    let mut c = w.chars();
    match c.next() {
        Some(f) => f
            .to_uppercase()
            .chain(c.flat_map(char::to_lowercase))
            .collect(),
        None => String::new(),
    }
}

/// "J." or "U.S." : dots that do not end a sentence.
fn is_initial(w: &str) -> bool {
    let core = w.trim_end_matches([',', ')', '"']);
    let letters = core.chars().filter(|c| c.is_alphabetic()).count();
    core.ends_with('.') && letters <= 3 && core.chars().next().is_some_and(char::is_uppercase)
}

/// The names in a text, typed by cues, the most named first.
pub fn text_entities(text: &str, lang: &str) -> Vec<Found> {
    let stop = crate::text::StopWords::new(lang)
        .or_else(|_| crate::text::StopWords::new("en"))
        .ok();
    let is_stop = |w: &str| {
        let l = w.to_lowercase();
        NOT_NAMES.contains(&l.as_str()) || stop.as_ref().is_some_and(|s| s.contains(&l))
    };
    // Votes per name key: type -> weight; and the surface forms.
    let mut votes: HashMap<String, BTreeMap<&'static str, i64>> = HashMap::new();
    let mut names: HashMap<String, String> = HashMap::new();
    let mut counts: HashMap<String, i64> = HashMap::new();
    let mut events: HashSet<String> = HashSet::new();
    let mut singles: Vec<(String, bool)> = Vec::new();
    // The text's words, to count phrases ("trump" against "however
    // trump") and to know which words it also writes in lower case.
    let tokens: Vec<&str> = text
        .split(|c: char| !(c.is_alphanumeric() || c == '\'' || c == '\u{2019}'))
        .filter(|w| !w.is_empty())
        .collect();
    let lower_written: HashSet<String> = tokens
        .iter()
        .filter(|w| w.chars().next().is_some_and(char::is_lowercase))
        .map(|w| w.to_string())
        .collect();
    let folded: Vec<String> = tokens.iter().map(|w| w.to_lowercase()).collect();
    let times = |phrase: &[String]| {
        let p: Vec<String> = phrase.iter().map(|w| w.to_lowercase()).collect();
        if p.is_empty() || p.len() > folded.len() {
            return 0;
        }
        folded
            .windows(p.len())
            .filter(|w| *w == p.as_slice())
            .count()
    };
    let low = |w: &str| w.to_lowercase().trim_end_matches('.').to_string();
    let datelines = datelines(text);
    for sp in spans(text) {
        let mut words = sp.words;
        let mut start = sp.sentence_start;
        let mut titled = PERSON_TITLES.contains(&sp.before.trim_end_matches('.'));
        if words.len() > 8 || words.iter().any(|w| BOILERPLATE.contains(&low(w).as_str())) {
            continue;
        }
        // An organization's name keeps its title-like words ("General
        // Motors", "Justice Department"); otherwise the name starts after
        // the last title ("G20 Mr Trump", "Secretary of State Marco
        // Rubio").
        let org_named = words
            .last()
            .is_some_and(|w| ORG_WORDS.contains(&low(w).as_str()))
            || ORG_NAMES.contains(&entity_key(&words.join(" ")).as_str());
        if !org_named
            && let Some(i) = words
                .iter()
                .rposition(|w| PERSON_TITLES.contains(&low(w).as_str()))
            && i + 1 < words.len()
        {
            let rest = words.split_off(i + 1);
            words = if rest
                .first()
                .is_some_and(|w| JOINERS.contains(&low(w).as_str()))
            {
                rest[rest.len().saturating_sub(2)..].to_vec()
            } else {
                rest
            };
            titled = true;
            start = false;
        }
        // Leading determiners, calls to action and day names; at a
        // sentence start, a word that is a stop word or written in lower
        // case elsewhere, when the rest is the more frequent phrase
        // ("However Trump" but "New York").
        while words.len() > 1 {
            let l = low(&words[0]);
            let drop = LEADING.contains(&l.as_str())
                || (start
                    && !JOINERS.contains(&l.as_str())
                    && (is_stop(&words[0]) || lower_written.contains(&l))
                    && times(&words[1..]) > times(&words));
            if !drop {
                break;
            }
            words.remove(0);
            start = false;
        }
        // A lower-case connector left in front ("of State ...").
        while words
            .first()
            .is_some_and(|w| w.chars().next().is_some_and(char::is_lowercase))
        {
            words.remove(0);
        }
        // A lone letter in front ("H Res"), words that trail a name ("LIVE"),
        // and a place after "of" ("Kevin Kiley of California").
        while words.len() > 1 && words[0].chars().count() == 1 && words[0] != "&" {
            words.remove(0);
        }
        while words.len() > 1
            && words.last().is_some_and(|w| {
                let l = low(w);
                TRAILING.contains(&l.as_str())
                    || [
                        "in", "on", "at", "of", "to", "for", "and", "or", "with", "by", "from",
                        "as", "is", "are", "was", "the", "a", "an",
                    ]
                    .contains(&l.as_str())
            })
        {
            words.pop();
        }
        if let Some(i) = words.iter().position(|w| w == "of")
            && i >= 2
            && PLACES.contains(entity_key(&words[i + 1..].join(" ")).as_str())
        {
            words.truncate(i);
        }
        if words.len() > 3
            && words[2] == "of"
            && crate::givennames::is_given(&words[0])
            && !words[..2].iter().any(|w| {
                let l = low(w);
                ORG_WORDS.contains(&l.as_str())
                    || EVENT_WORDS.contains(&l.as_str())
                    || PLACE_WORDS.contains(&l.as_str())
                    || PLACE_PREFIXES.contains(&l.as_str())
                    || COMPASS.contains(&l.as_str())
            })
        {
            // "Jane Smith of Acme Corp": the person, not one long name;
            // "Bank of America" keeps its "of" (a cue word comes first).
            words.truncate(2);
        }
        if words.is_empty() || words.len() > 6 {
            continue;
        }
        // Capitals throughout: a headline when long; a dateline or a
        // shouted name otherwise, written as a name.
        let shouted = words
            .iter()
            .all(|w| w.chars().any(char::is_alphabetic) && !w.chars().any(char::is_lowercase));
        if shouted
            && words.len() >= 3
            && !words
                .last()
                .is_some_and(|w| ORG_WORDS.contains(&low(w).as_str()))
        {
            continue;
        }
        if shouted
            && (words.len() > 1
                || words[0].chars().count() > 6
                || PLACES.contains(words[0].to_lowercase().as_str()))
        {
            words = words.iter().map(|w| title_case(w)).collect();
        }
        let mut name = words.join(" ");
        let folded = name.to_lowercase();
        if let Some(full) = COUNTRY_FORMS
            .iter()
            .find(|(f, _)| *f == folded)
            .map(|(_, f)| *f)
            .or_else(|| country(&folded))
        {
            name = full.to_string();
            words = name.split(' ').map(str::to_string).collect();
        }
        let key = entity_key(&name);
        if key.is_empty() || key.len() < 2 || GENERIC_ORGS.contains(&key.as_str()) {
            continue;
        }
        if datelines.contains(&key) {
            // "MACON, Ga. —": the place a story is filed from.
            if shouted {
                name = words
                    .iter()
                    .map(|w| title_case(w))
                    .collect::<Vec<_>>()
                    .join(" ");
            }
            *votes
                .entry(key.clone())
                .or_default()
                .entry(entity_type::LOCATION)
                .or_default() += 3;
            names.entry(key.clone()).or_insert(name);
            *counts.entry(key).or_default() += 1;
            continue;
        }
        if words.len() == 1 {
            let k = key.as_str();
            let two_caps = name.chars().count() == 2 && name.chars().all(|c| c.is_uppercase());
            let cue = ORG_WORDS.contains(&k)
                || EVENT_WORDS.contains(&k)
                || PLACE_WORDS.contains(&k)
                || COMPASS.contains(&k)
                || LEADING.contains(&k);
            if NOT_ORGS.contains(&k)
                || (two_caps && !matches!(k, "uk" | "us" | "eu" | "un" | "nz"))
                || (cue && !LONE_NAMES.contains(&k))
            {
                continue;
            }
        }
        if words.iter().all(|w| crate::gazetteer::demonym(w).is_some()) {
            // "German", "South Korean": an adjective of a country.
            continue;
        }
        let lower: Vec<String> = words.iter().map(|w| w.to_lowercase()).collect();
        // A name Wikidata knows: its type, a strong vote.
        if let Some((t, _)) = crate::gazetteer::known(&name)
            && (words.len() > 1 || crate::gazetteer::common_rank(&key).is_none_or(|r| r > 5000))
        {
            let t = entity_type::parse(t).unwrap_or(entity_type::MISC);
            if t == entity_type::EVENT {
                events.insert(key.clone());
            }
            *votes.entry(key.clone()).or_default().entry(t).or_default() += 4;
            names.entry(key.clone()).or_insert(name);
            *counts.entry(key).or_default() += 1;
            continue;
        }
        // Typed by the learned prior alone: a weak vote.
        let mut prior_typed = false;
        let last = lower.last().map(String::as_str).unwrap_or("");
        let acronym = words.len() == 1
            && (2..=6).contains(&name.len())
            && name
                .chars()
                .all(|c| c.is_ascii_uppercase() || c == '.' || c == '&')
            && name.chars().filter(char::is_ascii_uppercase).count() >= 2;
        // A single word is a city only when big and no one's name or an
        // everyday word ("Jackson", "Mobile", "Reading" are not).
        let place = PLACES.contains(key.as_str())
            || country(&key).is_some()
            || crate::gazetteer::place(&key).is_some_and(|p| {
                words.len() > 1
                    || (p.population >= 100_000
                        && !crate::givennames::is_given(&key)
                        && !crate::givennames::is_surname(&key)
                        && crate::gazetteer::common_rank(&key).is_none_or(|r| r > 5000))
            });
        let org = ORG_WORDS.contains(&last)
            || (words.len() > 1 && crate::gazetteer::ORG_SUFFIXES.contains(&last))
            || crate::gazetteer::company(&name).is_some_and(|_| {
                words.len() > 1 || crate::gazetteer::common_rank(&key).is_none_or(|r| r > 5000)
            })
            || lower.first().is_some_and(|f| {
                [
                    "university",
                    "bank",
                    "ministry",
                    "department",
                    "council",
                    "office",
                    "church",
                ]
                .contains(&f.as_str())
            })
            || ORG_NAMES.contains(&key.as_str());
        let first = lower.first().map(String::as_str).unwrap_or("");
        let event = (EVENT_WORDS.contains(&last) || EVENT_WORDS.contains(&first))
            && words.len() > 1
            && !(first == "the" && last == "year");
        let named_event = words.len() == 1 && EVENT_NAMES.contains(&key.as_str());
        let placed = PLACE_PREFIXES.contains(&first)
            || PLACE_WORDS.contains(&last)
            || (COMPASS.contains(&first) && words.len() > 1)
            || lower.windows(2).any(|p| {
                ["middle", "far", "near"].contains(&p[0].as_str())
                    && COMPASS.contains(&p[1].as_str())
            });
        let verb = PERSON_VERBS.contains(&sp.after.as_str()) || sp.before == "according";
        if words.len() == 1 {
            if start && !place && !acronym && !org && is_stop(&name) {
                continue;
            }
            if is_stop(&name) {
                continue;
            }
            let t = if named_event {
                Some(entity_type::EVENT)
            } else if place {
                Some(entity_type::LOCATION)
            } else if org || (acronym && !matches!(key.as_str(), "us" | "uk" | "eu" | "un")) {
                Some(entity_type::ORG)
            } else if matches!(key.as_str(), "us" | "uk" | "usa") {
                Some(entity_type::LOCATION)
            } else if matches!(key.as_str(), "eu" | "un") {
                Some(entity_type::ORG)
            } else if titled {
                Some(entity_type::PERSON)
            } else {
                None
            };
            match t {
                Some(t) => {
                    *votes.entry(key.clone()).or_default().entry(t).or_default() += 2;
                    names.entry(key.clone()).or_insert(name);
                    *counts.entry(key).or_default() += 1;
                }
                None => singles.push((name, start)),
            }
            continue;
        }
        // Exact names first, then cues: organization, event, a person's
        // title or verb, places.
        let t = if ORG_NAMES.contains(&key.as_str()) {
            entity_type::ORG
        } else if place {
            entity_type::LOCATION
        } else if org {
            entity_type::ORG
        } else if event {
            events.insert(key.clone());
            entity_type::EVENT
        } else if words.len() > 1
            && COUNTRY_FORMS
                .iter()
                .any(|(f, _)| *f == lower[0].trim_end_matches('.'))
        {
            // "U.S. House", "UK Border Force": the country's institution.
            if words[0].contains('.') && !words[0].ends_with('.') {
                words[0].push('.');
                name = words.join(" ");
            }
            entity_type::ORG
        } else if titled || verb {
            entity_type::PERSON
        } else if placed {
            entity_type::LOCATION
        } else if words.len() <= 3
            && !lower.iter().all(|w| lower_written.contains(w))
            && words.iter().all(|w| {
                w.chars()
                    .all(|c| c.is_alphabetic() || c == '-' || c == '\'' || c == '.')
            })
            && words
                .iter()
                .all(|w| w.chars().skip(1).any(char::is_lowercase) || w.len() <= 2)
            // Begun by someone's first name: "Funko Pops", "Seagrove
            // Beach" and "Willy Wonka Experience" are not people (a
            // title or a speech verb names one without it, above).
            && (crate::givennames::is_given(&words[0])
                // Or ended by a common surname the text never writes in
                // lower case ("Okonkwo Garcia", not "Morning Brown rice").
                || (crate::givennames::is_surname(&lower[lower.len() - 1])
                    && !lower_written.contains(&lower[lower.len() - 1])
                    && !is_stop(&words[0])))
            // Unless names ending so are mostly something else; a known
            // first name and a known surname together still make a person
            // ("Malik Washington", where "… Washington" is mostly a place).
            && (crate::typeprior::of_last(&lower[lower.len() - 1])
                .is_none_or(|t| t == entity_type::PERSON)
                || (crate::givennames::is_given(&words[0])
                    && crate::givennames::is_surname(&lower[lower.len() - 1])))
        {
            // Two or three plain capitalized words begun by a given name:
            // most often a person; a weak vote, outweighed by any cue
            // elsewhere.
            *votes
                .entry(key.clone())
                .or_default()
                .entry(entity_type::PERSON)
                .or_default() += 1;
            names.entry(key.clone()).or_insert(name);
            *counts.entry(key).or_default() += 1;
            continue;
        } else if words.len() > 1
            && let Some(t) = crate::typeprior::of_last(&lower[lower.len() - 1])
        {
            // No cue: what names ending so have mostly been, a weak vote.
            prior_typed = true;
            t
        } else {
            entity_type::MISC
        };
        // A title-cased headline, not a name: most of its words are
        // written in lower case elsewhere ("Lowest Reported Regular Gas
        // Prices").
        if t == entity_type::MISC
            && words.len() >= 3
            && lower.iter().filter(|w| lower_written.contains(*w)).count() * 2 > words.len()
        {
            continue;
        }
        // Every word an everyday English word: a headline's words, not a
        // name ("Big Challenge Ahead").
        if t == entity_type::MISC
            && words.len() >= 3
            && lower
                .iter()
                .all(|w| crate::gazetteer::common_rank(w).is_some_and(|r| r <= 5000))
        {
            continue;
        }
        let w = if t == entity_type::MISC || prior_typed {
            1
        } else {
            3
        };
        *votes.entry(key.clone()).or_default().entry(t).or_default() += w;
        names.entry(key.clone()).or_insert(name);
        *counts.entry(key).or_default() += 1;
    }
    // Typed names first, then single words: a surname alone counts for
    // the person ("Biden" after "Joe Biden"); other repeated single words
    // stay MISC (dropped when stored, as lone MISC words are).
    let mut types: HashMap<String, &'static str> = votes
        .iter()
        .map(|(k, v)| {
            (
                k.clone(),
                v.iter()
                    .max_by_key(|(_, n)| **n)
                    .map(|(t, _)| *t)
                    .unwrap_or(entity_type::MISC),
            )
        })
        .collect();
    let mut surname: HashMap<String, String> = HashMap::new();
    for (k, t) in &types {
        if *t == entity_type::PERSON
            && let Some(l) = k.rsplit(' ').next()
            && k.contains(' ')
        {
            // Two people sharing a surname: the surname stays unattached.
            if surname.insert(l.to_string(), k.clone()).is_some() {
                surname.insert(l.to_string(), String::new());
            }
        }
    }
    let mut single_counts: HashMap<String, (String, i64, bool)> = HashMap::new();
    for (name, start) in singles {
        let key = entity_key(&name);
        match surname.get(&key).filter(|p| !p.is_empty()) {
            Some(person) => *counts.entry(person.clone()).or_default() += 1,
            None => {
                let e = single_counts.entry(key).or_insert((name, 0, true));
                e.1 += 1;
                e.2 &= start;
            }
        }
    }
    for (key, (name, n, only_starts)) in single_counts {
        if n >= 2 && !only_starts && !types.contains_key(&key) {
            types.insert(key.clone(), entity_type::MISC);
            names.insert(key.clone(), name);
            counts.insert(key, n);
        }
    }
    let mut out: Vec<Found> = types
        .into_iter()
        .filter_map(|(k, t)| {
            Some(Found {
                entity_type: t.to_string(),
                name: names.get(&k)?.clone(),
                count: counts.get(&k).copied().unwrap_or(1),
                role: None,
                event: events.contains(&k),
            })
        })
        .collect();
    out.sort_by(|a, b| b.count.cmp(&a.count).then_with(|| a.name.cmp(&b.name)));
    out
}

/// Entities by the local Ollama chat model: typed names in the title and
/// text, merged into the offline ones (the model's type wins; counts are
/// the names' occurrences in the text).
pub fn llm_entities(a: &Article, o: &crate::stories::Ollama) -> Result<Vec<Found>> {
    let mut text: String = a.text.chars().take(4000).collect();
    text.insert_str(0, &format!("{}\n\n", a.title));
    let system = "You extract named entities from news articles. Answer with JSON only: \
                  {\"entities\":[{\"name\":\"...\",\"type\":\"PERSON|ORG|LOCATION|EVENT|MISC\"}]}. \
                  Give each entity once, with its full proper name as written in the text. \
                  Leave out dates, numbers, job titles and generic words.";
    let reply = o.chat(system, &text)?;
    let reply = match reply.rfind("</think>") {
        Some(i) => &reply[i + 8..],
        None => &reply,
    };
    let json = reply
        .find('{')
        .and_then(|s| reply.rfind('}').map(|e| &reply[s..=e]))
        .ok_or_else(|| Error::Article("the model gave no JSON".into()))?;
    let v: Value = serde_json::from_str(json)?;
    let mut out = entities(a);
    let body = format!("{} {}", a.title, a.text);
    for e in v["entities"].as_array().into_iter().flatten() {
        let Some(name) = e["name"].as_str() else {
            continue;
        };
        let raw = e["type"].as_str().unwrap_or("MISC");
        let event = raw.eq_ignore_ascii_case("event");
        let t = entity_type::parse(raw).unwrap_or(entity_type::MISC);
        let key = entity_key(name);
        let count = body.matches(name).count().max(1) as i64;
        match out
            .iter_mut()
            .find(|f| f.role.is_none() && entity_key(&f.name) == key)
        {
            Some(f) => {
                f.entity_type = t.to_string();
                f.event |= event;
            }
            None => {
                if let Some(n) = clean_entity_name(t, name) {
                    out.push(Found {
                        entity_type: t.to_string(),
                        name: n,
                        count,
                        role: None,
                        event,
                    });
                }
            }
        }
    }
    Ok(out)
}

/// Entities of several articles: per name, the mentions and the articles
/// naming it, the most named first.
#[derive(Debug, Clone, Serialize)]
pub struct Tally {
    #[serde(flatten)]
    pub entity: Found,
    pub articles: usize,
}

pub fn tally(per_article: &[Vec<Found>]) -> Vec<Tally> {
    let mut by: HashMap<(String, String, Option<String>), Tally> = HashMap::new();
    for found in per_article {
        for f in found {
            let k = (f.entity_type.clone(), entity_key(&f.name), f.role.clone());
            let t = by.entry(k).or_insert_with(|| Tally {
                entity: Found {
                    count: 0,
                    ..f.clone()
                },
                articles: 0,
            });
            t.entity.count += f.count;
            t.articles += 1;
        }
    }
    let mut out: Vec<Tally> = by.into_values().collect();
    out.sort_by(|a, b| {
        b.articles
            .cmp(&a.articles)
            .then(b.entity.count.cmp(&a.entity.count))
            .then_with(|| a.entity.name.cmp(&b.entity.name))
    });
    out
}

// ---------------------------------------------------------------- topics

/// An IPTC Media Topic and how strongly an article (or a site) is about it.
#[derive(Debug, Clone, Serialize)]
pub struct TopicScore {
    pub code: String,
    pub label: String,
    pub score: f64,
    /// Articles about it, for a site.
    #[serde(skip_serializing_if = "is_zero")]
    pub articles: usize,
}

fn is_zero(n: &usize) -> bool {
    *n == 0
}

/// Phrases of each topic's label ("economy, business and finance" gives
/// "economy", "business", "finance"), and their topic's parent.
/// A topic's code, its parent's code, and the phrases naming it.
type LexEntry = (String, String, Vec<Vec<String>>);

static LEXICON: LazyLock<Vec<LexEntry>> = LazyLock::new(|| {
    crate::topics::vocabulary()
        .into_iter()
        .map(|t| {
            let phrases = t
                .label
                .split([',', ';', '/'])
                .flat_map(|p| p.split(" and "))
                .map(|p| {
                    p.split_whitespace()
                        .map(|w| {
                            w.to_lowercase()
                                .trim_matches(|c: char| !c.is_alphanumeric())
                                .to_string()
                        })
                        .filter(|w| !w.is_empty())
                        .collect::<Vec<_>>()
                })
                .filter(|p| !p.is_empty() && p.iter().map(String::len).sum::<usize>() >= 4)
                .collect();
            (t.code, t.parent, phrases)
        })
        .collect()
});

fn words_of(s: &str) -> Vec<String> {
    s.split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(str::to_lowercase)
        .collect()
}

/// Times `phrase` occurs in `words`, a trailing "s" ignored.
fn occurrences(words: &[String], phrase: &[String]) -> usize {
    let same = |a: &str, b: &str| {
        a == b || a.strip_suffix('s') == Some(b) || b.strip_suffix('s') == Some(a)
    };
    if phrase.is_empty() || words.len() < phrase.len() {
        return 0;
    }
    (0..=words.len() - phrase.len())
        .filter(|&i| {
            phrase
                .iter()
                .enumerate()
                .all(|(j, p)| same(&words[i + j], p))
        })
        .count()
}

/// The `n` IPTC topics an article's words name, without a model: label
/// phrases in the title (×3), keywords and tags (×2) and text (×1), each
/// topic's score passed up to its broader topics. Scores are out of 1.
pub fn lexical_topics(a: &Article, n: usize) -> Vec<(String, f64)> {
    let title = words_of(&a.title);
    let mut kw = String::new();
    for k in a
        .meta_keywords
        .iter()
        .chain(a.tags.iter())
        .chain(a.keywords.iter())
    {
        kw.push_str(k);
        kw.push(' ');
    }
    let kw = words_of(&kw);
    let text: String = a.text.chars().take(6000).collect();
    let text = words_of(&text);
    let mut score: HashMap<&str, f64> = HashMap::new();
    let parent: HashMap<&str, &str> = LEXICON
        .iter()
        .map(|(c, p, _)| (c.as_str(), p.as_str()))
        .collect();
    for (code, _, phrases) in LEXICON.iter() {
        let s: f64 = phrases
            .iter()
            .map(|p| {
                3.0 * occurrences(&title, p) as f64
                    + 2.0 * occurrences(&kw, p) as f64
                    + occurrences(&text, p) as f64
            })
            .sum();
        if s > 0.0 {
            // Up the tree: a match of "football" is also one of "sport".
            let mut c = code.as_str();
            let mut w = 1.0;
            for _ in 0..6 {
                *score.entry(c).or_default() += s * w;
                match parent.get(c).filter(|p| !p.is_empty()) {
                    Some(p) => c = p,
                    None => break,
                }
                w *= 0.8;
            }
        }
    }
    let top = score.values().copied().fold(0.0, f64::max);
    if top <= 0.0 {
        return Vec::new();
    }
    let mut out: Vec<(String, f64)> = score
        .into_iter()
        .map(|(c, s)| (c.to_string(), (s / top * 1000.0).round() / 1000.0))
        .collect();
    out.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    out.truncate(n);
    out
}

/// Labels of the IPTC topics.
pub fn label(code: &str) -> String {
    static LABELS: LazyLock<HashMap<String, String>> = LazyLock::new(|| {
        crate::topics::vocabulary()
            .into_iter()
            .map(|t| (t.code, t.label))
            .collect()
    });
    LABELS
        .get(code)
        .cloned()
        .unwrap_or_else(|| code.to_string())
}

/// Topics of several articles: per topic, the articles about it and their
/// mean score, the most common first.
pub fn tally_topics(per_article: &[Vec<(String, f64)>], n: usize) -> Vec<TopicScore> {
    let mut by: HashMap<&str, (usize, f64)> = HashMap::new();
    for ts in per_article {
        for (c, s) in ts {
            let e = by.entry(c).or_default();
            e.0 += 1;
            e.1 += s;
        }
    }
    let mut out: Vec<TopicScore> = by
        .into_iter()
        .map(|(c, (k, s))| TopicScore {
            code: c.to_string(),
            label: label(c),
            score: (s / k as f64 * 1000.0).round() / 1000.0,
            articles: k,
        })
        .collect();
    out.sort_by(|a, b| {
        b.articles
            .cmp(&a.articles)
            .then(b.score.total_cmp(&a.score))
            .then_with(|| a.code.cmp(&b.code))
    });
    out.truncate(n);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn typed(text: &str) -> Vec<(String, String)> {
        text_entities(text, "en")
            .into_iter()
            .map(|f| (f.name, f.entity_type))
            .collect()
    }

    #[test]
    fn countries_in_other_languages_are_one_place() {
        assert_eq!(country("Alemania"), Some("Germany"));
        assert_eq!(country("Allemagne"), Some("Germany"));
        assert_eq!(country("man"), None);
        let t = typed("Officials in Alemania said the plan was ready. Alemania agreed.");
        assert!(
            t.contains(&("Germany".into(), entity_type::LOCATION.into())),
            "{t:?}"
        );
    }

    #[test]
    fn a_person_of_an_organization_is_the_person() {
        let t = typed("He spoke with Jane Smith of Acme Widgets on Monday.");
        assert!(t.iter().any(|(n, _)| n == "Jane Smith"), "{t:?}");
        assert!(!t.iter().any(|(n, _)| n.contains(" of ")), "{t:?}");
        let t = typed("Analysts said Bank of America rose sharply.");
        assert!(t.iter().any(|(n, _)| n == "Bank of America"), "{t:?}");
    }

    #[test]
    fn a_dateline_is_a_place() {
        let t = typed("MACON, Ga. — The mayor of the city spoke on Tuesday.");
        assert!(
            t.contains(&("Macon".into(), entity_type::LOCATION.into())),
            "{t:?}"
        );
    }

    #[test]
    fn the_built_in_lists_type_names() {
        let t = typed(
            "WASHINGTON — Emmanuel Macron met German officials. Acme Widgets Inc said on Monday it would hire. How Northland voters decide remains open.",
        );
        let has = |n: &str, ty: &str| t.contains(&(n.into(), ty.into()));
        assert!(has("Emmanuel Macron", entity_type::PERSON), "{t:?}");
        assert!(has("Acme Widgets Inc", entity_type::ORG), "{t:?}");
        assert!(!t.iter().any(|(n, _)| n == "German"), "{t:?}");
        assert!(!t.iter().any(|(n, _)| n.starts_with("How ")), "{t:?}");
        let t = typed("MACON, Ga. — Officials in Georgia said on Monday the plant would open.");
        assert!(
            t.contains(&("Georgia".into(), entity_type::LOCATION.into())),
            "{t:?}"
        );
    }

    #[test]
    fn generic_bodies_are_not_entities() {
        let t = typed("The City Council voted on Tuesday. The City Council met again.");
        assert!(!t.iter().any(|(n, _)| n == "City Council"), "{t:?}");
    }

    fn named(text: &str) -> Vec<(String, String)> {
        text_entities(text, "en")
            .into_iter()
            .map(|f| (f.name, f.entity_type))
            .collect()
    }

    fn has(f: &[(String, String)], name: &str) -> Option<String> {
        f.iter().find(|(n, _)| n == name).map(|(_, t)| t.clone())
    }

    #[test]
    fn shared_cases_with_the_go_port_a() {
        let f = named(
            "However Trump said on Monday that talks would go on. Donald Trump met leaders in \
             New York. Reporters followed as the G20 Mr Trump arrived with Kristalina Georgieva. \
             Photo: Getty Images. Get ST app for the latest. Independent Membership offers new \
             ideas. The Olympic Games begin soon in Paris.",
        );
        for n in ["Donald Trump", "New York", "Kristalina Georgieva", "Paris"] {
            assert!(has(&f, n).is_some(), "missing {n}: {f:?}");
        }
        assert_eq!(
            has(&f, "Olympic Games").as_deref(),
            Some(entity_type::EVENT),
            "{f:?}"
        );
        for n in [
            "However Trump",
            "G20 Mr Trump",
            "Getty Images",
            "Photo Getty Images",
            "ST",
            "Get ST",
            "Independent Membership",
            "York",
        ] {
            assert!(has(&f, n).is_none(), "unwanted {n}: {f:?}");
        }
    }

    #[test]
    fn shared_cases_with_the_go_port_b() {
        let f = named(
            "Secretary of State Marco Rubio spoke. Donald Trump\u{2019}s G20 plan was new. Ships \
             crossed the Red Sea near the Middle East. The Supreme Court ruled and the White House \
             answered. Kanye West sang in Los Angeles before the New Year. Le Monde reported it. \
             The Department said nothing.",
        );
        let want = [
            ("Marco Rubio", entity_type::PERSON),
            ("Donald Trump", entity_type::PERSON),
            ("Red Sea", entity_type::LOCATION),
            ("Middle East", entity_type::LOCATION),
            ("Supreme Court", entity_type::ORG),
            ("White House", entity_type::ORG),
            ("Kanye West", entity_type::PERSON),
            ("Los Angeles", entity_type::LOCATION),
            ("New Year", entity_type::EVENT),
        ];
        for (n, t) in want {
            assert_eq!(has(&f, n).as_deref(), Some(t), "{n}: {f:?}");
        }
        assert!(has(&f, "Le Monde").is_some(), "{f:?}");
        for n in [
            "of State Marco Rubio",
            "Donald Trump\u{2019}s",
            "Donald Trump\u{2019}s G20",
            "Department",
            "Monde",
        ] {
            assert!(has(&f, n).is_none(), "unwanted {n}: {f:?}");
        }
    }

    #[test]
    fn bylines_override_the_text() {
        let mut a = crate::Article::new("https://www.straitstimes.com/a").unwrap();
        a.authors = vec!["The Straits Times".into()];
        a.title = "Talks in Singapore".into();
        a.text = "Straits Times reporters were in Singapore. Straits Times said more.".into();
        let f = entities(&a);
        let st: Vec<_> = f
            .iter()
            .filter(|e| masthead_key(&e.name) == "straits times")
            .collect();
        assert_eq!(st.len(), 1, "{f:?}");
        assert_eq!(st[0].entity_type, entity_type::ORG);
        assert_eq!(st[0].role.as_deref(), Some("author"));
    }

    #[test]
    fn noise_seen_in_crawled_news() {
        let f = named(
            "G20 GUEST LIST LEAVES LAST YEAR. NEW YORK (AP) Rep. Kevin Kiley of California voted \
             on H Res 12. The Nuggets\u{2019} Jokic scored. Η Παιδεία άλλαξε. Η Σύνοδος Κορυφής της \
             Νότιας Κορέας Η Ευρωπαϊκή Εισαγγελία ερευνά. Watch Red Star LIVE tonight. Gas prices \
             are lowest on regular fuel. Lowest Reported Regular Gas Prices today.",
        );
        let names: Vec<&str> = f.iter().map(|(n, _)| n.as_str()).collect();
        for bad in [
            "G20 Guest List Leaves Last Year",
            "G20 GUEST LIST LEAVES LAST YEAR",
            "Kevin Kiley of California",
            "H Res",
            "Nuggets\u{2019} Jokic",
            "Η Παιδεία",
            "Red Star LIVE",
            "Lowest Reported Regular Gas Prices",
            "LIVE",
        ] {
            assert!(!names.contains(&bad), "unwanted {bad}: {f:?}");
        }
        for good in ["New York", "Kevin Kiley", "Red Star", "Σύνοδος Κορυφής"] {
            assert!(names.contains(&good), "missing {good}: {f:?}");
        }
        for b in ["Redação", "Redazione Adnkronos", "Redacția Observator"] {
            assert!(byline_is_org(b, ""), "{b}");
        }
    }

    #[test]
    fn generic_phrases_are_not_people() {
        let f = named(
            "The house clerk took a roll call in the district. House Clerk Smith read it. \
             Roll Call was held. LONDON (Reuters) Officers of the U.S. House met. Kanye West sang.",
        );
        let names: Vec<&str> = f.iter().map(|(n, _)| n.as_str()).collect();
        assert!(
            !f.iter()
                .any(|(n, t)| n == "Roll Call" && t == entity_type::PERSON),
            "{f:?}"
        );
        assert!(names.contains(&"London"), "{f:?}");
        assert!(names.contains(&"Kanye West"), "{f:?}");
        assert_eq!(
            has(&f, "U.S. House").as_deref(),
            Some(entity_type::ORG),
            "{f:?}"
        );
    }

    #[test]
    fn mastheads_are_organizations() {
        for b in ["The Straits Times", "DER SPIEGEL", "Fox News Digital"] {
            assert!(byline_is_org(b, ""), "{b}");
        }
        assert!(!byline_is_org("Gavin Blackburn", ""));
        assert!(byline_is_org("Le Monde", "le monde"));
        assert!(byline_is_org("The Straits Times", "Straits Times"));
    }

    #[test]
    fn targets_are_articles_sites_or_addresses() {
        let site = |s: &str| Target::Site(s.to_string());
        assert_eq!(
            parse_target("example.com").unwrap(),
            site("https://example.com/")
        );
        assert_eq!(
            parse_target("192.0.2.7").unwrap(),
            site("http://192.0.2.7/")
        );
        assert_eq!(
            parse_target("192.0.2.7:8080").unwrap(),
            site("http://192.0.2.7:8080/")
        );
        assert_eq!(
            parse_target("[2001:db8::7]:8080").unwrap(),
            site("http://[2001:db8::7]:8080/")
        );
        assert_eq!(
            parse_target("2001:db8::7").unwrap(),
            site("http://[2001:db8::7]/")
        );
        assert_eq!(
            parse_target("https://news.example.com/world/").unwrap(),
            site("https://news.example.com/world/")
        );
        assert_eq!(
            parse_target("https://news.example.com/2026/12/16/storm-hits-the-coast-hard.html")
                .unwrap(),
            Target::Article(
                "https://news.example.com/2026/12/16/storm-hits-the-coast-hard.html".into()
            )
        );
        assert!(parse_target("").is_err());
    }

    fn found<'a>(fs: &'a [Found], name: &str) -> Option<&'a Found> {
        fs.iter().find(|f| f.name == name)
    }

    #[test]
    fn country_forms_and_institutions() {
        let found = text_entities(
            "The U.S. and the UK met at the White House on Monday. \
             Congress debated AI rules while the U.S. economy grew.",
            "en",
        );
        let get = |n: &str| found.iter().find(|f| f.name == n);
        let us = get("United States").expect("the U.S. read as the United States");
        assert_eq!(us.entity_type, entity_type::LOCATION);
        assert_eq!(us.count, 2);
        assert_eq!(
            get("United Kingdom").map(|f| f.entity_type.as_str()),
            Some(entity_type::LOCATION)
        );
        assert_eq!(
            get("White House").map(|f| f.entity_type.as_str()),
            Some(entity_type::ORG)
        );
        assert_eq!(
            get("Congress").map(|f| f.entity_type.as_str()),
            Some(entity_type::ORG)
        );
        assert!(get("AI").is_none(), "AI is no organization: {found:?}");
    }

    #[test]
    fn names_in_text_are_typed_by_their_cues() {
        let text = "The European Central Bank raised rates on Thursday. Christine Lagarde said \
                    inflation in France and Germany was still too high. Lagarde added that the \
                    Bank of England would decide next week. President Emmanuel Macron met \
                    officials from NATO in Paris before the Paris Olympics.";
        let fs = text_entities(text, "en");
        let t = |n: &str| found(&fs, n).map(|f| f.entity_type.as_str());
        assert_eq!(t("European Central Bank"), Some("ORG"));
        assert_eq!(t("Bank of England"), Some("ORG"));
        assert_eq!(t("Christine Lagarde"), Some("PERSON"));
        assert_eq!(
            found(&fs, "Christine Lagarde").unwrap().count,
            2,
            "the surname alone counts"
        );
        assert_eq!(t("Emmanuel Macron"), Some("PERSON"));
        assert_eq!(t("France"), Some("LOCATION"));
        assert_eq!(t("Paris"), Some("LOCATION"));
        assert_eq!(t("NATO"), Some("ORG"));
        assert!(found(&fs, "Paris Olympics").is_some_and(|f| f.event));
        assert!(found(&fs, "Thursday").is_none());
        assert!(found(&fs, "The").is_none());
    }

    #[test]
    fn authors_and_the_publisher_are_entities_with_roles() {
        let mut a =
            Article::new("https://www.example.com/2026/12/16/story-about-rates.html").unwrap();
        a.html = r#"<html><head><script type="application/ld+json">
            {"@type":"NewsArticle","publisher":{"@type":"Organization","name":"Example Times"}}
            </script></head></html>"#
            .into();
        a.authors = vec!["Jane Doe".into(), "Associated Press".into()];
        a.title = "Rates rise again".into();
        a.text = "Jane Doe reports from London.".into();
        let fs = entities(&a);
        let role = |n: &str| found(&fs, n).and_then(|f| f.role.clone());
        assert_eq!(role("Jane Doe").as_deref(), Some("author"));
        assert_eq!(found(&fs, "Jane Doe").unwrap().entity_type, "PERSON");
        assert_eq!(
            found(&fs, "Associated Press").unwrap().entity_type,
            "ORG",
            "an agency byline"
        );
        assert_eq!(role("Example Times").as_deref(), Some("publisher"));
        assert_eq!(found(&fs, "London").unwrap().entity_type, "LOCATION");
        // Without JSON-LD: og:site_name, then the domain.
        a.html.clear();
        assert_eq!(publisher(&a, &[]), "example.com");
        a.meta_site_name = "Example".into();
        assert_eq!(publisher(&a, &[]), "Example");
    }

    #[test]
    fn topics_come_from_the_words_and_pass_up() {
        let mut a = Article::new("https://example.com/2026/12/16/match-report.html").unwrap();
        a.title = "Late goal wins the football final".into();
        a.text = "The football final was decided by a late goal. Fans of the football club \
                  celebrated."
            .into();
        let ts = lexical_topics(&a, 5);
        assert!(!ts.is_empty());
        let codes: Vec<&str> = ts.iter().map(|t| t.0.as_str()).collect();
        assert!(codes.contains(&"15000000"), "sport: {codes:?}");
    }
}
