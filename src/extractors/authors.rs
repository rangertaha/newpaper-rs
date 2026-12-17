//! Authors, from JSON-LD and from byline elements and meta tags.

use std::sync::LazyLock;

use indexmap::IndexMap;
use regex::Regex;
use serde_json::Value;

use crate::dom::{Document, NodeId};
use crate::parsers;

const AUTHOR_ATTRS: &[&str] = &["name", "rel", "itemprop", "class", "id", "property"];
const AUTHOR_VALS: &[&str] = &[
    "author",
    "byline",
    "dc.creator",
    "byl",
    "article:author",
    "article:author_name",
    "story-byline",
    "article-author",
    "parsely-author",
    "sailthru.author",
    "citation_author",
];
const AUTHOR_STOP_WORDS: &[&str] = &[
    "By",
    "Reuters",
    "IANS",
    "AP",
    "AFP",
    "PTI",
    "IANS",
    "ANI",
    "DPA",
    "Senior Reporter",
    "Reporter",
    "Writer",
    "Opinion Writer",
    "Staff Writer",
    "Contributor",
    "Correspondent",
    "Columnist",
];
/// Byline names past which the page's author elements are a list of the
/// site's writers (a sidebar, a team page), not this article's: only the
/// first byline counts then.
const MAX_BYLINE_NAMES: usize = 4;

/// A web address or a social site, not a person: bylines such as "Jane
/// Doe, www.example.com" or "Share on Facebook".
static NOT_A_NAME_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)(https?:|www\.|@|\.(com|org|net|co|io|news|info|uk|de|fr|es|it|pl)\b|^(facebook|twitter|instagram|linkedin|youtube|tiktok|x|email|share|follow)\b)",
    )
    .unwrap()
});

static STOPWORDS_RE: LazyLock<Regex> = LazyLock::new(|| {
    let alts: Vec<String> = AUTHOR_STOP_WORDS.iter().map(|w| regex::escape(w)).collect();
    Regex::new(&format!(r"(?i)\b({})\b", alts.join("|"))).unwrap()
});
static TAGS_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"<[^<]+?>").unwrap());
static WS_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new("[\n\t\r\u{a0}]").unwrap());
static BY_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?is)\b(by|from)[:\s](.*)").unwrap());
static SPLIT_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[·,|]|\sand\s|\set\s|\sund\s|/").unwrap());
static WORD_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\w+").unwrap());

/// Names in a byline such as "By Jane Doe and John Smith, Reuters".
fn parse_byline(s: &str) -> Vec<String> {
    let s = TAGS_RE.replace_all(s, "");
    let s = WS_RE.replace_all(&s, " ");
    let s = match BY_RE.captures(&s) {
        Some(c) => c[2].to_string(),
        None => s.to_string(),
    };
    SPLIT_RE
        .split(s.trim())
        .filter(|t| !t.chars().any(|c| c.is_ascii_digit()))
        .map(|t| t.trim().to_string())
        .filter(|t| {
            let n = WORD_RE.find_iter(t).count();
            n > 1 && n < 5
        })
        .collect()
}

fn names_from_ld(v: &Value) -> Vec<String> {
    let mut out = Vec::new();
    match v {
        Value::Object(o) => match o.get("name") {
            Some(Value::String(s)) => out.push(s.clone()),
            Some(Value::Array(a)) => {
                out.extend(a.iter().filter_map(|x| x.as_str().map(str::to_string)))
            }
            _ => {}
        },
        Value::Array(a) => {
            for item in a {
                match item {
                    Value::Object(o) => match o.get("name") {
                        Some(Value::String(s)) => out.push(s.clone()),
                        Some(Value::Object(n)) => {
                            if let Some(s) = n.get("name").and_then(Value::as_str) {
                                out.push(s.to_string());
                            }
                        }
                        _ => {}
                    },
                    Value::String(s) => out.push(s.clone()),
                    _ => {}
                }
            }
        }
        Value::String(s) => out.push(s.clone()),
        _ => {}
    }
    out
}

/// Text of an element without its scripts, styles and `<time>` tags.
fn element_text(doc: &Document, node: NodeId) -> String {
    if matches!(doc.tag(node), "script" | "style" | "time") {
        return String::new();
    }
    let (mut copy, n) = doc.extract(node);
    for tag in ["script", "style", "time"] {
        for el in copy.find_all(n, tag) {
            copy.remove_with_tail(el);
        }
    }
    copy.text(n)
}

/// The authors of the article in `doc`, without duplicates.
pub fn extract(doc: &Document) -> Vec<String> {
    let mut authors: Vec<String> = Vec::new();
    for obj in parsers::get_ld_json_objects(doc, doc.root()) {
        if let Some(graph) = obj.get("@graph") {
            for item in graph.as_array().into_iter().flatten() {
                if !item.is_object() {
                    continue;
                }
                if item.get("@type").and_then(Value::as_str) == Some("Person") {
                    authors.push(
                        item.get("name")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string(),
                    );
                }
                if let Some(a) = item.get("author") {
                    authors.extend(names_from_ld(a));
                }
            }
        } else if let Some(a) = obj.get("author") {
            authors.extend(names_from_ld(a));
        }
    }
    let mut authors: Vec<String> = authors
        .into_iter()
        .filter(|a| !a.is_empty())
        .map(|a| WS_RE.replace_all(&a, " ").to_string())
        .collect();

    let mut matches: Vec<(NodeId, String)> = Vec::new();
    for attr in AUTHOR_ATTRS {
        for val in AUTHOR_VALS {
            for n in parsers::by_attribs(doc, doc.root(), &[(attr, val)]) {
                matches.push((n, doc.path(n)));
            }
        }
    }
    // Keep the outermost of nested matches.
    matches.sort_by(|a, b| b.1.cmp(&a.1));
    let mut reduced: Vec<(NodeId, String)> = Vec::new();
    for m in matches {
        if reduced.last().is_none_or(|r| !r.1.starts_with(&m.1)) {
            reduced.push(m);
        }
    }
    // In page order: the first byline is the article's.
    reduced.sort_by_key(|r| r.0);
    let mut bylines: Vec<Vec<String>> = Vec::new();
    for (node, _) in reduced {
        let content = if doc.tag(node) == "meta" {
            doc.attr(node, "content").unwrap_or("").to_string()
        } else {
            element_text(doc, node)
        };
        if !content.is_empty() {
            let names = parse_byline(&content);
            if !names.is_empty() {
                bylines.push(names);
            }
        }
    }
    let total: usize = bylines.iter().map(Vec::len).sum();
    if total > MAX_BYLINE_NAMES {
        // A list of writers: the structured data, when there is any, or
        // the first byline.
        if authors.is_empty() {
            authors.extend(bylines.into_iter().next().unwrap_or_default());
        }
    } else {
        authors.extend(bylines.into_iter().flatten());
    }
    authors.retain(|a| !NOT_A_NAME_RE.is_match(a.trim()));

    let mut unique: IndexMap<String, String> = IndexMap::new();
    for a in authors {
        let stripped = STOPWORDS_RE.replace_all(&a, "");
        let stripped = stripped.trim_matches(|c| " .,-/".contains(c)).trim();
        // A role word that is a surname ("Jane Reporter") stays: stripping
        // it would leave a lone first name.
        let words = |s: &str| WORD_RE.find_iter(s).count();
        let a = if words(stripped) == 1
            && words(&a) == 2
            && a.chars().next().is_some_and(char::is_uppercase)
        {
            a.trim().to_string()
        } else {
            stripped.to_string()
        };
        if !a.is_empty() {
            // The last spelling wins, at the position of the first.
            unique.insert(a.to_lowercase(), a);
        }
    }
    unique.into_values().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bylines() {
        assert_eq!(
            parse_byline("By Jane Doe and John Smith, Reuters"),
            vec!["Jane Doe", "John Smith"]
        );
        assert!(parse_byline("Updated 10:30 AM").is_empty());
        let doc = Document::parse(
            r#"<meta name="author" content="Jane Reporter"><p class="byline">By Jane Reporter</p>"#,
        );
        assert_eq!(extract(&doc), vec!["Jane Reporter"]);
        let doc = Document::parse(r#"<meta name="author" content="Jane Doe, Senior Reporter">"#);
        assert_eq!(extract(&doc), vec!["Jane Doe"]);
    }

    #[test]
    fn from_ld_json_and_meta() {
        let doc = Document::parse(
            r#"<head><script type="application/ld+json">{"author":[{"name":"Ann Lee"},"Bob Ray"]}</script>
            <meta name="author" content="Carl Dee"></head>
            <body><span class="byline">By Dana Fox and ann lee</span></body>"#,
        );
        assert_eq!(
            extract(&doc),
            vec!["ann lee", "Bob Ray", "Dana Fox", "Carl Dee"]
        );
    }

    #[test]
    fn null_ld_entries() {
        let doc = Document::parse(
            r#"<script type="application/ld+json">{"@graph":[null,{"@type":"Person","name":"Eve Moe"}]}</script>"#,
        );
        assert_eq!(extract(&doc), vec!["Eve Moe"]);
    }

    #[test]
    fn web_addresses_and_social_sites_are_not_authors() {
        let doc =
            Document::parse(r#"<span class="author">By Carrie Lowrance, www.crosswalk.com</span>"#);
        assert_eq!(extract(&doc), vec!["Carrie Lowrance"]);
        let doc = Document::parse(
            r#"<script type="application/ld+json">{"author":[{"name":"Chris Graham"},{"name":"www.facebook.com"}]}</script>"#,
        );
        assert_eq!(extract(&doc), vec!["Chris Graham"]);
    }

    #[test]
    fn a_list_of_the_sites_writers_is_not_the_byline() {
        // blueridgecountry.com: the byline, then a sidebar of writers.
        let doc = Document::parse(
            r#"<p class="byline">By Cathryn McCue</p>
            <ul class="authors"><li>Ginny Neil</li>, <li>Pam Windsor</li>,
            <li>Christina Nifong</li>, <li>Leonard Adkins</li></ul>"#,
        );
        assert_eq!(extract(&doc), vec!["Cathryn McCue"]);
        // With structured data, that is the article's.
        let doc = Document::parse(
            r#"<script type="application/ld+json">{"author":{"name":"Arin Waichulis"}}</script>
            <div class="author">Fernando Silva, Zac Hall, Ryan Christoffel, Chance Miller, Jo Doe</div>"#,
        );
        assert_eq!(extract(&doc), vec!["Arin Waichulis"]);
    }

    #[test]
    fn a_role_after_the_name_is_dropped() {
        let doc = Document::parse(
            r#"<meta name="author" content="Mark Glesinger, Contributor"><p class="byline">By Mark Glesinger</p>"#,
        );
        assert_eq!(extract(&doc), vec!["Mark Glesinger"]);
    }
}
