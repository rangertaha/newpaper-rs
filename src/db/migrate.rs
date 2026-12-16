//! Schema upgrades of older databases, run when a store opens: the tables
//! and columns renamed to one word each (the schema shared with the Go
//! port), the topic and vector tables merged into `topics` and `vectors`,
//! and the article-entity links given a role. `PRAGMA user_version` holds
//! the schema's version.

use sea_orm::{ConnectionTrait, DatabaseConnection, DbErr, Statement};

/// The schema this build writes.
pub const VERSION: i64 = 2;

async fn version(db: &DatabaseConnection) -> Result<i64, DbErr> {
    let row = db
        .query_one_raw(Statement::from_string(
            db.get_database_backend(),
            "PRAGMA user_version",
        ))
        .await?;
    Ok(row
        .and_then(|r| r.try_get_by_index::<i64>(0).ok())
        .unwrap_or(0))
}

async fn has_table(db: &DatabaseConnection, t: &str) -> Result<bool, DbErr> {
    let row = db
        .query_one_raw(Statement::from_string(
            db.get_database_backend(),
            format!("SELECT count(*) FROM sqlite_master WHERE type = 'table' AND name = '{t}'"),
        ))
        .await?;
    Ok(row
        .and_then(|r| r.try_get_by_index::<i64>(0).ok())
        .unwrap_or(0)
        > 0)
}

async fn has_column(db: &DatabaseConnection, t: &str, c: &str) -> Result<bool, DbErr> {
    let row = db
        .query_one_raw(Statement::from_string(
            db.get_database_backend(),
            format!("SELECT count(*) FROM pragma_table_info('{t}') WHERE name = '{c}'"),
        ))
        .await?;
    Ok(row
        .and_then(|r| r.try_get_by_index::<i64>(0).ok())
        .unwrap_or(0)
        > 0)
}

/// Tables renamed: (old, new).
const TABLES: &[(&str, &str)] = &[
    ("crawl_runs", "crawls"),
    ("interests", "watches"),
    ("story_articles", "members"),
    ("story_metrics", "snapshots"),
];

/// Columns renamed: (table, old, new), the table by its new name.
const COLUMNS: &[(&str, &str, &str)] = &[
    ("articles", "canonical_url", "canonical"),
    ("articles", "top_image", "image"),
    ("articles", "publish_date", "published"),
    ("articles", "article_score", "score"),
    ("articles", "review_status", "review"),
    ("articles", "html_gz", "html"),
    ("articles", "fetched_at", "fetched"),
    ("articles", "updated_at", "updated"),
    ("revisions", "article_id", "article"),
    ("revisions", "old_value", "old"),
    ("revisions", "new_value", "new"),
    ("revisions", "created_at", "created"),
    ("feedback", "is_article", "verdict"),
    ("feedback", "created_at", "created"),
    ("crawls", "started_at", "started"),
    ("crawls", "finished_at", "finished"),
    ("crawls", "new_articles", "fresh"),
    ("settings", "updated_at", "updated"),
    ("watches", "created_at", "created"),
    ("sites", "new_rate", "freshness"),
    ("sites", "hit_rate", "yield"),
    ("sites", "last_crawl", "crawled"),
    ("sites", "last_new", "refreshed"),
    ("feeds", "found_on", "referrer"),
    ("feeds", "added_at", "added"),
    ("feeds", "last_read", "read"),
    ("feeds", "next_read", "due"),
    ("feeds", "last_modified", "modified"),
    ("feeds", "last_status", "status"),
    ("feeds", "last_items", "items"),
    ("feeds", "last_new", "fresh"),
    ("feeds", "new_total", "total"),
    ("feeds", "last_error", "error"),
    ("stories", "created_at", "created"),
    ("stories", "updated_at", "updated"),
    ("stories", "written_articles", "written"),
    ("stories", "first_seen", "first"),
    ("stories", "last_seen", "last"),
    ("members", "story_id", "story"),
    ("members", "article_id", "article"),
    ("backfills", "from_date", "since"),
    ("backfills", "to_date", "until"),
    ("backfills", "created_at", "created"),
    ("backfills", "updated_at", "updated"),
    ("snapshots", "story_id", "story"),
    ("entities", "first_seen", "first"),
    ("entities", "last_seen", "last"),
];

/// Before the tables are created: renames, and old tables whose rows move
/// into merged ones set aside under `old_*`.
pub async fn before(db: &DatabaseConnection) -> Result<(), DbErr> {
    if version(db).await? >= VERSION {
        return Ok(());
    }
    for (old, new) in TABLES {
        if has_table(db, old).await? && !has_table(db, new).await? {
            db.execute_unprepared(&format!("ALTER TABLE {old} RENAME TO {new}"))
                .await?;
        }
    }
    for (t, old, new) in COLUMNS {
        if has_table(db, t).await?
            && has_column(db, t, old).await?
            && !has_column(db, t, new).await?
        {
            db.execute_unprepared(&format!("ALTER TABLE {t} RENAME COLUMN {old} TO {new}"))
                .await?;
        }
    }
    if has_table(db, "articles").await? && !has_column(db, "articles", "publisher").await? {
        db.execute_unprepared("ALTER TABLE articles ADD COLUMN publisher TEXT NOT NULL DEFAULT ''")
            .await?;
    }
    // The IPTC vocabulary table (code, label...) gives way to topic rows.
    if has_table(db, "topics").await? && has_column(db, "topics", "label").await? {
        db.execute_unprepared("ALTER TABLE topics RENAME TO old_vocabulary")
            .await?;
    }
    for (old, aside) in [
        ("article_topics", "old_article_topics"),
        ("story_topics", "old_story_topics"),
        ("article_vectors", "old_article_vectors"),
        ("article_entities", "old_article_entities"),
    ] {
        if has_table(db, old).await? {
            db.execute_unprepared(&format!("ALTER TABLE {old} RENAME TO {aside}"))
                .await?;
        }
    }
    Ok(())
}

/// After the tables are created: rows of the old tables moved into the
/// merged ones, the old tables dropped, and the version set.
pub async fn after(db: &DatabaseConnection) -> Result<(), DbErr> {
    if version(db).await? >= VERSION {
        return Ok(());
    }
    let moves: &[(&str, &str)] = &[
        (
            "old_article_topics",
            "INSERT OR REPLACE INTO topics (kind, owner, code, rank, score, model, tagged) \
             SELECT 'article', article_id, code, \
             ROW_NUMBER() OVER (PARTITION BY article_id ORDER BY score DESC), score, source, '' \
             FROM old_article_topics WHERE code != ''",
        ),
        (
            "old_story_topics",
            "INSERT OR REPLACE INTO topics (kind, owner, code, rank, score, model, tagged) \
             SELECT 'story', story_id, code, \
             ROW_NUMBER() OVER (PARTITION BY story_id ORDER BY score DESC), score, '', '' \
             FROM old_story_topics WHERE code != ''",
        ),
        (
            "old_article_vectors",
            "INSERT OR REPLACE INTO vectors (kind, owner, code, model, vector, count, tagged, updated) \
             SELECT 'article', article_id, '', model, vector, 1, created_at, created_at \
             FROM old_article_vectors",
        ),
        (
            "old_vocabulary",
            "INSERT OR REPLACE INTO vectors (kind, owner, code, model, vector, count, tagged, updated) \
             SELECT 'topic', 0, code, model, vector, 1, '', '' \
             FROM old_vocabulary WHERE length(vector) > 0 AND model != ''",
        ),
        (
            "old_article_entities",
            "INSERT OR REPLACE INTO mentions (article, entity, role, count) \
             SELECT article_id, entity_id, '', mentions FROM old_article_entities",
        ),
    ];
    for (old, sql) in moves {
        if has_table(db, old).await? {
            db.execute_unprepared(sql).await?;
            db.execute_unprepared(&format!("DROP TABLE {old}")).await?;
        }
    }
    db.execute_unprepared(&format!("PRAGMA user_version = {VERSION}"))
        .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use crate::db::{SqliteStore, Store};

    /// A version 1 database: two-word names, separate topic and vector
    /// tables.
    const OLD: &str = "
        CREATE TABLE articles (id integer PRIMARY KEY AUTOINCREMENT, url varchar NOT NULL UNIQUE,
          canonical_url varchar NOT NULL, site varchar NOT NULL, title varchar NOT NULL,
          description varchar NOT NULL, authors json_text NOT NULL, text varchar NOT NULL,
          summary varchar NOT NULL, keywords json_text NOT NULL, tags json_text NOT NULL,
          top_image varchar NOT NULL, images json_text NOT NULL, language varchar NOT NULL,
          publish_date varchar, article_score double, kind varchar NOT NULL,
          review_status varchar NOT NULL, data json_text NOT NULL, html_gz blob,
          fetched_at text NOT NULL, updated_at text NOT NULL);
        INSERT INTO articles VALUES (1, 'https://example.com/a', '', 'example.com', 'Storm', '',
          '[]', 'Rain.', '', '[]', '[]', 'https://example.com/i.jpg', '[]', 'en', '2024-01-02', 0.9,
          'article', 'pending', '{}', NULL, '2024-01-02T00:00:00Z', '2024-01-02T00:00:00Z');
        CREATE TABLE crawl_runs (id integer PRIMARY KEY, started_at text, finished_at text,
          new_articles integer);
        INSERT INTO crawl_runs VALUES (1, 'x', 'y', 7);
        CREATE TABLE article_topics (id integer PRIMARY KEY, article_id integer, code varchar,
          score double, source varchar);
        INSERT INTO article_topics VALUES (1, 1, '17000000', 0.8, 'vector'),
          (2, 1, '15000000', 0.3, 'vector');
        CREATE TABLE article_vectors (article_id integer PRIMARY KEY, model varchar, dim integer,
          vector blob, created_at text);
        INSERT INTO article_vectors VALUES (1, 'm', 2, x'0000803f00000040', 'z');
        CREATE TABLE topics (code varchar PRIMARY KEY, parent varchar, label varchar,
          definition varchar, level integer, model varchar, vector blob);
        INSERT INTO topics VALUES ('17000000', '', 'weather', '', 1, 'm', x'0000803f');
        PRAGMA user_version = 0;
    ";

    #[test]
    fn version_1_databases_are_upgraded_in_place() {
        let dir = std::env::temp_dir().join(format!("np-migrate-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("old.db");
        let _ = std::fs::remove_file(&path);
        {
            let s = SqliteStore::open(&path).unwrap();
            // Start over from the old schema.
            s.raw(
                "DROP TABLE IF EXISTS articles; DROP TABLE IF EXISTS topics; \
                 DROP TABLE IF EXISTS vectors; DROP TABLE IF EXISTS crawls;",
            );
            s.raw(OLD);
        }
        let s = SqliteStore::open(&path).unwrap();
        let a = s.get(1).unwrap().expect("the article kept");
        assert_eq!(a.top_image, "https://example.com/i.jpg");
        assert_eq!(a.publish_date.as_deref(), Some("2024-01-02"));
        let t = s.article_topics(1).unwrap();
        assert_eq!(t.len(), 2);
        assert_eq!((t[0].code.as_str(), t[0].rank), ("17000000", 1));
        let weather = s
            .topics()
            .unwrap()
            .into_iter()
            .find(|t| t.code == "17000000" && !t.vector.is_empty());
        assert!(weather.is_some(), "the topic's vector moved");
        assert_eq!(s.raw_count("SELECT fresh FROM crawls"), 7);
        assert_eq!(
            s.raw_count("SELECT count(*) FROM vectors WHERE kind = 'article'"),
            1
        );
        assert_eq!(s.raw_count("PRAGMA user_version"), super::VERSION);
        // Opening again changes nothing.
        drop(s);
        let s = SqliteStore::open(&path).unwrap();
        assert_eq!(s.article_topics(1).unwrap().len(), 2);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
