//! Stop words, tokenizers and white space helpers.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, LazyLock, Mutex};

use regex::Regex;

use crate::error::{Error, Result};
use crate::languages::normalize_language_code;

include!(concat!(env!("OUT_DIR"), "/stopwords.rs"));

/// Characters that join the parts of a word ("don't", "e-mail"): kept
/// inside words, removed at their edges.
const CONTRACTION_SEPARATORS: &str = "-'`ʹʻʼʽʾʿˈˊ‘’‛′‵Ꞌꞌ";

static PUNCTUATION: LazyLock<Regex> = LazyLock::new(|| {
    // Unicode punctuation and ASCII punctuation, less the separators.
    Regex::new(r"[[\p{P}!-/:-@\[-`{-~]--[\-'`ʹʻʼʽʾʿˈˊ‘’‛′‵Ꞌꞌ]]").unwrap()
});

static WHITESPACE_RUN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\s+").unwrap());

/// Collapses runs of white space into one space and trims the ends.
pub fn inner_trim(value: &str) -> String {
    WHITESPACE_RUN.replace_all(value, " ").trim().to_string()
}

fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// The default tokenizer: punctuation becomes white space, contraction
/// characters are kept only between two letters, and the lowercased text
/// is split on white space.
pub fn default_tokenizer(text: &str) -> Vec<String> {
    let text = PUNCTUATION.replace_all(text, " ");
    let chars: Vec<char> = text.chars().collect();
    let is_sep = |c: char| CONTRACTION_SEPARATORS.contains(c);
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < chars.len() {
        if !is_sep(chars[i]) {
            out.push(chars[i]);
            i += 1;
            continue;
        }
        let start = i;
        while i < chars.len() && is_sep(chars[i]) {
            i += 1;
        }
        let run = i - start;
        let at_start = start == 0;
        let at_end = i == chars.len();
        let prev_nonword = start > 0 && !is_word_char(chars[start - 1]);
        let next_nonword = i < chars.len() && !is_word_char(chars[i]);
        if run >= 2 || at_start || at_end || prev_nonword || next_nonword {
            out.extend(std::iter::repeat_n(' ', run));
        } else {
            out.push(chars[start]);
        }
    }
    out.to_lowercase()
        .split_whitespace()
        .map(str::to_string)
        .collect()
}

/// `\w+|[^\w\s]+`, as nltk's `wordpunct_tokenize`.
fn wordpunct_tokenizer(text: &str) -> Vec<String> {
    static RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\w+|[^\w\s]+").unwrap());
    RE.find_iter(text).map(|m| m.as_str().to_string()).collect()
}

/// Splits on white space and on punctuation, which becomes its own token
/// (indic-nlp's `trivial_tokenize`). ASCII punctuation is removed first.
fn indic_tokenizer(text: &str) -> Vec<String> {
    static ASCII_PUNCT: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"[\s!-/:-@\[-`{-~]+").unwrap());
    let text = ASCII_PUNCT.replace_all(text, " ");
    let mut out = Vec::new();
    for word in text.split_whitespace() {
        let mut cur = String::new();
        for c in word.chars() {
            if PUNCTUATION.is_match(c.encode_utf8(&mut [0; 4])) || matches!(c, '।' | '॥') {
                if !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                }
                out.push(c.to_string());
            } else {
                cur.push(c);
            }
        }
        if !cur.is_empty() {
            out.push(cur);
        }
    }
    out
}

/// Burmese syllable tokenizer, from newspaper4k's `languages/my.py`.
fn burmese_tokenizer(text: &str) -> Vec<String> {
    static RE: LazyLock<fancy_regex::Regex> = LazyLock::new(|| {
        fancy_regex::Regex::new(r"(?:(?<!္)([က-ဪဿ၊-၏]|[၀-၉]+|[^က-၏]+)(?![ှျ]?[့္်]))").unwrap()
    });
    let marked = RE.replace_all(text, "𝕊$1");
    marked
        .trim_matches('𝕊')
        .split('𝕊')
        .map(str::to_string)
        .collect()
}

fn is_unspaced_script(c: char) -> bool {
    matches!(c as u32,
        0x0E00..=0x0E7F      // Thai
        | 0x3040..=0x30FF    // Hiragana, Katakana
        | 0x3100..=0x312F
        | 0x31A0..=0x31FF
        | 0x3400..=0x4DBF
        | 0x4E00..=0x9FFF    // CJK ideographs
        | 0xF900..=0xFAFF
        | 0x20000..=0x2FA1F)
}

/// Tokenizer for scripts written without spaces (Chinese, Japanese, Thai):
/// within such runs, the longest stop word at each position becomes a
/// token, and the characters between stop words are kept together.
fn segmenting_tokenizer(text: &str, words: &HashSet<String>, max_len: usize) -> Vec<String> {
    let mut out = Vec::new();
    for chunk in default_tokenizer(text) {
        let chars: Vec<char> = chunk.chars().collect();
        if !chars.iter().any(|&c| is_unspaced_script(c)) {
            out.push(chunk);
            continue;
        }
        let mut pending = String::new();
        let mut i = 0;
        while i < chars.len() {
            let mut matched = 0;
            for len in (1..=max_len.min(chars.len() - i)).rev() {
                let cand: String = chars[i..i + len].iter().collect();
                if words.contains(&cand) {
                    matched = len;
                    break;
                }
            }
            if matched > 0 {
                if !pending.is_empty() {
                    out.push(std::mem::take(&mut pending));
                }
                out.push(chars[i..i + matched].iter().collect());
                i += matched;
            } else {
                pending.push(chars[i]);
                i += 1;
            }
        }
        if !pending.is_empty() {
            out.push(pending);
        }
    }
    out
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tokenizer {
    Default,
    Segmenting,
    WordPunct,
    Indic,
    Burmese,
}

fn tokenizer_for(language: &str) -> Tokenizer {
    match language {
        "zh" | "ja" | "th" => Tokenizer::Segmenting,
        "ar" | "ko" => Tokenizer::WordPunct,
        "hi" | "bn" | "ne" | "ta" => Tokenizer::Indic,
        "my" => Tokenizer::Burmese,
        _ => Tokenizer::Default,
    }
}

/// Counts of the words and stop words in a text.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct WordStats {
    pub stop_word_count: usize,
    pub word_count: usize,
    pub stop_words: Vec<String>,
}

type StopSet = Arc<HashSet<String>>;

static CACHE: LazyLock<Mutex<HashMap<String, (StopSet, usize)>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// The stop words and tokenizer of one language.
#[derive(Debug, Clone)]
pub struct StopWords {
    language: String,
    words: StopSet,
    max_len: usize,
    tokenizer: Tokenizer,
}

impl StopWords {
    /// Loads the stop words of `language` (an ISO 639-1 code).
    pub fn new(language: &str) -> Result<Self> {
        let language = normalize_language_code(language).to_string();
        let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
        let (words, max_len) = match cache.get(&language) {
            Some(v) => v.clone(),
            None => {
                let file = STOPWORD_FILES
                    .iter()
                    .find(|(c, _)| *c == language)
                    .ok_or_else(|| Error::Language(language.clone()))?;
                let set: HashSet<String> = file
                    .1
                    .lines()
                    .map(|l| l.trim_end_matches('\r').to_string())
                    .filter(|l| !l.is_empty())
                    .collect();
                let max_len = set.iter().map(|w| w.chars().count()).max().unwrap_or(1);
                let v = (Arc::new(set), max_len);
                cache.insert(language.clone(), v.clone());
                v
            }
        };
        Ok(StopWords {
            tokenizer: tokenizer_for(&language),
            language,
            words,
            max_len,
        })
    }

    pub fn language(&self) -> &str {
        &self.language
    }

    pub fn contains(&self, word: &str) -> bool {
        self.words.contains(word)
    }

    pub fn words(&self) -> &HashSet<String> {
        &self.words
    }

    /// Splits `text` into words the way this language needs.
    pub fn tokenize(&self, text: &str) -> Vec<String> {
        match self.tokenizer {
            Tokenizer::Default => default_tokenizer(text),
            Tokenizer::Segmenting => segmenting_tokenizer(text, &self.words, self.max_len.min(8)),
            Tokenizer::WordPunct => wordpunct_tokenizer(text),
            Tokenizer::Indic => indic_tokenizer(text),
            Tokenizer::Burmese => burmese_tokenizer(text),
        }
    }

    /// Counts the words of `content` and the stop words among them.
    pub fn stopword_count(&self, content: &str) -> WordStats {
        if content.is_empty() {
            return WordStats::default();
        }
        let tokens = self.tokenize(content);
        let stop_words: Vec<String> = if self.language == "ko" {
            // Korean particles attach to the end of words.
            tokens
                .iter()
                .filter(|w| self.words.iter().any(|s| w.ends_with(s.as_str())))
                .cloned()
                .collect()
        } else {
            tokens
                .iter()
                .filter(|w| self.words.contains(*w))
                .cloned()
                .collect()
        };
        WordStats {
            stop_word_count: stop_words.len(),
            word_count: tokens.len(),
            stop_words,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trims() {
        assert_eq!(inner_trim("  a \n\t b\u{a0} c  "), "a b c");
    }

    #[test]
    fn default_tokens() {
        assert_eq!(
            default_tokenizer("Don't stop -- the e-mail's 'quoted' Text!"),
            vec!["don't", "stop", "the", "e-mail's", "quoted", "text"]
        );
    }

    #[test]
    fn counts_stop_words() {
        let sw = StopWords::new("en").unwrap();
        let s = sw.stopword_count("The cat is on the mat");
        assert_eq!(s.word_count, 6);
        assert!(s.stop_word_count >= 3);
    }

    #[test]
    fn unknown_language() {
        assert!(StopWords::new("xx").is_err());
    }

    #[test]
    fn chinese_segments() {
        let sw = StopWords::new("zh").unwrap();
        let toks = sw.tokenize("我们的国家");
        assert!(toks.len() > 1, "{toks:?}");
        assert!(sw.stopword_count("我们的国家").stop_word_count > 0);
    }

    #[test]
    fn other_tokenizers() {
        assert_eq!(wordpunct_tokenizer("abc, def"), vec!["abc", ",", "def"]);
        assert_eq!(indic_tokenizer("नमस्ते दुनिया।"), vec!["नमस्ते", "दुनिया", "।"]);
        assert!(!burmese_tokenizer("မြန်မာ").is_empty());
    }
}
