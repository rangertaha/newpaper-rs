//! Desktop notifications of newspaperd (feature `daemon`).
//!
//! Users are notified only of new articles that match the watch rules
//! (`[watch]`: keywords and regular expressions, see [`crate::watch`]):
//! after a crawl that stored some, newspaperd runs `notify-send`, or the
//! command of `[notifications]`. `notify-send` needs a desktop session: a
//! newspaperd run by a logged-in user (for example with `systemctl
//! --user`), not the system service.

use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};

use crate::config_file::Notifications;

/// Whether and how to notify.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Notifier {
    /// Off by default, in the service too: on with `enabled = true`.
    pub enabled: bool,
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

/// A notification: the articles of one crawl that match.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notice {
    pub title: String,
    pub body: String,
    /// The site crawled.
    pub source: String,
    /// The watch rules matched.
    pub rules: Vec<String>,
    /// The matching articles' URLs.
    pub urls: Vec<String>,
}

static NO_NOTIFY_SEND: AtomicBool = AtomicBool::new(false);

impl Notifier {
    /// From `[notifications]`: off unless `enabled = true`.
    pub fn from_config(n: &Notifications) -> Self {
        Notifier {
            enabled: n.enabled.unwrap_or(false),
            command: n.command.clone().filter(|c| !c.trim().is_empty()),
        }
    }

    /// The notification a crawl of `source` deserves: one if it stored
    /// articles matching the watch rules (`hits`), none otherwise.
    pub fn notice(&self, source: &str, site: &str, hits: &[Hit]) -> Option<Notice> {
        if !self.enabled || hits.is_empty() {
            return None;
        }
        const SHOWN: usize = 3;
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
        Some(Notice {
            title: format!(
                "{site}: {} article{} on {}",
                hits.len(),
                if hits.len() == 1 { "" } else { "s" },
                found.join(", ")
            ),
            body: body.join("\n"),
            source: source.to_string(),
            rules: found,
            urls: hits.iter().map(|h| h.url.clone()).collect(),
        })
    }

    /// A notification of a story that matches watch rules.
    pub fn story_notice(&self, title: &str, rules: &[String], urls: &[String]) -> Option<Notice> {
        if !self.enabled || rules.is_empty() {
            return None;
        }
        Some(Notice {
            title: format!("Story on {}", rules.join(", ")),
            body: format!("{}\n{} sources", title.trim(), urls.len()),
            source: "stories".to_string(),
            rules: rules.to_vec(),
            urls: urls.to_vec(),
        })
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
                cmd.arg(&n.title).arg(&n.body);
                cmd
            }
        };
        cmd.env("NEWSPAPER_TITLE", &n.title)
            .env("NEWSPAPER_BODY", &n.body)
            .env("NEWSPAPER_SOURCE", &n.source)
            .env("NEWSPAPER_MATCHES", n.rules.join(","))
            .env("NEWSPAPER_URLS", n.urls.join("\n"))
            .stdin(Stdio::null())
            .stdout(Stdio::null());
        match cmd.spawn() {
            // Reaped on a thread of its own: a slow command holds up nothing.
            Ok(mut child) => {
                std::thread::spawn(move || match child.wait() {
                    Ok(s) if !s.success() => {
                        crate::metrics::incr("daemon.notification_errors");
                        log::warn!("notification command: {s}");
                    }
                    Err(e) => {
                        crate::metrics::incr("daemon.notification_errors");
                        log::warn!("notification command: {e}");
                    }
                    _ => {}
                });
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound && self.command.is_none() => {
                crate::metrics::incr("daemon.notification_errors");
                NO_NOTIFY_SEND.store(true, Ordering::Relaxed);
                log::warn!(
                    "no notify-send for desktop notifications: install it (libnotify) or set \
                     command in [notifications]"
                );
            }
            Err(e) => {
                crate::metrics::incr("daemon.notification_errors");
                log::warn!("cannot send a notification: {e}");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hits() -> Vec<Hit> {
        vec![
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
        ]
    }

    #[test]
    fn only_matches() {
        assert!(
            !Notifier::from_config(&Notifications::default()).enabled,
            "off unless enabled"
        );
        let n = Notifier::from_config(&Notifications {
            enabled: Some(true),
            ..Default::default()
        });
        assert_eq!(n.notice("u", "a.example", &[]), None, "no match, no notice");
        let x = n.notice("u", "a.example", &hits()).unwrap();
        assert_eq!(x.title, r"a.example: 2 articles on climate, /\bCVE-\d+/");
        assert_eq!(x.body, "• One (climate)\n• Two (/\\bCVE-\\d+/, climate)");
        assert_eq!(x.rules, vec!["climate", r"/\bCVE-\d+/"]);
        assert_eq!(x.urls, vec!["u1", "u2"]);
        let off = Notifier::from_config(&Notifications {
            enabled: Some(false),
            ..Default::default()
        });
        assert_eq!(off.notice("u", "a.example", &hits()), None);
        assert_eq!(Notifier::default().notice("u", "a.example", &hits()), None);
    }

    #[test]
    fn runs_the_command() {
        let dir = std::env::temp_dir().join(format!("np-notify-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let out = dir.join("out");
        let n = Notifier {
            enabled: true,
            command: Some(format!(
                "printf '%s|%s|%s' \"$NEWSPAPER_MATCHES\" \"$NEWSPAPER_URLS\" \"$NEWSPAPER_TITLE\" > '{}'",
                out.display()
            )),
        };
        let x = n.notice("u", "s.example", &hits()[..1]).unwrap();
        n.send(&x);
        let mut got = String::new();
        for _ in 0..100 {
            got = std::fs::read_to_string(&out).unwrap_or_default();
            if !got.is_empty() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert_eq!(got, "climate|u1|s.example: 1 article on climate");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
