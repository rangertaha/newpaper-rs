//! Last touches on the extracted fields, the same rules as the Go port's:
//! authors that are the site or a section, a title cut short, a
//! publication time without a zone, and labels, bylines, "read also"
//! links and promotions at the ends of the body.

use crate::dates::PublishDate;
use serde_json::Value;

/// Letters and digits of `s`, lower-cased: "Al Bayan" and "al-bayan" match.
fn key(s: &str) -> String {
    s.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

/// The authors without the site's or publisher's name, the domain's first
/// label ("24sata") or a section of the URL ("Nekrolog"); "&amp;amp;"
/// unescaped and "A & B" split.
pub fn authors(authors: &[String], url: &str, site_name: &str, publisher: &str) -> Vec<String> {
    let host = url
        .split("://")
        .nth(1)
        .unwrap_or(url)
        .split(['/', '?', '#'])
        .next()
        .unwrap_or("");
    let host = host.strip_prefix("www.").unwrap_or(host);
    let label = host.split('.').next().unwrap_or("");
    let path: Vec<String> = url
        .split("://")
        .nth(1)
        .unwrap_or("")
        .split(['?', '#'])
        .next()
        .unwrap_or("")
        .split('/')
        .skip(1)
        .map(key)
        .filter(|s| !s.is_empty())
        .collect();
    let not: Vec<String> = [site_name, publisher, label]
        .iter()
        .map(|s| key(s))
        .filter(|k| !k.is_empty())
        .collect();
    let mut out: Vec<String> = Vec::new();
    for a in authors {
        let mut a = a.clone();
        while a.contains("&amp;") {
            a = a.replace("&amp;", "&");
        }
        for part in a.split(" & ") {
            let part = part.trim();
            let k = key(part);
            if k.is_empty()
                || not.contains(&k)
                || (!part.contains(char::is_whitespace) && path.contains(&k))
                || out.iter().any(|o| key(o) == k)
            {
                continue;
            }
            out.push(part.to_string());
        }
    }
    out
}

/// The title, or og:title without the site's brand when the title was cut
/// short ("Nekrolog: Kjell Austin (1947").
pub fn title(title: &str, og_title: &str, site_name: &str) -> String {
    let opens = title.matches('(').count();
    let closes = title.matches(')').count();
    if opens <= closes || og_title.trim().is_empty() {
        return title.to_string();
    }
    let brand = key(site_name);
    let mut t = og_title.trim().to_string();
    for sep in [" | ", " - ", " – ", " — "] {
        if let Some((a, b)) = t.rsplit_once(sep)
            && !brand.is_empty()
            && key(b) == brand
        {
            t = a.trim().to_string();
        }
        if let Some((a, b)) = t.split_once(sep)
            && !brand.is_empty()
            && key(a) == brand
        {
            t = b.trim().to_string();
        }
    }
    t
}

/// A publication time written without a zone, set to the zoned
/// modification time when that is the same moment: at most 14 hours
/// away, a whole number of quarter hours apart, same minutes and seconds
/// ("2026-12-14T14:45:12" with "2026-12-14T20:45:12Z").
pub fn zoned(published: &PublishDate, modified: &[PublishDate]) -> Option<PublishDate> {
    use chrono::Timelike;
    if published.offset.is_some() {
        return None;
    }
    let p = published.datetime;
    if p.hour() == 0 && p.minute() == 0 && p.second() == 0 {
        // A bare date: nothing to correct.
        return None;
    }
    modified.iter().find_map(|m| {
        let off = m.offset?;
        // The modification time in UTC; the written time is local time
        // at UTC + offset when they are the same moment.
        let utc = m.datetime - chrono::Duration::seconds(off.local_minus_utc() as i64);
        let gap = (utc - p).num_seconds();
        (gap.abs() <= 14 * 3600
            && gap % 900 == 0
            && utc.minute() == p.minute()
            && utc.second() == p.second())
        .then(|| PublishDate {
            datetime: p,
            offset: chrono::FixedOffset::west_opt(gap as i32),
        })
    })
}

/// The modification times a page gives: article:modified_time,
/// og:updated_time, JSON-LD dateModified.
pub fn modified_times(meta: &serde_json::Map<String, Value>, ld: &[Value]) -> Vec<PublishDate> {
    let mut out = Vec::new();
    let mut push = |v: Option<&Value>| {
        if let Some(d) = v.and_then(Value::as_str).and_then(crate::dates::parse_date) {
            out.push(d);
        }
    };
    push(meta.get("article").and_then(|a| a.get("modified_time")));
    push(meta.get("og").and_then(|a| a.get("updated_time")));
    for o in ld {
        push(o.get("dateModified"));
        for g in o
            .get("@graph")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            push(g.get("dateModified"));
        }
    }
    out
}

const DATELINE_STARTS: &[&str] = &[
    "published",
    "updated",
    "publisert",
    "oppdatert",
    "publié",
    "mis à jour",
    "publicado",
    "actualizado",
    "atualizado",
    "veröffentlicht",
    "aktualisiert",
    "pubblicato",
    "aggiornato",
    "gepubliceerd",
    "bijgewerkt",
    "بقلم",
];

const BYLINE_STARTS: &[&str] = &["by ", "av ", "par ", "por ", "von ", "door ", "di "];

/// Markers of "read also" and paywall paragraphs; the body ends there.
const READ_MORE: &[&str] = &[
    "les også",
    "les hele saken",
    "lire aussi",
    "à lire aussi",
    "antes de que te vayas",
    "leia também",
    "leia mais",
    "lee también",
    "mehr zum thema",
    "lesen sie auch",
    "read more",
    "read also",
    "related:",
    "also read",
    "leggi anche",
    "lees ook",
];

/// Promotion phrases of a short paragraph near the ends.
const PROMO: &[&str] = &[
    "sur les réseaux sociaux",
    "suivez-nous",
    "preferred source on google",
    "personnalisez votre actualité",
    "follow us on",
    "subscribe to our",
    "sign up for our",
    "abonnez-vous",
    "síguenos",
    "siga-nos",
    "folgen sie uns",
    "seguici su",
];

const PUNCT: &[char] = &[
    '.', '!', '?', ':', ';', ',', '"', '«', '»', '…', '“', '”', '؟', '،', '。',
];

fn words(p: &str) -> usize {
    p.split_whitespace().count()
}

/// A bare label: a section or tag name ("Meninger", "Fotball / Mjøndalen IF").
fn is_label(p: &str) -> bool {
    words(p) <= 3 && p.chars().count() <= 40 && !p.contains(PUNCT)
}

fn is_dateline(p: &str) -> bool {
    let l = p.trim().to_lowercase();
    if words(&l) > 10 {
        return false;
    }
    if DATELINE_STARTS.iter().any(|s| l.starts_with(s)) {
        return true;
    }
    BYLINE_STARTS.iter().any(|s| {
        l.strip_prefix(s)
            .is_some_and(|r| (1..=5).contains(&words(r)) && !r.contains(['.', '!', '?']))
    })
}

fn read_more_marker(p: &str) -> bool {
    let l = p.trim().to_lowercase();
    READ_MORE.iter().any(|m| {
        l.strip_prefix(m).is_some_and(|r| {
            let r = r.trim();
            r.is_empty() || r.starts_with(':') || words(r) <= 4
        })
    })
}

fn promo(p: &str) -> bool {
    let l = p.to_lowercase();
    words(p) <= 40 && PROMO.iter().any(|m| l.contains(m))
}

/// The body without labels, a kicker repeating the title, datelines and
/// bylines at its head, and "read also" links, paywall notes, tags and
/// promotions at its tail.
pub fn body(text: &str, title: &str) -> String {
    let sep = if text.contains("\n\n") { "\n\n" } else { "\n" };
    let mut ps: Vec<&str> = text
        .split(sep)
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .collect();
    if ps.len() < 3 {
        return text.to_string();
    }
    let title_key = key(title);
    // Head: labels, a kicker ("Nekrolog: <title>"), datelines in the first
    // four paragraphs, promotions in the first two.
    let mut i = 0;
    let mut head = 0;
    while i < ps.len() && ps.len() - i > 2 {
        let p = ps[i];
        let kicker = p
            .split_once(':')
            .is_some_and(|(a, b)| words(a) <= 3 && !title_key.is_empty() && key(b) == title_key);
        let drop = (i == head && is_label(p))
            || kicker
            || key(p) == title_key
            || (i < 4 && is_dateline(p))
            || (i < 2 && promo(p));
        if drop {
            ps.remove(i);
            head = i;
        } else if i >= 4 {
            break;
        } else {
            i += 1;
        }
    }
    // Tail: cut at a "read also" marker in the last third, then trailing
    // labels and promotions, until nothing changes.
    loop {
        let n = ps.len();
        let from = n - n / 3;
        if let Some(j) = (from..n).find(|&j| read_more_marker(ps[j]))
            && j >= 2
        {
            ps.truncate(j);
        }
        while ps.len() > 2 && ps.last().is_some_and(|p| is_label(p)) {
            ps.pop();
        }
        let n2 = ps.len();
        let tail_start = n2.saturating_sub(3);
        let mut k = n2;
        while k > tail_start.max(2) {
            k -= 1;
            if promo(ps[k]) {
                ps.remove(k);
            }
        }
        if ps.len() == n {
            break;
        }
    }
    ps.join(sep)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn authors_that_are_the_site_or_a_section() {
        let a = authors(
            &["Nekrolog".into(), "Kari Nordmann".into()],
            "https://www.aftenposten.no/nekrolog/i/pMA7WW/x",
            "Aftenposten",
            "",
        );
        assert_eq!(a, ["Kari Nordmann"]);
        let a = authors(
            &["البيان".into()],
            "https://www.albayan.ae/economy/1571819",
            "البيان",
            "",
        );
        assert!(a.is_empty());
        let a = authors(
            &["24sata".into(), "Veronika Miloševski".into()],
            "https://www.24sata.hr/show/x",
            "",
            "",
        );
        assert_eq!(a, ["Veronika Miloševski"]);
        let a = authors(
            &["Ann Lee &amp;amp; Bo Ek".into()],
            "https://x.example/a",
            "X",
            "",
        );
        assert_eq!(a, ["Ann Lee", "Bo Ek"]);
    }

    #[test]
    fn a_title_cut_short_takes_og_title() {
        assert_eq!(
            title(
                "Nekrolog: Kjell Austin (1947",
                "Kjell Austin forble språklig veldig fra Lom | Aftenposten",
                "Aftenposten"
            ),
            "Kjell Austin forble språklig veldig fra Lom"
        );
        assert_eq!(title("A (whole) title", "Other", "X"), "A (whole) title");
    }

    #[test]
    fn a_time_without_a_zone_takes_the_modified_ones() {
        let p = crate::dates::parse_date("2026-12-14T14:45:12").unwrap();
        let m = crate::dates::parse_date("2026-12-14T20:45:12Z").unwrap();
        let z = zoned(&p, &[m]).unwrap();
        assert_eq!(z.offset.unwrap().local_minus_utc(), -6 * 3600);
        let other = crate::dates::parse_date("2026-12-14T20:47:00Z").unwrap();
        assert!(zoned(&p, &[other]).is_none());
        let day = crate::dates::parse_date("2026-12-14").unwrap();
        assert!(zoned(&day, &[m]).is_none());
    }

    #[test]
    fn labels_bylines_and_promotions_at_the_ends() {
        let text = "Meninger\n\nA-magasinet\n\nNekrolog: Kjell Austin forble språklig veldig fra Lom\n\n\
                    Han vokste opp i Lom og ble lærer. Han skrev mye.\n\n\
                    Han flyttet til Oslo i 1970. Der ble han.\n\n\
                    Han syntes nesten ikke, men han var der.\n\n\
                    Les hele saken med abonnement";
        let b = body(text, "Kjell Austin forble språklig veldig fra Lom");
        assert!(b.starts_with("Han vokste opp"), "{b}");
        assert!(b.ends_with("han var der."), "{b}");
        let text = "بقلم: عصام كاظم\n\nلكل مقيم في دبي قصة ملهمة.\n\nحين يقارن الناس صور دبي.\n\nوهذا ما يجعل الثقة.";
        assert!(body(text, "x").starts_with("لكل مقيم"));
        let text = "Amazon multiplie les opérations.\n\nLe prix baisse encore.\n\nLivraison gratuite.\n\n\
                    20 Minutes Guide d'Achat est aussi sur les réseaux sociaux ! Suivez-nous pour ne rien rater.";
        assert!(body(text, "x").ends_with("Livraison gratuite."));
    }
}
