//! Embedded videos: iframes, embeds, objects and `<video>` tags in the
//! article body, and JSON-LD `VideoObject`s.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::dom::{Document, NodeId};
use crate::parsers;

const VIDEO_TAGS: &[&str] = &["iframe", "embed", "object", "video"];
const VIDEO_PROVIDERS: &[&str] = &[
    "youtube",
    "youtu.be",
    "vimeo",
    "dailymotion",
    "kewego",
    "twitch",
];

/// A video found in an article.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Video {
    pub embed_type: Option<String>,
    pub provider: Option<String>,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub embed_code: Option<String>,
    pub src: Option<String>,
}

fn provider(src: Option<&str>) -> Option<String> {
    let src = src?;
    VIDEO_PROVIDERS
        .iter()
        .find(|p| src.contains(*p))
        .map(|p| p.to_string())
}

fn parse_video(doc: &Document, node: NodeId) -> Video {
    let html = doc.outer_html(node);
    let src = doc
        .attr(node, "data-litespeed-src")
        .filter(|s| !s.is_empty())
        .or_else(|| doc.attr(node, "src"))
        .map(str::to_string);
    Video {
        embed_code: Some(html.lines().map(str::trim).collect()),
        embed_type: Some(doc.tag(node).to_string()),
        width: doc.attr(node, "width").and_then(|w| w.trim().parse().ok()),
        height: doc.attr(node, "height").and_then(|h| h.trim().parse().ok()),
        provider: provider(src.as_deref()),
        src,
    }
}

fn parse_object(doc: &Document, node: NodeId) -> Option<Video> {
    if !doc.find_all(node, "embed").is_empty() {
        return None;
    }
    let param = *parsers::by_attribs(doc, node, &[("name", "movie")])
        .iter()
        .find(|&&p| doc.tag(p) == "param")?;
    let src = doc.attr(param, "value").unwrap_or("").to_string();
    let prov = provider(Some(&src))?;
    let mut v = parse_video(doc, node);
    v.provider = Some(prov);
    v.src = Some(src);
    Some(v)
}

/// The videos in `top_node` and in the page's JSON-LD.
pub fn extract(doc: &Document, top_node: Option<NodeId>) -> Vec<Video> {
    let mut out = Vec::new();
    if let Some(top) = top_node {
        for n in doc.find_all_in(top, VIDEO_TAGS) {
            let v = match doc.tag(n) {
                "object" => parse_object(doc, n),
                "embed" if doc.parent(n).is_some_and(|p| doc.tag(p) == "object") => {
                    parse_object(doc, n)
                }
                _ => Some(parse_video(doc, n)),
            };
            out.extend(v);
        }
    }
    for obj in parsers::get_ld_json_objects(doc, doc.root()) {
        let items: Vec<&Value> = match obj.get("@graph") {
            Some(Value::Array(a)) => a.iter().collect(),
            Some(_) => Vec::new(),
            None => vec![&obj],
        };
        for item in items {
            if item.get("@type").and_then(Value::as_str) == Some("VideoObject") {
                let src = item
                    .get("contentUrl")
                    .and_then(Value::as_str)
                    .map(str::to_string);
                out.push(Video {
                    provider: provider(src.as_deref()),
                    src,
                    embed_code: item
                        .get("embedUrl")
                        .and_then(Value::as_str)
                        .map(str::to_string),
                    ..Default::default()
                });
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_videos() {
        let doc = Document::parse(
            r#"<div id=body><iframe src="https://www.youtube.com/embed/x" width="560" height="315"></iframe>
            <object><param name="movie" value="http://vimeo.com/v"></object></div>
            <script type="application/ld+json">{"@type":"VideoObject","contentUrl":"http://cdn/v.mp4"}</script>"#,
        );
        let top = doc.find_all(doc.root(), "div")[0];
        let v = extract(&doc, Some(top));
        let srcs: Vec<_> = v.iter().filter_map(|x| x.src.clone()).collect();
        assert_eq!(
            srcs,
            vec![
                "https://www.youtube.com/embed/x",
                "http://vimeo.com/v",
                "http://cdn/v.mp4"
            ]
        );
        assert_eq!(v[0].provider.as_deref(), Some("youtube"));
        assert_eq!(v[0].width, Some(560));
    }
}
