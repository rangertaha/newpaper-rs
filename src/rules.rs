//! Extraction and URL rules, stored once and shared by scope.
//!
//! A rule is an expression (a CSS selector, an XPath, a regex, or a URL
//! pattern) for one field. It is bound to a scope:
//!
//! - `global`: holds on most sites (`og:title`, JSON-LD dates);
//! - `cms:<family>`: one publishing platform or template (WordPress,
//!   BLOX, Arc XP, Drupal, ...), whose sites share their markup;
//! - `site:<domain>`: an override, only where a site needs its own.
//!
//! A page uses its site's rules first, then its family's, then the global
//! ones. A rule that wins on enough sites of one family is promoted to the
//! family and the site copies go; the same from families to global. A new
//! site of a known family has working rules from its first page.
//!
//! The table matches the Go port's (`rules`).

use std::collections::{BTreeMap, HashMap};

/// The fields rules extract.
pub const FIELDS: &[&str] = &["title", "authors", "published", "body", "links"];
/// The kinds of rule.
pub const KINDS: &[&str] = &["css", "xpath", "regex", "url"];

/// Sites of a family one rule must win on before it is the family's.
pub const PROMOTE_SITES: usize = 3;
/// Families one rule must win on before it is global.
pub const PROMOTE_FAMILIES: usize = 3;
/// The held-out score a rule needs to be used at all.
pub const MIN_SCORE: f64 = 0.8;
/// The score and pages a rule needs for extraction to go straight to its
/// element, skipping the general extractor.
pub const FAST_SCORE: f64 = 0.9;
pub const FAST_PAGES: i64 = 10;
/// Valid articles of a site before its rules are learned.
pub const LEARN_PAGES: u64 = 10;

/// A stored rule.
#[derive(Clone, Debug, PartialEq)]
pub struct Rule {
    pub id: i64,
    pub scope: String,
    pub field: String,
    pub kind: String,
    pub pattern: String,
    pub version: i64,
    /// Held-out F1 on the scope's pages.
    pub score: f64,
    /// Pages the score was measured on.
    pub pages: i64,
}

/// Whether a selector names its element well enough to be a rule: the
/// element itself (its last step) has a class, an id or an attribute. A
/// bare `div` held the text of 253 of 1,035 sites' articles in one run,
/// and as a rule would match a page's first `div`.
pub fn specific(pattern: &str) -> bool {
    let last = pattern.rsplit('>').next().unwrap_or(pattern).trim();
    let last = last.rsplit(' ').next().unwrap_or(last);
    last.contains(['.', '#', '['])
}

/// Class tokens of an element's step, e.g. `div.a.b` gives `a`, `b`.
fn classes(step: &str) -> Vec<&str> {
    let base = step.split('[').next().unwrap_or(step);
    base.split('.').skip(1).filter(|c| !c.is_empty()).collect()
}

/// A class a build tool made unique with a hash (`StoryText_storyText__C3hWI`):
/// its stable prefix (`StoryText_storyText__`).
fn hashed_prefix(class: &str) -> Option<&str> {
    let (stem, hash) = class.rsplit_once("__")?;
    let looks_hashed = hash.len() >= 4
        && hash.len() <= 10
        && hash
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        && hash
            .chars()
            .any(|c| c.is_ascii_uppercase() || c.is_ascii_digit());
    (looks_hashed && !stem.is_empty()).then(|| &class[..stem.len() + 2])
}

/// The shortest form of a selector that still names its element:
///
/// - ancestors go when the element's own step is [`specific`];
/// - a class many sites share (`entry-content`) stands for the element's
///   other classes (`div.entry-content.clearfix` is `div.entry-content`);
/// - a hashed build class becomes a match on its stable prefix
///   (`[class*="StoryText_storyText__"]`), which survives the site's next
///   build and matches other sites of the same code;
/// - a class given twice is given once.
pub fn compress(pattern: &str, shared: &std::collections::HashSet<String>) -> String {
    let steps: Vec<&str> = pattern.split('>').map(str::trim).collect();
    let last = steps.last().copied().unwrap_or(pattern);
    let own = compress_step(last, shared);
    if specific(&own) {
        own
    } else {
        // A bare element: its ancestors are what names it.
        let mut v: Vec<String> = steps[..steps.len().saturating_sub(1)]
            .iter()
            .map(|s| compress_step(s, shared))
            .collect();
        v.push(own);
        v.join(" > ")
    }
}

/// One step of a selector, compressed: see [`compress`].
fn compress_step(step: &str, shared: &std::collections::HashSet<String>) -> String {
    let tag: String = step
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric())
        .collect();
    let attrs: String = step
        .find('[')
        .map(|i| step[i..].to_string())
        .unwrap_or_default();
    let id = step
        .split(['.', '['])
        .next()
        .and_then(|b| b.split_once('#'))
        .map(|(_, id)| id.to_string());
    let mut cls: Vec<&str> = Vec::new();
    for c in classes(step) {
        let c = c.split('#').next().unwrap_or(c);
        if !cls.contains(&c) {
            cls.push(c);
        }
    }
    let mut own = tag;
    if let Some(id) = &id {
        own.push('#');
        own.push_str(id);
    }
    if let Some(s) = cls.iter().find(|c| shared.contains(**c)) {
        own.push('.');
        own.push_str(s);
    } else {
        for c in &cls {
            match hashed_prefix(c) {
                Some(p) => own.push_str(&format!("[class*=\"{p}\"]")),
                None => {
                    own.push('.');
                    own.push_str(c);
                }
            }
        }
    }
    own.push_str(&attrs);
    own
}

/// Class tokens of the element's step shared by rules of at least
/// [`PROMOTE_SITES`] sites: the ones [`compress`] keeps alone.
pub fn shared_classes(rules: &[Rule]) -> std::collections::HashSet<String> {
    let mut sites: HashMap<&str, std::collections::HashSet<&str>> = HashMap::new();
    for r in rules {
        let last = r.pattern.rsplit('>').next().unwrap_or(&r.pattern).trim();
        for c in classes(last) {
            if hashed_prefix(c).is_none() {
                sites.entry(c).or_default().insert(r.scope.as_str());
            }
        }
    }
    sites
        .into_iter()
        .filter(|(_, s)| s.len() >= PROMOTE_SITES)
        .map(|(c, _)| c.to_string())
        .collect()
}

/// The changes that compress the stored rules: each rewritten to its
/// [`compress`]ed form, and those that become the same in one scope merged
/// (their pages summed, their scores weighed by pages).
pub fn compressions(rules: &[Rule]) -> Vec<Change> {
    let shared = shared_classes(rules);
    let mut groups: BTreeMap<(String, String, String, String), Vec<&Rule>> = BTreeMap::new();
    for r in rules.iter().filter(|r| r.kind == "css") {
        let p = compress(&r.pattern, &shared);
        groups
            .entry((r.scope.clone(), r.field.clone(), r.kind.clone(), p))
            .or_default()
            .push(r);
    }
    let mut out = Vec::new();
    for ((scope, field, kind, pattern), members) in groups {
        if members.len() == 1 && members[0].pattern == pattern {
            continue;
        }
        let mut c = promote(&scope, &(field, kind, pattern.clone()), &members);
        if let Change::Promote { score, .. } = &mut c {
            // A merged rule is as good as its parts.
            *score = score.min(1.0);
        }
        out.push(c);
        out.extend(
            members
                .iter()
                .filter(|r| r.pattern != pattern)
                .map(|r| Change::Remove(r.id)),
        );
    }
    out
}

/// The scope of a site's own rules.
pub fn site_scope(domain: &str) -> String {
    format!("site:{domain}")
}

/// The scope of a family's rules.
pub fn family_scope(family: &str) -> String {
    format!("cms:{family}")
}

/// Signs of a publishing platform in a page, most specific first: the
/// family, and a fragment of the HTML that names it.
const SIGNS: &[(&str, &str)] = &[
    ("blox", "bloximages"),
    ("blox", "townnews"),
    ("arc", "arc-cdn"),
    ("arc", "/pf/resources/"),
    ("arc", "fusion-metadata"),
    ("brightspot", "brightspotcdn"),
    ("ghost", "content=\"ghost "),
    ("substack", "substackcdn"),
    ("drupal", "content=\"drupal"),
    ("drupal", "/sites/default/files/"),
    ("joomla", "content=\"joomla"),
    ("wordpress", "content=\"wordpress"),
    ("wordpress", "/wp-content/"),
    ("wordpress", "/wp-includes/"),
    ("squarespace", "squarespace"),
    ("wix", "wixstatic"),
];

/// The platform a page was published with, if it shows: from the
/// generator meta tag and the paths of its assets. Only the head and the
/// start of the body are read.
pub fn family_of(html: &str) -> Option<&'static str> {
    let mut end = html.len().min(64 * 1024);
    while !html.is_char_boundary(end) {
        end -= 1;
    }
    let head = html[..end].to_ascii_lowercase();
    SIGNS
        .iter()
        .find(|(_, sign)| head.contains(sign))
        .map(|(family, _)| *family)
}

/// The rules a page of `domain` (of `family`, if known) uses for each
/// field and kind: its site's if it has one, else its family's, else the
/// global one; the best scored at each level.
pub fn effective(rules: &[Rule], domain: &str, family: Option<&str>) -> Vec<Rule> {
    let site = site_scope(domain);
    let fam = family.map(family_scope);
    let level = |r: &Rule| -> Option<u8> {
        if r.scope == site {
            Some(0)
        } else if fam.as_deref() == Some(r.scope.as_str()) {
            Some(1)
        } else if r.scope == "global" {
            Some(2)
        } else {
            None
        }
    };
    let mut best: BTreeMap<(String, String), (u8, &Rule)> = BTreeMap::new();
    for r in rules.iter().filter(|r| r.score >= MIN_SCORE) {
        let Some(l) = level(r) else { continue };
        let k = (r.field.clone(), r.kind.clone());
        let better = match best.get(&k) {
            None => true,
            Some((bl, b)) => l < *bl || (l == *bl && r.score > b.score),
        };
        if better {
            best.insert(k, (l, r));
        }
    }
    best.into_values().map(|(_, r)| r.clone()).collect()
}

/// A change to the stored rules that a promotion makes.
#[derive(Clone, Debug, PartialEq)]
pub enum Change {
    /// Store the expression at a wider scope, with the mean score of the
    /// copies it replaces and their pages.
    Promote {
        scope: String,
        field: String,
        kind: String,
        pattern: String,
        score: f64,
        pages: i64,
    },
    /// Drop a copy the promoted rule now covers.
    Remove(i64),
}

/// The promotions the stored rules call for: the same expression winning
/// on [`PROMOTE_SITES`] sites of one family becomes the family's rule, and
/// on [`PROMOTE_FAMILIES`] families a global one. `family` maps a site's
/// domain to its family.
pub fn promotions(rules: &[Rule], family: &HashMap<String, String>) -> Vec<Change> {
    let mut out = Vec::new();
    let key = |r: &Rule| (r.field.clone(), r.kind.clone(), r.pattern.clone());
    // Sites to families.
    let mut by_family: BTreeMap<(String, RuleKey), Vec<&Rule>> = BTreeMap::new();
    for r in rules
        .iter()
        .filter(|r| r.score >= MIN_SCORE && specific(&r.pattern))
    {
        if let Some(domain) = r.scope.strip_prefix("site:")
            && let Some(f) = family.get(domain)
        {
            by_family.entry((f.clone(), key(r))).or_default().push(r);
        }
    }
    for ((f, k), copies) in by_family {
        if copies.len() < PROMOTE_SITES {
            continue;
        }
        let scope = family_scope(&f);
        if !rules.iter().any(|r| r.scope == scope && key(r) == k) {
            out.push(promote(&scope, &k, &copies));
        }
        out.extend(copies.iter().map(|r| Change::Remove(r.id)));
    }
    // Families to global: the stored family rules and the ones just made.
    let mut families: BTreeMap<RuleKey, Vec<Rule>> = BTreeMap::new();
    for r in rules
        .iter()
        .filter(|r| r.score >= MIN_SCORE && r.scope.starts_with("cms:"))
    {
        families.entry(key(r)).or_default().push(r.clone());
    }
    for c in &out {
        if let Change::Promote {
            scope,
            field,
            kind,
            pattern,
            score,
            pages,
        } = c
        {
            families
                .entry((field.clone(), kind.clone(), pattern.clone()))
                .or_default()
                .push(Rule {
                    id: 0,
                    scope: scope.clone(),
                    field: field.clone(),
                    kind: kind.clone(),
                    pattern: pattern.clone(),
                    version: 1,
                    score: *score,
                    pages: *pages,
                });
        }
    }
    for (k, copies) in families {
        let mut scopes: Vec<&str> = copies.iter().map(|r| r.scope.as_str()).collect();
        scopes.sort_unstable();
        scopes.dedup();
        if scopes.len() < PROMOTE_FAMILIES
            || rules.iter().any(|r| r.scope == "global" && key(r) == k)
        {
            continue;
        }
        let refs: Vec<&Rule> = copies.iter().collect();
        out.push(promote("global", &k, &refs));
        // Stored family copies go; ones made in this pass are not stored.
        out.retain(|c| {
            !matches!(c, Change::Promote { scope, field, kind, pattern, .. }
                if scope.starts_with("cms:") && (field, kind, pattern) == (&k.0, &k.1, &k.2))
        });
        out.extend(
            copies
                .iter()
                .filter(|r| r.id > 0)
                .map(|r| Change::Remove(r.id)),
        );
    }
    out
}

/// A rule's field, kind and expression: what copies of it share.
type RuleKey = (String, String, String);

fn promote(scope: &str, k: &RuleKey, copies: &[&Rule]) -> Change {
    let pages: i64 = copies.iter().map(|r| r.pages).sum();
    // The copies' scores, weighed by their pages.
    let score = if pages > 0 {
        copies.iter().map(|r| r.score * r.pages as f64).sum::<f64>() / pages as f64
    } else {
        copies.iter().map(|r| r.score).sum::<f64>() / copies.len() as f64
    };
    Change::Promote {
        scope: scope.to_string(),
        field: k.0.clone(),
        kind: k.1.clone(),
        pattern: k.2.clone(),
        score,
        pages,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rule(id: i64, scope: &str, field: &str, pattern: &str, score: f64) -> Rule {
        Rule {
            id,
            scope: scope.into(),
            field: field.into(),
            kind: "css".into(),
            pattern: pattern.into(),
            version: 1,
            score,
            pages: 10,
        }
    }

    #[test]
    fn selectors_compress_to_what_names_the_element() {
        let shared: std::collections::HashSet<String> = ["entry-content".to_string()].into();
        let c = |p: &str| compress(p, &shared);
        assert_eq!(c("div.entry-content.clearfix"), "div.entry-content");
        assert_eq!(
            c("div.entry-content.wp-block-post-content"),
            "div.entry-content"
        );
        assert_eq!(
            c("div.td_block_wrap.tdb_single_content > div.tdb-block-inner.td-fix-index"),
            "div.tdb-block-inner.td-fix-index"
        );
        assert_eq!(
            c("div.StoryText_storyText__C3hWI.StoryText_storyText__C3hWI > div"),
            "div[class*=\"StoryText_storyText__\"] > div"
        );
        assert_eq!(c("main > div#article-body"), "div#article-body");
        assert_eq!(
            c("div.story-body.prose > div"),
            "div.story-body.prose > div"
        );
        assert_eq!(
            c("div[itemprop=\"articleBody\"]"),
            "div[itemprop=\"articleBody\"]"
        );
    }

    #[test]
    fn rules_that_compress_alike_are_merged() {
        let rules = vec![
            rule(
                1,
                "site:a.example",
                "body",
                "div.entry-content.clearfix",
                0.9,
            ),
            rule(2, "site:a.example", "body", "div.entry-content", 0.8),
            rule(
                3,
                "site:b.example",
                "body",
                "div.entry-content.single-content",
                0.9,
            ),
            rule(4, "site:c.example", "body", "div.entry-content", 0.9),
        ];
        let ch = compressions(&rules);
        // a.example: two rules become one, with both pages.
        assert!(ch.iter().any(
            |c| matches!(c, Change::Promote { scope, pattern, pages, .. }
            if scope == "site:a.example" && pattern == "div.entry-content" && *pages == 20)
        ));
        assert!(ch.contains(&Change::Remove(1)));
        assert!(!ch.contains(&Change::Remove(2)));
        assert!(ch.contains(&Change::Remove(3)));
        // Already compressed: untouched.
        assert!(
            !ch.iter()
                .any(|c| matches!(c, Change::Promote { scope, .. } if scope == "site:c.example"))
        );
    }

    #[test]
    fn only_named_elements_are_rules() {
        assert!(specific("div.entry-content"));
        assert!(specific("div[itemprop=\"articleBody\"]"));
        assert!(specific("main > div#article-body"));
        assert!(!specific("div"));
        assert!(!specific("div.wrap > div"));
        assert!(!specific("main section"));
    }

    #[test]
    fn a_platform_shows_in_its_markup() {
        assert_eq!(
            family_of(
                r#"<meta name="generator" content="WordPress 6.4"><link href="/wp-content/x.css">"#
            ),
            Some("wordpress")
        );
        assert_eq!(
            family_of(r#"<img src="https://bloximages.chicago2.vip.townnews.com/a.jpg">"#),
            Some("blox")
        );
        assert_eq!(family_of("<html><body>plain</body></html>"), None);
    }

    #[test]
    fn a_site_override_beats_its_family_and_global() {
        let rules = vec![
            rule(1, "global", "body", "article", 0.85),
            rule(2, "cms:wordpress", "body", ".entry-content", 0.95),
            rule(3, "site:a.example", "body", ".story-text", 0.9),
            rule(4, "cms:wordpress", "title", "h1.entry-title", 0.5),
            rule(5, "global", "title", "meta[property='og:title']", 0.9),
        ];
        let got = effective(&rules, "a.example", Some("wordpress"));
        let pat = |f: &str| got.iter().find(|r| r.field == f).unwrap().pattern.clone();
        assert_eq!(pat("body"), ".story-text");
        // A rule scoring too low is not used: the global one is.
        assert_eq!(pat("title"), "meta[property='og:title']");
        // Another WordPress site: the family's.
        let got = effective(&rules, "b.example", Some("wordpress"));
        assert_eq!(
            got.iter().find(|r| r.field == "body").unwrap().pattern,
            ".entry-content"
        );
        // A site of no known family: global.
        let got = effective(&rules, "c.example", None);
        assert_eq!(
            got.iter().find(|r| r.field == "body").unwrap().pattern,
            "article"
        );
    }

    #[test]
    fn the_same_rule_on_several_sites_becomes_the_familys() {
        let rules = vec![
            rule(1, "site:a.example", "body", ".entry-content", 0.9),
            rule(2, "site:b.example", "body", ".entry-content", 0.95),
            rule(3, "site:c.example", "body", ".entry-content", 0.85),
            rule(4, "site:d.example", "body", ".other", 0.9),
        ];
        let family: HashMap<String, String> = ["a", "b", "c", "d"]
            .iter()
            .map(|s| (format!("{s}.example"), "wordpress".to_string()))
            .collect();
        let ch = promotions(&rules, &family);
        assert!(
            ch.iter()
                .any(|c| matches!(c, Change::Promote { scope, pattern, .. }
            if scope == "cms:wordpress" && pattern == ".entry-content"))
        );
        for id in [1, 2, 3] {
            assert!(ch.contains(&Change::Remove(id)), "{ch:?}");
        }
        // d.example's own rule stays: one site is an override.
        assert!(!ch.contains(&Change::Remove(4)));
    }

    #[test]
    fn a_rule_of_several_families_becomes_global() {
        let rules = vec![
            rule(1, "cms:wordpress", "title", "h1", 0.9),
            rule(2, "cms:drupal", "title", "h1", 0.9),
            rule(3, "cms:arc", "title", "h1", 0.9),
        ];
        let ch = promotions(&rules, &HashMap::new());
        assert!(
            ch.iter()
                .any(|c| matches!(c, Change::Promote { scope, .. } if scope == "global"))
        );
        for id in [1, 2, 3] {
            assert!(ch.contains(&Change::Remove(id)));
        }
    }
}
