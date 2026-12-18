//! Entity resolution: which stored entity a name in an article means, or
//! that it is a new one. The rules are shared with the Go port, so both
//! build the same entities from the same articles:
//!
//! 1. Names of one article are grouped: the same match key, or a short
//!    form ("Biden", "UN") of exactly one longer name of the same type.
//! 2. Candidates are the stored entities a group's forms name (the
//!    `names` table), of a compatible type.
//! 3. Each is scored by how well the name fits, the article's context and
//!    how often the entity is named.
//! 4. The best links when it scores 0.6 and leads by 0.1, or its key is
//!    the group's own; otherwise a new entity is made.
//!
//! This module holds the pure parts; the store does the reading and
//! writing.

use std::collections::BTreeSet;

use crate::db::entity_type;

/// Weight of a form written in an article.
pub const WRITTEN: f64 = 1.0;
/// Weight of a form derived from one (a surname, an acronym).
pub const DERIVED: f64 = 0.7;

/// Score a candidate needs to be linked.
pub const LINK_SCORE: f64 = 0.6;
/// Lead over the second candidate it needs.
pub const LINK_MARGIN: f64 = 0.1;

/// Titles dropped from the front of a person's name.
const HONORIFICS: &[&str] = &[
    "mr",
    "mrs",
    "ms",
    "miss",
    "mx",
    "dr",
    "prof",
    "professor",
    "sir",
    "dame",
    "lord",
    "lady",
    "president",
    "vice",
    "prime",
    "minister",
    "chancellor",
    "secretary",
    "sen",
    "senator",
    "rep",
    "representative",
    "gov",
    "governor",
    "mayor",
    "judge",
    "justice",
    "gen",
    "general",
    "col",
    "colonel",
    "capt",
    "captain",
    "lt",
    "pope",
    "king",
    "queen",
    "prince",
    "princess",
    "sheikh",
    "rev",
    "reverend",
    "father",
    "chief",
    "speaker",
    "ambassador",
    "coach",
    "officer",
    "detective",
    "sgt",
    "sergeant",
    "former",
];

/// Words left out of an organization's acronym.
const ACRONYM_SKIP: &[&str] = &[
    "of", "the", "for", "and", "&", "on", "in", "de", "du", "la", "le", "der", "des", "für",
];

/// Legal suffixes dropped from an organization's name.
const LEGAL: &[&str] = &[
    "inc", "ltd", "llc", "plc", "corp", "co", "group", "sa", "ag", "gmbh",
];

/// A letter without its accents, for Latin scripts.
fn fold_char(c: char) -> char {
    match c {
        'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' | 'ā' | 'ă' | 'ą' => 'a',
        'ç' | 'ć' | 'ĉ' | 'ċ' | 'č' => 'c',
        'ď' | 'đ' => 'd',
        'è' | 'é' | 'ê' | 'ë' | 'ē' | 'ĕ' | 'ė' | 'ę' | 'ě' => 'e',
        'ĝ' | 'ğ' | 'ġ' | 'ģ' => 'g',
        'ĥ' | 'ħ' => 'h',
        'ì' | 'í' | 'î' | 'ï' | 'ĩ' | 'ī' | 'ĭ' | 'į' | 'ı' => 'i',
        'ĵ' => 'j',
        'ķ' => 'k',
        'ĺ' | 'ļ' | 'ľ' | 'ŀ' | 'ł' => 'l',
        'ñ' | 'ń' | 'ņ' | 'ň' => 'n',
        'ò' | 'ó' | 'ô' | 'õ' | 'ö' | 'ø' | 'ō' | 'ŏ' | 'ő' => 'o',
        'ŕ' | 'ŗ' | 'ř' => 'r',
        'ś' | 'ŝ' | 'ş' | 'š' | 'ș' => 's',
        'ţ' | 'ť' | 'ŧ' | 'ț' => 't',
        'ù' | 'ú' | 'û' | 'ü' | 'ũ' | 'ū' | 'ŭ' | 'ů' | 'ű' | 'ų' => 'u',
        'ŵ' => 'w',
        'ý' | 'ÿ' | 'ŷ' => 'y',
        'ź' | 'ż' | 'ž' => 'z',
        _ => c,
    }
}

/// A name's entity key with accents folded.
pub fn fold(key: &str) -> String {
    key.chars().map(fold_char).collect()
}

/// The key a name is matched by: its entity key, accents folded, and for a
/// person the leading titles dropped (one word always kept).
pub fn match_key(t: &str, name: &str) -> String {
    let key = fold(&crate::db::entity_key(name));
    if t != entity_type::PERSON {
        return key;
    }
    let mut words: Vec<&str> = key.split(' ').collect();
    while words.len() > 1 && HONORIFICS.contains(&words[0]) {
        words.remove(0);
    }
    words.join(" ")
}

/// Forms derived from a match key: for a person of two or more words the
/// surname (3+ letters) and initial plus surname; for an organization of
/// two or more words its acronym (2+ letters) and its name without a
/// legal suffix.
pub fn derived(t: &str, key: &str) -> Vec<String> {
    let words: Vec<&str> = key.split(' ').filter(|w| !w.is_empty()).collect();
    let mut out = Vec::new();
    if words.len() < 2 {
        return out;
    }
    if t == entity_type::PERSON {
        let last = words[words.len() - 1];
        if last.chars().count() >= 3 {
            out.push(last.to_string());
        }
        if let Some(i) = words[0].chars().next() {
            out.push(format!("{i} {last}"));
        }
    } else if t == entity_type::ORG {
        if let Some(a) = acronym(key) {
            out.push(a);
        }
        if LEGAL.contains(&words[words.len() - 1]) {
            out.push(words[..words.len() - 1].join(" "));
        }
    }
    out.retain(|f| f != key && !f.is_empty());
    out.dedup();
    out
}

/// An organization's acronym: the first letters of its words but the
/// small ones, when there are at least two.
pub fn acronym(key: &str) -> Option<String> {
    let a: String = key
        .split(' ')
        .filter(|w| !w.is_empty() && !ACRONYM_SKIP.contains(w))
        .filter_map(|w| w.chars().next())
        .collect();
    (a.chars().count() >= 2).then_some(a)
}

/// Whether two types may name one entity: equal, or either is MISC.
/// Articles an entity needs before a name of another type joins it.
pub const SETTLED: i64 = 3;

pub fn compatible(a: &str, b: &str) -> bool {
    a == b || a == entity_type::MISC || b == entity_type::MISC
}

/// How a candidate's type counts: 1 the same, 0.8 when one is MISC.
pub fn type_factor(a: &str, b: &str) -> f64 {
    if a == b { 1.0 } else { 0.8 }
}

/// One name of an article, or several meaning one entity.
#[derive(Clone, Debug, PartialEq)]
pub struct Group {
    /// The type, from the longest name.
    pub entity_type: String,
    /// The longest name, as written.
    pub name: String,
    /// Its match key.
    pub key: String,
    /// The indexes of the article's names in the group.
    pub members: Vec<usize>,
    /// The forms written (weight 1) and derived (weight 0.7), keyed.
    pub forms: Vec<(String, f64)>,
}

/// Whether `short`, one or more words, is a short form of a group: for a
/// person a one-word surname (3+ letters) or words in order ending with
/// the same last word; for an organization a single word equal to its
/// acronym.
fn short_form_of(t: &str, short: &str, g: &Group) -> bool {
    let sw: Vec<&str> = short.split(' ').collect();
    let gw: Vec<&str> = g.key.split(' ').collect();
    if sw.len() >= gw.len() {
        return false;
    }
    let person = g.entity_type == entity_type::PERSON
        && (t == entity_type::PERSON || t == entity_type::MISC);
    if person {
        if sw.last() != gw.last() {
            return false;
        }
        if sw.len() == 1 {
            return sw[0].chars().count() >= 3;
        }
        // All its words in order.
        let mut it = gw.iter();
        return sw.iter().all(|w| it.any(|g| g == w));
    }
    let org = (g.entity_type == entity_type::ORG || g.entity_type == entity_type::MISC)
        && (t == g.entity_type || t == entity_type::MISC);
    org && sw.len() == 1 && acronym(&g.key).as_deref() == Some(sw[0])
}

/// Step 1: an article's names grouped, the longest first. Each name is
/// (type, name as written).
pub fn group(names: &[(String, String)]) -> Vec<Group> {
    let mut order: Vec<usize> = (0..names.len()).collect();
    let keys: Vec<String> = names.iter().map(|(t, n)| match_key(t, n)).collect();
    order.sort_by(|&a, &b| {
        keys[b]
            .chars()
            .count()
            .cmp(&keys[a].chars().count())
            .then_with(|| a.cmp(&b))
    });
    let mut groups: Vec<Group> = Vec::new();
    for i in order {
        let (t, n) = &names[i];
        let key = &keys[i];
        if key.is_empty() {
            continue;
        }
        if let Some(g) = groups
            .iter_mut()
            .find(|g| &g.key == key && compatible(&g.entity_type, t))
        {
            g.members.push(i);
            continue;
        }
        let fits: Vec<usize> = groups
            .iter()
            .enumerate()
            .filter(|(_, g)| short_form_of(t, key, g))
            .map(|(j, _)| j)
            .collect();
        if fits.len() == 1 {
            let g = &mut groups[fits[0]];
            g.members.push(i);
            // A form written counts in full, even when derived too.
            match g.forms.iter_mut().find(|(f, _)| f == key) {
                Some(f) => f.1 = WRITTEN,
                None => g.forms.push((key.clone(), WRITTEN)),
            }
            continue;
        }
        let mut forms = vec![(key.clone(), WRITTEN)];
        for d in derived(t, key) {
            if !forms.iter().any(|(f, _)| *f == d) {
                forms.push((d, DERIVED));
            }
        }
        groups.push(Group {
            entity_type: t.clone(),
            name: n.clone(),
            key: key.clone(),
            members: vec![i],
            forms,
        });
    }
    groups
}

/// A stored entity a group might mean.
#[derive(Clone, Debug, Default)]
pub struct Candidate {
    pub id: i64,
    pub entity_type: String,
    pub key: String,
    /// The best weight of the group's forms naming it.
    pub name_weight: f64,
    /// Articles naming it.
    pub articles: i64,
    /// Its Wikidata ID, when known.
    pub wikidata: Option<String>,
    /// cos(article vector, entity centroid), when both exist.
    pub vector: Option<f64>,
    /// cos(article topics, entity topics), when both exist.
    pub topics: Option<f64>,
    /// Share of the article's other resolved entities that share an
    /// article with it, when there are others.
    pub cooccurrence: Option<f64>,
}

/// Step 3: how well a candidate fits.
pub fn score(group_type: &str, c: &Candidate) -> f64 {
    let parts: Vec<f64> = [c.vector, c.topics, c.cooccurrence]
        .into_iter()
        .flatten()
        .collect();
    let context = if parts.is_empty() {
        0.5
    } else {
        parts.iter().sum::<f64>() / parts.len() as f64
    };
    let prior = ((1.0 + c.articles.max(0) as f64).ln() / 1001f64.ln()).min(1.0);
    c.name_weight * type_factor(group_type, &c.entity_type) * (0.5 + 0.5 * context) + 0.05 * prior
}

/// Step 4 (and 6): the candidate to link, or none for a new entity. A
/// different Wikidata ID never links; the same one always does.
pub fn decide(g: &Group, wikidata: Option<&str>, cands: &[Candidate]) -> Option<i64> {
    if let Some(id) = by_rules(g, wikidata, cands) {
        return Some(id);
    }
    let mut scored: Vec<(f64, i64)> = eligible(g, wikidata, cands)
        .iter()
        .map(|c| (score(&g.entity_type, c), c.id))
        .collect();
    scored.sort_by(|a, b| b.0.total_cmp(&a.0));
    let (best, id) = *scored.first()?;
    let second = scored.get(1).map_or(0.0, |s| s.0);
    (best >= LINK_SCORE && best - second >= LINK_MARGIN).then_some(id)
}

/// The candidates a group may link to: of a compatible type, and not of
/// a different Wikidata ID.
fn eligible<'a>(g: &Group, wikidata: Option<&str>, cands: &'a [Candidate]) -> Vec<&'a Candidate> {
    cands
        .iter()
        .filter(|c| compatible(&g.entity_type, &c.entity_type))
        .filter(|c| match (wikidata, c.wikidata.as_deref()) {
            (Some(a), Some(b)) => a == b,
            _ => true,
        })
        .collect()
}

/// The candidate the rules link without scoring: the same Wikidata ID,
/// the same name and type, or the one person a lone surname names. These
/// never look at the context, so it need not be read for them.
pub fn by_rules(g: &Group, wikidata: Option<&str>, cands: &[Candidate]) -> Option<i64> {
    let cands = eligible(g, wikidata, cands);
    if let Some(q) = wikidata
        && let Some(c) = cands.iter().find(|c| c.wikidata.as_deref() == Some(q))
    {
        return Some(c.id);
    }
    if let Some(c) = cands
        .iter()
        .find(|c| c.key == g.key && c.entity_type == g.entity_type)
    {
        return Some(c.id);
    }
    // A surname alone ("Trump") is the one person named with it ("Donald
    // Trump"); with two ("Smith"), scoring decides.
    if !g.key.contains(' ')
        && (g.entity_type == entity_type::PERSON || g.entity_type == entity_type::MISC)
    {
        let people: Vec<&&Candidate> = cands
            .iter()
            .filter(|c| {
                c.entity_type == entity_type::PERSON
                    && c.key.contains(' ')
                    && c.key.rsplit(' ').next() == Some(g.key.as_str())
            })
            .collect();
        if let [one] = people.as_slice() {
            return Some(one.id);
        }
    }
    None
}

/// Cosine similarity of two vectors; 0 when either is empty.
pub fn cosine(a: &[f32], b: &[f32]) -> f64 {
    if a.is_empty() || a.len() != b.len() {
        return 0.0;
    }
    let (mut d, mut x, mut y) = (0f64, 0f64, 0f64);
    for (p, q) in a.iter().zip(b) {
        d += (*p as f64) * (*q as f64);
        x += (*p as f64) * (*p as f64);
        y += (*q as f64) * (*q as f64);
    }
    if x == 0.0 || y == 0.0 {
        0.0
    } else {
        d / (x.sqrt() * y.sqrt())
    }
}

/// Cosine of two sparse topic sets, (code, score).
pub fn topic_cosine(a: &[(String, f64)], b: &[(String, f64)]) -> f64 {
    let (mut d, mut x, mut y) = (0f64, 0f64, 0f64);
    for (c, s) in a {
        x += s * s;
        if let Some((_, t)) = b.iter().find(|(k, _)| k == c) {
            d += s * t;
        }
    }
    for (_, t) in b {
        y += t * t;
    }
    if x == 0.0 || y == 0.0 {
        0.0
    } else {
        d / (x.sqrt() * y.sqrt())
    }
}

/// Whether an entity is a short form worth merging into a full name by
/// its vector: a one-word person, or an organization or other name of 2
/// to 6 letters without a space.
pub fn is_short_form(t: &str, key: &str) -> bool {
    if key.contains(' ') {
        return false;
    }
    if t == entity_type::PERSON {
        return true;
    }
    (t == entity_type::ORG || t == entity_type::MISC) && (2..=6).contains(&key.chars().count())
}

/// The forms of a group not already stored for an entity.
pub fn missing_forms<'a>(g: &'a Group, stored: &BTreeSet<String>) -> Vec<&'a (String, f64)> {
    g.forms
        .iter()
        .filter(|(f, _)| !stored.contains(f))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::entity_type::{LOCATION, MISC, ORG, PERSON};

    fn n(t: &str, s: &str) -> (String, String) {
        (t.to_string(), s.to_string())
    }

    #[test]
    fn keys_fold_accents_and_drop_titles() {
        assert_eq!(
            match_key(PERSON, "President Emmanuel Macron"),
            "emmanuel macron"
        );
        assert_eq!(match_key(PERSON, "José Álvarez"), "jose alvarez");
        assert_eq!(match_key(PERSON, "Mr. Former"), "former");
        assert_eq!(match_key(ORG, "President Hotel"), "president hotel");
    }

    #[test]
    fn derived_forms() {
        assert_eq!(derived(PERSON, "joe biden"), vec!["biden", "j biden"]);
        assert_eq!(derived(PERSON, "xi li"), vec!["x li"]);
        assert_eq!(
            derived(ORG, "bank of england plc"),
            vec!["bep", "bank of england"]
        );
        assert_eq!(derived(ORG, "united nations"), vec!["un"]);
        assert!(derived(LOCATION, "new york").is_empty());
    }

    #[test]
    fn short_forms_join_their_one_full_name() {
        let g = group(&[
            n(PERSON, "Joe Biden"),
            n(MISC, "Biden"),
            n(ORG, "United Nations"),
            n(ORG, "UN"),
            n(PERSON, "Jill Biden"),
        ]);
        // "Biden" fits two people: it stays alone.
        let biden = g
            .iter()
            .find(|g| g.key == "biden")
            .expect("a group of its own");
        assert_eq!(biden.members.len(), 1);
        let un = g.iter().find(|g| g.key == "united nations").unwrap();
        assert_eq!(un.members.len(), 2);
        assert!(
            un.forms.contains(&("un".to_string(), WRITTEN)),
            "written, so in full"
        );
    }

    #[test]
    fn linking_needs_a_clear_lead_or_the_same_key() {
        let g = &group(&[n(PERSON, "Joe Biden")])[0];
        let c = |id, key: &str, w, articles| Candidate {
            id,
            entity_type: PERSON.into(),
            key: key.into(),
            name_weight: w,
            articles,
            ..Default::default()
        };
        // The same key links whatever the score.
        assert_eq!(decide(g, None, &[c(1, "joe biden", 1.0, 0)]), Some(1));
        // A derived form alone: 0.7 x 0.75 = 0.53 < 0.6, a new entity.
        assert_eq!(decide(g, None, &[c(2, "biden", 0.7, 5)]), None);
        // Strong context lifts it.
        let mut strong = c(2, "biden", 0.7, 500);
        strong.cooccurrence = Some(1.0);
        assert_eq!(decide(g, None, &[strong.clone()]), Some(2));
        // Two close candidates: none.
        let mut other = strong.clone();
        other.id = 3;
        assert_eq!(decide(g, None, &[strong.clone(), other]), None);
        // Wikidata: a different ID never links, the same always does.
        strong.wikidata = Some("Q6279".into());
        assert_eq!(decide(g, Some("Q1"), &[strong.clone()]), None);
        assert_eq!(
            decide(g, Some("Q6279"), &[c(9, "x", 0.1, 0), strong]),
            Some(2)
        );
    }

    #[test]
    fn similarity() {
        assert!((cosine(&[1.0, 0.0], &[1.0, 0.0]) - 1.0).abs() < 1e-9);
        assert_eq!(cosine(&[1.0], &[]), 0.0);
        let a = vec![("1".to_string(), 1.0)];
        assert!((topic_cosine(&a, &a) - 1.0).abs() < 1e-9);
        assert!(is_short_form(PERSON, "biden") && is_short_form(ORG, "who"));
        assert!(!is_short_form(ORG, "arsenalfc") && !is_short_form(PERSON, "joe biden"));
    }
}
