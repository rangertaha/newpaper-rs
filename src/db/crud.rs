//! Corrections to what the server stored: entities read, edited, deleted
//! and merged; stories edited and deleted. Agents connected over MCP use
//! these to help, and every change they make is kept as a label (the
//! entity's meta says who corrected it, and its type counts for the type
//! priors at once).

use sea_orm::{
    ActiveModelTrait, ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter, Set, TransactionTrait,
};
use serde::Deserialize;
use serde_json::{Value, json};

use super::{SqliteStore, entity, entity_key, entity_type, merge_aliases, recount_entities};
use crate::{Error, Result};

/// The SQL that folds entity `l` into `w` (of type `wt`): its mentions,
/// forms and roster rows move, counts add up, and `l` is deleted.
pub(super) fn fold_sql(l: i64, w: i64, wt: &str) -> String {
    // Ids are integers; the type is escaped.
    let wt = wt.replace('\'', "''");
    format!(
        "INSERT INTO mentions(article, entity, role, count) \
         SELECT article, {w}, role, count FROM mentions WHERE entity = {l} \
         ON CONFLICT(article, entity) DO UPDATE SET count = count + excluded.count; \
         DELETE FROM mentions WHERE entity = {l}; \
         INSERT INTO names(name, entity, type, weight, articles) \
         SELECT name, {w}, '{wt}', weight, articles FROM names WHERE entity = {l} \
         ON CONFLICT(name, entity) DO UPDATE SET articles = articles + excluded.articles, \
         weight = max(weight, excluded.weight); \
         DELETE FROM names WHERE entity = {l}; \
         INSERT INTO rosters(site, entity, name, role, articles, first, last, url) \
         SELECT site, {w}, name, role, articles, first, last, url FROM rosters WHERE entity = {l} \
         ON CONFLICT(site, entity) DO UPDATE SET articles = articles + excluded.articles, \
         first = min(first, excluded.first), last = max(last, excluded.last); \
         DELETE FROM rosters WHERE entity = {l}; \
         DELETE FROM entities WHERE id = {l};"
    )
}

/// An entity's corrections: each field given is set.
#[derive(Debug, Default, Deserialize)]
pub struct EntityEdit {
    /// A new name; the old one stays an alias.
    pub name: Option<String>,
    #[serde(rename = "type")]
    pub entity_type: Option<String>,
    pub title: Option<String>,
    pub description: Option<String>,
    #[serde(default)]
    pub add_aliases: Vec<String>,
    #[serde(default)]
    pub remove_aliases: Vec<String>,
    /// Keys to set; a null removes one.
    pub meta: Option<Value>,
    /// Who made the correction ("agent", "user"), kept in the meta.
    pub by: Option<String>,
}

fn invalid(m: impl Into<String>) -> Error {
    Error::Config(m.into())
}

impl SqliteStore {
    /// One entity by id.
    pub fn entity(&self, id: i64) -> Result<Option<entity::Model>> {
        Ok(self.block(entity::Entity::find_by_id(id).one(&self.db))?)
    }

    /// Corrects an entity. Refused when another entity already has the
    /// new name and type: merge them instead.
    pub fn update_entity(&self, id: i64, e: &EntityEdit) -> Result<entity::Model> {
        let m = self
            .entity(id)?
            .ok_or_else(|| invalid(format!("no entity {id}")))?;
        let name = e
            .name
            .as_deref()
            .map(str::trim)
            .filter(|n| !n.is_empty())
            .unwrap_or(&m.name)
            .to_string();
        let t = match e.entity_type.as_deref().map(str::trim) {
            Some(t) if !t.is_empty() => entity_type::parse(t)
                .ok_or_else(|| {
                    invalid(format!(
                        "type must be one of {}",
                        entity_type::ALL.join(", ")
                    ))
                })?
                .to_string(),
            _ => m.entity_type.clone(),
        };
        let key = entity_key(&name);
        if key.is_empty() {
            return Err(invalid("empty name"));
        }
        if (key != m.key || t != m.entity_type)
            && let Some(other) = self.block(
                entity::Entity::find()
                    .filter(entity::Column::EntityType.eq(t.clone()))
                    .filter(entity::Column::Key.eq(key.clone()))
                    .one(&self.db),
            )?
            && other.id != id
        {
            return Err(invalid(format!(
                "entity {} is already {t} {name}: merge them with merge_entities",
                other.id
            )));
        }
        let mut aliases: Vec<String> = serde_json::from_str(&m.aliases).unwrap_or_default();
        if name != m.name {
            merge_aliases(&mut aliases, &name, std::slice::from_ref(&m.name));
        }
        merge_aliases(&mut aliases, &name, &e.add_aliases);
        let drop: std::collections::HashSet<String> =
            e.remove_aliases.iter().map(|a| entity_key(a)).collect();
        aliases.retain(|a| !drop.contains(&entity_key(a)));
        let mut meta: Value = serde_json::from_str(&m.meta).unwrap_or(json!({}));
        if !meta.is_object() {
            meta = json!({});
        }
        if let Some(Value::Object(set)) = &e.meta {
            for (k, v) in set {
                if v.is_null() {
                    meta.as_object_mut().map(|o| o.remove(k));
                } else {
                    meta[k] = v.clone();
                }
            }
        }
        // Labels, named as the Go port names them: checked (when), by
        // whom, and the type it had.
        meta["checked"] = json!(chrono::Utc::now().to_rfc3339());
        if meta.get("checked_by").is_none() {
            meta["checked_by"] = json!(e.by.as_deref().unwrap_or("agent"));
        }
        if t != m.entity_type {
            meta["type_was"] = json!(m.entity_type);
        }
        let mut a = entity::ActiveModel::from(m.clone());
        a.name = Set(name);
        a.key = Set(key);
        a.entity_type = Set(t.clone());
        if let Some(x) = &e.title {
            a.title = Set(x.trim().to_string());
        }
        if let Some(x) = &e.description {
            a.description = Set(x.trim().to_string());
        }
        a.aliases = Set(json!(aliases).to_string());
        a.meta = Set(meta.to_string());
        let out = self.block(async {
            let txn = self.db.begin().await?;
            let out = a.update(&txn).await?;
            if t != m.entity_type {
                let tt = t.replace('\'', "''");
                txn.execute_unprepared(&format!(
                    "UPDATE names SET type = '{tt}' WHERE entity = {id}"
                ))
                .await?;
            }
            txn.commit().await?;
            Ok::<_, sea_orm::DbErr>(out)
        })?;
        self.links.forget(id);
        *self.surnames.lock().unwrap_or_else(|e| e.into_inner()) = None;
        crate::metrics::incr("entity.corrected");
        Ok(out)
    }

    /// Deletes an entity that is not one, with its links to articles; the
    /// articles stay. True if it was there.
    pub fn delete_entity(&self, id: i64) -> Result<bool> {
        let n = self.block(async {
            let txn = self.db.begin().await?;
            txn.execute_unprepared(&format!(
                "DELETE FROM mentions WHERE entity = {id}; DELETE FROM names WHERE entity = {id}; \
                 DELETE FROM rosters WHERE entity = {id};"
            ))
            .await?;
            let r = txn
                .execute_unprepared(&format!("DELETE FROM entities WHERE id = {id}"))
                .await?;
            txn.commit().await?;
            Ok::<_, sea_orm::DbErr>(r.rows_affected())
        })?;
        self.links.forget(id);
        *self.surnames.lock().unwrap_or_else(|e| e.into_inner()) = None;
        if n > 0 {
            crate::metrics::incr("entity.deleted");
        }
        Ok(n > 0)
    }

    /// Folds `drop_id` into `keep_id`: its mentions, names, roster rows
    /// and aliases move over. Refused when their Wikidata ids differ.
    pub fn merge_entities(&self, keep_id: i64, drop_id: i64) -> Result<entity::Model> {
        if keep_id == drop_id {
            return Err(invalid("keep_id and drop_id are the same entity"));
        }
        let keep = self
            .entity(keep_id)?
            .ok_or_else(|| invalid(format!("no entity {keep_id}")))?;
        let drop = self
            .entity(drop_id)?
            .ok_or_else(|| invalid(format!("no entity {drop_id}")))?;
        let qid = |m: &entity::Model| {
            serde_json::from_str::<Value>(&m.meta).ok().and_then(|v| {
                v.get("wikidata")
                    .and_then(Value::as_str)
                    .map(str::to_string)
            })
        };
        if let (Some(a), Some(b)) = (qid(&keep), qid(&drop))
            && a != b
        {
            return Err(invalid(format!(
                "different Wikidata ids ({a}, {b}): not the same entity"
            )));
        }
        let mut aliases: Vec<String> = serde_json::from_str(&keep.aliases).unwrap_or_default();
        let theirs: Vec<String> = serde_json::from_str(&drop.aliases).unwrap_or_default();
        merge_aliases(&mut aliases, &keep.name, std::slice::from_ref(&drop.name));
        merge_aliases(&mut aliases, &keep.name, &theirs);
        let mut meta: Value = serde_json::from_str(&keep.meta).unwrap_or(json!({}));
        if let (Some(m), Ok(Value::Object(d))) = (
            meta.as_object_mut(),
            serde_json::from_str::<Value>(&drop.meta),
        ) {
            for (k, v) in d {
                m.entry(k).or_insert(v);
            }
        }
        let mut a = entity::ActiveModel::from(keep.clone());
        a.aliases = Set(json!(aliases).to_string());
        a.meta = Set(meta.to_string());
        if keep.title.is_empty() && !drop.title.is_empty() {
            a.title = Set(drop.title.clone());
        }
        if keep.description.is_empty() && !drop.description.is_empty() {
            a.description = Set(drop.description.clone());
        }
        self.block(async {
            let txn = self.db.begin().await?;
            a.update(&txn).await?;
            txn.execute_unprepared(&fold_sql(drop_id, keep_id, &keep.entity_type))
                .await?;
            recount_entities(&txn, &[keep_id]).await?;
            txn.commit().await
        })?;
        self.links.forget(drop_id);
        self.links.forget(keep_id);
        *self.surnames.lock().unwrap_or_else(|e| e.into_inner()) = None;
        crate::metrics::incr("entity.merged");
        self.entity(keep_id)?
            .ok_or_else(|| invalid(format!("no entity {keep_id}")))
    }

    /// Why an entity is worth a second look, as the Go port names the
    /// reasons: `two_types` (its key is stored under another type too),
    /// `misc`, `short_person` (a PERSON with a one-word key) and
    /// `one_article`. Empty once someone checked it.
    pub fn review_reasons(&self, m: &entity::Model) -> Result<Vec<&'static str>> {
        if serde_json::from_str::<Value>(&m.meta)
            .ok()
            .is_some_and(|v| v.get("checked").is_some())
        {
            return Ok(Vec::new());
        }
        let mut out = Vec::new();
        let key = m.key.replace('\'', "''");
        if self.sql_number(&format!(
            "SELECT count(*) FROM entities WHERE key = '{key}' AND id != {}",
            m.id
        ))? > 0.0
        {
            out.push("two_types");
        }
        if m.entity_type == entity_type::MISC {
            out.push("misc");
        }
        if m.entity_type == entity_type::PERSON && !m.key.contains(' ') {
            out.push("short_person");
        }
        if m.articles <= 1 {
            out.push("one_article");
        }
        Ok(out)
    }

    /// The entities most worth checking: stored under two types, MISC or a
    /// one-word PERSON, not checked yet, the most named first.
    pub fn uncertain_entities(&self, limit: u64, t: Option<&str>) -> Result<Vec<entity::Model>> {
        use sea_orm::{DbBackend, Statement};
        let t = t
            .and_then(entity_type::parse)
            .map(|t| format!("AND e.type = '{t}'"))
            .unwrap_or_default();
        let sql = format!(
            "SELECT e.id FROM entities e WHERE json_extract(e.meta, '$.checked') IS NULL {t} \
             AND (e.type = 'MISC' \
                  OR (e.type = 'PERSON' AND instr(e.key, ' ') = 0) \
                  OR e.key IN (SELECT key FROM entities GROUP BY key HAVING count(DISTINCT type) > 1)) \
             ORDER BY e.articles DESC LIMIT {limit}"
        );
        let rows = self.block(
            self.db
                .query_all_raw(Statement::from_string(DbBackend::Sqlite, sql)),
        )?;
        let mut out = Vec::new();
        for r in rows {
            if let Ok(id) = r.try_get_by_index::<i64>(0)
                && let Some(m) = self.entity(id)?
            {
                out.push(m);
            }
        }
        Ok(out)
    }

    /// Edits a story's title or its summary (written by hand).
    pub fn update_story(
        &self,
        id: i64,
        title: Option<&str>,
        body: Option<&str>,
    ) -> Result<super::story::Model> {
        let m = self
            .block(super::story::Entity::find_by_id(id).one(&self.db))?
            .ok_or_else(|| invalid(format!("no story {id}")))?;
        let mut a = super::story::ActiveModel::from(m);
        if let Some(t) = title {
            a.title = Set(t.trim().to_string());
        }
        if let Some(b) = body {
            a.summary = Set(b.trim().to_string());
            a.model = Set("edited".to_string());
        }
        a.updated_at = Set(chrono::Utc::now());
        Ok(self.block(a.update(&self.db))?)
    }

    /// Deletes a story; its articles stay and can form new stories.
    pub fn delete_story(&self, id: i64) -> Result<bool> {
        let n = self.block(async {
            let txn = self.db.begin().await?;
            txn.execute_unprepared(&format!(
                "DELETE FROM members WHERE story = {id}; DELETE FROM snapshots WHERE story = {id}; \
                 DELETE FROM topics WHERE kind = '{}' AND owner = {id};",
                super::kind::STORY
            ))
            .await?;
            let r = txn
                .execute_unprepared(&format!("DELETE FROM stories WHERE id = {id}"))
                .await?;
            txn.commit().await?;
            Ok::<_, sea_orm::DbErr>(r.rows_affected())
        })?;
        Ok(n > 0)
    }

    /// Sites with stored articles: how many, and the newest.
    pub fn list_sites(&self, limit: u64) -> Result<Vec<Value>> {
        use sea_orm::{DbBackend, Statement};
        let rows = self.block(self.db.query_all_raw(Statement::from_string(
            DbBackend::Sqlite,
            format!(
                "SELECT site, count(*), max(fetched) FROM articles GROUP BY site \
                 ORDER BY count(*) DESC LIMIT {limit}"
            ),
        )))?;
        Ok(rows
            .into_iter()
            .filter_map(|r| {
                Some(json!({
                    "site": r.try_get_by_index::<String>(0).ok()?,
                    "articles": r.try_get_by_index::<i64>(1).ok()?,
                    "newest": r.try_get_by_index::<String>(2).unwrap_or_default(),
                }))
            })
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::parsed_for_tests as parsed;
    use super::*;
    use crate::db::{NamedEntity, Store};

    fn seeded() -> (SqliteStore, i64) {
        let s = SqliteStore::memory().unwrap();
        let e = |t: &str, name: &str| NamedEntity {
            entity_type: t.into(),
            name: name.into(),
            mentions: 1,
            ..Default::default()
        };
        let mut last = 0;
        for i in 0..2 {
            last = s
                .save(&parsed(&format!(
                    "https://example.com/2024/01/02/a{i}.html"
                )))
                .unwrap();
            s.set_article_entities(last, &[e("ORG", "Acme Widgets"), e("MISC", "Acme Corp")])
                .unwrap();
        }
        (s, last)
    }

    #[test]
    fn an_entity_is_corrected_merged_and_deleted() {
        let (s, art) = seeded();
        let got = s.article_entities(art).unwrap();
        let acme = got
            .iter()
            .find(|(e, _)| e.name == "Acme Widgets")
            .unwrap()
            .0
            .id;
        let corp = got
            .iter()
            .find(|(e, _)| e.name == "Acme Corp")
            .unwrap()
            .0
            .id;
        // Retyped and renamed: the old name stays an alias; the meta says
        // who corrected it.
        let m = s
            .update_entity(
                corp,
                &EntityEdit {
                    entity_type: Some("org".into()),
                    name: Some("Acme Corporation".into()),
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(m.entity_type, "ORG");
        assert!(m.aliases.contains("Acme Corp"), "{}", m.aliases);
        assert!(m.meta.contains("\"checked\""), "{}", m.meta);
        assert!(m.meta.contains("\"type_was\":\"MISC\""), "{}", m.meta);
        assert!(s.review_reasons(&m).unwrap().is_empty());
        assert!(
            s.update_entity(
                corp,
                &EntityEdit {
                    entity_type: Some("THING".into()),
                    ..Default::default()
                }
            )
            .is_err()
        );
        // Renaming onto another entity is refused: merge instead.
        assert!(
            s.update_entity(
                corp,
                &EntityEdit {
                    name: Some("Acme Widgets".into()),
                    ..Default::default()
                }
            )
            .is_err()
        );
        let kept = s.merge_entities(acme, corp).unwrap();
        assert_eq!(kept.articles, 2);
        assert!(
            kept.aliases.contains("Acme Corporation"),
            "{}",
            kept.aliases
        );
        assert!(s.entity(corp).unwrap().is_none());
        assert!(s.delete_entity(acme).unwrap());
        assert!(s.article_entities(art).unwrap().is_empty());
        assert!(!s.delete_entity(acme).unwrap());
    }

    #[test]
    fn uncertain_entities_are_offered_for_review() {
        let (s, _) = seeded();
        let u = s.uncertain_entities(10, None).unwrap();
        assert!(!u.is_empty());
        let id = u[0].id;
        s.update_entity(id, &EntityEdit::default()).unwrap();
        assert!(
            !s.uncertain_entities(10, None)
                .unwrap()
                .iter()
                .any(|m| m.id == id)
        );
    }
}
