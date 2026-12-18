//! Extracted articles kept in the cache, not the database: one gzipped
//! JSON file per article, `articles/<2 hex>/<62 hex>.json.gz` under the
//! cache directory, named by the SHA-256 of its URL (the Go port keeps
//! the same layout). The database keeps the metadata; the page's HTML is
//! in the download cache ([`crate::http_cache`]) only.
//!
//! Off until [`enable`] is called (the server does): then stored
//! articles leave their text out of the database, and readers get it back
//! through [`text`].

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// An extracted article as kept in the cache.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Doc {
    pub url: String,
    pub title: String,
    pub text: String,
    #[serde(default)]
    pub authors: Vec<String>,
    #[serde(default)]
    pub publish_date: Option<String>,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub language: String,
    #[serde(default)]
    pub top_image: String,
    #[serde(default)]
    pub keywords: Vec<String>,
    /// When it was written, RFC 3339.
    #[serde(default)]
    pub saved_at: String,
}

static DIR: OnceLock<PathBuf> = OnceLock::new();

/// Keeps articles' texts in `dir` from now on.
pub fn enable(dir: PathBuf) {
    let _ = DIR.set(dir);
}

/// Where the texts of the database at `db` are kept: the cache's
/// `articles` for the usual database, beside the file for any other, so two
/// databases never share (or delete) each other's texts.
pub fn dir_for(db: &Path) -> PathBuf {
    if db == crate::paths::database() {
        // Data, not cache: the database keeps no full text, so these files
        // are the only copy. Earlier versions kept them in the cache.
        crate::paths::moved(
            crate::paths::cache_dir().join("articles"),
            crate::paths::data_dir().join("articles"),
        )
    } else {
        // As the Go port does: news.db keeps news-articles.
        let stem = db.file_stem().map_or("db".into(), |s| s.to_string_lossy());
        db.with_file_name(format!("{stem}-articles"))
    }
}

/// The directory articles are kept in, when on.
pub fn dir() -> Option<&'static Path> {
    DIR.get().map(PathBuf::as_path)
}

/// Where the article of `url` is kept under `dir`.
pub fn path(dir: &Path, url: &str) -> PathBuf {
    let hex: String = Sha256::digest(url.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    dir.join(&hex[..2]).join(format!("{}.json.gz", &hex[2..]))
}

/// Writes an article under `dir`, atomically.
pub fn put_in(dir: &Path, doc: &Doc) -> std::io::Result<()> {
    let p = path(dir, &doc.url);
    if let Some(parent) = p.parent() {
        std::fs::create_dir_all(parent)?;
    }
    // A temp name per writer: two threads saving one URL must not share it.
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let tmp = p.with_extension(format!("tmp{}.{n}", std::process::id()));
    {
        let f = std::fs::File::create(&tmp)?;
        let mut gz = flate2::write::GzEncoder::new(f, flate2::Compression::fast());
        gz.write_all(&serde_json::to_vec(doc)?)?;
        gz.finish()?;
    }
    std::fs::rename(tmp, p)
}

/// Reads the article of `url` under `dir`, if kept.
pub fn get_in(dir: &Path, url: &str) -> Option<Doc> {
    let f = std::fs::File::open(path(dir, url)).ok()?;
    let mut s = Vec::new();
    flate2::read::GzDecoder::new(f).read_to_end(&mut s).ok()?;
    serde_json::from_slice::<Doc>(&s)
        .ok()
        .filter(|d| d.url == url)
}

/// Removes the article of `url` under `dir`, if kept.
pub fn remove_in(dir: &Path, url: &str) {
    let _ = std::fs::remove_file(path(dir, url));
}

/// Writes an article, when on; true if written.
pub fn put(doc: &Doc) -> bool {
    match dir() {
        Some(d) => match put_in(d, doc) {
            Ok(()) => true,
            Err(e) => {
                log::warn!("cannot keep the text of {}: {e}", doc.url);
                crate::metrics::incr("textcache.errors");
                false
            }
        },
        None => false,
    }
}

/// The kept text of `url`, when on and kept.
pub fn text(url: &str) -> Option<String> {
    get_in(dir()?, url).map(|d| d.text)
}

/// Removes the kept article of `url`, when on.
pub fn remove(url: &str) {
    if let Some(d) = dir() {
        remove_in(d, url);
    }
}

/// The page HTML of `url` from the download cache, if there.
pub fn html(url: &str) -> Option<String> {
    let dir = crate::paths::cache_dir().join("http");
    let e = crate::http_cache::get(&dir, &crate::network::FetchRequest::get(url))?;
    Some(e.response.text())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_article_is_kept_by_its_address() {
        let dir = std::env::temp_dir().join(format!("textcache-{}", std::process::id()));
        let doc = Doc {
            url: "https://a.example/2024/01/02/story".into(),
            title: "A story".into(),
            text: "Words of the story.".into(),
            authors: vec!["Jane Doe".into()],
            ..Doc::default()
        };
        put_in(&dir, &doc).unwrap();
        let p = path(&dir, &doc.url);
        let name = p.file_name().unwrap().to_str().unwrap();
        assert_eq!(name.len(), 62 + ".json.gz".len());
        assert_eq!(p.parent().unwrap().file_name().unwrap().len(), 2);
        assert_eq!(get_in(&dir, &doc.url), Some(doc.clone()));
        assert_eq!(get_in(&dir, "https://a.example/other"), None);
        remove_in(&dir, &doc.url);
        assert_eq!(get_in(&dir, &doc.url), None);
        std::fs::remove_dir_all(dir).ok();
    }
}
