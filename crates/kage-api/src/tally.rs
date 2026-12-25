//! What each key has read of each site lately, and what of its own is under
//! way there: what the advisory on a request's volume counts from memory
//! (spec §16.7).
//!
//! It limits nothing. A request of the key that counted against a daily cap
//! is kept with the persona that made it, by the quarter hour, for a day and
//! two hours: enough for any persona's own midnight. A fetch under way is
//! kept until it ends. The pages of the key's jobs that wait are in the
//! store, and the advisory reads them there.
//!
//! One key never takes the others' room: a key keeps at most
//! [`SITES_PER_KEY`] sites, and all keys together at most [`SITES`]. A site
//! past them is counted as one nothing was read of, and the server says so
//! once a day for the key.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};

use jiff::{Timestamp, civil};
use kage_core::domain::Attempt;
use kage_core::ids::{ApiKeyId, PersonaId};
use kage_core::persona::place::utc_day;

/// The most sites one key's reading is kept of.
pub(crate) const SITES_PER_KEY: usize = 2_000;

/// The most sites kept of all keys together.
pub(crate) const SITES: usize = 50_000;

/// A quarter hour, in seconds: every time zone's midnight falls on one.
const QUARTER: i64 = 900;

/// How many quarter hours a count is kept: a day, and the two hours by which
/// a time zone's midnight may be further from UTC's than a day.
const KEPT: i64 = 26 * 4;

/// Requests counted by the quarter hour, the oldest first.
#[derive(Debug, Default)]
struct Quarters(Vec<(i64, u64)>);

impl Quarters {
    fn add(&mut self, at: Timestamp) {
        let quarter = at.as_second().div_euclid(QUARTER);
        self.forget_before(quarter - KEPT);
        match self.0.iter().position(|(kept, _)| *kept >= quarter) {
            Some(index) if self.0[index].0 == quarter => self.0[index].1 += 1,
            Some(index) => self.0.insert(index, (quarter, 1)),
            None => self.0.push((quarter, 1)),
        }
    }

    fn forget_before(&mut self, quarter: i64) {
        self.0.retain(|(kept, _)| *kept >= quarter);
    }

    /// The requests from `since` on, which is a quarter hour's start.
    fn since(&self, since: Timestamp) -> u64 {
        let quarter = since.as_second().div_euclid(QUARTER);
        self.0
            .iter()
            .filter(|(kept, _)| *kept >= quarter)
            .map(|(_, count)| count)
            .sum()
    }
}

/// What a key has of one site.
#[derive(Debug, Default)]
struct Site {
    /// Its requests there, whoever made them.
    all: Quarters,
    /// The same, by the persona that made them.
    personas: HashMap<PersonaId, Quarters>,
    /// Its fetches under way there, by the persona of their session (none
    /// outside a session).
    under_way: HashMap<Option<PersonaId>, u64>,
}

impl Site {
    /// Whether nothing is kept that a count would find at `now`.
    fn is_spent(&mut self, now: Timestamp) -> bool {
        let oldest = now.as_second().div_euclid(QUARTER) - KEPT;
        self.all.forget_before(oldest);
        self.personas.retain(|_, quarters| {
            quarters.forget_before(oldest);
            !quarters.0.is_empty()
        });
        self.all.0.is_empty() && self.under_way.is_empty()
    }
}

/// What a key has of its sites.
#[derive(Debug, Default)]
struct Key {
    sites: HashMap<String, Site>,
    /// The day it was last said that a site of the key is not counted.
    told: Option<civil::Date>,
}

#[derive(Debug, Default)]
struct Kept {
    keys: HashMap<ApiKeyId, Key>,
    sites: usize,
}

impl Kept {
    /// The key's count of a site, made when there is room.
    fn site(&mut self, key: ApiKeyId, site: &str, now: Timestamp) -> Option<&mut Site> {
        let room = self.sites < SITES;
        let kept = self.keys.entry(key).or_default();
        if !kept.sites.contains_key(site) {
            if kept.sites.len() >= SITES_PER_KEY || !room {
                // Make room of what counts nothing any more.
                let before = kept.sites.len();
                kept.sites.retain(|_, site| !site.is_spent(now));
                self.sites -= before - kept.sites.len();
            }
            if kept.sites.len() >= SITES_PER_KEY || self.sites >= SITES {
                let today = utc_day(now);
                if kept.told != Some(today) {
                    kept.told = Some(today);
                    tracing::warn!(
                        api_key = %key,
                        sites_per_key = SITES_PER_KEY,
                        sites = SITES,
                        "a key's reading of a site is not counted: it, or all keys together, \
                         have as many sites as are kept; its advisories count nothing of it \
                         until midnight UTC"
                    );
                }
                return None;
            }
            self.sites += 1;
        }
        Some(kept.sites.entry(site.to_owned()).or_default())
    }
}

/// The requests and the fetches under way of each key on each site.
#[derive(Debug, Default, Clone)]
pub(crate) struct Tally {
    kept: Arc<Mutex<Kept>>,
}

/// What a key has on a site, as [`Tally::of`] counts it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Counted {
    /// Its requests there since the moment asked for.
    pub(crate) read: u64,
    /// Its fetches under way there.
    pub(crate) under_way: u64,
}

/// A fetch under way on a site: it counts until this is dropped.
#[derive(Debug)]
pub(crate) struct UnderWay {
    kept: Option<Held>,
}

/// Where a fetch under way is counted.
#[derive(Debug)]
struct Held {
    kept: Arc<Mutex<Kept>>,
    key: ApiKeyId,
    site: String,
    persona: Option<PersonaId>,
}

impl Drop for UnderWay {
    fn drop(&mut self) {
        let Some(Held {
            kept,
            key,
            site,
            persona,
        }) = self.kept.take()
        else {
            return;
        };
        let mut kept = kept.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(site) = kept
            .keys
            .get_mut(&key)
            .and_then(|kept| kept.sites.get_mut(&site))
        else {
            return;
        };
        if let Some(count) = site.under_way.get_mut(&persona) {
            *count = count.saturating_sub(1);
            if *count == 0 {
                site.under_way.remove(&persona);
            }
        }
    }
}

impl Tally {
    fn kept(&self) -> std::sync::MutexGuard<'_, Kept> {
        self.kept.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Counts a request of `key` on `site` that counted against the daily
    /// cap of `persona` at `at`.
    pub(crate) fn read(&self, key: ApiKeyId, site: &str, persona: PersonaId, at: Timestamp) {
        let mut kept = self.kept();
        if let Some(site) = kept.site(key, site, at) {
            site.all.add(at);
            site.personas.entry(persona).or_default().add(at);
        }
    }

    /// Counts the attempts of a page of `key` that ended, each a request
    /// of its persona's on every one of `sites` (a flow's are several): as
    /// the daily cap counts them. An attempt of nobody's (level 0) is not
    /// counted.
    pub(crate) fn attempts(&self, key: ApiKeyId, sites: &[String], attempts: &[Attempt]) {
        for attempt in attempts {
            let Some(persona) = attempt.persona_id else {
                continue;
            };
            for site in sites {
                self.read(key, site, persona, attempt.started_at);
            }
        }
    }

    /// Counts a fetch of `key` on `site` under way, in the session of
    /// `persona` when it has one, until the returned guard is dropped.
    pub(crate) fn under_way(
        &self,
        key: ApiKeyId,
        site: &str,
        persona: Option<PersonaId>,
        now: Timestamp,
    ) -> UnderWay {
        let mut kept = self.kept();
        let Some(counted) = kept.site(key, site, now) else {
            return UnderWay { kept: None };
        };
        *counted.under_way.entry(persona).or_default() += 1;
        UnderWay {
            kept: Some(Held {
                kept: Arc::clone(&self.kept),
                key,
                site: site.to_owned(),
                persona,
            }),
        }
    }

    /// What `key` has on `site`: its requests since `since` and all its
    /// fetches under way, or, for `persona`, only those of that persona.
    pub(crate) fn of(
        &self,
        key: ApiKeyId,
        site: &str,
        persona: Option<PersonaId>,
        since: Timestamp,
    ) -> Counted {
        let kept = self.kept();
        let Some(site) = kept.keys.get(&key).and_then(|kept| kept.sites.get(site)) else {
            return Counted::default();
        };
        match persona {
            None => Counted {
                read: site.all.since(since),
                under_way: site.under_way.values().sum(),
            },
            Some(persona) => Counted {
                read: site
                    .personas
                    .get(&persona)
                    .map_or(0, |quarters| quarters.since(since)),
                under_way: site.under_way.get(&Some(persona)).copied().unwrap_or(0),
            },
        }
    }

    /// Lets go of what counts nothing any more.
    pub(crate) fn forget_spent(&self, now: Timestamp) {
        let mut kept = self.kept();
        let mut sites = 0;
        kept.keys.retain(|_, key| {
            key.sites.retain(|_, site| !site.is_spent(now));
            sites += key.sites.len();
            !key.sites.is_empty() || key.told == Some(utc_day(now))
        });
        kept.sites = sites;
    }
}

#[cfg(test)]
mod tests {
    use jiff::{SignedDuration, Timestamp};
    use kage_core::ids::{ApiKeyId, PersonaId};

    use super::{Counted, SITES_PER_KEY, Tally};

    fn noon() -> Timestamp {
        "2026-12-20T12:00:00Z".parse::<Timestamp>().unwrap()
    }

    fn midnight() -> Timestamp {
        "2026-12-20T00:00:00Z".parse::<Timestamp>().unwrap()
    }

    #[test]
    fn a_keys_requests_are_counted_by_site_and_by_persona_since_a_moment() {
        let tally = Tally::default();
        let (one, other) = (ApiKeyId::new(), ApiKeyId::new());
        let (a, b) = (PersonaId::new(), PersonaId::new());
        tally.read(one, "a.example", a, noon());
        tally.read(one, "a.example", a, noon() + SignedDuration::from_mins(1));
        tally.read(one, "a.example", b, noon() + SignedDuration::from_hours(2));
        tally.read(
            one,
            "a.example",
            b,
            midnight() - SignedDuration::from_mins(1),
        );

        let of = |persona, since| tally.of(one, "a.example", persona, since).read;
        assert_eq!(of(None, midnight()), 3);
        assert_eq!(of(None, midnight() - SignedDuration::from_hours(1)), 4);
        assert_eq!(of(Some(a), midnight()), 2);
        assert_eq!(of(Some(b), midnight()), 1);
        // From a persona's own midnight, a quarter hour's start.
        assert_eq!(of(Some(b), noon() + SignedDuration::from_mins(105)), 1);
        assert_eq!(of(Some(a), noon() + SignedDuration::from_mins(15)), 0);
        // Another site and another key are counted apart.
        assert_eq!(
            tally.of(one, "b.example", None, midnight()),
            Counted::default()
        );
        assert_eq!(
            tally.of(other, "a.example", None, midnight()),
            Counted::default()
        );
        // Requests out of order are kept in order.
        tally.read(one, "a.example", a, noon() - SignedDuration::from_hours(1));
        assert_eq!(of(Some(a), noon() - SignedDuration::from_mins(30)), 2);
    }

    #[test]
    fn a_count_is_kept_a_day_and_two_hours_and_then_let_go() {
        let tally = Tally::default();
        let key = ApiKeyId::new();
        let persona = PersonaId::new();
        tally.read(key, "a.example", persona, midnight());
        let later = midnight() + SignedDuration::from_hours(25);
        tally.forget_spent(later);
        assert_eq!(tally.of(key, "a.example", None, midnight()).read, 1);
        tally.read(
            key,
            "a.example",
            persona,
            midnight() + SignedDuration::from_hours(27),
        );
        assert_eq!(tally.of(key, "a.example", None, midnight()).read, 1);
        tally.forget_spent(midnight() + SignedDuration::from_hours(54));
        assert_eq!(tally.of(key, "a.example", None, midnight()).read, 0);
        assert_eq!(tally.kept().sites, 0);
        assert!(tally.kept().keys.is_empty());
    }

    #[test]
    fn a_fetch_counts_while_it_is_under_way() {
        let tally = Tally::default();
        let key = ApiKeyId::new();
        let persona = PersonaId::new();
        let pool = tally.under_way(key, "a.example", None, noon());
        let session = tally.under_way(key, "a.example", Some(persona), noon());
        let second = tally.under_way(key, "a.example", Some(persona), noon());
        let of = |persona| tally.of(key, "a.example", persona, midnight()).under_way;
        assert_eq!((of(None), of(Some(persona))), (3, 2));
        drop(session);
        drop(pool);
        assert_eq!((of(None), of(Some(persona))), (1, 1));
        // Nothing is let go while it is under way.
        tally.forget_spent(noon() + SignedDuration::from_hours(3 * 24));
        assert_eq!(of(None), 1);
        drop(second);
        assert_eq!(of(None), 0);
        tally.forget_spent(noon() + SignedDuration::from_hours(3 * 24));
        assert_eq!(tally.kept().sites, 0);
    }

    #[test]
    fn one_key_cannot_take_the_others_room() {
        let tally = Tally::default();
        let (busy, other) = (ApiKeyId::new(), ApiKeyId::new());
        let persona = PersonaId::new();
        // The review of #123's L2: a batch of 10 000 hosts.
        for number in 0..10_000 {
            tally.read(busy, &format!("s{number}.example"), persona, noon());
        }
        assert_eq!(tally.kept().sites, SITES_PER_KEY);
        assert_eq!(tally.of(busy, "s0.example", None, midnight()).read, 1);
        assert_eq!(tally.of(busy, "s9999.example", None, midnight()).read, 0);
        // A site it has is counted on; another key is counted as before.
        tally.read(busy, "s0.example", persona, noon());
        assert_eq!(tally.of(busy, "s0.example", None, midnight()).read, 2);
        tally.read(other, "a.example", persona, noon());
        assert_eq!(tally.of(other, "a.example", None, midnight()).read, 1);
        let guard = tally.under_way(busy, "more.example", None, noon());
        assert_eq!(
            tally.of(busy, "more.example", None, midnight()).under_way,
            0
        );
        drop(guard);
        // Room comes back as its counts are spent.
        let tomorrow = noon() + SignedDuration::from_hours(27);
        tally.read(busy, "more.example", persona, tomorrow);
        assert_eq!(
            tally
                .of(
                    busy,
                    "more.example",
                    None,
                    tomorrow - SignedDuration::from_hours(1)
                )
                .read,
            1
        );
        assert_eq!(tally.kept().sites, 2);
    }
}
