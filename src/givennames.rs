//! Given names, for telling a person's name from other capitalized words:
//! a starter list (`resources/givennames.txt`), and the first words of the
//! authors this server has seen, learned as it runs from the bylines it
//! keeps ([`learn`]); plus the US Census lists of first names and of the
//! most common surnames. "Funko Pops" or "Seagrove Beach" start with no one's
//! first name; "Lourdes Díaz" does.

use std::collections::HashSet;
use std::sync::{OnceLock, RwLock};

static NAMES: OnceLock<RwLock<HashSet<String>>> = OnceLock::new();

fn names() -> &'static RwLock<HashSet<String>> {
    NAMES.get_or_init(|| {
        let stop = crate::text::StopWords::new("en").ok();
        let census = CENSUS
            .keys()
            .copied()
            .filter(|w| w.len() >= 2 && !COMMON.contains(w))
            .filter(|w| !stop.as_ref().is_some_and(|s| s.contains(w)))
            .map(str::to_string);
        RwLock::new(
            include_str!("../resources/givennames.txt")
                .lines()
                .map(fold)
                .filter(|l| !l.is_empty() && !COMMON.contains(&l.as_str()))
                .chain(census)
                .collect(),
        )
    })
}

/// Census first names that are also everyday words: not a cue for a
/// person ("Will", "Major", "Hope", "Summer").
const COMMON: &[&str] = &[
    "will",
    "may",
    "major",
    "rich",
    "young",
    "royal",
    "long",
    "golden",
    "sterling",
    "hope",
    "joy",
    "faith",
    "chance",
    "page",
    "summer",
    "winter",
    "autumn",
    "star",
    "love",
    "king",
    "prince",
    "duke",
    "earl",
    "lord",
    "judge",
    "christian",
    "art",
    "bill",
    "guy",
    "gay",
    "ray",
    "dawn",
    "sunny",
    "honey",
    "candy",
    "ivory",
    "crystal",
    "jewel",
    "liberty",
    "freedom",
    "justice",
    "harmony",
    "unity",
    "glory",
    "angel",
    "general",
    "sky",
    "storm",
    "rain",
    "river",
    "ocean",
    "marine",
    "early",
    "merry",
    "noble",
    "ward",
    "white",
    "black",
    "brown",
    "green",
    "gray",
    "grey",
    "street",
    "hall",
    "house",
    "church",
    "field",
    "bank",
    "park",
];

/// Census first names with the percent of men and of women who have them.
static CENSUS: std::sync::LazyLock<std::collections::HashMap<&'static str, (f64, f64)>> =
    std::sync::LazyLock::new(|| {
        let mut out: std::collections::HashMap<&'static str, (f64, f64)> = Default::default();
        let rows = |s: &'static str| {
            s.lines().filter(|l| !l.starts_with('#')).filter_map(|l| {
                let (n, p) = l.split_once('\t')?;
                Some((n, p.parse::<f64>().ok()?))
            })
        };
        for (n, p) in rows(include_str!("../resources/census/male.txt")) {
            out.entry(n).or_default().0 = p;
        }
        for (n, p) in rows(include_str!("../resources/census/female.txt")) {
            out.entry(n).or_default().1 = p;
        }
        out
    });

/// The likely sex of someone with this first name, by the Census shares:
/// "M" or "F" when one is at least four times the other.
pub fn sex(first: &str) -> Option<&'static str> {
    let (m, f) = *CENSUS.get(fold(first).as_str())?;
    if m > 0.0 && m >= 4.0 * f {
        Some("M")
    } else if f > 0.0 && f >= 4.0 * m {
        Some("F")
    } else {
        None
    }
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

/// The 15,000 most common surnames (US Census), lower case, less words
/// that are everyday words.
static SURNAMES: std::sync::LazyLock<HashSet<&'static str>> = std::sync::LazyLock::new(|| {
    include_str!("../resources/census/surnames.txt")
        .lines()
        .filter(|l| !l.starts_with('#'))
        .filter_map(|l| l.split('\t').next())
        .filter(|w| w.len() >= 2 && !COMMON.contains(w))
        .collect()
});

/// Whether `word` is a common surname.
pub fn is_surname(word: &str) -> bool {
    SURNAMES.contains(fold(word).as_str())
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
    fn census_names_tell_first_names_surnames_and_sex() {
        assert!(is_given("Brittany") && is_given("Marcus"));
        assert!(!is_given("Will") && !is_given("Hope"));
        assert!(is_surname("Garcia") && !is_surname("White"));
        assert_eq!(sex("Robert"), Some("M"));
        assert_eq!(sex("Mary"), Some("F"));
        assert_eq!(sex("Morgan"), None);
    }

    #[test]
    fn first_names_are_known_and_other_words_are_not() {
        assert!(is_given("Aaron"));
        assert!(is_given("aaron."));
        assert!(!is_given("Funko"));
        assert!(!is_given("Seagrove"));
        assert!(count() > 500);
    }
}
