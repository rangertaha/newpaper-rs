//! Word lists built into the binary, for telling names apart: known
//! people, organizations and events with their Wikidata ids, cities and
//! regions, US-listed companies, demonyms, the most common English words,
//! company suffixes and the AP's US state abbreviations. Each list is read
//! once, the first time it is used.
//!
//! Sources (see each file's first lines): Wikidata (CC0); GeoNames
//! (CC BY 4.0); the US Census Bureau (public domain); the Nasdaq Trader
//! symbol directory; FrequencyWords (MIT, from OpenSubtitles 2018).

use std::collections::HashMap;
use std::io::Read;
use std::sync::LazyLock;

use crate::db::entity_key;

/// A gzipped list, decompressed once and kept for the life of the program.
fn unzip(bytes: &'static [u8]) -> &'static str {
    let mut s = String::new();
    if flate2::read::GzDecoder::new(bytes)
        .read_to_string(&mut s)
        .is_err()
    {
        s.clear();
    }
    Box::leak(s.into_boxed_str())
}

/// Data rows of a list: no comments, no blank lines.
fn rows(text: &'static str) -> impl Iterator<Item = Vec<&'static str>> {
    text.lines()
        .filter(|l| !l.starts_with('#') && !l.is_empty())
        .map(|l| l.split('\t').collect())
}

/// A name Wikidata knows: its type and id.
static KNOWN: LazyLock<HashMap<String, (&'static str, &'static str)>> = LazyLock::new(|| {
    let mut out = HashMap::new();
    for r in rows(unzip(include_bytes!("../resources/lists/wikidata.tsv.gz"))) {
        if let [name, t, q] = r[..] {
            out.entry(entity_key(name)).or_insert((t, q));
        }
    }
    out
});

/// The type ("PERSON", "ORG", "EVENT") and Wikidata id of a well-known
/// name, written as Wikidata writes it.
pub fn known(name: &str) -> Option<(&'static str, &'static str)> {
    KNOWN.get(&entity_key(name)).copied()
}

/// A place in the lists.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Place {
    /// "city", "region" or "county".
    pub kind: &'static str,
    /// ISO 3166-1 alpha-2.
    pub country: &'static str,
    /// The first-level region, or a US county's state code.
    pub region: &'static str,
    pub population: u64,
    /// The GeoNames id of a city.
    pub geonames: &'static str,
}

static PLACES: LazyLock<HashMap<String, Place>> = LazyLock::new(|| {
    let mut out: HashMap<String, Place> = HashMap::new();
    for r in rows(unzip(include_bytes!("../resources/lists/places.tsv.gz"))) {
        if let [name, kind, country, region, pop, gid] = r[..] {
            let p = Place {
                kind,
                country,
                region,
                population: pop.parse().unwrap_or(0),
                geonames: gid,
            };
            // The most populous of the places of a name.
            let e = out.entry(entity_key(name)).or_insert(p);
            if p.population > e.population {
                *e = p;
            }
        }
    }
    out
});

/// A city of 15,000 people or more, a first-level region or a US county
/// by its name; the most populous when several share it.
pub fn place(name: &str) -> Option<Place> {
    PLACES.get(&entity_key(name)).copied()
}

/// Company suffixes in many countries, as entity keys.
pub const ORG_SUFFIXES: &[&str] = &[
    "inc",
    "incorporated",
    "corp",
    "corporation",
    "co",
    "company",
    "ltd",
    "limited",
    "llc",
    "llp",
    "lp",
    "plc",
    "gmbh",
    "ag",
    "kg",
    "se",
    "sa",
    "sas",
    "sarl",
    "spa",
    "srl",
    "nv",
    "bv",
    "ab",
    "asa",
    "oyj",
    "kk",
    "pty",
    "pte",
    "bhd",
    "sdn",
    "holdings",
    "group",
];

/// A company name without its suffixes and punctuation, as an entity key
/// ("Apple Inc." and "Apple" alike).
fn company_key(name: &str) -> String {
    let mut words: Vec<String> = entity_key(name).split(' ').map(str::to_string).collect();
    while words.len() > 1
        && words
            .last()
            .is_some_and(|w| ORG_SUFFIXES.contains(&w.as_str()))
    {
        words.pop();
    }
    words.join(" ")
}

static COMPANIES: LazyLock<HashMap<String, (&'static str, &'static str)>> = LazyLock::new(|| {
    let mut out = HashMap::new();
    for r in rows(unzip(include_bytes!("../resources/lists/companies.tsv.gz"))) {
        if let [name, ticker] = r[..] {
            out.entry(company_key(name)).or_insert((name, ticker));
        }
    }
    out
});

/// A US-listed company by its name, with or without a suffix: its listed
/// name and ticker.
pub fn company(name: &str) -> Option<(&'static str, &'static str)> {
    COMPANIES.get(&company_key(name)).copied()
}

static DEMONYMS: LazyLock<HashMap<&'static str, &'static str>> = LazyLock::new(|| {
    rows(unzip(include_bytes!("../resources/lists/demonyms.tsv.gz")))
        .filter_map(|r| match r[..] {
            [d, c] => Some((d, c)),
            _ => None,
        })
        .collect()
});

/// The country a demonym names ("German", "francés"): an adjective, not
/// a name of its own.
pub fn demonym(word: &str) -> Option<&'static str> {
    DEMONYMS.get(word.trim().to_lowercase().as_str()).copied()
}

static COMMON: LazyLock<HashMap<&'static str, usize>> = LazyLock::new(|| {
    unzip(include_bytes!("../resources/lists/common-en.txt.gz"))
        .lines()
        .filter(|l| !l.starts_with('#') && !l.is_empty())
        .enumerate()
        .map(|(i, w)| (w, i + 1))
        .collect()
});

/// How common an English word is: 1 for the most frequent, up to 20,000.
pub fn common_rank(word: &str) -> Option<usize> {
    COMMON.get(word.trim().to_lowercase().as_str()).copied()
}

/// The AP's abbreviations of US states, as datelines write them.
const STATES: &[(&str, &str)] = &[
    ("ala", "Alabama"),
    ("ariz", "Arizona"),
    ("ark", "Arkansas"),
    ("calif", "California"),
    ("colo", "Colorado"),
    ("conn", "Connecticut"),
    ("del", "Delaware"),
    ("fla", "Florida"),
    ("ga", "Georgia"),
    ("ill", "Illinois"),
    ("ind", "Indiana"),
    ("kan", "Kansas"),
    ("ky", "Kentucky"),
    ("la", "Louisiana"),
    ("md", "Maryland"),
    ("mass", "Massachusetts"),
    ("mich", "Michigan"),
    ("minn", "Minnesota"),
    ("miss", "Mississippi"),
    ("mo", "Missouri"),
    ("mont", "Montana"),
    ("neb", "Nebraska"),
    ("nev", "Nevada"),
    ("nh", "New Hampshire"),
    ("nj", "New Jersey"),
    ("nm", "New Mexico"),
    ("ny", "New York"),
    ("nc", "North Carolina"),
    ("nd", "North Dakota"),
    ("okla", "Oklahoma"),
    ("ore", "Oregon"),
    ("pa", "Pennsylvania"),
    ("ri", "Rhode Island"),
    ("sc", "South Carolina"),
    ("sd", "South Dakota"),
    ("tenn", "Tennessee"),
    ("vt", "Vermont"),
    ("va", "Virginia"),
    ("wash", "Washington"),
    ("wva", "West Virginia"),
    ("wis", "Wisconsin"),
    ("wyo", "Wyoming"),
];

/// A US state by its AP abbreviation ("Ga.", "N.J.", "Calif.").
pub fn state(abbr: &str) -> Option<&'static str> {
    let k = entity_key(abbr).replace(' ', "");
    STATES.iter().find(|(a, _)| *a == k).map(|(_, s)| *s)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_lists_answer() {
        assert_eq!(known("Joe Biden"), Some(("PERSON", "Q6279")));
        assert_eq!(known("Ramadan").map(|k| k.0), Some("EVENT"));
        assert!(known("Seagrove Beach Waffles").is_none());
        let p = place("Macon").unwrap();
        assert_eq!(p.country, "US");
        assert!(place("Tokyo").unwrap().population > 1_000_000);
        assert_eq!(company("Microsoft").map(|c| c.1), Some("MSFT"));
        assert_eq!(company("Apple Inc").map(|c| c.1), Some("AAPL"));
        assert_eq!(demonym("German"), Some("Germany"));
        assert!(common_rank("the").unwrap() < 20);
        assert!(common_rank("zorblax").is_none());
        assert_eq!(state("Ga."), Some("Georgia"));
        assert_eq!(state("N.J."), Some("New Jersey"));
    }
}
