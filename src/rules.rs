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
    for r in rules.iter().filter(|r| r.score >= MIN_SCORE) {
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
