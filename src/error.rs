//! Error type.

/// Errors from downloading, parsing and storing articles.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// An article method was called in the wrong order, or a download failed.
    #[error("{0}")]
    Article(String),
    /// The URL points to binary content (a PDF, image, archive...).
    #[error("article is binary data: {0}")]
    BinaryData(String),
    /// The URL resolves to a private, loopback or link-local address.
    #[error("blocked request to non-public host: {0}")]
    PrivateHost(String),
    /// The host's name could not be resolved.
    #[error("{0}")]
    Dns(String),
    /// robots.txt does not allow the URL.
    #[error("access denied by robots.txt: {0}")]
    Robots(String),
    /// The host refused too many requests or showed a bot check; it is
    /// left alone for a while.
    #[error("{0} is left alone for {1}s after refusing requests")]
    HostBackoff(String, u64),
    /// The language has no stop word list.
    #[error("unsupported language {0:?}; see `newspaper languages`")]
    Language(String),
    #[error("invalid url {0:?}")]
    Url(String),
    #[error("configuration: {0}")]
    Config(String),
    #[error("http error: {}", chain(.0))]
    Http(#[from] reqwest::Error),
    #[error("{0}")]
    Io(#[from] std::io::Error),
    #[error("{0}")]
    Json(#[from] serde_json::Error),
    #[error("newspaperd: {0}")]
    Daemon(String),
    /// The local language model (Ollama) failed or answered nothing useful.
    #[error("ollama: {0}")]
    Llm(String),
    #[cfg(feature = "db")]
    #[error("database error: {0}")]
    Db(#[from] sea_orm::DbErr),
}

pub type Result<T, E = Error> = std::result::Result<T, E>;

/// An error and its causes, "a: b: c", so "error sending request" says
/// why (DNS, connection refused, TLS, timeout...).
fn chain(e: &dyn std::error::Error) -> String {
    let mut out = e.to_string();
    let mut cause = e.source();
    while let Some(c) = cause {
        let c_s = c.to_string();
        if !out.contains(&c_s) {
            out.push_str(": ");
            out.push_str(&c_s);
        }
        cause = c.source();
    }
    out
}
