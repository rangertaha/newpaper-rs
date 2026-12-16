//! Finds the element holding the article text.
//!
//! Paragraph-like elements are scored by their stop words (real prose has
//! many), and the scores flow up to their parent and grandparent. The
//! highest scoring element is the top node; elements at the same depth with
//! the same tag and a good score are added to it. Elements marked up as an
//! article body (`itemprop="articleBody"`, `<article>`...) get a head start.

use indexmap::IndexSet;

use crate::dom::{Document, NodeId};
use crate::parsers::{self, Match, attr_f64, attr_i64, gravity_score, py_float};
use crate::text::StopWords;
use regex::Regex;
use std::sync::LazyLock;

const BOTTOM_NEGATIVESCORE_NODES: f64 = 0.25;
const BOOST_SCORE: f64 = 30.0;
const PARENT_NODE: f64 = 1.0;
const PARENT_PARENT_NODE: f64 = 0.4;
const NODE_COUNT_THRESHOLD: usize = 15;
const NEGATIVE_SCORE_THRESHOLD: f64 = 40.0;
const NEGATIVE_SCORE_BOOST: f64 = 5.0;
const BOOST_MAX_STEPS_FROM_NODE: usize = 3;
const BOOST_MIN_STOPWORD_COUNT: i64 = 5;

/// `(tag, attribute, value, boost)`. A value starting with `re:` is a
/// regex; a `None` tag matches any element.
const ARTICLE_BODY_TAGS: &[(Option<&str>, &str, &str, f64)] = &[
    (Some("article"), "role", "article", 25.0),
    (None, "itemprop", "articleBody", 100.0),
    (None, "itemprop", "articleText", 40.0),
    (None, "itemtype", "https://schema.org/Article", 30.0),
    (None, "itemtype", "https://schema.org/NewsArticle", 30.0),
    (None, "itemtype", "https://schema.org/BlogPosting", 20.0),
    (
        None,
        "itemtype",
        "https://schema.org/ScholarlyArticle",
        20.0,
    ),
    (
        None,
        "itemtype",
        "https://schema.org/SocialMediaPosting",
        20.0,
    ),
    (None, "itemtype", "https://schema.org/TechArticle", 20.0),
    (
        None,
        "class",
        "re:paragraph|entry-content|article-text|article-body",
        15.0,
    ),
];

/// The top node, and a new document holding it and its same-level
/// companions inside a `<body>`.
#[derive(Debug, Default)]
pub struct BodyResult {
    pub top_node: Option<NodeId>,
    pub complemented: Option<(Document, NodeId)>,
}

/// Scores the elements of a document to find its article text.
pub struct BodyExtractor<'a> {
    stopwords: &'a StopWords,
}

/// True if the element holds at least two paragraphs of a few words.
fn has_paragraphs(doc: &Document, n: NodeId) -> bool {
    doc.find_all(n, "p")
        .into_iter()
        .filter(|&p| doc.text(p).split_whitespace().count() >= 8)
        .nth(1)
        .is_some()
}

fn elem_parent(doc: &Document, n: NodeId) -> Option<NodeId> {
    doc.parent(n).filter(|&p| doc.is_element(p))
}

fn update_score(doc: &mut Document, node: NodeId, add: f64) {
    let s = gravity_score(doc, node) + add;
    doc.set_attr(node, "gravityScore", &py_float(s));
}

fn update_node_count(doc: &mut Document, node: NodeId, add: f64) {
    let s = attr_f64(doc, node, "gravityNodes") + add;
    doc.set_attr(node, "gravityNodes", &py_float(s));
}

impl<'a> BodyExtractor<'a> {
    pub fn new(stopwords: &'a StopWords) -> Self {
        BodyExtractor { stopwords }
    }

    /// Scores `doc` (writing the scores into attributes) and returns the
    /// top node and its complemented copy.
    pub fn extract(&self, doc: &mut Document) -> BodyResult {
        let top = self
            .best_node(doc)
            .map(|t| marked_body(doc, t).unwrap_or(t));
        let complemented = top.map(|t| self.add_same_level_candidates(doc, t));
        BodyResult {
            top_node: top,
            complemented,
        }
    }

    fn best_node(&self, doc: &mut Document) -> Option<NodeId> {
        self.boost_highly_likely_nodes(doc);
        let mut with_text = self.compute_features(doc);
        with_text.sort_by_key(|&n| std::cmp::Reverse(attr_i64(doc, n, "node_level")));
        let mut parents = self.compute_gravity_scores(doc, &with_text);
        parents.sort_by(|&a, &b| {
            gravity_score(doc, b)
                .partial_cmp(&gravity_score(doc, a))
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        // Reader comments can outweigh a short article; the cleaner removes
        // them later, so the body is never taken from them.
        // Where every candidate is in comments, the best of them still wins.
        let scored: Vec<NodeId> = parents
            .into_iter()
            .filter(|&c| !doc.text(c).is_empty())
            .collect();
        scored
            .iter()
            .copied()
            .find(|&c| !in_comments(doc, c))
            .or_else(|| scored.first().copied())
    }

    fn nodes_to_check(&self, doc: &Document) -> Vec<NodeId> {
        let root = doc.root_element();
        let mut out: Vec<NodeId> = Vec::new();
        for tag in ["p", "pre", "td", "article"] {
            out.extend(doc.find_all(root, tag));
        }
        let mut divs: IndexSet<NodeId> = IndexSet::new();
        for v in ["articlebody", "article", "story"] {
            for a in ["id", "class"] {
                divs.extend(parsers::get_tags(
                    doc,
                    root,
                    Some("div"),
                    &[(a, v)],
                    Match::Word,
                    true,
                ));
            }
        }
        let re = parsers::ci_regex("paragraph");
        divs.extend(parsers::get_tags_regex(
            doc,
            root,
            Some("div"),
            &[("class", &re)],
        ));
        // Elements the page marks as its article text but that hold it
        // outside paragraphs (Blogger's post body keeps it in spans): their
        // text is scored only through them. Marked elements with paragraphs
        // are found through those, which keeps galleries and widgets beside
        // the paragraphs out.
        let body_class =
            parsers::ci_regex(r"\b(entry-content|post-body|article-body|article-text)\b");
        let mut marked = parsers::by_attribs(doc, root, &[("itemprop", "articleBody")]);
        marked.extend(parsers::get_tags_regex(
            doc,
            root,
            Some("div"),
            &[("class", &body_class)],
        ));
        divs.extend(marked.into_iter().filter(|&m| !has_paragraphs(doc, m)));
        if divs.is_empty() && out.len() < 5 {
            divs.extend(doc.find_all(root, "div"));
        } else {
            // Text written as lines between <br>s, not paragraphs (Blogger's
            // post-body, many forums and older sites): the div holding them
            // is a candidate too.
            for d in doc.find_all(root, "div") {
                if br_lines(doc, d) >= MIN_BR_LINES || loose_words(doc, d) >= MIN_LOOSE_WORDS {
                    divs.insert(d);
                }
            }
        }
        out.extend(divs);
        out
    }

    fn compute_features(&self, doc: &mut Document) -> Vec<NodeId> {
        let mut nodes = self.nodes_to_check(doc);
        nodes.sort_by_key(|&n| std::cmp::Reverse(doc.level(n)));
        let mut candidates = Vec::new();
        for node in nodes {
            let text = doc.text(node);
            if text.is_empty() {
                continue;
            }
            let stats = self.stopwords.stopword_count(&text);
            let high_link = parsers::is_highlink_density(doc, node, Some(self.stopwords));
            let (mut child_sw, mut child_wc) = (0i64, 0i64);
            for c in doc.descendant_elements(node) {
                let sw = attr_i64(doc, c, "stop_words");
                if sw > 0 {
                    child_sw += sw;
                    child_wc += attr_i64(doc, c, "word_count");
                }
            }
            let level = doc.level(node);
            doc.set_attr(
                node,
                "stop_words",
                &(stats.stop_word_count as i64 - child_sw).to_string(),
            );
            doc.set_attr(
                node,
                "word_count",
                &(stats.word_count as i64 - child_wc).to_string(),
            );
            doc.set_attr(
                node,
                "is_highlink_density",
                if high_link { "1" } else { "0" },
            );
            doc.set_attr(node, "node_level", &level.to_string());
            if stats.stop_word_count > 2 && !high_link {
                candidates.push(node);
            }
        }
        candidates
    }

    fn is_boostable(&self, doc: &Document, node: NodeId) -> bool {
        doc.preceding_siblings(node)
            .into_iter()
            .take(BOOST_MAX_STEPS_FROM_NODE)
            .any(|s| {
                doc.tag(s) == doc.tag(node)
                    && attr_i64(doc, s, "stop_words") > BOOST_MIN_STOPWORD_COUNT
            })
    }

    fn compute_gravity_scores(&self, doc: &mut Document, nodes: &[NodeId]) -> Vec<NodeId> {
        let mut parents: IndexSet<NodeId> = IndexSet::new();
        let mut boost_discount = 1.0;
        let count = nodes.len();
        let negative_scoring = 0.0;
        let bottom = count as f64 * BOTTOM_NEGATIVESCORE_NODES;
        for (i, &node) in nodes.iter().enumerate() {
            let mut boost = 0.0;
            if self.is_boostable(doc, node) {
                boost = BOOST_SCORE / boost_discount;
                boost_discount += 1.0;
            }
            if count > NODE_COUNT_THRESHOLD {
                let dist_from_end = (count - i) as f64;
                if dist_from_end <= bottom {
                    let booster = bottom - dist_from_end;
                    boost = -(booster * booster);
                    let negscore = boost.abs() + negative_scoring;
                    if negscore > NEGATIVE_SCORE_THRESHOLD {
                        boost = NEGATIVE_SCORE_BOOST;
                    }
                }
            }
            let upscore = attr_i64(doc, node, "stop_words") as f64 + boost;
            let parent = elem_parent(doc, node);
            if let Some(p) = parent {
                update_score(doc, p, upscore);
                update_node_count(doc, p, 1.0);
                parents.insert(p);
            }
            if let Some(gp) = parent.and_then(|p| elem_parent(doc, p)) {
                update_node_count(doc, gp, 1.0);
                update_score(doc, gp, upscore * PARENT_PARENT_NODE);
                parents.insert(gp);
            }
        }
        parents.into_iter().collect()
    }

    fn boost_highly_likely_nodes(&self, doc: &mut Document) {
        let root = doc.root_element();
        let mut candidates = Vec::new();
        for tag in ["p", "pre", "td", "article", "div"] {
            candidates.extend(doc.find_all(root, tag));
        }
        for e in candidates {
            let boost = highly_likely(doc, e);
            if boost > 0.0 {
                update_score(doc, e, boost * PARENT_NODE);
            }
        }
    }

    fn add_same_level_candidates(&self, doc: &Document, node: NodeId) -> (Document, NodeId) {
        let level = doc.level(node);
        let base = gravity_score(doc, node);
        let candidates = doc.nodes_at_level(doc.root_element(), level);
        let mut new = Document::parse("<html><body></body></html>");
        let body = new.body().expect("body");
        let article: std::collections::HashSet<NodeId> = doc.ancestors(node).into_iter().collect();
        for n in candidates {
            let keep = n == node
                || (doc.tag(n) == doc.tag(node)
                    && gravity_score(doc, n) > base * 0.3
                    && !parsers::is_highlink_density(doc, n, Some(self.stopwords))
                    && !in_boilerplate_branch(doc, n, &article));
            if keep {
                let c = new.import(doc, n);
                new.append_child(body, c);
            }
        }
        (new, body)
    }
}

/// Names of containers that hold what is not the article: comments, share
/// and follow boxes, lists of other stories, the site's about box, hidden
/// messages.
pub(crate) static BOILERPLATE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)(^|[-_\s])(comments?|captcha|share|sharing|social|related|recent|more-stories|popular|trending|sidebar|widget|footer|about|bio|promo|newsletter|subscribe|hidden|hiddenbox|hide)([-_\s]|$)",
    )
    .unwrap()
});

/// True if the containers between `n` and the article's own branch (the
/// ancestors of the top node, in `article`) are hidden or named like
/// boilerplate. Containers that also hold the article do not count.
fn in_boilerplate_branch(
    doc: &Document,
    n: NodeId,
    article: &std::collections::HashSet<NodeId>,
) -> bool {
    let mut x = Some(n);
    while let Some(e) = x {
        if article.contains(&e) {
            return false;
        }
        if doc.is_element(e) {
            let named = ["id", "class"]
                .iter()
                .any(|a| doc.attr(e, a).is_some_and(|v| BOILERPLATE.is_match(v)));
            let hidden = doc.attr(e, "hidden").is_some()
                || doc.attr(e, "aria-hidden") == Some("true")
                || doc.attr(e, "style").is_some_and(|s| {
                    let s = s.to_ascii_lowercase().replace(' ', "");
                    s.contains("display:none") || s.contains("visibility:hidden")
                });
            if named || hidden {
                return true;
            }
        }
        x = doc.parent(e);
    }
    false
}

/// True if the node is, or is inside, a block of reader comments: an `id`
/// or `class` word that starts with "comment".
fn in_comments(doc: &Document, node: NodeId) -> bool {
    let mut n = Some(node);
    while let Some(x) = n {
        for a in ["id", "class"] {
            // A word of the class or id that starts with "comment":
            // `comments`, `comment-body`, `comment_entry`; not a page-wide
            // `feature_newcomments` on <body>.
            if doc.attr(x, a).is_some_and(|v| {
                v.split_whitespace()
                    .any(|w| w.to_ascii_lowercase().starts_with("comment"))
            }) {
                return true;
            }
        }
        n = doc.parent(x);
    }
    false
}

/// Words of prose directly in a div, outside paragraphs, that make it a
/// body candidate (a post written as text with stray `<p />`s between).
const MIN_LOOSE_WORDS: usize = 40;

/// The words directly in `node`, in its text and inline markup, not in
/// its paragraphs, other blocks or links (an archive's list of months is
/// links, not prose).
fn loose_words(doc: &Document, node: NodeId) -> usize {
    doc.children(node)
        .iter()
        .filter(|&&c| {
            !doc.is_element(c) || matches!(doc.tag(c), "b" | "i" | "em" | "strong" | "u" | "font")
        })
        .map(|&c| doc.text(c).split_whitespace().count())
        .sum()
}

/// The one element the page marks as its article text (`itemprop=
/// "articleBody"`, a `post-body` or `entry-content` class...), when `top`
/// lies outside it: a short post loses to a long sidebar on scores, but
/// the page says where its text is. None when the page marks none, several
/// (a list of posts), or one with under 15 words.
fn marked_body(doc: &Document, top: NodeId) -> Option<NodeId> {
    let root = doc.root_element();
    let class = parsers::ci_regex(r"\b(post-body|entry-content|article-body|article-text)\b");
    let mut marked = parsers::by_attribs(doc, root, &[("itemprop", "articleBody")]);
    marked.extend(parsers::get_tags_regex(
        doc,
        root,
        None,
        &[("class", &class)],
    ));
    // The outermost of nested marks.
    let outer: Vec<NodeId> = marked
        .iter()
        .copied()
        .filter(|&m| !doc.ancestors(m).iter().any(|a| marked.contains(a)))
        .collect::<IndexSet<_>>()
        .into_iter()
        .collect();
    let [m] = outer[..] else {
        return None;
    };
    let inside = m == top || doc.ancestors(top).contains(&m) || doc.ancestors(m).contains(&top);
    (!inside && doc.text(m).split_whitespace().count() >= 15).then_some(m)
}

/// Lines of text separated by `<br>` that make a div a body candidate.
const MIN_BR_LINES: usize = 4;

/// The number of `<br>`s directly in `node` that follow a run of text of a
/// few words: lines of prose written without paragraphs.
fn br_lines(doc: &Document, node: NodeId) -> usize {
    let mut lines = 0;
    let mut words = 0;
    for &c in doc.children(node) {
        if doc.is_element(c) {
            match doc.tag(c) {
                "br" => {
                    if words >= 5 {
                        lines += 1;
                    }
                    words = 0;
                }
                // Inline markup is part of the line.
                "a" | "b" | "i" | "em" | "strong" | "span" | "u" | "font" => {
                    words += doc.text(c).split_whitespace().count();
                }
                _ => words = 0,
            }
        } else {
            words += doc.text(c).split_whitespace().count();
        }
    }
    lines
}

/// The boost an element gets for being marked up as an article body.
fn highly_likely(doc: &Document, node: NodeId) -> f64 {
    let mut best = 0.0f64;
    for (tag, attr, value, boost) in ARTICLE_BODY_TAGS {
        if tag.is_some_and(|t| doc.tag(node) != t) {
            continue;
        }
        let actual = doc.attr(node, attr).unwrap_or("");
        let ok = match value.strip_prefix("re:") {
            Some(re) => parsers::ci_regex(re).is_match(actual),
            None => actual.eq_ignore_ascii_case(value),
        };
        if ok {
            best = best.max(*boost);
        }
    }
    best
}

#[cfg(test)]
mod tests {
    #[test]
    fn companions_from_comment_share_and_related_boxes_are_left_out() {
        let para = |t: &str| {
            format!("<p>{} {}</p>", t, "and the people of the town said that it was the best day of the year for all of them ".repeat(3))
        };
        let html = format!(
            r#"<html><body><div><div class="story">{a}{b}</div>
            <div id="comment-captcha" class="hiddenBox"><div>{c}</div></div>
            <div class="recent-inner"><div class="excerpt">{d}</div></div>
            <div class="other"><div>{e}</div></div></div></body></html>"#,
            a = para("First."),
            b = para("Second."),
            c = para("Captcha."),
            d = para("Recent."),
            e = para("Kept.")
        );
        let mut doc = Document::parse(&html);
        let sw = StopWords::new("en").unwrap();
        let r = BodyExtractor::new(&sw).extract(&mut doc);
        let (new, body) = r.complemented.unwrap();
        let text = new.text(body);
        assert!(
            !text.contains("Captcha.") && !text.contains("Recent."),
            "{text}"
        );
    }

    #[test]
    fn the_marked_post_wins_over_a_long_sidebar() {
        let sidebar = "<p>I subscribe to the code of ethics and disclose every relationship related to this blog, as the rules require of me.</p>".repeat(4);
        let html = format!(
            r#"<html><body><div class="sidebar">{sidebar}</div>
            <div class="post-body entry-content"><ul><li><p><a href="/x">A lesson plan</a></p>
            <p>A fantastic example of how a teacher takes students through making a video.</p></li></ul></div></body></html>"#
        );
        let mut doc = Document::parse(&html);
        let sw = StopWords::new("en").unwrap();
        let r = BodyExtractor::new(&sw).extract(&mut doc);
        let (new, body) = r.complemented.unwrap();
        let text = new.text(body);
        assert!(text.contains("fantastic example"), "{text}");
    }

    #[test]
    fn prose_outside_paragraphs_is_found() {
        let prose = "The third issue finally got out the door, probably the hardest we ever worked, and we hope readers enjoy the articles. ".repeat(3);
        let html = format!(
            r#"<html><body><div id="nav"><a href="/">Read Our Blog</a> <a href="/f">Give Feedback</a></div>
            <div id="post"><h2>Issue</h2>{prose}<p />{prose}</div></body></html>"#
        );
        let mut doc = Document::parse(&html);
        let sw = StopWords::new("en").unwrap();
        let r = BodyExtractor::new(&sw).extract(&mut doc);
        let (new, body) = r.complemented.unwrap();
        let text = new.text(body);
        assert!(text.contains("finally got out the door"), "{text}");
        let months = r#"<a href="/2012/03">March</a> (1) "#.repeat(30);
        let mut doc = Document::parse(&format!(
            "<html><body><div>{months}</div><div>{}</div></body></html>",
            "<p>The council met on Monday and agreed to fund the new library for the town.</p>"
                .repeat(4)
        ));
        let divs = doc.find_all(doc.root(), "div");
        assert!(
            loose_words(&doc, divs[0]) < MIN_LOOSE_WORDS,
            "links are not prose"
        );
        let r = BodyExtractor::new(&sw).extract(&mut doc);
        let (new, body) = r.complemented.unwrap();
        assert!(new.text(body).contains("council"));
    }

    #[test]
    fn marked_article_text_without_paragraphs_is_found() {
        let post = "The certification body has published documents about the new device, and many people have been wondering what it is and when it will be sold. ".repeat(4);
        let html = format!(
            r#"<html><body><div id="header"><div class="descriptionwrapper"><p>The best site for all phone users and news of the phone world and the apps that you love to use.</p></div></div>
            <div class="post-body entry-content" itemprop="articleBody"><br/><div><span>{post}</span></div><span>{post}</span></div></body></html>"#
        );
        let mut doc = Document::parse(&html);
        let sw = StopWords::new("en").unwrap();
        let top = BodyExtractor::new(&sw).extract(&mut doc).top_node.unwrap();
        assert!(
            doc.text(top).contains("certification body"),
            "{}",
            doc.text(top)
        );
    }

    use super::*;

    #[test]
    fn finds_article_div() {
        let para = "<p>The committee said on Tuesday that it would not be able to finish the work before the end of the year, and that it was looking for more help from the members who have been with it for a long time.</p>";
        let html = format!(
            r#"<html><body><div id="nav"><a href="/a">Home</a> <a href="/b">World</a></div>
            <div id="story">{p}{p}{p}</div><div id="footer"><p>Copyright</p></div></body></html>"#,
            p = para
        );
        let mut doc = Document::parse(&html);
        let sw = StopWords::new("en").unwrap();
        let r = BodyExtractor::new(&sw).extract(&mut doc);
        let top = r.top_node.unwrap();
        assert_eq!(doc.attr(top, "id"), Some("story"));
        let (cdoc, body) = r.complemented.unwrap();
        assert_eq!(cdoc.find_all(body, "p").len(), 3);
    }

    #[test]
    fn highly_likely_boost() {
        let doc = Document::parse(r#"<div itemprop="articleBody" class="article-body">x</div>"#);
        let d = doc.find_all(doc.root(), "div")[0];
        assert_eq!(highly_likely(&doc, d), 100.0);
    }
}
