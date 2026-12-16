//! The extractors that read each part of an article out of its HTML.

pub mod authors;
pub mod body;
pub mod categories;
pub mod cleanup;
pub mod images;
pub mod metadata;
pub mod pubdate;
pub mod title;
pub mod videos;

pub use body::BodyExtractor;
pub use images::ImageExtractor;
pub use metadata::Metadata;
pub use videos::Video;

use crate::dom::Document;
use crate::parsers::{self, Match};
use crate::urls;

/// Meta and JSON-LD names that hold a publish date.
pub(crate) const PUBLISH_DATE_META_INFO: &[&str] = &[
    "published_date",
    "published_time",
    "cXenseParse:publishtime",
    "pubdate",
    "publish_date",
    "PublishDate",
    "dcterms.created",
    "rnews:datePublished",
    "article:published_time",
    "prism.publicationDate",
    "displaydate",
    "OriginalPublicationDate",
    "og:published_time",
    "datePublished",
    "article_date_original",
    "article.published",
    "published_time_telegram",
    "sailthru.date",
    "date",
    "Date",
    "original-publish-date",
    "DC.date.issued",
    "dc.date",
    "DC.Date",
    "parsely-pub-date",
    "publishtime",
    "og:regDate",
    "publication_date",
    "uploadDate",
    "coverageEndTime",
    "publishdate",
    "publish-date",
    "publishedAtDate",
    "dcterms.date",
    "publishedDate",
    "creationDateTime",
    "pub_date",
    "updated_time",
    "og:updated_time",
    "datemodified",
    "last-modified",
    "Last-Modified",
    "DC.date.modified",
    "article:modified_time",
    "modified_time",
    "modifiedDateTime",
    "dc.dcterms.modified",
    "lastmod",
    "eomportal-lastUpdate",
];

/// `(attribute, value, attribute holding the date)` of elements that hold a
/// publish date.
pub(crate) const PUBLISH_DATE_TAGS: &[(&str, &str, &str)] = &[
    ("itemprop", "datePublished", "datetime"),
    ("pubdate", "pubdate", "datetime"),
    ("class", "entry-date", "datetime"),
    ("class", "article-date", "content"),
    ("class", "postInfoDate", "content"),
    ("class", "time", "content"),
    ("id", "date", "content"),
];

/// The `type` of links to feeds: RSS, Atom and JSON Feed.
pub const FEED_TYPES: [&str; 3] = [
    "application/rss+xml",
    "application/atom+xml",
    "application/feed+json",
];

/// The URLs of the feeds (RSS, Atom, JSON Feed) linked from the given
/// documents, made absolute.
pub fn feed_urls(source_url: &str, docs: &[&Document]) -> Vec<String> {
    let mut seen = indexmap::IndexSet::new();
    for doc in docs {
        for ty in FEED_TYPES {
            for e in parsers::get_tags(doc, doc.root(), None, &[("type", ty)], Match::Exact, false)
            {
                if let Some(h) = doc.attr(e, "href")
                    && !h.is_empty()
                {
                    seen.insert(h.to_string());
                }
            }
        }
    }
    let mut out = indexmap::IndexSet::new();
    for f in seen.into_iter().take(50) {
        out.insert(urls::prepare_url(&f, Some(source_url)));
    }
    out.into_iter().collect()
}
