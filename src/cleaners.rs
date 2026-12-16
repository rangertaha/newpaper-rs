//! Removes what is not article text: scripts, styles, navigation, share
//! buttons, captions, comments, related links and the like.

use std::sync::LazyLock;

use regex::Regex;

use crate::dom::{Document, NodeId};
use crate::parsers::{self, Match, ci_regex};

const REMOVE_NODES_RE: &str = "^side$|combx|retweet|mediaarticlerelated|menucontainer|navbar|storytopbar-bucket|utility-bar|inline-share-tools|comment|PopularQuestions|contact|foot|footer|Footer|footnote|cnn_strycaptiontxt|cnn_html_slideshow|cnn_strylftcntnt|links|meta$|shoutbox|sponsor|tags|socialnetworking|socialNetworking|cnnStryHghLght|cnn_stryspcvbx|^inset$|pagetools|post-attributes|welcome_form|contentTools2|the_answers|communitypromo|runaroundLeft|subscribe|vcard|articleheadings|date|^print$|popup|author-dropdown|tools|socialtools|byline|konafilter|KonaFilter|breadcrumbs|^fn$|wp-caption-text|legende|ajoutVideo|timestamp|js_replies";
const REMOVE_NODES_RELATED_RE: &str = r"related[-\s\_]?(search|topics|media|info|tags|article|content|links)|(search|topics|media|info|tags|article|content|links)[-\s\_]?related";

struct Patterns {
    remove_nodes: Regex,
    caption: Regex,
    google: Regex,
    entries: Regex,
    facebook: Regex,
    facebook_broadcasting: Regex,
    twitter: Regex,
    related: Regex,
}

static PATTERNS: LazyLock<Patterns> = LazyLock::new(|| Patterns {
    remove_nodes: ci_regex(REMOVE_NODES_RE),
    caption: ci_regex("^caption$"),
    google: ci_regex(" google "),
    entries: ci_regex("^[^entry-]more.*$"),
    facebook: ci_regex("[^-]facebook"),
    facebook_broadcasting: ci_regex("facebook-broadcasting"),
    twitter: ci_regex("[^-]twitter|twitter-tweet"),
    related: ci_regex(REMOVE_NODES_RELATED_RE),
});

/// True if `node` holds an `<article>`, an element with id `article` or an
/// `articleBody` item.
fn contains_article(doc: &Document, node: NodeId) -> bool {
    doc.descendants(node).any(|n| {
        doc.tag(n) == "article"
            || doc.attr(n, "id") == Some("article")
            || doc
                .attr(n, "itemprop")
                .is_some_and(|v| v.contains("articleBody"))
    })
}

/// Words above which an element named a caption is taken for the text
/// itself: galleries put a slide's article in a "caption" (popsugar), while
/// photo captions are a sentence or two.
const CAPTION_MAX_WORDS: usize = 60;

/// A caption, not article text that a gallery calls one.
fn is_short_caption(doc: &Document, node: NodeId) -> bool {
    doc.text(node).split_whitespace().count() <= CAPTION_MAX_WORDS
}

/// True if the element is hidden by its own markup.
fn hidden(doc: &Document, n: NodeId) -> bool {
    static NONE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)display\s*:\s*none|visibility\s*:\s*hidden").unwrap());
    doc.attr(n, "hidden").is_some() || doc.attr(n, "style").is_some_and(|s| NONE.is_match(s))
}

fn remove_all(doc: &mut Document, nodes: Vec<NodeId>) {
    for n in nodes {
        doc.remove(n, &[]);
    }
}

fn remove_nodes_regex(doc: &mut Document, root: NodeId, re: &Regex) {
    let mut nodes = parsers::get_tags_regex(doc, root, None, &[("id", re)]);
    nodes.extend(parsers::get_tags_regex(doc, root, None, &[("class", re)]));
    remove_all(doc, nodes);
}

/// Cleans the subtree at `root` of `doc` in place.
pub fn clean(doc: &mut Document, root: NodeId) {
    let p = &*PATTERNS;
    // Elements the page hides (`display: none`, `hidden`) are not read:
    // often a copy of the post kept for a comments widget or a share box.
    let hidden: Vec<NodeId> = doc
        .descendant_elements(root)
        .into_iter()
        .filter(|&n| n != root && hidden(doc, n))
        .collect();
    remove_all(doc, hidden);
    // Body classes and article ids, names and classes would match the
    // patterns below.
    if let Some(&b) = doc.find_all(root, "body").first() {
        doc.remove_attr(b, "class");
    }
    for a in doc.find_all(root, "article") {
        for attr in ["id", "name", "class"] {
            doc.remove_attr(a, attr);
        }
    }
    for em in doc.find_all(root, "em") {
        if doc.find_all(em, "img").is_empty() {
            doc.drop_tag(em);
        }
    }
    let mut caps = parsers::get_tags(
        doc,
        root,
        Some("span"),
        &[("class", "dropcap")],
        Match::Word,
        false,
    );
    caps.extend(parsers::get_tags(
        doc,
        root,
        Some("span"),
        &[("class", "drop_cap")],
        Match::Word,
        false,
    ));
    for c in caps {
        doc.drop_tag(c);
    }
    for tag in ["script", "style"] {
        let nodes = doc.find_all(root, tag);
        remove_all(doc, nodes);
    }
    let comments: Vec<NodeId> = doc
        .descendants(doc.root())
        .filter(|&n| doc.is_comment(n))
        .collect();
    remove_all(doc, comments);

    // Navigation, footers, share tools, bylines...
    for attr in ["id", "class"] {
        for n in parsers::get_tags_regex(doc, root, None, &[(attr, &p.remove_nodes)]) {
            if !contains_article(doc, n) {
                doc.remove(n, &[]);
            }
        }
    }
    let named = parsers::get_tags_regex(doc, root, None, &[("name", &p.remove_nodes)]);
    remove_all(doc, named);
    let bad = doc.find_all_in(root, &["aside", "nav", "noscript", "menu"]);
    remove_all(doc, bad);

    let mut named = parsers::get_tags_regex(doc, root, None, &[("id", &p.caption)]);
    named.extend(parsers::get_tags_regex(
        doc,
        root,
        None,
        &[("class", &p.caption)],
    ));
    named.retain(|&n| is_short_caption(doc, n));
    remove_all(doc, named);
    clean_captions(doc, root);
    for re in [
        &p.google,
        &p.entries,
        &p.facebook,
        &p.twitter,
        &p.facebook_broadcasting,
        &p.related,
    ] {
        remove_nodes_regex(doc, root, re);
    }
    // Spans inside paragraphs.
    let spans: Vec<NodeId> = doc
        .find_all(root, "span")
        .into_iter()
        .filter(|&s| doc.parent(s).is_some_and(|p| doc.tag(p) == "p"))
        .collect();
    for s in spans {
        doc.drop_tag(s);
    }
    reduce_article(doc, root);
}

fn clean_captions(doc: &mut Document, root: NodeId) {
    for tag in ["figure", "figcaption"] {
        for n in doc.find_all(root, tag) {
            doc.remove(n, &["img"]);
        }
    }
    let mut nodes = parsers::by_attribs(doc, root, &[("itemprop", "caption")]);
    nodes.extend(parsers::by_attribs(
        doc,
        root,
        &[("class", "instagram-media")],
    ));
    nodes.extend(parsers::by_attribs(
        doc,
        root,
        &[("class", "image-caption")],
    ));
    remove_all(doc, nodes);
    let captions: Vec<NodeId> = parsers::get_tags(
        doc,
        root,
        None,
        &[("class", "caption")],
        Match::Substring,
        false,
    )
    .into_iter()
    .filter(|&n| matches!(doc.tag(n), "div" | "span" | "header") && is_short_caption(doc, n))
    .collect();
    remove_all(doc, captions);
}

/// Drops the tags of elements with no text of their own directly inside a
/// `<body>` below `root`.
fn reduce_article(doc: &mut Document, root: NodeId) {
    const KEEP: &[&str] = &[
        "p", "br", "img", "h1", "h2", "h3", "h4", "h5", "h6", "ul", "body", "article", "section",
    ];
    let Some(&body) = doc.find_all(root, "body").first() else {
        return;
    };
    let mut items = vec![body];
    items.extend(doc.descendant_elements(body));
    for item in items {
        if !KEEP.contains(&doc.tag(item)) && !doc.has_leading_text(item) && !doc.has_tail(item) {
            doc.drop_tag(item);
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn long_captions_are_article_text() {
        let long = "word ".repeat(80);
        let html = format!(
            r#"<html><body><div class="caption" id="slide-content"><p>{long}</p></div>
            <div class="caption">A short photo caption.</div></body></html>"#
        );
        let mut doc = Document::parse(&html);
        let root = doc.root();
        clean(&mut doc, root);
        let text = doc.text(root);
        assert!(text.contains("word word"), "the gallery text stays");
        assert!(!text.contains("photo caption"), "a photo caption goes");
    }

    use super::*;

    #[test]
    fn hidden_copies_are_removed() {
        let mut doc = Document::parse(
            r#"<html><body><div id="post"><p>Seen text.</p>
            <div style="display:none;" id="tpc_post_message"><p>Copy.</p></div>
            <div hidden><p>Also hidden.</p></div></div></body></html>"#,
        );
        let root = doc.root_element();
        clean(&mut doc, root);
        let html = doc.outer_html(root);
        assert!(html.contains("Seen text."));
        assert!(
            !html.contains("Copy.") && !html.contains("Also hidden."),
            "{html}"
        );
    }

    #[test]
    fn cleans() {
        let mut doc = Document::parse(
            r#"<html><body class="x"><div id="content">
            <script>bad()</script><!-- c --><nav>menu</nav>
            <p>Keep <em>this</em> text.</p>
            <div class="share-tools">share</div>
            <div class="footer">foot</div>
            <figure><img src="a.jpg"><figcaption>cap</figcaption></figure>
            <p><span>span text</span></p>
            <div class="related-articles">rel</div>
            <div id="comments"><article>keep me</article></div>
            </div></body></html>"#,
        );
        let root = doc.root_element();
        clean(&mut doc, root);
        let html = doc.outer_html(root);
        for gone in [
            "bad()", "menu", "share", "foot", "cap", "rel", "<!--", "<em>", "<span>",
        ] {
            assert!(!html.contains(gone), "{gone} in {html}");
        }
        for kept in ["Keep this text.", "a.jpg", "span text", "keep me"] {
            assert!(html.contains(kept), "{kept} missing in {html}");
        }
    }
}
