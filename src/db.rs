//! Article storage in SQLite through sea-orm.
//!
//! [`Store`] is the interface the CLI, the MCP server and the daemon use;
//! [`SqliteStore`] implements it. Besides the articles it keeps:
//!
//! - `revisions`: every change made to a stored article by a review, with
//!   who made it, so corrections can be audited and replayed for training;
//! - `feedback`: the raw reviews from people and agents;
//! - `crawl_runs`: one row per crawl of a site, with its metrics.
//!
//! The store is blocking: it runs its own single threaded runtime, and can
//! be called from async code too.

use std::path::Path;

use chrono::Utc;
use sea_orm::sea_query::{Expr, ExprTrait};
use sea_orm::{
    ActiveModelTrait, ColumnTrait, ConnectionTrait, Database, DatabaseConnection, EntityTrait,
    Order, PaginatorTrait, QueryFilter, QueryOrder, QuerySelect, Schema, Set,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::Article;
use crate::classifier::PageKind;
use crate::error::Result;
use crate::feedback::{Feedback, site_of};

/// Review state of a stored article.
pub mod status {
    /// Not reviewed yet.
    pub const PENDING: &str = "pending";
    /// Reviewed and kept as an article.
    pub const REVIEWED: &str = "reviewed";
    /// Reviewed and found not to be an article.
    pub const REJECTED: &str = "rejected";
}

pub mod article {
    use sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, DeriveEntityModel)]
    #[sea_orm(table_name = "articles")]
    pub struct Model {
        #[sea_orm(primary_key)]
        pub id: i64,
        #[sea_orm(unique, indexed)]
        pub url: String,
        pub canonical_url: String,
        #[sea_orm(indexed)]
        pub site: String,
        pub title: String,
        pub description: String,
        /// JSON list.
        pub authors: Json,
        pub text: String,
        pub summary: String,
        /// JSON list.
        pub keywords: Json,
        /// JSON list.
        pub tags: Json,
        pub top_image: String,
        /// JSON list.
        pub images: Json,
        pub language: String,
        /// ISO 8601, as extracted.
        pub publish_date: Option<String>,
        /// Probability that the page is an article.
        pub article_score: Option<f64>,
        /// What the page is ([`crate::PageKind`], snake case).
        #[sea_orm(indexed)]
        pub kind: String,
        /// See [`super::status`].
        #[sea_orm(indexed)]
        pub review_status: String,
        /// The full JSON output of the article.
        pub data: Json,
        /// The downloaded page, gzipped, to re-parse and learn from later.
        pub html_gz: Option<Vec<u8>>,
        pub fetched_at: ChronoDateTimeUtc,
        pub updated_at: ChronoDateTimeUtc,
    }

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}

    impl ActiveModelBehavior for ActiveModel {}
}

pub mod revision {
    use sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, DeriveEntityModel)]
    #[sea_orm(table_name = "revisions")]
    pub struct Model {
        #[sea_orm(primary_key)]
        pub id: i64,
        #[sea_orm(indexed)]
        pub article_id: i64,
        pub field: String,
        pub old_value: String,
        pub new_value: String,
        /// Who made it, e.g. `human:alice` or `agent:claude`.
        pub source: String,
        pub created_at: ChronoDateTimeUtc,
    }

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}

    impl ActiveModelBehavior for ActiveModel {}
}

pub mod feedback {
    use sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, DeriveEntityModel)]
    #[sea_orm(table_name = "feedback")]
    pub struct Model {
        #[sea_orm(primary_key)]
        pub id: i64,
        #[sea_orm(indexed)]
        pub url: String,
        pub site: String,
        pub source: String,
        pub is_article: Option<bool>,
        pub rating: Option<i32>,
        /// The whole [`crate::Feedback`].
        pub payload: Json,
        pub created_at: ChronoDateTimeUtc,
    }

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}

    impl ActiveModelBehavior for ActiveModel {}
}

pub mod crawl_run {
    use sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, DeriveEntityModel)]
    #[sea_orm(table_name = "crawl_runs")]
    pub struct Model {
        #[sea_orm(primary_key)]
        pub id: i64,
        #[sea_orm(indexed)]
        pub site: String,
        pub started_at: ChronoDateTimeUtc,
        pub finished_at: ChronoDateTimeUtc,
        pub found: i64,
        pub new_articles: i64,
        pub errors: i64,
        /// Metrics snapshot of the run.
        pub metrics: Json,
    }

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}

    impl ActiveModelBehavior for ActiveModel {}
}

/// Feeds of the sites: RSS, Atom, JSON Feed and news sitemaps, each read
/// on its own schedule.
pub mod feed {
    use sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, DeriveEntityModel, serde::Serialize)]
    #[sea_orm(table_name = "feeds")]
    pub struct Model {
        #[sea_orm(primary_key)]
        pub id: i64,
        #[sea_orm(unique, indexed)]
        pub url: String,
        #[sea_orm(indexed)]
        pub site: String,
        /// rss, atom, json or sitemap; empty until a read showed which.
        pub kind: String,
        pub title: String,
        /// The page that linked to it.
        pub found_on: String,
        pub added_at: ChronoDateTimeUtc,
        pub last_read: Option<ChronoDateTimeUtc>,
        /// When to read it next (Unix seconds).
        #[sea_orm(indexed)]
        pub next_read: i64,
        /// The wait between reads, in seconds; adapts to how often the
        /// feed has new articles.
        pub interval: i64,
        /// For conditional requests.
        pub etag: String,
        pub last_modified: String,
        /// HTTP status of the last read (0: no answer).
        pub last_status: i64,
        pub last_items: i64,
        pub last_new: i64,
        /// New articles it brought in all.
        pub new_total: i64,
        pub reads: i64,
        /// Failed reads in a row.
        pub failures: i64,
        /// Not read any more: removed by a user, or not a feed after all.
        pub disabled: bool,
        pub last_error: String,
    }

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}

    impl ActiveModelBehavior for ActiveModel {}
}

pub use article::Model as StoredArticle;
pub use crawl_run::Model as CrawlRun;
pub use feed::Model as Feed;
pub use revision::Model as Revision;

/// What to look for in [`Store::search`]. Empty fields match everything.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Query {
    /// Words that must all appear in the title, description or text.
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub site: Option<String>,
    #[serde(default)]
    pub kind: Option<String>,
    #[serde(default)]
    pub review_status: Option<String>,
    #[serde(default)]
    pub limit: Option<u64>,
    #[serde(default)]
    pub offset: Option<u64>,
}

/// A crawl to record with [`Store::record_crawl`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NewCrawlRun {
    pub site: String,
    pub started_at: chrono::DateTime<Utc>,
    pub finished_at: chrono::DateTime<Utc>,
    pub found: i64,
    pub new_articles: i64,
    pub errors: i64,
    pub metrics: Value,
}

/// A feed to keep, for [`Store::add_feed`].
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct NewFeed {
    pub url: String,
    pub site: String,
    /// Empty when not known yet (a link that looks like a feed).
    pub kind: String,
    pub title: String,
    pub found_on: String,
    /// When to read it first (Unix seconds).
    pub next_read: i64,
    /// The first wait between reads, in seconds.
    pub interval: i64,
}

/// Counts over the whole store.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Stats {
    pub articles: u64,
    pub pending: u64,
    pub reviewed: u64,
    pub rejected: u64,
    pub revisions: u64,
    pub feedback: u64,
    pub crawl_runs: u64,
    pub sites: u64,
    #[serde(default)]
    pub feeds: u64,
}

/// What a review changed.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ReviewOutcome {
    /// The article after the review, if it is stored.
    pub article: Option<StoredArticleView>,
    pub revisions: Vec<String>,
}

/// A stored article as plain JSON friendly data.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct StoredArticleView {
    pub id: i64,
    pub url: String,
    pub site: String,
    pub title: String,
    pub description: String,
    pub authors: Value,
    pub publish_date: Option<String>,
    pub kind: String,
    pub review_status: String,
    pub article_score: Option<f64>,
    pub summary: String,
    pub text: String,
    pub top_image: String,
    pub language: String,
    pub updated_at: String,
}

impl From<&StoredArticle> for StoredArticleView {
    fn from(m: &StoredArticle) -> Self {
        StoredArticleView {
            id: m.id,
            url: m.url.clone(),
            site: m.site.clone(),
            title: m.title.clone(),
            description: m.description.clone(),
            authors: m.authors.clone(),
            publish_date: m.publish_date.clone(),
            kind: m.kind.clone(),
            review_status: m.review_status.clone(),
            article_score: m.article_score,
            summary: m.summary.clone(),
            text: m.text.clone(),
            top_image: m.top_image.clone(),
            language: m.language.clone(),
            updated_at: m.updated_at.to_rfc3339(),
        }
    }
}

/// Storage of articles, reviews and crawls.
pub trait Store: Send + Sync {
    /// Inserts or updates the article (by URL) and returns its id. A stored
    /// article that was reviewed keeps its reviewed fields.
    fn save(&self, a: &Article) -> Result<i64>;
    fn get(&self, id: i64) -> Result<Option<StoredArticle>>;
    fn get_by_url(&self, url: &str) -> Result<Option<StoredArticle>>;
    fn search(&self, q: &Query) -> Result<Vec<StoredArticle>>;
    fn delete(&self, id: i64) -> Result<bool>;
    /// Pending articles the classifier is least sure about first.
    fn review_queue(&self, limit: u64) -> Result<Vec<StoredArticle>>;
    /// Stores the feedback and, when it is about a stored article, applies
    /// its label and corrections to it, recording each change.
    fn review(&self, fb: &Feedback) -> Result<ReviewOutcome>;
    fn revisions(&self, article_id: i64) -> Result<Vec<Revision>>;
    fn record_crawl(&self, run: &NewCrawlRun) -> Result<i64>;
    fn crawl_runs(&self, site: Option<&str>, limit: u64) -> Result<Vec<CrawlRun>>;
    /// Keeps a feed; a feed already kept is returned as it is (enabled
    /// again if a user had removed it and `enable` is set). True if new.
    fn add_feed(&self, f: &NewFeed, enable: bool) -> Result<(Feed, bool)>;
    /// Feeds due to be read at `now`, the most overdue first.
    fn due_feeds(&self, now: i64, limit: u64) -> Result<Vec<Feed>>;
    /// Kept feeds (of one site), the most productive first.
    fn feeds(&self, site: Option<&str>, limit: u64) -> Result<Vec<Feed>>;
    /// Saves a feed's schedule and counters.
    fn update_feed(&self, f: &Feed) -> Result<()>;
    /// Stops reading a feed; true if it was kept.
    fn disable_feed(&self, url: &str) -> Result<bool>;
    fn stats(&self) -> Result<Stats>;
    /// The page HTML stored with the article.
    fn html(&self, id: i64) -> Result<Option<String>> {
        Ok(self
            .get(id)?
            .and_then(|m| m.html_gz)
            .and_then(|b| gunzip(&b)))
    }
}

fn gzip(s: &str) -> Option<Vec<u8>> {
    use std::io::Write;
    if s.is_empty() {
        return None;
    }
    let mut e = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    e.write_all(s.as_bytes()).ok()?;
    e.finish().ok()
}

fn gunzip(b: &[u8]) -> Option<String> {
    use std::io::Read;
    let mut s = String::new();
    flate2::read::GzDecoder::new(b)
        .read_to_string(&mut s)
        .ok()?;
    Some(s)
}

/// What [`submit`] did.
#[derive(Debug, Clone, Default, Serialize)]
pub struct Submitted {
    /// Changes made to the stored article.
    pub review: ReviewOutcome,
    /// What the engine learned; `None` when the page could not be parsed.
    pub learned: Option<crate::LearnReport>,
}

/// Takes a review from a person or an agent: stores it, applies it to the
/// stored article and trains the engine (classifier, site profile and
/// selectors) on it. The page is re-parsed from the stored HTML, or
/// downloaded when the article is not stored. Save the profiles after.
pub fn submit(store: &dyn Store, config: &crate::Config, fb: &Feedback) -> Result<Submitted> {
    let stored = store.get_by_url(&fb.url)?;
    let html = match &stored {
        Some(m) => store.html(m.id)?,
        None => None,
    };
    let mut a = Article::with_config(&fb.url, config.clone())?;
    match &html {
        Some(h) => {
            a.download_html(h);
        }
        None => {
            a.download();
        }
    }
    let learned = match a.parse() {
        Ok(_) => Some(a.learn(fb)?),
        Err(e) => {
            log::warn!("cannot parse {} to learn from the review: {e}", fb.url);
            config.profiles.apply_feedback(fb);
            None
        }
    };
    if stored.is_none() && a.is_parsed {
        store.save(&a)?;
    }
    Ok(Submitted {
        review: store.review(fb)?,
        learned,
    })
}

/// [`Store`] in a SQLite file.
pub struct SqliteStore {
    db: DatabaseConnection,
    rt: tokio::runtime::Runtime,
}

impl std::fmt::Debug for SqliteStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SqliteStore").finish_non_exhaustive()
    }
}

/// The default database: `$XDG_DATA_HOME/newspaper/articles.db`, or the
/// systemd state directory for the service. See [`crate::paths`].
pub fn default_path() -> std::path::PathBuf {
    crate::paths::database()
}

fn json_list<I: IntoIterator<Item = S>, S: Into<String>>(it: I) -> Value {
    Value::Array(it.into_iter().map(|s| Value::String(s.into())).collect())
}

fn kind_name(k: PageKind) -> String {
    serde_json::to_value(k)
        .ok()
        .and_then(|v| v.as_str().map(str::to_string))
        .unwrap_or_default()
}

impl SqliteStore {
    /// Opens (and creates when missing) the database file.
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref();
        if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
            std::fs::create_dir_all(dir)?;
        }
        Self::connect(&format!("sqlite://{}?mode=rwc", path.display()))
    }

    /// A database in memory, for tests.
    pub fn memory() -> Result<Self> {
        Self::connect("sqlite::memory:")
    }

    fn connect(url: &str) -> Result<Self> {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        let db = rt.block_on(async {
            let mut opts = sea_orm::ConnectOptions::new(url.to_string());
            // One connection: an in memory database is per connection, and
            // SQLite serializes writes anyway.
            opts.max_connections(1).sqlx_logging(false);
            let db = Database::connect(opts).await?;
            db.execute_unprepared("PRAGMA journal_mode=WAL; PRAGMA foreign_keys=ON;")
                .await?;
            let schema = Schema::new(db.get_database_backend());
            macro_rules! table {
                ($e:expr) => {{
                    db.execute(schema.create_table_from_entity($e).if_not_exists())
                        .await?;
                    for mut ix in schema.create_index_from_entity($e) {
                        db.execute(ix.if_not_exists()).await?;
                    }
                }};
            }
            table!(article::Entity);
            table!(revision::Entity);
            table!(feedback::Entity);
            table!(crawl_run::Entity);
            table!(feed::Entity);
            Ok::<_, sea_orm::DbErr>(db)
        })?;
        Ok(SqliteStore { db, rt })
    }

    /// Runs a query to completion. From inside an async runtime (the
    /// daemon's gRPC handlers) it runs on a scoped thread, as a runtime
    /// cannot block inside another.
    fn block<F>(&self, f: F) -> F::Output
    where
        F: std::future::Future + Send,
        F::Output: Send,
    {
        if tokio::runtime::Handle::try_current().is_ok() {
            std::thread::scope(|s| {
                s.spawn(|| self.rt.block_on(f))
                    .join()
                    .expect("database thread")
            })
        } else {
            self.rt.block_on(f)
        }
    }

    /// Applies one correction to the model; returns the old value when it changed.
    fn correct(
        m: &mut article::ActiveModel,
        cur: &StoredArticle,
        field: &str,
        value: &str,
    ) -> Option<String> {
        let old = match field {
            "title" => {
                m.title = Set(value.to_string());
                cur.title.clone()
            }
            "description" => {
                m.description = Set(value.to_string());
                cur.description.clone()
            }
            "text" | "body" => {
                m.text = Set(value.to_string());
                cur.text.clone()
            }
            "summary" => {
                m.summary = Set(value.to_string());
                cur.summary.clone()
            }
            "top_image" => {
                m.top_image = Set(value.to_string());
                cur.top_image.clone()
            }
            "publish_date" => {
                let d = crate::dates::parse_date(value)
                    .map(|d| d.to_iso())
                    .unwrap_or_else(|| value.to_string());
                m.publish_date = Set(Some(d));
                cur.publish_date.clone().unwrap_or_default()
            }
            "authors" => {
                m.authors = Set(json_list(
                    value.split(',').map(str::trim).filter(|s| !s.is_empty()),
                ));
                cur.authors
                    .as_array()
                    .map(|a| {
                        a.iter()
                            .filter_map(|v| v.as_str())
                            .collect::<Vec<_>>()
                            .join(", ")
                    })
                    .unwrap_or_default()
            }
            "language" => {
                m.language = Set(value.to_string());
                cur.language.clone()
            }
            _ => return None,
        };
        (old != value).then_some(old)
    }
}

impl Store for SqliteStore {
    fn save(&self, a: &Article) -> Result<i64> {
        let data = a.to_value()?;
        let now = Utc::now();
        let kind = match a.article_score {
            Some(s) if s < 0.5 => "unknown".to_string(),
            _ => kind_name(PageKind::Article),
        };
        self.block(async {
            let existing = article::Entity::find()
                .filter(article::Column::Url.eq(a.url.as_str()))
                .one(&self.db)
                .await?;
            let mut m = article::ActiveModel {
                url: Set(a.url.clone()),
                canonical_url: Set(a.canonical_link.clone()),
                site: Set(site_of(&a.url)),
                summary: Set(a.summary.clone()),
                keywords: Set(json_list(a.keywords.iter().cloned())),
                tags: Set(json_list(a.tags.iter().cloned())),
                images: Set(json_list(a.images.iter().cloned())),
                article_score: Set(a.article_score),
                data: Set(data),
                html_gz: Set(gzip(&a.html)),
                updated_at: Set(now),
                ..Default::default()
            };
            let reviewed = existing
                .as_ref()
                .is_some_and(|e| e.review_status != status::PENDING);
            if !reviewed {
                m.title = Set(a.title.clone());
                m.description = Set(a.meta_description.clone());
                m.authors = Set(json_list(a.authors.iter().cloned()));
                m.text = Set(a.text.clone());
                m.top_image = Set(a.top_image.clone());
                m.language = Set(a.config.language().to_string());
                m.publish_date = Set(a.publish_date.map(|d| d.to_iso()));
                m.kind = Set(kind);
            }
            match existing {
                Some(e) => {
                    m.id = Set(e.id);
                    m.update(&self.db).await.map(|r| r.id)
                }
                None => {
                    m.review_status = Set(status::PENDING.to_string());
                    m.fetched_at = Set(now);
                    m.insert(&self.db).await.map(|r| r.id)
                }
            }
        })
        .map_err(Into::into)
    }

    fn get(&self, id: i64) -> Result<Option<StoredArticle>> {
        Ok(self.block(article::Entity::find_by_id(id).one(&self.db))?)
    }

    fn get_by_url(&self, url: &str) -> Result<Option<StoredArticle>> {
        Ok(self.block(
            article::Entity::find()
                .filter(
                    article::Column::Url
                        .eq(url)
                        .or(article::Column::CanonicalUrl.eq(url)),
                )
                .one(&self.db),
        )?)
    }

    fn search(&self, q: &Query) -> Result<Vec<StoredArticle>> {
        let mut s = article::Entity::find();
        for w in q.text.split_whitespace() {
            s = s.filter(
                article::Column::Title
                    .contains(w)
                    .or(article::Column::Description.contains(w))
                    .or(article::Column::Text.contains(w)),
            );
        }
        if let Some(site) = &q.site {
            s = s.filter(article::Column::Site.eq(site.as_str()));
        }
        if let Some(k) = &q.kind {
            s = s.filter(article::Column::Kind.eq(k.as_str()));
        }
        if let Some(r) = &q.review_status {
            s = s.filter(article::Column::ReviewStatus.eq(r.as_str()));
        }
        let s = s
            .order_by_desc(article::Column::PublishDate)
            .order_by_desc(article::Column::Id)
            .limit(q.limit.unwrap_or(20))
            .offset(q.offset.unwrap_or(0));
        Ok(self.block(s.all(&self.db))?)
    }

    fn delete(&self, id: i64) -> Result<bool> {
        Ok(self
            .block(async {
                revision::Entity::delete_many()
                    .filter(revision::Column::ArticleId.eq(id))
                    .exec(&self.db)
                    .await?;
                article::Entity::delete_by_id(id).exec(&self.db).await
            })?
            .rows_affected
            > 0)
    }

    fn review_queue(&self, limit: u64) -> Result<Vec<StoredArticle>> {
        Ok(self.block(
            article::Entity::find()
                .filter(article::Column::ReviewStatus.eq(status::PENDING))
                .order_by(
                    Expr::cust("abs(coalesce(article_score, 0.5) - 0.5)"),
                    Order::Asc,
                )
                .order_by_desc(article::Column::Id)
                .limit(limit)
                .all(&self.db),
        )?)
    }

    fn review(&self, fb: &Feedback) -> Result<ReviewOutcome> {
        let now = Utc::now();
        let payload = serde_json::to_value(fb)?;
        self.block(async {
            feedback::ActiveModel {
                url: Set(fb.url.clone()),
                site: Set(site_of(&fb.url)),
                source: Set(fb.source.clone()),
                is_article: Set(fb.is_article),
                rating: Set(fb.rating.map(i32::from)),
                payload: Set(payload),
                created_at: Set(now),
                ..Default::default()
            }
            .insert(&self.db)
            .await?;
            let Some(cur) = article::Entity::find()
                .filter(
                    article::Column::Url
                        .eq(fb.url.as_str())
                        .or(article::Column::CanonicalUrl.eq(fb.url.as_str())),
                )
                .one(&self.db)
                .await?
            else {
                return Ok(ReviewOutcome::default());
            };
            let mut m: article::ActiveModel = cur.clone().into();
            let mut changes = Vec::new();
            let mut record =
                |field: &str, old: String, new: String| changes.push((field.to_string(), old, new));
            for (field, value) in &fb.corrections {
                if let Some(old) = Self::correct(&mut m, &cur, field, value) {
                    record(
                        if field == "body" { "text" } else { field },
                        old,
                        value.clone(),
                    );
                }
            }
            let kind = match (fb.kind, fb.is_article) {
                (Some(k), _) => Some(kind_name(k)),
                (None, Some(true)) => Some(kind_name(PageKind::Article)),
                (None, Some(false)) => Some(kind_name(PageKind::Other)),
                _ => None,
            };
            if let Some(k) = kind.filter(|k| *k != cur.kind) {
                m.kind = Set(k.clone());
                record("kind", cur.kind.clone(), k);
            }
            let st = match fb.is_article.or(fb.kind.map(|k| k == PageKind::Article)) {
                Some(false) => status::REJECTED,
                _ => status::REVIEWED,
            };
            if st != cur.review_status {
                m.review_status = Set(st.to_string());
                record("review_status", cur.review_status.clone(), st.to_string());
            }
            m.updated_at = Set(now);
            let updated = m.update(&self.db).await?;
            let mut names = Vec::new();
            for (field, old, new) in changes {
                names.push(field.clone());
                revision::ActiveModel {
                    article_id: Set(cur.id),
                    field: Set(field),
                    old_value: Set(old),
                    new_value: Set(new),
                    source: Set(fb.source.clone()),
                    created_at: Set(now),
                    ..Default::default()
                }
                .insert(&self.db)
                .await?;
            }
            Ok::<_, sea_orm::DbErr>(ReviewOutcome {
                article: Some((&updated).into()),
                revisions: names,
            })
        })
        .map_err(Into::into)
    }

    fn revisions(&self, article_id: i64) -> Result<Vec<Revision>> {
        Ok(self.block(
            revision::Entity::find()
                .filter(revision::Column::ArticleId.eq(article_id))
                .order_by_asc(revision::Column::Id)
                .all(&self.db),
        )?)
    }

    fn record_crawl(&self, run: &NewCrawlRun) -> Result<i64> {
        Ok(self
            .block(
                crawl_run::ActiveModel {
                    site: Set(run.site.clone()),
                    started_at: Set(run.started_at),
                    finished_at: Set(run.finished_at),
                    found: Set(run.found),
                    new_articles: Set(run.new_articles),
                    errors: Set(run.errors),
                    metrics: Set(run.metrics.clone()),
                    ..Default::default()
                }
                .insert(&self.db),
            )?
            .id)
    }

    fn crawl_runs(&self, site: Option<&str>, limit: u64) -> Result<Vec<CrawlRun>> {
        let mut s = crawl_run::Entity::find();
        if let Some(site) = site {
            s = s.filter(crawl_run::Column::Site.eq(site));
        }
        Ok(self.block(
            s.order_by_desc(crawl_run::Column::Id)
                .limit(limit)
                .all(&self.db),
        )?)
    }

    fn add_feed(&self, f: &NewFeed, enable: bool) -> Result<(Feed, bool)> {
        Ok(self.block(async {
            if let Some(m) = feed::Entity::find()
                .filter(feed::Column::Url.eq(&f.url))
                .one(&self.db)
                .await?
            {
                if enable && m.disabled {
                    let mut a: feed::ActiveModel = m.into();
                    a.disabled = Set(false);
                    a.failures = Set(0);
                    a.next_read = Set(f.next_read);
                    return Ok::<_, sea_orm::DbErr>((a.update(&self.db).await?, false));
                }
                return Ok((m, false));
            }
            let m = feed::ActiveModel {
                url: Set(f.url.clone()),
                site: Set(f.site.clone()),
                kind: Set(f.kind.clone()),
                title: Set(f.title.clone()),
                found_on: Set(f.found_on.clone()),
                added_at: Set(Utc::now()),
                last_read: Set(None),
                next_read: Set(f.next_read),
                interval: Set(f.interval),
                etag: Set(String::new()),
                last_modified: Set(String::new()),
                last_status: Set(0),
                last_items: Set(0),
                last_new: Set(0),
                new_total: Set(0),
                reads: Set(0),
                failures: Set(0),
                disabled: Set(false),
                last_error: Set(String::new()),
                ..Default::default()
            }
            .insert(&self.db)
            .await?;
            Ok((m, true))
        })?)
    }

    fn due_feeds(&self, now: i64, limit: u64) -> Result<Vec<Feed>> {
        Ok(self.block(
            feed::Entity::find()
                .filter(feed::Column::Disabled.eq(false))
                .filter(feed::Column::NextRead.lte(now))
                .order_by_asc(feed::Column::NextRead)
                .limit(limit)
                .all(&self.db),
        )?)
    }

    fn feeds(&self, site: Option<&str>, limit: u64) -> Result<Vec<Feed>> {
        let mut s = feed::Entity::find();
        if let Some(site) = site {
            s = s.filter(feed::Column::Site.eq(site));
        }
        Ok(self.block(
            s.order_by_asc(feed::Column::Disabled)
                .order_by_desc(feed::Column::NewTotal)
                .order_by_asc(feed::Column::Id)
                .limit(limit)
                .all(&self.db),
        )?)
    }

    fn update_feed(&self, f: &Feed) -> Result<()> {
        // Every field is written (the id stays the key).
        let a: feed::ActiveModel = feed::ActiveModel::from(f.clone()).reset_all();
        self.block(a.update(&self.db))?;
        Ok(())
    }

    fn disable_feed(&self, url: &str) -> Result<bool> {
        let r = self.block(
            feed::Entity::update_many()
                .col_expr(feed::Column::Disabled, Expr::value(true))
                .filter(feed::Column::Url.eq(url))
                .exec(&self.db),
        )?;
        Ok(r.rows_affected > 0)
    }

    fn stats(&self) -> Result<Stats> {
        Ok(self.block(async {
            let by = |st: &'static str| {
                article::Entity::find()
                    .filter(article::Column::ReviewStatus.eq(st))
                    .count(&self.db)
            };
            let sites = article::Entity::find()
                .select_only()
                .column(article::Column::Site)
                .distinct()
                .count(&self.db)
                .await?;
            Ok::<_, sea_orm::DbErr>(Stats {
                articles: article::Entity::find().count(&self.db).await?,
                pending: by(status::PENDING).await?,
                reviewed: by(status::REVIEWED).await?,
                rejected: by(status::REJECTED).await?,
                revisions: revision::Entity::find().count(&self.db).await?,
                feedback: feedback::Entity::find().count(&self.db).await?,
                crawl_runs: crawl_run::Entity::find().count(&self.db).await?,
                sites,
                feeds: feed::Entity::find()
                    .filter(feed::Column::Disabled.eq(false))
                    .count(&self.db)
                    .await?,
            })
        })?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Config;

    fn parsed(url: &str, html: &str) -> Article {
        let mut c = Config::default();
        c.profiles = crate::Profiles::disabled();
        let mut a = Article::with_config(url, c).unwrap();
        a.download_html(html);
        a.parse().unwrap();
        a
    }

    const HTML: &str = "<html><head><title>Big storm hits the coast</title>\
        <meta name=\"description\" content=\"A storm.\"></head><body><article>\
        <h1>Big storm hits the coast</h1><p>By Jane Doe</p>\
        <p>The storm brought heavy rain and strong winds to the coast on Monday, \
        and officials said the damage was still being counted across the region.</p>\
        <p>Thousands of homes lost power as the storm moved inland during the night, \
        while emergency crews worked to clear roads that had been blocked.</p>\
        </article></body></html>";

    #[test]
    fn save_search_review() {
        let s = SqliteStore::memory().unwrap();
        let a = parsed("https://example.com/2024/01/02/storm.html", HTML);
        let id = s.save(&a).unwrap();
        assert_eq!(s.save(&a).unwrap(), id, "saving again updates");
        let got = s.get(id).unwrap().unwrap();
        assert_eq!(got.site, "example.com");
        assert_eq!(got.review_status, status::PENDING);
        assert_eq!(
            s.search(&Query {
                text: "storm power".into(),
                ..Default::default()
            })
            .unwrap()
            .len(),
            1
        );
        assert!(
            s.search(&Query {
                text: "volcano".into(),
                ..Default::default()
            })
            .unwrap()
            .is_empty()
        );
        assert_eq!(s.review_queue(10).unwrap().len(), 1);

        let mut fb = Feedback {
            url: a.url.clone(),
            source: "agent:test".into(),
            is_article: Some(true),
            ..Default::default()
        };
        fb.corrections
            .insert("title".into(), "Storm hits the coast".into());
        fb.corrections
            .insert("authors".into(), "Jane Doe, John Roe".into());
        let out = s.review(&fb).unwrap();
        assert!(out.revisions.contains(&"title".to_string()), "{out:?}");
        let got = s.get(id).unwrap().unwrap();
        assert_eq!(got.title, "Storm hits the coast");
        assert_eq!(got.review_status, status::REVIEWED);
        assert_eq!(got.authors, serde_json::json!(["Jane Doe", "John Roe"]));
        assert!(
            s.revisions(id)
                .unwrap()
                .iter()
                .any(|r| r.field == "title" && r.source == "agent:test")
        );
        assert!(s.review_queue(10).unwrap().is_empty());

        // A new crawl does not undo the review.
        s.save(&a).unwrap();
        assert_eq!(s.get(id).unwrap().unwrap().title, "Storm hits the coast");

        let st = s.stats().unwrap();
        assert_eq!(
            (st.articles, st.reviewed, st.feedback, st.sites),
            (1, 1, 1, 1)
        );
        assert!(s.html(id).unwrap().unwrap().contains("Thousands of homes"));
        assert!(s.delete(id).unwrap());
        assert!(s.get(id).unwrap().is_none());
    }

    #[test]
    fn reject_and_crawls() {
        let s = SqliteStore::memory().unwrap();
        let a = parsed("https://example.com/tag/weather", HTML);
        let id = s.save(&a).unwrap();
        let fb = Feedback {
            url: a.url.clone(),
            source: "human:test".into(),
            is_article: Some(false),
            kind: Some(PageKind::Listing),
            ..Default::default()
        };
        s.review(&fb).unwrap();
        let got = s.get(id).unwrap().unwrap();
        assert_eq!(
            (got.review_status.as_str(), got.kind.as_str()),
            (status::REJECTED, "listing")
        );

        let now = Utc::now();
        s.record_crawl(&NewCrawlRun {
            site: "example.com".into(),
            started_at: now,
            finished_at: now,
            found: 3,
            new_articles: 1,
            errors: 0,
            metrics: serde_json::json!({}),
        })
        .unwrap();
        assert_eq!(s.crawl_runs(Some("example.com"), 5).unwrap().len(), 1);
        assert!(s.crawl_runs(Some("other.org"), 5).unwrap().is_empty());
    }
}
