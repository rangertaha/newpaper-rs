//! IPTC Media Topics: the news industry's taxonomy of subjects, about a
//! thousand topics under 17 top-level ones such as politics, economy or
//! conflict.
//!
//! Articles are tagged by similarity: each topic's label and definition is
//! embedded once, and an article gets the topics its vector is closest to,
//! with their broader topics. No labelled data is needed; labels from a
//! language model or reviews can be stored alongside (`source = "llm"`).
//!
//! The vocabulary is © IPTC (<https://iptc.org>), CC BY 4.0, from
//! <http://cv.iptc.org/newscodes/mediatopic/>.

use std::collections::HashMap;

use crate::db::{Store, Topic, vector_bytes, vector_from_bytes};
use crate::error::Result;
use crate::stories::{Ollama, cosine};

/// code, parent, label, definition; tab-separated, `#` comments.
pub const VOCABULARY: &str = include_str!("../resources/iptc/mediatopic.tsv");

/// The top-level topic (one of the 17 IPTC subjects) a topic code falls
/// under; the code itself for a top-level one, empty for an unknown one.
pub fn top_level(code: &str) -> String {
    static PARENT: std::sync::OnceLock<HashMap<String, String>> = std::sync::OnceLock::new();
    let parent = PARENT.get_or_init(|| {
        vocabulary()
            .into_iter()
            .map(|t| (t.code, t.parent))
            .collect()
    });
    let mut c = code;
    for _ in 0..10 {
        match parent.get(c) {
            Some(p) if !p.is_empty() => c = p,
            Some(_) => return c.to_string(),
            None => return String::new(),
        }
    }
    String::new()
}

/// The IPTC Media Topics, without vectors.
pub fn vocabulary() -> Vec<Topic> {
    let rows: Vec<(&str, &str, &str, &str)> = VOCABULARY
        .lines()
        .filter(|l| !l.starts_with('#') && !l.trim().is_empty())
        .filter_map(|l| {
            let mut f = l.splitn(4, '\t');
            Some((f.next()?, f.next()?, f.next()?, f.next().unwrap_or("")))
        })
        .collect();
    let parent: HashMap<&str, &str> = rows.iter().map(|r| (r.0, r.1)).collect();
    let level = |mut code: &str| {
        let mut n = 1;
        while let Some(&p) = parent.get(code).filter(|p| !p.is_empty()) {
            code = p;
            n += 1;
            if n > 10 {
                break;
            }
        }
        n
    };
    rows.iter()
        .map(|&(code, p, label, def)| Topic {
            code: code.into(),
            parent: p.into(),
            label: label.into(),
            definition: def.into(),
            level: level(code),
            model: String::new(),
            vector: Vec::new(),
        })
        .collect()
}

/// Stores the vocabulary with a vector of each topic from the embedding
/// model, unless it is stored already with that model. Returns how many
/// topics were embedded.
pub fn embed_vocabulary(store: &dyn Store, o: &Ollama) -> Result<usize> {
    let have: HashMap<String, String> = store
        .topics()?
        .into_iter()
        .map(|t| (t.code, t.model))
        .collect();
    let todo: Vec<Topic> = vocabulary()
        .into_iter()
        .filter(|t| have.get(&t.code) != Some(&o.embed_model))
        .collect();
    for chunk in todo.chunks(32) {
        let texts: Vec<String> = chunk.iter().map(topic_text).collect();
        let vecs = o.embed(&texts)?;
        let done: Vec<Topic> = chunk
            .iter()
            .zip(vecs)
            .map(|(t, v)| Topic {
                model: o.embed_model.clone(),
                vector: vector_bytes(&v),
                ..t.clone()
            })
            .collect();
        store.save_topics(&done)?;
    }
    Ok(todo.len())
}

/// The text a topic is embedded by, in the same task as articles.
fn topic_text(t: &Topic) -> String {
    format!("clustering: {}\n{}", t.label, t.definition)
}

/// Topics with their vectors, ready to tag with.
pub struct Tagger {
    topics: Vec<(Topic, Vec<f32>)>,
    parent: HashMap<String, String>,
}

impl Tagger {
    /// The stored topics embedded with the model.
    pub fn load(store: &dyn Store, model: &str) -> Result<Self> {
        let topics: Vec<(Topic, Vec<f32>)> = store
            .topics()?
            .into_iter()
            .filter(|t| t.model == model && !t.vector.is_empty())
            .map(|t| {
                let v = vector_from_bytes(&t.vector);
                (t, v)
            })
            .collect();
        let parent = topics
            .iter()
            .map(|(t, _)| (t.code.clone(), t.parent.clone()))
            .collect();
        Ok(Self { topics, parent })
    }

    pub fn is_empty(&self) -> bool {
        self.topics.is_empty()
    }

    /// The `n` topics closest to the vector, at any level, the best first.
    pub fn top(&self, v: &[f32], n: usize) -> Vec<(String, f64)> {
        let mut scored: Vec<(&Topic, f32)> = self
            .topics
            .iter()
            .map(|(t, tv)| (t, cosine(v, tv)))
            .collect();
        scored.sort_by(|a, b| b.1.total_cmp(&a.1));
        scored
            .into_iter()
            .take(n)
            .map(|(t, s)| (t.code.clone(), f64::from(s)))
            .collect()
    }

    /// The `k` topics closest to the vector that are at least `min`
    /// similar, the best first, each followed by its broader topics (with
    /// its score) not already listed.
    pub fn tag(&self, v: &[f32], k: usize, min: f32) -> Vec<(String, f64)> {
        let mut scored: Vec<(&Topic, f32)> = self
            .topics
            .iter()
            .map(|(t, tv)| (t, cosine(v, tv)))
            .filter(|&(_, s)| s >= min)
            .collect();
        scored.sort_by(|a, b| b.1.total_cmp(&a.1));
        let mut out: Vec<(String, f64)> = Vec::new();
        for (t, s) in scored.into_iter().take(k) {
            let mut code = t.code.clone();
            loop {
                if !out.iter().any(|(c, _)| *c == code) {
                    out.push((code.clone(), f64::from(s)));
                }
                match self.parent.get(&code).filter(|p| !p.is_empty()) {
                    Some(p) => code = p.clone(),
                    None => break,
                }
            }
        }
        out
    }
}

/// Tags up to `limit` articles that have vectors but no topics yet.
/// Returns how many were tagged.
pub fn tag_new(store: &dyn Store, o: &Ollama, limit: u64, k: usize, min: f32) -> Result<usize> {
    let tagger = Tagger::load(store, &o.embed_model)?;
    if tagger.is_empty() {
        return Ok(0);
    }
    let mut n = 0;
    for (a, v) in store.untagged(&o.embed_model, limit)? {
        let mut topics = tagger.tag(&v, k, min);
        if topics.is_empty() {
            // No topic is close enough: an empty code marks it as tagged,
            // so it is not looked at again every run.
            topics.push((String::new(), 0.0));
        }
        store.set_article_topics(a.id, &topics, "vector")?;
        n += 1;
    }
    Ok(n)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_vocabulary_has_17_top_level_topics() {
        let v = vocabulary();
        assert!(v.len() > 1000, "{}", v.len());
        let top: Vec<&Topic> = v.iter().filter(|t| t.level == 1).collect();
        assert_eq!(top.len(), 17);
        assert!(top.iter().any(|t| t.label == "conflict, war and peace"));
        // Every parent is in the vocabulary.
        assert!(
            v.iter()
                .filter(|t| !t.parent.is_empty())
                .all(|t| v.iter().any(|p| p.code == t.parent))
        );
    }

    #[test]
    fn tags_come_with_their_broader_topics() {
        let t = |code: &str, parent: &str| Topic {
            code: code.into(),
            parent: parent.into(),
            label: code.into(),
            definition: String::new(),
            level: 1,
            model: "m".into(),
            vector: Vec::new(),
        };
        let tagger = Tagger {
            topics: vec![
                (t("war", ""), vec![1.0, 0.0]),
                (t("ceasefire", "war"), vec![0.9, 0.1]),
                (t("sport", ""), vec![0.0, 1.0]),
            ],
            parent: [("ceasefire", "war"), ("war", ""), ("sport", "")]
                .into_iter()
                .map(|(a, b)| (a.to_string(), b.to_string()))
                .collect(),
        };
        let got: Vec<String> = tagger
            .tag(&[0.8, 0.2], 1, 0.5)
            .into_iter()
            .map(|(c, _)| c)
            .collect();
        assert_eq!(got, vec!["ceasefire", "war"]);
        assert!(
            tagger
                .tag(&[0.0, 1.0], 3, 0.99)
                .iter()
                .all(|(c, _)| c == "sport")
        );
    }
}
