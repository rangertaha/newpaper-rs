//! What kind of thing a name's last word usually ends: learned from the
//! entities kept ("… Beach" and "… Highway" end places, "… Wildlife" and
//! "… Experience" end things other than people), for names no cue types.
//! It never says "person": first names and cues decide those. Nor
//! "MISC": that is no type, only the lack of one, and learning it fed
//! back on itself (people stored as MISC made the next "… Nichols" MISC).

use std::collections::HashMap;
use std::sync::{OnceLock, RwLock};

static PRIOR: OnceLock<RwLock<HashMap<String, &'static str>>> = OnceLock::new();

fn prior() -> &'static RwLock<HashMap<String, &'static str>> {
    PRIOR.get_or_init(Default::default)
}

/// Most names ending with a word, and the share of one type, before the
/// word speaks for that type.
const MIN_NAMES: i64 = 5;
const MIN_SHARE: f64 = 0.8;

/// The type names ending with `word` have had, when they have mostly had
/// one.
pub fn of_last(word: &str) -> Option<&'static str> {
    prior()
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .get(&word.to_lowercase())
        .copied()
}

fn known(t: &str) -> Option<&'static str> {
    use crate::db::entity_type as et;
    [et::PERSON, et::ORG, et::LOCATION, et::EVENT, et::MISC]
        .into_iter()
        .find(|k| *k == t)
}

/// Learns the prior from the stored names of two or more words seen in
/// two or more articles. Gives how many last words it knows.
pub fn learn(store: &crate::db::SqliteStore) -> crate::Result<usize> {
    // "word|TYPE" -> names
    let rows = store.sql_groups(
        "SELECT lower(replace(key, rtrim(key, replace(key, ' ', '')), '')) || '|' || type, \
         count(*) FROM entities WHERE instr(key, ' ') > 0 AND articles >= 2 GROUP BY 1",
    )?;
    let mut by_word: HashMap<String, Vec<(&'static str, i64)>> = HashMap::new();
    for (k, n) in rows {
        if let Some((w, t)) = k.rsplit_once('|')
            && let Some(t) = known(t)
            && w.chars().count() >= 3
        {
            by_word.entry(w.to_string()).or_default().push((t, n));
        }
    }
    let mut learned = HashMap::new();
    for (w, ts) in by_word {
        let total: i64 = ts.iter().map(|x| x.1).sum();
        if total < MIN_NAMES {
            continue;
        }
        // Never a person: people are told by their first names and cues,
        // and a prior learned from mistyped names ("… Act" as a person)
        // would only repeat them. Never MISC either: it is no type, and a
        // prior of it turned people MISC, round after round. Both still
        // count in the total.
        if let Some((t, n)) = ts.iter().max_by_key(|x| x.1)
            && *t != crate::db::entity_type::PERSON
            && *t != crate::db::entity_type::MISC
            && *n as f64 / total as f64 >= MIN_SHARE
        {
            learned.insert(w, *t);
        }
    }
    let n = learned.len();
    *prior().write().unwrap_or_else(|e| e.into_inner()) = learned;
    crate::metrics::set_gauge("entities.type_prior_words", n as f64);
    Ok(n)
}

#[cfg(test)]
pub(crate) fn set_for_test(word: &str, t: &'static str) {
    prior()
        .write()
        .unwrap_or_else(|e| e.into_inner())
        .insert(word.to_lowercase(), t);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::entity_type as et;

    #[test]
    fn a_known_first_name_and_surname_outweigh_the_prior() {
        // "… Washington" mostly ends places; "Malik Washington" is still
        // a person.
        set_for_test("washington", et::LOCATION);
        let mut a = crate::Article::new("https://example.com/news/2").unwrap();
        a.title = "Game".into();
        a.text =
            "The pass went to Malik Washington early. Later Malik Washington scored again.".into();
        let found = crate::insight::entities(&a);
        let mw = found.iter().find(|e| e.name == "Malik Washington");
        assert_eq!(
            mw.map(|e| e.entity_type.as_str()),
            Some(et::PERSON),
            "{found:?}"
        );
    }

    #[test]
    fn a_learned_last_word_types_a_name_no_cue_types() {
        set_for_test("beach", et::LOCATION);
        assert_eq!(of_last("Beach"), Some(et::LOCATION));
        let mut a = crate::Article::new("https://example.com/news/1").unwrap();
        a.title = "Storm".into();
        a.text =
            "Crowds gathered at Seagrove Beach on Sunday. Later Seagrove Beach was closed.".into();
        let found = crate::insight::entities(&a);
        let sb = found.iter().find(|e| e.name == "Seagrove Beach");
        assert_eq!(
            sb.map(|e| e.entity_type.as_str()),
            Some(et::LOCATION),
            "{found:?}"
        );
    }
}
