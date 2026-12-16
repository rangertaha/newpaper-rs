//! Settings for downloading and parsing.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use crate::blocks::BlockModel;
use crate::error::{Error, Result};
use crate::feedback::Profiles;
use crate::network::Fetcher;

/// Size limits a picture must meet to be chosen as the top image.
#[derive(Debug, Clone, PartialEq)]
pub struct TopImageSettings {
    pub min_width: u32,
    pub min_height: u32,
    pub min_area: u64,
    pub max_retries: u32,
}

impl Default for TopImageSettings {
    fn default() -> Self {
        TopImageSettings {
            min_width: 300,
            min_height: 200,
            min_area: 10_000,
            max_retries: 2,
        }
    }
}

/// Configuration for articles and sources. The defaults are newspaper4k's.
#[derive(Debug, Clone)]
pub struct Config {
    /// Articles with fewer words are not valid news articles.
    pub min_word_count: usize,
    /// Articles with fewer sentences are not valid news articles.
    pub min_sent_count: usize,
    /// Characters kept of the title.
    pub max_title: usize,
    /// Characters kept of the text.
    pub max_text: usize,
    /// Keywords kept by [`crate::Article::nlp`].
    pub max_keywords: usize,
    /// Authors kept.
    pub max_authors: usize,
    /// Characters kept of the summary.
    pub max_summary: usize,
    /// Sentences in the summary.
    pub max_summary_sent: usize,
    /// URLs remembered per news site when `memorize_articles` is on.
    pub max_file_memo: usize,
    pub top_image_settings: TopImageSettings,
    /// Skip articles already seen by an earlier [`crate::Source::build`].
    pub memorize_articles: bool,
    /// Section pages a [`crate::Source::build`] downloads, the most
    /// productive first.
    pub max_categories: usize,
    /// Feed candidates a [`crate::Source::build`] downloads to check; the
    /// rest are kept in [`crate::Source::unchecked_feeds`].
    pub max_feeds: usize,
    /// Whether a [`crate::Source::build`] looks for feeds and sitemaps.
    /// Off when they are known already and read on their own schedule.
    pub discover_feeds: bool,
    /// Do not cache the category URLs of news sites for a day.
    pub disable_category_cache: bool,
    /// Download candidate images to check their size for the top image.
    /// Off by default: images are kept as URLs (the page's `og:image` and
    /// similar give the top image).
    pub fetch_images: bool,
    /// Follow `<meta http-equiv="refresh">` redirects.
    pub follow_meta_refresh: bool,
    /// Allow requests to private, loopback and link-local addresses.
    pub allow_private_hosts: bool,
    /// Article HTML holds only basic formatting tags.
    pub clean_article_html: bool,
    /// Treat HTTP error statuses as failures.
    pub http_success_only: bool,
    language: String,
    use_meta_language: bool,
    /// Request headers. `User-Agent` is set by default.
    pub headers: BTreeMap<String, String>,
    /// Cookies sent with every request.
    pub cookies: BTreeMap<String, String>,
    /// Request timeout.
    pub request_timeout: Duration,
    /// Proxy URL for http and https requests.
    pub proxy: Option<String>,
    /// A PEM file of certificate authorities to trust besides the usual
    /// ones, such as a recording or inspecting proxy's.
    pub ca_certificate: Option<std::path::PathBuf>,
    /// Check TLS certificates.
    pub verify_ssl: bool,
    /// Least time between the starts of two requests to one host, raised
    /// by the host's robots.txt `Crawl-delay` (up to 10 s).
    pub host_delay: Duration,
    /// Most requests open at once to one site (its registrable domain:
    /// `www.` and `feeds.` count together); 0 for no limit.
    pub max_per_site: usize,
    /// How much the wait between two requests to one host varies at
    /// random, as a share of it: 0.5 draws each wait between half and one
    /// and a half times `host_delay` (the same on average), so requests do
    /// not come at a fixed beat. 0: fixed waits.
    pub host_delay_jitter: f64,
    /// Follow HTTP redirects.
    pub allow_redirects: bool,
    /// Threads for downloading the articles of a source.
    pub number_threads: usize,
    pub verbose: bool,
    /// Download content that is not text (PDF, images...).
    pub allow_binary_content: bool,
    /// Content types to skip, with the HTML to use for them instead.
    pub ignored_content_types_defaults: BTreeMap<String, String>,
    /// Check robots.txt before downloading the pages of a source.
    pub honor_robots_txt: bool,
    /// Keeps downloaded pages here ([`crate::http_cache`]); none when
    /// `None`, the library's default. The command line and newspaperd use
    /// `~/.cache/newspaper/http` unless `[http] cache = false`.
    pub http_cache: Option<std::path::PathBuf>,
    /// A cached page younger than this is used without asking the site;
    /// zero, the default, checks every time (a `304` uses the copy).
    pub cache_ttl: Duration,
    /// Most bytes the cache keeps.
    pub cache_max_bytes: u64,
    /// Downloads pages; [`crate::network::HttpFetcher`] when `None`.
    pub fetcher: Option<Arc<dyn Fetcher>>,
    /// What has been learned per site; shared by clones of the config.
    pub profiles: Profiles,
    /// The trained block model that picks the article text. Defaults to
    /// the model shipped with the crate; `None` keeps the heuristic text.
    pub block_model: Option<Arc<BlockModel>>,
}

/// The `User-Agent` setting that sends a current desktop browser's
/// User-Agent, one per site for the life of the process (the default).
pub const RANDOM_USER_AGENT: &str = "random";
/// The `User-Agent` setting that sends [`USER_AGENT`].
pub const NAMED_USER_AGENT: &str = "named";
/// The name robots.txt rules are looked up under, whatever is sent.
pub const ROBOTS_NAME: &str = "newspaper-rs";

/// The crawler's name, version and where to learn about it, as sites
/// expect a crawler to say who it is (`user_agent = "named"`).
pub const USER_AGENT: &str = concat!(
    "newspaper-rs/",
    env!("CARGO_PKG_VERSION"),
    " (+https://github.com/rangertaha/newspaper-rs)"
);

impl Default for Config {
    fn default() -> Self {
        let mut headers = BTreeMap::new();
        headers.insert("User-Agent".to_string(), RANDOM_USER_AGENT.to_string());
        Config {
            min_word_count: 300,
            min_sent_count: 7,
            max_title: 200,
            max_text: 100_000,
            max_keywords: 35,
            max_authors: 10,
            max_summary: 5000,
            max_summary_sent: 5,
            max_file_memo: 20_000,
            top_image_settings: TopImageSettings::default(),
            memorize_articles: true,
            max_categories: crate::source::MAX_CATEGORIES,
            discover_feeds: true,
            max_feeds: crate::source::MAX_FEEDS,
            disable_category_cache: false,
            fetch_images: false,
            follow_meta_refresh: false,
            allow_private_hosts: false,
            clean_article_html: true,
            http_success_only: true,
            language: "en".to_string(),
            use_meta_language: true,
            headers,
            cookies: BTreeMap::new(),
            request_timeout: Duration::from_secs(7),
            proxy: None,
            verify_ssl: true,
            host_delay: Duration::from_millis(500),
            max_per_site: 2,
            host_delay_jitter: 0.5,
            http_cache: None,
            cache_ttl: Duration::ZERO,
            cache_max_bytes: 1 << 30,
            ca_certificate: None,
            allow_redirects: true,
            number_threads: 10,
            verbose: false,
            allow_binary_content: false,
            ignored_content_types_defaults: BTreeMap::new(),
            honor_robots_txt: false,
            fetcher: None,
            profiles: Profiles::new(),
            block_model: BlockModel::shipped(),
        }
    }
}

impl Config {
    pub fn new() -> Self {
        Self::default()
    }

    /// The language articles are parsed in.
    pub fn language(&self) -> &str {
        &self.language
    }

    /// Sets the language (a two letter code). Once set, the language in an
    /// article's meta data is no longer used.
    pub fn set_language(&mut self, language: &str) -> Result<()> {
        if language.chars().count() != 2 || !crate::languages::is_available(language) {
            return Err(Error::Language(language.to_string()));
        }
        self.language = language.to_string();
        self.use_meta_language = false;
        Ok(())
    }

    /// Goes back to English and to the language in each article's meta data.
    pub fn reset_language(&mut self) {
        self.language = "en".to_string();
        self.use_meta_language = true;
    }

    /// True if an article's meta data language replaces [`Config::language`].
    pub fn use_meta_language(&self) -> bool {
        self.use_meta_language
    }

    /// Used while parsing, when the meta data names the language.
    pub(crate) fn set_detected_language(&mut self, language: &str) {
        self.language = language.to_string();
    }

    pub fn user_agent(&self) -> Option<&str> {
        self.headers.get("User-Agent").map(String::as_str)
    }

    /// Sets the User-Agent: [`RANDOM_USER_AGENT`] (`random`),
    /// [`NAMED_USER_AGENT`] (`named`) or the string to send.
    pub fn set_user_agent(&mut self, ua: &str) {
        let ua = if ua == NAMED_USER_AGENT {
            USER_AGENT
        } else {
            ua
        };
        self.headers
            .insert("User-Agent".to_string(), ua.to_string());
    }

    /// Builder-style language setter.
    pub fn with_language(mut self, language: &str) -> Result<Self> {
        self.set_language(language)?;
        Ok(self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn language() {
        let mut c = Config::new();
        assert!(c.use_meta_language());
        c.set_language("de").unwrap();
        assert_eq!(c.language(), "de");
        assert!(!c.use_meta_language());
        assert!(c.set_language("xx").is_err());
        assert!(c.set_language("english").is_err());
        c.reset_language();
        assert_eq!(c.language(), "en");
    }

    #[test]
    fn user_agent() {
        let mut c = Config::new();
        assert_eq!(c.user_agent(), Some(RANDOM_USER_AGENT));
        c.set_user_agent("named");
        assert!(c.user_agent().unwrap().starts_with("newspaper-rs/"));
        c.set_user_agent("x");
        assert_eq!(c.user_agent(), Some("x"));
    }
}
