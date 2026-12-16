//! What the user wants the server to look out for, sent from a client and
//! kept in the server's database: keywords, regular expressions, IPTC
//! Media Topics and named entities. Together with `[watch]` of the
//! service's configuration they make the server's [`Watch`]: links whose
//! titles match are downloaded first, matching articles teach the link
//! model what to crawl and raise their sites' rank, and matching stories
//! are notified.
//!
//! A topic matches by its label and those of its narrower topics
//! ("elections" also brings "local elections", "referenda"...); an entity
//! by its name and aliases.

use crate::db::{Interest, Store};
use crate::watch::Watch;
use crate::{Error, Result};

/// The kinds of interest.
pub const KINDS: &[&str] = &["keyword", "regex", "topic", "entity"];

/// Checks and normalizes an interest before it is kept: a known kind, a
/// non-empty value, a regex that compiles, a topic in the vocabulary.
/// Topics are kept by IPTC code (`20000568`; `medtop:` is dropped); a
/// label is looked up.
pub fn normalize(kind: &str, value: &str) -> Result<(String, String)> {
    let kind = kind.trim().to_lowercase();
    let value = value.trim();
    if !KINDS.contains(&kind.as_str()) {
        return Err(Error::Config(format!(
            "unknown kind of interest {kind:?}: one of {}",
            KINDS.join(", ")
        )));
    }
    if value.is_empty() {
        return Err(Error::Config("an interest needs a value".into()));
    }
    let value = match kind.as_str() {
        "regex" => {
            Watch::new(Vec::<&str>::new(), [value])?;
            value.to_string()
        }
        "topic" => topic_code(value)
            .ok_or_else(|| Error::Config(format!("no IPTC Media Topic {value:?}")))?,
        "keyword" | "entity" => value.to_lowercase(),
        _ => value.to_string(),
    };
    Ok((kind, value))
}

/// The code of a topic given by code or label (case ignored).
pub fn topic_code(v: &str) -> Option<String> {
    let v = v.trim();
    let code = v.strip_prefix("medtop:").unwrap_or(v);
    let vocab = crate::topics::vocabulary();
    vocab
        .iter()
        .find(|t| t.code == code)
        .or_else(|| vocab.iter().find(|t| t.label.eq_ignore_ascii_case(v)))
        .map(|t| t.code.clone())
}

/// The words a topic matches by: its label and those of the topics under
/// it, to any depth.
pub fn topic_words(code: &str) -> Vec<String> {
    let vocab = crate::topics::vocabulary();
    let mut codes = vec![code.to_string()];
    let mut i = 0;
    while i < codes.len() {
        let c = codes[i].clone();
        codes.extend(
            vocab
                .iter()
                .filter(|t| t.parent == c)
                .map(|t| t.code.clone()),
        );
        i += 1;
    }
    let mut words: Vec<String> = vocab
        .iter()
        .filter(|t| codes.contains(&t.code))
        .map(|t| t.label.to_lowercase())
        .collect();
    words.dedup();
    words
}

/// The names an entity matches by: the one given, and those of the
/// entities the database knows under it, with their aliases.
pub fn entity_words(store: Option<&dyn Store>, name: &str) -> Vec<String> {
    let mut words = vec![name.to_lowercase()];
    if let Some(found) = store.and_then(|s| s.find_entities(name).ok()) {
        for e in found.iter().filter(|e| e.name.eq_ignore_ascii_case(name)) {
            let aliases: Vec<String> = serde_json::from_str(&e.aliases).unwrap_or_default();
            words.extend(aliases.into_iter().map(|a| a.to_lowercase()));
        }
    }
    words.retain(|w| w.chars().filter(|c| c.is_alphanumeric()).count() >= 2);
    words.sort();
    words.dedup();
    words
}

/// The words and patterns an interest matches by.
pub fn expand(store: Option<&dyn Store>, i: &Interest) -> (Vec<String>, Vec<String>) {
    match i.kind.as_str() {
        "regex" => (Vec::new(), vec![i.value.clone()]),
        "topic" => (topic_words(&i.value), Vec::new()),
        "entity" => (entity_words(store, &i.value), Vec::new()),
        _ => (vec![i.value.clone()], Vec::new()),
    }
}

/// The watch of `base` (the configuration's) and the stored interests.
pub fn watch(
    store: Option<&dyn Store>,
    base_keywords: &[String],
    base_patterns: &[String],
    interests: &[Interest],
) -> Result<Watch> {
    let mut keywords = base_keywords.to_vec();
    let mut patterns = base_patterns.to_vec();
    for i in interests {
        let (k, p) = expand(store, i);
        keywords.extend(k);
        patterns.extend(p);
    }
    Watch::new(keywords, patterns)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn interest(kind: &str, value: &str) -> Interest {
        Interest {
            id: 0,
            kind: kind.into(),
            value: value.into(),
            created_at: chrono::Utc::now(),
        }
    }

    #[test]
    fn interests_are_checked_and_normalized() {
        assert_eq!(
            normalize(" Keyword ", " Climate ").unwrap(),
            ("keyword".into(), "climate".into())
        );
        assert!(normalize("regex", "(unclosed").is_err());
        assert!(normalize("colour", "red").is_err());
        assert!(normalize("keyword", "  ").is_err());
        let (_, code) = normalize("topic", "election").unwrap();
        assert!(code.chars().all(|c| c.is_ascii_digit()), "{code}");
        assert_eq!(normalize("topic", &code).unwrap().1, code);
        assert_eq!(
            normalize("topic", &format!("medtop:{code}")).unwrap().1,
            code
        );
        assert!(normalize("topic", "no such topic at all").is_err());
    }

    #[test]
    fn a_topic_matches_by_its_label_and_narrower_ones() {
        let code = topic_code("election").unwrap();
        let words = topic_words(&code);
        assert!(words.contains(&"election".to_string()), "{words:?}");
        assert!(words.len() > 1, "{words:?}");
        let w = watch(None, &[], &[], &[interest("topic", &code)]).unwrap();
        assert!(
            !w.matches_text("Polls open in the presidential election")
                .is_empty()
        );
        let w = watch(
            None,
            &["climate".into()],
            &[],
            &[
                interest("keyword", "inflation"),
                interest("regex", r"\bAI\b"),
                interest("entity", "Kyiv"),
            ],
        )
        .unwrap();
        for t in [
            "Climate talks",
            "Inflation cools",
            "AI chips",
            "Strikes on Kyiv",
        ] {
            assert!(!w.matches_text(t).is_empty(), "{t}");
        }
        assert!(w.matches_text("Football results").is_empty());
    }
}
