//! A Model Context Protocol server over standard input and output, so AI
//! agents can extract articles, look up stored ones, and review them: say
//! whether a page is an article, correct its fields and suggest cleaning
//! rules. Reviews train the engine like [`crate::Article::learn`].
//!
//! Messages are JSON-RPC 2.0, one per line.

use std::io::{BufRead, Write};

use serde_json::{Value, json};

use crate::{Article, Config, Feedback, Profiles};

/// Protocol versions this server speaks, newest first.
const VERSIONS: &[&str] = &["2025-06-18", "2025-03-26", "2024-11-05"];

/// What the tools work with.
pub struct Server {
    pub config: Config,
    #[cfg(feature = "db")]
    pub store: Option<Box<dyn crate::db::Store>>,
}

fn schema(props: Value, required: &[&str]) -> Value {
    json!({"type": "object", "properties": props, "required": required})
}

fn tools(with_db: bool) -> Vec<Value> {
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
        "note": {"type": "string"}
    });
    let mut t = vec![
        json!({"name": "extract_article", "description": "Download a news article (or use the given HTML) and extract title, authors, date, text, images, keywords and summary.",
               "inputSchema": schema(json!({
                   "url": {"type": "string"},
                   "html": {"type": "string", "description": "The page, to skip downloading."},
                   "language": {"type": "string"},
                   "nlp": {"type": "boolean", "description": "Keywords and summary (default true)."},
                   "save": {"type": "boolean", "description": "Store it in the database."}}), &["url"])}),
        json!({"name": "fulltext", "description": "Extract the article text from HTML.",
               "inputSchema": schema(json!({"html": {"type": "string"}, "language": {"type": "string"}}), &["html"])}),
        json!({"name": "build_source", "description": "Find the article URLs, categories and feeds of a news site.",
               "inputSchema": schema(json!({"url": {"type": "string"}, "only_homepage": {"type": "boolean"}, "limit": {"type": "integer"}}), &["url"])}),
        json!({"name": "submit_review", "description": "Review an article: whether it is an article, corrections to its fields, selectors and cleaning rules for its site. Trains the engine and updates the stored article.",
               "inputSchema": schema(feedback_props, &["url"])}),
        json!({"name": "site_profile", "description": "What was learned about a site: fetch timings, productive sections, selectors, cleaning rules, field accuracy.",
               "inputSchema": schema(json!({"site": {"type": "string", "description": "Domain or URL."}}), &["site"])}),
    ];
    if with_db {
        t.extend([
            json!({"name": "search_articles", "description": "Search stored articles by words, site, kind or review status.",
                   "inputSchema": schema(json!({
                       "text": {"type": "string"}, "site": {"type": "string"}, "kind": {"type": "string"},
                       "review_status": {"type": "string", "enum": ["pending", "reviewed", "rejected"]},
                       "limit": {"type": "integer"}, "offset": {"type": "integer"}}), &[])}),
            json!({"name": "get_article", "description": "A stored article by id or URL, with its revisions.",
                   "inputSchema": schema(json!({"id": {"type": "integer"}, "url": {"type": "string"}}), &[])}),
            json!({"name": "review_queue", "description": "Stored articles waiting for review, those the classifier is least sure of first. Review each with submit_review.",
                   "inputSchema": schema(json!({"limit": {"type": "integer"}}), &[])}),
            json!({"name": "db_stats", "description": "Counts of stored articles, reviews and crawls.",
                   "inputSchema": schema(json!({}), &[])}),
        ]);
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
                    "capabilities": {"tools": {"listChanged": false}},
                    "serverInfo": {"name": "newspaper", "version": env!("CARGO_PKG_VERSION")},
                    "instructions": "Extract news articles and review them. Reviews (submit_review) train the extraction engine: say whether a page is an article, correct wrong fields, and suggest site cleaning rules."
                }))
            }
            "ping" => Ok(json!({})),
            "tools/list" => Ok(json!({"tools": tools(self.has_db())})),
            "tools/call" => {
                let name = params.get("name").and_then(Value::as_str).unwrap_or("");
                let args = params.get("arguments").cloned().unwrap_or(json!({}));
                crate::metrics::incr(&format!("mcp.{name}"));
                Ok(match self.call(name, &args) {
                    Ok(v) => {
                        let text = serde_json::to_string_pretty(&v).unwrap_or_default();
                        json!({"content": [{"type": "text", "text": text}], "isError": false})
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
    fn tool_errors() {
        let s = server();
        assert!(s.call("extract_article", &json!({})).is_err());
        assert!(s.call("unknown", &json!({})).is_err());
    }
}
