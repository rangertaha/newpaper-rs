//! What agents are told about the tools: output schemas and hints, the
//! resources they can read for context, and prompts for common work.

use serde_json::{Value, json};

/// A guide for agents, served as `newspaper://guide`.
pub const GUIDE: &str = "# newspaper for agents

newspaper finds news sites, extracts articles (title, authors, date, text,
images, keywords, summary), stores them, groups those about the same event
into AI-written stories, and learns from reviews.

## Tools

- extract_article: download and extract one article (save: store it).
- fulltext: the article text of some HTML.
- build_source: a site's sections, feeds and article URLs.
- search_articles / get_article: stored articles; search_articles with
  entity finds those naming a person, organization, place or event.
- list_entities: the entities named by the most articles.
- news_sites: 14,000+ known news sites by country or name; whether a URL is
  on one. Add one to a server with add_source and its home page.
- list_stories / get_story: AI-written stories of groups of articles, with
  their sources, IPTC topics and metrics (articles, sites, velocity in
  articles per hour, cohesion 0 to 1) over time.
- review_queue / submit_review: pages the classifier is unsure of; reviews
  train the extractor for the page's whole site.
- site_profile: what was learned about a site.
- list_servers / add_source / crawl_now: the newspaperd servers and what
  they crawl.

Every tool returns one JSON object (structuredContent), described by its
outputSchema; the same JSON is in the text content.

## Resources

- newspaper://guide: this guide.
- newspaper://topics: the IPTC Media Topics vocabulary (code, parent,
  label, definition); CC BY 4.0, (c) IPTC.
- newspaper://stats, newspaper://stories, newspaper://servers: the state.
- newspaper://article/{id}, newspaper://article{?url},
  newspaper://story/{id}, newspaper://site/{site}: one item.

## Good practice

- Cite articles by URL. Stories are AI-generated: say so when quoting them.
- Review honestly: is_article false for listings, galleries, videos,
  paywalls and errors; correct only fields you have checked on the page.
- Selectors and cleaning rules apply to the whole site: keep them narrow.
";

/// An article as the tools return it. Loose on purpose: fields can be
/// missing and others added.
fn article() -> Value {
    json!({
        "type": "object",
        "description": "A news article.",
        "properties": {
            "id": {"type": "integer", "description": "Stored article id (per server)."},
            "url": {"type": "string"},
            "title": {"type": "string"},
            "authors": {"type": "array", "items": {"type": "string"}},
            "publish_date": {"type": ["string", "null"], "description": "RFC 3339."},
            "text": {"type": "string"},
            "summary": {"type": "string"},
            "keywords": {"type": "array", "items": {"type": "string"}},
            "top_image": {"type": "string"},
            "site": {"type": "string"},
            "kind": {"type": "string"},
            "server": {"type": "string"}
        }
    })
}

fn object(props: Value, about: &str) -> Value {
    json!({"type": "object", "description": about, "properties": props})
}

fn list(key: &str, item: Value, about: &str) -> Value {
    object(
        json!({key: {"type": "array", "items": item},
               "not_answering": {"type": "array", "items": {"type": "string"},
                                 "description": "Servers that did not answer."}}),
        about,
    )
}

fn story() -> Value {
    json!({
        "type": "object",
        "description": "An AI-written story of articles about the same thing.",
        "properties": {
            "id": {"type": "integer"},
            "title": {"type": "string"},
            "summary": {"type": "string", "description": "The text, citing sources as [1], [2]..."},
            "model": {"type": "string", "description": "The model that wrote it."},
            "articles": {"type": "integer"},
            "sites": {"type": "integer"},
            "velocity": {"type": "number", "description": "Articles per hour over the last 6 hours."},
            "cohesion": {"type": "number", "description": "How alike its articles are, 0 to 1."},
            "first_seen": {"type": ["string", "null"]},
            "last_seen": {"type": ["string", "null"]}
        }
    })
}

/// The schema of a tool's result.
pub fn output_schema(tool: &str) -> Value {
    match tool {
        "extract_article" | "get_article" => article(),
        "fulltext" => object(json!({"text": {"type": "string"}}), "The article text."),
        "build_source" => object(
            json!({"url": {"type": "string"}, "brand": {"type": "string"},
                   "description": {"type": "string"},
                   "categories": {"type": "array", "items": {"type": "string"}},
                   "feeds": {"type": "array", "items": {"type": "string"}},
                   "articles": {"type": "array", "items": {"type": "string"}}}),
            "A news site's sections, feeds and article URLs.",
        ),
        "search_articles" | "review_queue" => list("articles", article(), "Stored articles."),
        "list_servers" => list(
            "servers",
            object(
                json!({"name": {"type": "string"}, "url": {"type": "string"},
                       "up": {"type": "boolean"}, "error": {"type": "string"}}),
                "A newspaperd server.",
            ),
            "The configured servers.",
        ),
        "list_stories" => list("stories", story(), "AI-written stories, the newest first."),
        "news_sites" => object(
            json!({"sites": {"type": "array", "items": object(
                       json!({"domain": {"type": "string"}, "country": {"type": "string"},
                              "home": {"type": "string"}}),
                       "A known news site.")},
                   "total": {"type": "integer", "description": "Sites in the catalogue."}}),
            "Known news sites.",
        ),
        "list_entities" => list(
            "entities",
            object(
                json!({"id": {"type": "integer"},
                       "type": {"type": "string", "enum": ["PERSON", "ORG", "LOCATION", "MISC"]},
                       "name": {"type": "string"}, "title": {"type": "string"},
                       "description": {"type": "string"},
                       "aliases": {"type": "array", "items": {"type": "string"}},
                       "meta": {"type": "object"},
                       "articles": {"type": "integer", "description": "Stored articles naming it."},
                       "mentions": {"type": "integer"},
                       "first_seen": {"type": "string"}, "last_seen": {"type": "string"}}),
                "A named entity.",
            ),
            "Named entities, the most named first.",
        ),
        "related_entities" => list(
            "entities",
            object(
                json!({"id": {"type": "integer"},
                       "type": {"type": "string", "enum": ["PERSON", "ORG", "LOCATION", "MISC"]},
                       "name": {"type": "string"}, "title": {"type": "string"},
                       "description": {"type": "string"},
                       "articles": {"type": "integer", "description": "Stored articles naming it."},
                       "together": {"type": "integer", "description": "Recent articles naming both."},
                       "score": {"type": "number", "description": "Articles together times how much more than chance."}}),
                "An entity associated with the given one.",
            ),
            "Associated entities, the strongest first.",
        ),
        "get_story" => {
            let mut s = story();
            s["properties"]["sources"] = json!({"type": "array", "items": article(),
                                                "description": "Cited sources, [1] first."});
            s["properties"]["topics"] = json!({"type": "array", "items": object(
                json!({"code": {"type": "string"}, "label": {"type": "string"}, "score": {"type": "number"}}),
                "An IPTC Media Topic.")});
            s["properties"]["history"] = json!({"type": "array", "items": {"type": "object"},
                                                "description": "Metrics each time they changed."});
            s
        }
        "site_profile" => object(
            json!({"site": {"type": "string"}, "profile": {"type": ["object", "null"]}}),
            "What was learned about a site.",
        ),
        "db_stats" => object(json!({}), "Counts of stored articles, reviews and crawls."),
        "find_entities" | "entities_to_review" => object(
            json!({"entities": {"type": "array", "items": {"type": "object"}},
                   "next_steps": {"type": "array", "items": {"type": "string"}}}),
            "Named entities.",
        ),
        "search_stories" => list("stories", json!({"type": "object"}), "Stories."),
        _ => json!({"type": "object"}),
    }
}

/// Hints on what a tool does, for agents and their users.
pub fn annotations(tool: &str) -> Value {
    let read_only = matches!(
        tool,
        "fulltext"
            | "search_articles"
            | "get_article"
            | "review_queue"
            | "site_profile"
            | "db_stats"
            | "list_servers"
            | "list_stories"
            | "get_story"
            | "list_entities"
            | "list_interests"
            | "list_settings"
            | "quality_report"
            | "news_sites"
            | "find_entities"
            | "get_entity"
            | "entities_to_review"
            | "search_stories"
            | "list_sites"
            | "list_runs"
            | "list_feeds"
    );
    // Tools that reach the web rather than only stored data.
    let open_world = matches!(
        tool,
        "extract_article" | "build_source" | "crawl_now" | "add_source"
    );
    json!({
        "readOnlyHint": read_only || matches!(tool, "build_source"),
        "destructiveHint": matches!(
            tool,
            "delete_entity" | "merge_entities" | "delete_story" | "delete_article" | "remove_feed"
        ),
        "idempotentHint": read_only
            || matches!(tool, "add_source" | "submit_review" | "add_interest" | "remove_interest"),
        "openWorldHint": open_world,
    })
}

/// Makes a result one JSON object, as structured content must be.
pub fn normalize(tool: &str, v: Value) -> Value {
    match v {
        Value::Object(_) => v,
        Value::Array(items) => {
            let key = match tool {
                "list_servers" => "servers",
                "list_stories" => "stories",
                _ => "articles",
            };
            json!({key: items})
        }
        Value::String(s) => json!({"text": s}),
        other => json!({"value": other}),
    }
}

/// Resources, by what the server has.
pub fn resources(with_db: bool, with_servers: bool) -> Vec<Value> {
    let r = |uri: &str, name: &str, about: &str, mime: &str| json!({"uri": uri, "name": name, "title": name, "description": about, "mimeType": mime});
    let mut v = vec![r(
        "newspaper://guide",
        "guide",
        "How to use these tools, resources and prompts.",
        "text/markdown",
    )];
    if with_db {
        v.extend([
            r(
                "newspaper://topics",
                "IPTC Media Topics",
                "The topic vocabulary stories and articles are tagged with (code, parent, label, definition). CC BY 4.0, (c) IPTC.",
                "text/tab-separated-values",
            ),
            r(
                "newspaper://stats",
                "stats",
                "Counts of stored articles, reviews and crawls.",
                "application/json",
            ),
            r(
                "newspaper://stories",
                "stories",
                "The latest AI-written stories with their metrics.",
                "application/json",
            ),
        ]);
    }
    if with_servers {
        v.push(r(
            "newspaper://servers",
            "servers",
            "The newspaperd servers, whether they answer, and what they store.",
            "application/json",
        ));
    }
    v
}

/// Resource templates, by what the server has.
pub fn templates(with_db: bool, with_servers: bool) -> Vec<Value> {
    let t = |uri: &str, name: &str, about: &str| {
        json!({"uriTemplate": uri, "name": name, "title": name, "description": about,
               "mimeType": "application/json"})
    };
    let mut v = vec![t(
        "newspaper://site/{site}",
        "site profile",
        "What was learned about a site (domain).",
    )];
    if with_db || with_servers {
        v.push(t(
            "newspaper://article{?url}",
            "article by URL",
            "A stored article with its full text.",
        ));
    }
    if with_db {
        v.extend([
            t(
                "newspaper://article/{id}",
                "article",
                "A stored article by id.",
            ),
            t(
                "newspaper://story/{id}",
                "story",
                "A story with its sources, topics and metrics history.",
            ),
        ]);
    }
    v
}

/// The tool call that serves a resource, other than the guide and topics.
pub fn resource_call(uri: &str) -> Option<(&'static str, Value)> {
    let rest = uri.strip_prefix("newspaper://")?;
    if let Some(q) = rest.strip_prefix("article?url=") {
        return Some(("get_article", json!({"url": decode(q)})));
    }
    let (kind, arg) = rest.split_once('/').unwrap_or((rest, ""));
    let id = || arg.parse::<i64>().ok();
    Some(match (kind, arg.is_empty()) {
        ("stats", true) => ("db_stats", json!({})),
        ("stories", true) => ("list_stories", json!({"limit": 20})),
        ("servers", true) => ("list_servers", json!({})),
        ("article", false) => ("get_article", json!({"id": id()?})),
        ("story", false) => ("get_story", json!({"id": id()?})),
        ("site", false) => ("site_profile", json!({"site": decode(arg)})),
        _ => return None,
    })
}

/// Undoes %XX escapes.
fn decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%'
            && let Some(h) = s
                .get(i + 1..i + 3)
                .and_then(|h| u8::from_str_radix(h, 16).ok())
        {
            out.push(h);
            i += 3;
            continue;
        }
        out.push(if b[i] == b'+' { b' ' } else { b[i] });
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

struct Prompt {
    name: &'static str,
    title: &'static str,
    about: &'static str,
    /// (name, description, required)
    args: &'static [(&'static str, &'static str, bool)],
    /// The request; `{arg}` is replaced by the argument.
    text: &'static str,
    needs_db: bool,
}

const PROMPTS: &[Prompt] = &[
    Prompt {
        name: "review_entities",
        title: "Review named entities",
        about: "Check the entities this server is least sure of and correct the wrong ones; corrections train the entity typing.",
        args: &[
            ("limit", "How many entities to check (default 10).", false),
            (
                "type",
                "Only this type (PERSON, ORG, LOCATION, EVENT, MISC).",
                false,
            ),
        ],
        text: "Help this news server get its named entities right.\n\n1. Call find_entities with review true, limit {limit} (and type {type} if given). Each entity's review field says why it is listed.\n2. For each entity, look at its name, type, aliases and, when unsure, a few of its articles (search_articles with entity set to its name).\n3. Fix only what you are sure of:\n   - wrong type (a company typed PERSON, a city typed ORG): update_entity with the right type;\n   - wrong or partial name (\"Smith of Acme\"): update_entity with the right name;\n   - the same thing as another entity (\"Biden\" and \"Joe Biden\"): find_entities for the other, then merge_entities keeping the fuller one;\n   - not a name at all (a headline fragment, a common word): delete_entity;\n   - right as it is: update_entity with meta {\"checked_by\": \"agent\"}, so it is not listed again.\n5. Report in a few lines how many you checked and what you changed.",
        needs_db: true,
    },
    Prompt {
        name: "review_stories",
        title: "Review stories",
        about: "Check the newest stories for mixed events and poor titles.",
        args: &[("limit", "How many stories to check (default 10).", false)],
        text: "Help this news server keep its stories clean.\n\n1. Call search_stories with limit {limit}.\n2. Open each with get_story and read its sources' titles.\n3. A story whose sources are about different events: delete_story (its articles can form new stories). A title that misstates the event: update_story with a short, factual title.\n4. Leave good stories alone and report what you changed.",
        needs_db: true,
    },
    Prompt {
        name: "review_article",
        title: "Review an extracted article",
        about: "Check an article's extraction against the page and submit a review that trains the engine.",
        args: &[("url", "The article's URL.", true)],
        text: "Review the extraction of {url}.\n\n1. Call get_article with the URL (or extract_article if it is not stored).\n2. Decide whether the page is a single news article; if not, which kind (listing, video, gallery, paywall, error, advertisement, other).\n3. Check title, authors, publish date and text against the page. Note only fields you are sure are wrong, with their right values.\n4. If boilerplate leaks into the text (comments, related links, newsletter boxes), suggest narrow remove_selectors for the site.\n5. Call submit_review with is_article, kind, corrections and cleaning rules, and a rating from 1 to 5.\n6. Report what you changed and why, in a few lines.",
        needs_db: false,
    },
    Prompt {
        name: "work_review_queue",
        title: "Work through the review queue",
        about: "Review the pages the classifier is least sure of.",
        args: &[("limit", "How many pages to review (default 10).", false)],
        text: "Call review_queue with limit {limit}. For each page, follow the review_article steps and call submit_review. Then report how many were articles, how many not, and any site that needs cleaning rules.",
        needs_db: false,
    },
    Prompt {
        name: "news_briefing",
        title: "News briefing",
        about: "Brief on the latest stories, optionally about one subject.",
        args: &[("subject", "A subject to focus on (optional).", false)],
        text: "Write a short news briefing{subject_clause}.\n\n1. Call list_stories; open the relevant ones with get_story.\n2. Prefer stories with more sites and higher velocity; mention fast-growing ones.\n3. For each item give a one-line headline, two or three sentences, and source URLs from the story's sources.\n4. Stories are AI-generated summaries: say so once, and check surprising claims against the source articles (get_article).",
        needs_db: true,
    },
    Prompt {
        name: "research_topic",
        title: "Research a topic in the news",
        about: "Find and read coverage of a topic, then summarize it with citations.",
        args: &[
            ("topic", "What to research.", true),
            ("days", "How far back to look (default 7).", false),
        ],
        text: "Research recent news coverage of: {topic} (the last {days} days).\n\n1. search_articles with the topic's key words; if few, add_source the sites that cover it so servers keep collecting it.\n2. Read the most relevant articles with get_article.\n3. Summarize what is known, where sources agree and disagree, and what is new, citing article URLs for every claim.\n4. List the sites covering it most.",
        needs_db: false,
    },
    Prompt {
        name: "add_news_site",
        title: "Add a news site",
        about: "Check a site and have a server crawl it on a schedule.",
        args: &[("site", "The site's domain or home page.", true)],
        text: "Add the news site {site}.\n\n1. Call build_source on it and check that it has news sections or feeds and article URLs.\n2. Extract two or three of its articles with extract_article and check the extraction.\n3. If it is a news site, call add_source (choose every by how often it publishes); otherwise say why not.\n4. If extraction is poor, review those articles (submit_review) with selectors or cleaning rules.",
        needs_db: false,
    },
    Prompt {
        name: "fix_site_extraction",
        title: "Fix a site's extraction",
        about: "Find why a site's articles extract badly and teach the fix.",
        args: &[("site", "The site's domain.", true)],
        text: "Improve extraction for {site}.\n\n1. Call site_profile for what was learned so far.\n2. search_articles with site {site}; read a few with get_article and compare with the pages (extract_article).\n3. Find the pattern: a wrong title selector, leaked boilerplate, missing authors or dates.\n4. Submit one review per article with corrections, and site-wide selectors or cleaning rules that fix the pattern. Keep selectors narrow.\n5. Extract one more article to confirm the fix.",
        needs_db: false,
    },
];

/// The prompts, by what the server has.
pub fn prompts(with_db: bool) -> Vec<Value> {
    PROMPTS
        .iter()
        .filter(|p| with_db || !p.needs_db)
        .map(|p| {
            json!({
                "name": p.name,
                "title": p.title,
                "description": p.about,
                "arguments": p.args.iter().map(|(n, d, r)| json!({"name": n, "description": d, "required": r})).collect::<Vec<_>>(),
            })
        })
        .collect()
}

/// A prompt with its arguments filled in.
pub fn get_prompt(name: &str, args: &Value) -> Result<Value, String> {
    let p = PROMPTS
        .iter()
        .find(|p| p.name == name)
        .ok_or_else(|| format!("unknown prompt {name}"))?;
    let mut text = p.text.to_string();
    for (n, _, required) in p.args {
        let v = args.get(*n).and_then(|v| match v {
            Value::String(s) if !s.trim().is_empty() => Some(s.trim().to_string()),
            Value::Number(n) => Some(n.to_string()),
            _ => None,
        });
        if *required && v.is_none() {
            return Err(format!("prompt {name} needs {n}"));
        }
        let v = v.unwrap_or_else(|| match *n {
            "limit" => "10".into(),
            "days" => "7".into(),
            _ => String::new(),
        });
        if *n == "subject" {
            let clause = if v.is_empty() {
                String::new()
            } else {
                format!(" about {v}")
            };
            text = text.replace("{subject_clause}", &clause);
        }
        text = text.replace(&format!("{{{n}}}"), &v);
    }
    Ok(json!({
        "description": p.about,
        "messages": [{"role": "user", "content": {"type": "text", "text": text}}],
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn results_are_objects() {
        assert_eq!(
            normalize("list_servers", json!([1])),
            json!({"servers": [1]})
        );
        assert_eq!(
            normalize("review_queue", json!([])),
            json!({"articles": []})
        );
        assert_eq!(normalize("fulltext", json!("t")), json!({"text": "t"}));
        let o = json!({"a": 1});
        assert_eq!(normalize("x", o.clone()), o);
    }

    #[test]
    fn resources_map_to_tools() {
        assert_eq!(
            resource_call("newspaper://story/7").unwrap(),
            ("get_story", json!({"id": 7}))
        );
        assert_eq!(
            resource_call("newspaper://article?url=https%3A%2F%2Fx.com%2Fa").unwrap(),
            ("get_article", json!({"url": "https://x.com/a"}))
        );
        assert!(resource_call("newspaper://story/x").is_none());
        assert!(resource_call("http://x.com").is_none());
    }

    #[test]
    fn prompts_fill_their_arguments() {
        let p = get_prompt("research_topic", &json!({"topic": "solar storms"})).unwrap();
        let t = p["messages"][0]["content"]["text"].as_str().unwrap();
        assert!(
            t.contains("solar storms") && t.contains("last 7 days"),
            "{t}"
        );
        assert!(get_prompt("research_topic", &json!({})).is_err());
        let b = get_prompt("news_briefing", &json!({})).unwrap();
        let t = b["messages"][0]["content"]["text"].as_str().unwrap();
        assert!(
            t.starts_with("Write a short news briefing.") && !t.contains('{'),
            "{t}"
        );
        assert!(!prompts(false).iter().any(|p| p["name"] == "news_briefing"));
    }
}
