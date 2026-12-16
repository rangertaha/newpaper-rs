//! Text blocks and the trained block model.
//!
//! A page is cut into text blocks: the text between block-level tags
//! (paragraphs, headings, list items, cells, divs with their own text).
//! Each block is described by features of its own text (length, stop
//! words, punctuation, links), of its tags and class names, of its
//! neighbours, and by the heuristic score of the container it is in. A
//! small neural network ([`crate::neural::Mlp`]) trained with
//! backpropagation on pages with known article text decides which blocks
//! are article text. The weights trained on the benchmark data ship with
//! the crate ([`BlockModel::shipped`]).

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, LazyLock};

use regex::Regex;
use serde::{Deserialize, Serialize};

use crate::dom::{Document, NodeId};
use crate::neural::{Mlp, TrainOptions};
use crate::parsers::gravity_score;
use crate::text::StopWords;

/// Tags that start a new block.
const BLOCK_TAGS: &[&str] = &[
    "address",
    "article",
    "aside",
    "blockquote",
    "body",
    "caption",
    "center",
    "dd",
    "details",
    "dialog",
    "dir",
    "div",
    "dl",
    "dt",
    "fieldset",
    "figcaption",
    "figure",
    "footer",
    "form",
    "frameset",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "header",
    "hgroup",
    "hr",
    "html",
    "legend",
    "li",
    "main",
    "menu",
    "nav",
    "ol",
    "p",
    "pre",
    "section",
    "summary",
    "table",
    "tbody",
    "td",
    "tfoot",
    "th",
    "thead",
    "tr",
    "ul",
    "br",
];

/// Subtrees with no article text.
const SKIP_TAGS: &[&str] = &[
    "script", "style", "noscript", "template", "svg", "head", "select", "option", "textarea",
    "button", "iframe", "object", "embed", "canvas", "math",
];

static POSITIVE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)article|body|content|entry|main|post|story|text|blog|paragraph|prose|rich")
        .unwrap()
});
static NEGATIVE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)comment|footer|foot|nav|menu|sidebar|side|share|social|related|recommend|promo|advert|\bads?\b|banner|sponsor|subscribe|newsletter|cookie|consent|caption|credit|byline|author|meta|tag|breadcrumb|widget|popular|trending|login|signup|modal|popup|outbrain|taboola|disqus|toolbar|pagination|copyright|legal",
    )
    .unwrap()
});

/// One text block.
#[derive(Debug, Clone, Default)]
pub struct Block {
    /// The block element the text belongs to.
    pub node: NodeId,
    pub text: String,
    /// Characters of the text inside links.
    pub link_chars: usize,
    pub tag: String,
    pub depth: usize,
    /// Class and id names of the element and its ancestors, nearest first.
    pub attrs: Vec<String>,
    pub in_article: bool,
    pub in_boilerplate: bool,
    /// Parent of the block element.
    pub parent: NodeId,
}

struct Segmenter<'a> {
    doc: &'a Document,
    blocks: Vec<Block>,
    cur: Option<Block>,
}

impl Segmenter<'_> {
    fn flush(&mut self) {
        if let Some(b) = self.cur.take() {
            let t = crate::text::inner_trim(&b.text);
            if !t.is_empty() {
                self.blocks.push(Block { text: t, ..b });
            }
        }
    }

    fn context(&self, node: NodeId) -> Block {
        let doc = self.doc;
        let mut attrs = Vec::new();
        let mut in_article = false;
        let mut in_boiler = false;
        let mut chain = vec![node];
        chain.extend(doc.ancestors(node));
        for &a in &chain {
            let s = format!(
                "{} {}",
                doc.attr(a, "class").unwrap_or(""),
                doc.attr(a, "id").unwrap_or("")
            );
            if attrs.len() < 4 && !s.trim().is_empty() {
                attrs.push(s.trim().to_string());
            }
            match doc.tag(a) {
                "article" | "main" => in_article = true,
                "nav" | "aside" | "footer" | "header" | "form" => in_boiler = true,
                _ => {}
            }
            if doc
                .attr(a, "itemprop")
                .is_some_and(|v| v.contains("articleBody"))
            {
                in_article = true;
            }
        }
        Block {
            node,
            parent: doc.parent(node).unwrap_or(node),
            tag: doc.tag(node).to_string(),
            depth: chain.len(),
            attrs,
            in_article,
            in_boilerplate: in_boiler,
            ..Default::default()
        }
    }

    fn walk(&mut self, node: NodeId, block: NodeId, in_link: bool) {
        let doc = self.doc;
        for &c in doc.children(node) {
            if let Some(t) = doc.text_of(c) {
                if self.cur.is_none() {
                    self.cur = Some(self.context(block));
                }
                let b = self.cur.as_mut().unwrap();
                b.text.push_str(t);
                if in_link {
                    b.link_chars += t.trim().chars().count();
                }
                continue;
            }
            if !doc.is_element(c) {
                continue;
            }
            let tag = doc.tag(c);
            if SKIP_TAGS.contains(&tag) {
                continue;
            }
            if BLOCK_TAGS.contains(&tag) {
                self.flush();
                self.walk(c, c, in_link);
                self.flush();
            } else {
                // Inline elements continue the current block.
                if matches!(tag, "img") {
                    continue;
                }
                let link = in_link || matches!(tag, "a" | "button");
                if let Some(b) = self.cur.as_mut() {
                    b.text.push(' ');
                }
                self.walk(c, block, link);
            }
        }
    }
}

/// Cuts the page (below `root`) into text blocks, in document order.
pub fn segment(doc: &Document, root: NodeId) -> Vec<Block> {
    let mut s = Segmenter {
        doc,
        blocks: Vec::new(),
        cur: None,
    };
    s.walk(root, root, false);
    s.flush();
    s.blocks
}

/// Names of the block features, in order.
pub const FEATURE_NAMES: &[&str] = &[
    "log_chars",
    "log_words",
    "stopword_ratio",
    "link_density",
    "mean_word_len",
    "sentence_marks",
    "commas",
    "digit_ratio",
    "upper_ratio",
    "ends_with_mark",
    "is_p",
    "is_heading",
    "is_li",
    "is_td",
    "is_div",
    "is_pre_or_quote",
    "depth",
    "position",
    "attr_positive",
    "attr_negative",
    "in_article",
    "in_boilerplate",
    "prev_log_chars",
    "next_log_chars",
    "prev_link_density",
    "next_link_density",
    "window_log_chars",
    "container_score",
    "container_share",
    "in_top_node",
    "text_share",
    "heuristic_overlap",
    "heuristic_distance",
    "inside_heuristic_span",
    "title_overlap",
    "prev_heuristic",
    "next_heuristic",
];

/// Share of the word 3-grams (words, for short texts) of `text` that are
/// in `reference`.
fn overlap(
    text: &str,
    reference: &HashSet<(String, String, String)>,
    words: &HashSet<String>,
) -> f64 {
    let w = norm_words(text);
    if w.is_empty() {
        return 0.0;
    }
    if w.len() < 3 {
        return w.iter().filter(|x| words.contains(*x)).count() as f64 / w.len() as f64;
    }
    let grams = w.len() - 2;
    let hit = w
        .windows(3)
        .filter(|x| reference.contains(&(x[0].clone(), x[1].clone(), x[2].clone())))
        .count();
    hit as f64 / grams as f64
}

fn trigrams(text: &str) -> (HashSet<(String, String, String)>, HashSet<String>) {
    let w = norm_words(text);
    let tri = w
        .windows(3)
        .map(|x| (x[0].clone(), x[1].clone(), x[2].clone()))
        .collect();
    (tri, w.into_iter().collect())
}

/// Adds the features that compare each block with the heuristic text and
/// the title.
fn add_reference_features(blocks: &[Block], xs: &mut [Vec<f64>], heuristic: &str, title: &str) {
    let (h3, hw) = trigrams(heuristic);
    let (t3, tw) = trigrams(title);
    let ov: Vec<f64> = blocks.iter().map(|b| overlap(&b.text, &h3, &hw)).collect();
    let hits: Vec<usize> = ov
        .iter()
        .enumerate()
        .filter(|(_, v)| **v >= 0.5)
        .map(|(i, _)| i)
        .collect();
    let (first, last) = (hits.first().copied(), hits.last().copied());
    for (i, x) in xs.iter_mut().enumerate() {
        let dist = hits
            .iter()
            .map(|&h| h.abs_diff(i))
            .min()
            .map_or(50, |d| d.min(50));
        let inside = matches!((first, last), (Some(f), Some(l)) if i >= f && i <= l);
        x.push(ov[i]);
        x.push((dist as f64 + 1.0).ln());
        x.push(if inside { 1.0 } else { 0.0 });
        x.push(overlap(&blocks[i].text, &t3, &tw));
        x.push(if i > 0 { ov[i - 1] } else { 0.0 });
        x.push(ov.get(i + 1).copied().unwrap_or(0.0));
    }
}

/// Things about the page that the block features are relative to.
pub struct PageContext {
    /// Highest heuristic score on the page.
    pub max_gravity: f64,
    /// Characters of text on the page.
    pub total_chars: usize,
    /// Elements inside the heuristic top node and its companions.
    pub top_nodes: HashSet<NodeId>,
}

fn link_density(b: &Block) -> f64 {
    let n = b.text.chars().count().max(1);
    (b.link_chars as f64 / n as f64).min(1.0)
}

fn ln1(x: usize) -> f64 {
    (x as f64 + 1.0).ln()
}

/// Feature vectors of all blocks of a page.
pub fn features(
    doc: &Document,
    blocks: &[Block],
    sw: &StopWords,
    ctx: &PageContext,
) -> Vec<Vec<f64>> {
    let n = blocks.len().max(1);
    let chars: Vec<usize> = blocks.iter().map(|b| b.text.chars().count()).collect();
    let b2f = |x: bool| if x { 1.0 } else { 0.0 };
    blocks
        .iter()
        .enumerate()
        .map(|(i, b)| {
            let words: Vec<&str> = b.text.split_whitespace().collect();
            let wc = words.len().max(1);
            let stats = sw.stopword_count(&b.text);
            let tokens = stats.word_count.max(1);
            let c = chars[i].max(1);
            let marks = b
                .text
                .chars()
                .filter(|c| matches!(c, '.' | '!' | '?' | '。' | '！' | '？'))
                .count();
            let commas = b
                .text
                .chars()
                .filter(|c| matches!(c, ',' | '，' | '、' | '،'))
                .count();
            let digits = b.text.chars().filter(char::is_ascii_digit).count();
            let upper = b.text.chars().filter(|c| c.is_uppercase()).count();
            let last = b.text.chars().last().unwrap_or(' ');
            let attrs = b.attrs.join(" ");
            let own_attrs = b.attrs.first().map(String::as_str).unwrap_or("");
            let prev = |k: usize| i.checked_sub(k).map(|j| &blocks[j]);
            let next = |k: usize| blocks.get(i + k);
            let window: usize = (i.saturating_sub(2)..(i + 3).min(blocks.len()))
                .filter(|&j| j != i)
                .map(|j| chars[j])
                .sum();
            // Heuristic score of the nearest scored container.
            let mut container = 0.0;
            let mut cur = Some(b.node);
            let mut steps = 0;
            while let Some(nd) = cur {
                let g = gravity_score(doc, nd);
                if g != 0.0 || steps > 3 {
                    container = g;
                    break;
                }
                cur = doc.parent(nd);
                steps += 1;
            }
            let in_top = {
                let mut found = ctx.top_nodes.contains(&b.node);
                if !found {
                    found = doc
                        .ancestors(b.node)
                        .iter()
                        .any(|a| ctx.top_nodes.contains(a));
                }
                found
            };
            vec![
                ln1(c),
                ln1(wc),
                stats.stop_word_count as f64 / tokens as f64,
                link_density(b),
                c as f64 / wc as f64,
                marks as f64 / wc as f64,
                commas as f64 / wc as f64,
                digits as f64 / c as f64,
                upper as f64 / c as f64,
                b2f(matches!(last, '.' | '!' | '?' | '"' | '”' | '。' | '’')),
                b2f(b.tag == "p"),
                b2f(matches!(
                    b.tag.as_str(),
                    "h1" | "h2" | "h3" | "h4" | "h5" | "h6"
                )),
                b2f(b.tag == "li"),
                b2f(matches!(b.tag.as_str(), "td" | "th")),
                b2f(matches!(
                    b.tag.as_str(),
                    "div" | "section" | "article" | "main" | "body"
                )),
                b2f(matches!(b.tag.as_str(), "pre" | "blockquote")),
                (b.depth as f64 / 30.0).min(2.0),
                i as f64 / n as f64,
                b2f(POSITIVE.is_match(&attrs)) + b2f(POSITIVE.is_match(own_attrs)),
                b2f(NEGATIVE.is_match(&attrs)) + b2f(NEGATIVE.is_match(own_attrs)),
                b2f(b.in_article),
                b2f(b.in_boilerplate),
                prev(1).map_or(0.0, |p| ln1(p.text.chars().count())),
                next(1).map_or(0.0, |p| ln1(p.text.chars().count())),
                prev(1).map_or(1.0, link_density),
                next(1).map_or(1.0, link_density),
                ln1(window),
                if ctx.max_gravity > 0.0 {
                    (container / ctx.max_gravity).clamp(-1.0, 1.0)
                } else {
                    0.0
                },
                b2f(container > 0.0),
                b2f(in_top),
                c as f64 / ctx.total_chars.max(1) as f64 * 10.0,
            ]
        })
        .collect()
}

/// The trained block classifier.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BlockModel {
    pub net: Mlp,
    /// Blocks scoring at least this are article text.
    pub threshold: f64,
    /// Where the training data came from, for the record.
    #[serde(default)]
    pub trained_on: String,
    #[serde(default)]
    pub examples: usize,
    /// Second stage: decides from the first stage's scores of the block's
    /// neighbours, parent and look-alikes.
    #[serde(default)]
    pub context: Option<Mlp>,
    /// The model's text replaces the heuristic's only when the heuristic
    /// found fewer than this share of the model's words: the heuristic is
    /// more precise, the model misses less.
    #[serde(default = "default_use_ratio")]
    pub use_ratio: f64,
    /// When the heuristic text is kept, its paragraphs that are blocks
    /// scoring under this are dropped: the model's veto on boilerplate the
    /// heuristic took. 0 turns it off.
    #[serde(default)]
    pub prune_below: f64,
}

fn default_use_ratio() -> f64 {
    0.7
}

/// Labelled blocks of one page, for training.
#[derive(Debug, Clone, Default)]
pub struct PageData {
    pub features: Vec<Vec<f64>>,
    pub labels: Vec<f64>,
    /// How much each block counts (its words).
    pub weights: Vec<f64>,
    /// `(parent, tag and class)` of each block.
    pub groups: Vec<(usize, String)>,
}

impl PageBlocks {
    /// `(parent, tag and class)` of each block, to compare look-alikes.
    pub fn groups(&self) -> Vec<(usize, String)> {
        self.blocks
            .iter()
            .map(|b| {
                (
                    b.parent,
                    format!(
                        "{} {}",
                        b.tag,
                        b.attrs.first().map(String::as_str).unwrap_or("")
                    ),
                )
            })
            .collect()
    }

    pub fn words(&self) -> Vec<f64> {
        self.blocks
            .iter()
            .map(|b| b.text.split_whitespace().count() as f64)
            .collect()
    }

    /// The page as training data, labelled against the expected text.
    pub fn training_data(&self, expected: &str) -> PageData {
        PageData {
            features: self.features.clone(),
            labels: labels(&self.blocks, expected),
            weights: self.words(),
            groups: self.groups(),
        }
    }
}

/// Names of the context features added by the second stage.
pub const CONTEXT_FEATURE_NAMES: &[&str] = &[
    "s1",
    "window2_mean",
    "window5_mean",
    "window5_word_mean",
    "parent_mean",
    "lookalike_mean",
    "lookalike_count",
    "page_max",
    "selected_before",
    "selected_after",
    "region_inside",
];

/// Second stage inputs: the block's own features and summaries of the
/// first stage scores `s1` around it.
pub fn context_features(
    features: &[Vec<f64>],
    s1: &[f64],
    groups: &[(usize, String)],
    words: &[f64],
) -> Vec<Vec<f64>> {
    use std::collections::HashMap;
    let n = s1.len();
    let mut parent: HashMap<usize, (f64, f64)> = HashMap::new();
    let mut look: HashMap<&str, (f64, f64)> = HashMap::new();
    for i in 0..n {
        let e = parent.entry(groups[i].0).or_default();
        e.0 += s1[i];
        e.1 += 1.0;
        let e = look.entry(groups[i].1.as_str()).or_default();
        e.0 += s1[i];
        e.1 += 1.0;
    }
    let page_max = s1.iter().copied().fold(0.0, f64::max);
    let selected: Vec<f64> = (0..n)
        .map(|i| if s1[i] >= 0.5 { words[i].max(1.0) } else { 0.0 })
        .collect();
    let mut before = vec![0.0; n];
    let mut acc = 0.0;
    for i in 0..n {
        before[i] = acc;
        acc += selected[i];
    }
    let total = acc.max(1.0);
    let (first, last) = (
        (0..n).find(|&i| s1[i] >= 0.5),
        (0..n).rev().find(|&i| s1[i] >= 0.5),
    );
    (0..n)
        .map(|i| {
            let mean = |r: usize| {
                let lo = i.saturating_sub(r);
                let hi = (i + r + 1).min(n);
                let (s, c) = (lo..hi)
                    .filter(|&j| j != i)
                    .fold((0.0, 0.0), |(s, c), j| (s + s1[j], c + 1.0));
                if c > 0.0 { s / c } else { 0.0 }
            };
            let wmean = {
                let lo = i.saturating_sub(5);
                let hi = (i + 6).min(n);
                let (s, c) = (lo..hi)
                    .filter(|&j| j != i)
                    .fold((0.0, 0.0), |(s, c), j| (s + s1[j] * words[j], c + words[j]));
                if c > 0.0 { s / c } else { 0.0 }
            };
            let (ps, pc) = parent[&groups[i].0];
            let (ls, lc) = look[groups[i].1.as_str()];
            let others = |s: f64, c: f64| {
                if c > 1.0 {
                    (s - s1[i]) / (c - 1.0)
                } else {
                    s1[i]
                }
            };
            let inside = matches!((first, last), (Some(f), Some(l)) if i >= f && i <= l);
            let mut x = features[i].clone();
            x.extend([
                s1[i],
                mean(2),
                mean(5),
                wmean,
                others(ps, pc),
                others(ls, lc),
                (lc + 1.0).ln(),
                page_max,
                before[i] / total,
                (total - before[i] - selected[i]) / total,
                if inside { 1.0 } else { 0.0 },
            ]);
            x
        })
        .collect()
}

static SHIPPED: LazyLock<Option<Arc<BlockModel>>> = LazyLock::new(|| {
    serde_json::from_str(include_str!("../resources/model/blocks.json"))
        .ok()
        .map(Arc::new)
});

impl BlockModel {
    /// The model trained on the benchmark data that ships with the crate,
    /// if any.
    pub fn shipped() -> Option<Arc<BlockModel>> {
        SHIPPED.clone()
    }

    pub fn from_json(s: &str) -> serde_json::Result<Self> {
        serde_json::from_str(s)
    }

    pub fn to_json(&self) -> String {
        serde_json::to_string(self).unwrap_or_default()
    }

    /// Trains a model on labelled feature vectors.
    pub fn train(xs: &[Vec<f64>], ys: &[f64], opts: &TrainOptions, trained_on: &str) -> Self {
        Self::train_weighted(xs, ys, None, opts, trained_on)
    }

    /// Trains with a weight per example.
    pub fn train_weighted(
        xs: &[Vec<f64>],
        ys: &[f64],
        weights: Option<&[f64]>,
        opts: &TrainOptions,
        trained_on: &str,
    ) -> Self {
        BlockModel {
            net: Mlp::train_weighted(xs, ys, weights, opts),
            threshold: 0.5,
            trained_on: trained_on.to_string(),
            examples: xs.len(),
            context: None,
            use_ratio: default_use_ratio(),
            prune_below: 0.0,
        }
    }

    /// First stage scores of blocks.
    pub fn score(&self, xs: &[Vec<f64>]) -> Vec<f64> {
        xs.iter().map(|x| self.net.predict(x)).collect()
    }

    /// Final scores of the blocks of a page.
    pub fn score_page(&self, page: &PageBlocks) -> Vec<f64> {
        self.score_data(&page.features, &page.groups(), &page.words())
    }

    fn score_data(
        &self,
        features: &[Vec<f64>],
        groups: &[(usize, String)],
        words: &[f64],
    ) -> Vec<f64> {
        let s1 = self.score(features);
        match &self.context {
            Some(net) => context_features(features, &s1, groups, words)
                .iter()
                .map(|x| net.predict(x))
                .collect(),
            None => s1,
        }
    }

    /// Trains both stages on labelled pages. The second stage learns from
    /// first stage scores the first stage gave without having seen the
    /// page (out of fold), as it will at run time.
    pub fn fit(pages: &[PageData], opts: &TrainOptions, trained_on: &str) -> Self {
        let flat = |sel: &dyn Fn(usize) -> bool| {
            let (mut xs, mut ys, mut ws) = (Vec::new(), Vec::new(), Vec::new());
            for (i, p) in pages.iter().enumerate() {
                if !sel(i) {
                    continue;
                }
                xs.extend(p.features.iter().cloned());
                ys.extend(p.labels.iter().copied());
                ws.extend(p.weights.iter().map(|w| w.max(1.0)));
            }
            (xs, ys, ws)
        };
        let (xs, ys, ws) = flat(&|_| true);
        let net = Mlp::train_weighted(&xs, &ys, Some(&ws), opts);
        const FOLDS: usize = 3;
        let mut oof: Vec<Vec<f64>> = vec![Vec::new(); pages.len()];
        for f in 0..FOLDS {
            let (fx, fy, fw) = flat(&|i| i % FOLDS != f);
            let m = Mlp::train_weighted(&fx, &fy, Some(&fw), opts);
            for (i, p) in pages.iter().enumerate() {
                if i % FOLDS == f {
                    oof[i] = p.features.iter().map(|x| m.predict(x)).collect();
                }
            }
        }
        let (mut cx, mut cy, mut cw) = (Vec::new(), Vec::new(), Vec::new());
        for (i, p) in pages.iter().enumerate() {
            cx.extend(context_features(
                &p.features,
                &oof[i],
                &p.groups,
                &p.weights,
            ));
            cy.extend(p.labels.iter().copied());
            cw.extend(p.weights.iter().map(|w| w.max(1.0)));
        }
        let context = Mlp::train_weighted(&cx, &cy, Some(&cw), opts);
        BlockModel {
            net,
            threshold: 0.5,
            trained_on: trained_on.to_string(),
            examples: xs.len(),
            context: Some(context),
            use_ratio: default_use_ratio(),
            prune_below: 0.0,
        }
    }

    /// Goes on training both stages from this model's weights on new
    /// labelled pages (see [`Mlp::fine_tune`]).
    pub fn fine_tune(&self, pages: &[PageData], opts: &TrainOptions, trained_on: &str) -> Self {
        let (mut xs, mut ys, mut ws) = (Vec::new(), Vec::new(), Vec::new());
        for p in pages {
            xs.extend(p.features.iter().cloned());
            ys.extend(p.labels.iter().copied());
            ws.extend(p.weights.iter().map(|w| w.max(1.0)));
        }
        let net = self.net.fine_tune(&xs, &ys, Some(&ws), opts);
        let context = self.context.as_ref().map(|c| {
            let (mut cx, mut cy, mut cw) = (Vec::new(), Vec::new(), Vec::new());
            for p in pages {
                // The scores of the old first stage: it has not seen these
                // pages, as the first stage has not seen a page at run time.
                let first: Vec<f64> = p.features.iter().map(|x| self.net.predict(x)).collect();
                cx.extend(context_features(&p.features, &first, &p.groups, &p.weights));
                cy.extend(p.labels.iter().copied());
                cw.extend(p.weights.iter().map(|w| w.max(1.0)));
            }
            c.fine_tune(&cx, &cy, Some(&cw), opts)
        });
        BlockModel {
            net,
            context,
            trained_on: trained_on.to_string(),
            examples: self.examples + xs.len(),
            ..self.clone()
        }
    }

    /// Which blocks are article text: score over the threshold, with
    /// isolated gaps between selected blocks filled in and isolated short
    /// selections dropped.
    pub fn select(&self, scores: &[f64]) -> Vec<bool> {
        let t = self.threshold;
        let mut sel: Vec<bool> = scores.iter().map(|&s| s >= t).collect();
        let n = sel.len();
        for i in 1..n.saturating_sub(1) {
            if !sel[i] && sel[i - 1] && sel[i + 1] && scores[i] >= t * 0.5 {
                sel[i] = true;
            }
        }
        sel
    }
}

/// Completes a selection: the rest of a paragraph part of which was
/// selected (lines after a `<br>`), and a heading just before selected text
/// under the same parent (a section or list item heading).
/// Completes a selection the way extraction does (see [`BlockModel::extract_text`]).
pub fn complete_selection(blocks: &[Block], sel: &mut [bool]) {
    complete(blocks, sel)
}

fn complete(blocks: &[Block], sel: &mut [bool]) {
    let n = blocks.len().min(sel.len());
    let chosen: std::collections::HashSet<NodeId> =
        (0..n).filter(|&i| sel[i]).map(|i| blocks[i].node).collect();
    for i in 0..n {
        if !sel[i]
            && chosen.contains(&blocks[i].node)
            && blocks[i].link_chars * 2 < blocks[i].text.len()
        {
            sel[i] = true;
        }
    }
    for i in 0..n.saturating_sub(1) {
        let b = &blocks[i];
        let heading = matches!(b.tag.as_str(), "h2" | "h3" | "h4" | "h5" | "h6");
        if heading
            && !sel[i]
            && sel[i + 1]
            && blocks[i + 1].parent == b.parent
            && b.link_chars * 2 < b.text.len()
        {
            sel[i] = true;
        }
    }
}

/// The blocks of a page and their features.
pub struct PageBlocks {
    pub blocks: Vec<Block>,
    pub features: Vec<Vec<f64>>,
}

impl PageBlocks {
    /// Segments `doc` (already scored by the body extractor, whose top
    /// node is `top`) and computes the block features.
    /// `heuristic` is the text the heuristic extractor gave and `title`
    /// the article title.
    pub fn new(
        doc: &Document,
        top: Option<NodeId>,
        sw: &StopWords,
        heuristic: &str,
        title: &str,
    ) -> Self {
        let root = doc.body().unwrap_or(doc.root());
        let blocks = segment(doc, root);
        let ctx = page_context(doc, &blocks, top);
        let mut features = features(doc, &blocks, sw, &ctx);
        add_reference_features(&blocks, &mut features, heuristic, title);
        PageBlocks { blocks, features }
    }
}

impl BlockModel {
    /// The article text: the selected blocks, one paragraph each.
    /// Chooses between the heuristic text and the model's, see
    /// [`BlockModel::use_ratio`]. `None` keeps the heuristic text.
    pub fn choose(&self, heuristic: &str, model: &str) -> Option<String> {
        let words = |t: &str| t.split_whitespace().count() as f64;
        (!model.is_empty() && words(heuristic) < self.use_ratio * words(model))
            .then(|| model.to_string())
    }

    pub fn extract_text(&self, page: &PageBlocks) -> String {
        self.extract_scored(page).0
    }

    /// The article text and every block's score.
    pub fn extract_scored(&self, page: &PageBlocks) -> (String, Vec<f64>) {
        let scores = self.score_page(page);
        let mut sel = self.select(&scores);
        complete(&page.blocks, &mut sel);
        let parts: Vec<&str> = page
            .blocks
            .iter()
            .zip(&sel)
            .filter(|(_, s)| **s)
            .map(|(b, _)| b.text.as_str())
            .collect();
        (parts.join("\n\n"), scores)
    }

    /// The heuristic text without its paragraphs that are blocks the model
    /// scores under [`BlockModel::prune_below`]; `None` if none is dropped
    /// or nothing would be left.
    pub fn prune(&self, heuristic: &str, page: &PageBlocks, scores: &[f64]) -> Option<String> {
        if self.prune_below <= 0.0 {
            return None;
        }
        let mut score_of: HashMap<String, f64> = HashMap::new();
        for (b, &s) in page.blocks.iter().zip(scores) {
            let k = norm_words(&b.text).join(" ");
            if !k.is_empty() {
                let e = score_of.entry(k).or_insert(s);
                *e = e.max(s);
            }
        }
        let paras: Vec<&str> = heuristic
            .split('\n')
            .filter(|p| !p.trim().is_empty())
            .collect();
        let kept: Vec<&str> = paras
            .iter()
            .copied()
            .filter(|p| {
                score_of
                    .get(&norm_words(p).join(" "))
                    .is_none_or(|&s| s >= self.prune_below)
            })
            .collect();
        (kept.len() < paras.len() && !kept.is_empty()).then(|| kept.join("\n\n"))
    }
}

/// Normalised words of a text, for labelling.
fn norm_words(s: &str) -> Vec<String> {
    static W: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\w+").unwrap());
    W.find_iter(&s.to_lowercase())
        .map(|m| m.as_str().to_string())
        .collect()
}

/// Labels for training: the share of each block's word 3-grams (words for
/// short blocks) found in the article text.
pub fn labels(blocks: &[Block], article_text: &str) -> Vec<f64> {
    let truth = norm_words(article_text);
    let tri: HashSet<(String, String, String)> = truth
        .windows(3)
        .map(|w| (w[0].clone(), w[1].clone(), w[2].clone()))
        .collect();
    let uni: HashSet<&String> = truth.iter().collect();
    blocks
        .iter()
        .map(|b| {
            let w = norm_words(&b.text);
            if w.is_empty() {
                return 0.0;
            }
            if w.len() < 4 {
                // Short blocks: all words present and next to each other.
                let joined = w.join(" ");
                let t = truth.join(" ");
                return if w.iter().all(|x| uni.contains(x)) && t.contains(&joined) {
                    1.0
                } else {
                    0.0
                };
            }
            let grams: Vec<(String, String, String)> = w
                .windows(3)
                .map(|x| (x[0].clone(), x[1].clone(), x[2].clone()))
                .collect();
            let hit = grams.iter().filter(|g| tri.contains(*g)).count();
            if hit as f64 / grams.len() as f64 >= 0.5 {
                1.0
            } else {
                0.0
            }
        })
        .collect()
}

/// The heuristic top node and companion elements of a scored page.
pub fn top_node_set(doc: &Document, top: Option<NodeId>) -> HashSet<NodeId> {
    let mut set = HashSet::new();
    let Some(t) = top else {
        return set;
    };
    set.insert(t);
    let level = doc.level(t);
    let base = gravity_score(doc, t);
    for n in doc.nodes_at_level(doc.root_element(), level) {
        if doc.tag(n) == doc.tag(t) && gravity_score(doc, n) > base * 0.3 {
            set.insert(n);
        }
    }
    set
}

/// Page context from a document scored by the body extractor.
pub fn page_context(doc: &Document, blocks: &[Block], top: Option<NodeId>) -> PageContext {
    let max_gravity = doc
        .descendant_elements(doc.root())
        .into_iter()
        .map(|n| gravity_score(doc, n))
        .fold(0.0, f64::max);
    PageContext {
        max_gravity,
        total_chars: blocks.iter().map(|b| b.text.chars().count()).sum(),
        top_nodes: top_node_set(doc, top),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn segments() {
        let doc = Document::parse(
            r#"<body><div class="nav"><a href="/">Home</a> <a href="/w">World</a></div>
            <article><h1>Title here</h1><p>First <b>bold</b> para.</p><p>Second<br>line</p></article>
            <script>x</script><footer>Copyright</footer></body>"#,
        );
        let blocks = segment(&doc, doc.root());
        let texts: Vec<&str> = blocks.iter().map(|b| b.text.as_str()).collect();
        assert_eq!(
            texts,
            vec![
                "Home World",
                "Title here",
                "First bold para.",
                "Second",
                "line",
                "Copyright"
            ]
        );
        assert_eq!(blocks[0].link_chars, 9);
        assert!(blocks[2].in_article);
        assert!(blocks[5].in_boilerplate);
        assert_eq!(blocks[2].tag, "p");
    }

    #[test]
    fn labels_and_features() {
        let doc = Document::parse(
            "<body><p>The storm passed over the city on Tuesday night.</p><p>Share this on social media now</p><h2>Big storm</h2></body>",
        );
        let blocks = segment(&doc, doc.root());
        let y = labels(
            &blocks,
            "Big storm. The storm passed over the city on Tuesday night.",
        );
        assert_eq!(y, vec![1.0, 0.0, 1.0]);
        let sw = StopWords::new("en").unwrap();
        let ctx = page_context(&doc, &blocks, None);
        let x = features(&doc, &blocks, &sw, &ctx);
        assert_eq!(x.len(), 3);
        assert_eq!(x[0].len() + 6, FEATURE_NAMES.len());
        let p = PageBlocks::new(
            &doc,
            None,
            &sw,
            "The storm passed over the city on Tuesday night.",
            "Big storm",
        );
        assert_eq!(p.features[0].len(), FEATURE_NAMES.len());
        assert_eq!(p.features[0][31], 1.0);
        assert!(p.features[2][34] > 0.9);
        assert!(x.iter().flatten().all(|v| v.is_finite()));
    }

    #[test]
    fn selection_takes_whole_paragraphs_and_their_headings() {
        let b = |node, parent, tag: &str, text: &str, links| Block {
            node,
            text: text.into(),
            link_chars: links,
            tag: tag.into(),
            depth: 3,
            attrs: vec![],
            in_article: false,
            in_boilerplate: false,
            parent,
        };
        let blocks = vec![
            b(1, 0, "h2", "1. Eagle Ridge Loop", 0),
            b(2, 0, "p", "The climb is steep for the first hour.", 0),
            b(2, 0, "p", "Distance: 11 kilometres", 0),
            b(3, 9, "h2", "You might also like", 0),
            b(4, 8, "p", "Unrelated text under another parent.", 0),
            b(5, 7, "h2", "Linked heading", 14),
            b(6, 7, "p", "More text of the article here.", 0),
        ];
        let mut sel = vec![false, true, false, false, true, false, true];
        complete(&blocks, &mut sel);
        assert_eq!(sel, vec![true, true, true, false, true, false, true]);
    }

    #[test]
    fn selection_fills_gaps() {
        let m = BlockModel {
            net: Mlp::new(1, 1, 1),
            threshold: 0.5,
            trained_on: String::new(),
            examples: 0,
            context: None,
            use_ratio: default_use_ratio(),
            prune_below: 0.0,
        };
        assert_eq!(
            m.select(&[0.9, 0.3, 0.8, 0.1]),
            vec![true, true, true, false]
        );
        assert_eq!(m.select(&[0.9, 0.1, 0.8]), vec![true, false, true]);
        let back = BlockModel::from_json(&m.to_json()).unwrap();
        assert_eq!(back, m);
    }
}

/// Training data: block features with labels.
#[derive(Debug, Clone, Default)]
pub struct Examples {
    pub xs: Vec<Vec<f64>>,
    pub ys: Vec<f64>,
    /// Index of the page each example comes from.
    pub page: Vec<usize>,
    /// Words in each block: how much it counts in the scores.
    pub words: Vec<f64>,
}

struct Capture(std::sync::Mutex<Option<PageBlocks>>);

impl crate::pipeline::Extractor for Capture {
    fn name(&self) -> &str {
        "body_model"
    }
    fn extract(&self, a: &mut crate::Article, s: &mut crate::ParseState) -> crate::Result<()> {
        let sw = StopWords::new(a.config.language())?;
        *self.0.lock().unwrap() = Some(PageBlocks::new(&s.doc, s.top_node, &sw, &a.text, &a.title));
        Ok(())
    }
}

/// The blocks of a page as the `body_model` pipeline step sees them.
pub fn page_blocks(url: &str, html: &str, config: &crate::Config) -> Option<PageBlocks> {
    let mut config = config.clone();
    config.fetch_images = false;
    config.profiles = crate::Profiles::disabled();
    let cap = Arc::new(Capture(std::sync::Mutex::new(None)));
    let mut pipeline = crate::Pipeline::default();
    pipeline.replace("body_model", cap.clone());
    let mut a = crate::Article::with_config(url, config).ok()?;
    a.set_pipeline(Arc::new(pipeline));
    a.download_html(html);
    a.parse().ok()?;
    cap.0.lock().unwrap().take()
}

/// Labelled examples from pages with known article text: `(url, html,
/// expected text)`.
pub fn examples(pages: &[(String, String, String)], config: &crate::Config) -> Examples {
    use rayon::prelude::*;
    #[allow(clippy::type_complexity)]
    let per: Vec<(Vec<Vec<f64>>, Vec<f64>, Vec<f64>)> = pages
        .par_iter()
        .map(|(url, html, text)| match page_blocks(url, html, config) {
            Some(p) => {
                let y = labels(&p.blocks, text);
                let w = p
                    .blocks
                    .iter()
                    .map(|b| b.text.split_whitespace().count() as f64)
                    .collect();
                (p.features, y, w)
            }
            None => (Vec::new(), Vec::new(), Vec::new()),
        })
        .collect();
    let mut ex = Examples::default();
    for (i, (xs, ys, ws)) in per.into_iter().enumerate() {
        ex.page.extend(std::iter::repeat_n(i, xs.len()));
        ex.xs.extend(xs);
        ex.ys.extend(ys);
        ex.words.extend(ws);
    }
    ex
}
