//! Client of newspaperd's gRPC interface (feature `daemon`).
//!
//! [`Client`] blocks, for programs without an async runtime; it runs each
//! call on a runtime of its own. Async programs can use [`AsyncClient`], the
//! generated tonic client, with the messages of [`pb`].
//!
//! newspaperd listens on loopback addresses only, so a client runs on the
//! same machine.
//!
//! ```no_run
//! use newspaper::client::{ArticleQuery, Client};
//!
//! let mut c = Client::connect("127.0.0.1:7171")?;
//! println!("{} articles", c.status()?.articles);
//! for a in c.list_articles(&ArticleQuery { text: "storm".into(), ..Default::default() })? {
//!     println!("{} {}", a.id, a.title);
//! }
//! let full = c.get_article(1)?.expect("stored");
//! println!("{}", full.text);
//! # Ok::<(), newspaper::Error>(())
//! ```

use tonic::transport::Channel;

pub use crate::daemon::pb;
use crate::{Error, Feedback, Result};

/// The generated async client.
pub type AsyncClient = pb::newspaperd_client::NewspaperdClient<Channel>;

/// What [`Client::list_articles`] returns: all filters are optional.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ArticleQuery {
    /// Words to find in the title, description and text.
    pub text: String,
    pub site: Option<String>,
    pub kind: Option<String>,
    /// `pending`, `reviewed` or `rejected`.
    pub review_status: Option<String>,
    /// 0 for the server's default (50); at most 1000.
    pub limit: u64,
    pub offset: u64,
}

/// `host:port` or a URL, as an `http://` URL.
pub fn endpoint(addr: &str) -> String {
    if addr.contains("://") {
        addr.to_string()
    } else {
        format!("http://{addr}")
    }
}

/// The address in the configuration files (`listen` in `[daemon]`), or
/// [`crate::daemon::DEFAULT_LISTEN`].
pub fn default_address() -> String {
    let file = crate::config_file::ConfigFile::load(None)
        .map(|(f, _)| f)
        .unwrap_or_default();
    endpoint(
        file.daemon
            .listen
            .as_deref()
            .unwrap_or(crate::daemon::DEFAULT_LISTEN),
    )
}

fn status_error(s: tonic::Status) -> Error {
    Error::Daemon(match s.code() {
        tonic::Code::Unavailable => format!("newspaperd is not reachable: {}", s.message()),
        _ => s.message().to_string(),
    })
}

/// A [`Feedback`] as a review message.
pub fn review_message(fb: &Feedback) -> pb::Review {
    pb::Review {
        url: fb.url.clone(),
        source: fb.source.clone(),
        is_article: fb.is_article,
        kind: fb.kind.map(|k| k.as_str().to_string()).unwrap_or_default(),
        corrections: fb.corrections.clone().into_iter().collect(),
        selectors: fb.selectors.clone().into_iter().collect(),
        remove_selectors: fb.cleaning.remove_selectors.clone(),
        strip_patterns: fb
            .cleaning
            .strip_patterns
            .iter()
            .flat_map(|(field, ps)| {
                ps.iter().map(move |p| pb::StripPattern {
                    field: field.clone(),
                    pattern: p.clone(),
                })
            })
            .collect(),
        rating: fb.rating.map(u32::from).unwrap_or(0),
        note: fb.note.clone(),
    }
}

/// A blocking client of newspaperd.
pub struct Client {
    rt: tokio::runtime::Runtime,
    inner: AsyncClient,
    address: String,
}

impl std::fmt::Debug for Client {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Client")
            .field("address", &self.address)
            .finish()
    }
}

impl Client {
    /// Connects to `addr`: `127.0.0.1:7171` or `http://127.0.0.1:7171`.
    pub fn connect(addr: &str) -> Result<Self> {
        let address = endpoint(addr);
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|e| Error::Daemon(e.to_string()))?;
        let inner = rt
            .block_on(AsyncClient::connect(address.clone()))
            .map_err(|e| Error::Daemon(format!("not reachable at {address} ({e})")))?;
        Ok(Client { rt, inner, address })
    }

    /// Connects to the address of the configuration files, or the default.
    pub fn connect_default() -> Result<Self> {
        Self::connect(&default_address())
    }

    /// The URL connected to.
    pub fn address(&self) -> &str {
        &self.address
    }

    /// The async client this one wraps.
    pub fn as_async(&mut self) -> &mut AsyncClient {
        &mut self.inner
    }

    fn call<T, F>(&mut self, f: impl FnOnce(AsyncClient) -> F) -> Result<T>
    where
        F: std::future::Future<Output = std::result::Result<tonic::Response<T>, tonic::Status>>,
    {
        // The tonic client is a cheap handle on a shared channel.
        let c = self.inner.clone();
        self.rt
            .block_on(f(c))
            .map(tonic::Response::into_inner)
            .map_err(status_error)
    }

    /// The daemon and its sources.
    pub fn status(&mut self) -> Result<pb::StatusReply> {
        self.call(|mut c| async move { c.status(pb::StatusRequest {}).await })
    }

    /// Adds a news site to crawl, or changes its settings. `limit` 0 keeps
    /// the default.
    pub fn add_source(
        &mut self,
        url: &str,
        only_homepage: bool,
        limit: u32,
    ) -> Result<pb::SourceInfo> {
        let r = pb::AddSourceRequest {
            url: url.into(),
            only_homepage,
            limit,
        };
        self.call(|mut c| async move { c.add_source(r).await })
    }

    /// True if the source was there.
    pub fn remove_source(&mut self, url: &str) -> Result<bool> {
        let r = pb::RemoveSourceRequest { url: url.into() };
        Ok(self
            .call(|mut c| async move { c.remove_source(r).await })?
            .removed)
    }

    /// Crawls one source now, or all of them with `None`; the URLs queued.
    pub fn crawl_now(&mut self, url: Option<&str>) -> Result<Vec<String>> {
        let r = pb::CrawlNowRequest {
            url: url.unwrap_or_default().into(),
        };
        Ok(self
            .call(|mut c| async move { c.crawl_now(r).await })?
            .queued)
    }

    /// Stops scheduled crawls of one source, or of all with `None`.
    pub fn pause(&mut self, url: Option<&str>) -> Result<pb::StatusReply> {
        let r = pb::PauseRequest {
            url: url.unwrap_or_default().into(),
        };
        self.call(|mut c| async move { c.pause(r).await })
    }

    pub fn resume(&mut self, url: Option<&str>) -> Result<pb::StatusReply> {
        let r = pb::PauseRequest {
            url: url.unwrap_or_default().into(),
        };
        self.call(|mut c| async move { c.resume(r).await })
    }

    /// The daemon's metrics, as a report or in the Prometheus format.
    pub fn metrics(&mut self, prometheus: bool) -> Result<String> {
        let r = pb::MetricsRequest { prometheus };
        Ok(self.call(|mut c| async move { c.metrics(r).await })?.text)
    }

    /// Stored articles, newest first, without their text (`words` counts it).
    pub fn list_articles(&mut self, q: &ArticleQuery) -> Result<Vec<pb::Article>> {
        let r = pb::ListArticlesRequest {
            text: q.text.clone(),
            site: q.site.clone().unwrap_or_default(),
            kind: q.kind.clone().unwrap_or_default(),
            review_status: q.review_status.clone().unwrap_or_default(),
            limit: q.limit,
            offset: q.offset,
        };
        Ok(self
            .call(|mut c| async move { c.list_articles(r).await })?
            .articles)
    }

    /// Articles to review, the least certain first, without their text.
    pub fn review_queue(&mut self, offset: u64, limit: u64) -> Result<Vec<pb::Article>> {
        let r = pb::ReviewQueueRequest { limit, offset };
        Ok(self
            .call(|mut c| async move { c.review_queue(r).await })?
            .articles)
    }

    /// A stored article with its text; `None` if there is none with this id.
    pub fn get_article(&mut self, id: i64) -> Result<Option<pb::Article>> {
        self.get(pb::GetArticleRequest {
            id,
            url: String::new(),
        })
    }

    pub fn get_article_by_url(&mut self, url: &str) -> Result<Option<pb::Article>> {
        self.get(pb::GetArticleRequest {
            id: 0,
            url: url.into(),
        })
    }

    fn get(&mut self, r: pb::GetArticleRequest) -> Result<Option<pb::Article>> {
        let c = self.inner.clone();
        match self.rt.block_on(async move {
            let mut c = c;
            c.get_article(r).await
        }) {
            Ok(a) => Ok(Some(a.into_inner())),
            Err(s) if s.code() == tonic::Code::NotFound => Ok(None),
            Err(s) => Err(status_error(s)),
        }
    }

    /// Reviews an article: the daemon stores the review, applies it to the
    /// article and learns from it.
    pub fn submit_review(&mut self, fb: &Feedback) -> Result<pb::ReviewReply> {
        let r = review_message(fb);
        self.call(|mut c| async move { c.submit_review(r).await })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Config, PageKind, Profiles};
    use std::sync::Arc;

    #[test]
    fn review_round_trips() {
        let mut fb = Feedback {
            url: "https://example.com/a".into(),
            source: "human:t".into(),
            is_article: Some(false),
            kind: Some(PageKind::Listing),
            rating: Some(2),
            note: "n".into(),
            ..Default::default()
        };
        fb.corrections.insert("title".into(), "T".into());
        fb.selectors.insert("title".into(), "h1".into());
        fb.cleaning.remove_selectors.push("div.ad".into());
        fb.cleaning
            .strip_patterns
            .insert("title".into(), vec![" \\| X$".into(), "^Y: ".into()]);
        let back = crate::daemon::review_feedback(review_message(&fb)).unwrap();
        assert_eq!(back, fb);

        let bad = pb::Review {
            url: "https://example.com/a".into(),
            rating: 9,
            ..Default::default()
        };
        assert!(crate::daemon::review_feedback(bad).is_err());
        let bad = pb::Review {
            url: "https://example.com/a".into(),
            kind: "nope".into(),
            ..Default::default()
        };
        assert!(crate::daemon::review_feedback(bad).is_err());
        assert!(crate::daemon::review_feedback(pb::Review::default()).is_err());
    }

    #[test]
    fn against_a_server() {
        let dir = std::env::temp_dir().join(format!("np-client-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let settings = crate::daemon::Settings {
            db: dir.join("a.db"),
            state: dir.join("sources.json"),
            ..Default::default()
        };
        let mut config = Config::default();
        config.profiles = Profiles::new();
        config.fetch_images = false;
        let d = crate::daemon::Daemon::new(settings, config.clone()).unwrap();
        // Two stored articles.
        for (url, file) in [
            (
                "https://edition.cnn.com/2013/11/27/travel/weather-thanksgiving/index.html",
                "cnn_article.html",
            ),
            (
                "https://www.wired.com/2016/01/the-best-tech-of-the-year/",
                "wired_001.html",
            ),
        ] {
            let html = std::fs::read_to_string(format!(
                "{}/tests/data/html/{file}",
                env!("CARGO_MANIFEST_DIR")
            ))
            .unwrap();
            let mut a = crate::Article::with_config(url, config.clone()).unwrap();
            a.download_html(&html);
            a.parse().unwrap();
            crate::db::Store::save(d.store.as_ref(), &a).unwrap();
        }

        let server =
            crate::daemon::serve_background(Arc::clone(&d), "127.0.0.1:0".parse().unwrap())
                .unwrap();
        let mut c = Client::connect(&server.addr.to_string()).unwrap();

        assert_eq!(c.status().unwrap().articles, 2);
        let list = c.list_articles(&ArticleQuery::default()).unwrap();
        assert_eq!(list.len(), 2);
        assert!(
            list.iter().all(|a| a.text.is_empty() && a.words > 100),
            "lists leave the text out"
        );
        let page = c
            .list_articles(&ArticleQuery {
                limit: 1,
                offset: 1,
                ..Default::default()
            })
            .unwrap();
        assert_eq!(page.len(), 1);
        assert_eq!(page[0].id, list[1].id);
        let found = c
            .list_articles(&ArticleQuery {
                text: "Thanksgiving".into(),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(c.review_queue(0, 10).unwrap().len(), 2);
        assert_eq!(c.review_queue(1, 10).unwrap().len(), 1);

        let full = c.get_article(found[0].id).unwrap().unwrap();
        assert!(full.text.contains("Thanksgiving"));
        assert_eq!(
            c.get_article_by_url(&full.url).unwrap().unwrap().id,
            full.id
        );
        assert!(c.get_article(999_999).unwrap().is_none());

        let mut fb = Feedback {
            url: full.url.clone(),
            source: "human:grpc".into(),
            ..Default::default()
        };
        fb.kind = Some(PageKind::Article);
        fb.is_article = Some(true);
        fb.corrections
            .insert("title".into(), "A better title".into());
        let r = c.submit_review(&fb).unwrap();
        assert!(r.revisions.iter().any(|f| f == "title"), "{r:?}");
        assert!(r.wrong_fields.contains(&"title".to_string()));
        let a = r.article.unwrap();
        assert_eq!(a.title, "A better title");
        assert_eq!(a.review_status, "reviewed");
        assert_eq!(c.review_queue(0, 10).unwrap().len(), 1);

        let err = c.submit_review(&Feedback {
            url: full.url.clone(),
            rating: Some(9),
            ..Default::default()
        });
        assert!(err.is_err());
        assert!(
            crate::daemon::serve_background(d, "0.0.0.0:0".parse().unwrap()).is_err(),
            "loopback only"
        );

        drop(c);
        drop(server);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
