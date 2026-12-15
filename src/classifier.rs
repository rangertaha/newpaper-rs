//! Article classifier: how likely a parsed page is a news article rather
//! than a listing, video page, gallery, paywall, error page or ad.
//!
//! A logistic regression over a few features of the parsed page. It starts
//! from hand-set weights and is trained online by the reviews of people and
//! AI agents ([`Model::train`]), so the scores improve as reviews come in.
//! The model is stored with the site profiles ([`crate::Profiles`]).

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

/// What a page is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum PageKind {
    #[default]
    Article,
    /// A front page, section page or list of links.
    Listing,
    Video,
    Gallery,
    /// The text is behind a paywall or login.
    Paywall,
    /// An error, consent or bot check page.
    Error,
    Advertisement,
    Other,
}

impl PageKind {
    pub const ALL: &[PageKind] = &[
        PageKind::Article,
        PageKind::Listing,
        PageKind::Video,
        PageKind::Gallery,
        PageKind::Paywall,
        PageKind::Error,
        PageKind::Advertisement,
        PageKind::Other,
    ];

    pub fn as_str(&self) -> &'static str {
        match self {
            PageKind::Article => "article",
            PageKind::Listing => "listing",
            PageKind::Video => "video",
            PageKind::Gallery => "gallery",
            PageKind::Paywall => "paywall",
            PageKind::Error => "error",
            PageKind::Advertisement => "advertisement",
            PageKind::Other => "other",
        }
    }

    pub fn is_article(&self) -> bool {
        *self == PageKind::Article
    }
}

impl fmt::Display for PageKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for PageKind {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, String> {
        let s = s.trim().to_ascii_lowercase();
        PageKind::ALL
            .iter()
            .copied()
            .find(|k| k.as_str() == s || (s == "not_article" && *k == PageKind::Other))
            .ok_or_else(|| {
                let names: Vec<&str> = PageKind::ALL.iter().map(|k| k.as_str()).collect();
                format!("unknown kind {s:?}; one of {}", names.join(", "))
            })
    }
}

/// Measurements of a parsed page that the model scores.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Features {
    pub word_count: usize,
    pub sentence_count: usize,
    pub paragraph_count: usize,
    /// Share of the page's words inside links, 0 to 1.
    pub link_density: f64,
    pub og_type_article: bool,
    pub ld_json_article: bool,
    pub has_publish_date: bool,
    pub has_authors: bool,
    pub title_words: usize,
    /// [`crate::urls::valid_url`] of the URL.
    pub url_looks_like_article: bool,
    /// The URL has `/video`, `/gallery`... in it.
    pub media_url: bool,
    /// Article rate of the URL's shape on its site, 0.5 when unknown.
    pub site_pattern_rate: f64,
}

/// Names of the model inputs, in order.
pub const FEATURE_NAMES: &[&str] = &[
    "bias",
    "words",
    "sentences",
    "paragraphs",
    "link_density",
    "og_type_article",
    "ld_json_article",
    "publish_date",
    "authors",
    "title_words",
    "url_shape",
    "media_url",
    "site_history",
];

impl Features {
    /// The model inputs, scaled to roughly 0..1.
    pub fn vector(&self) -> Vec<f64> {
        let b = |x: bool| if x { 1.0 } else { 0.0 };
        vec![
            1.0,
            ((self.word_count as f64 + 1.0).ln() / 7.0).min(1.5),
            ((self.sentence_count as f64 + 1.0).ln() / 4.0).min(1.5),
            ((self.paragraph_count as f64 + 1.0).ln() / 3.0).min(1.5),
            self.link_density.clamp(0.0, 1.0),
            b(self.og_type_article),
            b(self.ld_json_article),
            b(self.has_publish_date),
            b(self.has_authors),
            (self.title_words as f64 / 10.0).min(1.5),
            b(self.url_looks_like_article),
            b(self.media_url),
            self.site_pattern_rate.clamp(0.0, 1.0) - 0.5,
        ]
    }
}

/// The classifier's verdict on a page.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Assessment {
    /// Probability that the page is an article, 0 to 1.
    pub score: f64,
    /// The inputs that moved the score most, e.g. `words +1.20`.
    pub reasons: Vec<String>,
}

/// Logistic regression weights and training counts.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Model {
    pub weights: Vec<f64>,
    /// Reviews trained on.
    pub trained: u64,
    /// Reviews where the model, before training, was right.
    pub agreed: u64,
    pub learning_rate: f64,
}

impl Default for Model {
    fn default() -> Self {
        // A page with ~500 words, 20 sentences, a date and an article-like
        // URL scores about 0.9; a link list with 50 words about 0.05.
        Model {
            weights: vec![
                -4.0, // bias
                3.0,  // words
                1.5,  // sentences
                0.5,  // paragraphs
                -4.0, // link_density
                1.0,  // og_type_article
                1.0,  // ld_json_article
                0.8,  // publish_date
                0.4,  // authors
                0.6,  // title_words
                0.8,  // url_shape
                -0.5, // media_url
                2.0,  // site_history
            ],
            trained: 0,
            agreed: 0,
            learning_rate: 0.1,
        }
    }
}

fn sigmoid(z: f64) -> f64 {
    1.0 / (1.0 + (-z).exp())
}

impl Model {
    fn fix_len(&mut self) {
        if self.weights.len() != FEATURE_NAMES.len() {
            *self = Model {
                trained: self.trained,
                agreed: self.agreed,
                ..Model::default()
            };
        }
    }

    /// Probability that a page with these features is an article, with the
    /// three biggest contributions.
    pub fn assess(&self, f: &Features) -> Assessment {
        let x = f.vector();
        let w = if self.weights.len() == x.len() {
            self.weights.clone()
        } else {
            Model::default().weights
        };
        let z: f64 = w.iter().zip(&x).map(|(a, b)| a * b).sum();
        let mut contrib: Vec<(f64, &str)> = w
            .iter()
            .zip(&x)
            .zip(FEATURE_NAMES)
            .skip(1)
            .map(|((a, b), n)| (a * b, *n))
            .filter(|(c, _)| c.abs() > 0.05)
            .collect();
        contrib.sort_by(|a, b| {
            b.0.abs()
                .partial_cmp(&a.0.abs())
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        Assessment {
            score: sigmoid(z),
            reasons: contrib
                .into_iter()
                .take(3)
                .map(|(c, n)| format!("{n} {c:+.2}"))
                .collect(),
        }
    }

    /// One gradient step towards `is_article` for a reviewed page.
    pub fn train(&mut self, f: &Features, is_article: bool) {
        self.fix_len();
        let x = f.vector();
        let p = self.assess(f).score;
        if (p >= 0.5) == is_article {
            self.agreed += 1;
        }
        self.trained += 1;
        let y = if is_article { 1.0 } else { 0.0 };
        // Smaller steps as reviews accumulate, but never below a floor.
        let lr = (self.learning_rate / (1.0 + self.trained as f64 / 500.0)).max(0.01);
        for (w, xi) in self.weights.iter_mut().zip(&x) {
            *w += lr * (y - p) * xi;
        }
    }

    /// Share of reviews the model got right before learning from them.
    pub fn agreement(&self) -> f64 {
        if self.trained == 0 {
            0.0
        } else {
            self.agreed as f64 / self.trained as f64
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn article() -> Features {
        Features {
            word_count: 600,
            sentence_count: 25,
            paragraph_count: 10,
            link_density: 0.05,
            og_type_article: true,
            has_publish_date: true,
            has_authors: true,
            title_words: 8,
            url_looks_like_article: true,
            site_pattern_rate: 0.5,
            ..Default::default()
        }
    }

    fn listing() -> Features {
        Features {
            word_count: 60,
            sentence_count: 2,
            paragraph_count: 1,
            link_density: 0.8,
            title_words: 2,
            site_pattern_rate: 0.5,
            ..Default::default()
        }
    }

    #[test]
    fn default_weights_separate() {
        let m = Model::default();
        assert!(
            m.assess(&article()).score > 0.85,
            "{:?}",
            m.assess(&article())
        );
        assert!(
            m.assess(&listing()).score < 0.1,
            "{:?}",
            m.assess(&listing())
        );
        assert!(!m.assess(&article()).reasons.is_empty());
    }

    #[test]
    fn learns_from_reviews() {
        let mut m = Model::default();
        // Reviewers say long video pages on this kind of URL are not articles.
        let mut video = article();
        video.media_url = true;
        video.og_type_article = false;
        let before = m.assess(&video).score;
        for _ in 0..200 {
            m.train(&video, false);
            m.train(&article(), true);
        }
        assert!(m.assess(&video).score < before);
        assert!(m.assess(&article()).score > 0.5);
        assert_eq!(m.trained, 400);
        assert!(m.agreement() > 0.0);
    }

    #[test]
    fn kinds() {
        assert_eq!("Listing".parse::<PageKind>().unwrap(), PageKind::Listing);
        assert_eq!("not_article".parse::<PageKind>().unwrap(), PageKind::Other);
        assert!("x".parse::<PageKind>().is_err());
        assert!(PageKind::Article.is_article());
        assert_eq!(PageKind::Paywall.to_string(), "paywall");
    }
}
