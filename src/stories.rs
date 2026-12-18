//! Stories: AI-written articles that sum up a group of stored articles about
//! the same thing, with numbered citations of their sources.
//!
//! Three steps, all offline (never on the crawl path):
//!
//! 1. [`embed_new`] stores a vector of each new article's title and lead,
//!    from a local [Ollama](https://ollama.com) embedding model.
//! 2. [`group`] puts articles from different sites whose vectors are close
//!    into groups: one group, one story.
//! 3. [`write()`] has a local chat model write the story from the group's
//!    sources, and stores it with them in its own table.
//!
//! A story is always marked with the model that wrote it.

use std::collections::BTreeSet;
use std::time::Duration;

use serde_json::{Value, json};

use crate::db::{NewStory, Store, StoredArticle, StoryMetrics};
use crate::error::{Error, Result};

/// Where Ollama listens and which models to use.
#[derive(Debug, Clone)]
pub struct Ollama {
    pub url: String,
    pub embed_model: String,
    pub chat_model: String,
    http: reqwest::blocking::Client,
}

impl Default for Ollama {
    fn default() -> Self {
        Self::new("http://127.0.0.1:11434", "nomic-embed-text", "qwen3:4b")
    }
}

impl Ollama {
    pub fn new(url: &str, embed_model: &str, chat_model: &str) -> Self {
        Self {
            url: url.trim_end_matches('/').to_string(),
            embed_model: embed_model.to_string(),
            chat_model: chat_model.to_string(),
            http: reqwest::blocking::Client::builder()
                // A story takes a CPU a minute or two to write.
                .timeout(Duration::from_secs(600))
                .build()
                .expect("HTTP client"),
        }
    }

    fn post(&self, path: &str, body: &Value) -> Result<Value> {
        let r = self
            .http
            .post(format!("{}{path}", self.url))
            .header("Content-Type", "application/json")
            .body(body.to_string())
            .send()?;
        let status = r.status();
        let text = r.text()?;
        if !status.is_success() {
            return Err(Error::Llm(format!("{status}: {text}")));
        }
        Ok(serde_json::from_str(&text)?)
    }

    /// Vectors of the texts, in order.
    pub fn embed(&self, texts: &[String]) -> Result<Vec<Vec<f32>>> {
        let v = self.post(
            "/api/embed",
            &json!({"model": self.embed_model, "input": texts}),
        )?;
        let out: Vec<Vec<f32>> = v["embeddings"]
            .as_array()
            .map(|a| {
                a.iter()
                    .map(|e| {
                        e.as_array()
                            .map(|x| {
                                x.iter()
                                    .filter_map(Value::as_f64)
                                    .map(|f| f as f32)
                                    .collect()
                            })
                            .unwrap_or_default()
                    })
                    .collect()
            })
            .unwrap_or_default();
        if out.len() != texts.len() {
            return Err(Error::Llm("wrong number of embeddings".into()));
        }
        Ok(out)
    }

    /// The chat model's answer to the prompt.
    pub fn chat(&self, system: &str, prompt: &str) -> Result<String> {
        let v = self.post(
            "/api/chat",
            &json!({
                "model": self.chat_model,
                "stream": false,
                "think": false,
                // Room for every source: Ollama's default context is
                // smaller and drops the start of a longer prompt.
                "options": {"temperature": 0.2, "num_ctx": 8192},
                "messages": [
                    {"role": "system", "content": system},
                    {"role": "user", "content": prompt},
                ],
            }),
        )?;
        Ok(strip_thinking(v["message"]["content"].as_str().unwrap_or("")).to_string())
    }
}

/// The answer without a leading `<think>...</think>` block, which models
/// such as qwen3 write when the Ollama in use ignores `"think": false`.
fn strip_thinking(answer: &str) -> &str {
    let a = answer.trim();
    match a
        .strip_prefix("<think>")
        .and_then(|r| r.split_once("</think>"))
    {
        Some((_, rest)) => rest.trim(),
        None => a,
    }
}

/// The text an article is embedded by: its title and lead.
fn embed_text(a: &StoredArticle) -> String {
    let lead: String = if a.description.trim().is_empty() {
        a.body().chars().take(600).collect()
    } else {
        a.description.clone()
    };
    // nomic-embed-text wants the task as a prefix.
    format!("clustering: {}\n{}", a.title.trim(), lead.trim())
}

/// Embeds up to `limit` stored articles that have no vector yet, `batch` at
/// a time. Returns how many were embedded.
pub fn embed_new(store: &dyn Store, o: &Ollama, limit: u64, batch: usize) -> Result<usize> {
    let todo: Vec<StoredArticle> = store
        .without_vector(&o.embed_model, limit)?
        .into_iter()
        .filter(|a| !a.title.trim().is_empty())
        .collect();
    let mut n = 0;
    for chunk in todo.chunks(batch.max(1)) {
        let texts: Vec<String> = chunk.iter().map(embed_text).collect();
        for (a, v) in chunk.iter().zip(o.embed(&texts)?) {
            store.save_vector(a.id, &o.embed_model, &v)?;
            n += 1;
        }
    }
    Ok(n)
}

/// Cosine similarity of two vectors (0 when either is zero).
pub fn cosine(a: &[f32], b: &[f32]) -> f32 {
    let (mut dot, mut na, mut nb) = (0f32, 0f32, 0f32);
    for (x, y) in a.iter().zip(b) {
        dot += x * y;
        na += x * x;
        nb += y * y;
    }
    if na == 0.0 || nb == 0.0 {
        0.0
    } else {
        dot / (na.sqrt() * nb.sqrt())
    }
}

/// Groups articles about the same thing: an article joins the group whose
/// every member it is at least `threshold` similar to (complete linkage, so
/// a group cannot drift from one subject to another), else starts a group.
/// Only groups with articles from at least `min_sites` sites are kept, the
/// largest first; each group lists its articles newest first.
pub fn group(
    articles: &[(StoredArticle, Vec<f32>)],
    threshold: f32,
    min_sites: usize,
) -> Vec<Vec<usize>> {
    let mut groups: Vec<Vec<usize>> = Vec::new();
    for (i, (_, v)) in articles.iter().enumerate() {
        let best = groups
            .iter()
            .enumerate()
            .map(|(g, members)| {
                let worst = members
                    .iter()
                    .map(|&j| cosine(v, &articles[j].1))
                    .fold(f32::MAX, f32::min);
                (g, worst)
            })
            .filter(|&(_, s)| s >= threshold)
            .max_by(|a, b| a.1.total_cmp(&b.1));
        match best {
            Some((g, _)) => groups[g].push(i),
            None => groups.push(vec![i]),
        }
    }
    let mut kept: Vec<Vec<usize>> = groups
        .into_iter()
        .filter(|g| {
            g.iter()
                .map(|&i| articles[i].0.site.as_str())
                .collect::<BTreeSet<_>>()
                .len()
                >= min_sites
        })
        .collect();
    for g in &mut kept {
        g.sort_by(|&a, &b| articles[b].0.fetched_at.cmp(&articles[a].0.fetched_at));
    }
    kept.sort_by_key(|g| std::cmp::Reverse(g.len()));
    kept
}

const SYSTEM: &str = "You are a careful news editor. You write one short news \
article that sums up several source articles about the same event. Use only \
facts stated in the sources; add nothing from your own knowledge. Cite the \
source of each fact with its number in brackets, like [1] or [2][3]. Where \
sources disagree, say so and cite each side. Write plainly, without \
opinions or speculation.";

/// The prompt for a group: its sources, numbered in citation order.
fn prompt(sources: &[&StoredArticle]) -> String {
    let mut p = String::from(
        "Write a headline on the first line, then a blank line, then the \
         article in 2 to 5 short paragraphs.\n\nSources:\n",
    );
    for (i, a) in sources.iter().enumerate() {
        let text: String = a.body().chars().take(1500).collect();
        p.push_str(&format!(
            "\n[{}] {} ({}{})\n{}\n",
            i + 1,
            a.title.trim(),
            a.site,
            a.publish_date
                .as_deref()
                .map(|d| format!(", {d}"))
                .unwrap_or_default(),
            text.trim()
        ));
    }
    p
}

/// The most sources one story cites.
pub const MAX_SOURCES: usize = 6;

/// Writes the story of a group (indexes into `articles`) and stores it.
/// A story already stored with the same sources is not written again.
/// Returns its id, or `None` when it was up to date.
/// A group's key: its first stored article, so a story keeps its row as
/// newer articles join.
pub fn group_key(articles: &[(StoredArticle, Vec<f32>)], group: &[usize]) -> String {
    group
        .iter()
        .map(|&i| articles[i].0.id)
        .min()
        .unwrap_or_default()
        .to_string()
}

/// A group's metrics now.
pub fn metrics(articles: &[(StoredArticle, Vec<f32>)], group: &[usize]) -> StoryMetrics {
    let members: Vec<&(StoredArticle, Vec<f32>)> = group.iter().map(|&i| &articles[i]).collect();
    let now = chrono::Utc::now();
    let recent = members
        .iter()
        .filter(|(a, _)| now - a.fetched_at <= chrono::Duration::hours(VELOCITY_HOURS))
        .count();
    let dim = members.first().map_or(0, |(_, v)| v.len());
    let mut centre = vec![0f32; dim];
    for (_, v) in &members {
        for (c, x) in centre.iter_mut().zip(v) {
            *c += x;
        }
    }
    let cohesion = if members.is_empty() {
        0.0
    } else {
        members
            .iter()
            .map(|(_, v)| f64::from(cosine(v, &centre)))
            .sum::<f64>()
            / members.len() as f64
    };
    StoryMetrics {
        articles: members.len() as i64,
        sites: members
            .iter()
            .map(|(a, _)| a.site.as_str())
            .collect::<BTreeSet<_>>()
            .len() as i64,
        first_seen: members.iter().map(|(a, _)| a.fetched_at).min(),
        last_seen: members.iter().map(|(a, _)| a.fetched_at).max(),
        velocity: recent as f64 / VELOCITY_HOURS as f64,
        cohesion,
    }
}

/// Hours a story's velocity is measured over.
pub const VELOCITY_HOURS: i64 = 6;

/// Writes the story of a group (indexes into `articles`, newest first) from
/// its newest [`MAX_SOURCES`] articles, stores it under `key` (that of the
/// group's story when it has one, else [`group_key`]) and returns its id.
pub fn write(
    store: &dyn Store,
    opts: &Options,
    articles: &[(StoredArticle, Vec<f32>)],
    group: &[usize],
    key: String,
) -> Result<i64> {
    let o = &opts.ollama;
    let sources: Vec<&StoredArticle> = group
        .iter()
        .take(MAX_SOURCES)
        .map(|&i| &articles[i].0)
        .collect();
    let ids: Vec<i64> = sources.iter().map(|a| a.id).collect();
    let answer = o.chat(SYSTEM, &prompt(&sources))?;
    let (title, summary) = split_headline(&answer);
    if summary.is_empty() {
        return Err(Error::Llm("the model wrote no story".into()));
    }
    // The story is matched by its own headline and text, and its sources'
    // headlines.
    let heads: Vec<&str> = sources.iter().map(|a| a.title.as_str()).collect();
    let matches = opts
        .watch
        .matches_text(&format!("{title}\n{summary}\n{}", heads.join("\n")));
    let s = NewStory {
        key,
        title,
        summary,
        model: o.chat_model.clone(),
        matches,
        articles: group.len() as i64,
    };
    let id = store.save_story(&s, &ids)?;
    tag_story(store, o, id, &s.title, &s.summary, opts.topics)?;
    Ok(id)
}

/// Tags a story with its `n` best IPTC topics, from a vector of its own
/// headline and text.
pub fn tag_story(
    store: &dyn Store,
    o: &Ollama,
    id: i64,
    title: &str,
    summary: &str,
    n: usize,
) -> Result<()> {
    let tagger = crate::topics::Tagger::load(store, &o.embed_model)?;
    if tagger.is_empty() {
        return Ok(());
    }
    let text = format!("clustering: {title}\n{summary}");
    let v = o.embed(&[text])?.pop().unwrap_or_default();
    store.set_story_topics(id, &tagger.top(&v, n))
}

/// How stories are made: the `[stories]` settings.
#[derive(Debug, Clone)]
pub struct Options {
    pub ollama: Ollama,
    /// Group articles fetched in the last hours.
    pub hours: i64,
    /// How similar articles must be to share a story (0 to 1).
    pub threshold: f32,
    /// Sites a group needs to become a story.
    pub min_sites: usize,
    /// Most stories written in one run.
    pub per_run: usize,
    /// IPTC topics each story is tagged with.
    pub topics: usize,
    /// What users watch for: stories are matched against it, and the
    /// matching ones are reported in [`Report::matched`].
    pub watch: crate::watch::Watch,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            ollama: Ollama::default(),
            hours: 48,
            threshold: 0.8,
            min_sites: 2,
            per_run: 5,
            topics: 5,
            watch: crate::watch::Watch::default(),
        }
    }
}

/// What a [`run`] did.
#[derive(Debug, Clone, Default, serde::Serialize)]
pub struct Report {
    pub embedded: usize,
    pub tagged: usize,
    pub groups: usize,
    pub written: Vec<i64>,
    /// Stories whose metrics changed.
    pub updated: usize,
    /// Groups whose story the model failed to write.
    pub failed: usize,
    /// Stories written in this run that match the watch rules.
    pub matched: Vec<Matched>,
}

/// A story that matches watch rules, for notifying users.
#[derive(Debug, Clone, Default, serde::Serialize)]
pub struct Matched {
    pub id: i64,
    pub title: String,
    pub rules: Vec<String>,
    /// Its sources' URLs, in citation order.
    pub urls: Vec<String>,
}

/// Embeds new articles, tags them with topics, groups them and writes the
/// stories of up to `per_run` groups not written yet.
pub fn run(store: &dyn Store, opts: &Options) -> Result<Report> {
    let o = &opts.ollama;
    let mut r = Report {
        embedded: embed_new(store, o, 10_000, 16)?,
        ..Default::default()
    };
    crate::topics::embed_vocabulary(store, o)?;
    r.tagged = crate::topics::tag_new(store, o, 10_000, 2, 0.6)?;
    let since = chrono::Utc::now() - chrono::Duration::hours(opts.hours);
    let arts = store.vectors_since(since, &o.embed_model, 5_000)?;
    let groups = group(&arts, opts.threshold, opts.min_sites);
    r.groups = groups.len();
    let mut seen = BTreeSet::new();
    for g in &groups {
        let members: Vec<i64> = g.iter().map(|&i| arts[i].0.id).collect();
        // The group's story: by its key, else the one most of its articles
        // are in, so a story is not written again when its first article
        // leaves the window. Two groups of one run never share a story.
        let old = match store.story_by_key(&group_key(&arts, g))? {
            Some(s) => Some(s),
            None => store.story_of_articles(&members)?,
        }
        .filter(|s| !seen.contains(&s.id));
        if let Some(s) = &old {
            seen.insert(s.id);
        }
        // A new group gets its text; a story's text is rewritten once its
        // group has grown by half since.
        let due = old
            .as_ref()
            .is_none_or(|s| 2 * g.len() as i64 >= 3 * s.written_articles.max(1));
        let id = if due && r.written.len() < opts.per_run {
            let key = old
                .as_ref()
                .map_or_else(|| group_key(&arts, g), |s| s.key.clone());
            // One group the model fails on does not stop the others.
            let id = match write(store, opts, &arts, g, key) {
                Ok(id) => id,
                Err(e) => {
                    log::warn!("story of {} articles: {e}", g.len());
                    r.failed += 1;
                    if let Some(s) = &old {
                        store.update_story_metrics(s.id, &members, &metrics(&arts, g))?;
                    }
                    continue;
                }
            };
            seen.insert(id);
            r.written.push(id);
            if let Some((s, sources)) = store.story(id)?
                && !s.matches.is_empty()
            {
                r.matched.push(Matched {
                    id,
                    title: s.title,
                    rules: s.matches.lines().map(str::to_string).collect(),
                    urls: sources.into_iter().map(|a| a.url).collect(),
                });
            }
            Some(id)
        } else {
            old.map(|s| s.id)
        };
        // Metrics follow every group, written or not.
        if let Some(id) = id
            && store.update_story_metrics(id, &members, &metrics(&arts, g))?
        {
            r.updated += 1;
        }
    }
    Ok(r)
}

/// The headline (first line, without Markdown marks) and the rest.
fn split_headline(answer: &str) -> (String, String) {
    let answer = answer.trim();
    let (first, rest) = answer.split_once('\n').unwrap_or((answer, ""));
    let title = first
        .trim()
        .trim_start_matches('#')
        .trim()
        .trim_matches('*')
        .trim()
        .to_string();
    (title, rest.trim().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn art(id: i64, site: &str) -> StoredArticle {
        StoredArticle {
            id,
            url: format!("https://{site}/{id}"),
            canonical_url: String::new(),
            site: site.into(),
            title: format!("t{id}"),
            description: String::new(),
            authors: json!([]),
            publisher: String::new(),
            text: String::new(),
            summary: String::new(),
            keywords: json!([]),
            tags: json!([]),
            top_image: String::new(),
            images: json!([]),
            language: "en".into(),
            publish_date: None,
            article_score: None,
            kind: String::new(),
            review_status: String::new(),
            data: json!({}),
            html_gz: None,
            fetched_at: chrono::Utc::now(),
            updated_at: chrono::Utc::now(),
        }
    }

    #[test]
    fn groups_close_articles_from_several_sites() {
        let arts = vec![
            (art(1, "a.com"), vec![1.0, 0.0, 0.0]),
            (art(2, "b.com"), vec![0.95, 0.1, 0.0]),
            (art(3, "c.com"), vec![0.0, 1.0, 0.0]),
            (art(4, "a.com"), vec![0.0, 0.98, 0.1]),
            (art(5, "d.com"), vec![0.0, 0.0, 1.0]),
        ];
        let g = group(&arts, 0.9, 2);
        assert_eq!(g.len(), 2, "{g:?}");
        let ids: Vec<BTreeSet<i64>> = g
            .iter()
            .map(|g| g.iter().map(|&i| arts[i].0.id).collect())
            .collect();
        assert!(ids.contains(&BTreeSet::from([1, 2])));
        assert!(ids.contains(&BTreeSet::from([3, 4])));
        // One site alone is no story.
        assert!(
            group(
                &[arts[0].clone(), (art(9, "a.com"), vec![1.0, 0.0, 0.0])],
                0.9,
                2
            )
            .is_empty()
        );
    }

    #[test]
    fn headlines() {
        assert_eq!(
            split_headline("## **Storm hits** \n\nIt rained [1]."),
            ("Storm hits".into(), "It rained [1].".into())
        );
        assert!((cosine(&[1.0, 0.0], &[1.0, 0.0]) - 1.0).abs() < 1e-6);
        assert_eq!(cosine(&[0.0, 0.0], &[1.0, 0.0]), 0.0);
        assert_eq!(
            strip_thinking("<think>\nhmm\n</think>\n\nStorm hits\n\nIt rained [1]."),
            "Storm hits\n\nIt rained [1]."
        );
    }
}
