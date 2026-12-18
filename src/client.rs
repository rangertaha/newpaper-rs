//! Client of newspaperd (feature `client`).
//!
//! newspaperd serves the same calls, declared in `proto/newspaperd.proto`,
//! two ways:
//!
//! - **gRPC**, on a loopback address, for clients on the same machine:
//!   `grpc://127.0.0.1:7171`;
//! - **HTTP/JSON**, on a public address if it is given one, for remote
//!   clients: `POST /v1/<Method>` with the request as JSON (the proto field
//!   names), the reply as JSON, errors as `{"error": "..."}`:
//!   `http://newsbox.lan:8080`.
//!
//! [`Client`] blocks and picks the transport from the URL. A program can
//! talk to several servers: the client configuration lists them by name
//! (`[[servers]]`, see [`crate::config_file::ConfigFile::servers`]);
//! [`Client::for_server`] connects to one, and a [`Pool`] uses them all as
//! one, each article once even when several servers store it (see
//! [`dedupe_keys`]).
//!
//! ```no_run
//! use newspaper::client::{ArticleQuery, Client};
//!
//! let local = Client::connect("grpc://127.0.0.1:7171")?;
//! let remote = Client::connect("http://newsbox.lan:8080")?;
//! for c in [&local, &remote] {
//!     println!("{}: {} articles", c.name(), c.status()?.articles);
//! }
//! for a in local.list_articles(&ArticleQuery { text: "storm".into(), ..Default::default() })? {
//!     println!("{} {}", a.id, a.title);
//! }
//! # Ok::<(), newspaper::Error>(())
//! ```

use std::collections::{HashMap, VecDeque};
use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use tonic::transport::{Channel, Endpoint};

use crate::config_file::ServerEntry;
use crate::{Error, Feedback, Result};

/// The messages of the API, and the generated gRPC code.
#[allow(clippy::all, missing_docs)]
pub mod pb {
    tonic::include_proto!("newspaperd.v1");
}

/// The generated async gRPC client.
pub type AsyncClient = pb::newspaperd_client::NewspaperdClient<Channel>;

/// Media type of the HTTP API's bodies.
pub const JSON_CONTENT_TYPE: &str = "application/json";
/// The HTTP API also takes and gives protobuf, as the gRPC API: a few
/// times smaller than JSON. [`Client`] uses it.
pub const PROTOBUF_CONTENT_TYPE: &str = "application/x-protobuf";

/// True for a value equal to its type's default: fields left out of JSON.
pub fn is_default<T: Default + PartialEq>(v: &T) -> bool {
    *v == T::default()
}

/// URL of a server on this machine with the default port.
pub const DEFAULT_URL: &str = "grpc://127.0.0.1:7171";

/// Name of the server used when the configuration lists none.
pub const DEFAULT_NAME: &str = "local";

/// How a client reaches its server.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Transport {
    /// gRPC, to a server on this machine.
    Grpc,
    /// HTTP with JSON bodies, to a remote server.
    Http,
}

/// How a server crawls a site (see [`Client::add_source`]).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SourceOptions {
    /// Only the home page, not its sections and feeds.
    pub only_homepage: bool,
    /// Most articles downloaded per crawl; 0 for the server's default.
    pub limit: u32,
    /// Minutes between crawls; 0 for the server's interval.
    pub interval: u32,
    /// Crawl every `interval` exactly, instead of adapting to the site.
    pub fixed: bool,
}

/// Minutes in an interval such as `90`, `45m`, `2h`, `1d` or `1h30m`.
pub fn parse_minutes(s: &str) -> std::result::Result<u32, String> {
    let t = s.trim().to_ascii_lowercase();
    if let Ok(n) = t.parse::<u32>() {
        return if n > 0 {
            Ok(n)
        } else {
            Err(format!("not an interval: {s}"))
        };
    }
    let mut total: u64 = 0;
    let mut num = String::new();
    for c in t.chars() {
        if c.is_ascii_digit() {
            num.push(c);
            continue;
        }
        let n: u64 = num.parse().map_err(|_| format!("not an interval: {s}"))?;
        num.clear();
        let unit = match c {
            'm' => 1,
            'h' => 60,
            'd' => 1440,
            'w' => 10080,
            _ => return Err(format!("not an interval: {s} (use m, h, d or w)")),
        };
        total = n
            .checked_mul(unit)
            .and_then(|m| total.checked_add(m))
            .ok_or_else(|| format!("not an interval: {s} (too long)"))?;
    }
    if !num.is_empty() || total == 0 || total > u32::MAX as u64 {
        return Err(format!("not an interval: {s}"));
    }
    Ok(total as u32)
}

/// Most rows a server sends for one list call.
pub const MAX_PAGE: u64 = 1000;

/// What [`Client::list_articles`] returns: all filters are optional.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ArticleQuery {
    /// Words to find in the title, description and text.
    pub text: String,
    pub site: Option<String>,
    pub kind: Option<String>,
    /// `pending`, `reviewed` or `rejected`.
    pub review_status: Option<String>,
    /// Articles naming this entity ("Jane Doe", "PERSON:Jane Doe").
    pub entity: Option<String>,
    /// Articles tagged with this IPTC media topic code.
    pub topic: Option<String>,
    /// 0 for the server's default (50); at most 1000.
    pub limit: u64,
    pub offset: u64,
}

/// True if `host` (a name or an address, maybe in brackets) is this machine.
pub fn is_loopback_host(host: &str) -> bool {
    let host = host.trim_start_matches('[').trim_end_matches(']');
    host.eq_ignore_ascii_case("localhost")
        || host
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback())
}

/// The transport and the URL to reach `addr` at: `grpc://...` is gRPC,
/// `http(s)://...` HTTP/JSON, and a bare `host:port` gRPC on this machine,
/// HTTP/JSON elsewhere.
pub fn endpoint(addr: &str) -> (Transport, String) {
    let addr = addr.trim().trim_end_matches('/');
    if let Some(rest) = addr.strip_prefix("grpc://") {
        return (Transport::Grpc, format!("grpc://{rest}"));
    }
    if addr.starts_with("http://") || addr.starts_with("https://") {
        return (Transport::Http, addr.to_string());
    }
    let host = match addr.strip_prefix('[') {
        Some(rest) => rest.split(']').next().unwrap_or(""),
        None => addr.rsplit_once(':').map_or(addr, |(h, _)| h),
    };
    if is_loopback_host(host) {
        (Transport::Grpc, format!("grpc://{addr}"))
    } else {
        (Transport::Http, format!("http://{addr}"))
    }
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

enum Inner {
    Grpc {
        rt: Arc<tokio::runtime::Runtime>,
        client: AsyncClient,
    },
    Http {
        http: reqwest::blocking::Client,
    },
}

/// A client of one newspaperd. It blocks: do not use it inside an async
/// runtime.
pub struct Client {
    inner: Inner,
    url: String,
    name: String,
}

impl std::fmt::Debug for Client {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Client")
            .field("name", &self.name)
            .field("url", &self.url)
            .field("transport", &self.transport())
            .finish()
    }
}

type GrpcReply<R> = std::result::Result<tonic::Response<R>, tonic::Status>;

impl Client {
    /// A client of the server at `url` (see [`endpoint`]), without
    /// contacting it.
    pub fn new(url: &str) -> Result<Self> {
        let (transport, url) = endpoint(url);
        let inner = match transport {
            Transport::Grpc => {
                let rt = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()?;
                let target = url.replacen("grpc://", "http://", 1);
                let ep = Endpoint::from_shared(target)
                    .map_err(|e| Error::Daemon(format!("{url}: {e}")))?
                    .connect_timeout(Duration::from_secs(5))
                    .timeout(Duration::from_secs(120));
                // The channel's task runs on this runtime, during calls.
                let channel = rt.block_on(async { ep.connect_lazy() });
                Inner::Grpc {
                    rt: Arc::new(rt),
                    client: AsyncClient::new(channel),
                }
            }
            Transport::Http => {
                let mut b = reqwest::blocking::Client::builder()
                    .connect_timeout(Duration::from_secs(10))
                    // Reviews re-parse the page on the server.
                    .timeout(Duration::from_secs(120))
                    .user_agent(crate::config::USER_AGENT);
                let host = url::Url::parse(&url)
                    .ok()
                    .and_then(|u| u.host_str().map(str::to_string))
                    .unwrap_or_default();
                if is_loopback_host(&host) {
                    // Never through a proxy of the environment.
                    b = b.no_proxy();
                }
                Inner::Http { http: b.build()? }
            }
        };
        Ok(Client {
            inner,
            name: url.clone(),
            url,
        })
    }

    /// A client of the server at `url`, checked to answer.
    pub fn connect(url: &str) -> Result<Self> {
        let c = Self::new(url)?;
        c.status()?;
        Ok(c)
    }

    /// A client of a server of the configuration, named after it.
    pub fn for_server(server: &ServerEntry) -> Result<Self> {
        let mut c = Self::new(&server.url)?;
        c.name = server.name.clone();
        Ok(c)
    }

    /// The server's URL.
    pub fn url(&self) -> &str {
        &self.url
    }

    /// The server's name in the configuration, or its URL.
    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn transport(&self) -> Transport {
        match self.inner {
            Inner::Grpc { .. } => Transport::Grpc,
            Inner::Http { .. } => Transport::Http,
        }
    }

    /// Calls `method`: by gRPC with `grpc`, or over HTTP/JSON. `None` when
    /// the server says it is not found.
    fn call_opt<Q, R, F>(
        &self,
        method: &str,
        req: Q,
        grpc: impl FnOnce(AsyncClient, Q) -> F,
    ) -> Result<Option<R>>
    where
        Q: prost::Message,
        R: prost::Message + Default + serde::de::DeserializeOwned,
        F: Future<Output = GrpcReply<R>>,
    {
        match &self.inner {
            Inner::Grpc { rt, client } => match rt.block_on(grpc(client.clone(), req)) {
                Ok(r) => Ok(Some(r.into_inner())),
                Err(s) if s.code() == tonic::Code::NotFound => Ok(None),
                Err(s) => Err(Error::Daemon(match s.code() {
                    tonic::Code::Unavailable => {
                        format!(
                            "{} not reachable at {}: is it running?",
                            self.name, self.url
                        )
                    }
                    _ => format!("{} {method}: {}", self.name, s.message()),
                })),
            },
            Inner::Http { http } => {
                let res = http
                    .post(format!("{}/v1/{method}", self.url))
                    .header(reqwest::header::CONTENT_TYPE, PROTOBUF_CONTENT_TYPE)
                    .header(reqwest::header::ACCEPT, PROTOBUF_CONTENT_TYPE)
                    .body(req.encode_to_vec())
                    .send()
                    .map_err(|e| {
                        let why = if e.is_connect() {
                            "is it running, with a public address?".to_string()
                        } else {
                            e.to_string()
                        };
                        Error::Daemon(format!(
                            "{} not reachable at {}: {why}",
                            self.name, self.url
                        ))
                    })?;
                let status = res.status();
                if status == reqwest::StatusCode::NOT_FOUND {
                    return Ok(None);
                }
                let res_json = res
                    .headers()
                    .get(reqwest::header::CONTENT_TYPE)
                    .and_then(|v| v.to_str().ok())
                    .is_some_and(|v| v.starts_with(JSON_CONTENT_TYPE));
                let body = res.bytes()?;
                if !status.is_success() {
                    let msg = serde_json::from_slice::<serde_json::Value>(&body)
                        .ok()
                        .and_then(|v| v.get("error").and_then(|e| e.as_str()).map(String::from))
                        .unwrap_or_else(|| String::from_utf8_lossy(&body).trim().to_string());
                    let msg = if msg.is_empty() {
                        status.to_string()
                    } else {
                        msg
                    };
                    return Err(Error::Daemon(format!("{} {method}: {msg}", self.name)));
                }
                // A server that predates protobuf answers in JSON.
                let json = res_json;
                let r = if json {
                    serde_json::from_slice(&body).map_err(|e| e.to_string())
                } else {
                    R::decode(body.as_ref()).map_err(|e| e.to_string())
                };
                r.map(Some)
                    .map_err(|e| Error::Daemon(format!("{} {method}: bad reply: {e}", self.name)))
            }
        }
    }

    fn call<Q, R, F>(
        &self,
        method: &str,
        req: Q,
        grpc: impl FnOnce(AsyncClient, Q) -> F,
    ) -> Result<R>
    where
        Q: prost::Message,
        R: prost::Message + Default + serde::de::DeserializeOwned,
        F: Future<Output = GrpcReply<R>>,
    {
        self.call_opt(method, req, grpc)?
            .ok_or_else(|| Error::Daemon(format!("{}: no method {method}", self.name)))
    }

    /// The daemon and its sources.
    pub fn status(&self) -> Result<pb::StatusReply> {
        self.call("Status", pb::StatusRequest {}, |mut c, q| async move {
            c.status(q).await
        })
    }

    /// Adds a news site to crawl, or changes its settings. `limit` 0 keeps
    /// the default.
    /// Has the server crawl a news site on a schedule, or changes the
    /// settings of one it has. `url` may be a bare domain.
    pub fn add_source(&self, url: &str, o: &SourceOptions) -> Result<pb::SourceInfo> {
        let q = pb::AddSourceRequest {
            url: url.into(),
            only_homepage: o.only_homepage,
            limit: o.limit,
            interval: o.interval,
            fixed: o.fixed,
        };
        self.call(
            "AddSource",
            q,
            |mut c, q| async move { c.add_source(q).await },
        )
    }

    /// Sends articles found elsewhere to the server, which downloads and
    /// stores them and, unless `no_sources`, crawls their sites from then
    /// on. At most [`crate::daemon`]'s limit of 200 per call.
    pub fn add_articles(
        &self,
        leads: Vec<pb::Lead>,
        no_sources: bool,
    ) -> Result<pb::AddArticlesReply> {
        let q = pb::AddArticlesRequest {
            articles: leads,
            no_sources,
        };
        self.call("AddArticles", q, |mut c, q| async move {
            c.add_articles(q).await
        })
    }

    /// Adds many sites, 2000 a call: crawled with `approve`, else paused.
    pub fn import_sources(
        &self,
        sites: &[pb::ImportedSite],
        approve: bool,
    ) -> Result<pb::ImportSourcesReply> {
        let mut all = pb::ImportSourcesReply::default();
        for chunk in sites.chunks(2000) {
            let q = pb::ImportSourcesRequest {
                sites: chunk.to_vec(),
                approve,
            };
            let r: pb::ImportSourcesReply =
                self.call("ImportSources", q, |mut c, q| async move {
                    c.import_sources(q).await
                })?;
            all.active += r.active;
            all.paused += r.paused;
            all.known += r.known;
            all.rejected += r.rejected;
            all.invalid.extend(r.invalid);
        }
        Ok(all)
    }

    /// Marks a site invalid; `purge` deletes its stored articles too.
    pub fn reject_source(
        &self,
        url: &str,
        reason: &str,
        purge: bool,
    ) -> Result<pb::RejectSourceReply> {
        let q = pb::RejectSourceRequest {
            url: url.into(),
            reason: reason.into(),
            purge,
        };
        self.call("RejectSource", q, |mut c, q| async move {
            c.reject_source(q).await
        })
    }

    /// Undoes a rejection, or resumes a site imported paused.
    pub fn approve_source(&self, url: &str) -> Result<bool> {
        let q = pb::ApproveSourceRequest { url: url.into() };
        let r: pb::ApproveSourceReply = self.call("ApproveSource", q, |mut c, q| async move {
            c.approve_source(q).await
        })?;
        Ok(r.approved)
    }

    /// True if the source was there.
    pub fn remove_source(&self, url: &str) -> Result<bool> {
        let q = pb::RemoveSourceRequest { url: url.into() };
        let r: pb::RemoveSourceReply = self.call("RemoveSource", q, |mut c, q| async move {
            c.remove_source(q).await
        })?;
        Ok(r.removed)
    }

    /// The feeds the server reads (of one site), the most productive first.
    pub fn feeds(&self, site: Option<&str>, limit: u64) -> Result<Vec<pb::FeedInfo>> {
        let q = pb::ListFeedsRequest {
            site: site.unwrap_or_default().into(),
            limit,
        };
        let r: pb::ListFeedsReply =
            self.call(
                "ListFeeds",
                q,
                |mut c, q| async move { c.list_feeds(q).await },
            )?;
        Ok(r.feeds)
    }

    /// Has the server read a feed on its own schedule.
    pub fn add_feed(&self, url: &str) -> Result<pb::FeedInfo> {
        let q = pb::AddFeedRequest { url: url.into() };
        self.call("AddFeed", q, |mut c, q| async move { c.add_feed(q).await })
    }

    /// The settings that can change while the server runs, with their
    /// values in force.
    pub fn settings(&self) -> Result<Vec<pb::Setting>> {
        let r: pb::ListSettingsReply = self.call(
            "ListSettings",
            pb::ListSettingsRequest {},
            |mut c, q| async move { c.list_settings(q).await },
        )?;
        Ok(r.settings)
    }

    /// Changes a setting on the server now (kept across its restarts);
    /// `None` goes back to its configuration file's value.
    pub fn set_setting(&self, key: &str, value: Option<&str>) -> Result<pb::Setting> {
        let q = pb::SetSettingRequest {
            key: key.into(),
            value: value.unwrap_or_default().into(),
            reset: value.is_none(),
        };
        self.call(
            "SetSetting",
            q,
            |mut c, q| async move { c.set_setting(q).await },
        )
    }

    /// What the server watches for that clients sent.
    pub fn interests(&self) -> Result<Vec<pb::Interest>> {
        let r: pb::ListInterestsReply = self.call(
            "ListInterests",
            pb::ListInterestsRequest {},
            |mut c, q| async move { c.list_interests(q).await },
        )?;
        Ok(r.interests)
    }

    /// Has the server watch for an interest: `kind` keyword, regex, topic
    /// (an IPTC code or label) or entity. True if new.
    pub fn add_interest(&self, kind: &str, value: &str) -> Result<(pb::Interest, bool)> {
        let q = pb::AddInterestRequest {
            kind: kind.into(),
            value: value.into(),
        };
        let r: pb::AddInterestReply = self.call("AddInterest", q, |mut c, q| async move {
            c.add_interest(q).await
        })?;
        let i = r
            .interest
            .ok_or_else(|| crate::Error::Daemon("no interest in the answer".into()))?;
        Ok((i, r.added))
    }

    /// Entities by name or alias (`query`), or those named most when it is
    /// empty; `kind` one of PERSON, ORG, LOCATION, EVENT, MISC or "".
    pub fn entities(&self, query: &str, kind: &str, limit: u64) -> Result<Vec<pb::EntityInfo>> {
        let q = pb::ListEntitiesRequest {
            query: query.to_string(),
            r#type: kind.to_string(),
            limit,
        };
        let r: pb::ListEntitiesReply = self.call("ListEntities", q, |mut c, q| async move {
            c.list_entities(q).await
        })?;
        Ok(r.entities)
    }

    /// Topics with their article counts, the most first; `limit` 0 for all.
    pub fn topics(&self, limit: u64) -> Result<Vec<pb::TopicInfo>> {
        let q = pb::ListTopicsRequest { limit };
        let r: pb::ListTopicsReply =
            self.call(
                "ListTopics",
                q,
                |mut c, q| async move { c.list_topics(q).await },
            )?;
        Ok(r.topics)
    }

    /// An article's publisher, topics and entities.
    pub fn article_insight(&self, id: i64) -> Result<pb::ArticleInsightReply> {
        let q = pb::ArticleInsightRequest { id };
        self.call("ArticleInsight", q, |mut c, q| async move {
            c.article_insight(q).await
        })
    }

    /// Removes an article from the server's store; true if it had it.
    pub fn delete_article(&self, id: i64) -> Result<bool> {
        let q = pb::DeleteArticleRequest { id };
        let r: pb::DeleteArticleReply = self.call("DeleteArticle", q, |mut c, q| async move {
            c.delete_article(q).await
        })?;
        Ok(r.deleted)
    }

    /// The store's counts and quality report, as JSON.
    pub fn stats(&self) -> Result<serde_json::Value> {
        let r: pb::StatsReply = self.call("Stats", pb::StatsRequest {}, |mut c, q| async move {
            c.stats(q).await
        })?;
        Ok(serde_json::from_str(&r.json).unwrap_or_default())
    }

    /// Runs one of the server's MCP tools on its stored data.
    pub fn call_tool(
        &self,
        name: &str,
        arguments: &serde_json::Value,
    ) -> Result<serde_json::Value> {
        let q = pb::CallToolRequest {
            name: name.to_string(),
            arguments: arguments.to_string(),
        };
        let r: pb::CallToolReply =
            self.call(
                "CallTool",
                q,
                |mut c, q| async move { c.call_tool(q).await },
            )?;
        Ok(serde_json::from_str(&r.result)?)
    }

    /// Stops watching for an interest; true if the server had it.
    pub fn remove_interest(&self, id: i64) -> Result<bool> {
        let q = pb::RemoveInterestRequest { id };
        let r: pb::RemoveInterestReply = self.call("RemoveInterest", q, |mut c, q| async move {
            c.remove_interest(q).await
        })?;
        Ok(r.removed)
    }

    /// Stops the server reading a feed; true if it had it.
    pub fn remove_feed(&self, url: &str) -> Result<bool> {
        let q = pb::RemoveFeedRequest { url: url.into() };
        let r: pb::RemoveFeedReply =
            self.call(
                "RemoveFeed",
                q,
                |mut c, q| async move { c.remove_feed(q).await },
            )?;
        Ok(r.removed)
    }

    /// Crawls one source now, or all of them with `None`; the URLs queued.
    pub fn crawl_now(&self, url: Option<&str>) -> Result<Vec<String>> {
        let q = pb::CrawlNowRequest {
            url: url.unwrap_or_default().into(),
        };
        let r: pb::CrawlNowReply =
            self.call(
                "CrawlNow",
                q,
                |mut c, q| async move { c.crawl_now(q).await },
            )?;
        Ok(r.queued)
    }

    /// Stops scheduled crawls of one source, or of all with `None`.
    pub fn pause(&self, url: Option<&str>) -> Result<pb::StatusReply> {
        let q = pb::PauseRequest {
            url: url.unwrap_or_default().into(),
        };
        self.call("Pause", q, |mut c, q| async move { c.pause(q).await })
    }

    pub fn resume(&self, url: Option<&str>) -> Result<pb::StatusReply> {
        let q = pb::PauseRequest {
            url: url.unwrap_or_default().into(),
        };
        self.call("Resume", q, |mut c, q| async move { c.resume(q).await })
    }

    /// The daemon's metrics, as a report or in the Prometheus format.
    pub fn metrics(&self, prometheus: bool) -> Result<String> {
        let q = pb::MetricsRequest { prometheus };
        let r: pb::MetricsReply =
            self.call("Metrics", q, |mut c, q| async move { c.metrics(q).await })?;
        Ok(r.text)
    }

    /// Stored articles, newest first, without their text (`words` counts it).
    pub fn list_articles(&self, q: &ArticleQuery) -> Result<Vec<pb::Article>> {
        let q = pb::ListArticlesRequest {
            text: q.text.clone(),
            site: q.site.clone().unwrap_or_default(),
            kind: q.kind.clone().unwrap_or_default(),
            review_status: q.review_status.clone().unwrap_or_default(),
            entity: q.entity.clone().unwrap_or_default(),
            topic: q.topic.clone().unwrap_or_default(),
            limit: q.limit,
            offset: q.offset,
        };
        let r: pb::ListArticlesReply = self.call("ListArticles", q, |mut c, q| async move {
            c.list_articles(q).await
        })?;
        Ok(r.articles)
    }

    /// Articles to review, the least certain first, without their text.
    pub fn review_queue(&self, offset: u64, limit: u64) -> Result<Vec<pb::Article>> {
        let q = pb::ReviewQueueRequest { limit, offset };
        let r: pb::ListArticlesReply = self.call("ReviewQueue", q, |mut c, q| async move {
            c.review_queue(q).await
        })?;
        Ok(r.articles)
    }

    /// A stored article with its text; `None` if there is none with this id.
    pub fn get_article(&self, id: i64) -> Result<Option<pb::Article>> {
        self.get(pb::GetArticleRequest {
            id,
            url: String::new(),
        })
    }

    pub fn get_article_by_url(&self, url: &str) -> Result<Option<pb::Article>> {
        self.get(pb::GetArticleRequest {
            id: 0,
            url: url.into(),
        })
    }

    fn get(&self, q: pb::GetArticleRequest) -> Result<Option<pb::Article>> {
        self.call_opt(
            "GetArticle",
            q,
            |mut c, q| async move { c.get_article(q).await },
        )
    }

    /// Reviews an article: the daemon stores the review, applies it to the
    /// article and learns from it.
    pub fn submit_review(&self, fb: &Feedback) -> Result<pb::ReviewReply> {
        self.call("SubmitReview", review_message(fb), |mut c, q| async move {
            c.submit_review(q).await
        })
    }
}

/// Query parameters that only track where a reader came from: those of
/// [`crate::urls::is_tracking_param`], and a few that are safe to ignore
/// when only comparing addresses.
fn is_tracking_param(name: &str) -> bool {
    crate::urls::is_tracking_param(name)
        || matches!(
            name.to_ascii_lowercase().as_str(),
            "ref" | "ref_src" | "taid" | "src" | "cid"
        )
}

/// `url` with what does not change the page left out: the scheme, `www.`,
/// a trailing slash, the fragment, tracking parameters and an AMP suffix.
pub fn url_key(url: &str) -> String {
    let base = crate::urls::normalize_url(url);
    let (path, query) = base.split_once('?').unwrap_or((&base, ""));
    let path = path
        .trim_end_matches('/')
        .trim_end_matches("/amp")
        .trim_end_matches(".amp")
        .trim_end_matches('/');
    let kept: Vec<&str> = query
        .split('&')
        .filter(|kv| !kv.is_empty())
        .filter(|kv| !is_tracking_param(kv.split('=').next().unwrap_or("")))
        .collect();
    if kept.is_empty() {
        path.to_string()
    } else {
        format!("{path}?{}", kept.join("&"))
    }
}

/// Keys under which two servers' copies of an article are the same
/// article: its URL ([`url_key`]), and its site and title when the title
/// is long enough to tell articles apart.
pub fn dedupe_keys(a: &pb::Article) -> Vec<String> {
    let mut keys = vec![format!("u:{}", url_key(&a.url))];
    let words: Vec<String> = a
        .title
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(str::to_lowercase)
        .collect();
    if words.len() >= 4 {
        let site = if a.site.is_empty() {
            crate::feedback::site_of(&a.url)
        } else {
            a.site.to_lowercase()
        };
        keys.push(format!("t:{site}:{}", words.join(" ")));
    }
    keys
}

/// An article found on the servers of a [`Pool`].
#[derive(Debug, Clone, PartialEq)]
pub struct Found {
    pub article: pb::Article,
    /// The server it was read from, an index into [`Pool::clients`]; its
    /// `id` is that server's.
    pub server: usize,
    /// Other servers that store it too.
    pub also_on: Vec<usize>,
}

/// What a [`Merged`] list goes through.
#[derive(Debug, Clone, PartialEq)]
pub enum Feed {
    /// Stored articles, newest first; `limit` and `offset` are not used.
    Articles(ArticleQuery),
    /// Articles to review, the least certain first.
    Review,
}

/// What [`Merged::next`] adds to the list.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Batch {
    /// Articles not seen before, in order.
    pub new: Vec<Found>,
    /// Copies of articles already listed: (their position in the list,
    /// the server with the copy).
    pub also: Vec<(usize, usize)>,
}

/// Several servers used as one.
#[derive(Debug)]
pub struct Pool {
    clients: Vec<Client>,
}

impl Pool {
    /// A client of each server, without contacting them.
    pub fn new(servers: &[ServerEntry]) -> Result<Self> {
        let clients = servers
            .iter()
            .map(Client::for_server)
            .collect::<Result<Vec<_>>>()?;
        if clients.is_empty() {
            return Err(Error::Daemon("no servers".into()));
        }
        Ok(Pool { clients })
    }

    pub fn clients(&self) -> &[Client] {
        &self.clients
    }

    /// The client of server `i`.
    pub fn client(&self, i: usize) -> &Client {
        &self.clients[i]
    }

    pub fn len(&self) -> usize {
        self.clients.len()
    }

    pub fn is_empty(&self) -> bool {
        self.clients.is_empty()
    }

    /// The status of every server, or why it did not answer.
    pub fn status(&self) -> Vec<Result<pb::StatusReply>> {
        self.clients.iter().map(Client::status).collect()
    }

    /// All servers' stored articles as one list, newest first, each once.
    pub fn articles(&self, q: ArticleQuery) -> Merged {
        Merged::new(self.len(), Feed::Articles(q))
    }

    /// All servers' review queues as one, the least certain first.
    pub fn review_queue(&self) -> Merged {
        Merged::new(self.len(), Feed::Review)
    }

    /// The first `limit` articles of all servers, each once.
    pub fn list_articles(
        &self,
        q: &ArticleQuery,
        limit: usize,
    ) -> (Vec<Found>, Vec<(usize, String)>) {
        let mut m = self.articles(q.clone());
        let mut found = Vec::new();
        while found.len() < limit && !m.exhausted() {
            let b = m.next(self, limit - found.len());
            let more = !b.new.is_empty();
            found.extend(b.new);
            for (i, s) in b.also {
                if let Some(f) = found.get_mut(i) {
                    f.also_on.push(s);
                }
            }
            if !more {
                break;
            }
        }
        let errors = m.errors.clone();
        (found, errors)
    }
}

/// A list merged from the servers of a [`Pool`], read a batch at a time:
/// each server's rows in its order, the servers' interleaved by date (or by
/// certainty for the review queue), and each article once ([`dedupe_keys`]).
#[derive(Debug)]
pub struct Merged {
    feed: Feed,
    /// Rows asked of a server at a time (1 to [`MAX_PAGE`]).
    pub page: u64,
    queues: Vec<VecDeque<pb::Article>>,
    fetched: Vec<u64>,
    done: Vec<bool>,
    keys: HashMap<String, usize>,
    listed: usize,
    /// Servers that did not answer, and why; their rows are left out.
    pub errors: Vec<(usize, String)>,
}

impl Merged {
    fn new(servers: usize, feed: Feed) -> Self {
        Merged {
            feed,
            page: 50,
            queues: vec![VecDeque::new(); servers],
            fetched: vec![0; servers],
            done: vec![false; servers],
            keys: HashMap::new(),
            listed: 0,
            errors: Vec::new(),
        }
    }

    /// True when every server's rows are listed.
    pub fn exhausted(&self) -> bool {
        self.done.iter().all(|d| *d) && self.queues.iter().all(VecDeque::is_empty)
    }

    /// An article of `server` left its list (a reviewed one leaves the
    /// review queue), so its later rows start one earlier.
    pub fn removed(&mut self, server: usize) {
        if let Some(f) = self.fetched.get_mut(server) {
            *f = f.saturating_sub(1);
        }
    }

    fn fill(&mut self, pool: &Pool, s: usize) {
        if self.done[s] || !self.queues[s].is_empty() {
            return;
        }
        // Servers send at most MAX_PAGE rows: a shorter page from them
        // would otherwise look like their last.
        let page = self.page.clamp(1, MAX_PAGE);
        let c = pool.client(s);
        let rows = match &self.feed {
            Feed::Articles(q) => c.list_articles(&ArticleQuery {
                limit: page,
                offset: self.fetched[s],
                ..q.clone()
            }),
            Feed::Review => c.review_queue(self.fetched[s], page),
        };
        match rows {
            Ok(rows) => {
                if (rows.len() as u64) < page {
                    self.done[s] = true;
                }
                self.fetched[s] += rows.len() as u64;
                self.queues[s].extend(rows);
            }
            Err(e) => {
                self.done[s] = true;
                self.errors.push((s, e.to_string()));
            }
        }
    }

    /// True if `a` comes before `b` in the list.
    fn before(&self, a: &pb::Article, b: &pb::Article) -> bool {
        match self.feed {
            // ISO dates sort as text; unknown dates last, as servers do.
            Feed::Articles(_) => match (a.publish_date.is_empty(), b.publish_date.is_empty()) {
                (false, true) => true,
                (true, false) => false,
                _ => a.publish_date > b.publish_date,
            },
            Feed::Review => {
                let doubt = |x: &pb::Article| x.article_score.map_or(1.0, |s| (s - 0.5).abs());
                doubt(a) < doubt(b)
            }
        }
    }

    /// Up to `n` more articles, and copies of those already listed.
    pub fn next(&mut self, pool: &Pool, n: usize) -> Batch {
        let mut batch = Batch::default();
        while batch.new.len() < n {
            for s in 0..self.queues.len() {
                self.fill(pool, s);
            }
            let mut best: Option<usize> = None;
            for s in 0..self.queues.len() {
                if let Some(head) = self.queues[s].front()
                    && best.is_none_or(|b| self.before(head, &self.queues[b][0]))
                {
                    best = Some(s);
                }
            }
            let Some(s) = best else { break };
            let Some(a) = self.queues[s].pop_front() else {
                break;
            };
            let keys = dedupe_keys(&a);
            match keys.iter().find_map(|k| self.keys.get(k).copied()) {
                Some(i) => {
                    batch.also.push((i, s));
                    for k in keys {
                        self.keys.entry(k).or_insert(i);
                    }
                }
                None => {
                    let i = self.listed;
                    self.listed += 1;
                    for k in keys {
                        self.keys.insert(k, i);
                    }
                    batch.new.push(Found {
                        article: a,
                        server: s,
                        also_on: Vec::new(),
                    });
                }
            }
        }
        batch
    }
}

/// The sites of a list read by [`read_site_list`].
#[derive(Debug, Default)]
pub struct SiteList {
    pub sites: Vec<pb::ImportedSite>,
    /// Rows left out: enabled=false (without `all`) or another country.
    pub skipped: usize,
    /// Rows with neither a domain nor a URL.
    pub invalid: usize,
}

/// One CSV line's fields; quotes may hold commas and doubled quotes.
fn csv_fields(line: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quoted = false;
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '"' if quoted && chars.peek() == Some(&'"') => {
                cur.push('"');
                chars.next();
            }
            '"' => quoted = !quoted,
            ',' if !quoted => out.push(std::mem::take(&mut cur)),
            _ => cur.push(c),
        }
    }
    out.push(cur);
    out
}

/// Reads a list of sites: a CSV whose header names a `domain` or `url`
/// column (and optionally `title` or `name`, `country`, `enabled`), or
/// one domain or URL a line, `#` starting a comment. Rows with
/// enabled=false are left out unless `all`; with `country`, only that
/// country's. The same format as the Go port's `sources import`.
pub fn read_site_list(text: &str, all: bool, country: Option<&str>) -> SiteList {
    let mut list = SiteList::default();
    let mut lines = text
        .lines()
        .map(|l| l.trim_start_matches('\u{feff}').trim())
        .filter(|l| !l.is_empty() && !l.starts_with('#'));
    let Some(first) = lines.next() else {
        return list;
    };
    let head: Vec<String> = csv_fields(first)
        .iter()
        .map(|h| h.trim().to_ascii_lowercase())
        .collect();
    let col = |names: &[&str]| head.iter().position(|h| names.contains(&h.as_str()));
    let url_col = col(&["url", "website", "homepage"]);
    let domain_col = col(&["domain", "site", "host"]);
    let want = country.map(|c| c.trim().to_ascii_uppercase());
    if url_col.is_none() && domain_col.is_none() {
        // A plain list.
        for l in std::iter::once(first).chain(lines) {
            let u = l
                .split('#')
                .next()
                .unwrap_or("")
                .split_whitespace()
                .next()
                .unwrap_or("");
            if u.is_empty() {
                list.invalid += 1;
            } else if want.is_none() {
                list.sites.push(pb::ImportedSite {
                    url: u.to_string(),
                    ..Default::default()
                });
            } else {
                list.skipped += 1;
            }
        }
        return list;
    }
    let title_col = col(&["title", "name"]);
    let country_col = col(&["country"]);
    let enabled_col = col(&["enabled"]);
    for l in lines {
        let f = csv_fields(l);
        let get = |i: Option<usize>| i.and_then(|i| f.get(i)).map(|v| v.trim()).unwrap_or("");
        let enabled = get(enabled_col).to_ascii_lowercase();
        if !all && matches!(enabled.as_str(), "false" | "0" | "no" | "n") {
            list.skipped += 1;
            continue;
        }
        let cc = get(country_col).to_ascii_uppercase();
        if want.as_ref().is_some_and(|w| *w != cc) {
            list.skipped += 1;
            continue;
        }
        let url = match get(url_col) {
            "" => get(domain_col),
            u => u,
        };
        if url.is_empty() {
            list.invalid += 1;
            continue;
        }
        list.sites.push(pb::ImportedSite {
            url: url.to_string(),
            title: get(title_col).to_string(),
            country: cc,
        });
    }
    list
}

#[cfg(test)]
mod list_tests {
    use super::*;

    #[test]
    fn site_lists_in_csv_and_plain_form() {
        let csv = "domain,title,language,country,enabled,url,feeds\n\
                   ana.ad,ANA,tr,AD,true,https://www.ana.ad/,\n\
                   bondia.ad,,,AD,false,https://bondia.ad/,\n\
                   \"x.gb\",\"The X, Daily\",en,gb,true,,\n\
                   ,,,,true,,\n";
        let l = read_site_list(csv, false, None);
        assert_eq!(l.sites.len(), 2);
        assert_eq!(l.sites[0].url, "https://www.ana.ad/");
        assert_eq!(l.sites[1].url, "x.gb");
        assert_eq!(l.sites[1].title, "The X, Daily");
        assert_eq!(l.sites[1].country, "GB");
        assert_eq!((l.skipped, l.invalid), (1, 1));
        assert_eq!(read_site_list(csv, true, None).sites.len(), 3);
        assert_eq!(read_site_list(csv, true, Some("gb")).sites.len(), 1);
        let plain = "# news\nexample.com\nhttps://b.example/  # second\n\n";
        let l = read_site_list(plain, false, None);
        let urls: Vec<_> = l.sites.iter().map(|s| s.url.as_str()).collect();
        assert_eq!(urls, ["example.com", "https://b.example/"]);
    }
}

#[cfg(all(test, feature = "daemon"))]
pub(crate) mod tests {
    use super::*;

    #[test]
    fn imported_sites_and_rejected_ones() {
        let dir = std::env::temp_dir().join(format!("np-import-{}", std::process::id()));
        let d = daemon(&dir);
        let list = read_site_list("a.example\nb.example\nnot a site\n", false, None);
        let r = d.import_sources(&pb::ImportSourcesRequest {
            sites: list.sites.clone(),
            approve: false,
        });
        assert_eq!((r.paused, r.active, r.invalid.len()), (2, 0, 1));
        let r = d.import_sources(&pb::ImportSourcesRequest {
            sites: list.sites.clone(),
            approve: true,
        });
        assert_eq!(r.known, 2);
        assert!(d.status().sources.iter().all(|s| !s.paused));
        d.reject_source("b.example", "not news", false).unwrap();
        assert!(d.is_rejected("https://b.example/x/y.html"));
        let r = d.import_sources(&pb::ImportSourcesRequest {
            sites: list.sites.clone(),
            approve: true,
        });
        assert_eq!((r.known, r.rejected), (1, 1));
        assert!(d.add_source("b.example", &Default::default()).is_err());
        assert!(d.add_feed("https://b.example/rss").is_err());
        let b = d
            .status()
            .sources
            .into_iter()
            .find(|s| s.site == "b.example")
            .unwrap();
        assert!(b.rejected && b.paused && b.reason == "not news");
        assert!(d.approve_source("b.example").unwrap());
        assert!(!d.is_rejected("b.example"));
        assert!(d.add_source("b.example", &Default::default()).is_ok());
        let _ = std::fs::remove_dir_all(&dir);
    }
    use crate::daemon::{Daemon, Listen, serve_background};
    use crate::{Config, PageKind, Profiles};
    use prost::Message;
    use std::sync::Arc;

    #[test]
    fn intervals() {
        for (t, m) in [
            ("90", 90),
            ("45m", 45),
            ("2h", 120),
            ("1d", 1440),
            ("1h30m", 90),
            ("1w", 10080),
            (" 2H ", 120),
        ] {
            assert_eq!(parse_minutes(t), Ok(m), "{t}");
        }
        for t in [
            "",
            "0",
            "h",
            "2x",
            "1h30",
            "-5m",
            "99999999999m",
            // Overflowed (and panicked) before the check of the total.
            "9999999999999999999w",
            "18446744073709551615m1m",
        ] {
            assert!(parse_minutes(t).is_err(), "{t}");
        }
    }

    #[test]
    fn transports_by_url() {
        assert_eq!(endpoint("127.0.0.1:7171").0, Transport::Grpc);
        assert_eq!(endpoint("[::1]:7171").1, "grpc://[::1]:7171");
        assert_eq!(endpoint("localhost:7171/").1, "grpc://localhost:7171");
        assert_eq!(
            endpoint("news.lan:8080"),
            (Transport::Http, "http://news.lan:8080".into())
        );
        assert_eq!(endpoint("https://news.example").0, Transport::Http);
        assert_eq!(endpoint("grpc://10.0.0.2:7171").0, Transport::Grpc);
    }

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
        for bad in [
            pb::Review {
                url: "https://example.com/a".into(),
                rating: 9,
                ..Default::default()
            },
            pb::Review {
                url: "https://example.com/a".into(),
                kind: "nope".into(),
                ..Default::default()
            },
            pb::Review::default(),
        ] {
            assert!(crate::daemon::review_feedback(bad).is_err());
        }
    }

    /// A daemon storing a CNN and a Wired article, in `dir`.
    pub(crate) fn daemon(dir: &std::path::Path) -> Arc<Daemon> {
        std::fs::create_dir_all(dir).unwrap();
        let settings = crate::daemon::Settings {
            db: dir.join("a.db"),
            state: dir.join("sources.json"),
            ..Default::default()
        };
        let mut config = Config::default();
        config.profiles = Profiles::new();
        config.fetch_images = false;
        let d = Daemon::new(settings, config.clone()).unwrap();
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
        d
    }

    /// The calls every transport must answer alike. `title` is the title
    /// the Thanksgiving article gets from this run's review.
    fn exercise(c: &Client, title: &str) {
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
        let full = c.get_article(found[0].id).unwrap().unwrap();
        assert!(full.text.contains("Thanksgiving"));
        assert_eq!(
            c.get_article_by_url(&full.url).unwrap().unwrap().id,
            full.id
        );
        assert!(c.get_article(999_999).unwrap().is_none());

        let mut fb = Feedback {
            url: full.url.clone(),
            source: format!("human:{:?}", c.transport()),
            ..Default::default()
        };
        fb.kind = Some(PageKind::Article);
        fb.is_article = Some(true);
        fb.corrections.insert("title".into(), title.into());
        let r = c.submit_review(&fb).unwrap();
        assert!(r.revisions.iter().any(|f| f == "title"), "{r:?}");
        let a = r.article.unwrap();
        assert_eq!(a.title, title);
        assert_eq!(a.review_status, "reviewed");
        assert_eq!(c.review_queue(0, 10).unwrap().len(), 1);
        assert_eq!(c.review_queue(1, 10).unwrap().len(), 0);

        let e = c
            .submit_review(&Feedback {
                url: full.url.clone(),
                rating: Some(9),
                ..Default::default()
            })
            .unwrap_err();
        assert!(e.to_string().contains("rating 9"), "{e}");
        assert!(c.metrics(true).unwrap().contains("# TYPE"));
    }

    #[test]
    fn same_article_keys() {
        let a = |url: &str, title: &str| pb::Article {
            url: url.into(),
            title: title.into(),
            site: "example.com".into(),
            ..Default::default()
        };
        let k = |x: &pb::Article| dedupe_keys(x)[0].clone();
        let base = k(&a("https://www.example.com/news/story/", ""));
        for same in [
            "http://example.com/news/story",
            "https://EXAMPLE.com/news/story?utm_source=x&fbclid=y#top",
            "https://example.com/news/story/amp",
            "https://example.com/news/story.amp",
        ] {
            assert_eq!(k(&a(same, "")), base, "{same}");
        }
        assert_ne!(k(&a("https://example.com/news/story?page=2", "")), base);
        // Long titles match across URLs of a site; short ones do not.
        let t = "Storm brings floods to the coast";
        assert_eq!(
            dedupe_keys(&a("https://example.com/a", t))[1],
            dedupe_keys(&a("https://example.com/b?x", t))[1]
        );
        assert_eq!(
            dedupe_keys(&a("https://example.com/a", "Live updates")).len(),
            1
        );
    }

    #[test]
    fn a_pool_lists_each_article_once() {
        let dir = std::env::temp_dir().join(format!("np-pool-{}", std::process::id()));
        let serve = |sub: &str| {
            let d = daemon(&dir.join(sub));
            serve_background(
                d,
                Listen {
                    grpc: "127.0.0.1:0".parse().unwrap(),
                    http: Some("127.0.0.1:0".parse().unwrap()),
                },
            )
            .unwrap()
        };
        for sub in ["one", "two"] {
            std::fs::create_dir_all(dir.join(sub)).unwrap();
        }
        // Both store the same two articles; the second is reached by
        // HTTP/JSON, and a third server is down.
        let (one, two) = (serve("one"), serve("two"));
        let servers = vec![
            ServerEntry {
                name: "one".into(),
                url: one.url(),
            },
            ServerEntry {
                name: "two".into(),
                url: two.http_url().unwrap(),
            },
            ServerEntry {
                name: "down".into(),
                url: "grpc://127.0.0.1:1".into(),
            },
        ];
        let pool = Pool::new(&servers).unwrap();
        let (found, errors) = pool.list_articles(&ArticleQuery::default(), 10);
        assert_eq!(found.len(), 2, "{found:?}");
        assert!(
            found.iter().all(|f| f.server == 0 && f.also_on == vec![1]),
            "{found:?}"
        );
        assert_eq!(errors.len(), 1);
        assert_eq!(errors[0].0, 2);
        // Newest first, a row at a time.
        let mut m = pool.articles(ArticleQuery::default());
        m.page = 1;
        let first = m.next(&pool, 1);
        assert_eq!(first.new.len(), 1);
        let rest = m.next(&pool, 5);
        assert_eq!(rest.new.len(), 1);
        assert!(first.new[0].article.publish_date >= rest.new[0].article.publish_date);
        assert_eq!(first.also.len() + rest.also.len(), 2);
        assert!(m.exhausted());
        let q = pool.review_queue().next(&pool, 10);
        assert_eq!(q.new.len(), 2);
        drop(pool);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// An HTTP/JSON server listing `n` articles, newest first, at most
    /// [`MAX_PAGE`] a call.
    fn listing_server(n: u64) -> String {
        use std::io::{BufRead, BufReader, Read, Write};
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", l.local_addr().unwrap());
        std::thread::spawn(move || {
            for s in l.incoming().flatten() {
                let mut r = BufReader::new(&s);
                let mut len = 0usize;
                loop {
                    let mut h = String::new();
                    if r.read_line(&mut h).map_or(true, |n| n == 0) || h == "\r\n" {
                        break;
                    }
                    if let Some(v) = h.to_ascii_lowercase().strip_prefix("content-length:") {
                        len = v.trim().parse().unwrap_or(0);
                    }
                }
                let mut body = vec![0; len];
                let _ = r.read_exact(&mut body);
                // The client sends protobuf; answered in JSON, as a server
                // from before protobuf would.
                let q = pb::ListArticlesRequest::decode(&body[..]).unwrap_or_default();
                let limit = if q.limit == 0 {
                    50
                } else {
                    q.limit.min(MAX_PAGE)
                };
                let articles: Vec<pb::Article> = (q.offset..n.min(q.offset.saturating_add(limit)))
                    .map(|i| pb::Article {
                        id: i as i64 + 1,
                        url: format!("https://ex.com/story/{i}"),
                        title: format!("Story number {i} of many"),
                        publish_date: format!("2026-01-01T00:00:{:06}", n - i),
                        ..Default::default()
                    })
                    .collect();
                let out = serde_json::to_vec(&pb::ListArticlesReply { articles }).unwrap();
                let mut w = &s;
                let _ = write!(
                    w,
                    "HTTP/1.1 200 OK\r\nContent-Type: {JSON_CONTENT_TYPE}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    out.len()
                );
                let _ = w.write_all(&out);
            }
        });
        url
    }

    #[test]
    fn pages_above_the_server_limit_list_everything() {
        let servers = vec![ServerEntry {
            name: "big".into(),
            url: listing_server(1500),
        }];
        let pool = Pool::new(&servers).unwrap();
        let mut m = pool.articles(ArticleQuery::default());
        m.page = 5000;
        let b = m.next(&pool, 5000);
        assert_eq!(b.new.len(), 1500, "the server's first 1000 looked like all");
        assert!(m.exhausted());
    }

    #[test]
    fn grpc_here_and_json_for_the_rest() {
        let dir = std::env::temp_dir().join(format!("np-client-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let d = daemon(&dir);
        let server = serve_background(
            Arc::clone(&d),
            Listen {
                grpc: "127.0.0.1:0".parse().unwrap(),
                http: Some("127.0.0.1:0".parse().unwrap()),
            },
        )
        .unwrap();

        let g = Client::connect(&server.url()).unwrap();
        assert_eq!(g.transport(), Transport::Grpc);
        exercise(&g, "Reviewed over gRPC");
        let h = Client::connect(&server.http_url().unwrap()).unwrap();
        assert_eq!(h.transport(), Transport::Http);
        exercise(&h, "Reviewed over HTTP");
        assert_eq!(
            g.list_articles(&ArticleQuery {
                text: "Thanksgiving".into(),
                ..Default::default()
            })
            .unwrap()[0]
                .title,
            "Reviewed over HTTP",
            "one daemon behind both"
        );

        // What a script sends, and what the API refuses.
        let http = reqwest::blocking::Client::builder()
            .no_proxy()
            .build()
            .unwrap();
        let base = server.http_url().unwrap();
        let v: serde_json::Value = serde_json::from_str(
            &http
                .post(format!("{base}/v1/ListArticles"))
                .header("content-type", JSON_CONTENT_TYPE)
                .body(r#"{"text": "Thanksgiving", "limit": 5}"#)
                .send()
                .unwrap()
                .text()
                .unwrap(),
        )
        .unwrap();
        assert_eq!(v["articles"][0]["title"], "Reviewed over HTTP");
        // Empty fields are left out of JSON.
        assert!(v["articles"][0].get("text").is_none(), "{v}");
        // The same reply in protobuf is smaller, and gzipped when asked.
        let ask = |accept: &str, gzip: bool| {
            let mut r = http
                .post(format!("{base}/v1/ListArticles"))
                .header("content-type", PROTOBUF_CONTENT_TYPE)
                .header("accept", accept)
                .body(
                    pb::ListArticlesRequest {
                        limit: 50,
                        ..Default::default()
                    }
                    .encode_to_vec(),
                );
            if !gzip {
                r = r.header("accept-encoding", "identity");
            }
            let res = r.send().unwrap();
            let kind = res.headers()["content-type"].to_str().unwrap().to_string();
            (kind, res.bytes().unwrap().to_vec())
        };
        let (kind, proto) = ask(PROTOBUF_CONTENT_TYPE, false);
        assert_eq!(kind, PROTOBUF_CONTENT_TYPE);
        let reply = pb::ListArticlesReply::decode(&proto[..]).unwrap();
        assert!(!reply.articles.is_empty());
        let (_, json) = ask(JSON_CONTENT_TYPE, false);
        assert!(
            proto.len() < json.len(),
            "protobuf {} vs JSON {}",
            proto.len(),
            json.len()
        );
        let status = |r: reqwest::blocking::RequestBuilder| r.send().unwrap().status().as_u16();
        let api = format!("{base}/v1/Status");
        assert_eq!(
            status(
                http.post(&api)
                    .header("content-type", JSON_CONTENT_TYPE)
                    .header("host", "evil.example")
            ),
            403,
            "DNS rebinding, while it listens on loopback"
        );
        assert_eq!(
            status(
                http.post(&api)
                    .header("content-type", "text/plain")
                    .body("{}")
            ),
            415,
            "what a cross-site form could send"
        );
        assert_eq!(status(http.get(format!("{base}/healthz"))), 200);
        let down = Client::new("grpc://127.0.0.1:1").unwrap();
        assert!(
            down.status()
                .unwrap_err()
                .to_string()
                .contains("not reachable")
        );
        drop(server);

        // Public: any Host, the name remote clients use for it.
        let public = serve_background(
            Arc::clone(&d),
            Listen {
                grpc: "127.0.0.1:0".parse().unwrap(),
                http: Some("0.0.0.0:0".parse().unwrap()),
            },
        )
        .unwrap();
        let api = format!("{}/v1/Status", public.http_url().unwrap());
        assert_eq!(
            status(
                http.post(&api)
                    .header("content-type", JSON_CONTENT_TYPE)
                    .header("host", "newsbox.lan")
            ),
            200
        );
        drop(public);
        assert!(
            serve_background(
                d,
                Listen {
                    grpc: "0.0.0.0:0".parse().unwrap(),
                    http: None
                }
            )
            .is_err(),
            "gRPC on loopback only"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
