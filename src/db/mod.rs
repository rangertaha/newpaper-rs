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
    Order, PaginatorTrait, QueryFilter, QueryOrder, QuerySelect, Schema, Set, TransactionTrait,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

mod crud;
mod migrate;
pub use crud::EntityEdit;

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
        #[sea_orm(column_name = "canonical", indexed)]
        pub canonical_url: String,
        #[sea_orm(indexed)]
        pub site: String,
        pub title: String,
        pub description: String,
        /// JSON list.
        pub authors: Json,
        /// Who publishes it: JSON-LD's publisher, else `og:site_name`, else
        /// the domain.
        #[sea_orm(default_value = "")]
        pub publisher: String,
        pub text: String,
        pub summary: String,
        /// JSON list.
        pub keywords: Json,
        /// JSON list.
        pub tags: Json,
        #[sea_orm(column_name = "image")]
        pub top_image: String,
        /// JSON list.
        pub images: Json,
        pub language: String,
        /// ISO 8601, as extracted.
        #[sea_orm(column_name = "published")]
        pub publish_date: Option<String>,
        /// Probability that the page is an article.
        #[sea_orm(column_name = "score")]
        pub article_score: Option<f64>,
        /// What the page is ([`crate::PageKind`], snake case).
        #[sea_orm(indexed)]
        pub kind: String,
        /// See [`super::status`].
        #[sea_orm(indexed)]
        #[sea_orm(column_name = "review")]
        pub review_status: String,
        /// The full JSON output of the article.
        pub data: Json,
        /// The downloaded page, gzipped, to re-parse and learn from later.
        #[sea_orm(column_name = "html")]
        pub html_gz: Option<Vec<u8>>,
        #[sea_orm(column_name = "fetched")]
        pub fetched_at: ChronoDateTimeUtc,
        #[sea_orm(column_name = "updated")]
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
        #[sea_orm(column_name = "article")]
        pub article_id: i64,
        pub field: String,
        #[sea_orm(column_name = "old")]
        pub old_value: String,
        #[sea_orm(column_name = "new")]
        pub new_value: String,
        /// Who made it, e.g. `human:alice` or `agent:claude`.
        pub source: String,
        #[sea_orm(column_name = "created")]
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
        #[sea_orm(column_name = "verdict")]
        pub is_article: Option<bool>,
        pub rating: Option<i32>,
        /// The whole [`crate::Feedback`].
        pub payload: Json,
        #[sea_orm(column_name = "created")]
        pub created_at: ChronoDateTimeUtc,
    }

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}

    impl ActiveModelBehavior for ActiveModel {}
}

pub mod crawl_run {
    use sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, DeriveEntityModel)]
    #[sea_orm(table_name = "crawls")]
    pub struct Model {
        #[sea_orm(primary_key)]
        pub id: i64,
        #[sea_orm(indexed)]
        pub site: String,
        #[sea_orm(column_name = "started")]
        pub started_at: ChronoDateTimeUtc,
        #[sea_orm(column_name = "finished")]
        pub finished_at: ChronoDateTimeUtc,
        pub found: i64,
        #[sea_orm(column_name = "fresh")]
        pub new_articles: i64,
        pub errors: i64,
        /// Metrics snapshot of the run.
        pub metrics: Json,
    }

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}

    impl ActiveModelBehavior for ActiveModel {}
}

/// Settings clients changed through the API, by name (`http.max_per_site`),
/// applied over the service's configuration file.
pub mod setting_override {
    use sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, DeriveEntityModel)]
    #[sea_orm(table_name = "settings")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub key: String,
        pub value: String,
        #[sea_orm(column_name = "updated")]
        pub updated_at: ChronoDateTimeUtc,
    }

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}

    impl ActiveModelBehavior for ActiveModel {}
}

/// What the user wants watched, sent from a client: keywords, regular
/// expressions, IPTC Media Topics (by code) and named entities.
pub mod interest {
    use sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, DeriveEntityModel, serde::Serialize)]
    #[sea_orm(table_name = "watches")]
    pub struct Model {
        #[sea_orm(primary_key)]
        pub id: i64,
        /// keyword, regex, topic or entity.
        #[sea_orm(indexed)]
        pub kind: String,
        pub value: String,
        #[sea_orm(column_name = "created")]
        pub created_at: ChronoDateTimeUtc,
    }

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}

    impl ActiveModelBehavior for ActiveModel {}
}

/// The sites crawled, ranked by what their crawls bring: how many new
/// articles, how many matching the watch rules, and how reliably the site
/// answers. Each crawl updates its site's row; the ranks are redone at
/// most once a minute.
pub mod site {
    use sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, DeriveEntityModel, serde::Serialize)]
    #[sea_orm(table_name = "sites")]
    pub struct Model {
        #[sea_orm(primary_key)]
        pub id: i64,
        #[sea_orm(unique, indexed)]
        pub site: String,
        /// 1 for the best site; 0 until first ranked.
        #[sea_orm(indexed)]
        pub rank: i64,
        /// `(new_rate + 5 * hit_rate) * uptime`.
        #[sea_orm(indexed)]
        pub score: f64,
        /// Moving averages over the last crawls (each crawl weighs 1/5):
        /// new articles per crawl, watched matches per crawl, and the share
        /// of crawls the site answered.
        #[sea_orm(column_name = "freshness")]
        pub new_rate: f64,
        #[sea_orm(column_name = "yield")]
        pub hit_rate: f64,
        pub uptime: f64,
        pub crawls: i64,
        /// Crawls in a row that failed.
        pub failures: i64,
        pub articles: i64,
        pub hits: i64,
        #[sea_orm(column_name = "crawled")]
        pub last_crawl: ChronoDateTimeUtc,
        /// When a crawl last brought a new article.
        #[sea_orm(column_name = "refreshed")]
        pub last_new: Option<ChronoDateTimeUtc>,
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
        #[sea_orm(column_name = "referrer")]
        pub found_on: String,
        #[sea_orm(column_name = "added")]
        pub added_at: ChronoDateTimeUtc,
        #[sea_orm(column_name = "read")]
        pub last_read: Option<ChronoDateTimeUtc>,
        /// When to read it next (Unix seconds).
        #[sea_orm(indexed)]
        #[sea_orm(column_name = "due")]
        pub next_read: i64,
        /// The wait between reads, in seconds; adapts to how often the
        /// feed has new articles.
        pub interval: i64,
        /// For conditional requests.
        pub etag: String,
        #[sea_orm(column_name = "modified")]
        pub last_modified: String,
        /// HTTP status of the last read (0: no answer).
        #[sea_orm(column_name = "status")]
        pub last_status: i64,
        #[sea_orm(column_name = "items")]
        pub last_items: i64,
        #[sea_orm(column_name = "fresh")]
        pub last_new: i64,
        /// New articles it brought in all.
        #[sea_orm(column_name = "total")]
        pub new_total: i64,
        pub reads: i64,
        /// Failed reads in a row.
        pub failures: i64,
        /// Not read any more: removed by a user, or not a feed after all.
        pub disabled: bool,
        #[sea_orm(column_name = "error")]
        pub last_error: String,
    }

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}

    impl ActiveModelBehavior for ActiveModel {}
}

/// A story: one AI-written article that sums up a group of stored articles
/// about the same thing, with its sources in [`story_article`].
pub mod story {
    use sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, DeriveEntityModel, serde::Serialize)]
    #[sea_orm(table_name = "stories")]
    pub struct Model {
        #[sea_orm(primary_key)]
        pub id: i64,
        /// Names the group: the id of its first source article, so a story
        /// is updated, not repeated, when articles join the group.
        #[sea_orm(unique, indexed)]
        pub key: String,
        pub title: String,
        /// The AI-written text, with numbered citations (\[1\], \[2\]...) of
        /// its sources in their order in [`super::story_article`].
        pub summary: String,
        /// The model that wrote it; every story is AI-generated.
        pub model: String,
        #[sea_orm(column_name = "created")]
        pub created_at: ChronoDateTimeUtc,
        #[sea_orm(column_name = "updated")]
        pub updated_at: ChronoDateTimeUtc,
        /// Sources cited in its text (at most [`crate::stories::MAX_SOURCES`]).
        pub sources: i64,
        /// The group's articles when its text was written: the text is
        /// rewritten once the group has grown enough.
        #[sea_orm(column_name = "written")]
        pub written_articles: i64,
        // Metrics, updated as articles join the group; their history is in
        // [`super::story_metric`].
        /// All the articles of its group.
        pub articles: i64,
        /// Distinct sites among them.
        pub sites: i64,
        /// When its first and newest articles were fetched.
        #[sea_orm(column_name = "first")]
        pub first_seen: Option<ChronoDateTimeUtc>,
        #[sea_orm(indexed)]
        #[sea_orm(column_name = "last")]
        pub last_seen: Option<ChronoDateTimeUtc>,
        /// Articles per hour over the last 6 hours: how fast it grows.
        pub velocity: f64,
        /// Mean similarity of its articles to their centre (0 to 1): how
        /// closely they are about the same thing.
        pub cohesion: f64,
        /// The watch rules (`[watch]`) the story matches, one per line;
        /// empty when none.
        pub matches: String,
    }

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}

    impl ActiveModelBehavior for ActiveModel {}
}

/// The source articles of a story, in citation order.
pub mod story_article {
    use sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, DeriveEntityModel, serde::Serialize)]
    #[sea_orm(table_name = "members")]
    pub struct Model {
        #[sea_orm(primary_key)]
        pub id: i64,
        #[sea_orm(indexed)]
        #[sea_orm(column_name = "story")]
        pub story_id: i64,
        #[sea_orm(indexed)]
        #[sea_orm(column_name = "article")]
        pub article_id: i64,
        /// Its number in the story's citations, from 1; 0 for articles of
        /// the group the text does not cite.
        pub position: i64,
    }

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}

    impl ActiveModelBehavior for ActiveModel {}
}

/// A backfill job: a site's articles of past dates, with the URLs found and
/// how far it got, so it resumes where it stopped.
pub mod backfill {
    use sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, DeriveEntityModel, serde::Serialize)]
    #[sea_orm(table_name = "backfills")]
    pub struct Model {
        #[sea_orm(primary_key)]
        pub id: i64,
        /// The site's home page.
        pub site: String,
        /// Articles published from this time, and before `to_date`.
        #[sea_orm(column_name = "since")]
        pub from_date: ChronoDateTimeUtc,
        #[sea_orm(column_name = "until")]
        pub to_date: ChronoDateTimeUtc,
        /// Also look in the Wayback Machine's index.
        pub wayback: bool,
        /// [`crate::backfill::status`].
        pub status: String,
        /// URLs found, and how many of them were handled.
        pub found: i64,
        pub done: i64,
        pub saved: i64,
        /// Stored already.
        pub skipped: i64,
        /// Not downloaded, or not an article.
        pub failed: i64,
        /// The URLs found, as a JSON list.
        #[serde(skip)]
        pub queue: String,
        #[sea_orm(column_name = "created")]
        pub created_at: ChronoDateTimeUtc,
        #[sea_orm(column_name = "updated")]
        pub updated_at: ChronoDateTimeUtc,
    }

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}

    impl ActiveModelBehavior for ActiveModel {}
}

/// A story's metrics over time: a row each time they change.
pub mod story_metric {
    use sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, DeriveEntityModel, serde::Serialize)]
    #[sea_orm(table_name = "snapshots")]
    pub struct Model {
        #[sea_orm(primary_key)]
        pub id: i64,
        #[sea_orm(indexed)]
        #[sea_orm(column_name = "story")]
        pub story_id: i64,
        pub at: ChronoDateTimeUtc,
        pub articles: i64,
        pub sites: i64,
        pub velocity: f64,
        pub cohesion: f64,
    }

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}

    impl ActiveModelBehavior for ActiveModel {}
}

/// What a vector or a topic row belongs to.
pub mod kind {
    pub const ARTICLE: &str = "article";
    pub const STORY: &str = "story";
    pub const ENTITY: &str = "entity";
    pub const TOPIC: &str = "topic";
}

/// Vectors: an article's embedding (its title and lead), an IPTC topic's
/// (owner 0, `code` set), an entity's running mean of its articles'
/// (`count` of them). The schema is shared with the Go port.
pub mod vector {
    use sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, DeriveEntityModel)]
    #[sea_orm(table_name = "vectors")]
    pub struct Model {
        /// [`super::kind`].
        #[sea_orm(primary_key, auto_increment = false)]
        pub kind: String,
        #[sea_orm(primary_key, auto_increment = false, indexed)]
        pub owner: i64,
        /// The IPTC code of a topic's vector; empty otherwise.
        #[sea_orm(primary_key, auto_increment = false)]
        pub code: String,
        #[sea_orm(primary_key, auto_increment = false)]
        pub model: String,
        /// f32s, little-endian.
        pub vector: Vec<u8>,
        /// Vectors averaged into it (1 but for entities).
        pub count: i64,
        pub tagged: String,
        pub updated: String,
    }

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}

    impl ActiveModelBehavior for ActiveModel {}
}

/// IPTC Media Topics of articles, stories and entities, ranked. The
/// schema is shared with the Go port.
pub mod tag {
    use sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, DeriveEntityModel, serde::Serialize)]
    #[sea_orm(table_name = "topics")]
    pub struct Model {
        /// [`super::kind`].
        #[sea_orm(primary_key, auto_increment = false)]
        pub kind: String,
        #[sea_orm(primary_key, auto_increment = false, indexed)]
        pub owner: i64,
        #[sea_orm(primary_key, auto_increment = false, indexed)]
        pub code: String,
        /// 1 for the best.
        pub rank: i64,
        /// How well it fits, 0 to 1.
        pub score: f64,
        /// What tagged it: an embedding model, `lexical` or `llm`.
        pub model: String,
        pub tagged: String,
    }

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}

    impl ActiveModelBehavior for ActiveModel {}
}

/// An IPTC Media Topic, with a vector once embedded (one per model).
#[derive(Clone, Debug, PartialEq, Default, serde::Serialize)]
pub struct Topic {
    /// The IPTC code, such as `16000000` (conflict, war and peace).
    pub code: String,
    /// The broader topic's code; empty at the top level.
    pub parent: String,
    pub label: String,
    pub definition: String,
    /// 1 for the 17 top-level topics.
    pub level: i64,
    /// The embedding model of `vector`; empty until embedded.
    pub model: String,
    #[serde(skip)]
    pub vector: Vec<u8>,
}

/// An article's IPTC topic.
#[derive(Clone, Debug, PartialEq, serde::Serialize)]
pub struct ArticleTopic {
    pub article_id: i64,
    pub code: String,
    pub score: f64,
    pub rank: i64,
    /// What tagged it.
    pub source: String,
}

/// A story's IPTC topic.
#[derive(Clone, Debug, PartialEq, serde::Serialize)]
pub struct StoryTopic {
    pub story_id: i64,
    pub code: String,
    pub score: f64,
}

/// A named entity: a person, organization, place or other, once per type
/// and key. The schema is shared with the Go port of newspaper.
pub mod entity {
    use sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, DeriveEntityModel, serde::Serialize)]
    #[sea_orm(table_name = "entities")]
    pub struct Model {
        #[sea_orm(primary_key)]
        pub id: i64,
        /// [`crate::db::entity_type`]: PERSON, ORG, LOCATION or MISC.
        #[sea_orm(column_name = "type")]
        #[serde(rename = "type")]
        pub entity_type: String,
        /// [`crate::db::entity_key`] of the name; unique with the type.
        #[sea_orm(indexed)]
        pub key: String,
        /// The name as shown, e.g. "John Thune".
        pub name: String,
        /// Role or position, e.g. "Senate majority leader"; "" if unknown.
        pub title: String,
        /// One line about it; "" if unknown.
        pub description: String,
        /// Other names it goes by: a JSON array, e.g. ["Thune","Sen. Thune"].
        pub aliases: String,
        /// Anything else: a JSON object, e.g. {"wikidata":"Q1340034"}.
        pub meta: String,
        /// Articles that name it, and its mentions over them.
        pub articles: i64,
        pub mentions: i64,
        /// RFC 3339 UTC with seconds, e.g. "2026-12-16T05:40:12Z".
        #[sea_orm(column_name = "first")]
        pub first_seen: String,
        #[sea_orm(column_name = "last")]
        pub last_seen: String,
    }

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}

    impl ActiveModelBehavior for ActiveModel {}
}

/// The forms an entity is named by, matched when names are resolved:
/// the ones written (weight 1) and derived from them (0.7).
pub mod name_form {
    use sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, DeriveEntityModel)]
    #[sea_orm(table_name = "names")]
    pub struct Model {
        /// A match key ([`crate::resolve::match_key`]).
        #[sea_orm(primary_key, auto_increment = false)]
        pub name: String,
        #[sea_orm(primary_key, auto_increment = false, indexed)]
        pub entity: i64,
        #[sea_orm(column_name = "type")]
        pub entity_type: String,
        pub weight: f64,
        /// Articles naming the entity by this form.
        pub articles: i64,
    }

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}

    impl ActiveModelBehavior for ActiveModel {}
}

/// Extraction and URL rules, stored once per scope (see
/// [`crate::rules`]). The Go port's `rules` table.
pub mod rule {
    use sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, DeriveEntityModel)]
    #[sea_orm(table_name = "rules")]
    pub struct Model {
        #[sea_orm(primary_key)]
        pub id: i64,
        /// `global`, `cms:<family>` or `site:<domain>`.
        #[sea_orm(indexed)]
        pub scope: String,
        /// title, authors, published, body or links.
        pub field: String,
        /// css, xpath, regex or url.
        pub kind: String,
        pub pattern: String,
        pub version: i64,
        /// Held-out F1.
        pub score: f64,
        pub pages: i64,
        pub created: String,
        pub updated: String,
    }

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}

    impl ActiveModelBehavior for ActiveModel {}
}

/// A site's writers: each byline seen on the site and the entity it is.
/// The Go port's `rosters` table.
pub mod roster {
    use sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, DeriveEntityModel)]
    #[sea_orm(table_name = "rosters")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub site: String,
        #[sea_orm(primary_key, auto_increment = false)]
        pub entity: i64,
        /// The byline as the site writes it.
        pub name: String,
        /// "author".
        pub role: String,
        pub articles: i64,
        pub first: String,
        pub last: String,
        /// The writer's page on the site, if it links one.
        pub url: String,
    }

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}

    impl ActiveModelBehavior for ActiveModel {}
}

/// Which entities an article names, and how often.
pub mod article_entity {
    use sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, DeriveEntityModel, serde::Serialize)]
    #[sea_orm(table_name = "mentions")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false, column_name = "article")]
        pub article_id: i64,
        #[sea_orm(primary_key, auto_increment = false, indexed, column_name = "entity")]
        pub entity_id: i64,
        /// "author", "publisher", or empty for a name in the text; an
        /// author also named in the text is an author.
        pub role: String,
        #[sea_orm(column_name = "count")]
        pub mentions: i64,
    }

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}

    impl ActiveModelBehavior for ActiveModel {}
}

/// Types of named entities.
pub mod entity_type {
    pub const PERSON: &str = "PERSON";
    pub const ORG: &str = "ORG";
    pub const LOCATION: &str = "LOCATION";
    pub const MISC: &str = "MISC";
    pub const EVENT: &str = "EVENT";
    pub const ALL: &[&str] = &[PERSON, ORG, LOCATION, EVENT, MISC];

    /// The type a name stands for, case ignored: also "organization",
    /// "place", "GPE"...
    pub fn parse(s: &str) -> Option<&'static str> {
        Some(match s.trim().to_ascii_uppercase().as_str() {
            "PERSON" | "PER" | "PEOPLE" => PERSON,
            "ORG" | "ORGANIZATION" | "ORGANISATION" | "COMPANY" => ORG,
            "LOCATION" | "LOC" | "PLACE" | "GPE" | "COUNTRY" | "CITY" => LOCATION,
            "EVENT" | "EVENTS" => EVENT,
            "MISC" | "OTHER" => MISC,
            _ => return None,
        })
    }
}

/// An entity's key: the name lower-cased, without dots, every other run of
/// punctuation or spaces one space ("U.S." is "us", "Jean-Luc Picard" is
/// "jean luc picard"). Aliases are compared the same way.
pub fn entity_key(name: &str) -> String {
    let mut n = String::new();
    for w in name
        .to_lowercase()
        .replace('.', "")
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
    {
        if !n.is_empty() {
            n.push(' ');
        }
        n.push_str(w);
    }
    n
}

/// A name as stored, or `None` for one to drop: leading sentence words
/// ("But", "And", "The"...) and a possessive 's are stripped; placeholders
/// (NIL), names without a capital and lone MISC words are dropped.
pub fn clean_entity_name(entity_type: &str, name: &str) -> Option<String> {
    const LEADING: &[&str] = &[
        "But",
        "And",
        "The",
        "A",
        "An",
        "So",
        "Or",
        "Yet",
        "Then",
        "When",
        "While",
        "If",
        "As",
        "In",
        "On",
        "At",
        "For",
        "With",
        "By",
        "From",
        "After",
        "Before",
        "Meanwhile",
    ];
    let mut n = name
        .trim()
        .trim_matches(|c: char| c == '"' || c == '\'')
        .trim();
    for w in LEADING {
        if let Some(rest) = n.strip_prefix(w).and_then(|r| r.strip_prefix(' ')) {
            n = rest.trim_start();
            break;
        }
    }
    let n = n
        .strip_suffix("'s")
        .or_else(|| n.strip_suffix("\u{2019}s"))
        .unwrap_or(n)
        .trim();
    if n.chars().count() < 2
        || n.eq_ignore_ascii_case("nil")
        || !n.chars().any(char::is_uppercase)
        || (entity_type == entity_type::MISC && !n.contains(char::is_whitespace))
    {
        return None;
    }
    Some(n.to_string())
}

/// Now in the stored form: RFC 3339 UTC with seconds.
fn stamp() -> String {
    Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string()
}

/// Latest articles of an entity its associations are counted over: older
/// ones fade out as new ones come.
pub const RELATED_WINDOW: usize = 500;

/// Latest articles of a candidate entity its co-occurrence is counted
/// over.
const COOCCURRENCE_SAMPLE: usize = 200;

/// Steps 2 to 4 of resolution: the stored entity a group of names means,
/// or none for a new one.
async fn resolve_group(
    db: &impl sea_orm::ConnectionTrait,
    g: &crate::resolve::Group,
    wikidata: Option<&str>,
    article_topics: &[(String, f64)],
    others: &[i64],
) -> std::result::Result<Resolved, sea_orm::DbErr> {
    use crate::resolve::{self, Candidate};
    let forms: Vec<String> = g.forms.iter().map(|(f, _)| f.clone()).collect();
    // The best weight of the group's forms naming each entity: the form's
    // own weight times the stored one's.
    let mut weight: std::collections::HashMap<i64, f64> = Default::default();
    for n in name_form::Entity::find()
        .filter(name_form::Column::Name.is_in(forms.clone()))
        .all(db)
        .await?
    {
        let mine = g
            .forms
            .iter()
            .find(|(f, _)| *f == n.name)
            .map_or(0.0, |f| f.1);
        let w = weight.entry(n.entity).or_default();
        *w = w.max(mine * n.weight);
    }
    // Entities stored before forms were: their key.
    for e in entity::Entity::find()
        .filter(entity::Column::Key.is_in(forms))
        .all(db)
        .await?
    {
        let w = weight.entry(e.id).or_default();
        *w = w.max(if e.key == g.key {
            1.0
        } else {
            resolve::DERIVED
        });
    }
    if weight.is_empty() {
        return Ok(Resolved {
            id: None,
            by_context: false,
            other_type: false,
        });
    }
    let ids: Vec<i64> = weight.keys().copied().collect();
    let found = entity::Entity::find()
        .filter(entity::Column::Id.is_in(ids))
        .all(db)
        .await?;
    let mut cands = Vec::new();
    // The same name stored under another type, in enough articles to be
    // settled ("USA Today" the ORG, now written as a byline PERSON): the
    // stored one, not a second entity beside it. A Wikidata id decides by
    // itself.
    let mut settled: Option<(i64, i64)> = None;
    for e in found {
        if !resolve::compatible(&g.entity_type, &e.entity_type) {
            if wikidata.is_none()
                && crate::resolve::match_key(&e.entity_type, &e.name) == g.key
                && e.articles >= resolve::SETTLED
                && settled.is_none_or(|(_, n)| e.articles > n)
            {
                settled = Some((e.id, e.articles));
            }
            continue;
        }
        let meta: Value = serde_json::from_str(&e.meta).unwrap_or(json!({}));
        cands.push(Candidate {
            id: e.id,
            entity_type: e.entity_type.clone(),
            key: crate::resolve::match_key(&e.entity_type, &e.name),
            name_weight: weight.get(&e.id).copied().unwrap_or(0.0),
            articles: e.articles,
            wikidata: meta
                .get("wikidata")
                .and_then(Value::as_str)
                .map(str::to_string),
            vector: None,
            topics: None,
            cooccurrence: None,
        });
    }
    let ruled = resolve::by_rules(g, wikidata, &cands);
    // Only when no entity of a compatible type has the name at all: a
    // lone "Jordan" two people share is for scoring to decide, not the
    // country.
    if ruled.is_none()
        && cands.is_empty()
        && let Some((id, _)) = settled
    {
        crate::metrics::incr("resolve.other_type");
        return Ok(Resolved {
            id: Some(id),
            by_context: false,
            other_type: true,
        });
    }
    if let Some(id) = ruled {
        crate::metrics::incr("resolve.by_rules");
        // A lone surname is the one person with it only until a second
        // one is stored: cached are the same name and the same Wikidata
        // id, which stay true.
        let same_name = cands.iter().any(|c| c.id == id && c.key == g.key);
        return Ok(Resolved {
            id: Some(id),
            by_context: !(same_name || wikidata.is_some()),
            other_type: false,
        });
    }
    // Only scoring reads the context.
    for c in &mut cands {
        let e = &*c;
        // Co-occurrence: the article's other entities sharing an article
        // with it.
        let cooccurrence = if others.is_empty() {
            None
        } else {
            // Counted by SQLite over the entity's latest articles: a
            // popular one has thousands, and reading them all back for
            // every candidate made each article slower to enrich than
            // the last.
            let list = others
                .iter()
                .map(i64::to_string)
                .collect::<Vec<_>>()
                .join(",");
            // Ids only (integers): nothing to escape.
            let sql = format!(
                // The candidate's latest articles drive (CROSS JOIN), and
                // each article's few mentions are read and filtered (`+`
                // keeps SQLite from probing the key once per other name).
                // On a live copy with 40 names: 1.8 ms a candidate, where
                // the planner's own order (all the other names' mentions)
                // took 4-8 ms and probing 4 ms.
                "SELECT COUNT(DISTINCT b.entity) AS n FROM \
                     (SELECT article FROM mentions WHERE entity = {} \
                      ORDER BY article DESC LIMIT {COOCCURRENCE_SAMPLE}) a \
                     CROSS JOIN mentions b ON b.article = a.article \
                     WHERE +b.entity IN ({list})",
                e.id
            );
            let shared: i64 = db
                .query_one_raw(sea_orm::Statement::from_string(
                    db.get_database_backend(),
                    sql,
                ))
                .await?
                .and_then(|r| r.try_get::<i64>("", "n").ok())
                .unwrap_or(0);
            Some((shared as f64 / (others.len().min(3)) as f64).min(1.0))
        };
        let topics = if article_topics.is_empty() {
            None
        } else {
            let theirs: Vec<(String, f64)> = tag::Entity::find()
                .filter(tag::Column::Kind.eq(kind::ENTITY))
                .filter(tag::Column::Owner.eq(e.id))
                .all(db)
                .await?
                .into_iter()
                .map(|t| (t.code, t.score))
                .collect();
            (!theirs.is_empty()).then(|| resolve::topic_cosine(article_topics, &theirs))
        };
        c.cooccurrence = cooccurrence;
        c.topics = topics;
    }
    crate::metrics::incr("resolve.scored");
    Ok(Resolved {
        id: resolve::decide(g, wikidata, &cands),
        by_context: true,
        other_type: false,
    })
}

/// An article's entities ready to link: cleaned names and their types,
/// which given entity each is, and the groups of one entity's names.
struct PreparedEntities<'a> {
    named: Vec<(String, String)>,
    given: Vec<&'a NamedEntity>,
    groups: Vec<crate::resolve::Group>,
    /// One-word people linked only to a stored entity, never stored new.
    no_new: std::collections::HashSet<String>,
}

/// What [`resolve_group`] found, and whether the article's context
/// decided it: a name decided by its context (a lone surname shared by
/// two people) may mean another entity in the next article, so it is not
/// cached.
struct Resolved {
    id: Option<i64>,
    by_context: bool,
    /// Linked to the same name stored under another type: the group's
    /// forms, derived for its own type, are not the entity's.
    other_type: bool,
}

/// Stores a group's forms for an entity: new ones at their weight, and
/// one more article for each.
async fn add_forms(
    db: &impl sea_orm::ConnectionTrait,
    id: i64,
    g: &crate::resolve::Group,
) -> std::result::Result<(), sea_orm::DbErr> {
    for (form, w) in &g.forms {
        let old = name_form::Entity::find_by_id((form.clone(), id))
            .one(db)
            .await?;
        match old {
            Some(n) => {
                let mut a = name_form::ActiveModel::from(n.clone());
                a.articles = Set(n.articles + 1);
                if *w > n.weight {
                    a.weight = Set(*w);
                }
                a.update(db).await?;
            }
            None => {
                name_form::ActiveModel {
                    name: Set(form.clone()),
                    entity: Set(id),
                    entity_type: Set(g.entity_type.clone()),
                    weight: Set(*w),
                    articles: Set(1),
                }
                .insert(db)
                .await?;
            }
        }
    }
    Ok(())
}

/// How strong a mention's role is: author, then publisher, then a name in
/// the text.
fn role_rank(role: &str) -> u8 {
    match role {
        "author" => 2,
        "publisher" => 1,
        _ => 0,
    }
}

/// Replaces the topics of one owner tagged by `model`, ranked by score.
async fn set_tags(
    db: &impl sea_orm::ConnectionTrait,
    k: &str,
    owner: i64,
    topics: &[(String, f64)],
    model: &str,
) -> std::result::Result<(), sea_orm::DbErr> {
    tag::Entity::delete_many()
        .filter(tag::Column::Kind.eq(k))
        .filter(tag::Column::Owner.eq(owner))
        .filter(tag::Column::Model.eq(model))
        .exec(db)
        .await?;
    let mut ranked: Vec<&(String, f64)> = topics.iter().collect();
    ranked.sort_by(|a, b| b.1.total_cmp(&a.1));
    let now = stamp();
    for (i, (code, score)) in ranked.into_iter().enumerate() {
        // One row per code: a code another model tagged is taken over.
        tag::Entity::delete_many()
            .filter(tag::Column::Kind.eq(k))
            .filter(tag::Column::Owner.eq(owner))
            .filter(tag::Column::Code.eq(code))
            .exec(db)
            .await?;
        tag::ActiveModel {
            kind: Set(k.to_string()),
            owner: Set(owner),
            code: Set(code.clone()),
            rank: Set(i as i64 + 1),
            score: Set(*score),
            model: Set(model.to_string()),
            tagged: Set(now.clone()),
        }
        .insert(db)
        .await?;
    }
    Ok(())
}

/// One owner's topics, the best first.
async fn tags(
    db: &sea_orm::DatabaseConnection,
    k: &str,
    owner: i64,
) -> std::result::Result<Vec<tag::Model>, sea_orm::DbErr> {
    tag::Entity::find()
        .filter(tag::Column::Kind.eq(k))
        .filter(tag::Column::Owner.eq(owner))
        .filter(tag::Column::Code.ne(""))
        .order_by_desc(tag::Column::Score)
        .all(db)
        .await
}

/// Sets the entities' article and mention counts from their links.
async fn recount_entities(
    db: &impl sea_orm::ConnectionTrait,
    ids: &[i64],
) -> std::result::Result<(), sea_orm::DbErr> {
    // Counted by SQLite on the entity index: a publisher every article of
    // its site names has thousands of links, and bringing them all back on
    // each save made saving slower the more a crawl had saved.
    let ids: std::collections::BTreeSet<i64> = ids.iter().copied().collect();
    for id in ids {
        // `id` is an integer: nothing to escape.
        db.execute_unprepared(&format!(
            "UPDATE entities SET articles = (SELECT COUNT(*) FROM mentions WHERE entity = {id}), \
             mentions = (SELECT COALESCE(SUM(count), 0) FROM mentions WHERE entity = {id}) \
             WHERE id = {id}"
        ))
        .await?;
    }
    Ok(())
}

/// An entity as tools show it, with its aliases and meta as JSON.
pub fn entity_json(e: &Entity) -> Value {
    json!({
        "id": e.id, "type": e.entity_type, "name": e.name, "title": e.title,
        "description": e.description,
        "aliases": serde_json::from_str::<Value>(&e.aliases).unwrap_or(json!([])),
        "meta": serde_json::from_str::<Value>(&e.meta).unwrap_or(json!({})),
        "articles": e.articles, "mentions": e.mentions,
        "first_seen": e.first_seen, "last_seen": e.last_seen,
    })
}

/// Adds new aliases: not the name, and not one it has (by key).
fn merge_aliases(aliases: &mut Vec<String>, name: &str, new: &[String]) {
    let mut seen: std::collections::BTreeSet<String> = aliases
        .iter()
        .map(|a| entity_key(a))
        .chain([entity_key(name)])
        .collect();
    for a in new {
        let a = a.trim();
        if !entity_key(a).is_empty() && seen.insert(entity_key(a)) {
            aliases.push(a.to_string());
        }
    }
}

/// Adds the keys of `new` (an object) to `meta`; true if any changed.
fn merge_meta(meta: &mut Value, new: &Value) -> bool {
    let (Some(m), Some(n)) = (meta.as_object_mut(), new.as_object()) else {
        return false;
    };
    let mut changed = false;
    for (k, v) in n {
        if m.get(k) != Some(v) {
            m.insert(k.clone(), v.clone());
            changed = true;
        }
    }
    changed
}

/// An entity an article names, for [`Store::set_article_entities`].
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct NamedEntity {
    /// [`entity_type`], or a name [`entity_type::parse`] knows; others are
    /// MISC.
    #[serde(rename = "type")]
    pub entity_type: String,
    pub name: String,
    pub title: String,
    pub description: String,
    pub aliases: Vec<String>,
    /// A JSON object, merged into the entity's.
    pub meta: Value,
    /// Times the article names it (at least 1).
    pub mentions: i64,
    /// "author", "publisher", or empty for a name in the text.
    pub role: String,
}

/// f32s as little-endian bytes, as vectors are stored.
pub fn vector_bytes(v: &[f32]) -> Vec<u8> {
    v.iter().flat_map(|x| x.to_le_bytes()).collect()
}

/// The f32s of stored vector bytes.
pub fn vector_from_bytes(b: &[u8]) -> Vec<f32> {
    b.as_chunks::<4>()
        .0
        .iter()
        .map(|c| f32::from_le_bytes(*c))
        .collect()
}

pub use article::Model as StoredArticle;
pub use article_entity::Model as ArticleEntity;
pub use backfill::Model as Backfill;
pub use crawl_run::Model as CrawlRun;
pub use interest::Model as Interest;
pub use site::Model as SiteRank;

/// Weight of the newest crawl in a site's moving averages.
const RANK_WEIGHT: f64 = 0.2;
/// Watched matches count this many times a plain new article.
const HIT_WEIGHT: f64 = 5.0;
/// Seconds between two re-rankings of the sites.
const RERANK_EVERY: i64 = 60;
static LAST_RERANK: std::sync::atomic::AtomicI64 = std::sync::atomic::AtomicI64::new(0);
pub use entity::Model as Entity;
pub use feed::Model as Feed;
pub use revision::Model as Revision;
pub use story::Model as Story;
pub use story_metric::Model as StoryMetric;

/// What to look for in [`Store::search`]. Empty fields match everything.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Query {
    /// Words that must all appear in the title, description, summary or
    /// keywords (or the text, when the database keeps it).
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub site: Option<String>,
    #[serde(default)]
    pub kind: Option<String>,
    #[serde(default)]
    pub review_status: Option<String>,
    /// Articles naming this entity, by name ("Jane Doe", "U.S.") or kind
    /// and name ("PERSON:Jane Doe"); case, dots and punctuation do not
    /// matter.
    #[serde(default)]
    pub entity: Option<String>,
    /// Articles tagged with this IPTC media topic code.
    #[serde(default)]
    pub topic: Option<String>,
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
    /// New articles matching the watch rules.
    pub hits: i64,
    pub metrics: Value,
}

/// A story to keep, for [`Store::save_story`].
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct NewStory {
    pub key: String,
    pub title: String,
    pub summary: String,
    pub model: String,
    /// The watch rules it matches.
    pub matches: Vec<String>,
    /// The group's articles when the text was written.
    pub articles: i64,
}

/// A story's metrics, for [`Store::update_story_metrics`].
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct StoryMetrics {
    pub articles: i64,
    pub sites: i64,
    pub first_seen: Option<chrono::DateTime<Utc>>,
    pub last_seen: Option<chrono::DateTime<Utc>>,
    pub velocity: f64,
    pub cohesion: f64,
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
            text: m.body(),
            top_image: m.top_image.clone(),
            language: m.language.clone(),
            updated_at: m.updated_at.to_rfc3339(),
        }
    }
}

impl article::Model {
    /// The article's text: in the row, or kept in the cache
    /// ([`crate::textcache`]) when the server keeps texts there.
    pub fn body(&self) -> String {
        if self.text.is_empty() {
            crate::textcache::text(&self.url).unwrap_or_default()
        } else {
            self.text.clone()
        }
    }

    /// Words of its text, without reading it from the cache: counted when
    /// it was stored.
    pub fn words(&self) -> u32 {
        if self.text.is_empty() {
            self.data.get("words").and_then(|w| w.as_u64()).unwrap_or(0) as u32
        } else {
            self.text.split_whitespace().count() as u32
        }
    }
}

/// What a transaction of entity writes did, applied once it commits.
#[derive(Default)]
struct Written {
    /// Links for the cache: (type, key, scope, id, forms).
    cache: Vec<(String, String, String, i64, Vec<String>)>,
    /// Types of the entities created.
    created: Vec<String>,
    /// Keys of the people created, for the surname counts.
    people: Vec<String>,
    /// Types of the entities linked.
    found: Vec<String>,
    articles: u64,
    /// Articles with a linked author, and with a publisher.
    authors: u64,
    publishers: u64,
    /// One-word forms of a person merged into its full name.
    merges: u64,
    /// Articles given at least one link.
    linked: u64,
    /// Links the cache settled without reading the entity.
    from_cache: u64,
}

/// An entity type as a metric label: one of the five, else MISC.
fn label_type(t: &str) -> &'static str {
    match t {
        "PERSON" => "PERSON",
        "ORG" => "ORG",
        "LOCATION" => "LOCATION",
        "EVENT" => "EVENT",
        _ => "MISC",
    }
}

/// Storage of articles, reviews and crawls.
pub trait Store: Send + Sync {
    /// Inserts or updates the article (by URL) and returns its id. A stored
    /// article that was reviewed keeps its reviewed fields.
    /// Stores the article and enriches it (topics, publisher, entities).
    fn save(&self, a: &Article) -> Result<i64> {
        let id = self.save_row(a)?;
        // A failure there does not lose the article.
        if let Err(e) = crate::insight::enrich(self.as_dyn(), id, a) {
            log::warn!("cannot enrich {}: {e}", a.url);
        }
        Ok(id)
    }
    /// Stores only the article's row; [`crate::insight::Enrichment`]
    /// writes the rest.
    fn save_row(&self, a: &Article) -> Result<i64>;
    /// Stores the rows of several articles in one transaction; one result
    /// each, in order.
    fn save_rows(&self, articles: &[&Article]) -> Vec<Result<i64>> {
        articles.iter().map(|a| self.save_row(a)).collect()
    }
    /// The store as a trait object.
    fn as_dyn(&self) -> &dyn Store;
    fn get(&self, id: i64) -> Result<Option<StoredArticle>>;
    fn get_by_url(&self, url: &str) -> Result<Option<StoredArticle>>;
    /// Which of `urls` are stored (as URL or canonical URL); reads only
    /// the two URL columns.
    fn known_urls(&self, urls: &[&str]) -> Result<std::collections::HashSet<String>> {
        let mut known = std::collections::HashSet::new();
        for u in urls {
            if self.get_by_url(u)?.is_some() {
                known.insert(u.to_string());
            }
        }
        Ok(known)
    }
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
    /// Deletes up to `limit` articles fetched before `before`, with their
    /// topics, entity links, vectors and story links; articles a user
    /// reviewed are kept (they teach the models). Returns how many went.
    fn expire_articles(&self, before: chrono::DateTime<Utc>, limit: u64) -> Result<u64>;
    /// How well the stored data is extracted ([`crate::quality`]).
    fn quality(&self) -> Result<Value>;
    /// Settings clients changed, by name.
    fn settings_overrides(&self) -> Result<std::collections::BTreeMap<String, String>>;
    /// Keeps a changed setting; `None` forgets it.
    fn set_setting_override(&self, key: &str, value: Option<&str>) -> Result<()>;
    /// The interests sent by clients, the oldest first.
    fn interests(&self) -> Result<Vec<Interest>>;
    /// Keeps an interest (already normalized); one kept already is
    /// returned as it is. True if new.
    fn add_interest(&self, kind: &str, value: &str) -> Result<(Interest, bool)>;
    /// Removes an interest by id; true if there was one.
    fn remove_interest(&self, id: i64) -> Result<bool>;
    /// The sites by rank, the best first; `limit` 0 for all.
    fn site_ranking(&self, limit: u64) -> Result<Vec<SiteRank>>;
    /// Re-ranks every site by score now.
    fn rerank_sites(&self) -> Result<()>;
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
    /// Stores an article's vector, replacing one it had.
    fn save_vector(&self, article_id: i64, model: &str, v: &[f32]) -> Result<()>;
    /// Stored articles fetched since the time that have a vector of the
    /// model, with it, newest first.
    fn vectors_since(
        &self,
        since: chrono::DateTime<chrono::Utc>,
        model: &str,
        limit: u64,
    ) -> Result<Vec<(StoredArticle, Vec<f32>)>>;
    /// Stored articles with no vector of the model yet, newest first.
    fn without_vector(&self, model: &str, limit: u64) -> Result<Vec<StoredArticle>>;
    /// Inserts or updates the story (by key) with its sources in citation
    /// order, and returns its id.
    fn save_story(&self, s: &NewStory, sources: &[i64]) -> Result<i64>;
    /// The story of a group, by its key.
    fn story_by_key(&self, key: &str) -> Result<Option<Story>>;
    /// The story most of these articles belong to, if any does.
    fn story_of_articles(&self, ids: &[i64]) -> Result<Option<Story>>;
    /// Sets the story's group (its cited sources stay cited) and metrics,
    /// and keeps a [`StoryMetric`] row when they changed. Returns whether
    /// they did.
    fn update_story_metrics(&self, id: i64, members: &[i64], m: &StoryMetrics) -> Result<bool>;
    /// The story's metrics over time, the oldest first.
    fn story_metrics(&self, id: i64) -> Result<Vec<StoryMetric>>;
    /// Replaces the entities the article names with these, adding those not
    /// known yet, and updates every touched entity's counts.
    fn set_article_entities(&self, article_id: i64, entities: &[NamedEntity]) -> Result<()>;
    /// Sets who publishes a stored article.
    fn set_publisher(&self, article_id: i64, publisher: &str) -> Result<()>;
    /// The article's entities, with how often it names each.
    fn article_entities(&self, article_id: i64) -> Result<Vec<(Entity, i64)>>;
    /// Entities (of one type) named by the most articles.
    fn top_entities(&self, entity_type: Option<&str>, limit: u64) -> Result<Vec<Entity>>;

    /// The entities most associated with `id`, and in how many recent
    /// articles together, with their score; see
    /// [`SqliteStore`]'s implementation.
    fn related_entities(
        &self,
        _id: i64,
        _role: Option<&str>,
        _limit: usize,
    ) -> Result<Vec<(Entity, i64, f64)>> {
        Ok(Vec::new())
    }
    /// Entities a query names: "John Thune" or "PERSON:John Thune", by key
    /// or alias, case ignored.
    fn find_entities(&self, query: &str) -> Result<Vec<Entity>>;
    /// Ids of the articles naming the entity, the newest first.
    fn entity_articles(&self, entity_id: i64, limit: u64) -> Result<Vec<i64>>;
    /// A new backfill job of the site's articles from `from` to `to`.
    fn create_backfill(
        &self,
        site: &str,
        from: chrono::DateTime<Utc>,
        to: chrono::DateTime<Utc>,
        wayback: bool,
    ) -> Result<Backfill>;
    /// Saves a job's progress.
    fn update_backfill(&self, job: &Backfill) -> Result<Backfill>;
    fn backfill(&self, id: i64) -> Result<Option<Backfill>>;
    /// Jobs, the newest first.
    fn backfills(&self, limit: u64) -> Result<Vec<Backfill>>;
    /// Stories, the newest first.
    fn stories(&self, limit: u64) -> Result<Vec<Story>>;
    /// Inserts or updates topics (by code).
    fn save_topics(&self, topics: &[Topic]) -> Result<()>;
    fn topics(&self) -> Result<Vec<Topic>>;
    /// Topic codes with the number of articles tagged with each, the most
    /// first; `limit` 0 for all.
    fn topic_counts(&self, limit: u64) -> Result<Vec<(String, u64)>>;
    /// Replaces the article's topics from `source` with these.
    fn set_article_topics(
        &self,
        article_id: i64,
        topics: &[(String, f64)],
        source: &str,
    ) -> Result<()>;
    /// The article's topics, the best first.
    fn article_topics(&self, article_id: i64) -> Result<Vec<ArticleTopic>>;
    /// Replaces the story's topics with these.
    fn set_story_topics(&self, story_id: i64, topics: &[(String, f64)]) -> Result<()>;
    /// The story's topics, the best first.
    fn story_topics(&self, story_id: i64) -> Result<Vec<StoryTopic>>;
    /// Articles with a vector of the model but no topics, newest first.
    fn untagged(&self, model: &str, limit: u64) -> Result<Vec<(StoredArticle, Vec<f32>)>>;
    /// A story and its cited sources in citation order.
    fn story(&self, id: i64) -> Result<Option<(Story, Vec<StoredArticle>)>>;
    fn stats(&self) -> Result<Stats>;
    /// The page HTML stored with the article.
    fn html(&self, id: i64) -> Result<Option<String>> {
        Ok(self.get(id)?.and_then(|m| {
            m.html_gz
                .and_then(|b| gunzip(&b))
                .or_else(|| crate::textcache::html(&m.url))
        }))
    }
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

/// Read-only connections a database file is opened with.
const READERS: u32 = 4;

/// [`Store`] in a SQLite file.
pub struct SqliteStore {
    db: DatabaseConnection,
    /// Read-only connections for the reads every crawl makes (known links,
    /// an article by URL, a site's feeds): WAL lets them read while the
    /// one writer holds `db` for a batch, where they used to wait seconds
    /// behind it. The same connection as `db` for a database in memory.
    reader: DatabaseConnection,
    rt: tokio::runtime::Runtime,
    /// Which entity a name means, known without reading the database.
    links: crate::linkcache::LinkCache,
    /// How many stored people have each surname (the last word of their
    /// key), read once: [`Store::one_person_named`] without scanning every
    /// entity for `LIKE '% surname'`. Counted once the insert commits.
    surnames: std::sync::Mutex<Option<std::collections::HashMap<String, u32>>>,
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

/// Whether a one-word PERSON name (a key), with `named` stored people
/// having it as their last word, may stand for a person of its own: a
/// name the lists give as a person ("Beyoncé"), the one stored person's
/// surname ("Trump"), or a word that is not common ("Lula",
/// "Kowalski"). Common words ("Store", "Report") are not, nor surnames of
/// several people ("Garcia"): they would sit beside the full names as
/// split people nobody can tell apart.
fn lone_person_ok(key: &str, named: u32) -> bool {
    if key.chars().count() < 3 {
        return false;
    }
    if let Some((t, _)) = crate::gazetteer::known(key) {
        return t == entity_type::PERSON;
    }
    match named {
        0 => !common_word(key),
        1 => true,
        _ => false,
    }
}

/// A word among the [`COMMON_WORD`] most common.
fn common_word(key: &str) -> bool {
    crate::gazetteer::common_rank(key).is_some_and(|r| r <= COMMON_WORD)
}

/// The rank in the common-word list above which a word may be a lone
/// surname: the list, taken from subtitles, has "Kowalski" at 14,851, and
/// "store" and "report" in the first thousands.
const COMMON_WORD: usize = 5000;

impl SqliteStore {
    /// Whether exactly one PERSON entity has `surname` (a key) as the last
    /// word of a longer name.
    fn one_person_named(&self, surname: &str) -> Result<bool> {
        Ok(self.people_named(surname)? == 1)
    }

    /// How many PERSON entities have `surname` (a key) as the last word of
    /// a longer name.
    fn people_named(&self, surname: &str) -> Result<u32> {
        let mut g = self.surnames.lock().unwrap_or_else(|e| e.into_inner());
        if g.is_none() {
            let keys: Vec<String> = self.block(
                entity::Entity::find()
                    .select_only()
                    .column(entity::Column::Key)
                    .filter(entity::Column::EntityType.eq(entity_type::PERSON))
                    .into_tuple::<String>()
                    .all(&self.db),
            )?;
            let mut m = std::collections::HashMap::new();
            for k in keys {
                if let Some((_, last)) = k.rsplit_once(' ') {
                    *m.entry(last.to_string()).or_insert(0u32) += 1;
                }
            }
            *g = Some(m);
        }
        Ok(g.as_ref()
            .and_then(|m| m.get(surname))
            .copied()
            .unwrap_or(0))
    }

    /// Whether a one-word PERSON name with no full name beside it may be
    /// stored as a new person: see [`lone_person_ok`].
    fn lone_person(&self, key: &str) -> Result<bool> {
        Ok(lone_person_ok(key, self.people_named(key)?))
    }

    /// Counts a person just stored under its surname.
    fn person_added(&self, key: &str) {
        if let Some(m) = self
            .surnames
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_mut()
            && let Some((_, last)) = key.rsplit_once(' ')
        {
            *m.entry(last.to_string()).or_insert(0) += 1;
        }
    }

    /// The first column of the first row of `sql`, as a number (0 if
    /// none): for reports such as [`crate::quality`].
    pub fn sql_number(&self, sql: &str) -> Result<f64> {
        use sea_orm::{DbBackend, Statement};
        let row = self.block(
            self.db
                .query_one_raw(Statement::from_string(DbBackend::Sqlite, sql.to_string())),
        )?;
        Ok(row
            .and_then(|r| {
                r.try_get_by_index::<Option<f64>>(0)
                    .ok()
                    .flatten()
                    .or_else(|| {
                        r.try_get_by_index::<Option<i64>>(0)
                            .ok()
                            .flatten()
                            .map(|x| x as f64)
                    })
            })
            .unwrap_or(0.0))
    }

    /// Rows of `sql` as name (first column) and count (second).
    pub fn sql_groups(&self, sql: &str) -> Result<std::collections::BTreeMap<String, i64>> {
        use sea_orm::{DbBackend, Statement};
        let rows = self.block(
            self.db
                .query_all_raw(Statement::from_string(DbBackend::Sqlite, sql.to_string())),
        )?;
        Ok(rows
            .into_iter()
            .filter_map(|r| {
                Some((
                    r.try_get_by_index::<String>(0).ok()?,
                    r.try_get_by_index::<i64>(1).ok()?,
                ))
            })
            .collect())
    }

    /// The counters of the last `n` crawl runs, summed.
    pub fn sql_json_counters(&self, n: u64) -> Result<std::collections::BTreeMap<String, f64>> {
        let mut acc = std::collections::BTreeMap::new();
        for r in self.crawl_runs(None, n)? {
            crate::quality::add_counters(&mut acc, &r.metrics);
        }
        Ok(acc)
    }

    /// Folds a crawl into its site's row of the ranking.
    fn rank_crawl(&self, run: &NewCrawlRun) -> Result<()> {
        let ok = run.errors == 0;
        let old = self.block(
            site::Entity::find()
                .filter(site::Column::Site.eq(&run.site))
                .one(&self.db),
        )?;
        let ema = |old: f64, x: f64| old + RANK_WEIGHT * (x - old);
        let (new_rate, hit_rate, uptime) = match &old {
            Some(o) => (
                ema(o.new_rate, run.new_articles as f64),
                ema(o.hit_rate, run.hits as f64),
                ema(o.uptime, if ok { 1.0 } else { 0.0 }),
            ),
            None => (
                run.new_articles as f64,
                run.hits as f64,
                if ok { 1.0 } else { 0.0 },
            ),
        };
        let score = (new_rate + HIT_WEIGHT * hit_rate) * uptime;
        let last_new = (run.new_articles > 0)
            .then_some(run.finished_at)
            .or(old.as_ref().and_then(|o| o.last_new));
        let mut m = site::ActiveModel {
            site: Set(run.site.clone()),
            score: Set(score),
            new_rate: Set(new_rate),
            hit_rate: Set(hit_rate),
            uptime: Set(uptime),
            crawls: Set(old.as_ref().map_or(0, |o| o.crawls) + 1),
            failures: Set(if ok {
                0
            } else {
                old.as_ref().map_or(0, |o| o.failures) + 1
            }),
            articles: Set(old.as_ref().map_or(0, |o| o.articles) + run.new_articles),
            hits: Set(old.as_ref().map_or(0, |o| o.hits) + run.hits),
            last_crawl: Set(run.finished_at),
            last_new: Set(last_new),
            ..Default::default()
        };
        match old {
            Some(o) => {
                m.id = Set(o.id);
                m.rank = Set(o.rank);
                self.block(m.update(&self.db))?;
            }
            None => {
                m.rank = Set(0);
                self.block(m.insert(&self.db))?;
            }
        }
        let last = LAST_RERANK.load(std::sync::atomic::Ordering::Relaxed);
        if Utc::now().timestamp() - last >= RERANK_EVERY {
            self.rerank_sites()?;
        }
        Ok(())
    }

    /// Opens (and creates when missing) the database file, with
    /// four read-only connections beside the writer.
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref();
        if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
            std::fs::create_dir_all(dir)?;
        }
        let mut s = Self::connect(&format!("sqlite://{}?mode=rwc", path.display()))?;
        let url = format!("sqlite://{}?mode=ro", path.display());
        s.reader = s.rt.block_on(async {
            let mut opts = sea_orm::ConnectOptions::new(url);
            opts.max_connections(READERS).sqlx_logging(false);
            Database::connect(opts).await
        })?;
        Ok(s)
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
            // NORMAL is safe with WAL: a power cut can lose the last
            // commit, never corrupt; FULL fsyncs every statement's commit.
            db.execute_unprepared(
                "PRAGMA journal_mode=WAL; PRAGMA synchronous=NORMAL; \
                 PRAGMA cache_size=-65536; PRAGMA temp_store=MEMORY; PRAGMA foreign_keys=ON;",
            )
            .await?;
            migrate::before(&db).await?;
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
            table!(site::Entity);
            table!(interest::Entity);
            table!(setting_override::Entity);
            table!(feed::Entity);
            table!(story::Entity);
            table!(story_article::Entity);
            table!(vector::Entity);
            table!(tag::Entity);
            table!(story_metric::Entity);
            table!(backfill::Entity);
            table!(entity::Entity);
            table!(article_entity::Entity);
            table!(name_form::Entity);
            table!(rule::Entity);
            table!(roster::Entity);
            // One copy of a rule per scope, as in the Go port.
            db.execute_unprepared(
                "CREATE UNIQUE INDEX IF NOT EXISTS idx_rules_unique \
                 ON rules(scope, field, kind, pattern)",
            )
            .await?;
            // UNIQUE(type, key), as in the Go port's schema.
            db.execute_unprepared(
                "CREATE UNIQUE INDEX IF NOT EXISTS idx_entities_type_key ON entities(type, key)",
            )
            .await?;
            // An entity's latest articles in order, for co-occurrence; the
            // Go port's name for it.
            db.execute_unprepared(
                "CREATE INDEX IF NOT EXISTS idx_mentions_recent ON mentions(entity, article)",
            )
            .await?;
            migrate::after(&db).await?;
            Ok::<_, sea_orm::DbErr>(db)
        })?;
        Ok(SqliteStore {
            reader: db.clone(),
            db,
            rt,
            links: crate::linkcache::LinkCache::new(),
            surnames: std::sync::Mutex::new(None),
        })
    }

    /// Stores a rule, or its new score if the scope has it already.
    /// Returns its id.
    pub fn put_rule(
        &self,
        scope: &str,
        field: &str,
        kind: &str,
        pattern: &str,
        score: f64,
        pages: i64,
    ) -> Result<i64> {
        Ok(self.block(async {
            let now = stamp();
            let old = rule::Entity::find()
                .filter(rule::Column::Scope.eq(scope))
                .filter(rule::Column::Field.eq(field))
                .filter(rule::Column::Kind.eq(kind))
                .filter(rule::Column::Pattern.eq(pattern))
                .one(&self.db)
                .await?;
            Ok::<_, sea_orm::DbErr>(match old {
                Some(m) => {
                    let id = m.id;
                    let mut a = rule::ActiveModel::from(m.clone());
                    a.score = Set(score);
                    a.pages = Set(pages);
                    a.version = Set(m.version + 1);
                    a.updated = Set(now);
                    a.update(&self.db).await?;
                    id
                }
                None => {
                    rule::ActiveModel {
                        scope: Set(scope.into()),
                        field: Set(field.into()),
                        kind: Set(kind.into()),
                        pattern: Set(pattern.into()),
                        version: Set(1),
                        score: Set(score),
                        pages: Set(pages),
                        created: Set(now.clone()),
                        updated: Set(now),
                        ..Default::default()
                    }
                    .insert(&self.db)
                    .await?
                    .id
                }
            })
        })?)
    }

    /// The rules of the given scopes; all of them for none.
    pub fn rules(&self, scopes: &[String]) -> Result<Vec<crate::rules::Rule>> {
        let mut q = rule::Entity::find();
        if !scopes.is_empty() {
            q = q.filter(rule::Column::Scope.is_in(scopes.to_vec()));
        }
        Ok(self
            .block(q.all(&self.db))?
            .into_iter()
            .map(|m| crate::rules::Rule {
                id: m.id,
                scope: m.scope,
                field: m.field,
                kind: m.kind,
                pattern: m.pattern,
                version: m.version,
                score: m.score,
                pages: m.pages,
            })
            .collect())
    }

    /// Makes the changes [`crate::rules::promotions`] calls for, in one
    /// transaction.
    pub fn apply_rule_changes(&self, changes: &[crate::rules::Change]) -> Result<()> {
        use crate::rules::Change;
        for c in changes {
            if let Change::Promote {
                scope,
                field,
                kind,
                pattern,
                score,
                pages,
            } = c
            {
                self.put_rule(scope, field, kind, pattern, *score, *pages)?;
            }
        }
        let gone: Vec<i64> = changes
            .iter()
            .filter_map(|c| match c {
                Change::Remove(id) => Some(*id),
                _ => None,
            })
            .collect();
        if !gone.is_empty() {
            self.block(
                rule::Entity::delete_many()
                    .filter(rule::Column::Id.is_in(gone))
                    .exec(&self.db),
            )?;
        }
        Ok(())
    }

    /// Adds an article to a writer of a site's roster.
    pub fn roster_add(&self, site: &str, entity: i64, name: &str, url: &str) -> Result<()> {
        self.block(async {
            let now = stamp();
            match roster::Entity::find_by_id((site.to_string(), entity))
                .one(&self.db)
                .await?
            {
                Some(m) => {
                    let mut a = roster::ActiveModel::from(m.clone());
                    a.articles = Set(m.articles + 1);
                    a.last = Set(now);
                    if m.url.is_empty() && !url.is_empty() {
                        a.url = Set(url.into());
                    }
                    a.update(&self.db).await?;
                }
                None => {
                    roster::ActiveModel {
                        site: Set(site.into()),
                        entity: Set(entity),
                        name: Set(name.into()),
                        role: Set("author".into()),
                        articles: Set(1),
                        first: Set(now.clone()),
                        last: Set(now),
                        url: Set(url.into()),
                    }
                    .insert(&self.db)
                    .await?;
                }
            }
            Ok::<_, sea_orm::DbErr>(())
        })?;
        Ok(())
    }

    /// A site's writers, the most published first: (entity, name,
    /// articles, url).
    pub fn roster(&self, site: &str) -> Result<Vec<(i64, String, i64, String)>> {
        Ok(self
            .block(
                roster::Entity::find()
                    .filter(roster::Column::Site.eq(site))
                    .order_by_desc(roster::Column::Articles)
                    .all(&self.db),
            )?
            .into_iter()
            .map(|m| (m.entity, m.name, m.articles, m.url))
            .collect())
    }

    /// The entities most associated with `id`: named with it in its latest
    /// [`RELATED_WINDOW`] articles at least twice, scored by how often
    /// times how much more than chance (pointwise mutual information over
    /// the stored articles), so a publisher every article names does not
    /// come first. `role` keeps only links of that role ("author" for the
    /// writers covering it). As (entity, articles together, score).
    fn related(
        &self,
        id: i64,
        role: Option<&str>,
        limit: usize,
    ) -> Result<Vec<(Entity, i64, f64)>> {
        let role_filter = match role {
            // A role is one of a few words: kept to letters, nothing to
            // escape.
            Some(r) if r.chars().all(|c| c.is_ascii_alphabetic()) => {
                format!("AND b.role = '{r}'")
            }
            Some(_) => return Ok(Vec::new()),
            None => String::new(),
        };
        let sql = format!(
            "SELECT b.entity AS entity, COUNT(*) AS n FROM \
                 (SELECT article FROM mentions WHERE entity = {id} \
                  ORDER BY article DESC LIMIT {RELATED_WINDOW}) a \
             CROSS JOIN mentions b ON b.article = a.article \
             WHERE b.entity <> {id} {role_filter} \
             GROUP BY b.entity HAVING n >= 2 ORDER BY n DESC LIMIT 500"
        );
        let rows = self.block(self.db.query_all_raw(sea_orm::Statement::from_string(
            self.db.get_database_backend(),
            sql,
        )))?;
        let pairs: Vec<(i64, i64)> = rows
            .iter()
            .filter_map(|r| {
                Some((
                    r.try_get::<i64>("", "entity").ok()?,
                    r.try_get::<i64>("", "n").ok()?,
                ))
            })
            .collect();
        if pairs.is_empty() {
            return Ok(Vec::new());
        }
        let total = Ord::max(self.block(article::Entity::find().count(&self.db))?, 1) as f64;
        let Some(me) = self.block(entity::Entity::find_by_id(id).one(&self.db))? else {
            return Ok(Vec::new());
        };
        let ids: Vec<i64> = pairs.iter().map(|p| p.0).collect();
        let others: std::collections::HashMap<i64, Entity> = self
            .block(
                entity::Entity::find()
                    .filter(entity::Column::Id.is_in(ids))
                    .all(&self.db),
            )?
            .into_iter()
            .map(|e| (e.id, e))
            .collect();
        // Within the window: my articles there, not all of them.
        let mine = Ord::max(Ord::min(me.articles, RELATED_WINDOW as i64), 1) as f64;
        let mut out: Vec<(Entity, i64, f64)> = pairs
            .into_iter()
            .filter_map(|(o, n)| {
                let e = others.get(&o)?.clone();
                let p_joint = n as f64 / mine;
                let p_other = (Ord::max(e.articles, 1) as f64 / total).min(1.0);
                let pmi = (p_joint / p_other).ln();
                (pmi > 0.0).then_some((e, n, n as f64 * pmi))
            })
            .collect();
        out.sort_by(|a, b| b.2.total_cmp(&a.2));
        out.truncate(limit);
        crate::metrics::incr("associations.related");
        Ok(out)
    }

    /// Entities named by at least `min_articles` articles that have no
    /// profile and were not looked up in the last week, the most named
    /// first.
    pub fn entities_without_profile(&self, min_articles: i64, limit: u64) -> Result<Vec<Entity>> {
        let week_ago = (Utc::now() - chrono::Duration::days(7))
            .format("%Y-%m-%dT%H:%M:%SZ")
            .to_string();
        Ok(self.block(
            entity::Entity::find()
                .filter(entity::Column::Articles.gte(min_articles))
                .filter(entity::Column::EntityType.is_in([
                    entity_type::PERSON,
                    entity_type::ORG,
                    entity_type::LOCATION,
                ]))
                .filter(Expr::cust("json_extract(meta, '$.profile') IS NULL"))
                .filter(Expr::cust_with_values(
                    "COALESCE(json_extract(meta, '$.profile_tried'), '') < ?",
                    [week_ago],
                ))
                .order_by_desc(entity::Column::Articles)
                .limit(limit)
                .all(&self.db),
        )?)
    }

    /// Stores what a lookup found for entity `id`: its Wikidata item,
    /// description (if it had none), aliases and image; or, for nothing,
    /// when it was looked up. An item another entity has already is not
    /// given twice. Returns true if the profile was stored.
    pub fn set_profile(&self, id: i64, found: Option<&crate::profiles::Profile>) -> Result<bool> {
        Ok(self.block(async {
            let Some(m) = entity::Entity::find_by_id(id).one(&self.db).await? else {
                return Ok::<_, sea_orm::DbErr>(false);
            };
            let now = stamp();
            let mut meta: Value = serde_json::from_str(&m.meta).unwrap_or(json!({}));
            let taken = match found {
                Some(p) => entity::Entity::find()
                    .filter(entity::Column::Id.ne(id))
                    .filter(Expr::cust_with_values(
                        "json_extract(meta, '$.wikidata') = ?",
                        [p.wikidata.clone()],
                    ))
                    .one(&self.db)
                    .await?
                    .is_some(),
                None => false,
            };
            let mut a = entity::ActiveModel::from(m.clone());
            let stored = match found {
                Some(p) if !taken => {
                    meta["wikidata"] = json!(p.wikidata);
                    meta["profile"] = json!({"source": "wikidata", "asof": now, "image": p.image});
                    if m.description.trim().is_empty() && !p.description.is_empty() {
                        a.description = Set(p.description.clone());
                    }
                    let mut aliases: Vec<String> =
                        serde_json::from_str(&m.aliases).unwrap_or_default();
                    let mut new = p.aliases.clone();
                    new.push(p.label.clone());
                    merge_aliases(&mut aliases, &m.name, &new);
                    a.aliases = Set(json!(aliases).to_string());
                    true
                }
                _ => {
                    meta["profile_tried"] = json!(now);
                    false
                }
            };
            a.meta = Set(meta.to_string());
            a.update(&self.db).await?;
            Ok(stored)
        })?)
    }

    /// Writes the enrichments of many articles (topics, publisher,
    /// entities) in one transaction: one wait for the connection and one
    /// commit for the batch, where one article at a time took three each
    /// and queued behind the crawl's own writes (21 s an article on a busy
    /// server, 0.16 s alone). An article given twice keeps its last.
    pub fn apply_enrichments(&self, jobs: &[(i64, &crate::insight::Enrichment)]) -> Result<()> {
        // The last of each article, in the order first given.
        let mut last: std::collections::HashMap<i64, usize> = Default::default();
        for (i, (id, _)) in jobs.iter().enumerate() {
            last.insert(*id, i);
        }
        let jobs: Vec<&(i64, &crate::insight::Enrichment)> = jobs
            .iter()
            .enumerate()
            .filter(|(i, (id, _))| last.get(id) == Some(i))
            .map(|(_, j)| j)
            .collect();
        let prepared: Vec<PreparedEntities<'_>> = jobs
            .iter()
            .map(|(_, e)| self.prepare_entities(&e.entities))
            .collect::<Result<_>>()?;
        let mut w = Written::default();
        self.block(async {
            use sea_orm::TransactionTrait;
            let txn = self.db.begin().await?;
            for ((id, e), p) in jobs.iter().zip(&prepared) {
                set_tags(&txn, kind::ARTICLE, *id, &e.topics, "lexical").await?;
                article::Entity::update_many()
                    .col_expr(article::Column::Publisher, Expr::value(e.publisher.clone()))
                    .filter(article::Column::Id.eq(*id))
                    .exec(&txn)
                    .await?;
                self.write_entities(&txn, *id, p, &mut w).await?;
            }
            txn.commit().await
        })?;
        self.committed(w);
        Ok(())
    }

    /// The stored entities' gauges (the Go port's names): per type, linked
    /// to Wikidata, names under two types, one-word names split from a
    /// person's, and article links.
    pub fn entity_gauges(&self) -> Result<()> {
        use crate::metrics::set_gauge;
        for (t, n) in self.sql_groups("SELECT type, count(*) FROM entities GROUP BY 1")? {
            set_gauge(
                &format!("entities{{type=\"{}\"}}", label_type(&t)),
                n as f64,
            );
        }
        set_gauge(
            "entities.linked",
            self.sql_number("SELECT count(*) FROM entities WHERE meta LIKE '%\"wikidata\"%'")?,
        );
        set_gauge(
            "entities.cross_type",
            self.sql_number(
                "SELECT count(*) FROM (SELECT key FROM entities GROUP BY key \
                 HAVING count(DISTINCT type) > 1)",
            )?,
        );
        set_gauge(
            "entities.split_names",
            self.sql_number(
                // IN, not a correlated EXISTS: the names of people are read
                // once into a temporary index. EXISTS scanned every name for
                // each one-word entity: 86 s at 90,000 entities, run every
                // minute on the one connection.
                "SELECT count(*) FROM entities e WHERE e.type IN ('PERSON', 'MISC') \
                 AND instr(e.key, ' ') = 0 AND e.key IN (SELECT lower(n.name) FROM names n \
                 JOIN entities p ON p.id = n.entity WHERE p.type = 'PERSON' \
                 AND instr(p.key, ' ') > 0)",
            )?,
        );
        set_gauge(
            "entity.mentions",
            self.sql_number("SELECT count(*) FROM mentions")?,
        );
        Ok(())
    }

    /// After a commit: the new links go into the cache, and the counts to
    /// the metrics.
    fn committed(&self, w: Written) {
        for (t, key, scope, id, forms) in &w.cache {
            self.links.put(t, key, scope, *id, forms);
        }
        for k in &w.people {
            self.person_added(k);
        }
        // Named as the Go port names them, so both are read alike.
        use crate::metrics::add;
        add("entity.articles{has=\"entities\"}", w.linked);
        add("entity.articles{has=\"none\"}", w.articles - w.linked);
        add("entity.articles{has=\"authors\"}", w.authors);
        add("entity.articles{has=\"publisher\"}", w.publishers);
        add("entity.merges", w.merges);
        add("entity.cache_hits", w.from_cache);
        for t in &w.found {
            crate::metrics::incr(&format!("entities.found{{type=\"{}\"}}", label_type(t)));
        }
        for t in &w.created {
            crate::metrics::incr(&format!("entities.created{{type=\"{}\"}}", label_type(t)));
        }
    }

    /// The cleaned names of an article's entities, grouped: what
    /// [`SqliteStore::write_entities`] links. Reads the database, so it is
    /// done before a write transaction.
    fn prepare_entities<'a>(&self, entities: &'a [NamedEntity]) -> Result<PreparedEntities<'a>> {
        // Cleaned names, their types, and which given entity each is.
        let mut named: Vec<(String, String)> = Vec::new();
        let mut given: Vec<&NamedEntity> = Vec::new();
        // The surnames of the article's full names: a lone "Garcia" beside
        // "Robert Garcia" is grouped with it.
        // One-word people that may link to a stored person but are not
        // stored as new ones.
        let mut no_new: std::collections::HashSet<String> = Default::default();
        // Keyed by the cleaned names, as the groups are ("But Garcia" is
        // the lone "Garcia").
        let here: std::collections::HashSet<String> = entities
            .iter()
            .filter_map(|e| {
                let t = entity_type::parse(&e.entity_type).unwrap_or(entity_type::MISC);
                clean_entity_name(t, &e.name)
            })
            .filter(|n| n.contains(char::is_whitespace))
            .filter_map(|n| entity_key(&n).rsplit(' ').next().map(str::to_string))
            .collect();
        for e in entities {
            let mut t = entity_type::parse(&e.entity_type).unwrap_or(entity_type::MISC);
            // A lone word cleaning would drop ("Trump") is the person when
            // exactly one stored person has it for a surname.
            if t == entity_type::MISC && !e.name.trim().contains(char::is_whitespace) {
                let key = entity_key(&e.name);
                if key.chars().count() >= 3 && self.one_person_named(&key)? {
                    t = entity_type::PERSON;
                }
            }
            if let Some(name) = clean_entity_name(t, &e.name) {
                if t == entity_type::PERSON && !name.contains(char::is_whitespace) {
                    let key = entity_key(&name);
                    if !here.contains(&key) && !self.lone_person(&key)? {
                        no_new.insert(key);
                    }
                }
                named.push((t.to_string(), name));
                given.push(e);
            }
        }
        let groups = crate::resolve::group(&named);
        Ok(PreparedEntities {
            named,
            given,
            groups,
            no_new,
        })
    }

    /// Links an article to its prepared entities in transaction `db`:
    /// [`Store::set_article_entities`] without its own commit, so a batch
    /// of articles can share one.
    async fn write_entities(
        &self,
        db: &sea_orm::DatabaseTransaction,
        article_id: i64,
        p: &PreparedEntities<'_>,
        w: &mut Written,
    ) -> std::result::Result<(), sea_orm::DbErr> {
        let (named, given, groups) = (&p.named, &p.given, &p.groups);
        let links_cache = &self.links;
        let mut touched: Vec<i64> = article_entity::Entity::find()
            .filter(article_entity::Column::ArticleId.eq(article_id))
            .all(db)
            .await?
            .iter()
            .map(|l| l.entity_id)
            .collect();
        article_entity::Entity::delete_many()
            .filter(article_entity::Column::ArticleId.eq(article_id))
            .exec(db)
            .await?;
        let topics: Vec<(String, f64)> = tag::Entity::find()
            .filter(tag::Column::Kind.eq(kind::ARTICLE))
            .filter(tag::Column::Owner.eq(article_id))
            .all(db)
            .await?
            .into_iter()
            .map(|t| (t.code, t.score))
            .collect();
        // The cache's scopes: the article's site, for its authors, and
        // the top-level subject of its strongest topic.
        let site = article::Entity::find_by_id(article_id)
            .one(db)
            .await?
            .map(|a| crate::feedback::site_of(&a.url))
            .unwrap_or_default();
        let top_topic = topics
            .iter()
            .max_by(|a, b| a.1.total_cmp(&b.1))
            .map(|t| crate::topics::top_level(&t.0))
            .unwrap_or_default();
        let mut fresh: Vec<i64> = Vec::new();
        // The article's writers, for its site's roster.
        let mut writers: Vec<(i64, String)> = Vec::new();
        // Mentions per entity, its role the strongest given (author,
        // publisher, none).
        let mut links: std::collections::BTreeMap<i64, (String, i64)> = Default::default();
        let mut resolved: Vec<i64> = Vec::new();
        // Each linked entity's type, for the metrics.
        let mut kinds: std::collections::HashMap<i64, String> = Default::default();
        for g in groups.iter() {
            let members: Vec<&NamedEntity> = g.members.iter().map(|&i| given[i]).collect();
            let wikidata = members
                .iter()
                .find_map(|e| e.meta.get("wikidata").and_then(Value::as_str))
                .map(str::to_string);
            let forms: Vec<String> = g.members.iter().map(|&i| named[i].1.clone()).collect();
            let role = members
                .iter()
                .map(|e| e.role.as_str())
                .max_by_key(|r| role_rank(r))
                .unwrap_or("");
            let key = entity_key(&g.name);
            // Short forms of a person taken into its full name.
            if g.entity_type == "PERSON" && g.name.split_whitespace().count() > 1 {
                w.merges += forms
                    .iter()
                    .filter(|f| f.split_whitespace().count() == 1)
                    .count() as u64;
            }
            let scope = crate::linkcache::scope(role, &site, &top_topic);
            // A Wikidata id settles it by the rules; the cache is for
            // names alone.
            let cached = if wikidata.is_some() {
                crate::linkcache::Lookup::Miss
            } else {
                links_cache.get(&g.entity_type, &key, &scope, &forms)
            };
            let (found, cacheable, other_type) = match cached {
                crate::linkcache::Lookup::Hit { id, .. } => (Some(id), true, false),
                crate::linkcache::Lookup::Recheck(id) => {
                    let r = resolve_group(db, g, wikidata.as_deref(), &topics, &resolved).await?;
                    links_cache.rechecked(id, r.id.unwrap_or(-1));
                    (r.id, !r.by_context, r.other_type)
                }
                crate::linkcache::Lookup::Miss => {
                    let r = resolve_group(db, g, wikidata.as_deref(), &topics, &resolved).await?;
                    (r.id, !r.by_context, r.other_type)
                }
            };
            // Nothing new to add to an entity the cache knows with these
            // forms: no read, no write, only its link.
            if let (
                crate::linkcache::Lookup::Hit {
                    id,
                    known_forms: true,
                },
                Some(f),
            ) = (&cached, found)
                && *id == f
                && members.iter().all(|e| {
                    e.aliases.is_empty()
                        && e.title.trim().is_empty()
                        && e.description.trim().is_empty()
                        && e.meta.as_object().is_none_or(|m| m.is_empty())
                })
            {
                fresh.push(f);
                resolved.push(f);
                if role == "author" {
                    writers.push((f, g.name.clone()));
                }
                kinds.insert(f, g.entity_type.clone());
                let l = links.entry(f).or_default();
                for e in &members {
                    l.1 += Ord::max(e.mentions, 1);
                    if role_rank(&e.role) > role_rank(&l.0) {
                        l.0 = e.role.clone();
                    }
                }
                continue;
            }
            // A common word ("Store"), or a surname of
            // several people the context could not choose between: not a
            // new person beside the full names.
            if found.is_none()
                && g.entity_type == entity_type::PERSON
                && p.no_new.contains(&entity_key(&g.name))
            {
                crate::metrics::incr("entity.lone_person_dropped");
                continue;
            }
            let now = stamp();
            let id = match found {
                Some(id) => {
                    let Some(m) = entity::Entity::find_by_id(id).one(db).await? else {
                        continue;
                    };
                    // What is new about it is added: aliases, a title or
                    // description it lacked, meta keys.
                    let mut aliases: Vec<String> =
                        serde_json::from_str(&m.aliases).unwrap_or_default();
                    let mut meta: Value = serde_json::from_str(&m.meta).unwrap_or(json!({}));
                    let mut a = entity::ActiveModel::from(m.clone());
                    for &i in &g.members {
                        merge_aliases(&mut aliases, &m.name, &[named[i].1.clone()]);
                    }
                    for e in &members {
                        merge_aliases(&mut aliases, &m.name, &e.aliases);
                        merge_meta(&mut meta, &e.meta);
                        if m.title.is_empty() && !e.title.trim().is_empty() {
                            a.title = Set(e.title.trim().to_string());
                        }
                        if m.description.is_empty() && !e.description.trim().is_empty() {
                            a.description = Set(e.description.trim().to_string());
                        }
                    }
                    a.aliases = Set(json!(aliases).to_string());
                    a.meta = Set(meta.to_string());
                    a.last_seen = Set(now);
                    a.update(db).await?;
                    id
                }
                None => {
                    let mut aliases = Vec::new();
                    let mut meta = json!({});
                    for &i in &g.members {
                        merge_aliases(&mut aliases, &g.name, &[named[i].1.clone()]);
                    }
                    for e in &members {
                        merge_aliases(&mut aliases, &g.name, &e.aliases);
                        merge_meta(&mut meta, &e.meta);
                    }
                    // What embedded lists tell at once: a country's ISO
                    // codes, a person's likely sex by their first name.
                    if g.entity_type == entity_type::LOCATION
                        && let Some((a2, a3)) = crate::insight::country_code(&g.name)
                    {
                        meta["iso"] = json!(a2);
                        meta["iso3"] = json!(a3);
                    }
                    // A well-known name: its Wikidata id at once, when the
                    // types agree; a listed company's ticker; a city's
                    // country and population.
                    if let Some((t, q)) = crate::gazetteer::known(&g.name)
                        && t == g.entity_type
                        && meta.get("wikidata").is_none()
                    {
                        meta["wikidata"] = json!(q);
                    }
                    if g.entity_type == entity_type::ORG
                        && let Some((_, ticker)) = crate::gazetteer::company(&g.name)
                    {
                        meta["ticker"] = json!(ticker);
                    }
                    if g.entity_type == entity_type::LOCATION
                        && let Some(p) = crate::gazetteer::place(&g.name)
                        && meta.get("iso").is_none()
                    {
                        meta["country"] = json!(p.country);
                        if p.population > 0 {
                            meta["population"] = json!(p.population);
                        }
                        if !p.geonames.is_empty() {
                            meta["geonames"] = json!(p.geonames);
                        }
                    }
                    if g.entity_type == entity_type::PERSON
                        && let Some(sx) = g.name.split(' ').next().and_then(crate::givennames::sex)
                    {
                        meta["sex"] = json!(sx);
                    }
                    let first = |f: fn(&NamedEntity) -> &str| {
                        members
                            .iter()
                            .map(|e| f(e).trim())
                            .find(|s| !s.is_empty())
                            .unwrap_or_default()
                            .to_string()
                    };
                    let new = entity::ActiveModel {
                        entity_type: Set(g.entity_type.clone()),
                        key: Set(entity_key(&g.name)),
                        name: Set(g.name.clone()),
                        title: Set(first(|e| &e.title)),
                        description: Set(first(|e| &e.description)),
                        aliases: Set(json!(aliases).to_string()),
                        meta: Set(meta.to_string()),
                        articles: Set(0),
                        mentions: Set(0),
                        first_seen: Set(now.clone()),
                        last_seen: Set(now),
                        ..Default::default()
                    }
                    .insert(db)
                    .await?
                    .id;
                    w.created.push(g.entity_type.clone());
                    if g.entity_type == entity_type::PERSON {
                        w.people.push(entity_key(&g.name));
                    }
                    new
                }
            };
            if !other_type {
                add_forms(db, id, g).await?;
            }
            if cacheable && wikidata.is_none() {
                // Into the cache once the transaction commits: a new id
                // rolled back must not be linked from it.
                w.cache.push((
                    g.entity_type.clone(),
                    key.clone(),
                    scope.clone(),
                    id,
                    forms.clone(),
                ));
            }
            resolved.push(id);
            if role == "author" {
                writers.push((id, g.name.clone()));
            }
            kinds.insert(id, g.entity_type.clone());
            let l = links.entry(id).or_default();
            for e in &members {
                l.1 += Ord::max(e.mentions, 1);
                if role_rank(&e.role) > role_rank(&l.0) {
                    l.0 = e.role.clone();
                }
            }
        }
        w.articles += 1;
        w.linked += u64::from(!links.is_empty());
        w.from_cache += fresh.len() as u64;
        w.authors += u64::from(links.values().any(|(r, _)| r == "author"));
        w.publishers += u64::from(links.values().any(|(r, _)| r == "publisher"));
        for id in links.keys() {
            w.found.push(kinds.get(id).cloned().unwrap_or_default());
        }
        for (&entity_id, (role, mentions)) in &links {
            article_entity::ActiveModel {
                article_id: Set(article_id),
                entity_id: Set(entity_id),
                role: Set(role.clone()),
                mentions: Set(*mentions),
            }
            .insert(db)
            .await?;
            touched.push(entity_id);
        }
        if !fresh.is_empty() {
            let ids: Vec<String> = fresh.iter().map(i64::to_string).collect();
            // Integers and a stamp of digits and separators: nothing to
            // escape.
            db.execute_unprepared(&format!(
                "UPDATE entities SET last = '{}' WHERE id IN ({})",
                stamp(),
                ids.join(",")
            ))
            .await?;
        }
        if !site.is_empty() {
            let now = stamp();
            for (id, name) in &writers {
                roster::Entity::insert(roster::ActiveModel {
                    site: Set(site.clone()),
                    entity: Set(*id),
                    name: Set(name.clone()),
                    role: Set("author".into()),
                    articles: Set(1),
                    first: Set(now.clone()),
                    last: Set(now.clone()),
                    url: Set(String::new()),
                })
                .on_conflict(
                    sea_orm::sea_query::OnConflict::columns([
                        roster::Column::Site,
                        roster::Column::Entity,
                    ])
                    .value(
                        roster::Column::Articles,
                        Expr::col(roster::Column::Articles).add(1),
                    )
                    .update_column(roster::Column::Last)
                    .to_owned(),
                )
                .exec(db)
                .await?;
            }
        }
        recount_entities(db, &touched).await?;
        Ok(())
    }

    /// Joins a name stored under two or more types into the type most of
    /// its articles gave it, when that type has at least twice the
    /// articles (a MISC entity counts half): its mentions, forms and
    /// roster rows move to the winner. Returns the entities joined.
    pub fn retype_entities(&self) -> Result<usize> {
        use sea_orm::{DbBackend, Statement, TransactionTrait};
        let rows = self.block(
            self.db.query_all_raw(Statement::from_string(
                DbBackend::Sqlite,
                "SELECT id, key, type, articles, meta LIKE '%\"checked\"%' FROM entities \
             WHERE key IN (SELECT key FROM entities GROUP BY key \
             HAVING count(DISTINCT type) > 1)"
                    .to_string(),
            )),
        )?;
        // Id, type, score, articles, and whether an agent or a person has
        // checked it (update_entity): a checked one is never joined away.
        type Row = (i64, String, f64, i64, bool);
        let mut by_key: std::collections::BTreeMap<String, Vec<Row>> = Default::default();
        for r in rows {
            let (Ok(id), Ok(key), Ok(t), Ok(n)) = (
                r.try_get_by_index::<i64>(0),
                r.try_get_by_index::<String>(1),
                r.try_get_by_index::<String>(2),
                r.try_get_by_index::<i64>(3),
            ) else {
                continue;
            };
            let score = if t == entity_type::MISC {
                n as f64 / 2.0
            } else {
                n as f64
            };
            let checked = r.try_get_by_index::<bool>(4).unwrap_or(false);
            by_key
                .entry(key)
                .or_default()
                .push((id, t, score, n, checked));
        }
        let mut plan: Vec<(i64, i64, String)> = Vec::new();
        for (_, mut v) in by_key {
            v.sort_by(|a, b| b.2.total_cmp(&a.2));
            let (w, wt, ws, wn, _) = v[0].clone();
            // Half the main one's articles, or too few to be settled
            // beside a main one that is.
            for (l, _, ls, ln, checked) in &v[1..] {
                if !checked
                    && ws > 0.0
                    && (ls * 2.0 <= ws
                        || (*ln < crate::resolve::SETTLED && wn >= crate::resolve::SETTLED))
                {
                    plan.push((*l, w, wt.clone()));
                }
            }
        }
        if plan.is_empty() {
            return Ok(0);
        }
        self.block(async {
            let txn = self.db.begin().await?;
            let mut winners = Vec::new();
            for (l, w, wt) in &plan {
                txn.execute_unprepared(&crud::fold_sql(*l, *w, wt)).await?;
                winners.push(*w);
            }
            recount_entities(&txn, &winners).await?;
            txn.commit().await
        })?;
        self.links
            .forget_all(&plan.iter().map(|p| p.0).collect::<Vec<_>>());
        *self.surnames.lock().unwrap_or_else(|e| e.into_inner()) = None;
        crate::metrics::add("entity.retyped", plan.len() as u64);
        Ok(plan.len())
    }

    /// Fills the link cache with the entities seen in at least
    /// `min_articles` articles, each the meaning of its name in any scope:
    /// a new run then links the names it already knows without resolving
    /// them again. Returns how many.
    pub fn seed_links(&self, min_articles: i64) -> Result<usize> {
        use sea_orm::{DbBackend, Statement};
        let rows = self.block(self.db.query_all_raw(Statement::from_string(
            DbBackend::Sqlite,
            format!("SELECT type, key, id FROM entities WHERE articles >= {min_articles}"),
        )))?;
        // No forms: the first article naming each one stores its forms
        // (an entity from before forms were kept has none yet), and the
        // cache learns them then.
        let entries: Vec<(String, String, i64, Vec<String>)> = rows
            .into_iter()
            .filter_map(|r| {
                Some((
                    r.try_get_by_index::<String>(0).ok()?,
                    r.try_get_by_index::<String>(1).ok()?,
                    r.try_get_by_index::<i64>(2).ok()?,
                    Vec::new(),
                ))
            })
            .collect();
        let n = entries.len();
        self.links.seed(entries);
        Ok(n)
    }

    /// One-word people stored beside full names: joined to the one person
    /// with that surname ("Obama" alone, "Barack Obama" the only Obama)
    /// unless the word is also a given name or a common word, or typed
    /// MISC when it names no one ("Store").
    /// Surnames of several people, and entities checked by an agent or a
    /// person, stay as they are. At most `limit` a call. Returns how many.
    pub fn repair_lone_people(&self, limit: usize) -> Result<usize> {
        use sea_orm::{DbBackend, Statement, TransactionTrait};
        let rows = self.block(
            self.db.query_all_raw(Statement::from_string(
                DbBackend::Sqlite,
                "SELECT e.id, e.key, (SELECT m.id FROM entities m WHERE m.type = 'MISC' \
             AND m.key = e.key), e.meta LIKE '%\"checked\"%' FROM entities e \
             WHERE e.type = 'PERSON'"
                    .to_string(),
            )),
        )?;
        let mut full: std::collections::HashMap<String, Vec<i64>> = Default::default();
        let mut lone: Vec<(i64, String, Option<i64>)> = Vec::new();
        for r in rows {
            let (Ok(id), Ok(key)) = (
                r.try_get_by_index::<i64>(0),
                r.try_get_by_index::<String>(1),
            ) else {
                continue;
            };
            let other = r.try_get_by_index::<Option<i64>>(2).ok().flatten();
            // Checked by an agent or a person (update_entity): left alone.
            let checked = r.try_get_by_index::<bool>(3).unwrap_or(false);
            match key.rsplit_once(' ') {
                Some((_, last)) => full.entry(last.to_string()).or_default().push(id),
                None if !checked => lone.push((id, key, other)),
                None => {}
            }
        }
        let mut join: Vec<(i64, i64)> = Vec::new();
        // Typed MISC, or joined to the MISC entity of the same key.
        let mut misc: Vec<(i64, Option<i64>)> = Vec::new();
        for (id, key, other) in lone {
            if join.len() + misc.len() >= limit {
                break;
            }
            if crate::gazetteer::known(&key).is_some_and(|(t, _)| t == entity_type::PERSON) {
                continue;
            }
            match full.get(&key).map(Vec::as_slice) {
                // A given name ("Taylor") or a common word ("King") may be
                // another person than the one surname it matches.
                Some([one]) => {
                    if !crate::givennames::is_given(&key) && !common_word(&key) {
                        join.push((id, *one));
                    }
                }
                Some(_) => {}
                None => {
                    if !lone_person_ok(&key, 0) {
                        misc.push((id, other));
                    }
                }
            }
        }
        if join.is_empty() && misc.is_empty() {
            return Ok(0);
        }
        self.block(async {
            let txn = self.db.begin().await?;
            let mut winners = Vec::new();
            for (l, w) in &join {
                txn.execute_unprepared(&crud::fold_sql(*l, *w, entity_type::PERSON))
                    .await?;
                winners.push(*w);
            }
            for (id, other) in &misc {
                match other {
                    Some(m) => {
                        txn.execute_unprepared(&crud::fold_sql(*id, *m, entity_type::MISC))
                            .await?;
                        winners.push(*m);
                    }
                    None => {
                        txn.execute_unprepared(&format!(
                            "UPDATE entities SET type = 'MISC' WHERE id = {id}; \
                             UPDATE names SET type = 'MISC' WHERE entity = {id};"
                        ))
                        .await?;
                    }
                }
            }
            recount_entities(&txn, &winners).await?;
            txn.commit().await
        })?;
        self.links.forget_all(
            &join
                .iter()
                .map(|j| j.0)
                .chain(misc.iter().map(|m| m.0))
                .collect::<Vec<_>>(),
        );
        *self.surnames.lock().unwrap_or_else(|e| e.into_inner()) = None;
        let n = join.len() + misc.len();
        crate::metrics::add("entity.lone_people_repaired", n as u64);
        Ok(n)
    }

    /// People stored as MISC: a name of two or three words, begun by a
    /// known first name and ended by a known surname, that no built-in list
    /// gives another type ("Russell Nichols", not "Grand Rapids"). Typed
    /// PERSON, or joined to the PERSON of the same key. At most `limit` a
    /// call, so the connection is held briefly. Returns how many.
    pub fn repair_misc_people(&self, limit: usize) -> Result<usize> {
        use sea_orm::{DbBackend, Statement, TransactionTrait};
        let rows = self.block(
            self.db.query_all_raw(Statement::from_string(
                DbBackend::Sqlite,
                "SELECT e.id, e.key, (SELECT p.id FROM entities p WHERE p.type = 'PERSON' \
             AND p.key = e.key) FROM entities e WHERE e.type = 'MISC' \
             AND instr(e.key, ' ') > 0"
                    .to_string(),
            )),
        )?;
        let mut plan: Vec<(i64, Option<i64>)> = Vec::new();
        for r in rows {
            let (Ok(id), Ok(key)) = (
                r.try_get_by_index::<i64>(0),
                r.try_get_by_index::<String>(1),
            ) else {
                continue;
            };
            let person = r.try_get_by_index::<Option<i64>>(2).ok().flatten();
            let words: Vec<&str> = key.split(' ').collect();
            if (2..=3).contains(&words.len())
                && words.iter().all(|w| w.chars().all(char::is_alphabetic))
                && crate::givennames::is_given(words[0])
                && crate::givennames::is_surname(words[words.len() - 1])
                && crate::gazetteer::known(&key).is_none_or(|(t, _)| t == entity_type::PERSON)
                && crate::gazetteer::place(&key).is_none()
                && crate::gazetteer::company(&key).is_none()
            {
                plan.push((id, person));
                if plan.len() >= limit {
                    break;
                }
            }
        }
        if plan.is_empty() {
            return Ok(0);
        }
        self.block(async {
            let txn = self.db.begin().await?;
            let mut winners = Vec::new();
            for (id, person) in &plan {
                match person {
                    Some(p) => {
                        txn.execute_unprepared(&crud::fold_sql(*id, *p, entity_type::PERSON))
                            .await?;
                        winners.push(*p);
                    }
                    None => {
                        txn.execute_unprepared(&format!(
                            "UPDATE entities SET type = 'PERSON' WHERE id = {id}; \
                             UPDATE names SET type = 'PERSON' WHERE entity = {id};"
                        ))
                        .await?;
                    }
                }
            }
            recount_entities(&txn, &winners).await?;
            txn.commit().await
        })?;
        self.links
            .forget_all(&plan.iter().map(|p| p.0).collect::<Vec<_>>());
        *self.surnames.lock().unwrap_or_else(|e| e.into_inner()) = None;
        crate::metrics::add("entity.misc_people_repaired", plan.len() as u64);
        Ok(plan.len())
    }

    /// Runs SQL statements, panicking on failure: for tests.
    #[cfg(test)]
    pub(crate) fn raw(&self, sql: &str) {
        self.block(self.db.execute_unprepared(sql))
            .expect("the SQL runs");
    }

    /// Two text columns of each row, as a map: for tests.
    #[cfg(test)]
    pub(crate) fn raw_rows(&self, sql: &str) -> std::collections::BTreeMap<String, String> {
        self.block(self.db.query_all_raw(sea_orm::Statement::from_string(
            sea_orm::DbBackend::Sqlite,
            sql.to_string(),
        )))
        .expect("the SQL runs")
        .into_iter()
        .filter_map(|r| {
            Some((
                r.try_get_by_index::<String>(0).ok()?,
                r.try_get_by_index::<String>(1).ok()?,
            ))
        })
        .collect()
    }

    /// The first column of a query's first row: for tests.
    #[cfg(test)]
    pub(crate) fn raw_count(&self, sql: &str) -> i64 {
        self.block(self.db.query_one_raw(sea_orm::Statement::from_string(
            sea_orm::DbBackend::Sqlite,
            sql.to_string(),
        )))
        .expect("the SQL runs")
        .and_then(|r| r.try_get_by_index::<i64>(0).ok())
        .unwrap_or(-1)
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

/// The parts of an article's row that are worked out before storing.
fn row_parts(a: &Article) -> Result<(Value, String)> {
    let kind = match a.article_score {
        Some(s) if s < 0.5 => "unknown".to_string(),
        _ => kind_name(PageKind::Article),
    };
    Ok((a.to_value()?, kind))
}

/// Inserts or updates the article's row on `db` (the connection or an
/// open transaction).
async fn put_article(
    db: &impl sea_orm::ConnectionTrait,
    a: &Article,
    data: Value,
    kind: String,
    now: chrono::DateTime<Utc>,
) -> std::result::Result<i64, sea_orm::DbErr> {
    let existing = article::Entity::find()
        .filter(article::Column::Url.eq(a.url.as_str()))
        .one(db)
        .await?;
    let reviewed = existing
        .as_ref()
        .is_some_and(|e| e.review_status != status::PENDING);
    // With the texts kept in the cache, the row keeps the metadata: the
    // text leaves the text column and the JSON, which keeps its length.
    let kept = !reviewed
        && crate::textcache::put(&crate::textcache::Doc {
            url: a.url.clone(),
            title: a.title.clone(),
            text: a.text.clone(),
            authors: a.authors.clone(),
            publish_date: a.publish_date.as_ref().map(|d| d.to_iso()),
            description: a.meta_description.clone(),
            language: a.meta_lang.clone(),
            top_image: a.top_image.clone(),
            keywords: a.keywords.clone(),
            saved_at: chrono::Utc::now().to_rfc3339(),
        });
    let mut data = data;
    if let Some(o) = data.as_object_mut() {
        // Its length, whichever way its text is kept.
        o.insert("words".into(), a.text.split_whitespace().count().into());
        if kept {
            for k in ["text", "html", "article_html"] {
                o.remove(k);
            }
        }
    }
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
        // Pages are no longer stored (the download cache has them); a row
        // that has one keeps it.
        publisher: Set(crate::insight::publisher_of(a)),
        updated_at: Set(now),
        ..Default::default()
    };
    if !reviewed {
        m.title = Set(a.title.clone());
        m.description = Set(a.meta_description.clone());
        m.authors = Set(json_list(a.authors.iter().cloned()));
        m.text = Set(if kept { String::new() } else { a.text.clone() });
        m.top_image = Set(a.top_image.clone());
        m.language = Set(a.config.language().to_string());
        m.publish_date = Set(a.publish_date.map(|d| d.to_iso()));
        m.kind = Set(kind);
    }
    match existing {
        Some(e) => {
            m.id = Set(e.id);
            // A new title or lead makes the article's vector (and
            // the topics from it) stale: it is embedded again.
            if !reviewed && (e.title != a.title || e.description != a.meta_description) {
                vector::Entity::delete_many()
                    .filter(vector::Column::Kind.eq(kind::ARTICLE))
                    .filter(vector::Column::Owner.eq(e.id))
                    .exec(db)
                    .await?;
                tag::Entity::delete_many()
                    .filter(tag::Column::Kind.eq(kind::ARTICLE))
                    .filter(tag::Column::Owner.eq(e.id))
                    .filter(tag::Column::Model.ne("lexical"))
                    .exec(db)
                    .await?;
            }
            m.update(db).await.map(|r| r.id)
        }
        None => {
            m.review_status = Set(status::PENDING.to_string());
            m.fetched_at = Set(now);
            m.insert(db).await.map(|r| r.id)
        }
    }
}

impl Store for SqliteStore {
    fn as_dyn(&self) -> &dyn Store {
        self
    }

    fn save_row(&self, a: &Article) -> Result<i64> {
        let (data, kind) = row_parts(a)?;
        Ok(self.block(put_article(&self.db, a, data, kind, Utc::now()))?)
    }

    fn save_rows(&self, articles: &[&Article]) -> Vec<Result<i64>> {
        let parts: Vec<Result<(Value, String)>> = articles.iter().map(|a| row_parts(a)).collect();
        let now = Utc::now();
        let out: std::result::Result<Vec<Result<i64>>, sea_orm::DbErr> = self.block(async {
            use sea_orm::TransactionTrait;
            // One transaction, one commit, for the whole batch.
            let txn = self.db.begin().await?;
            let mut out = Vec::with_capacity(articles.len());
            for (a, p) in articles.iter().zip(parts) {
                out.push(match p {
                    Ok((data, kind)) => put_article(&txn, a, data, kind, now)
                        .await
                        .map_err(Into::into),
                    Err(e) => Err(e),
                });
            }
            txn.commit().await?;
            Ok(out)
        });
        match out {
            Ok(v) => v,
            // The batch failed as a whole: each one alone.
            Err(e) => {
                log::warn!(
                    "a batch of {} articles failed ({e}): stored one by one",
                    articles.len()
                );
                articles.iter().map(|a| self.save_row(a)).collect()
            }
        }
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
                .one(&self.reader),
        )?)
    }

    fn known_urls(&self, urls: &[&str]) -> Result<std::collections::HashSet<String>> {
        use sea_orm::QuerySelect;
        let mut known = std::collections::HashSet::new();
        for chunk in urls.chunks(400) {
            let list: Vec<String> = chunk.iter().map(|u| u.to_string()).collect();
            let rows: Vec<(String, String)> = self.block(
                article::Entity::find()
                    .select_only()
                    .column(article::Column::Url)
                    .column(article::Column::CanonicalUrl)
                    .filter(
                        article::Column::Url
                            .is_in(list.clone())
                            .or(article::Column::CanonicalUrl.is_in(list)),
                    )
                    .into_tuple()
                    .all(&self.reader),
            )?;
            let asked: std::collections::HashSet<&str> = chunk.iter().copied().collect();
            for (u, c) in rows {
                for v in [u, c] {
                    if asked.contains(v.as_str()) {
                        known.insert(v);
                    }
                }
            }
        }
        Ok(known)
    }

    fn search(&self, q: &Query) -> Result<Vec<StoredArticle>> {
        let mut s = article::Entity::find();
        for w in q.text.split_whitespace() {
            s = s.filter(
                article::Column::Title
                    .contains(w)
                    .or(article::Column::Description.contains(w))
                    .or(article::Column::Summary.contains(w))
                    .or(article::Column::Keywords.contains(w))
                    // Texts kept in the cache leave this column empty.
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
        if let Some(name) = q.entity.as_deref().filter(|n| !n.trim().is_empty()) {
            let ids: Vec<i64> = self.find_entities(name)?.iter().map(|e| e.id).collect();
            s = s.filter(
                article::Column::Id.in_subquery(
                    sea_orm::sea_query::Query::select()
                        .column(article_entity::Column::ArticleId)
                        .from(article_entity::Entity)
                        .and_where(article_entity::Column::EntityId.is_in(ids))
                        .to_owned(),
                ),
            );
        }
        if let Some(code) = q.topic.as_deref().filter(|c| !c.trim().is_empty()) {
            s = s.filter(
                article::Column::Id.in_subquery(
                    sea_orm::sea_query::Query::select()
                        .column(tag::Column::Owner)
                        .from(tag::Entity)
                        .and_where(tag::Column::Kind.eq(kind::ARTICLE))
                        .and_where(tag::Column::Code.eq(code))
                        .to_owned(),
                ),
            );
        }
        let s = s
            .order_by_desc(article::Column::PublishDate)
            .order_by_desc(article::Column::Id)
            .limit(q.limit.unwrap_or(20))
            .offset(q.offset.unwrap_or(0));
        Ok(self.block(s.all(&self.db))?)
    }

    fn delete(&self, id: i64) -> Result<bool> {
        // Its text kept in the cache goes with it, once the row is gone.
        let url = if crate::textcache::dir().is_some() {
            self.block(
                article::Entity::find_by_id(id)
                    .select_only()
                    .column(article::Column::Url)
                    .into_tuple::<String>()
                    .one(&self.db),
            )?
        } else {
            None
        };
        let gone = self
            .block(async {
                revision::Entity::delete_many()
                    .filter(revision::Column::ArticleId.eq(id))
                    .exec(&self.db)
                    .await?;
                vector::Entity::delete_many()
                    .filter(vector::Column::Kind.eq(kind::ARTICLE))
                    .filter(vector::Column::Owner.eq(id))
                    .exec(&self.db)
                    .await?;
                tag::Entity::delete_many()
                    .filter(tag::Column::Kind.eq(kind::ARTICLE))
                    .filter(tag::Column::Owner.eq(id))
                    .exec(&self.db)
                    .await?;
                story_article::Entity::delete_many()
                    .filter(story_article::Column::ArticleId.eq(id))
                    .exec(&self.db)
                    .await?;
                let named: Vec<i64> = article_entity::Entity::find()
                    .filter(article_entity::Column::ArticleId.eq(id))
                    .all(&self.db)
                    .await?
                    .iter()
                    .map(|l| l.entity_id)
                    .collect();
                article_entity::Entity::delete_many()
                    .filter(article_entity::Column::ArticleId.eq(id))
                    .exec(&self.db)
                    .await?;
                recount_entities(&self.db, &named).await?;
                article::Entity::delete_by_id(id).exec(&self.db).await
            })?
            .rows_affected
            > 0;
        if gone && let Some(url) = url {
            crate::textcache::remove(&url);
        }
        Ok(gone)
    }

    fn review_queue(&self, limit: u64) -> Result<Vec<StoredArticle>> {
        Ok(self.block(
            article::Entity::find()
                .filter(article::Column::ReviewStatus.eq(status::PENDING))
                .order_by(Expr::cust("abs(coalesce(score, 0.5) - 0.5)"), Order::Asc)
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
        .and_then(|id| {
            self.rank_crawl(run)?;
            Ok(id)
        })
    }

    fn quality(&self) -> Result<Value> {
        crate::quality::report(self)
    }

    fn settings_overrides(&self) -> Result<std::collections::BTreeMap<String, String>> {
        Ok(self
            .block(setting_override::Entity::find().all(&self.db))?
            .into_iter()
            .map(|m| (m.key, m.value))
            .collect())
    }

    fn set_setting_override(&self, key: &str, value: Option<&str>) -> Result<()> {
        self.block(setting_override::Entity::delete_by_id(key.to_string()).exec(&self.db))?;
        if let Some(v) = value {
            self.block(
                setting_override::ActiveModel {
                    key: Set(key.to_string()),
                    value: Set(v.to_string()),
                    updated_at: Set(Utc::now()),
                }
                .insert(&self.db),
            )?;
        }
        Ok(())
    }

    fn expire_articles(&self, before: chrono::DateTime<Utc>, limit: u64) -> Result<u64> {
        let ids: Vec<i64> = self.block(
            article::Entity::find()
                .select_only()
                .column(article::Column::Id)
                .filter(article::Column::FetchedAt.lt(before))
                .filter(article::Column::ReviewStatus.ne(status::REVIEWED))
                .order_by_asc(article::Column::Id)
                .limit(limit)
                .into_tuple::<i64>()
                .all(&self.db),
        )?;
        let mut n = 0;
        for id in ids {
            if self.delete(id)? {
                n += 1;
            }
        }
        Ok(n)
    }

    fn interests(&self) -> Result<Vec<Interest>> {
        Ok(self.block(
            interest::Entity::find()
                .order_by_asc(interest::Column::Id)
                .all(&self.db),
        )?)
    }

    fn add_interest(&self, kind: &str, value: &str) -> Result<(Interest, bool)> {
        let old = self.block(
            interest::Entity::find()
                .filter(interest::Column::Kind.eq(kind))
                .filter(interest::Column::Value.eq(value))
                .one(&self.db),
        )?;
        if let Some(i) = old {
            return Ok((i, false));
        }
        let i = self.block(
            interest::ActiveModel {
                kind: Set(kind.to_string()),
                value: Set(value.to_string()),
                created_at: Set(Utc::now()),
                ..Default::default()
            }
            .insert(&self.db),
        )?;
        Ok((i, true))
    }

    fn remove_interest(&self, id: i64) -> Result<bool> {
        let r = self.block(interest::Entity::delete_by_id(id).exec(&self.db))?;
        Ok(r.rows_affected > 0)
    }

    fn site_ranking(&self, limit: u64) -> Result<Vec<SiteRank>> {
        let mut q = site::Entity::find()
            .order_by_desc(site::Column::Score)
            .order_by_asc(site::Column::Site);
        if limit > 0 {
            q = q.limit(limit);
        }
        Ok(self.block(q.all(&self.db))?)
    }

    fn rerank_sites(&self) -> Result<()> {
        self.block(self.db.execute_unprepared(
            "UPDATE sites SET rank = (SELECT r FROM (SELECT id, ROW_NUMBER() OVER \
             (ORDER BY score DESC, site) AS r FROM sites) AS x WHERE x.id = sites.id)",
        ))?;
        LAST_RERANK.store(Utc::now().timestamp(), std::sync::atomic::Ordering::Relaxed);
        Ok(())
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

    fn save_vector(&self, article_id: i64, model: &str, v: &[f32]) -> Result<()> {
        let now = stamp();
        let m = vector::ActiveModel {
            kind: Set(kind::ARTICLE.into()),
            owner: Set(article_id),
            code: Set(String::new()),
            model: Set(model.to_string()),
            vector: Set(vector_bytes(v)),
            count: Set(1),
            tagged: Set(now.clone()),
            updated: Set(now),
        };
        self.block(async {
            vector::Entity::delete_many()
                .filter(vector::Column::Kind.eq(kind::ARTICLE))
                .filter(vector::Column::Owner.eq(article_id))
                .filter(vector::Column::Model.eq(model))
                .exec(&self.db)
                .await?;
            m.insert(&self.db).await
        })?;
        Ok(())
    }

    fn vectors_since(
        &self,
        since: chrono::DateTime<Utc>,
        model: &str,
        limit: u64,
    ) -> Result<Vec<(StoredArticle, Vec<f32>)>> {
        Ok(self.block(async {
            // Only pages that are articles make stories: not listings,
            // error pages or those a review rejected.
            let arts = article::Entity::find()
                .filter(article::Column::FetchedAt.gte(since))
                .filter(article::Column::Kind.eq(kind_name(crate::classifier::PageKind::Article)))
                .filter(article::Column::ReviewStatus.ne(status::REJECTED))
                .filter(
                    article::Column::Id.in_subquery(
                        sea_orm::sea_query::Query::select()
                            .column(vector::Column::Owner)
                            .from(vector::Entity)
                            .and_where(vector::Column::Kind.eq(kind::ARTICLE))
                            .and_where(vector::Column::Model.eq(model))
                            .to_owned(),
                    ),
                )
                .order_by_desc(article::Column::FetchedAt)
                .limit(limit)
                .all(&self.db)
                .await?;
            let ids: Vec<i64> = arts.iter().map(|a| a.id).collect();
            let vecs: std::collections::HashMap<i64, Vec<f32>> = vector::Entity::find()
                .filter(vector::Column::Kind.eq(kind::ARTICLE))
                .filter(vector::Column::Model.eq(model))
                .filter(vector::Column::Owner.is_in(ids))
                .all(&self.db)
                .await?
                .into_iter()
                .map(|v| (v.owner, vector_from_bytes(&v.vector)))
                .collect();
            Ok::<_, sea_orm::DbErr>(
                arts.into_iter()
                    .filter_map(|a| vecs.get(&a.id).cloned().map(|v| (a, v)))
                    .collect(),
            )
        })?)
    }

    fn without_vector(&self, model: &str, limit: u64) -> Result<Vec<StoredArticle>> {
        Ok(self.block(
            article::Entity::find()
                .filter(
                    article::Column::Id.not_in_subquery(
                        sea_orm::sea_query::Query::select()
                            .column(vector::Column::Owner)
                            .from(vector::Entity)
                            .and_where(vector::Column::Kind.eq(kind::ARTICLE))
                            .and_where(vector::Column::Model.eq(model))
                            .to_owned(),
                    ),
                )
                .order_by_desc(article::Column::FetchedAt)
                .limit(limit)
                .all(&self.db),
        )?)
    }

    fn save_story(&self, s: &NewStory, sources: &[i64]) -> Result<i64> {
        Ok(self.block(async {
            let now = Utc::now();
            let old = story::Entity::find()
                .filter(story::Column::Key.eq(&s.key))
                .one(&self.db)
                .await?;
            let mut a = match &old {
                Some(m) => story::ActiveModel::from(m.clone()),
                None => story::ActiveModel {
                    key: Set(s.key.clone()),
                    created_at: Set(now),
                    ..Default::default()
                },
            };
            a.title = Set(s.title.clone());
            a.summary = Set(s.summary.clone());
            a.model = Set(s.model.clone());
            a.updated_at = Set(now);
            a.sources = Set(sources.len() as i64);
            a.written_articles = Set(s.articles);
            a.matches = Set(s.matches.join("\n"));
            if old.is_none() {
                a.articles = Set(0);
                a.sites = Set(0);
                a.first_seen = Set(None);
                a.last_seen = Set(None);
                a.velocity = Set(0.0);
                a.cohesion = Set(0.0);
            }
            let m = match old {
                Some(_) => a.update(&self.db).await?,
                None => a.insert(&self.db).await?,
            };
            story_article::Entity::delete_many()
                .filter(story_article::Column::StoryId.eq(m.id))
                .exec(&self.db)
                .await?;
            for (i, id) in sources.iter().enumerate() {
                story_article::ActiveModel {
                    story_id: Set(m.id),
                    article_id: Set(*id),
                    position: Set(i as i64 + 1),
                    ..Default::default()
                }
                .insert(&self.db)
                .await?;
            }
            Ok::<_, sea_orm::DbErr>(m.id)
        })?)
    }

    fn story_by_key(&self, key: &str) -> Result<Option<Story>> {
        Ok(self.block(
            story::Entity::find()
                .filter(story::Column::Key.eq(key))
                .one(&self.db),
        )?)
    }

    fn story_of_articles(&self, ids: &[i64]) -> Result<Option<Story>> {
        Ok(self.block(async {
            let mut n: std::collections::BTreeMap<i64, usize> = Default::default();
            for r in story_article::Entity::find()
                .filter(story_article::Column::ArticleId.is_in(ids.iter().copied()))
                .all(&self.db)
                .await?
            {
                *n.entry(r.story_id).or_default() += 1;
            }
            let Some((id, _)) = n.into_iter().max_by_key(|&(id, c)| (c, id)) else {
                return Ok::<_, sea_orm::DbErr>(None);
            };
            story::Entity::find_by_id(id).one(&self.db).await
        })?)
    }

    fn update_story_metrics(&self, id: i64, members: &[i64], m: &StoryMetrics) -> Result<bool> {
        Ok(self.block(async {
            let Some(st) = story::Entity::find_by_id(id).one(&self.db).await? else {
                return Ok::<_, sea_orm::DbErr>(false);
            };
            let cited: std::collections::BTreeSet<i64> = story_article::Entity::find()
                .filter(story_article::Column::StoryId.eq(id))
                .filter(story_article::Column::Position.gt(0))
                .all(&self.db)
                .await?
                .into_iter()
                .map(|r| r.article_id)
                .collect();
            story_article::Entity::delete_many()
                .filter(story_article::Column::StoryId.eq(id))
                .filter(story_article::Column::Position.eq(0))
                .exec(&self.db)
                .await?;
            for a in members.iter().filter(|a| !cited.contains(a)) {
                story_article::ActiveModel {
                    story_id: Set(id),
                    article_id: Set(*a),
                    position: Set(0),
                    ..Default::default()
                }
                .insert(&self.db)
                .await?;
            }
            let round = |x: f64| (x * 1000.0).round() / 1000.0;
            let changed = st.articles != m.articles
                || st.sites != m.sites
                || round(st.velocity) != round(m.velocity)
                || round(st.cohesion) != round(m.cohesion);
            if !changed {
                return Ok(false);
            }
            let mut a = story::ActiveModel::from(st);
            a.articles = Set(m.articles);
            a.sites = Set(m.sites);
            a.first_seen = Set(m.first_seen);
            a.last_seen = Set(m.last_seen);
            a.velocity = Set(m.velocity);
            a.cohesion = Set(m.cohesion);
            a.update(&self.db).await?;
            story_metric::ActiveModel {
                story_id: Set(id),
                at: Set(Utc::now()),
                articles: Set(m.articles),
                sites: Set(m.sites),
                velocity: Set(m.velocity),
                cohesion: Set(m.cohesion),
                ..Default::default()
            }
            .insert(&self.db)
            .await?;
            Ok(true)
        })?)
    }

    fn set_publisher(&self, article_id: i64, publisher: &str) -> Result<()> {
        self.block(
            article::Entity::update_many()
                .col_expr(
                    article::Column::Publisher,
                    Expr::value(publisher.to_string()),
                )
                .filter(article::Column::Id.eq(article_id))
                .exec(&self.db),
        )?;
        Ok(())
    }

    fn set_article_entities(&self, article_id: i64, entities: &[NamedEntity]) -> Result<()> {
        let prepared = self.prepare_entities(entities)?;
        let mut w = Written::default();
        self.block(async {
            // One commit for the article's links, not one per row.
            let txn = self.db.begin().await?;
            self.write_entities(&txn, article_id, &prepared, &mut w)
                .await?;
            txn.commit().await
        })?;
        self.committed(w);
        Ok(())
    }

    fn article_entities(&self, article_id: i64) -> Result<Vec<(Entity, i64)>> {
        Ok(self.block(async {
            let links = article_entity::Entity::find()
                .filter(article_entity::Column::ArticleId.eq(article_id))
                .all(&self.db)
                .await?;
            let mut out = Vec::new();
            for l in links {
                if let Some(e) = entity::Entity::find_by_id(l.entity_id)
                    .one(&self.db)
                    .await?
                {
                    out.push((e, l.mentions));
                }
            }
            out.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.name.cmp(&b.0.name)));
            Ok::<_, sea_orm::DbErr>(out)
        })?)
    }

    fn related_entities(
        &self,
        id: i64,
        role: Option<&str>,
        limit: usize,
    ) -> Result<Vec<(Entity, i64, f64)>> {
        self.related(id, role, limit)
    }

    fn top_entities(&self, entity_type: Option<&str>, limit: u64) -> Result<Vec<Entity>> {
        let mut q = entity::Entity::find().filter(entity::Column::Articles.gt(0));
        if let Some(t) = entity_type {
            let t = entity_type::parse(t).ok_or_else(|| {
                crate::Error::Config(format!(
                    "unknown entity type {t}; one of PERSON, ORG, LOCATION, MISC"
                ))
            })?;
            q = q.filter(entity::Column::EntityType.eq(t));
        }
        Ok(self.block(
            q.order_by_desc(entity::Column::Articles)
                .order_by_desc(entity::Column::Mentions)
                .order_by_asc(entity::Column::Name)
                .limit(limit)
                .all(&self.db),
        )?)
    }

    fn find_entities(&self, query: &str) -> Result<Vec<Entity>> {
        let (t, name) = match query.split_once(':') {
            Some((t, n)) if entity_type::parse(t).is_some() => (entity_type::parse(t), n),
            _ => (None, query),
        };
        let key = entity_key(name);
        if key.is_empty() {
            return Ok(Vec::new());
        }
        // The key, or an alias: aliases are found by a word of the key in
        // SQL, then compared by key here.
        let word = key
            .split(' ')
            .max_by_key(|w| w.len())
            .unwrap_or(&key)
            .to_string();
        let mut q = entity::Entity::find().filter(
            entity::Column::Key
                .eq(&key)
                .or(entity::Column::Aliases.like(format!("%{word}%"))),
        );
        if let Some(t) = t {
            q = q.filter(entity::Column::EntityType.eq(t));
        }
        let rows = self.block(q.all(&self.db))?;
        Ok(rows
            .into_iter()
            .filter(|e| {
                e.key == key
                    || serde_json::from_str::<Vec<String>>(&e.aliases)
                        .unwrap_or_default()
                        .iter()
                        .any(|a| entity_key(a) == key)
            })
            .collect())
    }

    fn entity_articles(&self, entity_id: i64, limit: u64) -> Result<Vec<i64>> {
        Ok(self
            .block(
                article_entity::Entity::find()
                    .filter(article_entity::Column::EntityId.eq(entity_id))
                    .order_by_desc(article_entity::Column::ArticleId)
                    .limit(limit)
                    .all(&self.db),
            )?
            .into_iter()
            .map(|l| l.article_id)
            .collect())
    }

    fn create_backfill(
        &self,
        site: &str,
        from: chrono::DateTime<Utc>,
        to: chrono::DateTime<Utc>,
        wayback: bool,
    ) -> Result<Backfill> {
        let now = Utc::now();
        Ok(self.block(
            backfill::ActiveModel {
                site: Set(site.to_string()),
                from_date: Set(from),
                to_date: Set(to),
                wayback: Set(wayback),
                status: Set(crate::backfill::status::NEW.into()),
                found: Set(0),
                done: Set(0),
                saved: Set(0),
                skipped: Set(0),
                failed: Set(0),
                queue: Set(String::new()),
                created_at: Set(now),
                updated_at: Set(now),
                ..Default::default()
            }
            .insert(&self.db),
        )?)
    }

    fn update_backfill(&self, job: &Backfill) -> Result<Backfill> {
        let mut a = backfill::ActiveModel::from(job.clone()).reset_all();
        a.updated_at = Set(Utc::now());
        Ok(self.block(a.update(&self.db))?)
    }

    fn backfill(&self, id: i64) -> Result<Option<Backfill>> {
        Ok(self.block(backfill::Entity::find_by_id(id).one(&self.db))?)
    }

    fn backfills(&self, limit: u64) -> Result<Vec<Backfill>> {
        Ok(self.block(
            backfill::Entity::find()
                .order_by_desc(backfill::Column::Id)
                .limit(limit)
                .all(&self.db),
        )?)
    }

    fn story_metrics(&self, id: i64) -> Result<Vec<StoryMetric>> {
        Ok(self.block(
            story_metric::Entity::find()
                .filter(story_metric::Column::StoryId.eq(id))
                .order_by_asc(story_metric::Column::At)
                .all(&self.db),
        )?)
    }

    fn save_topics(&self, topics: &[Topic]) -> Result<()> {
        self.block(async {
            for t in topics.iter().filter(|t| !t.vector.is_empty()) {
                vector::Entity::delete_many()
                    .filter(vector::Column::Kind.eq(kind::TOPIC))
                    .filter(vector::Column::Code.eq(&t.code))
                    .filter(vector::Column::Model.eq(&t.model))
                    .exec(&self.db)
                    .await?;
                let now = stamp();
                vector::ActiveModel {
                    kind: Set(kind::TOPIC.into()),
                    owner: Set(0),
                    code: Set(t.code.clone()),
                    model: Set(t.model.clone()),
                    vector: Set(t.vector.clone()),
                    count: Set(1),
                    tagged: Set(now.clone()),
                    updated: Set(now),
                }
                .insert(&self.db)
                .await?;
            }
            Ok::<_, sea_orm::DbErr>(())
        })?;
        Ok(())
    }

    fn topics(&self) -> Result<Vec<Topic>> {
        // The vocabulary is built in; its vectors are stored, one per
        // model.
        let mut vecs: std::collections::HashMap<String, Vec<(String, Vec<u8>)>> =
            Default::default();
        for v in self.block(
            vector::Entity::find()
                .filter(vector::Column::Kind.eq(kind::TOPIC))
                .all(&self.db),
        )? {
            vecs.entry(v.code).or_default().push((v.model, v.vector));
        }
        let mut out = Vec::new();
        for t in crate::topics::vocabulary() {
            match vecs.remove(&t.code) {
                Some(vs) => {
                    for (model, vector) in vs {
                        out.push(Topic {
                            model,
                            vector,
                            ..t.clone()
                        });
                    }
                }
                None => out.push(t),
            }
        }
        Ok(out)
    }

    fn set_article_topics(
        &self,
        article_id: i64,
        topics: &[(String, f64)],
        source: &str,
    ) -> Result<()> {
        self.block(set_tags(
            &self.db,
            kind::ARTICLE,
            article_id,
            topics,
            source,
        ))?;
        Ok(())
    }

    fn article_topics(&self, article_id: i64) -> Result<Vec<ArticleTopic>> {
        Ok(self
            .block(tags(&self.db, kind::ARTICLE, article_id))?
            .into_iter()
            .map(|t| ArticleTopic {
                article_id: t.owner,
                code: t.code,
                score: t.score,
                rank: t.rank,
                source: t.model,
            })
            .collect())
    }

    fn topic_counts(&self, limit: u64) -> Result<Vec<(String, u64)>> {
        #[derive(sea_orm::FromQueryResult)]
        struct Count {
            code: String,
            n: i64,
        }
        let mut q = tag::Entity::find()
            .select_only()
            .column(tag::Column::Code)
            .column_as(tag::Column::Owner.count(), "n")
            .filter(tag::Column::Kind.eq(kind::ARTICLE))
            .filter(tag::Column::Code.ne(""))
            .group_by(tag::Column::Code)
            .order_by_desc(Expr::cust("n"));
        if limit > 0 {
            q = q.limit(limit);
        }
        Ok(self
            .block(q.into_model::<Count>().all(&self.db))?
            .into_iter()
            .map(|c| (c.code, Ord::max(c.n, 0) as u64))
            .collect())
    }

    fn set_story_topics(&self, story_id: i64, topics: &[(String, f64)]) -> Result<()> {
        self.block(set_tags(&self.db, kind::STORY, story_id, topics, ""))?;
        Ok(())
    }

    fn story_topics(&self, story_id: i64) -> Result<Vec<StoryTopic>> {
        Ok(self
            .block(tags(&self.db, kind::STORY, story_id))?
            .into_iter()
            .map(|t| StoryTopic {
                story_id: t.owner,
                code: t.code,
                score: t.score,
            })
            .collect())
    }

    fn untagged(&self, model: &str, limit: u64) -> Result<Vec<(StoredArticle, Vec<f32>)>> {
        Ok(self.block(async {
            // Articles with a vector and no topics from a model yet.
            let vecs = vector::Entity::find()
                .filter(vector::Column::Kind.eq(kind::ARTICLE))
                .filter(vector::Column::Model.eq(model))
                .filter(
                    vector::Column::Owner.not_in_subquery(
                        sea_orm::sea_query::Query::select()
                            .column(tag::Column::Owner)
                            .from(tag::Entity)
                            .and_where(tag::Column::Kind.eq(kind::ARTICLE))
                            .and_where(tag::Column::Model.ne("lexical"))
                            .to_owned(),
                    ),
                )
                .order_by_desc(vector::Column::Owner)
                .limit(limit)
                .all(&self.db)
                .await?;
            let mut out = Vec::new();
            for v in vecs {
                if let Some(a) = article::Entity::find_by_id(v.owner).one(&self.db).await? {
                    out.push((a, vector_from_bytes(&v.vector)));
                }
            }
            Ok::<_, sea_orm::DbErr>(out)
        })?)
    }

    fn stories(&self, limit: u64) -> Result<Vec<Story>> {
        Ok(self.block(
            story::Entity::find()
                .order_by_desc(story::Column::UpdatedAt)
                .limit(limit)
                .all(&self.db),
        )?)
    }

    fn story(&self, id: i64) -> Result<Option<(Story, Vec<StoredArticle>)>> {
        Ok(self.block(async {
            let Some(s) = story::Entity::find_by_id(id).one(&self.db).await? else {
                return Ok::<_, sea_orm::DbErr>(None);
            };
            let links = story_article::Entity::find()
                .filter(story_article::Column::StoryId.eq(id))
                .filter(story_article::Column::Position.gt(0))
                .order_by_asc(story_article::Column::Position)
                .all(&self.db)
                .await?;
            let mut arts = Vec::new();
            for l in links {
                if let Some(a) = article::Entity::find_by_id(l.article_id)
                    .one(&self.db)
                    .await?
                {
                    arts.push(a);
                }
            }
            Ok(Some((s, arts)))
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
                .all(&self.reader),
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

    /// A parsed article at `url`, for other modules' tests.
    pub(super) fn parsed_for_tests(url: &str) -> Article {
        parsed(url, HTML)
    }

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
    fn a_name_under_two_types_joins_the_main_one() {
        let s = SqliteStore::memory().unwrap();
        let e = |t: &str, name: &str| NamedEntity {
            entity_type: t.into(),
            name: name.into(),
            mentions: 1,
            ..Default::default()
        };
        for i in 0..3 {
            let id = s
                .save(&parsed(
                    &format!("https://example.com/2024/01/02/a{i}.html"),
                    HTML,
                ))
                .unwrap();
            s.set_article_entities(id, &[e("ORG", "Acme Widgets")])
                .unwrap();
        }
        let id = s
            .save(&parsed("https://example.com/2024/01/02/b.html", HTML))
            .unwrap();
        s.set_article_entities(id, &[e("PERSON", "Acme Widgets")])
            .unwrap();
        // Settled in three articles, the ORG takes the PERSON name at once.
        assert_eq!(s.retype_entities().unwrap(), 0);
        let got = s.article_entities(id).unwrap();
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].0.entity_type, "ORG");
        assert_eq!(got[0].0.articles, 4);
        assert_eq!(s.retype_entities().unwrap(), 0);
    }

    #[test]
    fn people_stored_as_misc_are_typed_again() {
        let s = SqliteStore::memory().unwrap();
        let e = |t: &str, name: &str| NamedEntity {
            entity_type: t.into(),
            name: name.into(),
            mentions: 1,
            ..Default::default()
        };
        let a = s
            .save(&parsed("https://example.com/2024/01/02/a.html", HTML))
            .unwrap();
        s.set_article_entities(
            a,
            &[
                e("MISC", "Russell Nichols"),
                e("MISC", "Grand Rapids"),
                e("MISC", "Line Dancing"),
            ],
        )
        .unwrap();
        assert_eq!(s.repair_misc_people(100).unwrap(), 1);
        let got = s.article_entities(a).unwrap();
        let t = |n: &str| {
            got.iter()
                .find(|x| x.0.name == n)
                .map(|x| x.0.entity_type.clone())
        };
        assert_eq!(t("Russell Nichols").as_deref(), Some("PERSON"));
        // A place and a pair of ordinary words stay as they were.
        assert_ne!(t("Grand Rapids").as_deref(), Some("PERSON"));
        assert_eq!(t("Line Dancing").as_deref(), Some("MISC"));
        assert_eq!(s.repair_misc_people(100).unwrap(), 0);
    }

    #[test]
    fn a_file_is_read_beside_its_writer() {
        let dir = std::env::temp_dir().join(format!("rnews-readers-{}", std::process::id()));
        let s = SqliteStore::open(dir.join("a.db")).unwrap();
        let url = "https://example.com/2024/01/02/storm.html";
        assert!(s.known_urls(&[url]).unwrap().is_empty());
        let id = s.save(&parsed(url, HTML)).unwrap();
        // Read on the read-only connections once the write commits.
        assert!(s.known_urls(&[url]).unwrap().contains(url));
        assert_eq!(s.get_by_url(url).unwrap().map(|a| a.id), Some(id));
        // They cannot write.
        assert!(
            s.block(s.reader.execute_unprepared("DELETE FROM articles"))
                .is_err()
        );
        assert_eq!(s.get_by_url(url).unwrap().map(|a| a.id), Some(id));
        drop(s);
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn a_settled_name_of_another_type_is_not_stored_twice() {
        let s = SqliteStore::memory().unwrap();
        let e = |t: &str, name: &str| NamedEntity {
            entity_type: t.into(),
            name: name.into(),
            mentions: 1,
            ..Default::default()
        };
        for i in 0..crate::resolve::SETTLED {
            let a = s
                .save(&parsed(
                    &format!("https://example.com/2024/01/02/o{i}.html"),
                    HTML,
                ))
                .unwrap();
            s.set_article_entities(a, &[e("ORG", "USA Today")]).unwrap();
        }
        let a = s
            .save(&parsed("https://example.com/2024/01/02/byline.html", HTML))
            .unwrap();
        s.set_article_entities(a, &[e("PERSON", "USA TODAY")])
            .unwrap();
        assert_eq!(
            s.raw_count("SELECT count(*) FROM entities WHERE key = 'usa today'"),
            1
        );
        assert_eq!(
            s.raw_count("SELECT articles FROM entities WHERE key = 'usa today'"),
            crate::resolve::SETTLED + 1
        );
        // Below the bar a new name keeps its own type.
        let b = s
            .save(&parsed("https://example.com/2024/01/02/n.html", HTML))
            .unwrap();
        s.set_article_entities(b, &[e("ORG", "Lake Tahoe")])
            .unwrap();
        s.set_article_entities(a, &[e("LOCATION", "Lake Tahoe")])
            .unwrap();
        assert_eq!(
            s.raw_count("SELECT count(*) FROM entities WHERE key = 'lake tahoe'"),
            2
        );
    }

    #[test]
    fn lone_words_are_people_only_when_they_name_one() {
        let s = SqliteStore::memory().unwrap();
        let e = |t: &str, name: &str| NamedEntity {
            entity_type: t.into(),
            name: name.into(),
            mentions: 1,
            ..Default::default()
        };
        let a = s
            .save(&parsed("https://example.com/2024/01/02/a.html", HTML))
            .unwrap();
        s.set_article_entities(
            a,
            &[e("PERSON", "Robert Garcia"), e("PERSON", "Andy Garcia")],
        )
        .unwrap();
        let b = s
            .save(&parsed("https://example.com/2024/01/02/b.html", HTML))
            .unwrap();
        // A word that is no name, and a surname two people have.
        s.set_article_entities(b, &[e("PERSON", "Report"), e("PERSON", "Garcia")])
            .unwrap();
        assert!(s.article_entities(b).unwrap().is_empty());
        // A name no list knows and no one else has stays a person.
        s.set_article_entities(b, &[e("PERSON", "Lula")]).unwrap();
        assert_eq!(s.article_entities(b).unwrap()[0].0.name, "Lula");
        // Beside its full name the surname is that person.
        s.set_article_entities(b, &[e("PERSON", "Robert Garcia"), e("PERSON", "Garcia")])
            .unwrap();
        let got = s.article_entities(b).unwrap();
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].0.name, "Robert Garcia");
        assert_eq!(
            s.raw_count("SELECT count(*) FROM entities WHERE key = 'garcia'"),
            0
        );
    }

    #[test]
    fn stored_one_word_people_are_repaired() {
        let s = SqliteStore::memory().unwrap();
        let row = |t: &str, key: &str, name: &str| {
            format!(
                "INSERT INTO entities (type, key, name, title, description, aliases, meta, \
                 articles, mentions, first, last) VALUES ('{t}', '{key}', '{name}', '', '', \
                 '[]', '{{}}', 1, 1, '', '');"
            )
        };
        s.raw(
            &[
                row("PERSON", "barack obama", "Barack Obama"),
                row("PERSON", "obama", "Obama"),
                row("PERSON", "report", "Report"),
                row("PERSON", "james taylor", "James Taylor"),
                row("PERSON", "taylor", "Taylor"),
                row("PERSON", "lula", "Lula"),
                row("PERSON", "store", "Store"),
                row("MISC", "store", "Store"),
                row("PERSON", "robert garcia", "Robert Garcia"),
                row("PERSON", "andy garcia", "Andy Garcia"),
                row("PERSON", "garcia", "Garcia"),
                row("PERSON", "clinton", "Clinton"),
                row("PERSON", "bill clinton", "Bill Clinton"),
            ]
            .concat(),
        );
        // Checked by an agent: left alone.
        s.raw("UPDATE entities SET meta = '{\"checked\":true}' WHERE key = 'clinton';");
        assert_eq!(s.repair_lone_people(100).unwrap(), 3);
        let n = |sql: &str| s.raw_count(sql);
        assert_eq!(n("SELECT count(*) FROM entities WHERE key = 'obama'"), 0);
        assert_eq!(
            n("SELECT count(*) FROM entities WHERE key = 'report' AND type = 'MISC'"),
            1
        );
        assert_eq!(n("SELECT count(*) FROM entities WHERE key = 'store'"), 1);
        // A given name may be someone else; a name no list knows stays.
        assert_eq!(n("SELECT count(*) FROM entities WHERE key = 'taylor'"), 1);
        assert_eq!(
            n("SELECT count(*) FROM entities WHERE key = 'lula' AND type = 'PERSON'"),
            1
        );
        assert_eq!(n("SELECT count(*) FROM entities WHERE key = 'clinton'"), 1);
        // Two Garcias: the lone one cannot be told apart, and stays.
        assert_eq!(n("SELECT count(*) FROM entities WHERE key = 'garcia'"), 1);
        assert_eq!(s.repair_lone_people(100).unwrap(), 0);
    }

    #[test]
    fn named_entities_have_their_own_tables() {
        let s = SqliteStore::memory().unwrap();
        let id = s
            .save(&parsed("https://example.com/2024/01/02/storm.html", HTML))
            .unwrap();
        let e = |t: &str, name: &str, mentions: i64| NamedEntity {
            entity_type: t.into(),
            name: name.into(),
            mentions,
            ..Default::default()
        };
        s.set_article_entities(
            id,
            &[
                e("LOCATION", "U.S.", 2),
                e("place", "US", 1),
                e("LOCATION", "Paris", 1),
                e("PERSON", "But Jane Doe's", 1),
                e("PERSON", "NIL", 1),
                e("PERSON", "someone", 1),
                e("MISC", "Olympics", 1),
                e("event", "World Cup", 1),
            ],
        )
        .unwrap();
        let got = s.article_entities(id).unwrap();
        let names: Vec<(&str, &str, i64)> = got
            .iter()
            .map(|(e, n)| (e.entity_type.as_str(), e.name.as_str(), *n))
            .collect();
        // "U.S." and "US" are one entity named 3 times; names are cleaned;
        // placeholders, lower-case names and lone MISC words are dropped.
        assert_eq!(
            names,
            vec![
                ("LOCATION", "U.S.", 3),
                ("PERSON", "Jane Doe", 1),
                ("LOCATION", "Paris", 1),
                ("EVENT", "World Cup", 1)
            ],
        );
        let us = &got[0].0;
        assert_eq!((us.key.as_str(), us.articles, us.mentions), ("us", 1, 3));
        assert!(
            us.first_seen.ends_with('Z') && us.first_seen.len() == 20,
            "{}",
            us.first_seen
        );
        // Users find articles by the entities they name.
        let by = |q: &str| {
            s.search(&Query {
                entity: Some(q.into()),
                ..Default::default()
            })
            .unwrap()
            .len()
        };
        assert_eq!(by("paris"), 1);
        assert_eq!(by("US"), 1);
        assert_eq!(by("person:jane doe"), 1);
        assert_eq!(by("LOCATION:Jane Doe"), 0);
        assert_eq!(by("London"), 0);
        // Seen again with more about it: aliases, title and meta are added
        // (to the country and population the built-in lists gave it),
        // and aliases find it, compared by key.
        let mut p = e("LOCATION", "Paris", 2);
        p.aliases = vec!["Ville-Lumière".into(), "paris".into()];
        p.title = "Capital of France".into();
        p.meta = json!({"wikidata": "Q90"});
        s.set_article_entities(id, &[p]).unwrap();
        let got = s.article_entities(id).unwrap();
        assert_eq!(got.len(), 1, "replaced");
        let city = &got[0].0;
        assert_eq!(
            city.aliases, r#"["Ville-Lumière"]"#,
            "the name itself is no alias"
        );
        assert_eq!(
            (city.title.as_str(), city.meta.as_str()),
            (
                "Capital of France",
                r#"{"country":"FR","population":2138551,"geonames":"2988507","wikidata":"Q90"}"#
            )
        );
        assert_eq!(by("ville lumière"), 1);
        assert_eq!(entity_json(city)["type"], "LOCATION");
        // The others lost their article.
        assert!(s.top_entities(Some("person"), 10).unwrap().is_empty());
        assert_eq!(s.entity_articles(city.id, 10).unwrap(), vec![id]);
        assert!(s.delete(id).unwrap());
        assert!(s.top_entities(None, 10).unwrap().is_empty());
        assert_eq!(entity_key("  Jean-Luc   PICARD "), "jean luc picard");
        assert_eq!(entity_key("U.S."), "us");
    }

    #[test]
    fn stories_and_vectors_have_their_own_tables() {
        let s = SqliteStore::memory().unwrap();
        let a = s
            .save(&parsed("https://example.com/2024/01/02/storm.html", HTML))
            .unwrap();
        let b = s
            .save(&parsed(
                "https://other.org/2024/01/02/storm-hits.html",
                HTML,
            ))
            .unwrap();
        let m = "nomic-embed-text";
        assert_eq!(s.without_vector(m, 10).unwrap().len(), 2);
        s.save_vector(a, m, &[0.5, -1.0, 2.0]).unwrap();
        s.save_vector(a, m, &[1.0, 0.0, 0.0]).unwrap();
        let left = s.without_vector(m, 10).unwrap();
        assert_eq!(left.iter().map(|x| x.id).collect::<Vec<_>>(), vec![b]);
        let since = Utc::now() - chrono::Duration::days(1);
        let got = s.vectors_since(since, m, 10).unwrap();
        assert_eq!(got.len(), 1);
        assert_eq!((got[0].0.id, got[0].1.clone()), (a, vec![1.0, 0.0, 0.0]));
        assert!(
            s.vectors_since(since, "other-model", 10)
                .unwrap()
                .is_empty()
        );

        let story = NewStory {
            key: a.to_string(),
            title: "Storm hits the coast".into(),
            summary: "A storm hit the coast [1][2].".into(),
            model: "qwen3:4b".into(),
            articles: 2,
            ..Default::default()
        };
        let id = s.save_story(&story, &[a, b]).unwrap();
        let again = NewStory {
            summary: "Updated [1].".into(),
            ..story.clone()
        };
        assert_eq!(s.save_story(&again, &[b]).unwrap(), id, "same key updates");
        let (st, sources) = s.story(id).unwrap().unwrap();
        assert_eq!((st.summary.as_str(), st.sources), ("Updated [1].", 1));
        assert_eq!(sources.iter().map(|x| x.id).collect::<Vec<_>>(), vec![b]);
        assert_eq!(s.stories(10).unwrap().len(), 1);
        // Metrics follow the group; a row of history each time they change.
        let m = StoryMetrics {
            articles: 3,
            sites: 2,
            velocity: 0.5,
            cohesion: 0.9,
            ..Default::default()
        };
        assert!(s.update_story_metrics(id, &[a, b], &m).unwrap());
        assert!(
            !s.update_story_metrics(id, &[a, b], &m).unwrap(),
            "unchanged"
        );
        let grown = StoryMetrics {
            articles: 4,
            ..m.clone()
        };
        assert!(s.update_story_metrics(id, &[a, b], &grown).unwrap());
        let hist = s.story_metrics(id).unwrap();
        assert_eq!(
            hist.iter().map(|h| h.articles).collect::<Vec<_>>(),
            vec![3, 4]
        );
        let st = s.story_by_key(&a.to_string()).unwrap().unwrap();
        assert_eq!((st.articles, st.sites, st.sources), (4, 2, 1));
        // The uncited member is in the group, not among the cited sources.
        assert_eq!(s.story(id).unwrap().unwrap().1.len(), 1);
        assert_eq!(
            s.get(a).unwrap().unwrap().title,
            s.get(b).unwrap().unwrap().title
        );
    }

    #[test]
    fn a_batch_of_rows_is_stored_in_one_go() {
        let s = SqliteStore::memory().unwrap();
        let old = parsed("https://example.com/a/1.html", HTML);
        let old_id = s.save_row(&old).unwrap();
        let new = parsed("https://example.com/a/2.html", HTML);
        let ids = s.save_rows(&[&old, &new]);
        assert_eq!(ids.len(), 2);
        assert_eq!(
            *ids[0].as_ref().unwrap(),
            old_id,
            "the stored one is updated"
        );
        let new_id = *ids[1].as_ref().unwrap();
        assert_ne!(new_id, old_id);
        assert_eq!(
            s.get(new_id).unwrap().unwrap().url,
            "https://example.com/a/2.html"
        );
        assert!(s.save_rows(&[]).is_empty());
    }

    #[test]
    fn articles_past_their_time_to_live_are_deleted() {
        let s = SqliteStore::memory().unwrap();
        let old = s
            .save(&parsed("https://example.com/a/1.html", HTML))
            .unwrap();
        let b = parsed("https://example.com/a/2.html", HTML);
        let kept = s.save(&b).unwrap();
        s.review(&Feedback {
            url: b.url.clone(),
            source: "agent:test".into(),
            is_article: Some(true),
            ..Default::default()
        })
        .unwrap();
        let future = Utc::now() + chrono::Duration::days(1);
        assert_eq!(
            s.expire_articles(Utc::now() - chrono::Duration::days(1), 100)
                .unwrap(),
            0
        );
        assert_eq!(s.expire_articles(future, 100).unwrap(), 1);
        assert!(s.get(old).unwrap().is_none());
        assert!(s.get(kept).unwrap().is_some(), "reviewed articles stay");
    }

    /// Stores an article whose entities are the given (type, name, role).
    fn with_names(s: &SqliteStore, n: usize, names: &[(&str, &str, &str)]) -> i64 {
        let mut a = parsed(&format!("https://example.com/2024/01/02/r{n}.html"), HTML);
        a.title = format!("Report {n}");
        let id = s.save(&a).unwrap();
        let given: Vec<NamedEntity> = names
            .iter()
            .map(|(t, name, role)| NamedEntity {
                entity_type: t.to_string(),
                name: name.to_string(),
                role: role.to_string(),
                mentions: 1,
                ..Default::default()
            })
            .collect();
        s.set_article_entities(id, &given).unwrap();
        id
    }

    /// The entity an article names by a match key.
    fn entity_of(s: &SqliteStore, article: i64, name: &str) -> i64 {
        s.article_entities(article)
            .unwrap()
            .into_iter()
            .find(|(e, _)| {
                crate::resolve::match_key(&e.entity_type, &e.name) == name
                    || serde_json::from_str::<Vec<String>>(&e.aliases)
                        .unwrap_or_default()
                        .iter()
                        .any(|a| crate::resolve::match_key(&e.entity_type, a) == name)
            })
            .unwrap_or_else(|| panic!("{name} in article {article}"))
            .0
            .id
    }

    #[test]
    fn names_resolve_to_one_entity_each() {
        let s = SqliteStore::memory().unwrap();
        // A full name and its surname in one article: one person, linked
        // again by the surname with a title.
        let a = with_names(
            &s,
            1,
            &[("PERSON", "Joe Biden", ""), ("PERSON", "Biden", "")],
        );
        assert_eq!(s.article_entities(a).unwrap().len(), 1);
        let biden = entity_of(&s, a, "joe biden");
        let b = with_names(&s, 2, &[("PERSON", "President Biden", "")]);
        assert_eq!(entity_of(&s, b, "biden"), biden);
        // Accents fold.
        let c = with_names(&s, 3, &[("PERSON", "Emmanuel Macron", "")]);
        let d = with_names(&s, 4, &[("PERSON", "Emmanuel Macrón", "")]);
        assert_eq!(
            entity_of(&s, c, "emmanuel macron"),
            entity_of(&s, d, "emmanuel macron")
        );
        // A place and a person sharing a word stay apart.
        let e = with_names(
            &s,
            5,
            &[
                ("LOCATION", "Washington", ""),
                ("PERSON", "George Washington", ""),
            ],
        );
        assert_eq!(s.article_entities(e).unwrap().len(), 2);
        // An acronym written with its full name joins it, and is then
        // linked alone.
        let f = with_names(
            &s,
            6,
            &[("ORG", "World Health Organization", ""), ("ORG", "WHO", "")],
        );
        assert_eq!(s.article_entities(f).unwrap().len(), 1);
        let who = entity_of(&s, f, "world health organization");
        let g = with_names(&s, 7, &[("ORG", "WHO", "")]);
        assert_eq!(entity_of(&s, g, "who"), who);
    }

    #[test]
    fn rules_are_stored_once_and_promoted() {
        let s = SqliteStore::memory().unwrap();
        for d in ["a", "b", "c"] {
            s.put_rule(
                &format!("site:{d}.example"),
                "body",
                "css",
                ".entry-content",
                0.9,
                10,
            )
            .unwrap();
        }
        // The same again: a new score, not a second copy.
        let id = s
            .put_rule("site:a.example", "body", "css", ".entry-content", 0.95, 12)
            .unwrap();
        let all = s.rules(&[]).unwrap();
        assert_eq!(all.len(), 3);
        assert_eq!(all.iter().find(|r| r.id == id).unwrap().version, 2);
        let family = ["a", "b", "c"]
            .iter()
            .map(|d| (format!("{d}.example"), "wordpress".to_string()))
            .collect();
        s.apply_rule_changes(&crate::rules::promotions(&all, &family))
            .unwrap();
        let all = s.rules(&[]).unwrap();
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].scope, "cms:wordpress");
        assert_eq!(all[0].pages, 32);
    }

    #[test]
    fn a_platforms_rule_is_learned_from_its_sites_and_used_on_a_new_one() {
        use crate::feedback::{ArticleOutcome, Profiles};
        let s = SqliteStore::memory().unwrap();
        let p = Profiles::default();
        let outcome = |site: &str, i: usize| ArticleOutcome {
            url: format!("https://{site}/2026/12/17/story-{i}/"),
            valid: true,
            text_len: 2000,
            body_signature: Some("div.entry-content".into()),
            meta_image_won: None,
            family: Some("wordpress"),
        };
        for site in ["a.example", "b.example", "c.example"] {
            for i in 0..12 {
                p.record_article(&outcome(site, i));
            }
        }
        // A new WordPress site: one page seen, nothing learned of its own.
        p.record_article(&outcome("d.example", 0));
        assert_eq!(p.selector("d.example", "body"), None);
        for (site, field, pattern, score, pages) in p.learned_rules() {
            s.put_rule(
                &crate::rules::site_scope(&site),
                &field,
                "css",
                &pattern,
                score,
                pages,
            )
            .unwrap();
        }
        let all = s.rules(&[]).unwrap();
        assert_eq!(all.len(), 3);
        s.apply_rule_changes(&crate::rules::promotions(&all, &p.families()))
            .unwrap();
        let all = s.rules(&[]).unwrap();
        assert_eq!(all.len(), 1);
        p.set_rules(all);
        assert_eq!(
            p.selector("d.example", "body").as_deref(),
            Some("div.entry-content")
        );
        // Not a WordPress site: no rule.
        assert_eq!(p.selector("e.example", "body"), None);
    }

    #[test]
    fn related_entities_are_scored_above_chance() {
        let s = SqliteStore::memory().unwrap();
        // A publisher named by every article, a pair named together, and a
        // writer covering one of them.
        for i in 0..6 {
            let mut names = vec![("ORG", "Daily Example", "publisher")];
            if i < 3 {
                names.push(("PERSON", "Ada Lovelace", ""));
                names.push(("ORG", "Analytical Engine Society", ""));
                names.push(("PERSON", "Charles Babbage", "author"));
            } else {
                names.push(("LOCATION", "Somewhere", ""));
            }
            with_names(&s, 100 + i, &names);
        }
        let ada = s
            .top_entities(Some("PERSON"), 10)
            .unwrap()
            .into_iter()
            .find(|e| e.name == "Ada Lovelace")
            .unwrap()
            .id;
        let rel = s.related_entities(ada, None, 10).unwrap();
        let names: Vec<&str> = rel.iter().map(|r| r.0.name.as_str()).collect();
        assert!(names.contains(&"Analytical Engine Society"), "{names:?}");
        // Named by every article: no more with Ada than without.
        assert!(!names.contains(&"Daily Example"), "{names:?}");
        let writers = s.related_entities(ada, Some("author"), 10).unwrap();
        assert_eq!(writers.len(), 1);
        assert_eq!(writers[0].0.name, "Charles Babbage");
    }

    #[test]
    fn profiles_fill_entities_once() {
        let s = SqliteStore::memory().unwrap();
        for i in 0..3 {
            with_names(&s, 200 + i, &[("PERSON", "Ada Lovelace", "")]);
        }
        with_names(&s, 210, &[("PERSON", "Ada King", "")]);
        let todo = s.entities_without_profile(2, 10).unwrap();
        assert_eq!(todo.len(), 1);
        let ada = todo[0].id;
        let p = crate::profiles::Profile {
            wikidata: "Q7259".into(),
            label: "Ada Lovelace".into(),
            description: "English mathematician".into(),
            aliases: vec!["Augusta Ada King".into()],
            image: "https://commons.wikimedia.org/wiki/Special:FilePath/Ada.jpg".into(),
        };
        assert!(s.set_profile(ada, Some(&p)).unwrap());
        let e = s
            .top_entities(Some("PERSON"), 10)
            .unwrap()
            .into_iter()
            .find(|e| e.id == ada)
            .unwrap();
        assert_eq!(e.description, "English mathematician");
        assert!(e.aliases.contains("Augusta Ada King"));
        let meta: Value = serde_json::from_str(&e.meta).unwrap();
        assert_eq!(meta["wikidata"], "Q7259");
        assert_eq!(meta["profile"]["image"], p.image);
        assert!(s.entities_without_profile(2, 10).unwrap().is_empty());
        // The same item for another entity: not given twice.
        let other = s
            .top_entities(Some("PERSON"), 10)
            .unwrap()
            .into_iter()
            .find(|e| e.name == "Ada King")
            .unwrap()
            .id;
        assert!(!s.set_profile(other, Some(&p)).unwrap());
        // Nothing found: not looked up again for a week.
        assert!(!s.set_profile(other, None).unwrap());
        assert!(s.entities_without_profile(1, 10).unwrap().is_empty());
    }

    #[test]
    fn a_sites_writers_are_its_roster() {
        let s = SqliteStore::memory().unwrap();
        s.roster_add("a.example", 7, "Jane Doe", "").unwrap();
        s.roster_add(
            "a.example",
            7,
            "Jane Doe",
            "https://a.example/author/jane-doe/",
        )
        .unwrap();
        s.roster_add("a.example", 8, "John Roe", "").unwrap();
        // Saving an article's authors adds them to its site's roster.
        with_names(&s, 1, &[("PERSON", "Mary Major", "author")]);
        with_names(&s, 2, &[("PERSON", "Mary Major", "author")]);
        let w = s.roster("example.com").unwrap();
        assert_eq!((w[0].1.as_str(), w[0].2), ("Mary Major", 2));
        let r = s.roster("a.example").unwrap();
        assert_eq!(
            r[0],
            (
                7,
                "Jane Doe".into(),
                2,
                "https://a.example/author/jane-doe/".into()
            )
        );
        assert_eq!(r.len(), 2);
        assert!(s.roster("b.example").unwrap().is_empty());
    }

    #[test]
    fn a_name_seen_before_is_linked_from_the_cache() {
        let s = SqliteStore::memory().unwrap();
        let a = with_names(&s, 1, &[("PERSON", "Ada Lovelace", "")]);
        let ada = entity_of(&s, a, "ada lovelace");
        assert_eq!(s.links.len(), 1);
        // Again and again: the same entity, its counts kept.
        for i in 2..6 {
            let b = with_names(&s, i, &[("PERSON", "Ada Lovelace", "")]);
            assert_eq!(entity_of(&s, b, "ada lovelace"), ada);
        }
        let e = s.article_entities(a).unwrap().into_iter().next().unwrap().0;
        assert_eq!(e.articles, 5);
    }

    #[test]
    fn a_surname_alone_is_the_one_person_with_it() {
        // Shared cases 13-15 with the Go port.
        let s = SqliteStore::memory().unwrap();
        let a = with_names(
            &s,
            13,
            &[
                ("PERSON", "Donald Trump", ""),
                ("LOCATION", "Washington", ""),
            ],
        );
        let trump = entity_of(&s, a, "donald trump");
        let b = with_names(&s, 14, &[("MISC", "Trump", ""), ("LOCATION", "Moscow", "")]);
        assert_eq!(entity_of(&s, b, "trump"), trump);
        let c = with_names(&s, 15, &[("PERSON", "Trump", "")]);
        assert_eq!(entity_of(&s, c, "trump"), trump);
        let strays = s
            .top_entities(None, 100)
            .unwrap()
            .into_iter()
            .filter(|e| e.name == "Trump")
            .count();
        assert_eq!(strays, 0);
    }

    #[test]
    fn a_shared_surname_goes_to_the_one_named_with_the_same_company() {
        let s = SqliteStore::memory().unwrap();
        let a = with_names(
            &s,
            1,
            &[("PERSON", "Anna Smith", ""), ("ORG", "Arsenal", "")],
        );
        let b = with_names(
            &s,
            2,
            &[("PERSON", "John Smith", ""), ("ORG", "Senate", "")],
        );
        let anna = entity_of(&s, a, "anna smith");
        let john = entity_of(&s, b, "john smith");
        assert_ne!(anna, john);
        let c = with_names(&s, 3, &[("PERSON", "Smith", ""), ("ORG", "Arsenal", "")]);
        assert_eq!(entity_of(&s, c, "smith"), anna);
        let d = with_names(&s, 4, &[("PERSON", "Smith", ""), ("ORG", "Senate", "")]);
        assert_eq!(entity_of(&s, d, "smith"), john);
        // Alone, it could be either: neither, and no third person
        // "Smith" beside them.
        let e = with_names(&s, 5, &[("PERSON", "Smith", "")]);
        assert!(s.article_entities(e).unwrap().is_empty());
        assert_eq!(
            s.raw_count("SELECT count(*) FROM entities WHERE key = 'smith'"),
            0
        );
    }

    #[test]
    fn a_shared_surname_is_not_a_place_of_the_same_name() {
        let s = SqliteStore::memory().unwrap();
        for i in 0..crate::resolve::SETTLED as usize {
            with_names(&s, 10 + i, &[("LOCATION", "Smith", "")]);
        }
        let a = with_names(
            &s,
            1,
            &[("PERSON", "Anna Smith", ""), ("ORG", "Arsenal", "")],
        );
        with_names(
            &s,
            2,
            &[("PERSON", "John Smith", ""), ("ORG", "Senate", "")],
        );
        let anna = entity_of(&s, a, "anna smith");
        // Two people have the surname: the context picks one, not the place.
        let c = with_names(&s, 3, &[("PERSON", "Smith", ""), ("ORG", "Arsenal", "")]);
        assert_eq!(entity_of(&s, c, "smith"), anna);
    }

    #[test]
    fn bylines_and_publishers_are_entities_with_a_role() {
        let s = SqliteStore::memory().unwrap();
        let a = with_names(
            &s,
            1,
            &[
                ("PERSON", "Jane Doe", "author"),
                ("ORG", "Associated Press", "author"),
                ("ORG", "Example News", "publisher"),
                ("PERSON", "Jane Doe", ""),
            ],
        );
        let links = s.article_entities(a).unwrap();
        assert_eq!(links.len(), 3, "one row per entity: {links:?}");
        let roles: std::collections::BTreeMap<String, String> = s
            .raw_rows(&format!("SELECT e.name, m.role FROM mentions m JOIN entities e ON e.id = m.entity WHERE m.article = {a}"));
        assert_eq!(roles["Jane Doe"], "author");
        assert_eq!(roles["Associated Press"], "author");
        assert_eq!(roles["Example News"], "publisher");
        let jane = links.iter().find(|(e, _)| e.name == "Jane Doe").unwrap();
        assert_eq!(jane.1, 2, "the byline and the text mention");
    }

    #[test]
    fn the_quality_report_measures_the_store() {
        let s = SqliteStore::memory().unwrap();
        let empty = s.quality().unwrap();
        assert_eq!(empty["articles"]["count"], 0.0);
        let a = parsed("https://example.com/politics/2024/01/02/storm.html", HTML);
        let id = s.save(&a).unwrap();
        let mut b = parsed("https://example.com/sport/2024/01/03/match.html", HTML);
        b.text = "Accept cookies to continue.".into();
        s.save(&b).unwrap();
        s.set_article_entities(
            id,
            &[NamedEntity {
                entity_type: "LOCATION".into(),
                name: "Northern Coast".into(),
                mentions: 1,
                ..Default::default()
            }],
        )
        .unwrap();
        let r = s.quality().unwrap();
        assert_eq!(r["articles"]["count"], 2.0, "{r}");
        assert_eq!(r["articles"]["boilerplate"]["value"], 0.5, "{r}");
        assert_eq!(r["articles"]["short_text"]["value"], 1.0, "{r}");
        // The name is not in the article: extracted wrongly.
        assert_eq!(r["entities"]["count"], 1.0, "{r}");
        assert_eq!(r["entities"]["grounded"]["value"], 0.0, "{r}");
        assert!(r["articles"]["title"]["about"].is_string());
        for part in ["articles", "urls", "entities", "topics"] {
            assert!(r[part].is_object(), "{part}");
        }
        assert!(crate::quality::text(&r).contains("boilerplate"));
    }

    #[test]
    fn known_urls_reads_only_what_is_stored() {
        let s = SqliteStore::memory().unwrap();
        let mut a = parsed("https://example.com/2024/01/02/storm.html", HTML);
        a.canonical_link = "https://example.com/storm".into();
        s.save(&a).unwrap();
        let got = s
            .known_urls(&[
                "https://example.com/2024/01/02/storm.html",
                "https://example.com/storm",
                "https://example.com/other",
            ])
            .unwrap();
        assert_eq!(got.len(), 2);
        assert!(!got.contains("https://example.com/other"));
        // Many at once, in chunks.
        let many: Vec<String> = (0..1000)
            .map(|i| format!("https://example.com/{i}"))
            .collect();
        let refs: Vec<&str> = many.iter().map(String::as_str).collect();
        assert!(s.known_urls(&refs).unwrap().is_empty());
    }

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
        // The page is not kept in the database (the download cache has
        // pages fetched; this one never was).
        assert!(s.get(id).unwrap().unwrap().html_gz.is_none());
        assert!(s.html(id).unwrap().is_none());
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
            hits: 1,
            metrics: serde_json::json!({}),
        })
        .unwrap();
        assert_eq!(s.crawl_runs(Some("example.com"), 5).unwrap().len(), 1);
        assert!(s.crawl_runs(Some("other.org"), 5).unwrap().is_empty());

        // Each crawl updates its site's row of the ranking.
        let run = |site: &str, new, hits, errors| {
            s.record_crawl(&NewCrawlRun {
                site: site.into(),
                started_at: now,
                finished_at: now,
                found: 10,
                new_articles: new,
                errors,
                hits,
                metrics: serde_json::json!({}),
            })
            .unwrap();
        };
        run("quiet.example", 2, 0, 0);
        run("busy.example", 10, 3, 0);
        run("busy.example", 10, 3, 0);
        run("down.example", 20, 5, 0);
        run("down.example", 0, 0, 1);
        s.rerank_sites().unwrap();
        let r = s.site_ranking(0).unwrap();
        let order: Vec<(&str, i64)> = r.iter().map(|x| (x.site.as_str(), x.rank)).collect();
        assert_eq!(order[0], ("down.example", 1), "{r:?}");
        let busy = r.iter().find(|x| x.site == "busy.example").unwrap();
        assert_eq!((busy.crawls, busy.articles, busy.hits), (2, 20, 6));
        assert!((busy.score - 25.0).abs() < 1e-9, "{busy:?}");
        let down = r.iter().find(|x| x.site == "down.example").unwrap();
        assert_eq!(down.failures, 1);
        assert!(down.uptime < 1.0 && down.last_new.is_some());
        let quiet = r.iter().find(|x| x.site == "quiet.example").unwrap();
        assert!(quiet.rank > busy.rank);
        assert_eq!(s.site_ranking(1).unwrap().len(), 1);
    }
}
