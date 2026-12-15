//! Images: the favicon, the meta (Open Graph) image, every `<img>` and the
//! top image, the first one large enough near the article text.

use std::sync::LazyLock;

use regex::Regex;

use crate::config::Config;
use crate::dom::{Document, NodeId};
use crate::metrics;
use crate::network::{self, FetchRequest};
use crate::parsers::{self, Match};
use crate::urls;

/// `(tag, attribute, value, attribute with the URL, score)`; a value with
/// `|` is a regex.
const META_IMAGE_TAGS: &[(&str, &str, &str, &str, i32)] = &[
    ("meta", "property", "og:image", "content", 10),
    ("link", "rel", "image_src|img_src", "href", 8),
    ("meta", "name", "og:image", "content", 8),
    ("link", "rel", "icon", "href", 5),
];

/// What [`ImageExtractor::extract`] finds.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Images {
    pub favicon: String,
    pub meta_image: String,
    pub images: Vec<String>,
    pub top_image: String,
}

/// Finds images and, when `fetch_images` is on, downloads the start of
/// candidates to check their size.
pub struct ImageExtractor<'a> {
    config: &'a Config,
    /// Take the meta image without downloading anything.
    pub trust_meta_image: bool,
}

fn favicon(doc: &Document) -> String {
    parsers::get_tags(
        doc,
        doc.root(),
        Some("link"),
        &[("rel", "icon")],
        Match::Substring,
        false,
    )
    .first()
    .and_then(|&n| doc.attr(n, "href"))
    .map(|h| html_escape::decode_html_entities(h).to_string())
    .unwrap_or_default()
}

fn meta_image(doc: &Document) -> String {
    let mut cands: Vec<(String, i32)> = Vec::new();
    for (tag, attr, value, content, score) in META_IMAGE_TAGS {
        let items = if value.contains('|') {
            let re = parsers::ci_regex(value);
            parsers::get_tags_regex(doc, doc.root(), Some(tag), &[(attr, &re)])
        } else {
            parsers::get_tags(
                doc,
                doc.root(),
                Some(tag),
                &[(attr, value)],
                Match::Exact,
                false,
            )
        };
        for n in items {
            if let Some(v) = doc.attr(n, content).filter(|v| !v.is_empty()) {
                cands.push((v.to_string(), *score));
            }
        }
    }
    cands.sort_by_key(|c| std::cmp::Reverse(c.1));
    cands.into_iter().next().map(|c| c.0).unwrap_or_default()
}

/// The best source of an `<img>`: any attribute with "src" in its name
/// (`src`, `data-src`, `srcset`...), absolute URLs first.
fn img_src(doc: &Document, n: NodeId) -> Option<String> {
    let mut srcs: Vec<&str> = doc
        .attrs(n)
        .iter()
        .filter(|(k, v)| k.contains("src") && !v.is_empty() && !v.starts_with("data:"))
        .map(|(_, v)| v.as_str())
        .collect();
    srcs.sort_by_key(|s| {
        if s.to_lowercase().starts_with("http") {
            0
        } else {
            1
        }
    });
    srcs.first().map(|s| s.to_string())
}

/// Steps between two elements in the tree.
fn node_distance(doc: &Document, a: NodeId, b: NodeId) -> usize {
    let pa = doc.path(a);
    let pb = doc.path(b);
    let p1: Vec<&str> = pa.split('/').collect();
    let p2: Vec<&str> = pb.split('/').collect();
    for (i, (x, y)) in p1.iter().zip(p2.iter()).enumerate() {
        if x != y {
            return p1.len() - i + p2.len() - i;
        }
    }
    p1.len().abs_diff(p2.len())
}

/// Encodes characters outside ASCII.
fn clean_url(url: &str) -> String {
    url.chars()
        .map(|c| {
            if (c as u32) < 127 {
                c.to_string()
            } else {
                let mut b = [0; 4];
                c.encode_utf8(&mut b)
                    .bytes()
                    .map(|x| format!("%{x:02X}"))
                    .collect()
            }
        })
        .collect()
}

impl<'a> ImageExtractor<'a> {
    pub fn new(config: &'a Config) -> Self {
        ImageExtractor {
            config,
            trust_meta_image: false,
        }
    }

    /// Finds the images of the article at `article_url`.
    pub fn extract(&self, doc: &Document, top_node: Option<NodeId>, article_url: &str) -> Images {
        let mut out = Images {
            favicon: favicon(doc),
            ..Default::default()
        };
        let meta = meta_image(doc);
        if !meta.is_empty() {
            out.meta_image =
                urls::urljoin_if_valid(article_url, &html_escape::decode_html_entities(&meta));
        }
        out.images = parsers::tags(doc, doc.root(), "img")
            .into_iter()
            .filter_map(|n| img_src(doc, n))
            .filter(|s| !s.trim().is_empty())
            .map(|s| urls::urljoin_if_valid(article_url, &s))
            .collect();
        out.top_image = self.top_image(doc, top_node, article_url, &out.meta_image);
        out
    }

    fn top_image(
        &self,
        doc: &Document,
        top_node: Option<NodeId>,
        article_url: &str,
        meta: &str,
    ) -> String {
        if !self.config.fetch_images || self.trust_meta_image {
            if self.trust_meta_image {
                metrics::incr("images.fetch_skipped");
            }
            return meta.to_string();
        }
        if !meta.is_empty() && self.check_size(meta, article_url) {
            return meta.to_string();
        }
        let mut cands: Vec<(String, usize)> = Vec::new();
        for img in parsers::tags(doc, doc.root(), "img") {
            let Some(src) = doc.attr(img, "src").filter(|s| !s.is_empty()) else {
                continue;
            };
            if src.starts_with("data:") {
                continue;
            }
            let abs = urls::urljoin_if_valid(article_url, src);
            match top_node {
                Some(t) if doc.is_attached(t) => cands.push((abs, node_distance(doc, t, img))),
                _ => {
                    if self.check_size(&abs, article_url) {
                        return abs;
                    }
                }
            }
        }
        cands.sort_by_key(|c| c.1);
        cands
            .into_iter()
            .find(|(u, _)| self.check_size(u, article_url))
            .map(|c| c.0)
            .unwrap_or_default()
    }

    /// True if the image at `url` meets the size limits of the config.
    pub fn check_size(&self, url: &str, referer: &str) -> bool {
        let Some((w, h)) = self.fetch_size(url, referer) else {
            return false;
        };
        let s = &self.config.top_image_settings;
        let area = w as u64 * h as u64;
        if w < s.min_width as usize || h < s.min_height as usize || area < s.min_area {
            return false;
        }
        static LOGO: LazyLock<Regex> = LazyLock::new(|| Regex::new("(?i)(logo|sprite)").unwrap());
        !(LOGO.is_match(url) && s.min_area as f64 > area as f64 / 10.0)
    }

    /// Width and height of the image at `url`, from the first 256 KiB.
    fn fetch_size(&self, url: &str, referer: &str) -> Option<(usize, usize)> {
        let url = clean_url(url);
        if !url.starts_with("http://") && !url.starts_with("https://") {
            return None;
        }
        let _t = metrics::Timer::new("images.fetch");
        let req = FetchRequest {
            url,
            headers: vec![("Referer".to_string(), referer.to_string())],
            max_bytes: Some(256 * 1024),
            allow_binary: true,
            ..Default::default()
        };
        let max = self.config.top_image_settings.max_retries.max(1);
        for _ in 0..max {
            match network::fetch(&req, self.config) {
                Ok(resp) => {
                    if !resp
                        .content_type()
                        .is_some_and(|ct| ct.to_ascii_lowercase().contains("image"))
                    {
                        return None;
                    }
                    return imagesize::blob_size(&resp.body)
                        .ok()
                        .map(|s| (s.width, s.height));
                }
                Err(crate::Error::Http(_)) => continue,
                Err(_) => return None,
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_images_without_fetching() {
        let doc = Document::parse(
            r#"<head><meta property="og:image" content="/og.jpg"><link rel="shortcut icon" href="/fav.ico"></head>
            <body><img data-src="/lazy.jpg" src="data:x"><img src="http://cdn.com/a.png"></body>"#,
        );
        let mut c = Config::new();
        c.fetch_images = false;
        let r = ImageExtractor::new(&c).extract(&doc, None, "http://a.com/x/y.html");
        assert_eq!(r.meta_image, "http://a.com/og.jpg");
        assert_eq!(r.top_image, "http://a.com/og.jpg");
        assert_eq!(r.favicon, "/fav.ico");
        assert_eq!(
            r.images,
            vec!["http://a.com/lazy.jpg", "http://cdn.com/a.png"]
        );
    }

    #[test]
    fn distances_and_urls() {
        let doc = Document::parse("<div><p>a</p></div><div><img></div>");
        let p = doc.find_all(doc.root(), "p")[0];
        let img = doc.find_all(doc.root(), "img")[0];
        assert_eq!(node_distance(&doc, p, img), 4);
        assert_eq!(clean_url("http://a.com/é"), "http://a.com/%C3%A9");
    }
}
