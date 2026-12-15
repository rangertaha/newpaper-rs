//! Extraction quality metrics, the same as newspaper4k's evaluation:
//! precision, recall and F1 of word 4-gram shingles, and corpus BLEU over
//! characters (as nltk computes it when given strings).

use std::collections::HashMap;
use std::sync::LazyLock;

use regex::Regex;
use serde::{Deserialize, Serialize};

/// Scores of one extracted text against the expected one.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct ShingleScore {
    /// True positives, false positives and false negatives, as shares.
    pub tp: f64,
    pub fp: f64,
    pub fn_: f64,
    pub accuracy: f64,
    pub precision: f64,
    pub recall: f64,
    pub f1: f64,
}

fn shingles(text: &str, n: usize) -> HashMap<Vec<String>, usize> {
    static TOKEN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\w+").unwrap());
    let toks: Vec<String> = TOKEN
        .find_iter(text)
        .map(|m| m.as_str().to_string())
        .collect();
    let mut out = HashMap::new();
    if toks.len() >= n {
        for w in toks.windows(n) {
            *out.entry(w.to_vec()).or_insert(0) += 1;
        }
    }
    out
}

fn precision(tp: f64, fp: f64, fn_: f64) -> f64 {
    if fp == 0.0 && fn_ == 0.0 {
        1.0
    } else if tp == 0.0 && fp == 0.0 {
        0.0
    } else {
        tp / (tp + fp)
    }
}

fn recall(tp: f64, fp: f64, fn_: f64) -> f64 {
    if fp == 0.0 && fn_ == 0.0 {
        1.0
    } else if tp == 0.0 && fn_ == 0.0 {
        0.0
    } else {
        tp / (tp + fn_)
    }
}

/// Compares the word 4-grams of `expected` and `extracted`.
pub fn shingle_score(expected: &str, extracted: &str) -> ShingleScore {
    let t = shingles(expected, 4);
    let p = shingles(extracted, 4);
    let (mut tp, mut fp, mut fn_) = (0.0, 0.0, 0.0);
    for key in t.keys().chain(p.keys().filter(|k| !t.contains_key(*k))) {
        let tc = *t.get(key).unwrap_or(&0) as f64;
        let pc = *p.get(key).unwrap_or(&0) as f64;
        tp += tc.min(pc);
        fp += (pc - tc).max(0.0);
        fn_ += (tc - pc).max(0.0);
    }
    let accuracy = if tp + fp + fn_ > 0.0 {
        tp / (tp + fp + fn_)
    } else {
        0.0
    };
    let s = tp + fp + fn_;
    if s > 0.0 {
        tp /= s;
        fp /= s;
        fn_ /= s;
    }
    let pr = precision(tp, fp, fn_);
    let rc = recall(tp, fp, fn_);
    let f1 = if pr + rc > 0.0 {
        2.0 * pr * rc / (pr + rc)
    } else {
        0.0
    };
    ShingleScore {
        tp,
        fp,
        fn_,
        accuracy,
        precision: pr,
        recall: rc,
        f1,
    }
}

/// Means over a corpus; F1 from the mean precision and recall.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct CorpusScore {
    pub accuracy: f64,
    pub precision: f64,
    pub recall: f64,
    pub f1: f64,
}

pub fn corpus_shingle(scores: &[ShingleScore]) -> CorpusScore {
    if scores.is_empty() {
        return CorpusScore::default();
    }
    let n = scores.len() as f64;
    let mean = |f: fn(&ShingleScore) -> f64| scores.iter().map(f).sum::<f64>() / n;
    let precision = mean(|s| s.precision);
    let recall = mean(|s| s.recall);
    CorpusScore {
        accuracy: mean(|s| s.accuracy),
        precision,
        recall,
        f1: if precision + recall > 0.0 {
            2.0 * precision * recall / (precision + recall)
        } else {
            0.0
        },
    }
}

fn char_ngrams(c: &[char], n: usize) -> HashMap<&[char], usize> {
    let mut m = HashMap::new();
    if c.len() >= n {
        for w in c.windows(n) {
            *m.entry(w).or_insert(0) += 1;
        }
    }
    m
}

/// Corpus BLEU-4 over characters with uniform weights and no smoothing,
/// as nltk's `corpus_bleu` with string inputs.
pub fn corpus_bleu(pairs: &[(String, String)]) -> f64 {
    let mut num = [0usize; 4];
    let mut den = [0usize; 4];
    let (mut hyp_len, mut ref_len) = (0usize, 0usize);
    for (reference, hypothesis) in pairs {
        let r: Vec<char> = reference.chars().collect();
        let h: Vec<char> = hypothesis.chars().collect();
        hyp_len += h.len();
        ref_len += r.len();
        for n in 1..=4 {
            let hn = char_ngrams(&h, n);
            let rn = char_ngrams(&r, n);
            num[n - 1] += hn
                .iter()
                .map(|(g, c)| (*c).min(*rn.get(g).unwrap_or(&0)))
                .sum::<usize>();
            den[n - 1] += (h.len() + 1).saturating_sub(n).max(1);
        }
    }
    if num.contains(&0) || hyp_len == 0 {
        return 0.0;
    }
    let log_p: f64 = (0..4)
        .map(|i| (num[i] as f64 / den[i] as f64).ln() * 0.25)
        .sum();
    let bp = if hyp_len > ref_len {
        1.0
    } else {
        (1.0 - ref_len as f64 / hyp_len as f64).exp()
    };
    bp * log_p.exp()
}

/// Sentence BLEU of one pair (nltk's `sentence_bleu`).
pub fn sentence_bleu(reference: &str, hypothesis: &str) -> f64 {
    corpus_bleu(&[(reference.to_string(), hypothesis.to_string())])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shingles_score() {
        let t = "one two three four five six";
        let s = shingle_score(t, t);
        assert_eq!(
            (s.precision, s.recall, s.f1, s.accuracy),
            (1.0, 1.0, 1.0, 1.0)
        );
        let s = shingle_score(t, "one two three four");
        assert_eq!(s.precision, 1.0);
        assert!((s.recall - 1.0 / 3.0).abs() < 1e-9);
        let s = shingle_score(t, "nothing alike at all here");
        assert_eq!(s.f1, 0.0);
        let c = corpus_shingle(&[shingle_score(t, t), shingle_score(t, "x")]);
        assert_eq!(c.precision, 0.5);
        assert_eq!(corpus_shingle(&[]), CorpusScore::default());
    }

    #[test]
    fn bleu() {
        assert!((sentence_bleu("the cat sat", "the cat sat") - 1.0).abs() < 1e-9);
        let b = sentence_bleu("the cat sat on the mat", "the cat sat");
        assert!(b > 0.0 && b < 1.0);
        assert_eq!(sentence_bleu("abc", ""), 0.0);
    }
}

/// One page of a benchmark data set.
#[derive(Debug, Clone)]
pub struct Sample {
    pub id: String,
    pub url: String,
    pub html: String,
    /// The expected article text.
    pub text: String,
    /// The site, used to keep pages of one site in the same fold.
    pub site: String,
}

/// Loads a data set in the ScrapingHub / newspaper4k format: a JSON object
/// of `{id: {url, articleBody}}` and a folder of `id.html` or
/// `id.html.gz` files.
pub fn load_dataset(
    ground_truth: &std::path::Path,
    html_dir: &std::path::Path,
) -> crate::Result<Vec<Sample>> {
    use std::io::Read;
    let gt: serde_json::Map<String, serde_json::Value> =
        serde_json::from_slice(&std::fs::read(ground_truth)?)?;
    let mut out = Vec::new();
    for (id, v) in gt {
        let gz = html_dir.join(format!("{id}.html.gz"));
        let raw = if gz.exists() {
            let mut d = flate2::read::GzDecoder::new(std::fs::File::open(&gz)?);
            let mut b = Vec::new();
            d.read_to_end(&mut b)?;
            b
        } else {
            match std::fs::read(html_dir.join(format!("{id}.html"))) {
                Ok(b) => b,
                Err(_) => continue,
            }
        };
        let url = v["url"].as_str().unwrap_or("").to_string();
        out.push(Sample {
            html: String::from_utf8_lossy(&raw).into_owned(),
            text: v["articleBody"].as_str().unwrap_or("").to_string(),
            site: crate::feedback::site_of(&url),
            url,
            id,
        });
    }
    out.sort_by(|a, b| a.id.cmp(&b.id));
    Ok(out)
}

/// Result of extracting a data set.
#[derive(Debug, Clone, Default, Serialize)]
pub struct Report {
    pub documents: usize,
    pub bleu: f64,
    pub corpus: CorpusScore,
    pub seconds: f64,
    /// `(id, url, f1)` of the worst pages.
    pub worst: Vec<(String, String, f64)>,
    /// Extracted texts by id.
    #[serde(skip)]
    pub texts: std::collections::BTreeMap<String, String>,
}

/// Extracts every sample with `config` (images are not fetched) and scores
/// the texts like newspaper4k's evaluation.
pub fn evaluate(samples: &[Sample], config: &crate::Config) -> Report {
    use rayon::prelude::*;
    let mut config = config.clone();
    config.fetch_images = false;
    // Pages must not learn from each other while being scored.
    config.profiles = crate::Profiles::disabled();
    let start = std::time::Instant::now();
    let texts: Vec<String> = samples
        .par_iter()
        .map(|s| {
            crate::article_with(&s.url, config.clone(), Some(&s.html))
                .map(|a| a.text)
                .unwrap_or_default()
        })
        .collect();
    let seconds = start.elapsed().as_secs_f64();
    score(samples, texts, seconds)
}

/// Scores extracted `texts` (in the order of `samples`).
pub fn score(samples: &[Sample], texts: Vec<String>, seconds: f64) -> Report {
    let scores: Vec<ShingleScore> = samples
        .iter()
        .zip(&texts)
        .map(|(s, t)| shingle_score(&s.text, t))
        .collect();
    let pairs: Vec<(String, String)> = samples
        .iter()
        .zip(&texts)
        .map(|(s, t)| (s.text.clone(), t.clone()))
        .collect();
    let mut worst: Vec<(String, String, f64)> = samples
        .iter()
        .zip(&scores)
        .map(|(s, sc)| (s.id.clone(), s.url.clone(), sc.f1))
        .collect();
    worst.sort_by(|a, b| a.2.total_cmp(&b.2));
    worst.truncate(10);
    Report {
        documents: samples.len(),
        bleu: corpus_bleu(&pairs),
        corpus: corpus_shingle(&scores),
        seconds,
        worst,
        texts: samples.iter().map(|s| s.id.clone()).zip(texts).collect(),
    }
}
