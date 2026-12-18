//! Given names, for telling a person's name from other capitalized words:
//! a starter list (`resources/givennames.txt`), and the first words of the
//! authors this server has seen, learned as it runs from the bylines it
//! keeps ([`learn`]). "Funko Pops" or "Seagrove Beach" start with no one's
//! first name; "Lourdes Díaz" does.

use std::collections::HashSet;
use std::sync::{OnceLock, RwLock};

static NAMES: OnceLock<RwLock<HashSet<String>>> = OnceLock::new();

fn names() -> &'static RwLock<HashSet<String>> {
    NAMES.get_or_init(|| {
        RwLock::new(
            include_str!("../resources/givennames.txt")
                .lines()
                .map(fold)
                .filter(|l| !l.is_empty())
                .collect(),
        )
    })
}

/// A word as the list keeps it: lower case, without a trailing dot.
pub fn fold(w: &str) -> String {
    w.trim().trim_end_matches('.').to_lowercase()
}

/// Whether `word` is someone's first name.
pub fn is_given(word: &str) -> bool {
    names()
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .contains(&fold(word))
}

/// How many given names are known.
pub fn count() -> usize {
    names().read().unwrap_or_else(|e| e.into_inner()).len()
}

/// Words that begin bylines but name no one.
const NOT_GIVEN: &[&str] = &[
    "the",
    "by",
    "staff",
    "news",
    "editorial",
    "editor",
    "editors",
    "team",
    "desk",
    "associated",
    "press",
    "redaction",
    "redacción",
    "redaktion",
    "agence",
    "agencia",
    "bloomberg",
    "reuters",
    "admin",
    "guest",
    "contributor",
];

/// Learns the first words of the authors kept: those written before two
/// or more different surnames on two or more sites (a first name, not a
/// site's desk or a family name). Gives how many are new.
#[cfg(feature = "db")]
pub fn learn(store: &crate::db::SqliteStore) -> crate::Result<usize> {
    let firsts = store.sql_groups(
        "SELECT lower(substr(name, 1, instr(name, ' ') - 1)) AS g, count(*) FROM \
         (SELECT DISTINCT site, name FROM rosters WHERE role = 'author' \
          AND instr(name, ' ') > 1) \
         GROUP BY g HAVING count(DISTINCT site) >= 2 \
         AND count(DISTINCT lower(substr(name, instr(name, ' ') + 1))) >= 2",
    )?;
    let mut set = names().write().unwrap_or_else(|e| e.into_inner());
    let mut new = 0;
    for g in firsts.into_keys() {
        let g = fold(&g);
        if g.chars().count() >= 2
            && g.chars()
                .all(|c| c.is_alphabetic() || c == '-' || c == '\'')
            && !NOT_GIVEN.contains(&g.as_str())
            && set.insert(g)
        {
            new += 1;
        }
    }
    crate::metrics::set_gauge("entities.given_names", set.len() as f64);
    Ok(new)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_names_are_known_and_other_words_are_not() {
        assert!(is_given("Aaron"));
        assert!(is_given("aaron."));
        assert!(!is_given("Funko"));
        assert!(!is_given("Seagrove"));
        assert!(count() > 500);
    }
}
