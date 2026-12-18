//! Entity profiles from Wikidata: for an entity named by enough articles,
//! its Wikidata item, description, aliases and an image URL (a photo, or
//! an organization's logo), kept in the entity's row (`meta.wikidata`,
//! `meta.profile = {source, asof, image}`).
//!
//! A lookup is taken only when it is unambiguous: the item's label or an
//! alias is the entity's name, its kind agrees (a human for a person,
//! coordinates for a place, neither for an organization), and exactly one
//! search result passes. Anything else is left for another source.
//! Images are linked, never downloaded.

use std::time::Duration;

use serde_json::Value;

use crate::db::entity_type;
use crate::error::Result;

/// The Wikidata API.
pub const API: &str = "https://www.wikidata.org/w/api.php";
/// A generic client name: no user details leave the machine.
const USER_AGENT: &str = "rnews/0.1 (+https://github.com/rangertaha/rnews)";
/// Search results checked per name.
const CANDIDATES: usize = 7;

/// What Wikidata says about an entity.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Profile {
    /// The item, e.g. "Q7259".
    pub wikidata: String,
    pub label: String,
    pub description: String,
    pub aliases: Vec<String>,
    /// A Commons file URL, or empty.
    pub image: String,
}

/// A Wikidata client.
pub struct Wikidata {
    http: reqwest::blocking::Client,
    api: String,
}

impl Wikidata {
    pub fn new(api: &str) -> Result<Self> {
        Ok(Wikidata {
            http: reqwest::blocking::Client::builder()
                .user_agent(USER_AGENT)
                .timeout(Duration::from_secs(20))
                .build()?,
            api: api.to_string(),
        })
    }

    fn get(&self, query: &[(&str, &str)]) -> Result<Value> {
        let _t = crate::metrics::Timer::new("profiles.request");
        let r = self
            .http
            .get(&self.api)
            .query(query)
            .send()?
            .error_for_status()?;
        Ok(serde_json::from_slice(&r.bytes()?)?)
    }

    /// The profile of an entity named `name` of type `t`, if Wikidata has
    /// exactly one item it can be.
    pub fn lookup(&self, t: &str, name: &str) -> Result<Option<Profile>> {
        let search = self.get(&[
            ("action", "wbsearchentities"),
            ("search", name),
            ("language", "en"),
            ("type", "item"),
            ("limit", &CANDIDATES.to_string()),
            ("format", "json"),
        ])?;
        let ids: Vec<&str> = search["search"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|r| r["id"].as_str())
            .collect();
        if ids.is_empty() {
            crate::metrics::incr("profiles.not_found");
            return Ok(None);
        }
        let items = self.get(&[
            ("action", "wbgetentities"),
            ("ids", &ids.join("|")),
            ("props", "labels|descriptions|aliases|claims"),
            ("languages", "en"),
            ("format", "json"),
        ])?;
        let p = pick(t, name, &ids, &items);
        crate::metrics::incr(if p.is_some() {
            "profiles.found"
        } else {
            "profiles.ambiguous"
        });
        Ok(p)
    }
}

/// The one item of `ids` (in `items`, a `wbgetentities` answer) that is
/// the entity, if exactly one is.
pub fn pick(t: &str, name: &str, ids: &[&str], items: &Value) -> Option<Profile> {
    let want = crate::db::entity_key(name);
    let mut found: Vec<Profile> = ids
        .iter()
        .filter_map(|id| {
            let it = &items["entities"][*id];
            let label = it["labels"]["en"]["value"].as_str().unwrap_or_default();
            let aliases: Vec<String> = it["aliases"]["en"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|a| a["value"].as_str().map(str::to_string))
                .collect();
            let named = crate::db::entity_key(label) == want
                || aliases.iter().any(|a| crate::db::entity_key(a) == want);
            (named && kind_agrees(t, it)).then(|| Profile {
                wikidata: id.to_string(),
                label: label.to_string(),
                description: it["descriptions"]["en"]["value"]
                    .as_str()
                    .unwrap_or_default()
                    .to_string(),
                aliases,
                image: image(it),
            })
        })
        .collect();
    (found.len() == 1).then(|| found.remove(0))
}

/// Values of a property's claims that are items ("Q5") or strings.
fn claims<'a>(it: &'a Value, prop: &str) -> impl Iterator<Item = &'a Value> + 'a {
    it["claims"][prop]
        .as_array()
        .into_iter()
        .flatten()
        .map(|c| &c["mainsnak"]["datavalue"]["value"])
}

fn is_human(it: &Value) -> bool {
    claims(it, "P31").any(|v| v["id"].as_str() == Some("Q5"))
}

fn has_place(it: &Value) -> bool {
    claims(it, "P625").next().is_some()
}

/// Whether an item can be an entity of type `t`.
fn kind_agrees(t: &str, it: &Value) -> bool {
    match t {
        entity_type::PERSON => is_human(it),
        entity_type::LOCATION => has_place(it) && !is_human(it),
        entity_type::ORG => !is_human(it) && !has_place(it),
        _ => false,
    }
}

/// A photo (P18), else a logo (P154), as a Commons file URL.
fn image(it: &Value) -> String {
    ["P18", "P154"]
        .iter()
        .find_map(|p| claims(it, p).find_map(|v| v.as_str()))
        .map(|file| {
            let f = file.replace(' ', "_");
            format!(
                "https://commons.wikimedia.org/wiki/Special:FilePath/{}",
                url::form_urlencoded::byte_serialize(f.as_bytes()).collect::<String>()
            )
        })
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn item(label: &str, desc: &str, p31: &str, coords: bool, image: Option<&str>) -> Value {
        let mut claims = json!({"P31": [{"mainsnak": {"datavalue": {"value": {"id": p31}}}}]});
        if coords {
            claims["P625"] = json!([{"mainsnak": {"datavalue": {"value": {"latitude": 1.0}}}}]);
        }
        if let Some(f) = image {
            claims["P18"] = json!([{"mainsnak": {"datavalue": {"value": f}}}]);
        }
        json!({"labels": {"en": {"value": label}},
               "descriptions": {"en": {"value": desc}},
               "aliases": {"en": [{"value": format!("{label} Jr.")}]},
               "claims": claims})
    }

    #[test]
    fn the_one_item_of_the_right_kind_is_taken() {
        let items = json!({"entities": {
            "Q1": item("Jordan", "country in Western Asia", "Q6256", true, None),
            "Q2": item("Jordan", "surname", "Q101352", false, None),
            "Q3": item("Michael Jordan", "basketball player", "Q5", false, Some("Michael Jordan.jpg")),
        }});
        let ids = ["Q1", "Q2", "Q3"];
        let place = pick(entity_type::LOCATION, "Jordan", &ids, &items).unwrap();
        assert_eq!(place.wikidata, "Q1");
        let person = pick(entity_type::PERSON, "Michael Jordan", &ids, &items).unwrap();
        assert_eq!(person.wikidata, "Q3");
        assert_eq!(person.description, "basketball player");
        assert_eq!(
            person.image,
            "https://commons.wikimedia.org/wiki/Special:FilePath/Michael_Jordan.jpg"
        );
        assert!(person.aliases.contains(&"Michael Jordan Jr.".to_string()));
        // "Jordan" the person: no item is both named so and a human.
        assert_eq!(pick(entity_type::PERSON, "Jordan", &ids, &items), None);
    }

    #[test]
    fn two_items_that_fit_are_left_alone() {
        let items = json!({"entities": {
            "Q10": item("John Smith", "explorer", "Q5", false, None),
            "Q11": item("John Smith", "footballer", "Q5", false, None),
        }});
        assert_eq!(
            pick(entity_type::PERSON, "John Smith", &["Q10", "Q11"], &items),
            None
        );
    }
}
