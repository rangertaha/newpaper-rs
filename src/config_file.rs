//! Configuration files.
//!
//! Settings are resolved in this order, later ones winning: built in
//! defaults, `/etc/newspaper/config.toml`, the user's
//! `~/.config/newspaper/config.toml` (see [`crate::paths`]), environment
//! variables, then command line flags. `--config FILE` (or
//! `NEWSPAPER_CONFIG`) reads that one file instead of the two.
//!
//! Every key is optional; unknown keys are errors, so a typo does not go
//! unnoticed. `newspaper config init` writes a commented template.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::{Config, Error, Result};

/// A commented template of every setting.
pub const TEMPLATE: &str = include_str!("../resources/config.toml");

macro_rules! section {
    ($(#[$m:meta])* $name:ident { $($(#[$fm:meta])* $f:ident : $t:ty),* $(,)? }) => {
        $(#[$m])*
        #[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
        #[serde(deny_unknown_fields)]
        pub struct $name {
            $($(#[$fm])* #[serde(default, skip_serializing_if = "Option::is_none")] pub $f: Option<$t>,)*
        }
        impl $name {
            /// Values of `other` replace those of `self`.
            pub fn merge(&mut self, other: $name) {
                $(if other.$f.is_some() { self.$f = other.$f; })*
            }
        }
    };
}

section!(
    /// `[http]`: downloading.
    Http {
        /// User-Agent header.
        user_agent: String,
        /// Seconds to wait for a response.
        request_timeout: u64,
        /// Proxy URL for HTTP and HTTPS.
        proxy: String,
        verify_ssl: bool,
        honor_robots_txt: bool,
        allow_private_hosts: bool,
        follow_meta_refresh: bool,
        /// Parallel downloads.
        threads: usize,
        /// Extra request headers.
        headers: BTreeMap<String, String>,
        cookies: BTreeMap<String, String>,
    }
);

section!(
    /// `[extract]`: parsing.
    Extract {
        /// Language code; detected from the page when not set.
        language: String,
        /// Download images to find the top image.
        fetch_images: bool,
        /// Keywords and summary.
        nlp: bool,
        max_keywords: usize,
        max_summary_sentences: usize,
        min_word_count: usize,
        min_sentence_count: usize,
        /// Use the trained block model next to the heuristic.
        block_model: bool,
    }
);

section!(
    /// `[learning]`: per site profiles and the article classifier.
    Learning {
        enabled: bool,
        /// File of the profiles; default `$XDG_DATA_HOME/newspaper/profiles.json`.
        profiles: PathBuf,
    }
);

section!(
    /// `[storage]`: the article database.
    Storage {
        /// SQLite file; default `$XDG_DATA_HOME/newspaper/articles.db`.
        database: PathBuf,
    }
);

section!(
    /// `[daemon]`: newspaperd.
    Daemon {
        /// Address of the gRPC control interface.
        listen: String,
        /// Minutes between crawls of a site without history.
        interval: u64,
        min_interval: u64,
        max_interval: u64,
        /// Crawls running at once.
        workers: usize,
        /// Most articles downloaded per crawl.
        limit: u32,
        /// File of the sources and their schedule.
        state: PathBuf,
        /// Sites added on start, besides those added with `newspaper daemon add`.
        sources: Vec<String>,
    }
);

/// The contents of configuration files.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConfigFile {
    #[serde(default, skip_serializing_if = "is_default")]
    pub http: Http,
    #[serde(default, skip_serializing_if = "is_default")]
    pub extract: Extract,
    #[serde(default, skip_serializing_if = "is_default")]
    pub learning: Learning,
    #[serde(default, skip_serializing_if = "is_default")]
    pub storage: Storage,
    #[serde(default, skip_serializing_if = "is_default")]
    pub daemon: Daemon,
}

fn is_default<T: Default + PartialEq>(v: &T) -> bool {
    *v == T::default()
}

/// `~/` at the start of a path is the home directory.
fn expand(p: &Path) -> PathBuf {
    match (p.strip_prefix("~"), std::env::var_os("HOME")) {
        (Ok(rest), Some(h)) => PathBuf::from(h).join(rest),
        _ => p.to_path_buf(),
    }
}

impl ConfigFile {
    /// Parses one file's text.
    pub fn parse(text: &str) -> std::result::Result<Self, String> {
        let mut c: ConfigFile = toml::from_str(text).map_err(|e| e.to_string())?;
        for p in [
            &mut c.learning.profiles,
            &mut c.storage.database,
            &mut c.daemon.state,
        ]
        .into_iter()
        .flatten()
        {
            *p = expand(p);
        }
        Ok(c)
    }

    /// Reads one file.
    pub fn read(path: &Path) -> Result<Self> {
        let text = std::fs::read_to_string(path)?;
        Self::parse(&text).map_err(|e| Error::Config(format!("{}: {e}", path.display())))
    }

    /// Values of `other` replace those of `self`.
    pub fn merge(&mut self, other: ConfigFile) {
        self.http.merge(other.http);
        self.extract.merge(other.extract);
        self.learning.merge(other.learning);
        self.storage.merge(other.storage);
        self.daemon.merge(other.daemon);
    }

    /// Reads `explicit` alone, or else the system and user files that
    /// exist ([`crate::paths::config_files`]). Returns the settings and
    /// the files read.
    pub fn load(explicit: Option<&Path>) -> Result<(Self, Vec<PathBuf>)> {
        if let Some(p) = explicit {
            return Ok((Self::read(p)?, vec![p.to_path_buf()]));
        }
        let mut c = ConfigFile::default();
        let mut read = Vec::new();
        for p in crate::paths::config_files() {
            match Self::read(&p) {
                Ok(f) => {
                    c.merge(f);
                    read.push(p);
                }
                Err(Error::Io(e)) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(e),
            }
        }
        Ok((c, read))
    }

    /// Sets what the file says on `config`; what it does not say keeps
    /// its value.
    pub fn apply(&self, config: &mut Config) -> Result<()> {
        let h = &self.http;
        if let Some(ua) = &h.user_agent {
            config.set_user_agent(ua);
        }
        if let Some(t) = h.request_timeout {
            config.request_timeout = Duration::from_secs(t);
        }
        if let Some(p) = &h.proxy {
            config.proxy = Some(p.clone()).filter(|p| !p.is_empty());
        }
        if let Some(v) = h.verify_ssl {
            config.verify_ssl = v;
        }
        if let Some(v) = h.honor_robots_txt {
            config.honor_robots_txt = v;
        }
        if let Some(v) = h.allow_private_hosts {
            config.allow_private_hosts = v;
        }
        if let Some(v) = h.follow_meta_refresh {
            config.follow_meta_refresh = v;
        }
        if let Some(n) = h.threads {
            config.number_threads = n.max(1);
        }
        if let Some(hs) = &h.headers {
            config.headers.extend(hs.clone());
        }
        if let Some(cs) = &h.cookies {
            config.cookies.extend(cs.clone());
        }
        let e = &self.extract;
        if let Some(l) = &e.language {
            config.set_language(l)?;
        }
        if let Some(v) = e.fetch_images {
            config.fetch_images = v;
        }
        if let Some(n) = e.max_keywords {
            config.max_keywords = n;
        }
        if let Some(n) = e.max_summary_sentences {
            config.max_summary_sent = n;
        }
        if let Some(n) = e.min_word_count {
            config.min_word_count = n;
        }
        if let Some(n) = e.min_sentence_count {
            config.min_sent_count = n;
        }
        if e.block_model == Some(false) {
            config.block_model = None;
        }
        Ok(())
    }

    /// The database file: the file's, or the default.
    pub fn database(&self) -> PathBuf {
        self.storage
            .database
            .clone()
            .unwrap_or_else(crate::paths::database)
    }

    /// The profiles file: the file's, or the default.
    pub fn profiles(&self) -> PathBuf {
        self.learning
            .profiles
            .clone()
            .unwrap_or_else(crate::paths::profiles)
    }

    /// Whether to learn and use what was learned.
    pub fn learning_enabled(&self) -> bool {
        self.learning.enabled.unwrap_or(true)
    }

    /// The settings as TOML.
    pub fn to_toml(&self) -> String {
        toml::to_string_pretty(self).unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn template_parses_and_is_empty() {
        // Every line of the template is commented out: it changes nothing.
        assert_eq!(ConfigFile::parse(TEMPLATE).unwrap(), ConfigFile::default());
        // Uncommented, it is valid too.
        let uncommented: String = TEMPLATE
            .lines()
            .map(|l| {
                l.strip_prefix("# ")
                    .filter(|r| r.contains(" = ") || r.starts_with('['))
                    .unwrap_or(l)
            })
            .map(|l| format!("{l}\n"))
            .collect();
        ConfigFile::parse(&uncommented).unwrap();
    }

    #[test]
    fn layers_and_apply() {
        let mut a = ConfigFile::parse("[http]\nrequest_timeout = 20\nproxy = \"http://p:1\"\n[storage]\ndatabase = \"~/x.db\"").unwrap();
        let b = ConfigFile::parse(
            "[http]\nrequest_timeout = 5\n[extract]\nlanguage = \"de\"\nblock_model = false",
        )
        .unwrap();
        a.merge(b);
        assert_eq!(a.http.request_timeout, Some(5));
        assert_eq!(a.http.proxy.as_deref(), Some("http://p:1"));
        assert!(!a.database().starts_with("~"));
        let mut c = Config::default();
        a.apply(&mut c).unwrap();
        assert_eq!(c.request_timeout, Duration::from_secs(5));
        assert_eq!(c.language(), "de");
        assert!(c.block_model.is_none());
        assert!(
            ConfigFile::parse("[http]\ntimeout = 3")
                .unwrap_err()
                .contains("unknown field")
        );
        let mut bad = ConfigFile::default();
        bad.extract.language = Some("xx-nope".into());
        assert!(bad.apply(&mut Config::default()).is_err());
    }
}
