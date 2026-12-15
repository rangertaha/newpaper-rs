//! A small CSS selector engine for [`Document`], enough for the selectors
//! people write by hand: `tag`, `#id`, `.class`, `[attr]`, `[attr=v]`,
//! `[attr~=v]`, `[attr*=v]`, `[attr^=v]`, `[attr$=v]`, `*`, descendant and
//! `>` child combinators, and `,` lists. It also makes selectors for
//! elements ([`signature`]) so feedback can be turned into rules.

use crate::dom::{Document, NodeId};

#[derive(Debug, Clone, PartialEq)]
enum AttrOp {
    Exists,
    Eq(String),
    Word(String),
    Contains(String),
    Prefix(String),
    Suffix(String),
}

#[derive(Debug, Clone, Default, PartialEq)]
struct Compound {
    tag: Option<String>,
    id: Option<String>,
    classes: Vec<String>,
    attrs: Vec<(String, AttrOp)>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Combinator {
    Descendant,
    Child,
}

/// A parsed selector list.
#[derive(Debug, Clone, PartialEq)]
pub struct Selector {
    /// Each alternative: compounds from left to right, with the combinator
    /// before each one (the first one's is unused).
    alternatives: Vec<Vec<(Combinator, Compound)>>,
}

fn is_ident(c: char) -> bool {
    c.is_alphanumeric() || c == '-' || c == '_'
}

fn parse_compound(s: &[char], i: &mut usize) -> Result<Compound, String> {
    let mut c = Compound::default();
    let ident = |s: &[char], i: &mut usize| -> String {
        let start = *i;
        while *i < s.len() && (is_ident(s[*i]) || s[*i] == '\\') {
            *i += 1;
        }
        s[start..*i].iter().collect()
    };
    if *i < s.len() && s[*i] == '*' {
        *i += 1;
    } else if *i < s.len() && is_ident(s[*i]) {
        c.tag = Some(ident(s, i).to_ascii_lowercase());
    }
    while *i < s.len() {
        match s[*i] {
            '#' => {
                *i += 1;
                c.id = Some(ident(s, i));
            }
            '.' => {
                *i += 1;
                c.classes.push(ident(s, i));
            }
            '[' => {
                *i += 1;
                let name = ident(s, i).to_ascii_lowercase();
                let mut op = String::new();
                while *i < s.len() && "~*^$=|".contains(s[*i]) {
                    op.push(s[*i]);
                    *i += 1;
                }
                let mut val = String::new();
                if !op.is_empty() {
                    if *i < s.len() && (s[*i] == '"' || s[*i] == '\'') {
                        let q = s[*i];
                        *i += 1;
                        while *i < s.len() && s[*i] != q {
                            val.push(s[*i]);
                            *i += 1;
                        }
                        *i += 1;
                    } else {
                        while *i < s.len() && s[*i] != ']' {
                            val.push(s[*i]);
                            *i += 1;
                        }
                        val = val.trim().to_string();
                    }
                }
                if *i >= s.len() || s[*i] != ']' {
                    return Err("unclosed [".into());
                }
                *i += 1;
                let op = match op.as_str() {
                    "" => AttrOp::Exists,
                    "=" => AttrOp::Eq(val),
                    "~=" => AttrOp::Word(val),
                    "*=" => AttrOp::Contains(val),
                    "^=" => AttrOp::Prefix(val),
                    "$=" => AttrOp::Suffix(val),
                    o => return Err(format!("unsupported operator {o}")),
                };
                c.attrs.push((name, op));
            }
            _ => break,
        }
    }
    Ok(c)
}

impl Selector {
    /// Parses a selector list.
    pub fn parse(input: &str) -> Result<Self, String> {
        let mut alternatives = Vec::new();
        for alt in input.split(',') {
            let s: Vec<char> = alt.trim().chars().collect();
            if s.is_empty() {
                return Err("empty selector".into());
            }
            let mut i = 0;
            let mut parts = Vec::new();
            let mut comb = Combinator::Descendant;
            while i < s.len() {
                let start = i;
                let c = parse_compound(&s, &mut i)?;
                if i == start {
                    return Err(format!("unexpected {:?} in {alt:?}", s[i]));
                }
                parts.push((comb, c));
                let mut saw_space = false;
                while i < s.len() && s[i].is_whitespace() {
                    i += 1;
                    saw_space = true;
                }
                comb = Combinator::Descendant;
                if i < s.len() && s[i] == '>' {
                    comb = Combinator::Child;
                    i += 1;
                    while i < s.len() && s[i].is_whitespace() {
                        i += 1;
                    }
                } else if !saw_space && i < s.len() {
                    return Err(format!("unexpected {:?} in {alt:?}", s[i]));
                }
            }
            alternatives.push(parts);
        }
        Ok(Selector { alternatives })
    }

    fn compound_matches(doc: &Document, n: NodeId, c: &Compound) -> bool {
        if !doc.is_element(n) {
            return false;
        }
        if c.tag.as_ref().is_some_and(|t| doc.tag(n) != t) {
            return false;
        }
        if c.id
            .as_ref()
            .is_some_and(|id| doc.attr(n, "id") != Some(id.as_str()))
        {
            return false;
        }
        let class = doc.attr(n, "class").unwrap_or("");
        if !c
            .classes
            .iter()
            .all(|k| class.split_whitespace().any(|x| x == k))
        {
            return false;
        }
        c.attrs.iter().all(|(name, op)| {
            let Some(v) = doc.attr(n, name) else {
                return false;
            };
            match op {
                AttrOp::Exists => true,
                AttrOp::Eq(w) => v == w,
                AttrOp::Word(w) => v.split_whitespace().any(|x| x == w),
                AttrOp::Contains(w) => v.contains(w.as_str()),
                AttrOp::Prefix(w) => v.starts_with(w.as_str()),
                AttrOp::Suffix(w) => v.ends_with(w.as_str()),
            }
        })
    }

    fn matches_from(doc: &Document, n: NodeId, parts: &[(Combinator, Compound)]) -> bool {
        let Some(((comb, last), rest)) = parts.split_last() else {
            return true;
        };
        if !Self::compound_matches(doc, n, last) {
            return false;
        }
        if rest.is_empty() {
            return true;
        }
        match comb {
            Combinator::Child => doc
                .parent(n)
                .is_some_and(|p| Self::matches_from(doc, p, rest)),
            Combinator::Descendant => doc
                .ancestors(n)
                .into_iter()
                .any(|a| Self::matches_from(doc, a, rest)),
        }
    }

    /// True if element `n` matches.
    pub fn matches(&self, doc: &Document, n: NodeId) -> bool {
        self.alternatives
            .iter()
            .any(|a| Self::matches_from(doc, n, a))
    }

    /// Matching elements below `root`, in document order.
    pub fn select(&self, doc: &Document, root: NodeId) -> Vec<NodeId> {
        doc.descendants(root)
            .filter(|&n| self.matches(doc, n))
            .collect()
    }

    /// The first matching element below `root`.
    pub fn first(&self, doc: &Document, root: NodeId) -> Option<NodeId> {
        doc.descendants(root).find(|&n| self.matches(doc, n))
    }
}

/// Parses `sel` and returns the matches below `root`; an invalid selector
/// matches nothing.
pub fn select(doc: &Document, root: NodeId, sel: &str) -> Vec<NodeId> {
    Selector::parse(sel)
        .map(|s| s.select(doc, root))
        .unwrap_or_default()
}

fn plain(s: &str) -> bool {
    !s.is_empty()
        && !s.starts_with(|c: char| c.is_ascii_digit())
        && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        // Generated names (with long digit runs) differ between pages.
        && s.chars().filter(char::is_ascii_digit).count() < 4
}

fn compound_for(doc: &Document, n: NodeId) -> String {
    let tag = doc.tag(n);
    if let Some(id) = doc.attr(n, "id").filter(|i| plain(i)) {
        return format!("{tag}#{id}");
    }
    for attr in ["itemprop", "role"] {
        if let Some(v) = doc.attr(n, attr).filter(|v| plain(v)) {
            return format!("{tag}[{attr}=\"{v}\"]");
        }
    }
    let classes: Vec<&str> = doc
        .attr(n, "class")
        .unwrap_or("")
        .split_whitespace()
        .filter(|c| plain(c))
        .take(2)
        .collect();
    if classes.is_empty() {
        tag.to_string()
    } else {
        format!("{tag}.{}", classes.join("."))
    }
}

/// A short selector for element `n`: its id, `itemprop`, `role` or classes,
/// prefixed with ancestors until it matches only `n` (at most four steps).
pub fn signature(doc: &Document, n: NodeId) -> String {
    let mut sel = compound_for(doc, n);
    let mut cur = n;
    for _ in 0..4 {
        if let Ok(s) = Selector::parse(&sel)
            && s.select(doc, doc.root()).len() <= 1
        {
            break;
        }
        match doc.parent(cur).filter(|&p| doc.is_element(p)) {
            Some(p) => {
                sel = format!("{} > {sel}", compound_for(doc, p));
                cur = p;
            }
            None => break,
        }
    }
    sel
}

#[cfg(test)]
mod tests {
    use super::*;

    fn doc() -> Document {
        Document::parse(
            r#"<div id="main" class="a b"><p class="x">1</p><section><p data-k="v w">2</p></section></div>
               <span itemprop="author">Ann</span><a href="https://x.com/p">l</a>"#,
        )
    }

    fn texts(d: &Document, sel: &str) -> Vec<String> {
        select(d, d.root(), sel)
            .into_iter()
            .map(|n| d.text(n))
            .collect()
    }

    #[test]
    fn selects() {
        let d = doc();
        assert_eq!(texts(&d, "p"), vec!["1", "2"]);
        assert_eq!(texts(&d, "div#main > p"), vec!["1"]);
        assert_eq!(texts(&d, "#main p"), vec!["1", "2"]);
        assert_eq!(texts(&d, ".a.b > .x"), vec!["1"]);
        assert_eq!(texts(&d, "[data-k~=w]"), vec!["2"]);
        assert_eq!(
            texts(&d, "[itemprop='author'], a[href^=https]"),
            vec!["Ann", "l"]
        );
        assert_eq!(texts(&d, "a[href$=\"/p\"]"), vec!["l"]);
        assert_eq!(texts(&d, "*[data-k*=v]"), vec!["2"]);
        assert!(Selector::parse("p[").is_err());
        assert!(Selector::parse("p!").is_err());
        assert!(select(&d, d.root(), "!!").is_empty());
    }

    #[test]
    fn signatures() {
        let d = doc();
        let ps = d.find_all(d.root(), "p");
        assert_eq!(signature(&d, ps[0]), "p.x");
        assert_eq!(signature(&d, ps[1]), "section > p");
        let span = d.find_all(d.root(), "span")[0];
        assert_eq!(signature(&d, span), "span[itemprop=\"author\"]");
        let div = d.find_all(d.root(), "div")[0];
        assert_eq!(signature(&d, div), "div#main");
        for n in [ps[0], ps[1], span, div] {
            assert_eq!(select(&d, d.root(), &signature(&d, n)), vec![n]);
        }
    }
}
