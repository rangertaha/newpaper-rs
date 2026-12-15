//! Keywords and an extractive summary, scored as in newspaper4k.

use std::sync::LazyLock;

use indexmap::IndexMap;
use regex::Regex;

use crate::text::StopWords;

const MEAN_SENTENCE_LEN: f64 = 20.0;
const SUMMARIZE_KEYWORD_COUNT: usize = 10;

/// The most frequent words of `text` that are not stop words, scored by
/// frequency: `count * 1.5 / words + 1`. Ties keep the order of first use.
pub fn keywords(text: &str, stopwords: &StopWords, max: Option<usize>) -> IndexMap<String, f64> {
    if text.is_empty() {
        return IndexMap::new();
    }
    let tokens = stopwords.tokenize(text);
    let num_words = tokens.len().max(1) as f64;
    let mut freq: IndexMap<String, usize> = IndexMap::new();
    for t in tokens.into_iter().filter(|t| !stopwords.contains(t)) {
        *freq.entry(t).or_default() += 1;
    }
    let mut v: Vec<(String, usize)> = freq.into_iter().collect();
    v.sort_by_key(|e| std::cmp::Reverse(e.1));
    if let Some(m) = max {
        v.truncate(m);
    }
    v.into_iter()
        .map(|(k, c)| (k, c as f64 * 1.5 / num_words + 1.0))
        .collect()
}

/// Abbreviations that do not end a sentence.
const ABBREVIATIONS: &[&str] = &[
    "mr", "mrs", "ms", "dr", "prof", "sr", "jr", "st", "mt", "inc", "ltd", "co", "corp", "vs",
    "etc", "e.g", "i.e", "u.s", "u.k", "u.n", "jan", "feb", "mar", "apr", "jun", "jul", "aug",
    "sep", "sept", "oct", "nov", "dec", "gov", "sen", "rep", "gen", "col", "lt", "sgt", "capt",
    "cmdr", "adm", "maj", "rev", "no", "vol", "pp", "fig", "est", "approx", "dept", "univ", "assn",
    "bros", "ft", "ave", "blvd", "rd",
];

/// Splits text into sentences on `.`, `!` and `?` followed by space and an
/// upper case letter, digit or quote, but not after abbreviations or
/// initials. Sentences of 10 characters or fewer are dropped.
pub fn split_sentences(text: &str) -> Vec<String> {
    static WS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[\n ]+").unwrap());
    let chars: Vec<char> = text.chars().collect();
    let mut out = Vec::new();
    let mut start = 0;
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if matches!(c, '.' | '!' | '?' | '\n') {
            let mut end = i + 1;
            // Closing quotes and brackets stay with the sentence.
            while end < chars.len() && "\"'”’)]»".contains(chars[end]) {
                end += 1;
            }
            let next_word = chars[end..].iter().position(|c| !c.is_whitespace());
            let boundary = if c == '\n' {
                end < chars.len() && chars[end] == '\n'
            } else {
                match next_word {
                    None => true,
                    Some(0) => false,
                    Some(off) => {
                        let n = chars[end + off];
                        n.is_uppercase() || n.is_ascii_digit() || "\"'“‘«(".contains(n)
                    }
                }
            };
            let abbreviation = c == '.' && {
                let word: String = chars[start..i]
                    .iter()
                    .rev()
                    .take_while(|c| !c.is_whitespace())
                    .collect::<Vec<_>>()
                    .into_iter()
                    .rev()
                    .collect();
                let w = word
                    .trim_start_matches(|c: char| !c.is_alphanumeric())
                    .to_lowercase();
                ABBREVIATIONS.contains(&w.as_str())
                    || (w.chars().count() == 1 && w.chars().all(char::is_alphabetic))
            };
            if boundary && !abbreviation {
                let s: String = chars[start..end].iter().collect();
                let s = s.trim();
                if !s.is_empty() {
                    out.push(s.to_string());
                }
                start = end;
                i = end;
                continue;
            }
        }
        i += 1;
    }
    let rest: String = chars[start..].iter().collect();
    if !rest.trim().is_empty() {
        out.push(rest.trim().to_string());
    }
    out.into_iter()
        .filter(|s| s.chars().count() > 10)
        .map(|s| WS.replace_all(&s, " ").to_string())
        .collect()
}

fn title_score(title: &[String], sentence: &[String], sw: &StopWords) -> f64 {
    let title: Vec<&String> = title.iter().filter(|w| !sw.contains(w)).collect();
    if title.is_empty() {
        return 0.0;
    }
    let hits = sentence
        .iter()
        .filter(|w| title.contains(w) && !sw.contains(w))
        .count();
    hits as f64 / title.len() as f64
}

fn length_score(len: usize) -> f64 {
    1.0 - (MEAN_SENTENCE_LEN - len as f64).abs() / MEAN_SENTENCE_LEN
}

fn position_score(i: usize, size: usize) -> f64 {
    let normalized = i as f64 / size as f64;
    const RANGES: &[(f64, f64)] = &[
        (1.0, 0.0),
        (0.9, 0.15),
        (0.8, 0.04),
        (0.7, 0.04),
        (0.6, 0.06),
        (0.5, 0.04),
        (0.4, 0.05),
        (0.3, 0.08),
        (0.2, 0.14),
        (0.1, 0.23),
        (0.0, 0.17),
    ];
    RANGES
        .iter()
        .find(|(r, _)| normalized > *r)
        .map_or(0.0, |(_, v)| *v)
}

fn sbs(words: &[String], keys: &IndexMap<String, f64>) -> f64 {
    if words.is_empty() || keys.is_empty() {
        return 0.0;
    }
    let s: f64 = words
        .iter()
        .map(|w| keys.get(w).copied().unwrap_or(0.0))
        .sum();
    s / words.len() as f64 / 10.0
}

fn dbs(words: &[String], keys: &IndexMap<String, f64>) -> f64 {
    if words.is_empty() || keys.is_empty() {
        return 0.0;
    }
    let found: Vec<(usize, f64, &String)> = words
        .iter()
        .enumerate()
        .filter_map(|(i, w)| keys.get(w).map(|s| (i, *s, w)))
        .collect();
    if found.is_empty() {
        return 0.0;
    }
    let mut sum = 0.0;
    let mut seen = std::collections::HashSet::new();
    for pair in found.windows(2) {
        let dif = (pair[1].0 - pair[0].0) as f64;
        sum += pair[0].1 * pair[1].1 / (dif * dif);
        seen.insert(pair[0].2);
    }
    seen.insert(found.last().unwrap().2);
    let k = seen.len() as f64 + 1.0;
    1.0 / (k * (k + 1.0)) * sum
}

/// The `max_sents` best sentences of `text`, in their original order.
pub fn summarize(title: &str, text: &str, sw: &StopWords, max_sents: usize) -> Vec<String> {
    if text.is_empty() || title.is_empty() || max_sents == 0 {
        return Vec::new();
    }
    let sentences = split_sentences(text);
    let keys = keywords(text, sw, Some(SUMMARIZE_KEYWORD_COUNT));
    let title_words = sw.tokenize(title);
    let count = sentences.len();
    let mut ranks: Vec<(usize, &String, f64)> = sentences
        .iter()
        .enumerate()
        .map(|(i, s)| {
            let words = sw.tokenize(s);
            let freq = (sbs(&words, &keys) + dbs(&words, &keys)) / 2.0 * 10.0;
            let score = (title_score(&title_words, &words, sw) * 1.5
                + freq * 2.0
                + length_score(words.len())
                + position_score(i + 1, count))
                / 4.0;
            (i, s, score)
        })
        .collect();
    ranks.sort_by(|a, b| b.2.partial_cmp(&a.2).unwrap_or(std::cmp::Ordering::Equal));
    ranks.truncate(max_sents);
    ranks.sort_by_key(|r| r.0);
    ranks.into_iter().map(|r| r.1.clone()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keyword_scores() {
        let sw = StopWords::new("en").unwrap();
        let k = keywords(
            "The economy is going to be good. Have a good day. Day by day.",
            &sw,
            Some(10),
        );
        let mut words: Vec<&String> = k.keys().collect();
        words.sort();
        assert_eq!(words, vec!["day", "economy", "good"]);
        assert!(k["day"] > k["economy"]);
    }

    #[test]
    fn sentences() {
        let s = split_sentences(
            "Mr. Smith went to Washington D.C. on Monday. He met Sen. Jones there! Was it fun? \"Yes,\" he said. Ok.",
        );
        assert_eq!(
            s,
            vec![
                "Mr. Smith went to Washington D.C. on Monday.",
                "He met Sen. Jones there!",
                "Was it fun?",
                "\"Yes,\" he said."
            ]
        );
    }

    #[test]
    fn summary() {
        let sw = StopWords::new("en").unwrap();
        let text = "Rust is a systems programming language. It is fast and memory safe. \
                    Many companies use Rust in production today. The weather was nice. \
                    Rust has a great package manager called Cargo.";
        let s = summarize("Why Rust is popular", text, &sw, 2);
        assert_eq!(s.len(), 2);
        assert!(s.iter().all(|x| x.contains("Rust")));
        assert!(summarize("", text, &sw, 2).is_empty());
    }
}
