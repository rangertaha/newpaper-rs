//! Where newspaper keeps its files.
//!
//! For a user, the XDG Base Directory locations:
//!
//! | what | where |
//! |---|---|
//! | client configuration | `$XDG_CONFIG_HOME/newspaper/config.toml` (`~/.config/newspaper/config.toml`) |
//! | service configuration | `$XDG_CONFIG_HOME/newspaper/newspaperd.toml` |
//! | data: articles database, learned profiles | `$XDG_DATA_HOME/newspaper` (`~/.local/share/newspaper`) |
//! | cache: seen article URLs, category lists | `$XDG_CACHE_HOME/newspaper` (`~/.cache/newspaper`) |
//!
//! Under systemd, the directories the unit asks for (`StateDirectory=`,
//! `CacheDirectory=`, `ConfigurationDirectory=`) win, so the service uses
//! `/var/lib/newspaper`, `/var/cache/newspaper` and `/etc/newspaper`
//! (`/etc/newspaper/newspaperd.toml`). The clients' system wide
//! configuration is `/etc/newspaper/config.toml`.

use std::path::PathBuf;

/// Name of the directories under the base directories.
pub const APP: &str = "newspaper";

/// System wide configuration, read before the user's.
pub const SYSTEM_CONFIG: &str = "/etc/newspaper/config.toml";

fn env_dir(name: &str) -> Option<PathBuf> {
    // The XDG spec says relative paths are invalid and must be ignored.
    std::env::var_os(name)
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
}

/// systemd passes a colon separated list; the first one is ours.
fn systemd_dir(name: &str) -> Option<PathBuf> {
    let v = std::env::var(name).ok()?;
    let first = v.split(':').next()?;
    let p = PathBuf::from(first);
    p.is_absolute().then_some(p)
}

fn home() -> Option<PathBuf> {
    env_dir("HOME")
}

fn xdg(var: &str, fallback: &str) -> PathBuf {
    env_dir(var)
        .or_else(|| home().map(|h| h.join(fallback)))
        .unwrap_or_else(|| std::env::temp_dir().join(format!("{APP}-{}", whoami())))
        .join(APP)
}

fn whoami() -> String {
    std::env::var("USER").unwrap_or_else(|_| "user".into())
}

/// Configuration directory.
pub fn config_dir() -> PathBuf {
    systemd_dir("CONFIGURATION_DIRECTORY").unwrap_or_else(|| xdg("XDG_CONFIG_HOME", ".config"))
}

/// Data directory: the database and the learned profiles.
pub fn data_dir() -> PathBuf {
    systemd_dir("STATE_DIRECTORY").unwrap_or_else(|| xdg("XDG_DATA_HOME", ".local/share"))
}

/// Cache directory: files that can be deleted at any time.
pub fn cache_dir() -> PathBuf {
    systemd_dir("CACHE_DIRECTORY").unwrap_or_else(|| xdg("XDG_CACHE_HOME", ".cache"))
}

/// The user's configuration file.
pub fn user_config() -> PathBuf {
    config_dir().join("config.toml")
}

/// The service's configuration file, `newspaperd.toml` in
/// [`config_dir`]: `/etc/newspaper` under systemd.
pub fn daemon_config() -> PathBuf {
    config_dir().join("newspaperd.toml")
}

/// The client's configuration files that are read, in order (later ones win).
pub fn config_files() -> Vec<PathBuf> {
    let mut v = vec![PathBuf::from(SYSTEM_CONFIG)];
    let user = user_config();
    if !v.contains(&user) {
        v.push(user);
    }
    v
}

/// Default database file.
pub fn database() -> PathBuf {
    data_dir().join("articles.db")
}

/// Default file of the learned profiles.
pub fn profiles() -> PathBuf {
    data_dir().join("profiles.json")
}

/// Default file of the daemon's sources and schedule.
pub fn daemon_state() -> PathBuf {
    data_dir().join("sources.json")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layout() {
        // Only checks the shape: the environment is the test runner's.
        assert!(data_dir().ends_with(APP));
        assert!(cache_dir().ends_with(APP));
        assert_eq!(database().file_name().unwrap(), "articles.db");
        assert_eq!(config_files()[0], PathBuf::from(SYSTEM_CONFIG));
        assert!(user_config().ends_with("newspaper/config.toml"));
    }
}
