//! Desktop notifications of newspaperd (feature `daemon`).
//!
//! After a crawl that stored new articles, stored articles that match the
//! watch rules (`[watch]`, see [`crate::watch`]), or failed, newspaperd
//! runs `notify-send`, or the command of `[notifications]`. `notify-send` needs
//! a desktop session: a newspaperd run by a logged-in user (for example
//! with `systemctl --user`), not the system service.

use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};

use crate::config_file::Notifications;

/// When and how to notify.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notifier {
    pub enabled: bool,
    pub new_articles: bool,
    pub min_new: u64,
    pub errors: bool,
    /// Articles that match the watch rules get a notification of their
    /// own.
    pub matches: bool,
    /// Run by `sh -c` instead of `notify-send`.
    pub command: Option<String>,
}

/// A new article that matches watch rules.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hit {
    pub title: String,
    pub url: String,
    /// The rules it matches, as [`crate::watch::Watch::rules`] names them.
    pub rules: Vec<String>,
}

impl Default for Notifier {
    /// Off: a daemon embedded in a program notifies only when asked to.
    fn default() -> Self {
        Notifier {
            enabled: false,
            new_articles: true,
            min_new: 1,
            errors: true,
            matches: true,
            command: None,
        }
    }
}

/// What happened.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Event {
    NewArticles,
    Matches,
    Error,
}

impl Event {
    pub fn as_str(self) -> &'static str {
        match self {
            Event::NewArticles => "new_articles",
            Event::Matches => "matches",
            Event::Error => "error",
        }
    }
}

/// A notification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notice {
    pub event: Event,
    pub title: String,
    pub body: String,
    pub source: String,
    pub new: u64,
    /// The watch rules matched, for [`Event::Matches`].
    pub rules: Vec<String>,
}

static NO_NOTIFY_SEND: AtomicBool = AtomicBool::new(false);

impl Notifier {
    /// From `[notifications]`: on unless `enabled = false`.
    pub fn from_config(n: &Notifications) -> Self {
        let d = Notifier::default();
        Notifier {
            enabled: n.enabled.unwrap_or(true),
            new_articles: n.new_articles.unwrap_or(d.new_articles),
            min_new: n.min_new.unwrap_or(d.min_new).max(1),
            errors: n.errors.unwrap_or(d.errors),
            matches: n.matches.unwrap_or(d.matches),
            command: n.command.clone().filter(|c| !c.trim().is_empty()),
        }
    }

    /// The notifications a crawl of `source` deserves. `titles` are those
    /// of the new articles, `hits` those that match the watch rules; `error` is
    /// empty when it went well.
    pub fn notices(
        &self,
        source: &str,
        site: &str,
        new: u64,
        titles: &[String],
        hits: &[Hit],
        error: &str,
    ) -> Vec<Notice> {
        let mut out = Vec::new();
        if !self.enabled {
            return out;
        }
        if !error.is_empty() {
            if self.errors {
                out.push(Notice {
                    event: Event::Error,
                    title: format!("{site}: crawl failed"),
                    body: error.to_string(),
                    source: source.to_string(),
                    new,
                    rules: Vec::new(),
                });
            }
            return out;
        }
        const SHOWN: usize = 3;
        if self.matches && !hits.is_empty() {
            let mut found: Vec<String> = Vec::new();
            for k in hits.iter().flat_map(|h| &h.rules) {
                if !found.contains(k) {
                    found.push(k.clone());
                }
            }
            let mut body: Vec<String> = hits
                .iter()
                .take(SHOWN)
                .map(|h| format!("• {} ({})", h.title.trim(), h.rules.join(", ")))
                .collect();
            if hits.len() > SHOWN {
                body.push(format!("and {} more", hits.len() - SHOWN));
            }
            out.push(Notice {
                event: Event::Matches,
                title: format!(
                    "{site}: {} article{} on {}",
                    hits.len(),
                    if hits.len() == 1 { "" } else { "s" },
                    found.join(", ")
                ),
                body: body.join("\n"),
                source: source.to_string(),
                new,
                rules: found,
            });
        }
        if self.new_articles && new >= self.min_new {
            let mut body: Vec<String> = titles
                .iter()
                .filter(|t| !t.trim().is_empty())
                .take(SHOWN)
                .map(|t| format!("• {}", t.trim()))
                .collect();
            let more = new.saturating_sub(body.len() as u64);
            if more > 0 && !body.is_empty() {
                body.push(format!("and {more} more"));
            }
            out.push(Notice {
                event: Event::NewArticles,
                title: format!(
                    "{site}: {new} new article{}",
                    if new == 1 { "" } else { "s" }
                ),
                body: body.join("\n"),
                source: source.to_string(),
                new,
                rules: Vec::new(),
            });
        }
        out
    }

    /// Sends `n` without waiting for it.
    pub fn send(&self, n: &Notice) {
        let mut cmd = match &self.command {
            Some(c) => {
                let mut cmd = Command::new("sh");
                cmd.arg("-c").arg(c);
                cmd
            }
            None => {
                if NO_NOTIFY_SEND.load(Ordering::Relaxed) {
                    return;
                }
                let mut cmd = Command::new("notify-send");
                cmd.arg("--app-name=newspaperd");
                if n.event == Event::Error {
                    cmd.arg("--urgency=critical");
                }
                cmd.arg(&n.title).arg(&n.body);
                cmd
            }
        };
        cmd.env("NEWSPAPER_EVENT", n.event.as_str())
            .env("NEWSPAPER_TITLE", &n.title)
            .env("NEWSPAPER_BODY", &n.body)
            .env("NEWSPAPER_SOURCE", &n.source)
            .env("NEWSPAPER_NEW", n.new.to_string())
            .env("NEWSPAPER_MATCHES", n.rules.join(","))
            .stdin(Stdio::null())
            .stdout(Stdio::null());
        match cmd.spawn() {
            // Reaped on a thread of its own: a slow command holds up nothing.
            Ok(mut child) => {
                std::thread::spawn(move || match child.wait() {
                    Ok(s) if !s.success() => log::debug!("notification command: {s}"),
                    Err(e) => log::debug!("notification command: {e}"),
                    _ => {}
                });
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound && self.command.is_none() => {
                NO_NOTIFY_SEND.store(true, Ordering::Relaxed);
                log::warn!(
                    "no notify-send for desktop notifications: install it (libnotify) or set \
                     command in [notifications]"
                );
            }
            Err(e) => log::warn!("cannot send a notification: {e}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_deserves_a_notice() {
        let n = Notifier::from_config(&Notifications::default());
        assert!(n.enabled, "on by default in the service");
        let titles: Vec<String> = (1..=5).map(|i| format!("Story {i}")).collect();
        let x = n.notices("https://a.example", "a.example", 5, &titles, &[], "");
        assert_eq!(x.len(), 1);
        assert_eq!(x[0].title, "a.example: 5 new articles");
        assert_eq!(x[0].body, "• Story 1\n• Story 2\n• Story 3\nand 2 more");
        assert!(n.notices("u", "s", 0, &[], &[], "").is_empty());
        let e = n.notices("u", "s", 0, &[], &[], "timed out");
        assert_eq!(
            (e[0].event, e[0].body.as_str()),
            (Event::Error, "timed out")
        );

        let quiet = Notifier::from_config(&Notifications {
            min_new: Some(10),
            errors: Some(false),
            ..Default::default()
        });
        assert!(quiet.notices("u", "s", 5, &titles, &[], "").is_empty());
        assert!(quiet.notices("u", "s", 0, &[], &[], "boom").is_empty());
        assert!(
            Notifier::default()
                .notices("u", "s", 5, &titles, &[], "")
                .is_empty()
        );
    }

    #[test]
    fn matches() {
        let n = Notifier::from_config(&Notifications {
            new_articles: Some(false),
            ..Default::default()
        });
        let hits = vec![
            Hit {
                title: "One".into(),
                url: "u1".into(),
                rules: vec!["climate".into()],
            },
            Hit {
                title: "Two".into(),
                url: "u2".into(),
                rules: vec![r"/\bCVE-\d+/".into(), "climate".into()],
            },
        ];
        let x = n.notices("u", "a.example", 7, &[], &hits, "");
        assert_eq!(x.len(), 1, "new_articles = false: matches only");
        assert_eq!(x[0].event, Event::Matches);
        assert_eq!(x[0].title, r"a.example: 2 articles on climate, /\bCVE-\d+/");
        assert_eq!(x[0].body, "• One (climate)\n• Two (/\\bCVE-\\d+/, climate)");
        assert_eq!(x[0].rules, vec!["climate", r"/\bCVE-\d+/"]);
        let quiet = Notifier::from_config(&Notifications {
            matches: Some(false),
            new_articles: Some(false),
            ..Default::default()
        });
        assert!(
            quiet
                .notices("u", "a.example", 7, &[], &hits, "")
                .is_empty()
        );
    }

    #[test]
    fn runs_the_command() {
        let dir = std::env::temp_dir().join(format!("np-notify-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let out = dir.join("out");
        let n = Notifier {
            enabled: true,
            command: Some(format!(
                "printf '%s|%s|%s' \"$NEWSPAPER_EVENT\" \"$NEWSPAPER_NEW\" \"$NEWSPAPER_TITLE\" > '{}'",
                out.display()
            )),
            ..Default::default()
        };
        let x = n.notices("u", "s.example", 1, &["One".into()], &[], "");
        n.send(&x[0]);
        let mut got = String::new();
        for _ in 0..100 {
            got = std::fs::read_to_string(&out).unwrap_or_default();
            if !got.is_empty() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert_eq!(got, "new_articles|1|s.example: 1 new article");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
