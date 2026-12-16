//! How well the stored data is extracted: a report computed from the
//! database alone, without gold labels. Each figure is a share (0 to 1)
//! or a count, and each comes with what it measures.
//!
//! - Articles: whether the fields came out (title, date, authors, image,
//!   language, a full text) and whether they are sane (no date in the
//!   future, the text not the same as another page's, no cookie or
//!   subscription banner in it).
//! - URLs: of the links downloaded, how many turned out to be articles
//!   (the link classifier's precision), and how many were duplicates.
//! - Entities: whether each name is found in the text of the articles it
//!   was taken from (grounding), and how many look like junk.
//! - Topics: how many articles are tagged, and whether the tag agrees with
//!   the section the URL names (`/politics/`, `/sport/`...), a free label.
//!
//! Extraction against gold text is measured by `rnews eval` (Dragnet,
//! CleanEval).

use std::collections::BTreeMap;

use serde_json::{Value, json};

use crate::Result;
use crate::db::SqliteStore;

/// One measured figure.
fn metric(value: f64, about: &str) -> Value {
    json!({"value": (value * 1000.0).round() / 1000.0, "about": about})
}

/// Phrases of banners and boxes that are not the article.
const BOILERPLATE: &[&str] = &[
    "accept cookies",
    "cookie policy",
    "subscribe to our newsletter",
    "sign up for our newsletter",
    "all rights reserved",
    "javascript is disabled",
    "enable javascript",
    "click here to",
];

/// URL sections and the IPTC top-level topics they name.
const SECTIONS: &[(&str, &str)] = &[
    ("politics", "11000000"),
    ("business", "04000000"),
    ("economy", "04000000"),
    ("money", "04000000"),
    ("sport", "15000000"),
    ("sports", "15000000"),
    ("science", "13000000"),
    ("tech", "13000000"),
    ("technology", "13000000"),
    ("health", "07000000"),
    ("environment", "06000000"),
    ("climate", "06000000"),
    ("crime", "02000000"),
    ("culture", "01000000"),
    ("arts", "01000000"),
    ("entertainment", "01000000"),
    ("education", "05000000"),
    ("religion", "12000000"),
    ("weather", "17000000"),
];

/// The quality report of the store.
pub fn report(store: &SqliteStore) -> Result<Value> {
    let n = |sql: &str| store.sql_number(sql);
    let total = n("SELECT count(*) FROM articles WHERE kind = 'article'")?;
    let share = |sql: &str| -> Result<f64> { Ok(if total > 0.0 { n(sql)? / total } else { 0.0 }) };
    let w = "FROM articles WHERE kind = 'article'";
    let boiler: Vec<String> = BOILERPLATE
        .iter()
        .map(|p| format!("lower(text) LIKE '%{p}%'"))
        .collect();
    let articles = json!({
        "count": total,
        "title": metric(share(&format!("SELECT count(*) {w} AND length(title) >= 10"))?,
            "share with a title of 10+ characters"),
        "date": metric(share(&format!("SELECT count(*) {w} AND published IS NOT NULL AND published != ''"))?,
            "share with a publish date"),
        "date_in_future": metric(share(&format!("SELECT count(*) {w} AND published > strftime('%Y-%m-%dT%H:%M:%S', 'now', '+1 day')"))?,
            "share dated more than a day ahead: wrong dates (lower is better)"),
        "authors": metric(share(&format!("SELECT count(*) {w} AND authors IS NOT NULL AND authors NOT IN ('[]', 'null', '')"))?,
            "share with an author"),
        "publisher": metric(share(&format!("SELECT count(*) {w} AND publisher != ''"))?,
            "share with a publisher (JSON-LD, og:site_name or the domain)"),
        "author_entity": metric(share(&format!("SELECT count(*) {w} AND id IN (SELECT article FROM mentions WHERE role = 'author')"))?,
            "share with an author linked as an entity"),
        "image": metric(share(&format!("SELECT count(*) {w} AND image != ''"))?,
            "share with a top image"),
        "language": metric(share(&format!("SELECT count(*) {w} AND language != ''"))?,
            "share with a language"),
        "full_text": metric(share(&format!("SELECT count(*) {w} AND length(text) >= 1000"))?,
            "share with 1,000+ characters of text"),
        "short_text": metric(share(&format!("SELECT count(*) {w} AND length(text) < 300"))?,
            "share under 300 characters: likely a teaser, a paywall or a missed body (lower is better)"),
        "duplicate_text": metric(share(&format!(
            "SELECT count(*) {w} AND length(text) >= 300 AND substr(text, 1, 300) IN \
             (SELECT substr(text, 1, 300) FROM articles WHERE kind = 'article' AND length(text) >= 300 \
              GROUP BY 1 HAVING count(*) > 1)"))?,
            "share whose text begins as another's: one story kept twice, or a page template taken for the body (lower is better)"),
        "boilerplate": metric(share(&format!("SELECT count(*) {w} AND ({})", boiler.join(" OR ")))?,
            "share with a cookie, newsletter or rights banner in the text (lower is better)"),
        "median_words": n(&format!(
            "SELECT (length(text) - length(replace(text, ' ', ''))) AS words {w} ORDER BY words \
             LIMIT 1 OFFSET (SELECT count(*) / 2 {w})"))?,
    });

    // URLs: from the crawl runs' counters.
    let runs = store.sql_json_counters(200)?;
    let c = |k: &str| runs.get(k).copied().unwrap_or(0.0);
    let downloaded = c("source.articles_downloaded").max(c("daemon.links_downloaded"));
    let kept = c("source.articles_kept").max(c("daemon.articles_saved"));
    let urls = json!({
        "crawls": runs.get("_runs").copied().unwrap_or(0.0),
        "links_found": n("SELECT coalesce(sum(found), 0) FROM crawls")?,
        "new_articles": n("SELECT coalesce(sum(fresh), 0) FROM crawls")?,
        "article_precision": metric(if downloaded > 0.0 { kept / downloaded } else { 0.0 },
            "of the links downloaded (last 200 crawls), the share that were articles: the link classifier's precision"),
        "canonical_duplicates": metric(share(&format!(
            "SELECT count(*) {w} AND canonical != '' AND canonical IN \
             (SELECT canonical FROM articles WHERE canonical != '' GROUP BY 1 HAVING count(*) > 1)"))?,
            "share stored under two URLs of one canonical page (lower is better)"),
        "counters": runs,
    });

    // Entities: grounded when the name is in a linked article's text.
    let ents = n("SELECT count(*) FROM entities WHERE articles > 0")?;
    let links = n("SELECT count(*) FROM (SELECT * FROM mentions WHERE role = '' LIMIT 2000)")?;
    let grounded = n(
        "SELECT count(*) FROM (SELECT * FROM mentions WHERE role = '' LIMIT 2000) ae \
         JOIN entities e ON e.id = ae.entity JOIN articles a ON a.id = ae.article \
         WHERE instr(lower(a.title || ' ' || a.text), lower(e.name)) > 0",
    )?;
    let junk = n(
        "SELECT count(*) FROM entities WHERE articles > 0 AND (length(name) < 3 \
         OR name GLOB '*[0-9][0-9][0-9]*' OR name = lower(name) \
         OR (length(name) - length(replace(name, ' ', ''))) > 5)",
    )?;
    let entities = json!({
        "count": ents,
        "grounded": metric(if links > 0.0 { grounded / links } else { 0.0 },
            "share of article-entity links whose name is in the article's title or text: precision of extraction"),
        "junk": metric(if ents > 0.0 { junk / ents } else { 0.0 },
            "share of names that look wrong: under 3 characters, long numbers, all lower case, over 6 words (lower is better)"),
        "with_description": metric(if ents > 0.0 { n("SELECT count(*) FROM entities WHERE articles > 0 AND description != ''")? / ents } else { 0.0 },
            "share with a description"),
        "per_article": if total > 0.0 { n("SELECT count(*) FROM mentions")? / total } else { 0.0 },
        "by_type": store.sql_groups("SELECT type, count(*) FROM entities WHERE articles > 0 GROUP BY 1")?,
    });

    // Topics: coverage, and agreement with the URL's section.
    let tagged = n("SELECT count(DISTINCT owner) FROM topics WHERE kind = 'article'")?;
    let mut agree = 0.0;
    let mut checked = 0.0;
    for (section, code) in SECTIONS {
        let base = format!(
            "FROM articles a WHERE a.kind = 'article' AND a.url LIKE '%/{section}/%' \
             AND a.id IN (SELECT owner FROM topics WHERE kind = 'article')"
        );
        checked += n(&format!("SELECT count(*) {base}"))?;
        agree += n(&format!(
            "SELECT count(*) {base} AND a.id IN (SELECT owner FROM topics WHERE kind = 'article' AND code = '{code}')"
        ))?;
    }
    let topics = json!({
        "tagged": metric(if total > 0.0 { tagged / total } else { 0.0 }, "share of articles with an IPTC topic"),
        "per_article": if tagged > 0.0 { n("SELECT count(*) FROM topics WHERE kind = 'article'")? / tagged } else { 0.0 },
        "section_agreement": metric(if checked > 0.0 { agree / checked } else { 0.0 },
            "of tagged articles under a section URL (/politics/, /sport/...), the share tagged with that section's topic: accuracy against a free label"),
        "section_checked": checked,
    });

    Ok(json!({
        "articles": articles,
        "urls": urls,
        "entities": entities,
        "topics": topics,
    }))
}

/// The report as text, one figure a line.
pub fn text(r: &Value) -> String {
    let mut out = String::new();
    for part in ["articles", "urls", "entities", "topics"] {
        out.push_str(&format!("{part}\n"));
        if let Some(m) = r[part].as_object() {
            for (k, v) in m {
                match v {
                    Value::Object(o) if o.contains_key("value") => out.push_str(&format!(
                        "  {k:<22} {:>7}  {}\n",
                        v["value"],
                        v["about"].as_str().unwrap_or("")
                    )),
                    Value::Number(x) => out.push_str(&format!("  {k:<22} {x:>7}\n")),
                    _ => {}
                }
            }
        }
    }
    out
}

/// Sums of the crawl runs' counters, with `_runs` their number.
pub(crate) fn add_counters(acc: &mut BTreeMap<String, f64>, metrics: &Value) {
    if let Some(c) = metrics["counters"].as_object() {
        for (k, v) in c {
            *acc.entry(k.clone()).or_default() += v.as_f64().unwrap_or(0.0);
        }
    }
    *acc.entry("_runs".into()).or_default() += 1.0;
}
