//! Page meta data: language, Open Graph type, canonical link, site name,
//! description, keywords, tags and every meta tag as a nested map.

use std::collections::BTreeSet;
use std::sync::LazyLock;

use regex::Regex;
use serde_json::{Map, Value};

use crate::dom::Document;
use crate::languages::ISO639_3_TO_1;
use crate::parsers::{self, Match};
use crate::urls;

const META_LANGUAGE_TAGS: &[(&str, &str, &str)] = &[
    ("meta", "property", "og:locale"),
    ("meta", "http-equiv", "content-language"),
    ("meta", "name", "lang"),
];

/// What [`extract`] finds.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Metadata {
    pub language: Option<String>,
    pub og_type: String,
    pub canonical_link: Option<String>,
    pub site_name: String,
    pub description: String,
    pub keywords: Vec<String>,
    pub tags: BTreeSet<String>,
    pub data: Map<String, Value>,
}

/// The first non-empty `content` of the meta tags named in `fields`.
pub fn meta_field(doc: &Document, fields: &[&str]) -> String {
    for f in fields {
        for m in parsers::get_metatags(doc, f) {
            let v = doc.attr(m, "content").unwrap_or("").trim();
            if !v.is_empty() {
                return v.to_string();
            }
        }
    }
    String::new()
}

fn language_if_valid(s: Option<&str>) -> Option<String> {
    static TWO_LETTERS: LazyLock<Regex> = LazyLock::new(|| Regex::new("^[A-Za-z]{2}$").unwrap());
    let s = s?;
    if s.chars().count() < 2 {
        return None;
    }
    let three: String = s.chars().take(3).collect::<String>().to_lowercase();
    if let Some((_, v)) = ISO639_3_TO_1.iter().find(|(k, _)| *k == three) {
        return Some(v.to_string());
    }
    let two: String = s.chars().take(2).collect();
    TWO_LETTERS.is_match(&two).then(|| two.to_lowercase())
}

fn meta_language(doc: &Document) -> Option<String> {
    if let Some(l) = language_if_valid(doc.attr(doc.root_element(), "lang")) {
        return Some(l);
    }
    for (tag, attr, value) in META_LANGUAGE_TAGS {
        let found = parsers::get_tags(
            doc,
            doc.root(),
            Some(tag),
            &[(attr, value)],
            Match::Exact,
            false,
        );
        if let Some(&n) = found.first()
            && let Some(l) = language_if_valid(doc.attr(n, "content"))
        {
            return Some(l);
        }
    }
    None
}

fn canonical_link(article_url: &str, doc: &Document) -> Option<String> {
    let mut candidates: Vec<String> = parsers::get_tags(
        doc,
        doc.root(),
        Some("link"),
        &[("rel", "canonical")],
        Match::Exact,
        false,
    )
    .into_iter()
    .filter_map(|n| doc.attr(n, "href").map(str::to_string))
    .collect();
    candidates.push(meta_field(doc, &["og:url"]));
    let meta_url = candidates
        .into_iter()
        .map(|c| c.trim().to_string())
        .find(|c| !c.is_empty())?;
    let parsed = urls::split(&meta_url, true);
    if !parsed.hostname().is_empty() {
        return Some(meta_url);
    }
    let article = urls::split(article_url, true);
    let host = article.hostname();
    let re = Regex::new(&format!(r"^.*{}/(.*)", regex::escape(&host))).ok()?;
    let path = match re.captures(&parsed.path) {
        Some(c) if !host.is_empty() => c[1].to_string(),
        _ => parsed.path.clone(),
    };
    let path = if path.starts_with('/') || path.is_empty() {
        path
    } else {
        format!("/{path}")
    };
    Some(format!("{}://{}{}", article.scheme, host, path))
}

fn scalar(v: &str) -> Value {
    if !v.is_empty()
        && v.chars().all(|c| c.is_ascii_digit())
        && let Ok(n) = v.parse::<i64>()
    {
        return Value::from(n);
    }
    Value::from(v)
}

/// Every meta tag, with `a:b:c` names nested as maps.
fn all_meta(doc: &Document) -> Map<String, Value> {
    let mut data = Map::new();
    for m in parsers::tags(doc, doc.root(), "meta") {
        let key = doc
            .attr(m, "property")
            .filter(|s| !s.is_empty())
            .or_else(|| doc.attr(m, "name"));
        let value = doc
            .attr(m, "content")
            .filter(|s| !s.is_empty())
            .or_else(|| doc.attr(m, "value"));
        let (Some(key), Some(value)) = (key, value) else {
            continue;
        };
        let (key, value) = (key.trim(), scalar(value.trim()));
        if key.is_empty() {
            continue;
        }
        if !key.contains(':') {
            data.insert(key.to_string(), value);
            continue;
        }
        let mut parts = key.split(':');
        let head = parts.next().unwrap().to_string();
        let rest: Vec<&str> = parts.collect();
        let entry = data
            .entry(head.clone())
            .or_insert_with(|| Value::Object(Map::new()));
        if !entry.is_object() {
            let old = entry.take();
            let mut m = Map::new();
            m.insert(head.clone(), old);
            *entry = Value::Object(m);
        }
        let mut cur = entry;
        for (i, part) in rest.iter().enumerate() {
            let obj = cur.as_object_mut().unwrap();
            if i == rest.len() - 1 {
                obj.insert(part.to_string(), value.clone());
                break;
            }
            let next = obj
                .entry(part.to_string())
                .or_insert_with(|| Value::Object(Map::new()));
            if !next.is_object() {
                let old = next.take();
                let mut m = Map::new();
                m.insert("identifier".to_string(), old);
                *next = Value::Object(m);
            }
            cur = next;
        }
    }
    data
}

/// Link texts of tag pages (`rel="tag"`, `/tag/`, `/topic/`...).
fn page_tags(doc: &Document) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    for a in parsers::tags(doc, doc.root(), "a") {
        let href = doc.attr(a, "href").unwrap_or("");
        let is_tag = ["/tag/", "/tags/", "/topic/", "?keyword="]
            .iter()
            .any(|p| href.contains(p))
            || doc.attr(a, "rel") == Some("tag");
        if is_tag {
            let t = doc.text(a);
            if !t.is_empty() {
                out.insert(t);
            }
        }
    }
    out
}

/// Reads the meta data of the article at `article_url`.
pub fn extract(article_url: &str, doc: &Document) -> Metadata {
    Metadata {
        language: meta_language(doc),
        og_type: meta_field(doc, &["og:type"]),
        canonical_link: canonical_link(article_url, doc),
        site_name: meta_field(doc, &["og:site_name"]),
        description: meta_field(doc, &["description", "og:description"]),
        keywords: meta_field(doc, &["keywords"])
            .split(',')
            .map(|k| k.trim().to_string())
            .collect(),
        tags: page_tags(doc),
        data: all_meta(doc),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonical() {
        let cases = [
            (
                "",
                r#"<link rel="canonical" href="http://www.example.com/article.html">"#,
            ),
            (
                "http://www.example.com/article?foo=bar",
                r#"<link rel="canonical" href="article.html">"#,
            ),
            (
                "http://www.example.com/article?foo=bar",
                r#"<meta property="og:url" content="article.html">"#,
            ),
            (
                "http://www.example.com/article?foo=bar",
                r#"<meta property="og:url" content="www.example.com/article.html">"#,
            ),
        ];
        for (url, html) in cases {
            let doc = Document::parse(html);
            assert_eq!(
                canonical_link(url, &doc).as_deref(),
                Some("http://www.example.com/article.html"),
                "{html}"
            );
        }
    }

    #[test]
    fn languages_and_meta() {
        let doc = Document::parse(
            r#"<html lang="de-DE"><head><meta property="og:type" content="article">
            <meta property="og:image" content="a.jpg"><meta property="og:image:width" content="300">
            <meta name="keywords" content="a, b"><meta name="description" content="D"></head>
            <body><a href="/tag/x">X</a></body></html>"#,
        );
        let m = extract("http://a.com/x", &doc);
        assert_eq!(m.language.as_deref(), Some("de"));
        assert_eq!(m.og_type, "article");
        assert_eq!(m.keywords, vec!["a", "b"]);
        assert_eq!(m.description, "D");
        assert!(m.tags.contains("X"));
        assert_eq!(m.data["og"]["image"]["identifier"], "a.jpg");
        assert_eq!(m.data["og"]["image"]["width"], 300);
        assert_eq!(language_if_valid(Some("ckb")).as_deref(), Some("ku"));
    }
}
