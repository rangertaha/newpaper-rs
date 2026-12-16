//! Watch rules: words, phrases and regular expressions a reader wants news
//! about.
//!
//! newspaperd checks each new article against them. A match is notified,
//! and every article checked teaches its site's profile which links tend to
//! lead to matches (see [`crate::Profiles::learn_interest`]). That ordering
//! then decides which links a crawl downloads first, which sections it
//! visits first and a level deeper, and how soon the site is crawled again.

use regex::{Regex, RegexBuilder};

use crate::{Article, Error, Result};

/// Most memory one compiled pattern may take.
const PATTERN_SIZE_LIMIT: usize = 1 << 20;

/// Compiled watch rules.
#[derive(Debug, Clone, Default)]
pub struct Watch {
    /// Lower case words and phrases, matched as whole words.
    keywords: Vec<String>,
    /// Case-insensitive regular expressions, and how they were written.
    patterns: Vec<(String, Regex)>,
}

/// True if `needle` is in `hay` as whole words (both in lower case).
pub fn contains_words(hay: &str, needle: &str) -> bool {
    let boundary = |c: Option<char>| c.is_none_or(|c| !c.is_alphanumeric());
    hay.match_indices(needle).any(|(i, m)| {
        boundary(hay[..i].chars().next_back()) && boundary(hay[i + m.len()..].chars().next())
    })
}

impl Watch {
    /// Rules from words or phrases (whole words, any case) and regular
    /// expressions (any case; `(?-i)` to match case). Errors on a pattern
    /// that does not compile, naming it.
    pub fn new<K, P>(keywords: K, patterns: P) -> Result<Self>
    where
        K: IntoIterator,
        K::Item: AsRef<str>,
        P: IntoIterator,
        P::Item: AsRef<str>,
    {
        // Each once, in their order (`dedup` drops only repeats in a row).
        let mut unique: Vec<String> = Vec::new();
        for k in keywords {
            let k = k.as_ref().trim().to_lowercase();
            if !k.is_empty() && !unique.contains(&k) {
                unique.push(k);
            }
        }
        let keywords = unique;
        let patterns = patterns
            .into_iter()
            .map(|p| p.as_ref().trim().to_string())
            .filter(|p| !p.is_empty())
            .map(|p| {
                RegexBuilder::new(&p)
                    .case_insensitive(true)
                    .size_limit(PATTERN_SIZE_LIMIT)
                    .dfa_size_limit(PATTERN_SIZE_LIMIT)
                    .build()
                    .map(|re| (p.clone(), re))
                    .map_err(|e| Error::Config(format!("watch pattern {p:?}: {e}")))
            })
            .collect::<Result<Vec<_>>>()?;
        Ok(Watch { keywords, patterns })
    }

    pub fn is_empty(&self) -> bool {
        self.keywords.is_empty() && self.patterns.is_empty()
    }

    /// The keywords, in lower case.
    pub fn keywords(&self) -> &[String] {
        &self.keywords
    }

    /// The patterns as written.
    pub fn patterns(&self) -> Vec<String> {
        self.patterns.iter().map(|(p, _)| p.clone()).collect()
    }

    /// The rules as matches name them: keywords as written in lower case,
    /// patterns between slashes.
    pub fn rules(&self) -> Vec<String> {
        self.keywords
            .iter()
            .cloned()
            .chain(self.patterns.iter().map(|(p, _)| format!("/{p}/")))
            .collect()
    }

    /// The rules `text` matches, in the order of [`Watch::rules`].
    pub fn matches_text(&self, text: &str) -> Vec<String> {
        if self.is_empty() {
            return Vec::new();
        }
        let lower = text.to_lowercase();
        let mut out: Vec<String> = self
            .keywords
            .iter()
            .filter(|k| contains_words(&lower, k))
            .cloned()
            .collect();
        out.extend(
            self.patterns
                .iter()
                .filter(|(_, re)| re.is_match(text))
                .map(|(p, _)| format!("/{p}/")),
        );
        out
    }

    /// The rules an article matches: in its title, description, text or
    /// keywords.
    pub fn matches(&self, a: &Article) -> Vec<String> {
        if self.is_empty() {
            return Vec::new();
        }
        self.matches_text(&format!(
            "{}\n{}\n{}\n{}\n{}",
            a.title,
            a.meta_description,
            a.text,
            a.keywords.join("\n"),
            a.meta_keywords.join("\n")
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words_and_patterns() {
        let w = Watch::new(
            ["Climate", "rate cut", "AI", " "],
            [r"\bCVE-\d{4}-\d+\b", r"(?-i)\bNASA\b"],
        )
        .unwrap();
        assert_eq!(
            w.rules(),
            [
                "climate",
                "rate cut",
                "ai",
                r"/\bCVE-\d{4}-\d+\b/",
                r"/(?-i)\bNASA\b/"
            ]
        );
        let mut a = Article::new("https://a.example/x").unwrap();
        a.title = "Central bank signals a RATE CUT".into();
        a.text = "Said nothing on the climate; cve-2024-3094 patched. Nasa said.".into();
        // "AI" is not in "said": whole words only. (?-i) keeps the case.
        assert_eq!(
            w.matches(&a),
            ["climate", "rate cut", r"/\bCVE-\d{4}-\d+\b/"]
        );
        a.keywords = vec!["ai".into(), "NASA".into()];
        assert_eq!(w.matches(&a).len(), 5);
        assert!(Watch::default().matches(&a).is_empty());
        let e = Watch::new(Vec::<String>::new(), ["(unclosed"])
            .unwrap_err()
            .to_string();
        assert!(e.contains("(unclosed"), "{e}");
    }

    #[test]
    fn keywords_repeated_anywhere_count_once() {
        let w = Watch::new(["climate", "flood", "Climate"], Vec::<String>::new()).unwrap();
        assert_eq!(w.rules(), ["climate", "flood"]);
        assert_eq!(w.matches_text("climate and flood"), ["climate", "flood"]);
    }
}
