//! The article title, chosen between `<title>`, the longest `<h1>` and the
//! Open Graph and other meta titles.

use regex::Regex;

use crate::dom::Document;
use crate::languages::language_regex;
use crate::parsers;

const TITLE_META_INFO: &[&str] = &[
    "dc.title",
    "og:title",
    "headline",
    "articletitle",
    "article-title",
    "parsely-title",
    "title",
];

fn meta_title(doc: &Document) -> String {
    for name in TITLE_META_INFO {
        for m in parsers::get_metatags(doc, name) {
            let c = doc.attr(m, "content").unwrap_or("").trim();
            if !c.is_empty() {
                return c.to_string();
            }
        }
    }
    String::new()
}

/// Of the pieces of `title` split on `delimiter`, the one containing `hint`
/// or else the longest.
fn split_title(title: &str, delimiter: &str, hint: &str) -> String {
    let filter = Regex::new(r"[^a-zA-Z0-9 ]").unwrap();
    let hint = if hint.is_empty() {
        String::new()
    } else {
        filter.replace_all(hint, "").to_lowercase()
    };
    let pieces: Vec<&str> = title.split(delimiter).collect();
    let mut best_len = 0;
    let mut best = 0;
    for (i, piece) in pieces.iter().enumerate() {
        let current = piece.trim();
        if !hint.is_empty()
            && filter
                .replace_all(current, "")
                .to_lowercase()
                .contains(&hint)
        {
            best = i;
            break;
        }
        let len = current.chars().count();
        if len > best_len {
            best_len = len;
            best = i;
        }
    }
    pieces[best].replace("&raquo;", "»")
}

/// The title of the article in `doc`, or `""` without a `<title>` tag.
pub fn extract(doc: &Document, language: &str) -> String {
    let titles = parsers::tags(doc, doc.root(), "title");
    let Some(&title_el) = titles.first() else {
        return String::new();
    };
    let mut title_text = doc.text(title_el);
    let mut used_delimiter = false;

    let mut h1s: Vec<String> = parsers::tags(doc, doc.root(), "h1")
        .into_iter()
        .map(|h| doc.text(h))
        .collect();
    let mut title_h1 = String::new();
    if !h1s.is_empty() {
        // Longest first; stable for equal lengths.
        h1s.sort_by_key(|t| std::cmp::Reverse(t.chars().count()));
        title_h1 = h1s.swap_remove(0);
        if title_h1.split(' ').count() <= 2 {
            title_h1.clear();
        }
        title_h1 = title_h1.split_whitespace().collect::<Vec<_>>().join(" ");
    }
    let title_fb = meta_title(doc);

    let filter = Regex::new(&format!("[^{}]", language_regex(language))).unwrap();
    let norm = |s: &str| filter.replace_all(s, "").to_lowercase();
    let f_title = norm(&title_text);
    let f_h1 = norm(&title_h1);
    let f_fb = norm(&title_fb);

    if title_h1 == title_text
        || (!f_h1.is_empty() && f_h1 == f_fb)
        || (!f_h1.is_empty()
            && f_title.contains(&f_h1)
            && !f_fb.is_empty()
            && f_title.contains(&f_fb)
            && title_h1.chars().count() > title_fb.chars().count())
    {
        title_text = title_h1.clone();
        used_delimiter = true;
    } else if !f_fb.is_empty() && f_fb != f_title && f_title.starts_with(&f_fb) {
        title_text = title_fb.clone();
        used_delimiter = true;
    }

    if !used_delimiter {
        for d in ["|", "｜", "-", "_", "/", " » "] {
            if title_text.contains(d) {
                title_text = split_title(&title_text, d, &title_h1);
                break;
            }
        }
    }
    let mut title = title_text.replace("&#65533;", "");
    if f_h1 == norm(&title) {
        title = title_h1;
    }
    title.trim().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(html: &str) -> String {
        extract(&Document::parse(html), "en")
    }

    #[test]
    fn titles() {
        assert_eq!(t("<title>Test title</title>"), "Test title");
        assert_eq!(t("<title>Test page » Test title</title>"), "Test title");
        assert_eq!(
            t("<title>Test page &raquo; Test title</title>"),
            "Test title"
        );
        assert_eq!(
            t("<title>Test page and «something in quotes»</title>"),
            "Test page and «something in quotes»"
        );
        assert_eq!(t("<p>no title</p>"), "");
    }

    #[test]
    fn prefers_h1_and_meta() {
        let html = r#"<head><title>Big news story today | Site</title>
            <meta property="og:title" content="Big news story today"></head>
            <body><h1>Big news story today</h1></body>"#;
        assert_eq!(t(html), "Big news story today");
    }
}
