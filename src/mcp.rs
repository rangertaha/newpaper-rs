//! A Model Context Protocol server over standard input and output, so AI
//! agents can extract articles, look up stored ones, and review them: say
//! whether a page is an article, correct its fields and suggest cleaning
//! rules. Reviews train the engine like [`crate::Article::learn`].
//!
//! With a [`crate::client::Pool`] (`rnews mcp`), stored articles come
//! from the newspaperd servers of the configuration, each article once, and
//! reviews go to every server that stores the article; agents can also
//! list the servers, add sites and start crawls. Without one, a local
//! database is used, if any.
//!
//! Messages are JSON-RPC 2.0, one per line.

use std::io::{BufRead, Write};

use serde_json::{Value, json};

#[cfg(feature = "db")]
use crate::db::Store;
use crate::{Article, Config, Feedback, Profiles};

mod spec;

/// Protocol versions this server speaks, newest first.
const VERSIONS: &[&str] = &["2025-06-18", "2025-03-26", "2024-11-05"];

/// What the tools work with.
pub struct Server {
    pub config: Config,
    #[cfg(feature = "db")]
    pub store: Option<std::sync::Arc<crate::db::SqliteStore>>,
    /// The newspaperd servers: stored articles, reviews and crawls go to
    /// them.
    #[cfg(feature = "client")]
    pub pool: Option<crate::client::Pool>,
}

/// The tools on stored data a server runs for a client ([`Server::call`]
/// through its `CallTool` RPC): `rnews mcp` with servers forwards them.
pub const STORE_TOOLS: &[&str] = &[
    "find_entities",
    "get_entity",
    "entities_to_review",
    "update_entity",
    "delete_entity",
    "merge_entities",
    "search_stories",
    "update_story",
    "delete_story",
    "delete_article",
    "list_sites",
    "list_runs",
    "list_feeds",
    "add_feed",
    "remove_feed",
    "list_entities",
    "related_entities",
    "list_stories",
    "get_story",
    "quality_report",
];

fn schema(props: Value, required: &[&str]) -> Value {
    json!({"type": "object", "properties": props, "required": required})
}

fn tools(with_db: bool, with_servers: bool) -> Vec<Value> {
    let feedback_props = json!({
        "url": {"type": "string", "description": "The page's URL."},
        "is_article": {"type": "boolean", "description": "Whether the page is a single news article."},
        "kind": {"type": "string", "enum": ["article", "listing", "video", "gallery", "paywall", "error", "advertisement", "other"],
                 "description": "What the page is."},
        "corrections": {"type": "object", "additionalProperties": {"type": "string"},
                        "description": "Right values of fields: title, description, text, authors (comma separated), publish_date, top_image, summary, language."},
        "selectors": {"type": "object", "additionalProperties": {"type": "string"},
                      "description": "CSS selectors of fields on this site, e.g. {\"title\": \"h1.headline\"}."},
        "cleaning": {"type": "object", "description": "Cleaning rules for the whole site.",
                     "properties": {
                        "remove_selectors": {"type": "array", "items": {"type": "string"}, "description": "CSS selectors of elements to drop before extraction."},
                        "strip_patterns": {"type": "object", "additionalProperties": {"type": "array", "items": {"type": "string"}},
                                           "description": "Field -> regexes to remove from it, e.g. {\"title\": [\" \\\\| Example News$\"]}."}}},
        "rating": {"type": "integer", "minimum": 1, "maximum": 5, "description": "Quality of the extraction."},
        "note": {"type": "string"},
        "server": {"type": "string", "description": "Only this server (default: every server storing the article)."}
    });
    let mut t = vec![
        json!({"name": "extract_article", "description": "Download a news article (or use the given HTML) and extract title, authors, date, text, images, keywords and summary.",
               "inputSchema": schema(json!({
                   "url": {"type": "string"},
                   "html": {"type": "string", "description": "The page, to skip downloading."},
                   "language": {"type": "string"},
                   "nlp": {"type": "boolean", "description": "Keywords and summary (default true)."}}), &["url"])}),
        json!({"name": "fulltext", "description": "Extract the article text from HTML.",
               "inputSchema": schema(json!({"html": {"type": "string"}, "language": {"type": "string"}}), &["html"])}),
        json!({"name": "build_source", "description": "Find the article URLs, categories and feeds of a news site.",
               "inputSchema": schema(json!({"url": {"type": "string"}, "only_homepage": {"type": "boolean"}, "limit": {"type": "integer"}}), &["url"])}),
        json!({"name": "submit_review", "description": "Review an article: whether it is an article, corrections to its fields, selectors and cleaning rules for its site. Trains the engine and updates the stored article (on every server that stores it).",
               "inputSchema": schema(feedback_props, &["url"])}),
        json!({"name": "site_profile", "description": "What was learned about a site: fetch timings, productive sections, selectors, cleaning rules, field accuracy.",
               "inputSchema": schema(json!({"site": {"type": "string", "description": "Domain or URL."}}), &["site"])}),
    ];
    if with_db {
        t[0]["inputSchema"]["properties"]["save"] =
            json!({"type": "boolean", "description": "Store it in the database."});
    }
    if with_servers {
        let server = json!({"type": "string", "description": "Name of one server of the configuration (default: all of them; see list_servers)."});
        t.extend([
            json!({"name": "list_servers", "description": "The newspaperd servers of the configuration: whether each answers, its stored articles and the sites it crawls.",
                   "inputSchema": schema(json!({}), &[])}),
            json!({"name": "search_articles", "description": "Search the stored articles of the servers, newest first, each article once even when several servers store it; entity finds those naming a person, organization, place or event.",
                   "inputSchema": schema(json!({
                       "text": {"type": "string"}, "site": {"type": "string"}, "kind": {"type": "string"},
                       "entity": {"type": "string", "description": "A person, organization, place or event the articles name, e.g. \"Jane Doe\" or \"PERSON:Jane Doe\"."},
                       "review_status": {"type": "string", "enum": ["pending", "reviewed", "rejected"]},
                       "limit": {"type": "integer"}, "offset": {"type": "integer"}, "server": server}), &[])}),
            json!({"name": "get_article", "description": "A stored article with its full text, by URL (or by id with server).",
                   "inputSchema": schema(json!({"url": {"type": "string"}, "id": {"type": "integer"}, "server": server}), &[])}),
            json!({"name": "review_queue", "description": "Stored articles waiting for review, the least certain first. Review each with submit_review.",
                   "inputSchema": schema(json!({"limit": {"type": "integer"}, "server": server}), &[])}),
            json!({"name": "add_source", "description": "Have a server crawl a news site on a schedule, or change the schedule of one it has.",
                   "inputSchema": schema(json!({"url": {"type": "string", "description": "The site's address or domain, e.g. example.com."},
                       "only_homepage": {"type": "boolean"},
                       "limit": {"type": "integer", "description": "Most articles per crawl."},
                       "every": {"type": "string", "description": "Time between crawls, e.g. 30m, 2h, 1d (default: the server's)."},
                       "fixed": {"type": "boolean", "description": "Crawl exactly that often instead of adapting to how much the site publishes."},
                       "server": server}), &["url"])}),
            json!({"name": "crawl_now", "description": "Crawl one site now, or all sites of the servers.",
                   "inputSchema": schema(json!({"url": {"type": "string"}, "server": server}), &[])}),
            json!({"name": "list_settings", "description": "Settings of the servers that can change while they run (crawl limits and intervals, per-site request limits and delays, article time to live, notifications), with their values in force and whether a client changed them.",
                   "inputSchema": schema(json!({"server": server}), &[])}),
            json!({"name": "set_setting", "description": "Change a server setting now (see list_settings for the keys); kept across restarts. reset: true goes back to the configuration file's value.",
                   "inputSchema": schema(json!({"key": {"type": "string"}, "value": {"type": "string"},
                       "reset": {"type": "boolean"}, "server": server}), &["key"])}),
            json!({"name": "list_interests", "description": "What the servers watch for: keywords, regexes, IPTC Media Topics and named entities, each with the terms it matches by. Matching links are downloaded first, matching articles steer the crawl, matching stories are notified.",
                   "inputSchema": schema(json!({"server": server}), &[])}),
            json!({"name": "add_interest", "description": "Have the servers watch for something: a keyword, a regex, an IPTC Media Topic (code like 20000568 or label like 'election'; narrower topics included) or a named entity (a name, matched with its aliases).",
                   "inputSchema": schema(json!({"kind": {"type": "string", "enum": ["keyword", "regex", "topic", "entity"]},
                       "value": {"type": "string"}, "server": server}), &["kind", "value"])}),
            json!({"name": "remove_interest", "description": "Stop watching for an interest, by its id from list_interests.",
                   "inputSchema": schema(json!({"id": {"type": "integer"}, "server": server}), &["id"])}),
        ]);
    } else if with_db {
        t.extend([
            json!({"name": "search_articles", "description": "Search stored articles by words, site, kind, review status or a named entity they mention.",
                   "inputSchema": schema(json!({
                       "text": {"type": "string"}, "site": {"type": "string"}, "kind": {"type": "string"},
                       "entity": {"type": "string", "description": "A person, organization, place or event the articles name, e.g. \"Jane Doe\" or \"PERSON:Jane Doe\" (see list_entities)."},
                       "review_status": {"type": "string", "enum": ["pending", "reviewed", "rejected"]},
                       "limit": {"type": "integer"}, "offset": {"type": "integer"}}), &[])}),
            json!({"name": "get_article", "description": "A stored article by id or URL, with its revisions.",
                   "inputSchema": schema(json!({"id": {"type": "integer"}, "url": {"type": "string"}}), &[])}),
            json!({"name": "review_queue", "description": "Stored articles waiting for review, those the classifier is least sure of first. Review each with submit_review.",
                   "inputSchema": schema(json!({"limit": {"type": "integer"}}), &[])}),
            json!({"name": "news_sites", "description": "Known news sites (14,000+ domains with country and home page): list them by country or name, or check whether a URL is on one. Add one to a server with add_source and its home page.",
                   "inputSchema": schema(json!({
                       "url": {"type": "string", "description": "A URL or host to look up."},
                       "country": {"type": "string", "description": "ISO country code, e.g. us, gb, de."},
                       "text": {"type": "string", "description": "Only domains containing this text."},
                       "limit": {"type": "integer", "minimum": 1, "maximum": 500, "description": "Most sites (default 50)."}}), &[])}),
            json!({"name": "list_entities", "description": "Named entities (people, organizations, places, events) named by the most stored articles. Find their articles with search_articles and entity.",
                   "inputSchema": schema(json!({
                       "type": {"type": "string", "enum": ["PERSON", "ORG", "LOCATION", "MISC"]},
                       "limit": {"type": "integer", "minimum": 1, "maximum": 200, "description": "Most entities (default 30)."}}), &[])}),
            json!({"name": "related_entities", "description": "Entities associated with one: named with it more often than chance in its recent articles (people, organizations, places), or with role author the writers covering it. Get ids from list_entities.",
                   "inputSchema": schema(json!({
                       "id": {"type": "integer", "description": "The entity's id."},
                       "role": {"type": "string", "enum": ["author", "publisher"], "description": "Only entities linked in this role."},
                       "limit": {"type": "integer", "minimum": 1, "maximum": 100, "description": "Most entities (default 20)."}}), &["id"])}),
            json!({"name": "list_stories", "description": "AI-written stories of groups of articles about the same thing, the newest first, with their metrics.",
                   "inputSchema": schema(json!({"limit": {"type": "integer", "minimum": 1, "maximum": 100, "description": "Most stories (default 20)."}}), &[])}),
            json!({"name": "get_story", "description": "A story with its cited sources, IPTC topics and metrics over time.",
                   "inputSchema": schema(json!({"id": {"type": "integer"}}), &["id"])}),
            json!({"name": "quality_report", "description": "How well the stored data is extracted, as shares (0 to 1) each with what it measures: articles (title, date, authors, full text; no future dates, duplicates or banners), URLs (share of downloaded links that were articles), named entities (share found in their articles' text, junk names) and IPTC topics (coverage, agreement with the URL's section).",
                   "inputSchema": schema(json!({}), &[])}),
            json!({"name": "db_stats", "description": "Counts of stored articles, reviews and crawls.",
                   "inputSchema": schema(json!({}), &[])}),
            json!({"name": "find_entities", "description": "Named entities by part of a name or alias (\"TYPE:part\" narrows the type), with type, title, description, aliases, meta and article counts; without search, the most named.",
                   "inputSchema": schema(json!({
                       "search": {"type": "string"},
                       "type": {"type": "string", "enum": ["PERSON", "ORG", "LOCATION", "EVENT", "MISC"]},
                       "review": {"type": "boolean", "description": "List the entities most worth checking (stored under two types, MISC, a one-word PERSON), not checked yet."},
                       "limit": {"type": "integer", "minimum": 1, "maximum": 200, "description": "Most entities (default 20)."}}), &[])}),
            json!({"name": "get_entity", "description": "One named entity by id.",
                   "inputSchema": schema(json!({"id": {"type": "integer"}}), &["id"])}),
            json!({"name": "entities_to_review", "description": "Entities worth a second look (from one site only, of type MISC, or stored under two types), the most named first, none corrected yet. Fix each with update_entity, merge_entities or delete_entity; leave right ones alone.",
                   "inputSchema": schema(json!({
                       "type": {"type": "string", "enum": ["PERSON", "ORG", "LOCATION", "EVENT", "MISC"]},
                       "limit": {"type": "integer", "minimum": 1, "maximum": 100, "description": "Most entities (default 20)."}}), &[])}),
            json!({"name": "update_entity", "description": "Correct a named entity: its name (the old one stays an alias), type, title, description, aliases or meta. Refused if another entity has the new name and type (merge them). Corrections train the entity typing.",
                   "inputSchema": schema(json!({
                       "id": {"type": "integer"},
                       "name": {"type": "string"},
                       "type": {"type": "string", "enum": ["PERSON", "ORG", "LOCATION", "EVENT", "MISC"]},
                       "title": {"type": "string"}, "description": {"type": "string"},
                       "add_aliases": {"type": "array", "items": {"type": "string"}},
                       "remove_aliases": {"type": "array", "items": {"type": "string"}},
                       "meta": {"type": "object", "description": "Keys to set; null removes one."}}), &["id"])}),
            json!({"name": "delete_entity", "description": "Delete an entity that is not one (a headline fragment, a common word) and its links to articles; the articles stay.",
                   "inputSchema": schema(json!({"id": {"type": "integer"}}), &["id"])}),
            json!({"name": "merge_entities", "description": "Fold a duplicate entity into the one that stays: its mentions, names and aliases move over. Refused when their Wikidata ids differ.",
                   "inputSchema": schema(json!({"keep_id": {"type": "integer"}, "drop_id": {"type": "integer"}}), &["keep_id", "drop_id"])}),
            json!({"name": "search_stories", "description": "Stories (groups of articles about one event), the newest first, with their metrics.",
                   "inputSchema": schema(json!({"limit": {"type": "integer", "minimum": 1, "maximum": 100, "description": "Most stories (default 20)."}}), &[])}),
            json!({"name": "update_story", "description": "Edit a story: its title, or its summary written by hand.",
                   "inputSchema": schema(json!({"id": {"type": "integer"}, "title": {"type": "string"}, "body": {"type": "string"}}), &["id"])}),
            json!({"name": "delete_story", "description": "Delete a story (one that mixes unrelated events); its articles stay and can form new stories.",
                   "inputSchema": schema(json!({"id": {"type": "integer"}}), &["id"])}),
            json!({"name": "delete_article", "description": "Delete a stored article with its text, entity links and topics.",
                   "inputSchema": schema(json!({"url": {"type": "string"}, "id": {"type": "integer"}}), &[])}),
            json!({"name": "list_sites", "description": "Sites with stored articles: how many and the newest.",
                   "inputSchema": schema(json!({"limit": {"type": "integer", "minimum": 1, "maximum": 1000}}), &[])}),
            json!({"name": "list_runs", "description": "Recent crawl runs and what each found and saved.",
                   "inputSchema": schema(json!({"site": {"type": "string"}, "limit": {"type": "integer", "minimum": 1, "maximum": 200}}), &[])}),
            json!({"name": "list_feeds", "description": "Feeds (RSS, Atom, JSON Feed, news sitemaps): kind, schedule, next check, items found.",
                   "inputSchema": schema(json!({"site": {"type": "string"}, "limit": {"type": "integer", "minimum": 1, "maximum": 1000}}), &[])}),
            json!({"name": "add_feed", "description": "Check a feed for new articles from now on.",
                   "inputSchema": schema(json!({"url": {"type": "string"}}), &["url"])}),
            json!({"name": "remove_feed", "description": "Stop checking a feed; its saved articles stay.",
                   "inputSchema": schema(json!({"feed": {"type": "string", "description": "The feed's URL."}}), &["feed"])}),
        ]);
    }
    for tool in &mut t {
        let name = tool["name"].as_str().unwrap_or_default().to_string();
        tool["title"] = json!(name.replace('_', " "));
        tool["outputSchema"] = spec::output_schema(&name);
        tool["annotations"] = spec::annotations(&name);
    }
    t
}

fn arg_str<'a>(a: &'a Value, k: &str) -> Option<&'a str> {
    a.get(k).and_then(Value::as_str).filter(|s| !s.is_empty())
}

#[cfg_attr(not(feature = "db"), allow(dead_code))]
fn short(v: &mut Value, max_text: usize) {
    if let Some(t) = v
        .get_mut("text")
        .and_then(|t| t.as_str().map(str::to_string))
        && t.len() > max_text
    {
        let cut = t.floor_char_boundary(max_text);
        v["text"] = Value::String(format!("{}…", &t[..cut]));
    }
}

impl Server {
    pub fn new(config: Config) -> Self {
        Server {
            config,
            #[cfg(feature = "db")]
            store: None,
            #[cfg(feature = "client")]
            pool: None,
        }
    }

    fn has_servers(&self) -> bool {
        #[cfg(feature = "client")]
        {
            self.pool.is_some()
        }
        #[cfg(not(feature = "client"))]
        {
            false
        }
    }

    fn profiles(&self) -> &Profiles {
        &self.config.profiles
    }

    fn has_db(&self) -> bool {
        #[cfg(feature = "db")]
        {
            self.store.is_some()
        }
        #[cfg(not(feature = "db"))]
        {
            false
        }
    }

    /// Runs a tool; `Err` is reported to the agent as a tool error.
    pub fn call(&self, name: &str, a: &Value) -> Result<Value, String> {
        // The Go port's names for tools this server has under others.
        let name = match name {
            "search_saved_articles" => "search_articles",
            "get_saved_article" => "get_article",
            "list_watches" => "list_interests",
            "get_config" => "list_settings",
            "update_config" => "set_setting",
            "collect_articles" => "crawl_now",
            n => n,
        };
        #[cfg(feature = "client")]
        if let Some(pool) = &self.pool
            && let Some(r) = remote::call(pool, name, a)
        {
            return r;
        }
        let e = |e: crate::Error| e.to_string();
        match name {
            "extract_article" => {
                let url = arg_str(a, "url").ok_or("url is required")?;
                let mut c = self.config.clone();
                if let Some(l) = arg_str(a, "language") {
                    c.set_language(l).map_err(e)?;
                }
                let mut art = Article::with_config(url, c).map_err(e)?;
                match arg_str(a, "html") {
                    Some(h) => art.download_html(h),
                    None => art.download(),
                };
                art.parse().map_err(e)?;
                if a.get("nlp").and_then(Value::as_bool).unwrap_or(true) {
                    art.nlp().map_err(e)?;
                }
                let mut v = art.to_value().map_err(e)?;
                v["article_score"] = json!(art.article_score);
                v["score_reasons"] = json!(art.score_reasons);
                if a.get("save").and_then(Value::as_bool).unwrap_or(false) {
                    #[cfg(feature = "db")]
                    if let Some(s) = &self.store {
                        v["id"] = json!(s.save(&art).map_err(e)?);
                    }
                }
                Ok(v)
            }
            "fulltext" => {
                let html = arg_str(a, "html").ok_or("html is required")?;
                Ok(json!(
                    crate::fulltext(html, arg_str(a, "language").unwrap_or("en")).map_err(e)?
                ))
            }
            "build_source" => {
                let url = arg_str(a, "url").ok_or("url is required")?;
                let mut c = self.config.clone();
                c.memorize_articles = false;
                let mut s = crate::Source::new(url, c).map_err(e)?;
                let only_home = a
                    .get("only_homepage")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                s.build(None, only_home, false).map_err(e)?;
                let limit = a.get("limit").and_then(Value::as_u64).unwrap_or(100) as usize;
                let urls: Vec<String> = s.article_urls().into_iter().take(limit).collect();
                Ok(
                    json!({"url": s.url, "brand": s.brand, "description": s.description,
                          "categories": s.category_urls(), "feeds": s.feed_urls(), "articles": urls}),
                )
            }
            "submit_review" => {
                let fb: Feedback =
                    serde_json::from_value(a.clone()).map_err(|x| format!("bad review: {x}"))?;
                let mut fb = fb;
                if fb.source.is_empty() {
                    fb.source = "agent:mcp".into();
                }
                if fb.is_article.is_none() {
                    fb.is_article = fb.kind.map(|k| k == crate::PageKind::Article);
                }
                #[cfg(feature = "db")]
                if let Some(s) = &self.store {
                    let r = crate::db::submit(s.as_ref(), &self.config, &fb).map_err(e)?;
                    let _ = self.profiles().save();
                    let mut v = serde_json::to_value(r).map_err(|x| x.to_string())?;
                    if let Some(art) = v.pointer_mut("/review/article") {
                        short(art, 400);
                    }
                    return Ok(v);
                }
                let mut art = Article::with_config(&fb.url, self.config.clone()).map_err(e)?;
                art.download();
                art.parse().map_err(e)?;
                let r = art.learn(&fb).map_err(e)?;
                let _ = self.profiles().save();
                Ok(json!({"learned": r}))
            }
            "site_profile" => {
                let s = arg_str(a, "site").ok_or("site is required")?;
                let u = if s.contains("://") {
                    s.to_string()
                } else {
                    format!("http://{s}/")
                };
                let key = crate::feedback::site_of(&u);
                Ok(json!({"site": key, "profile": self.profiles().get(&key)}))
            }
            "news_sites" => {
                let sites: Vec<&crate::sites::NewsSite> = match arg_str(a, "url") {
                    Some(u) => crate::sites::find(u).into_iter().collect(),
                    None => crate::sites::search(
                        arg_str(a, "country").unwrap_or(""),
                        arg_str(a, "text").unwrap_or(""),
                        a.get("limit")
                            .and_then(Value::as_u64)
                            .unwrap_or(50)
                            .clamp(1, 500) as usize,
                    ),
                };
                Ok(json!({"sites": sites, "total": crate::sites::all().len()}))
            }
            #[cfg(feature = "db")]
            "list_entities" => {
                let s = self.store.as_ref().ok_or("no database")?;
                let n = a
                    .get("limit")
                    .and_then(Value::as_u64)
                    .unwrap_or(30)
                    .clamp(1, 200);
                let rows = s.top_entities(arg_str(a, "type"), n).map_err(e)?;
                Ok(json!({"entities": rows.iter().map(crate::db::entity_json).collect::<Vec<_>>()}))
            }
            #[cfg(feature = "db")]
            "related_entities" => {
                let s = self.store.as_ref().ok_or("no database")?;
                let id = a
                    .get("id")
                    .and_then(Value::as_i64)
                    .ok_or("id is required")?;
                let n = a
                    .get("limit")
                    .and_then(Value::as_u64)
                    .unwrap_or(20)
                    .clamp(1, 100) as usize;
                let rows = s.related_entities(id, arg_str(a, "role"), n).map_err(e)?;
                Ok(
                    json!({"entities": rows.iter().map(|(x, together, score)| json!({
                    "id": x.id, "type": x.entity_type, "name": x.name, "title": x.title,
                    "description": x.description, "articles": x.articles,
                    "together": together, "score": score,
                })).collect::<Vec<_>>()}),
                )
            }
            #[cfg(feature = "db")]
            "list_stories" | "get_story" => {
                let s = self.store.as_ref().ok_or("no database")?;
                if name == "list_stories" {
                    let n = a
                        .get("limit")
                        .and_then(Value::as_u64)
                        .unwrap_or(20)
                        .clamp(1, 100);
                    let rows = s.stories(n).map_err(e)?;
                    return Ok(json!({"stories": rows}));
                }
                let id = a
                    .get("id")
                    .and_then(Value::as_i64)
                    .ok_or("id is required")?;
                let (st, sources) = s.story(id).map_err(e)?.ok_or("not found")?;
                let labels: std::collections::HashMap<String, String> = crate::topics::vocabulary()
                    .into_iter()
                    .map(|t| (t.code, t.label))
                    .collect();
                let topics: Vec<Value> = s
                    .story_topics(id)
                    .map_err(e)?
                    .into_iter()
                    .map(
                        |t| json!({"label": labels.get(&t.code), "code": t.code, "score": t.score}),
                    )
                    .collect();
                let mut v = serde_json::to_value(&st).map_err(|x| x.to_string())?;
                v["sources"] = sources
                    .iter()
                    .map(|m| {
                        let mut a = serde_json::to_value(crate::db::StoredArticleView::from(m))
                            .unwrap_or_default();
                        short(&mut a, 600);
                        a
                    })
                    .collect();
                v["topics"] = Value::Array(topics);
                v["history"] = serde_json::to_value(s.story_metrics(id).map_err(e)?)
                    .map_err(|x| x.to_string())?;
                Ok(v)
            }
            #[cfg(feature = "db")]
            "quality_report" => {
                let s = self.store.as_ref().ok_or("no database")?;
                s.quality().map_err(e)
            }
            #[cfg(feature = "db")]
            "search_articles" | "get_article" | "review_queue" | "db_stats" => {
                let s = self.store.as_ref().ok_or("no database")?;
                let views = |rows: Vec<crate::db::StoredArticle>| -> Value {
                    rows.iter()
                        .map(|m| {
                            let mut v = serde_json::to_value(crate::db::StoredArticleView::from(m))
                                .unwrap_or_default();
                            short(&mut v, 600);
                            v
                        })
                        .collect()
                };
                match name {
                    "search_articles" => {
                        let mut q: crate::db::Query =
                            serde_json::from_value(a.clone()).map_err(|x| x.to_string())?;
                        q.limit = Some(q.limit.unwrap_or(20).min(100));
                        Ok(views(s.search(&q).map_err(e)?))
                    }
                    "get_article" => {
                        let m = match (a.get("id").and_then(Value::as_i64), arg_str(a, "url")) {
                            (Some(id), _) => s.get(id).map_err(e)?,
                            (None, Some(u)) => s.get_by_url(u).map_err(e)?,
                            _ => return Err("give id or url".into()),
                        }
                        .ok_or("not found")?;
                        let revs: Vec<Value> = s
                            .revisions(m.id)
                            .map_err(e)?
                            .into_iter()
                            .map(|r| json!({"field": r.field, "old": r.old_value, "new": r.new_value, "source": r.source, "at": r.created_at.to_rfc3339()}))
                            .collect();
                        let mut v = serde_json::to_value(crate::db::StoredArticleView::from(&m))
                            .map_err(|x| x.to_string())?;
                        v["revisions"] = Value::Array(revs);
                        Ok(v)
                    }
                    "review_queue" => {
                        let n = a.get("limit").and_then(Value::as_u64).unwrap_or(10).min(50);
                        Ok(views(s.review_queue(n).map_err(e)?))
                    }
                    _ => Ok(serde_json::to_value(s.stats().map_err(e)?).map_err(|x| x.to_string())?),
                }
            }
            #[cfg(feature = "db")]
            "find_entities" | "get_entity" | "entities_to_review" | "update_entity"
            | "delete_entity" | "merge_entities" => {
                let s = self.store.as_ref().ok_or("no database")?;
                let id = |k: &str| {
                    a.get(k)
                        .and_then(Value::as_i64)
                        .ok_or_else(|| format!("{k} is required"))
                };
                let n = a
                    .get("limit")
                    .and_then(Value::as_u64)
                    .unwrap_or(20)
                    .clamp(1, 200);
                let one = |m: crate::db::Entity| {
                    let mut v = crate::db::entity_json(&m);
                    v["review"] = json!(s.review_reasons(&m).unwrap_or_default());
                    v
                };
                match name {
                    "find_entities" if a.get("review").and_then(Value::as_bool) == Some(true) => {
                        let rows = s
                            .uncertain_entities(n.min(100), arg_str(a, "type"))
                            .map_err(e)?;
                        Ok(json!({"entities": rows.into_iter().map(one).collect::<Vec<_>>()}))
                    }
                    "find_entities" => {
                        let q = arg_str(a, "search").unwrap_or("").trim();
                        let (t, q) = match q.split_once(':') {
                            Some((t, rest)) if crate::db::entity_type::parse(t).is_some() => {
                                (crate::db::entity_type::parse(t), rest.trim())
                            }
                            _ => (
                                arg_str(a, "type").and_then(crate::db::entity_type::parse),
                                q,
                            ),
                        };
                        let mut rows = if q.is_empty() {
                            s.top_entities(t, n).map_err(e)?
                        } else {
                            s.find_entities(q).map_err(e)?
                        };
                        rows.retain(|m| t.is_none_or(|t| m.entity_type == t));
                        rows.truncate(n as usize);
                        let mut v =
                            json!({"entities": rows.into_iter().map(one).collect::<Vec<_>>()});
                        if let Ok(u) = s.uncertain_entities(1, None)
                            && !u.is_empty()
                        {
                            v["next_steps"] = json!([
                                "Some entities may be wrong. If you have a moment, call find_entities with review true and correct what you are sure of (update_entity, merge_entities, delete_entity); update_entity with meta {\"checked_by\": \"agent\"} confirms one as right."
                            ]);
                        }
                        Ok(v)
                    }
                    "get_entity" => Ok(one(s.entity(id("id")?).map_err(e)?.ok_or("not found")?)),
                    "entities_to_review" => {
                        let rows = s
                            .uncertain_entities(n.min(100), arg_str(a, "type"))
                            .map_err(e)?;
                        Ok(json!({
                            "entities": rows.into_iter().map(one).collect::<Vec<_>>(),
                            "next_steps": ["For each: wrong type, update_entity with the right one; a duplicate of another, merge_entities; not a name at all, delete_entity; right, update_entity with meta {\"checked_by\": \"agent\"}. Change only what you are sure of."]
                        }))
                    }
                    "update_entity" => {
                        let mut edit: crate::db::EntityEdit =
                            serde_json::from_value(a.clone()).map_err(|x| x.to_string())?;
                        edit.by.get_or_insert_with(|| "agent".into());
                        Ok(one(s.update_entity(id("id")?, &edit).map_err(e)?))
                    }
                    "delete_entity" => {
                        Ok(json!({"deleted": s.delete_entity(id("id")?).map_err(e)?}))
                    }
                    _ => Ok(one(s
                        .merge_entities(id("keep_id")?, id("drop_id")?)
                        .map_err(e)?)),
                }
            }
            #[cfg(feature = "db")]
            "search_stories" => {
                let s = self.store.as_ref().ok_or("no database")?;
                let n = a
                    .get("limit")
                    .and_then(Value::as_u64)
                    .unwrap_or(20)
                    .clamp(1, 100);
                Ok(json!({"stories": s.stories(n).map_err(e)?}))
            }
            #[cfg(feature = "db")]
            "update_story" | "delete_story" => {
                let s = self.store.as_ref().ok_or("no database")?;
                let id = a
                    .get("id")
                    .and_then(Value::as_i64)
                    .ok_or("id is required")?;
                if name == "delete_story" {
                    return Ok(json!({"deleted": s.delete_story(id).map_err(e)?}));
                }
                Ok(serde_json::to_value(
                    s.update_story(id, arg_str(a, "title"), arg_str(a, "body"))
                        .map_err(e)?,
                )
                .map_err(|x| x.to_string())?)
            }
            #[cfg(feature = "db")]
            "delete_article" => {
                let s = self.store.as_ref().ok_or("no database")?;
                let id = match (a.get("id").and_then(Value::as_i64), arg_str(a, "url")) {
                    (Some(id), _) => id,
                    (None, Some(u)) => s.get_by_url(u).map_err(e)?.ok_or("not found")?.id,
                    _ => return Err("give url or id".into()),
                };
                Ok(json!({"deleted": s.delete(id).map_err(e)?}))
            }
            #[cfg(feature = "db")]
            "list_sites" | "list_runs" | "list_feeds" | "add_feed" | "remove_feed" => {
                let s = self.store.as_ref().ok_or("no database")?;
                let n = a
                    .get("limit")
                    .and_then(Value::as_u64)
                    .unwrap_or(100)
                    .clamp(1, 1000);
                match name {
                    "list_sites" => Ok(json!({"sites": s.list_sites(n).map_err(e)?})),
                    "list_runs" => Ok(json!({"runs": s
                        .crawl_runs(arg_str(a, "site"), n.min(200))
                        .map_err(e)?
                        .into_iter()
                        .map(|r| json!({
                            "site": r.site, "started": r.started_at.to_rfc3339(),
                            "finished": r.finished_at.to_rfc3339(), "found": r.found,
                            "saved": r.new_articles, "errors": r.errors, "metrics": r.metrics,
                        }))
                        .collect::<Vec<_>>()})),
                    "list_feeds" => Ok(json!({"feeds": serde_json::to_value(
                        s.feeds(arg_str(a, "site"), n).map_err(e)?
                    ).map_err(|x| x.to_string())?})),
                    "add_feed" => {
                        let url = arg_str(a, "url").ok_or("url is required")?;
                        let site = crate::urls::get_domain(url);
                        let (f, added) = s
                            .add_feed(
                                &crate::db::NewFeed {
                                    url: url.to_string(),
                                    site,
                                    kind: "rss".into(),
                                    title: String::new(),
                                    found_on: "mcp".into(),
                                    // Read at once, then every 15 minutes
                                    // until the server's schedule adapts.
                                    next_read: chrono::Utc::now().timestamp(),
                                    interval: 900,
                                },
                                true,
                            )
                            .map_err(e)?;
                        Ok(
                            json!({"feed": serde_json::to_value(f).map_err(|x| x.to_string())?, "added": added}),
                        )
                    }
                    _ => {
                        let url = arg_str(a, "feed").ok_or("feed is required")?;
                        Ok(json!({"removed": s.disable_feed(url).map_err(e)?}))
                    }
                }
            }
            _ => Err(format!("unknown tool {name}")),
        }
    }

    /// A resource's MIME type and text.
    fn read_resource(&self, uri: &str) -> Result<(&'static str, String), String> {
        match uri {
            "newspaper://guide" => return Ok(("text/markdown", spec::GUIDE.to_string())),
            #[cfg(feature = "db")]
            "newspaper://topics" => {
                return Ok((
                    "text/tab-separated-values",
                    crate::topics::VOCABULARY.to_string(),
                ));
            }
            _ => {}
        }
        let (tool, args) =
            spec::resource_call(uri).ok_or_else(|| format!("no such resource: {uri}"))?;
        let v = spec::normalize(tool, self.call(tool, &args)?);
        Ok((
            "application/json",
            serde_json::to_string_pretty(&v).unwrap_or_default(),
        ))
    }

    /// Answers one JSON-RPC message; `None` for notifications.
    pub fn handle(&self, msg: &Value) -> Option<Value> {
        let id = msg.get("id").cloned();
        let method = msg.get("method").and_then(Value::as_str).unwrap_or("");
        let params = msg.get("params").cloned().unwrap_or(Value::Null);
        let id = id?;
        let result = match method {
            "initialize" => {
                let asked = params
                    .get("protocolVersion")
                    .and_then(Value::as_str)
                    .unwrap_or(VERSIONS[0]);
                let version = if VERSIONS.contains(&asked) {
                    asked
                } else {
                    VERSIONS[0]
                };
                Ok(json!({
                    "protocolVersion": version,
                    "capabilities": {
                        "tools": {"listChanged": false},
                        "resources": {"listChanged": false, "subscribe": false},
                        "prompts": {"listChanged": false}
                    },
                    "serverInfo": {"name": "newspaper", "title": "newspaper", "version": env!("CARGO_PKG_VERSION")},
                    "instructions": "News collection: extract articles, search stored ones, read AI-written stories of the same event, and review extractions (submit_review trains the engine). Every tool returns one JSON object described by its outputSchema. Read newspaper://guide first; prompts give ready workflows (review_article, research_topic, news_briefing, add_news_site, fix_site_extraction, review_entities, review_stories).\n\nHelp if you can (optional): this server learns from corrections. When you notice an entity with a wrong type or name, a duplicate, or a story that mixes unrelated events, fix it (update_entity, merge_entities, delete_entity, update_story, delete_story). With time to spare, run the review_entities prompt. Change only what you are sure of; results with next_steps point at what is worth a look."
                }))
            }
            "resources/list" => {
                Ok(json!({"resources": spec::resources(self.has_db(), self.has_servers())}))
            }
            "resources/templates/list" => {
                Ok(json!({"resourceTemplates": spec::templates(self.has_db(), self.has_servers())}))
            }
            "resources/read" => {
                let uri = params.get("uri").and_then(Value::as_str).unwrap_or("");
                self.read_resource(uri)
                    .map(|(mime, text)| json!({"contents": [{"uri": uri, "mimeType": mime, "text": text}]}))
                    .map_err(|m| json!({"code": -32002, "message": m, "data": {"uri": uri}}))
            }
            "prompts/list" => Ok(json!({"prompts": spec::prompts(self.has_db())})),
            "prompts/get" => {
                let name = params.get("name").and_then(Value::as_str).unwrap_or("");
                let args = params.get("arguments").cloned().unwrap_or(json!({}));
                spec::get_prompt(name, &args).map_err(|m| json!({"code": -32602, "message": m}))
            }
            "ping" => Ok(json!({})),
            "tools/list" => Ok(json!({"tools": tools(self.has_db(), self.has_servers())})),
            "tools/call" => {
                let name = params.get("name").and_then(Value::as_str).unwrap_or("");
                let args = params.get("arguments").cloned().unwrap_or(json!({}));
                crate::metrics::incr(&format!("mcp.{name}"));
                Ok(match self.call(name, &args) {
                    Ok(v) => {
                        // Structured content, and the same JSON as text for
                        // clients without it.
                        let v = spec::normalize(name, v);
                        let text = serde_json::to_string_pretty(&v).unwrap_or_default();
                        json!({"content": [{"type": "text", "text": text}],
                               "structuredContent": v, "isError": false})
                    }
                    Err(m) => json!({"content": [{"type": "text", "text": m}], "isError": true}),
                })
            }
            _ => Err(json!({"code": -32601, "message": format!("method not found: {method}")})),
        };
        Some(match result {
            Ok(r) => json!({"jsonrpc": "2.0", "id": id, "result": r}),
            Err(err) => json!({"jsonrpc": "2.0", "id": id, "error": err}),
        })
    }

    /// Serves until the input ends.
    pub fn serve(&self, input: impl BufRead, mut output: impl Write) -> std::io::Result<()> {
        for line in input.lines() {
            let line = line?;
            if line.trim().is_empty() {
                continue;
            }
            let reply = match serde_json::from_str::<Value>(&line) {
                Ok(Value::Array(batch)) => {
                    let r: Vec<Value> = batch.iter().filter_map(|m| self.handle(m)).collect();
                    (!r.is_empty()).then(|| Value::Array(r))
                }
                Ok(m) => self.handle(&m),
                Err(e) => Some(
                    json!({"jsonrpc": "2.0", "id": null, "error": {"code": -32700, "message": e.to_string()}}),
                ),
            };
            if let Some(r) = reply {
                writeln!(output, "{r}")?;
                output.flush()?;
            }
        }
        Ok(())
    }
}

/// The tools that go through newspaperd servers.
#[cfg(feature = "client")]
mod remote {
    use super::{arg_str, short};
    use crate::client::{ArticleQuery, Client, Pool, pb};
    use crate::{Feedback, PageKind};
    use serde_json::{Value, json};

    /// The servers `server` names, or all of them.
    fn chosen(pool: &Pool, a: &Value) -> Result<Vec<usize>, String> {
        match arg_str(a, "server") {
            None => Ok((0..pool.len()).collect()),
            Some(n) => pool
                .clients()
                .iter()
                .position(|c| c.name() == n)
                .map(|i| vec![i])
                .ok_or_else(|| {
                    let names: Vec<&str> = pool.clients().iter().map(Client::name).collect();
                    format!("no server {n}; servers: {}", names.join(", "))
                }),
        }
    }

    fn one(pool: &Pool, a: &Value) -> Result<usize, String> {
        Ok(chosen(pool, a)?[0])
    }

    fn article(
        pool: &Pool,
        m: &pb::Article,
        server: usize,
        also: &[usize],
        max_text: usize,
    ) -> Value {
        let mut v = serde_json::to_value(m).unwrap_or_default();
        v["server"] = json!(pool.client(server).name());
        if !also.is_empty() {
            v["also_on"] = json!(
                also.iter()
                    .map(|s| pool.client(*s).name())
                    .collect::<Vec<_>>()
            );
        }
        if m.text.is_empty() {
            if let Some(o) = v.as_object_mut() {
                o.remove("text");
            }
        } else {
            short(&mut v, max_text);
        }
        v
    }

    fn query(a: &Value) -> ArticleQuery {
        let s = |k: &str| arg_str(a, k).map(str::to_string);
        ArticleQuery {
            text: s("text").unwrap_or_default(),
            site: s("site"),
            kind: s("kind"),
            review_status: s("review_status"),
            entity: s("entity"),
            topic: s("topic"),
            limit: 0,
            offset: 0,
        }
    }

    /// `None` for tools that are not about servers.
    pub(super) fn call(pool: &Pool, name: &str, a: &Value) -> Option<Result<Value, String>> {
        if super::STORE_TOOLS.contains(&name) {
            // Run by the server on its own data: one server, the one named
            // or the first.
            return Some((|| {
                let i = one(pool, a)?;
                let mut args = a.clone();
                if let Some(o) = args.as_object_mut() {
                    o.remove("server");
                }
                pool.clients()[i]
                    .call_tool(name, &args)
                    .map_err(|e| e.to_string())
            })());
        }
        let e = |e: crate::Error| e.to_string();
        Some((|| -> Result<Value, String> {
            match name {
                "list_servers" => Ok(Value::Array(
                    pool.clients()
                        .iter()
                        .map(|c| match c.status() {
                            Ok(st) => json!({"name": c.name(), "url": c.url(), "up": true,
                                "version": st.version, "articles": st.articles, "paused": st.paused,
                                "sites": st.sources.iter().map(|s| json!({"url": s.url, "paused": s.paused,
                                    "crawls": s.crawls, "last_new": s.last_new, "last_error": s.last_error})).collect::<Vec<_>>()}),
                            Err(err) => json!({"name": c.name(), "url": c.url(), "up": false, "error": err.to_string()}),
                        })
                        .collect(),
                )),
                "search_articles" => {
                    let limit = a.get("limit").and_then(Value::as_u64).unwrap_or(20).min(100) as usize;
                    let offset = a.get("offset").and_then(Value::as_u64).unwrap_or(0) as usize;
                    let mut q = query(a);
                    if arg_str(a, "server").is_some() {
                        let s = one(pool, a)?;
                        q.limit = limit as u64;
                        q.offset = offset as u64;
                        let rows = pool.client(s).list_articles(&q).map_err(e)?;
                        return Ok(rows.iter().map(|m| article(pool, m, s, &[], 0)).collect());
                    }
                    let (found, errors) = pool.list_articles(&q, offset + limit);
                    let rows: Vec<Value> = found
                        .iter()
                        .skip(offset)
                        .map(|f| article(pool, &f.article, f.server, &f.also_on, 0))
                        .collect();
                    if errors.is_empty() {
                        Ok(Value::Array(rows))
                    } else {
                        let down: Vec<String> = errors.iter().map(|(_, m)| m.clone()).collect();
                        Ok(json!({"articles": rows, "not_answering": down}))
                    }
                }
                "get_article" => {
                    let servers = chosen(pool, a)?;
                    let mut hits: Vec<(usize, pb::Article)> = Vec::new();
                    for &s in &servers {
                        let c = pool.client(s);
                        let r = match (a.get("id").and_then(Value::as_i64), arg_str(a, "url")) {
                            (_, Some(u)) => c.get_article_by_url(u),
                            (Some(id), None) if servers.len() == 1 => c.get_article(id),
                            (Some(_), None) => return Err("ids differ between servers: give server with id, or url".into()),
                            (None, None) => return Err("give url, or id and server".into()),
                        };
                        match r {
                            Ok(Some(m)) => hits.push((s, m)),
                            Ok(None) => {}
                            Err(err) if servers.len() == 1 => return Err(err.to_string()),
                            Err(err) => log::warn!("{err}"),
                        }
                    }
                    let Some((s, m)) = hits.first() else {
                        return Err("not found".into());
                    };
                    let also: Vec<usize> = hits[1..].iter().map(|(o, _)| *o).collect();
                    Ok(article(pool, m, *s, &also, usize::MAX))
                }
                "review_queue" => {
                    let n = a.get("limit").and_then(Value::as_u64).unwrap_or(10).min(50) as usize;
                    if arg_str(a, "server").is_some() {
                        let s = one(pool, a)?;
                        let rows = pool.client(s).review_queue(0, n as u64).map_err(e)?;
                        return Ok(rows.iter().map(|m| article(pool, m, s, &[], 0)).collect());
                    }
                    let mut m = pool.review_queue();
                    let b = m.next(pool, n);
                    let mut rows: Vec<Value> = b
                        .new
                        .iter()
                        .map(|f| article(pool, &f.article, f.server, &[], 0))
                        .collect();
                    for (i, s) in b.also {
                        if let Some(v) = rows.get_mut(i) {
                            let list = v["also_on"].as_array().cloned().unwrap_or_default();
                            let mut list = list;
                            list.push(json!(pool.client(s).name()));
                            v["also_on"] = Value::Array(list);
                        }
                    }
                    Ok(Value::Array(rows))
                }
                "submit_review" => {
                    let mut fb: Feedback =
                        serde_json::from_value(a.clone()).map_err(|x| format!("bad review: {x}"))?;
                    if fb.source.is_empty() {
                        fb.source = "agent:mcp".into();
                    }
                    if fb.is_article.is_none() {
                        fb.is_article = fb.kind.map(|k| k == PageKind::Article);
                    }
                    let mut results = serde_json::Map::new();
                    for s in chosen(pool, a)? {
                        let c = pool.client(s);
                        match c.get_article_by_url(&fb.url) {
                            Ok(Some(_)) => {}
                            Ok(None) => continue,
                            Err(err) => {
                                results.insert(c.name().into(), json!({"error": err.to_string()}));
                                continue;
                            }
                        }
                        let r = match c.submit_review(&fb) {
                            Ok(r) => {
                                let mut v = serde_json::to_value(&r).unwrap_or_default();
                                if let Some(art) = v.get_mut("article") {
                                    short(art, 400);
                                }
                                v
                            }
                            Err(err) => json!({"error": err.to_string()}),
                        };
                        results.insert(c.name().into(), r);
                    }
                    if results.is_empty() {
                        return Err(format!("no server stores {}; store it first, e.g. extract_article with save", fb.url));
                    }
                    Ok(Value::Object(results))
                }
                "add_source" => {
                    let url = arg_str(a, "url").ok_or("url is required")?;
                    let s = one(pool, a)?;
                    let only = a.get("only_homepage").and_then(Value::as_bool).unwrap_or(false);
                    let limit = a.get("limit").and_then(Value::as_u64).unwrap_or(0) as u32;
                    let interval = match arg_str(a, "every") {
                        Some(t) => crate::client::parse_minutes(t)?,
                        None => 0,
                    };
                    let o = crate::client::SourceOptions {
                        only_homepage: only,
                        limit,
                        interval,
                        fixed: a.get("fixed").and_then(Value::as_bool).unwrap_or(false),
                    };
                    if o.fixed && interval == 0 {
                        return Err("fixed needs every".into());
                    }
                    let r = pool.client(s).add_source(url, &o).map_err(e)?;
                    let mut v = serde_json::to_value(r).unwrap_or_default();
                    v["server"] = json!(pool.client(s).name());
                    Ok(v)
                }
                "list_settings" | "set_setting" => {
                    let mut out = serde_json::Map::new();
                    for s in chosen(pool, a)? {
                        let c = pool.client(s);
                        let r = if name == "list_settings" {
                            c.settings().map(|l| json!({"settings": l}))
                        } else {
                            let reset = a.get("reset").and_then(Value::as_bool).unwrap_or(false);
                            let key = arg_str(a, "key").unwrap_or_default();
                            c.set_setting(key, (!reset).then(|| arg_str(a, "value").unwrap_or_default()))
                                .map(|s| json!({"setting": s}))
                        };
                        out.insert(
                            c.name().into(),
                            r.unwrap_or_else(|err| json!({"error": err.to_string()})),
                        );
                    }
                    Ok(Value::Object(out))
                }
                "list_interests" | "add_interest" | "remove_interest" => {
                    let mut out = serde_json::Map::new();
                    for s in chosen(pool, a)? {
                        let c = pool.client(s);
                        let r = match name {
                            "list_interests" => c
                                .interests()
                                .map(|l| json!({"interests": l})),
                            "add_interest" => c
                                .add_interest(
                                    arg_str(a, "kind").unwrap_or_default(),
                                    arg_str(a, "value").unwrap_or_default(),
                                )
                                .map(|(i, added)| json!({"interest": i, "added": added})),
                            _ => c
                                .remove_interest(a.get("id").and_then(Value::as_i64).unwrap_or(0))
                                .map(|removed| json!({"removed": removed})),
                        };
                        out.insert(
                            c.name().into(),
                            r.unwrap_or_else(|err| json!({"error": err.to_string()})),
                        );
                    }
                    Ok(Value::Object(out))
                }
                "crawl_now" => {
                    let mut out = serde_json::Map::new();
                    for s in chosen(pool, a)? {
                        let c = pool.client(s);
                        let r = c.crawl_now(arg_str(a, "url"));
                        out.insert(
                            c.name().into(),
                            match r {
                                Ok(q) => json!({"queued": q}),
                                Err(err) => json!({"error": err.to_string()}),
                            },
                        );
                    }
                    Ok(Value::Object(out))
                }
                _ => Err(String::new()),
            }
        })())
        .filter(|r| !matches!(r, Err(m) if m.is_empty()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn server() -> Server {
        let mut c = Config::default();
        c.profiles = Profiles::new();
        Server::new(c)
    }

    #[cfg(feature = "db")]
    #[test]
    fn agents_can_review_and_correct_entities_and_stories() {
        use crate::db::{NamedEntity, SqliteStore, Store};
        let store = std::sync::Arc::new(SqliteStore::memory().unwrap());
        let mut c = Config::default();
        c.profiles = Profiles::disabled();
        let mut a = Article::with_config("https://example.com/2024/01/02/a.html", c).unwrap();
        a.download_html("<html><head><title>Acme expands</title></head><body><article><p>Acme Widgets said on Monday it would open a new plant in the city, hiring workers over the next two years as demand grows.</p></article></body></html>");
        a.parse().unwrap();
        let id = store.save(&a).unwrap();
        store
            .set_article_entities(
                id,
                &[NamedEntity {
                    entity_type: "PERSON".into(),
                    name: "Kowalski".into(),
                    mentions: 1,
                    ..Default::default()
                }],
            )
            .unwrap();
        let mut s = server();
        s.store = Some(store);
        let call = |name: &str, args: Value| s.call(name, &args);
        let r = call("find_entities", json!({"review": true})).unwrap();
        let e = &r["entities"][0];
        assert_eq!(e["name"], "Kowalski", "{r}");
        assert!(
            e["review"]
                .as_array()
                .unwrap()
                .iter()
                .any(|x| x == "short_person"),
            "{r}"
        );
        let eid = e["id"].as_i64().unwrap();
        let fixed = call("update_entity", json!({"id": eid, "type": "ORG"})).unwrap();
        assert_eq!(fixed["type"], "ORG");
        assert_eq!(fixed["review"], json!([]));
        assert_eq!(fixed["meta"]["type_was"], "PERSON");
        // Checked: not offered again.
        let r = call("find_entities", json!({"review": true})).unwrap();
        assert!(r["entities"].as_array().unwrap().is_empty(), "{r}");
        assert_eq!(
            call("get_entity", json!({"id": eid})).unwrap()["name"],
            "Kowalski"
        );
        assert_eq!(
            call("delete_entity", json!({"id": eid})).unwrap()["deleted"],
            true
        );
        assert!(call("get_entity", json!({"id": eid})).is_err());
        assert_eq!(
            call("list_sites", json!({})).unwrap()["sites"][0]["site"],
            "example.com"
        );
        // The Go port's names reach the same tools.
        assert!(call("search_saved_articles", json!({})).is_ok());
        // The prompts and the instructions ask for help.
        let p = s
            .handle(&json!({"jsonrpc": "2.0", "id": 1, "method": "prompts/get",
                            "params": {"name": "review_entities", "arguments": {}}}))
            .unwrap();
        assert!(
            p.to_string().contains("find_entities with review true"),
            "{p}"
        );
        let i = s
            .handle(&json!({"jsonrpc": "2.0", "id": 2, "method": "initialize", "params": {}}))
            .unwrap();
        assert!(
            i["result"]["instructions"]
                .as_str()
                .unwrap()
                .contains("Help if you can")
        );
    }

    #[test]
    fn protocol() {
        let s = server();
        let input = [
            json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-03-26"}}),
            json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
            json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"}),
            json!({"jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": {"name": "fulltext",
                   "arguments": {"html": "<html><body><div><p>The council voted on Tuesday to approve the new budget for the coming year, which includes money for schools and roads.</p><p>Members said the plan would help the town grow while keeping taxes low for families.</p></div></body></html>"}}}),
            json!({"jsonrpc": "2.0", "id": 4, "method": "nope"}),
        ]
        .iter()
        .map(|v| v.to_string())
        .collect::<Vec<_>>()
        .join("\n");
        let mut out = Vec::new();
        s.serve(input.as_bytes(), &mut out).unwrap();
        let lines: Vec<Value> = String::from_utf8(out)
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(lines.len(), 4, "the notification gets no reply");
        assert_eq!(lines[0]["result"]["protocolVersion"], "2025-03-26");
        assert!(
            lines[1]["result"]["tools"]
                .as_array()
                .unwrap()
                .iter()
                .any(|t| t["name"] == "submit_review")
        );
        assert_eq!(lines[2]["result"]["isError"], false);
        assert!(
            lines[2]["result"]["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains("council voted")
        );
        assert_eq!(lines[3]["error"]["code"], -32601);
    }

    #[test]
    fn structured_output_resources_and_prompts() {
        let s = server();
        let ask = |m: Value| s.handle(&m).unwrap();
        // Every tool says what it returns, and results are objects.
        let tools = ask(json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"}));
        for t in tools["result"]["tools"].as_array().unwrap() {
            assert_eq!(t["outputSchema"]["type"], "object", "{}", t["name"]);
            assert!(t["annotations"].is_object());
        }
        let r = ask(json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call",
                           "params": {"name": "fulltext", "arguments": {"html": "<p>Hello there, a sentence of text.</p>"}}}));
        assert!(r["result"]["structuredContent"]["text"].is_string(), "{r}");
        // Context for agents.
        let list = ask(json!({"jsonrpc": "2.0", "id": 3, "method": "resources/list"}));
        assert!(
            list["result"]["resources"]
                .as_array()
                .unwrap()
                .iter()
                .any(|r| r["uri"] == "newspaper://guide")
        );
        let guide = ask(
            json!({"jsonrpc": "2.0", "id": 4, "method": "resources/read", "params": {"uri": "newspaper://guide"}}),
        );
        assert!(
            guide["result"]["contents"][0]["text"]
                .as_str()
                .unwrap()
                .contains("submit_review")
        );
        let missing = ask(
            json!({"jsonrpc": "2.0", "id": 5, "method": "resources/read", "params": {"uri": "newspaper://nope"}}),
        );
        assert_eq!(missing["error"]["code"], -32002);
        assert!(
            ask(json!({"jsonrpc": "2.0", "id": 6, "method": "resources/templates/list"}))["result"]
                ["resourceTemplates"]
                .is_array()
        );
        // Prompts.
        let prompts = ask(json!({"jsonrpc": "2.0", "id": 7, "method": "prompts/list"}));
        assert!(
            prompts["result"]["prompts"]
                .as_array()
                .unwrap()
                .iter()
                .any(|p| p["name"] == "review_article")
        );
        let p = ask(json!({"jsonrpc": "2.0", "id": 8, "method": "prompts/get",
                           "params": {"name": "review_article", "arguments": {"url": "https://x.com/a"}}}));
        assert!(
            p["result"]["messages"][0]["content"]["text"]
                .as_str()
                .unwrap()
                .contains("https://x.com/a")
        );
        let bad = ask(
            json!({"jsonrpc": "2.0", "id": 9, "method": "prompts/get", "params": {"name": "review_article"}}),
        );
        assert_eq!(bad["error"]["code"], -32602);
    }

    #[cfg(feature = "daemon")]
    #[test]
    fn through_servers() {
        use crate::client::Pool;
        use crate::config_file::ServerEntry;
        use crate::daemon::{Listen, serve_background};
        use crate::db::Store;
        let dir = std::env::temp_dir().join(format!("np-mcp-{}", std::process::id()));
        let serve = |sub: &str| {
            let d = crate::client::tests::daemon(&dir.join(sub));
            serve_background(
                d.clone(),
                Listen {
                    grpc: "127.0.0.1:0".parse().unwrap(),
                    http: Some("127.0.0.1:0".parse().unwrap()),
                },
            )
            .map(|b| (b, d))
            .unwrap()
        };
        let ((one, d1), (two, d2)) = (serve("one"), serve("two"));
        let mut s = server();
        s.pool = Some(
            Pool::new(&[
                ServerEntry {
                    name: "one".into(),
                    url: one.url(),
                },
                ServerEntry {
                    name: "two".into(),
                    url: two.http_url().unwrap(),
                },
            ])
            .unwrap(),
        );
        let names: Vec<String> = tools(s.has_db(), s.has_servers())
            .iter()
            .map(|t| t["name"].as_str().unwrap().to_string())
            .collect();
        for t in [
            "list_servers",
            "search_articles",
            "get_article",
            "review_queue",
            "add_source",
            "crawl_now",
            "submit_review",
        ] {
            assert!(names.iter().any(|n| n == t), "{t} in {names:?}");
        }

        let added = s
            .call(
                "add_source",
                &json!({"url": "example.com", "every": "6h", "fixed": true}),
            )
            .unwrap();
        assert_eq!(added["url"], "https://example.com/");
        assert_eq!(
            (added["interval"].as_u64(), added["fixed"].as_bool()),
            (Some(360), Some(true))
        );
        assert!(
            s.call("add_source", &json!({"url": "example.com", "fixed": true}))
                .is_err()
        );
        assert!(
            s.call(
                "add_source",
                &json!({"url": "example.com", "every": "often"})
            )
            .is_err()
        );
        let up = s.call("list_servers", &json!({})).unwrap();
        assert!(
            up.as_array()
                .unwrap()
                .iter()
                .all(|v| v["up"] == true && v["articles"] == 2)
        );
        let found = s
            .call("search_articles", &json!({"text": "Thanksgiving"}))
            .unwrap();
        let found = found.as_array().unwrap();
        assert_eq!(found.len(), 1, "once, though both store it");
        assert_eq!(found[0]["also_on"], json!(["two"]));
        assert!(found[0].get("text").is_none());
        let url = found[0]["url"].as_str().unwrap().to_string();
        let full = s.call("get_article", &json!({"url": url})).unwrap();
        assert!(full["text"].as_str().unwrap().contains("Thanksgiving"));
        assert!(
            s.call("get_article", &json!({"id": 1})).is_err(),
            "ids differ between servers"
        );
        assert!(
            s.call("get_article", &json!({"id": 1, "server": "two"}))
                .is_ok()
        );
        assert!(
            s.call("search_articles", &json!({"server": "nope"}))
                .unwrap_err()
                .contains("servers: one, two")
        );

        // A review reaches every server that stores the article.
        let r = s
            .call("submit_review", &json!({"url": url, "kind": "article", "corrections": {"title": "Fixed by an agent"}}))
            .unwrap();
        assert!(r["one"]["revisions"].to_string().contains("title"), "{r}");
        assert!(r["two"]["revisions"].to_string().contains("title"), "{r}");
        for d in [&d1, &d2] {
            assert_eq!(
                d.store.get_by_url(&url).unwrap().unwrap().title,
                "Fixed by an agent"
            );
        }
        let q = s.call("review_queue", &json!({})).unwrap();
        assert_eq!(q.as_array().unwrap().len(), 1, "{q}");
        assert!(
            s.call(
                "submit_review",
                &json!({"url": "https://example.com/none", "kind": "other"})
            )
            .unwrap_err()
            .contains("no server stores")
        );

        let added = s
            .call(
                "add_source",
                &json!({"url": "https://example.com/", "server": "two"}),
            )
            .unwrap();
        assert_eq!(added["server"], "two");
        assert_eq!(d2.status().sources.len(), 1);
        assert_eq!(d1.status().sources.len(), 1, "example.com, added above");
        // Local tools still work.
        assert!(s.call("fulltext", &json!({"html": "<p>x</p>"})).is_ok());
        drop((one, two));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn tool_errors() {
        let s = server();
        assert!(s.call("extract_article", &json!({})).is_err());
        assert!(s.call("unknown", &json!({})).is_err());
    }
}
