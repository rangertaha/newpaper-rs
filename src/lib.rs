//! News article discovery and extraction, a Rust port of
//! [newspaper4k](https://github.com/AndyTheFactory/newspaper4k).
//!
//! ```no_run
//! let mut article = newspaper::article("https://edition.cnn.com/2023/10/29/sport/nfl-week-8-how-to-watch-spt-intl/index.html", None)?;
//! println!("{}\n{:?}\n{:?}", article.title, article.authors, article.publish_date);
//! article.nlp()?;
//! println!("{:?}\n{}", article.keywords, article.summary);
//! # Ok::<(), newspaper::Error>(())
//! ```
//!
//! Extraction is a [`Pipeline`] of [`Extractor`] steps that can be
//! extended or replaced, HTTP goes through a [`Fetcher`], and storage
//! through [`db::Store`] (feature `db`). What the library learns about each
//! site, from its own metrics and from the feedback of people and AI
//! agents, is kept in [`Profiles`] and used by every stage.

pub mod article;
pub mod blocks;
pub mod classifier;
pub mod cleaners;
#[cfg(feature = "client")]
pub mod client;
pub mod config;
pub mod config_file;
#[cfg(feature = "daemon")]
pub mod daemon;
pub mod dates;
pub mod dns;
pub mod dom;
pub mod error;
pub mod eval;
pub mod extractors;
pub mod feedback;
pub mod feeds;
pub mod flow;
pub mod frontier;
#[cfg(feature = "db")]
pub mod gazetteer;
pub mod givennames;
pub mod help;
pub mod http_cache;
#[cfg(feature = "db")]
pub mod insight;
#[cfg(feature = "db")]
pub mod interests;
pub mod languages;
pub mod learn;
#[cfg(feature = "db")]
pub mod linkcache;
pub mod load;
pub mod mcp;
pub mod metrics;
pub mod network;
pub mod neural;
pub mod nlp;
#[cfg(feature = "daemon")]
pub mod notify;
pub mod output;
pub mod parsers;
pub mod paths;
pub mod pipeline;
#[cfg(feature = "db")]
pub mod profiles;
#[cfg(feature = "db")]
pub mod quality;
#[cfg(feature = "db")]
pub mod resolve;
pub mod rules;
pub mod selector;
#[cfg(feature = "daemon")]
pub mod server;
pub mod sitemap;
pub mod sites;
pub mod source;
pub mod spans;
pub mod text;
pub mod textcache;
#[cfg(feature = "db")]
pub mod typeprior;
pub mod urls;
pub mod watch;
#[cfg(feature = "daemon")]
pub mod writer;

#[cfg(feature = "db")]
pub mod backfill;
#[cfg(feature = "db")]
pub mod db;
#[cfg(feature = "db")]
pub mod stories;
#[cfg(feature = "db")]
pub mod topics;

pub use article::{Article, DownloadState, LearnReport};
pub use classifier::{Assessment, Features, Model, PageKind};
pub use config::Config;
pub use dates::PublishDate;
pub use error::{Error, Result};
pub use feedback::{CleaningRules, Feedback, Profiles, SiteProfile};
pub use network::{FetchRequest, FetchResponse, Fetcher, HttpFetcher};
pub use pipeline::{Extractor, ParseState, Pipeline};
pub use source::Source;

/// The version of this crate.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Feed of trending searches used by [`hot`].
pub const TRENDING_URL: &str = "https://trends.google.com/trending/rss";

/// Downloads and parses the article at `url`. `language` (a two letter
/// code) turns off the language detection from the page.
pub fn article(url: &str, language: Option<&str>) -> Result<Article> {
    let mut config = Config::default();
    if let Some(l) = language {
        config.set_language(l)?;
    }
    article_with(url, config, None)
}

/// Like [`article()`] with a configuration, and with `input_html` used
/// instead of downloading when given.
pub fn article_with(url: &str, config: Config, input_html: Option<&str>) -> Result<Article> {
    let mut a = Article::with_config(url, config)?;
    match input_html {
        Some(h) => a.download_html(h),
        None => a.download(),
    };
    a.parse()?;
    Ok(a)
}

/// Builds a news [`Source`]: its categories, feeds and article list. With
/// `dry` nothing is downloaded.
pub fn build(
    url: &str,
    config: Config,
    dry: bool,
    only_homepage: bool,
    only_in_path: bool,
) -> Result<Source> {
    let mut s = Source::new(url, config)?;
    if !dry {
        s.build(None, only_homepage, only_in_path)?;
    }
    Ok(s)
}

/// The text of an article page, without downloading anything or reading
/// the title, authors or dates.
pub fn fulltext(html: &str, language: &str) -> Result<String> {
    let sw = text::StopWords::new(language)?;
    let mut doc = dom::Document::parse(html);
    let r = extractors::BodyExtractor::new(&sw).extract(&mut doc);
    let Some((mut cdoc, node)) = r.complemented else {
        return Ok(String::new());
    };
    cleaners::clean(&mut cdoc, node);
    let (text, _) = output::OutputFormatter::new(&sw, true).format(&cdoc, node, "");
    Ok(text)
}

/// `(code, name)` of the supported languages.
pub fn languages() -> Vec<(&'static str, &'static str)> {
    languages::valid_languages()
}

/// Home pages of popular news sites.
pub fn popular_urls() -> Vec<String> {
    include_str!("../resources/misc/popular_sources.txt")
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(|l| format!("http://{l}"))
        .collect()
}

/// Trending search terms from Google Trends.
pub fn hot() -> Result<Vec<String>> {
    let rss = network::get_html(TRENDING_URL, &Config::default())?;
    let doc = dom::Document::parse(&rss);
    Ok(doc
        .find_all(doc.root(), "item")
        .into_iter()
        .filter_map(|i| doc.find_all(i, "title").first().map(|&t| doc.text(t)))
        .filter(|t| !t.is_empty())
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn helpers() {
        assert!(popular_urls().len() > 100);
        assert!(languages().iter().any(|(c, _)| *c == "en"));
        let html = "<html><body><div><p>This is the first paragraph of the story and it has a lot of the words that we need in it.</p><p>This is the second paragraph and it is just as long as the first one was, or so they say.</p></div></body></html>";
        let t = fulltext(html, "en").unwrap();
        assert!(t.contains("first paragraph"));
        assert!(fulltext(html, "xx").is_err());
        assert!(article("not a url", Some("xx")).is_err());
    }
}
