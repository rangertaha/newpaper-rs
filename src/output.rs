//! Turns the cleaned top node into the article text and article HTML.

use std::collections::BTreeMap;
use std::sync::LazyLock;

use regex::Regex;

use crate::dom::{Document, NodeId};
use crate::parsers::{self, gravity_score};
use crate::text::StopWords;

/// Tags kept in the article HTML.
pub const CLEAN_ARTICLE_TAGS: &[&str] = &[
    "a",
    "span",
    "p",
    "br",
    "strong",
    "b",
    "em",
    "i",
    "tt",
    "code",
    "pre",
    "blockquote",
    "img",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "ul",
    "ol",
    "li",
    "dl",
    "dt",
    "dd",
];

/// Block tags; the text between them becomes paragraphs.
pub const BLOCK_LEVEL_TAGS: &[&str] = &[
    "address",
    "article",
    "aside",
    "blockquote",
    "canvas",
    "dd",
    "div",
    "dl",
    "dt",
    "fieldset",
    "figcaption",
    "figure",
    "footer",
    "form",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "header",
    "hr",
    "li",
    "main",
    "nav",
    "noscript",
    "ol",
    "p",
    "pre",
    "section",
    "table",
    "tfoot",
    "ul",
    "video",
];

const ADVERTISEMENT_ATTR_VALUES: &str = "inline-ads|promotion|sponsor|banner";
const MAX_PARAGRAPH_BEFORE_TITLE: usize = 200;

/// Elements removed with their content by the HTML cleaner.
const KILL_TAGS: &[&str] = &[
    "script", "style", "meta", "link", "frame", "frameset", "noframes", "button", "input",
    "select", "textarea", "applet", "param",
];

/// Attributes kept by the HTML cleaner.
const SAFE_ATTRS: &[&str] = &[
    "abbr",
    "accept",
    "accept-charset",
    "accesskey",
    "action",
    "align",
    "alt",
    "axis",
    "border",
    "cellpadding",
    "cellspacing",
    "char",
    "charoff",
    "charset",
    "checked",
    "cite",
    "class",
    "clear",
    "cols",
    "colspan",
    "color",
    "compact",
    "coords",
    "datetime",
    "dir",
    "disabled",
    "enctype",
    "for",
    "frame",
    "headers",
    "height",
    "href",
    "hreflang",
    "hspace",
    "id",
    "ismap",
    "label",
    "lang",
    "longdesc",
    "maxlength",
    "media",
    "method",
    "multiple",
    "name",
    "nohref",
    "noshade",
    "nowrap",
    "prompt",
    "readonly",
    "rel",
    "rev",
    "rows",
    "rowspan",
    "rules",
    "scope",
    "selected",
    "shape",
    "size",
    "span",
    "src",
    "start",
    "summary",
    "tabindex",
    "target",
    "title",
    "type",
    "usemap",
    "valign",
    "value",
    "vspace",
    "width",
];

/// Keeps only `allow` tags below `root` (others are replaced by their
/// content), removes scripts, styles, forms and comments with their
/// content, and drops unsafe attributes, like lxml's `Cleaner`.
pub fn sanitize(doc: &mut Document, root: NodeId, allow: &[&str]) {
    let comments: Vec<NodeId> = doc
        .descendants(root)
        .filter(|&n| doc.is_comment(n))
        .collect();
    for c in comments {
        doc.drop_tree(c);
    }
    for n in doc.find_all_in(root, KILL_TAGS) {
        doc.drop_tree(n);
    }
    for n in doc.descendant_elements(root) {
        if !allow.contains(&doc.tag(n)) {
            doc.drop_tag(n);
        }
    }
    if doc.is_element(root) && !allow.contains(&doc.tag(root)) {
        doc.set_tag(root, "div");
        doc.retain_attrs(root, |_, _| false);
    }
    let mut all = vec![root];
    all.extend(doc.descendant_elements(root));
    for n in all {
        doc.retain_attrs(n, |k, v| {
            SAFE_ATTRS.contains(&k.to_ascii_lowercase().as_str())
                && !v
                    .trim_start()
                    .to_ascii_lowercase()
                    .starts_with("javascript:")
        });
    }
}

#[derive(Debug, Clone, Default)]
struct TagStats {
    gravity_mean: f64,
    gravity_std: f64,
    depth: f64,
    depth_std: f64,
}

fn mean(v: &[f64]) -> f64 {
    v.iter().sum::<f64>() / v.len() as f64
}

/// Sample standard deviation, as Python's `statistics.stdev`.
fn stdev(v: &[f64]) -> f64 {
    if v.len() < 2 {
        return 0.0;
    }
    let m = mean(v);
    (v.iter().map(|x| (x - m).powi(2)).sum::<f64>() / (v.len() - 1) as f64).sqrt()
}

/// Formats the top node of an article.
pub struct OutputFormatter<'a> {
    stopwords: &'a StopWords,
    clean_html: bool,
}

impl<'a> OutputFormatter<'a> {
    pub fn new(stopwords: &'a StopWords, clean_article_html: bool) -> Self {
        OutputFormatter {
            stopwords,
            clean_html: clean_article_html,
        }
    }

    /// The text and HTML of the article in the subtree `top` of `doc`.
    pub fn format(&self, doc: &Document, top: NodeId, title: &str) -> (String, String) {
        let (mut d, n) = doc.extract(top);
        self.remove_negative_scores(&mut d, n);
        let mut html = String::new();
        if !self.clean_html {
            html = d.outer_html(n);
        }
        self.remove_advertisements(&mut d, n);
        self.remove_unlikely(&mut d, n);
        self.remove_empty_tags(&mut d, n);
        self.remove_trailing_media_div(&mut d, n);
        if self.clean_html {
            let (mut h, hn) = d.extract(n);
            sanitize(&mut h, hn, CLEAN_ARTICLE_TAGS);
            html = h.outer_html(hn);
        }
        let text = self.to_text(&d, n, title);
        (text, html)
    }

    fn to_text(&self, doc: &Document, top: NodeId, title: &str) -> String {
        static WS: LazyLock<Regex> =
            LazyLock::new(|| Regex::new(r"[\s\t\u{a0}\u{feff}]+").unwrap());
        let (mut d, n) = doc.extract(top);
        let mut allow = BLOCK_LEVEL_TAGS.to_vec();
        allow.push("br");
        sanitize(&mut d, n, &allow);
        let mut txts: Vec<String> = d
            .text_nodes(n)
            .into_iter()
            .filter(|t| {
                !t.trim_matches(|c: char| "\n\r\t \u{a0}\u{feff}".contains(c))
                    .is_empty()
            })
            .map(|t| WS.replace_all(t, " ").trim_matches([' ', '\t']).to_string())
            .collect();
        if !title.is_empty() && txts.len() > 1 {
            static NONWORD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[^\w\s]").unwrap());
            static SPACES: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\s+").unwrap());
            let norm = |s: &str| {
                let s = NONWORD.replace_all(s, "");
                SPACES.replace_all(&s, " ").to_lowercase()
            };
            let t = norm(title);
            if norm(&txts[0]) == t {
                txts.remove(0);
            } else if txts[0].chars().count() < MAX_PARAGRAPH_BEFORE_TITLE && norm(&txts[1]) == t {
                txts.drain(..2);
            }
        }
        txts.join("\n\n")
    }

    fn remove_negative_scores(&self, doc: &mut Document, top: NodeId) {
        let items: Vec<NodeId> = doc
            .descendant_elements(top)
            .into_iter()
            .filter(|&n| doc.has_attr(n, "gravityScore"))
            .collect();
        for n in items {
            if gravity_score(doc, n) < 1.0 && doc.parent(n).is_some() {
                doc.remove_with_tail(n);
            }
        }
    }

    fn top_level_nodes(doc: &Document, top: NodeId) -> Vec<NodeId> {
        let kids = doc.child_nodes(top);
        if doc.tag(top) == "body" && kids.len() == 1 {
            return doc.child_nodes(kids[0]);
        }
        kids
    }

    fn stats(doc: &Document, top: NodeId) -> BTreeMap<String, TagStats> {
        let mut raw: BTreeMap<String, (Vec<f64>, Vec<f64>)> = BTreeMap::new();
        for n in Self::top_level_nodes(doc, top) {
            let e = raw.entry(doc.tag(n).to_string()).or_default();
            e.0.push(gravity_score(doc, n));
            e.1.push(doc.depth(n) as f64);
        }
        raw.into_iter()
            .map(|(k, (g, d))| {
                (
                    k,
                    TagStats {
                        gravity_mean: mean(&g),
                        gravity_std: stdev(&g),
                        depth: mean(&d),
                        depth_std: stdev(&d),
                    },
                )
            })
            .collect()
    }

    fn highlink(&self, doc: &Document, n: NodeId) -> bool {
        parsers::is_highlink_density(doc, n, Some(self.stopwords))
    }

    fn remove_advertisements(&self, doc: &mut Document, top: NodeId) {
        static AD: LazyLock<Regex> = LazyLock::new(|| parsers::ci_regex(ADVERTISEMENT_ATTR_VALUES));
        let divs = doc.find_all(top, "div");
        let stats = Self::stats(doc, top);
        let limit = stats
            .values()
            .map(|s| s.gravity_mean - 2.0 * s.gravity_std)
            .fold(None, |a: Option<f64>, x| Some(a.map_or(x, |a| a.max(x))))
            .unwrap_or(15.0);
        for el in divs {
            if !doc.find_all(el, "p").is_empty() {
                if self.highlink(doc, el) && gravity_score(doc, el) < limit {
                    doc.remove(el, &[]);
                }
                continue;
            }
            if self.highlink(doc, el) {
                doc.remove(el, &[]);
                continue;
            }
            let attrs = format!(
                "{} {}",
                doc.attr(el, "class").unwrap_or(""),
                doc.attr(el, "id").unwrap_or("")
            );
            if AD.is_match(&attrs) {
                doc.remove(el, &[]);
            }
        }
    }

    fn remove_unlikely(&self, doc: &mut Document, top: NodeId) {
        let stats = Self::stats(doc, top);
        let (Some(p), Some(div)) = (stats.get("p"), stats.get("div")) else {
            return;
        };
        let nodes = Self::top_level_nodes(doc, top);
        // A node with most of the text is the body itself (a div of
        // <br>-separated lines among a few stray <p>s, say): it stays.
        let total = doc.text(top).chars().count();
        for n in nodes {
            if doc.tag(n) != "div" {
                continue;
            }
            if doc.text(n).chars().count() * 2 >= total && total > 0 {
                continue;
            }
            // A block of real text that is not scored (lists, a recipe's
            // ingredients and steps, a table of facts): it stays unless
            // mostly links or named like boilerplate.
            if self.substantial_block(doc, n, total) {
                continue;
            }
            let g = gravity_score(doc, n);
            let d = doc.depth(n) as f64;
            if d > (div.depth + div.depth_std).round_ties_even()
                || d > (p.depth + p.depth_std).round_ties_even()
                || g < p.gravity_mean - 2.0 * p.gravity_std
                || g < div.gravity_mean - 2.0 * div.gravity_std
            {
                doc.remove(n, &[]);
            }
        }
    }

    /// True if `n` holds a good share of the text (at least 60 words and a
    /// sixth of the top node's characters), is not mostly links and is not
    /// named like comments, share boxes, related stories and the like.
    fn substantial_block(&self, doc: &Document, n: NodeId, total: usize) -> bool {
        let text = doc.text(n);
        let big = text.split_whitespace().count() >= 60 && text.chars().count() * 6 >= total;
        if !big && !Self::data_table(doc, n) {
            return false;
        }
        let named = ["id", "class"].iter().any(|a| {
            doc.attr(n, a)
                .is_some_and(|v| crate::extractors::body::BOILERPLATE.is_match(v))
        });
        !named && !self.highlink(doc, n)
    }

    /// True if `n` holds a table of data: one table, not nested, of at
    /// least 3 rows of short cells (figures by city, say), not a layout table.
    fn data_table(doc: &Document, n: NodeId) -> bool {
        let tables = if doc.tag(n) == "table" {
            vec![n]
        } else {
            doc.find_all_in(n, &["table"])
        };
        let [t] = tables[..] else {
            return false;
        };
        let rows = doc.find_all_in(t, &["tr"]).len();
        let cells = doc.find_all_in(t, &["td", "th"]);
        rows >= 3
            && !cells.is_empty()
            && cells
                .iter()
                .all(|&c| doc.text(c).split_whitespace().count() <= 12)
    }

    fn remove_empty_tags(&self, doc: &mut Document, top: NodeId) {
        let mut all = doc.descendant_elements(top);
        all.reverse();
        for el in all {
            if doc.tag(el) == "br" || !doc.find_all_in(el, &["object", "embed"]).is_empty() {
                continue;
            }
            if doc.text(el).chars().all(char::is_whitespace) {
                doc.remove(el, &[]);
            }
        }
    }

    fn remove_trailing_media_div(&self, doc: &mut Document, top: NodeId) {
        let nodes = Self::top_level_nodes(doc, top);
        if nodes.len() < 3 {
            return;
        }
        let last = *nodes.last().unwrap();
        if doc.attr(last, "class") == Some("zn-body__read-all") {
            return;
        }
        if doc.tag(last) != "p"
            && !doc.find_all(last, "p").is_empty()
            && gravity_score(doc, last) > 15.0
        {
            return;
        }
        // A last paragraph of prose is the article's ending, not media:
        // every node of the copied body is deep enough to match below, so
        // the last paragraph of a page was always lost (R438, R680).
        if doc.tag(last) == "p"
            && doc.text(last).split_whitespace().count() >= 5
            && !self.highlink(doc, last)
        {
            return;
        }
        if doc.depth(last) >= 2 || self.highlink(doc, last) {
            doc.remove(last, &[]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_last_paragraph_is_kept() {
        let html = r#"<html><body><div><p>The first paragraph of the story tells what happened in the town.</p>
            <p>The second paragraph says who was there and why it matters to them.</p>
            <p>It is perfect for the purpose <a href="/x">and costs little</a>, and I wore it all weekend.</p></div></body></html>"#;
        let doc = Document::parse(html);
        let sw = StopWords::new("en").unwrap();
        let top = doc.find_all(doc.root(), "div")[0];
        let (text, _) = OutputFormatter::new(&sw, false).format(&doc, top, "");
        assert!(text.contains("all weekend"), "{text}");
    }

    #[test]
    fn substantial_unscored_blocks_are_kept_unless_boilerplate() {
        let steps =
            "<li>Heat the oil in a large pot and cook the garlic until soft and golden</li>"
                .repeat(8);
        let html = format!(
            r#"<html><body><div id="top"><div class="recipe">{steps}</div>
            <div class="related-posts">{steps}</div><div class="tiny"><p>Short.</p></div></div></body></html>"#
        );
        let doc = Document::parse(&html);
        let sw = StopWords::new("en").unwrap();
        let f = OutputFormatter::new(&sw, false);
        let top = doc.find_all(doc.root(), "div")[0];
        let total = doc.text(top).chars().count();
        let divs = doc.find_all(top, "div");
        assert!(
            f.substantial_block(&doc, divs[0], total),
            "the recipe stays"
        );
        assert!(
            !f.substantial_block(&doc, divs[1], total),
            "related posts go"
        );
        assert!(
            !f.substantial_block(&doc, divs[2], total),
            "a short block is judged as before"
        );
    }

    #[test]
    fn data_tables_are_kept() {
        let rows = "<tr><td>Phoenix</td><td>$83</td><td>28.7%</td></tr>".repeat(5);
        let html = format!(
            r#"<html><body><div id="top"><div style="margin:0 auto"><table>{rows}</table></div>
            <div class="related-posts"><table>{rows}</table></div>
            <div><table><tr><td><p>{long}</p></td></tr><tr><td>a</td></tr><tr><td>b</td></tr></table></div></div></body></html>"#,
            long = "word ".repeat(40)
        );
        let doc = Document::parse(&html);
        let sw = StopWords::new("en").unwrap();
        let f = OutputFormatter::new(&sw, false);
        let top = doc.find_all(doc.root(), "div")[0];
        let total = doc.text(top).chars().count() * 100;
        let divs = doc.find_all(top, "div");
        assert!(f.substantial_block(&doc, divs[0], total), "figures stay");
        assert!(
            !f.substantial_block(&doc, divs[1], total),
            "related posts go"
        );
        assert!(
            !f.substantial_block(&doc, divs[2], total),
            "a layout table is judged as before"
        );
    }

    #[test]
    fn sanitizes() {
        let mut doc = Document::parse(
            r#"<div onclick="x()" class="c"><p style="s">a <b>b</b><script>x</script> c<br>d</p><form><input>f</form></div>"#,
        );
        let div = doc.find_all(doc.root(), "div")[0];
        sanitize(&mut doc, div, &["p", "br", "b"]);
        assert_eq!(doc.outer_html(div), "<div><p>a <b>b</b> c<br>d</p>f</div>");
    }

    #[test]
    fn formats_text() {
        let doc = Document::parse(
            r#"<html><body><h1>The Title</h1><p gravityScore="20">First <a href="/x">para</a>graph.<br>Next line.</p><p gravityScore="20">Second.</p></body></html>"#,
        );
        let sw = StopWords::new("en").unwrap();
        let body = doc.body().unwrap();
        let (text, html) = OutputFormatter::new(&sw, true).format(&doc, body, "The Title");
        assert_eq!(text, "First paragraph.\n\nNext line.\n\nSecond.");
        assert!(
            html.starts_with(
                "<div><h1>The Title</h1><p>First <a href=\"/x\">para</a>graph.<br>Next line.</p>"
            ),
            "{html}"
        );
    }

    #[test]
    fn stats_helpers() {
        assert_eq!(stdev(&[1.0]), 0.0);
        assert!((stdev(&[1.0, 3.0]) - std::f64::consts::SQRT_2).abs() < 1e-9);
    }
}
