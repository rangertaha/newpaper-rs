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

use crate::{Article, Config, Feedback, Profiles};

mod spec;

/// Protocol versions this server speaks, newest first.
const VERSIONS: &[&str] = &["2025-06-18", "2025-03-26", "2024-11-05"];

/// What the tools work with.
pub struct Server {
    pub config: Config,
    #[cfg(feature = "db")]
    pub store: Option<Box<dyn crate::db::Store>>,
    /// The newspaperd servers: stored articles, reviews and crawls go to
    /// them.
    #[cfg(feature = "client")]
    pub pool: Option<crate::client::Pool>,
    /// News search providers, for `discover`.
    pub providers: Vec<crate::providers::Configured>,
}

fn schema(props: Value, required: &[&str]) -> Value {
    json!({"type": "object", "properties": props, "required": required})
}

fn tools(with_db: bool, with_servers: bool, providers: &[String]) -> Vec<Value> {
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
    if !providers.is_empty() {
        let mut props = json!({
            "query": {"type": "string", "description": "Words to search for; empty for the top stories."},
            "providers": {"type": "array", "items": {"type": "string", "enum": providers},
                          "description": "Providers to use (default: those enabled)."},
            "language": {"type": "string", "description": "Language code, e.g. en."},
            "country": {"type": "string", "description": "Country code, e.g. US."},
            "limit": {"type": "integer", "description": "Most results per provider (default 30)."},
            "sites": {"type": "boolean", "description": "Return the news sites found instead of the articles."}});
        let mut about = "Find news with search providers (Google News and plugins): articles, or the news sites they are on.".to_string();
        if with_servers {
            props["add"] = json!({"type": "boolean", "description": "Send the articles to a server, which stores them and crawls their sites from then on."});
            props["server"] = json!({"type": "string", "description": "Server to send them to (default: the first)."});
            about.push_str(
                " With add, a server stores the articles and crawls their sites from then on.",
            );
        }
        t.push(
            json!({"name": "discover", "description": about, "inputSchema": schema(props, &[])}),
        );
    }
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
            json!({"name": "list_stories", "description": "AI-written stories of groups of articles about the same thing, the newest first, with their metrics.",
                   "inputSchema": schema(json!({"limit": {"type": "integer", "minimum": 1, "maximum": 100, "description": "Most stories (default 20)."}}), &[])}),
            json!({"name": "get_story", "description": "A story with its cited sources, IPTC topics and metrics over time.",
                   "inputSchema": schema(json!({"id": {"type": "integer"}}), &["id"])}),
            json!({"name": "quality_report", "description": "How well the stored data is extracted, as shares (0 to 1) each with what it measures: articles (title, date, authors, full text; no future dates, duplicates or banners), URLs (share of downloaded links that were articles), named entities (share found in their articles' text, junk names) and IPTC topics (coverage, agreement with the URL's section).",
                   "inputSchema": schema(json!({}), &[])}),
            json!({"name": "db_stats", "description": "Counts of stored articles, reviews and crawls.",
                   "inputSchema": schema(json!({}), &[])}),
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
            providers: Vec::new(),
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
        #[cfg(feature = "client")]
        if let Some(pool) = &self.pool
            && let Some(r) = remote::call(pool, name, a)
        {
            return r;
        }
        let e = |e: crate::Error| e.to_string();
        match name {
            "discover" if !self.providers.is_empty() => {
                let q = crate::providers::Search {
                    query: arg_str(a, "query").unwrap_or_default().to_string(),
                    language: arg_str(a, "language").unwrap_or_default().to_string(),
                    country: arg_str(a, "country").unwrap_or_default().to_string(),
                    limit: a
                        .get("limit")
                        .and_then(Value::as_u64)
                        .unwrap_or(30)
                        .min(100) as usize,
                };
                let use_: Vec<String> = a
                    .get("providers")
                    .and_then(Value::as_array)
                    .map(|v| {
                        v.iter()
                            .filter_map(|x| x.as_str().map(String::from))
                            .collect()
                    })
                    .unwrap_or_default();
                let (leads, errors) =
                    crate::providers::search(&self.providers, &use_, &q).map_err(e)?;
                let add = a.get("add").and_then(Value::as_bool).unwrap_or(false);
                let by_site = add || a.get("sites").and_then(Value::as_bool).unwrap_or(false);
                let mut v = if by_site {
                    json!({"sites": crate::providers::sites(&leads)})
                } else {
                    json!({"articles": leads})
                };
                if !errors.is_empty() {
                    v["not_answering"] = json!(
                        errors
                            .iter()
                            .map(|(n, m)| format!("{n}: {m}"))
                            .collect::<Vec<_>>()
                    );
                }
                if add {
                    #[cfg(feature = "client")]
                    {
                        let pool = self.pool.as_ref().ok_or("no server to add the sites to")?;
                        let s = match arg_str(a, "server") {
                            None => 0,
                            Some(n) => pool
                                .clients()
                                .iter()
                                .position(|c| c.name() == n)
                                .ok_or_else(|| format!("no server {n}"))?,
                        };
                        let c = pool.client(s);
                        let mut leads = leads.clone();
                        crate::providers::resolve(&self.providers, &mut leads);
                        let r = c.add_leads(&leads, false).map_err(e)?;
                        v["added_to"] = json!(c.name());
                        v["added"] = serde_json::to_value(&r).unwrap_or_default();
                    }
                    #[cfg(not(feature = "client"))]
                    return Err("no server to add the sites to".into());
                }
                Ok(v)
            }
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
                    "instructions": "News collection: extract articles, search stored ones, read AI-written stories of the same event, and review extractions (submit_review trains the engine). Every tool returns one JSON object described by its outputSchema. Read newspaper://guide first; prompts give ready workflows (review_article, research_topic, news_briefing, add_news_site, fix_site_extraction)."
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
            "tools/list" => {
                use crate::providers::Provider;
                let names: Vec<String> = self
                    .providers
                    .iter()
                    .map(|p| p.name().to_string())
                    .collect();
                Ok(json!({"tools": tools(self.has_db(), self.has_servers(), &names)}))
            }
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
            limit: 0,
            offset: 0,
        }
    }

    /// `None` for tools that are not about servers.
    pub(super) fn call(pool: &Pool, name: &str, a: &Value) -> Option<Result<Value, String>> {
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
        let names: Vec<String> = tools(s.has_db(), s.has_servers(), &["gnews".to_string()])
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
    fn discover_with_providers() {
        let mut s = server();
        s.providers = crate::providers::providers(
            &Config::default(),
            &[crate::config_file::ProviderEntry {
                name: "fake".into(),
                command: Some(r#"printf '{"url":"https://a.example/1","title":"One","publisher":"A"}\n{"url":"https://a.example/2"}\n{"url":"https://b.example/3"}\n'"#.into()),
                ..Default::default()
            }],
        )
        .unwrap();
        let input = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"}).to_string();
        let mut out = Vec::new();
        s.serve(input.as_bytes(), &mut out).unwrap();
        assert!(String::from_utf8(out).unwrap().contains("\"discover\""));
        let v = s
            .call("discover", &json!({"query": "x", "providers": ["fake"]}))
            .unwrap();
        assert_eq!(v["articles"].as_array().unwrap().len(), 3);
        let v = s
            .call("discover", &json!({"providers": ["fake"], "sites": true}))
            .unwrap();
        assert_eq!(v["sites"][0]["site"], "https://a.example/");
        assert_eq!(v["sites"][0]["articles"], 2);
        assert!(
            s.call("discover", &json!({"providers": ["fake"], "add": true}))
                .unwrap_err()
                .contains("no server")
        );
    }

    #[test]
    fn tool_errors() {
        let s = server();
        assert!(s.call("extract_article", &json!({})).is_err());
        assert!(s.call("unknown", &json!({})).is_err());
    }
}
