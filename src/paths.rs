//! Where newspaper keeps its files.
//!
//! For a user, the XDG Base Directory locations:
//!
//! | what | where |
//! |---|---|
//! | client configuration | `$XDG_CONFIG_HOME/newspaper/config.toml` (`~/.config/newspaper/config.toml`) |
//! | service configuration | `$XDG_CONFIG_HOME/newspaper/newspaperd.toml` |
//! | data: articles database, learned profiles | `$XDG_DATA_HOME/newspaper` (`~/.local/share/newspaper`) |
//! | data: extracted article texts | `$XDG_DATA_HOME/newspaper/articles` |
//! | state: the service's sources and schedule | `$XDG_STATE_HOME/newspaper` (`~/.local/state/newspaper`) |
//! | logs: per-article traces (`spans.jsonl`) | `$XDG_STATE_HOME/newspaper` |
//! | cache: downloaded pages, seen article URLs, category lists | `$XDG_CACHE_HOME/newspaper` (`~/.cache/newspaper`) |
//!
//! Under systemd, the directories the unit asks for (`StateDirectory=`,
//! `CacheDirectory=`, `ConfigurationDirectory=`, `LogsDirectory=`) win, so
//! the service uses `/var/lib/newspaper` (data and state),
//! `/var/cache/newspaper`, `/var/log/newspaper` and `/etc/newspaper`
//! (`/etc/newspaper/newspaperd.toml`). The clients' system wide
//! configuration is `/etc/newspaper/config.toml`.

use std::path::{Path, PathBuf};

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

/// State directory: what the service keeps between runs that is neither
/// data nor configuration (its sources and schedule):
/// `$XDG_STATE_HOME/newspaper` (`~/.local/state/newspaper`), or
/// `/var/lib/newspaper` under systemd.
pub fn state_dir() -> PathBuf {
    systemd_dir("STATE_DIRECTORY").unwrap_or_else(|| xdg("XDG_STATE_HOME", ".local/state"))
}

/// Logs directory: the trace file. `/var/log/newspaper` under systemd
/// (`LogsDirectory=`), otherwise [`state_dir`] as XDG says for logs.
pub fn logs_dir() -> PathBuf {
    systemd_dir("LOGS_DIRECTORY").unwrap_or_else(state_dir)
}

/// `new`, after moving `old` there when only `old` exists (files of an
/// earlier version). If the move fails, `old` stays in use.
pub fn moved(old: PathBuf, new: PathBuf) -> PathBuf {
    if new.exists() || !old.exists() || old == new {
        return new;
    }
    if let Some(p) = new.parent() {
        let _ = std::fs::create_dir_all(p);
    }
    match std::fs::rename(&old, &new) {
        Ok(()) => {
            log::info!("moved {} to {}", old.display(), new.display());
            new
        }
        Err(e) => {
            log::warn!("cannot move {} to {}: {e}", old.display(), new.display());
            old
        }
    }
}

/// A temporary file beside `path`, unique to this write: several workers
/// may save the same file at once, and each renames its own into place.
pub fn tmp_for(path: &Path) -> PathBuf {
    use std::sync::atomic::{AtomicU64, Ordering};
    static N: AtomicU64 = AtomicU64::new(0);
    let name = path
        .file_name()
        .map_or("file".into(), |n| n.to_string_lossy());
    path.with_file_name(format!(
        ".{name}.{}.{}.tmp",
        std::process::id(),
        N.fetch_add(1, Ordering::Relaxed)
    ))
}

/// Writes `bytes` to `path` atomically: a unique temporary file renamed
/// over it.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let tmp = tmp_for(path);
    std::fs::write(&tmp, bytes)?;
    std::fs::rename(&tmp, path).inspect_err(|_| {
        let _ = std::fs::remove_file(&tmp);
    })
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

/// Default file of the daemon's sources and schedule, in [`state_dir`]
/// (it was in [`data_dir`] before; an existing one is moved).
pub fn daemon_state() -> PathBuf {
    moved(
        data_dir().join("sources.json"),
        state_dir().join("sources.json"),
    )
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
        assert!(state_dir().ends_with(APP));
        assert_eq!(daemon_state().file_name().unwrap(), "sources.json");
    }

    #[test]
    fn concurrent_saves_of_one_file_all_succeed() {
        // Crawls finishing together each save the profiles: with one shared
        // temporary name, a rename found it gone ("No such file").
        let dir = std::env::temp_dir().join(format!("np-atomic-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("profiles.json");
        let handles: Vec<_> = (0..16)
            .map(|i| {
                let path = path.clone();
                std::thread::spawn(move || {
                    (0..20).all(|_| write_atomic(&path, format!("{i}").as_bytes()).is_ok())
                })
            })
            .collect();
        assert!(handles.into_iter().all(|h| h.join().unwrap()));
        assert!(
            std::fs::read_to_string(&path)
                .unwrap()
                .parse::<u32>()
                .is_ok()
        );
        // No temporary file is left behind.
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn files_of_an_earlier_version_are_moved_once() {
        let dir = std::env::temp_dir().join(format!("np-moved-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let (old, new) = (dir.join("cache/articles"), dir.join("data/articles"));
        std::fs::create_dir_all(&old).unwrap();
        std::fs::write(old.join("a.json.gz"), b"x").unwrap();
        assert_eq!(moved(old.clone(), new.clone()), new);
        assert!(new.join("a.json.gz").exists() && !old.exists());
        // Nothing to move: the new place, as is.
        assert_eq!(moved(old.clone(), new.clone()), new);
        std::fs::remove_dir_all(dir).ok();
    }
}
