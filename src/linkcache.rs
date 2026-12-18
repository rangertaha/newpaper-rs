//! The entity-linking cache: which stored entity a name means, looked up
//! in memory before any database read.
//!
//! A name is resolved once, by the rules and scoring of
//! [`crate::resolve`]; after that the same name in the same scope is the
//! same entity:
//!
//! - an author's byline on a site: `site:<domain>`, the site's roster
//!   (a site's writers are few, and the same byline is nearly always the
//!   same person);
//! - any other name in an article about a broad topic: the article's IPTC
//!   top-level topic (`jordan` in sport is not `jordan` in politics);
//! - the name alone, when one entity has taken nearly all of its uses;
//!   at start the entities seen in a few articles are counted so, from
//!   the database ([`LinkCache::seed`]), so a new run does not resolve
//!   every known name again.
//!
//! One hit in [`RECHECK_EVERY`] is resolved again anyway and compared:
//! the cache measures its own error rate (`linkcache_recheck_disagree`)
//! and corrects the entries that were wrong.

use std::collections::{HashMap, HashSet};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

use crate::metrics;

/// One hit in this many is resolved again and compared.
pub const RECHECK_EVERY: u64 = 100;
/// Share of a name's uses one entity must hold to be its meaning in any
/// scope, and the uses needed before that counts.
const DOMINANT_SHARE: f64 = 0.9;
const DOMINANT_USES: u32 = 2;
/// Entries held at most; past it the least used half goes.
const MAX_ENTRIES: usize = 500_000;

/// What a cached name means.
#[derive(Clone, Debug, Default)]
pub struct Linked {
    pub id: i64,
    uses: u32,
    /// Name forms already stored for the entity: a hit adding none needs
    /// no write to the entity.
    forms: HashSet<String>,
}

/// A name's type, folded key and scope.
type Key = (String, String, String);

#[derive(Default)]
struct Inner {
    exact: HashMap<Key, Linked>,
    /// Uses of each entity per (type, key), over every scope.
    senses: HashMap<(String, String), HashMap<i64, u32>>,
    /// Name forms stored for each entity, over every scope.
    forms: HashMap<i64, HashSet<String>>,
}

/// The cache.
#[derive(Default)]
pub struct LinkCache {
    inner: Mutex<Inner>,
    hits: AtomicU64,
}

/// A lookup's answer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Lookup {
    /// The entity, and whether all the given forms are known for it.
    Hit {
        id: i64,
        known_forms: bool,
    },
    /// The entity the cache holds, to be checked against a full
    /// resolution.
    Recheck(i64),
    Miss,
}

impl LinkCache {
    pub fn new() -> Self {
        Self::default()
    }

    /// The entity `key` of type `t` means in `scope`, if known.
    pub fn get(&self, t: &str, key: &str, scope: &str, forms: &[String]) -> Lookup {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let k = (t.to_string(), key.to_string(), scope.to_string());
        let found = inner
            .exact
            .get(&k)
            .map(|l| (l.id, forms.iter().all(|f| l.forms.contains(f))))
            .or_else(|| {
                dominant(&inner, t, key).map(|id| {
                    let known = inner
                        .forms
                        .get(&id)
                        .is_some_and(|k| forms.iter().all(|f| k.contains(f)));
                    (id, known)
                })
            });
        drop(inner);
        match found {
            None => {
                metrics::incr("linkcache.miss");
                Lookup::Miss
            }
            Some((id, known_forms)) => {
                let n = self.hits.fetch_add(1, Ordering::Relaxed) + 1;
                if n.is_multiple_of(RECHECK_EVERY) {
                    metrics::incr("linkcache.recheck");
                    Lookup::Recheck(id)
                } else {
                    metrics::incr("linkcache.hit");
                    Lookup::Hit { id, known_forms }
                }
            }
        }
    }

    /// Records that `key` of type `t` in `scope` is entity `id`, with the
    /// name forms now stored for it.
    pub fn put(&self, t: &str, key: &str, scope: &str, id: i64, forms: &[String]) {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if inner.exact.len() >= MAX_ENTRIES {
            prune(&mut inner);
        }
        let k = (t.to_string(), key.to_string(), scope.to_string());
        let e = inner.exact.entry(k).or_default();
        if e.id != id {
            // A corrected entry starts over.
            *e = Linked {
                id,
                ..Default::default()
            };
        }
        e.uses = e.uses.saturating_add(1);
        e.forms.extend(forms.iter().cloned());
        inner
            .forms
            .entry(id)
            .or_default()
            .extend(forms.iter().cloned());
        *inner
            .senses
            .entry((t.to_string(), key.to_string()))
            .or_default()
            .entry(id)
            .or_default() += 1;
    }

    /// The outcome of a recheck: whether the cache agreed with the full
    /// resolution; the entry now holds `resolved`.
    pub fn rechecked(&self, cached: i64, resolved: i64) {
        metrics::incr(if cached == resolved {
            "linkcache.recheck_agree"
        } else {
            "linkcache.recheck_disagree"
        });
    }

    /// Counts each stored entity as the meaning of its name in any scope,
    /// with its stored forms: (type, key, id, forms), from the database
    /// at start.
    pub fn seed(&self, entries: impl IntoIterator<Item = (String, String, i64, Vec<String>)>) {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let mut n = 0u64;
        for (t, key, id, forms) in entries {
            inner
                .senses
                .entry((t, key))
                .or_default()
                .insert(id, DOMINANT_USES);
            inner.forms.entry(id).or_default().extend(forms);
            n += 1;
        }
        metrics::add("linkcache.seeded", n);
    }

    /// Forgets an entity (merged into another, or deleted).
    pub fn forget(&self, id: i64) {
        self.forget_all(&[id]);
    }

    /// Forgets entities, in one pass over the cache: a repair joins
    /// thousands at once, and one pass each held the lock for minutes.
    pub fn forget_all(&self, ids: &[i64]) {
        if ids.is_empty() {
            return;
        }
        let ids: HashSet<i64> = ids.iter().copied().collect();
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.exact.retain(|_, l| !ids.contains(&l.id));
        inner.senses.retain(|_, s| {
            s.retain(|id, _| !ids.contains(id));
            !s.is_empty()
        });
        inner.forms.retain(|id, _| !ids.contains(id));
    }

    pub fn len(&self) -> usize {
        self.inner.lock().map_or(0, |i| i.exact.len())
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// The entity holding nearly all of a name's uses, if one does.
fn dominant(inner: &Inner, t: &str, key: &str) -> Option<i64> {
    let senses = inner.senses.get(&(t.to_string(), key.to_string()))?;
    let total: u32 = senses.values().sum();
    let (&id, &n) = senses.iter().max_by_key(|(_, n)| **n)?;
    (total >= DOMINANT_USES && n as f64 >= DOMINANT_SHARE * total as f64).then_some(id)
}

/// Drops the least used half of the entries.
fn prune(inner: &mut Inner) {
    let mut uses: Vec<u32> = inner.exact.values().map(|l| l.uses).collect();
    uses.sort_unstable();
    let cut = uses[uses.len() / 2];
    inner.exact.retain(|_, l| l.uses > cut);
    // The forms of entities no entry names any more go with them.
    let named: HashSet<i64> = inner
        .exact
        .values()
        .map(|l| l.id)
        .chain(inner.senses.values().flat_map(|s| s.keys().copied()))
        .collect();
    inner.forms.retain(|id, _| named.contains(id));
    metrics::incr("linkcache.pruned");
}

/// The scope of a name: an author's site, else the article's top-level
/// topic, else none.
pub fn scope(role: &str, site: &str, top_topic: &str) -> String {
    if role == "author" && !site.is_empty() {
        format!("site:{site}")
    } else if !top_topic.is_empty() {
        format!("topic:{top_topic}")
    } else {
        String::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn forms(f: &[&str]) -> Vec<String> {
        f.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn a_resolved_name_is_found_again_in_its_scope() {
        let c = LinkCache::new();
        assert_eq!(
            c.get("PERSON", "jordan", "topic:15000000", &[]),
            Lookup::Miss
        );
        c.put("PERSON", "jordan", "topic:15000000", 7, &forms(&["Jordan"]));
        c.put(
            "LOCATION",
            "jordan",
            "topic:11000000",
            9,
            &forms(&["Jordan"]),
        );
        assert_eq!(
            c.get("PERSON", "jordan", "topic:15000000", &forms(&["Jordan"])),
            Lookup::Hit {
                id: 7,
                known_forms: true
            }
        );
        assert_eq!(
            c.get(
                "LOCATION",
                "jordan",
                "topic:11000000",
                &forms(&["Jordan", "Hashemite Kingdom"])
            ),
            Lookup::Hit {
                id: 9,
                known_forms: false
            }
        );
    }

    #[test]
    fn one_meaning_for_nearly_all_uses_holds_in_any_scope() {
        let c = LinkCache::new();
        for _ in 0..9 {
            c.put("PERSON", "zelensky", "topic:11000000", 3, &[]);
        }
        c.put("PERSON", "zelensky", "topic:04000000", 3, &[]);
        assert!(matches!(
            c.get("PERSON", "zelensky", "topic:15000000", &[]),
            Lookup::Hit { id: 3, .. }
        ));
        // Two meanings: no guess outside their scopes.
        for _ in 0..5 {
            c.put("ORG", "apple", "topic:04000000", 1, &[]);
            c.put("ORG", "apple", "topic:20000000", 2, &[]);
        }
        assert_eq!(c.get("ORG", "apple", "topic:15000000", &[]), Lookup::Miss);
    }

    #[test]
    fn some_hits_are_rechecked_and_corrected() {
        let c = LinkCache::new();
        c.put("PERSON", "jane doe", "site:a.example", 5, &[]);
        let rechecks = (0..RECHECK_EVERY * 3)
            .filter(|_| {
                matches!(
                    c.get("PERSON", "jane doe", "site:a.example", &[]),
                    Lookup::Recheck(5)
                )
            })
            .count();
        assert_eq!(rechecks, 3);
        c.put("PERSON", "jane doe", "site:a.example", 6, &[]);
        assert!(matches!(
            c.get("PERSON", "jane doe", "site:a.example", &[]),
            Lookup::Hit { id: 6, .. } | Lookup::Recheck(6)
        ));
        // A merged or deleted entity is forgotten.
        c.forget(6);
        assert_eq!(
            c.get("PERSON", "jane doe", "site:a.example", &[]),
            Lookup::Miss
        );
    }

    #[test]
    fn seeded_names_are_known_in_any_scope() {
        let c = LinkCache::new();
        c.seed([(
            "ORG".to_string(),
            "usa today".to_string(),
            4,
            forms(&["USA Today", "USA TODAY"]),
        )]);
        assert_eq!(
            c.get("ORG", "usa today", "topic:04000000", &forms(&["USA Today"])),
            Lookup::Hit {
                id: 4,
                known_forms: true
            }
        );
        // A second meaning used as often: no longer settled.
        c.put("ORG", "usa today", "topic:04000000", 8, &[]);
        c.put("ORG", "usa today", "topic:04000000", 8, &[]);
        assert_eq!(
            c.get("ORG", "usa today", "topic:15000000", &[]),
            Lookup::Miss
        );
        c.forget_all(&[4, 8]);
        assert!(c.is_empty());
        assert_eq!(c.get("ORG", "usa today", "", &[]), Lookup::Miss);
    }

    #[test]
    fn authors_are_scoped_to_their_site() {
        assert_eq!(scope("author", "a.example", "04000000"), "site:a.example");
        assert_eq!(scope("", "a.example", "04000000"), "topic:04000000");
        assert_eq!(scope("", "a.example", ""), "");
    }
}
