//! Queries over a [`Document`]: elements by tag and attribute, meta tags,
//! JSON-LD, link density and node scores.

use regex::Regex;
use serde_json::Value;

use crate::dom::{Document, NodeId};
use crate::text::StopWords;

/// How an attribute value is compared in [`get_tags`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Match {
    /// The whole value, ignoring ASCII case.
    Exact,
    /// Part of the value, ignoring ASCII case.
    Substring,
    /// A whole space-separated word of the value, ignoring ASCII case.
    Word,
}

fn attr_matches(value: &str, want: &str, mode: Match, ignore_dashes: bool) -> bool {
    let mut v = value.to_ascii_lowercase();
    if ignore_dashes {
        v = v.replace(['-', '_'], " ");
    }
    let want = want.to_lowercase();
    match mode {
        Match::Exact => v == want,
        Match::Substring => v.contains(&want),
        Match::Word => {
            let norm = v
                .split([' ', '\t', '\n', '\r'])
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join(" ");
            format!(" {norm} ").contains(&format!(" {want} "))
        }
    }
}

/// Elements below `node` with tag `tag` (any tag if `None`) whose
/// attributes all match `attribs`.
pub fn get_tags(
    doc: &Document,
    node: NodeId,
    tag: Option<&str>,
    attribs: &[(&str, &str)],
    mode: Match,
    ignore_dashes: bool,
) -> Vec<NodeId> {
    doc.descendants(node)
        .filter(|&n| {
            doc.is_element(n)
                && tag.is_none_or(|t| doc.tag(n) == t)
                && attribs.iter().all(|(k, v)| {
                    doc.attr(n, k)
                        .is_some_and(|val| attr_matches(val, v, mode, ignore_dashes))
                })
        })
        .collect()
}

/// Elements below `node` named `tag`.
pub fn tags(doc: &Document, node: NodeId, tag: &str) -> Vec<NodeId> {
    doc.find_all(node, tag)
}

/// Elements below `node` whose attributes exactly match `attribs`.
pub fn by_attribs(doc: &Document, node: NodeId, attribs: &[(&str, &str)]) -> Vec<NodeId> {
    get_tags(doc, node, None, attribs, Match::Exact, false)
}

/// Elements below `node` whose attribute values match case-insensitive
/// regexes.
pub fn get_tags_regex(
    doc: &Document,
    node: NodeId,
    tag: Option<&str>,
    attribs: &[(&str, &Regex)],
) -> Vec<NodeId> {
    doc.descendants(node)
        .filter(|&n| {
            doc.is_element(n)
                && tag.is_none_or(|t| doc.tag(n) == t)
                && attribs
                    .iter()
                    .all(|(k, re)| doc.attr(n, k).is_some_and(|v| re.is_match(v)))
        })
        .collect()
}

/// Compiles a case-insensitive regex (once: see [`regex()`]).
pub fn ci_regex(pattern: &str) -> Regex {
    regex(&format!("(?i){pattern}"))
}

/// Compiles a regex once per process: extraction asks for the same few
/// patterns for every element of every page, and compiling one costs far
/// more than matching. A compiled regex is cheap to clone.
pub fn regex(pattern: &str) -> Regex {
    try_regex(pattern).expect("valid regex")
}

/// [`regex()`] for patterns that may be invalid (from site profiles): `None`
/// for those.
pub fn try_regex(pattern: &str) -> Option<Regex> {
    use std::collections::HashMap;
    use std::sync::{LazyLock, RwLock};
    static CACHE: LazyLock<RwLock<HashMap<String, Regex>>> =
        LazyLock::new(|| RwLock::new(HashMap::new()));
    if let Some(r) = CACHE.read().unwrap_or_else(|e| e.into_inner()).get(pattern) {
        return Some(r.clone());
    }
    let r = Regex::new(pattern).ok()?;
    let mut c = CACHE.write().unwrap_or_else(|e| e.into_inner());
    // Patterns come from the code and the site profiles: a few hundred.
    if c.len() >= 4096 {
        c.clear();
    }
    c.insert(pattern.to_string(), r.clone());
    Some(r)
}

/// `<meta>` elements anywhere in the document whose `name`, `property` or
/// `itemprop` is `value`.
pub fn get_metatags(doc: &Document, value: &str) -> Vec<NodeId> {
    doc.descendants(doc.root())
        .filter(|&n| {
            doc.tag(n) == "meta"
                && ["name", "property", "itemprop"]
                    .iter()
                    .any(|a| doc.attr(n, a) == Some(value))
        })
        .collect()
}

/// The JSON objects in `<script type="application/ld+json">` tags; arrays
/// are flattened.
pub fn get_ld_json_objects(doc: &Document, node: NodeId) -> Vec<Value> {
    let mut out = Vec::new();
    for s in get_tags(
        doc,
        node,
        Some("script"),
        &[("type", "application/ld+json")],
        Match::Exact,
        false,
    ) {
        let text: String = doc.text_nodes(s).concat();
        let Ok(v) = serde_json::from_str::<Value>(text.trim()) else {
            continue;
        };
        match v {
            Value::Array(items) => out.extend(items.into_iter().filter(Value::is_object)),
            Value::Object(_) => out.push(v),
            _ => {}
        }
    }
    out
}

/// An attribute parsed as a number, 0 if missing or not a number.
pub fn attr_f64(doc: &Document, node: NodeId, name: &str) -> f64 {
    doc.attr(node, name)
        .and_then(|v| v.trim().parse::<f64>().ok())
        .unwrap_or(0.0)
}

/// An attribute parsed as an integer, 0 if missing or not an integer.
pub fn attr_i64(doc: &Document, node: NodeId, name: &str) -> i64 {
    doc.attr(node, name)
        .and_then(|v| v.trim().parse::<i64>().ok())
        .unwrap_or(0)
}

/// The `gravityScore` the body extractor gave a node.
pub fn gravity_score(doc: &Document, node: NodeId) -> f64 {
    attr_f64(doc, node, "gravityScore")
}

/// Formats a float the way Python's `str()` does for the values used here.
pub fn py_float(v: f64) -> String {
    if v.is_finite() && v.fract() == 0.0 && v.abs() < 1e16 {
        format!("{v:.1}")
    } else {
        format!("{v}")
    }
}

fn word_count(text: &str, stopwords: Option<&StopWords>) -> usize {
    match stopwords {
        Some(sw) => sw.tokenize(text).len(),
        None => text
            .split_whitespace()
            .filter(|w| w.chars().all(char::is_alphanumeric))
            .count(),
    }
}

/// True if most of the words in `node` are inside links or buttons. The
/// share allowed falls as the text gets longer.
pub fn is_highlink_density(doc: &Document, node: NodeId, stopwords: Option<&StopWords>) -> bool {
    let links = doc.find_all_in(node, &["a", "button"]);
    if links.is_empty() {
        return false;
    }
    let text = doc.text(node);
    let total = word_count(&text, stopwords);
    if total == 0 {
        return true;
    }
    let link_words: usize = links
        .iter()
        .map(|&l| word_count(&doc.text(l), stopwords).max(1))
        .sum();
    let proportion = link_words as f64 * 100.0 / total as f64;
    let limit = 87.0 - 70.0 / (1.3 + (1.0 - total as f64 / 200.0).exp());
    if proportion > limit {
        return true;
    }
    total < 50 && links.len() > 2 && proportion > 50.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn regexes_are_compiled_once() {
        let a = regex(r"^cached-\d+$");
        let b = regex(r"^cached-\d+$");
        assert!(a.is_match("cached-12") && a.as_str() == b.as_str());
        assert!(ci_regex("^Story").is_match("STORY time"));
        assert!(try_regex("(unclosed").is_none());
    }

    #[test]
    fn attribute_matching() {
        let doc = Document::parse(
            r#"<div class="Story-Body main">a</div><div id="article_body">b</div><span class="x">c</span>"#,
        );
        let r = doc.root();
        assert_eq!(
            get_tags(
                &doc,
                r,
                Some("div"),
                &[("class", "story-body")],
                Match::Word,
                false
            )
            .len(),
            1
        );
        assert_eq!(
            get_tags(
                &doc,
                r,
                Some("div"),
                &[("class", "story")],
                Match::Word,
                true
            )
            .len(),
            1
        );
        assert_eq!(
            get_tags(&doc, r, None, &[("id", "article")], Match::Substring, false).len(),
            1
        );
        assert_eq!(by_attribs(&doc, r, &[("class", "X")]).len(), 1);
        let re = ci_regex("^story");
        assert_eq!(get_tags_regex(&doc, r, None, &[("class", &re)]).len(), 1);
    }

    #[test]
    fn metatags_and_ld_json() {
        let doc = Document::parse(
            r#"<head><meta property="og:title" content="T"><script type="application/ld+json">[{"a":1},2]</script></head>"#,
        );
        assert_eq!(get_metatags(&doc, "og:title").len(), 1);
        let ld = get_ld_json_objects(&doc, doc.root());
        assert_eq!(ld.len(), 1);
    }

    #[test]
    fn link_density() {
        let doc = Document::parse(
            r#"<div id=a><a>one</a> <a>two</a> <a>three</a> four</div><div id=b>a long text with <a>one</a> link in it and more words here</div>"#,
        );
        let divs = doc.find_all(doc.root(), "div");
        let sw = StopWords::new("en").unwrap();
        assert!(is_highlink_density(&doc, divs[0], Some(&sw)));
        assert!(!is_highlink_density(&doc, divs[1], Some(&sw)));
    }

    #[test]
    fn floats() {
        assert_eq!(py_float(3.0), "3.0");
        assert_eq!(py_float(2.5), "2.5");
    }
}
