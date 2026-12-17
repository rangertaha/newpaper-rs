//! The publish date, scored by where it was found: the URL, JSON-LD,
//! `<time>` tags, meta tags and date elements.

use chrono::{Duration, Local, Utc};
use serde_json::Value;

use super::{PUBLISH_DATE_META_INFO, PUBLISH_DATE_TAGS};
use crate::dates::{PublishDate, parse_date};
use crate::dom::Document;
use crate::parsers;
use crate::urls::STRICT_DATE_RE;

fn value_date(v: &Value) -> Option<PublishDate> {
    v.as_str().and_then(parse_date)
}

/// The most likely publish date of the article at `url`.
pub fn extract(url: &str, doc: &Document) -> Option<PublishDate> {
    let mut matches: Vec<(PublishDate, i32)> = Vec::new();

    if let Ok(Some(m)) = STRICT_DATE_RE.find(url)
        && !slug_number(m.as_str())
        && let Some(d) = parse_date(m.as_str())
    {
        matches.push((d, 10));
    }

    for obj in parsers::get_ld_json_objects(doc, doc.root()) {
        if let Some(graph) = obj.get("@graph") {
            for item in graph.as_array().into_iter().flatten() {
                if let Some(d) = item.get("datePublished").and_then(value_date) {
                    matches.push((d, 10));
                }
            }
        } else if let Some(o) = obj.as_object() {
            for (k, v) in o {
                if k == "datePublished" {
                    if let Some(d) = value_date(v) {
                        matches.push((d, 9));
                    }
                } else if k == "dateCreated"
                    && let Some(d) = value_date(v)
                {
                    matches.push((d, 7));
                }
            }
        }
    }

    let published = parsers::ci_regex(r"published|\x08on:");
    for t in parsers::tags(doc, doc.root(), "time") {
        if let Some(d) = doc.attr(t, "datetime").and_then(parse_date) {
            let label = doc.leading_text(t).unwrap_or("");
            let score = if published.is_match(label) { 8 } else { 5 };
            matches.push((d, score));
        }
    }

    let mut candidates = Vec::new();
    for name in PUBLISH_DATE_META_INFO {
        for n in parsers::get_metatags(doc, name) {
            candidates.push((n, "content"));
        }
    }
    for (attr, value, content) in PUBLISH_DATE_TAGS {
        for n in parsers::by_attribs(doc, doc.root(), &[(attr, value)]) {
            candidates.push((n, *content));
        }
    }
    let today = Local::now().date_naive();
    for (node, attr) in candidates {
        let Some(raw) = doc.attr(node, attr) else {
            continue;
        };
        let raw = html_escape::decode_html_entities(raw);
        if let Some(d) = parse_date(&raw) {
            let mut score = 6;
            if doc.tag(node) == "meta" {
                score += 1;
            }
            let days = (today - d.date()).num_days();
            if days < 0 {
                score -= 2;
            } else if days > 25 * 365 {
                score -= 1;
            }
            matches.push((d, score));
        }
    }
    // Not in the future: a date past the latest time anywhere now (UTC+14)
    // is an event's date, or a misread one.
    let latest = Utc::now().naive_utc() + Duration::hours(14);
    matches.retain(|(d, _)| match d.with_offset() {
        Some(t) => t.naive_utc() <= latest,
        None => d.datetime <= latest,
    });
    // Highest score first; the first found wins a tie.
    matches.sort_by_key(|m| std::cmp::Reverse(m.1));
    matches.first().map(|m| m.0)
}

/// Whether a URL date ends in a slug's leading number, not a day:
/// `/2026/12/29-lawyers-sworn-in/` is December 2026, its slug starting
/// with 29. A day after `/`-separated year and month is followed by `/`,
/// or ends the path.
fn slug_number(m: &str) -> bool {
    let t = m.trim_start_matches(|c: char| !c.is_ascii_digit());
    let parts: Vec<&str> = t.splitn(3, '/').collect();
    parts.len() == 3 && m.ends_with('-')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn url_beats_meta() {
        let doc = Document::parse(
            r#"<meta property="article:published_time" content="2014-01-02T00:00:00Z">"#,
        );
        let d = extract("http://cnn.com/2013/12/17/politics/x/index.html", &doc).unwrap();
        assert_eq!(d.to_iso(), "2013-12-17T00:00:00");
        let d = extract("http://cnn.com/politics/x", &doc).unwrap();
        assert_eq!(d.to_iso(), "2014-01-02T00:00:00+00:00");
    }

    #[test]
    fn ld_json_and_time() {
        let doc = Document::parse(
            r#"<script type="application/ld+json">{"dateCreated":"2015-05-05","datePublished":"2015-05-06"}</script>
               <time datetime="2015-05-07">x</time>"#,
        );
        assert_eq!(
            extract("http://a.com/x", &doc).unwrap().to_iso(),
            "2015-05-06T00:00:00"
        );
        assert!(extract("http://a.com/x", &Document::parse("<p>x</p>")).is_none());
    }

    #[test]
    fn a_slugs_leading_number_is_not_the_day() {
        let doc = Document::parse("<p>x</p>");
        let url = "https://www.affiches.fr/2026/12/29-avocats-ont-prete-serment/";
        assert!(extract(url, &doc).is_none());
        let d = extract("https://a.example/2026/12/09/avocats/", &doc).unwrap();
        assert_eq!(d.to_iso(), "2026-12-09T00:00:00");
    }

    #[test]
    fn future_dates_are_dropped() {
        let doc = Document::parse(
            r#"<meta property="article:published_time" content="2999-01-01T10:00:00Z">"#,
        );
        assert!(extract("https://a.example/x", &doc).is_none());
        let doc = Document::parse("<p>x</p>");
        assert!(extract("https://a.example/events/2999-12-20/sax-night/", &doc).is_none());
    }
}
