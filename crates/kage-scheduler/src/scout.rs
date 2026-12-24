//! A site's scout (spec §14, §25): the one persona that asks the site for
//! what no reader asks for, and reads none of its pages.
//!
//! Two kinds of request mark the address that makes them. A plain client
//! (level 0) is no browser, and where the pool has no plain exit of its own
//! it leaves by the scout's proxy, always the same one. And nobody who reads
//! a site asks for its `/sitemap.xml`, which a crawl may read. Were it a
//! reader's address, the site would see it do both.
//!
//! This module holds who is chosen ([`pick_scout`]) and what the pipeline
//! remembers of it between two fetches; the pipeline does the asking.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use kage_core::config::{Config, EgressConfig, EgressMode};
use kage_core::domain::Engine;
use kage_core::ids::PersonaId;
use kage_core::policy::EffectivePolicy;
use kage_core::schedule::planner::PersonaView;
use kage_core::seed::Seed;
use tokio::time::Instant;

/// How long the pipeline trusts what it holds in memory of a site's scout
/// before it looks at the store again: a row an operator removed is gone
/// from memory within this time.
const RECHECK: Duration = Duration::from_secs(30);

/// How the pipeline keeps the sites' scouts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScoutSettings {
    /// How long a persona that read a site is kept from scouting it
    /// (`egress.scout_quarantine`).
    pub quarantine: Duration,
    /// Whether a site's reader is its scout too: a host that leaves from
    /// its own connection with one persona (`egress.mode: direct`,
    /// `egress.direct.personas: 1`) has nobody else to send, and one address
    /// that does both is the cost the runbook names (spec §25).
    pub own_scout: bool,
}

impl ScoutSettings {
    /// The settings of the configuration.
    pub fn from_config(config: &Config) -> Self {
        let egress = &config.egress;
        Self {
            quarantine: egress.scout_quarantine.get(),
            own_scout: egress.mode == EgressMode::Direct && egress.direct.personas == 1,
        }
    }
}

impl Default for ScoutSettings {
    /// What the configuration says when it says nothing.
    fn default() -> Self {
        Self {
            quarantine: EgressConfig::default().scout_quarantine.get(),
            own_scout: false,
        }
    }
}

/// Who asks a site for what no reader asks for, in this order:
///
/// 1. the persona that asked before (`remembered`), ready or not: a
///    second address is never marked while the first one lives;
/// 2. a ready persona the site's policy keeps from reading it anyway
///    (another country, another engine), which costs the site no reader;
/// 3. a ready persona that has not read a page of the site lately, as
///    long as `readers_needed` others that may read it stay; first one
///    whose engine keeps another persona that may read the site (ready
///    or not: a cooling persona reads again), so that the site's only
///    Firefox is not its scout while a Chrome can ask.
///
/// Never a persona that read the site lately (`readers`: since
/// `egress.scout_quarantine`). Among equals a Firefox goes first (it
/// shows a gzipped sitemap where Chrome saves it as a file), and then the
/// choice is drawn from the site's name, so that the scouts of many sites
/// are not one persona. `None` when nobody can ask.
pub fn pick_scout(
    site: &str,
    remembered: Option<PersonaId>,
    personas: &[PersonaView],
    readers: &[PersonaId],
    policy: &EffectivePolicy,
    readers_needed: usize,
) -> Option<PersonaId> {
    if let Some(scout) = remembered.filter(|scout| personas.iter().any(|view| view.id == *scout)) {
        return Some(scout);
    }
    let admitted = |view: &PersonaView| {
        policy.engines.contains(&view.engine)
            && policy.countries.as_ref().is_none_or(|countries| {
                view.country
                    .is_some_and(|country| countries.contains(&country))
            })
    };
    let free: Vec<&PersonaView> = personas
        .iter()
        .filter(|view| view.ready && !readers.contains(&view.id))
        .collect();
    let rank = |view: &PersonaView| {
        let drawn = Seed::derive("scout", &[site.as_bytes(), view.id.as_uuid().as_bytes()])
            .rng()
            .next_u64();
        (view.engine != Engine::Firefox, drawn, view.id)
    };
    let outside = free
        .iter()
        .filter(|view| !admitted(view))
        .min_by_key(|view| rank(view));
    if let Some(scout) = outside {
        return Some(scout.id);
    }
    // One of the site's own: whoever is left has to be enough to read it.
    let able = personas
        .iter()
        .filter(|view| view.ready && admitted(view))
        .count();
    if able <= readers_needed {
        return None;
    }
    let last_of_its_engine = |view: &PersonaView| {
        !personas
            .iter()
            .any(|other| other.id != view.id && other.engine == view.engine && admitted(other))
    };
    free.iter()
        .min_by_key(|view| (last_of_its_engine(view), rank(view)))
        .map(|view| view.id)
}

/// The scout of a site whose reader asks for its files itself
/// ([`ScoutSettings::own_scout`]): the one ready persona there is, whoever
/// read the site. `None` when there is not exactly one.
pub fn lone_scout(personas: &[PersonaView]) -> Option<PersonaId> {
    let mut ready = personas.iter().filter(|view| view.ready);
    match (ready.next(), ready.next()) {
        (Some(only), None) => Some(only.id),
        _ => None,
    }
}

/// The scout of a site as the desk last looked it up: `None` inside for a
/// site that has none.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Scouted(pub(crate) Option<PersonaId>);

/// What the pipeline remembers between two fetches: who scouts which site,
/// and whose scout is being chosen right now.
#[derive(Debug, Default)]
pub struct Desk {
    scouts: Mutex<HashMap<String, (Instant, Option<PersonaId>)>>,
    /// One choice of a site's scout at a time, so that two requests that
    /// need one at the same moment get the same one; a lock per site, so
    /// that one site's choice (or a session opened for it) never holds up
    /// another's (review of #113).
    choosing: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
}

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Desk {
    /// The scout of a site as it was last looked up, while that is recent
    /// enough; `None` when it has to be looked up again.
    pub(crate) fn scout(&self, site: &str) -> Option<Scouted> {
        locked(&self.scouts)
            .get(site)
            .filter(|(at, _)| at.elapsed() < RECHECK)
            .map(|(_, scout)| Scouted(*scout))
    }

    /// Notes who scouts a site.
    pub(crate) fn note_scout(&self, site: &str, scout: Option<PersonaId>) {
        let mut scouts = locked(&self.scouts);
        scouts.retain(|_, (at, _)| at.elapsed() < RECHECK);
        scouts.insert(site.to_owned(), (Instant::now(), scout));
    }

    /// The lock of the choice of one site's scout.
    pub(crate) fn choosing(&self, site: &str) -> Arc<tokio::sync::Mutex<()>> {
        let mut choosing = locked(&self.choosing);
        // A lock nobody holds or waits for is only its entry's.
        choosing.retain(|_, lock| Arc::strong_count(lock) > 1);
        Arc::clone(choosing.entry(site.to_owned()).or_default())
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::Duration;

    use kage_core::domain::{CountryCode, Engine};
    use kage_core::ids::PersonaId;
    use kage_core::policy::DomainPolicies;
    use kage_core::schedule::planner::PersonaView;
    use kage_core::schedule::selection::Network;
    use kage_core::seed::Seed;
    use uuid::Uuid;

    use super::{Desk, ScoutSettings, Scouted, lone_scout, pick_scout};

    fn id(number: u8) -> PersonaId {
        PersonaId::from_uuid(Uuid::from_u128(u128::from(number) + 1))
    }

    fn view(number: u8, engine: Engine, country: &str, ready: bool) -> PersonaView {
        PersonaView {
            id: id(number),
            seed: Seed::from_u64(u64::from(number)),
            engine,
            country: country.parse::<CountryCode>().ok(),
            timezone: "Europe/Berlin".to_owned(),
            ready,
            ready_at: None,
            http: false,
            level_one: false,
            network: Network::of(None, None),
        }
    }

    // One pool looked at under every rule in turn.
    #[allow(clippy::too_many_lines)]
    #[test]
    fn the_scout_of_a_site_is_whoever_asked_before_then_an_outsider_then_a_stranger() {
        let open = DomainPolicies::default().resolve("example.org");
        let germans = DomainPolicies::from_yaml(
            "domains:\n  example.org: { countries: [DE], engines: [chromium] }\n",
        )
        .unwrap()
        .resolve("example.org");
        let pool = [
            view(0, Engine::Chromium, "DE", true),
            view(1, Engine::Chromium, "DE", true),
            view(2, Engine::Chromium, "FR", true),
            view(3, Engine::Firefox, "DE", true),
            view(4, Engine::Firefox, "FR", false),
        ];

        // Whoever asked before, ready or not, reader or not.
        for remembered in 0..5 {
            assert_eq!(
                pick_scout(
                    "example.org",
                    Some(id(remembered)),
                    &pool,
                    &[id(remembered)],
                    &germans,
                    9
                ),
                Some(id(remembered))
            );
        }
        // One that is gone is nobody's scout: the next rule applies.
        assert_eq!(
            pick_scout("example.org", Some(id(77)), &pool, &[], &germans, 1),
            Some(id(3))
        );

        // An outsider of the policy costs the site no reader: the Firefox
        // before the French Chrome, and never one that is not ready.
        assert_eq!(
            pick_scout("example.org", None, &pool, &[], &germans, 1),
            Some(id(3))
        );
        assert_eq!(
            pick_scout("example.org", None, &pool, &[id(3)], &germans, 1),
            Some(id(2))
        );
        // However many readers the site needs: an outsider is none of them.
        assert_eq!(
            pick_scout("example.org", None, &pool, &[id(3)], &germans, 50),
            Some(id(2))
        );
        // No outsider left: one of the site's own that never read it, as
        // long as enough of them stay to read it.
        assert_eq!(
            pick_scout(
                "example.org",
                None,
                &pool,
                &[id(2), id(3), id(0)],
                &germans,
                1
            ),
            Some(id(1))
        );
        assert_eq!(
            pick_scout(
                "example.org",
                None,
                &pool,
                &[id(2), id(3), id(0)],
                &germans,
                2
            ),
            None
        );
        // Everybody read it: nobody asks.
        assert_eq!(
            pick_scout(
                "example.org",
                None,
                &pool,
                &[id(0), id(1), id(2), id(3)],
                &germans,
                1
            ),
            None
        );

        // A policy that admits everybody has no outsider: a stranger, the
        // Firefox first, while the readers it needs stay.
        assert_eq!(
            pick_scout("example.org", None, &pool, &[], &open, 1),
            Some(id(3))
        );
        assert_eq!(
            pick_scout("example.org", None, &pool, &[], &open, 3),
            Some(id(3))
        );
        assert_eq!(pick_scout("example.org", None, &pool, &[], &open, 4), None);
        // A pool of one keeps its reader.
        let alone = [view(0, Engine::Chromium, "DE", true)];
        assert_eq!(pick_scout("example.org", None, &alone, &[], &open, 1), None);
        assert_eq!(pick_scout("example.org", None, &[], &[], &open, 0), None);

        // Among equals the site's name draws: many sites, more than one
        // scout, and the same site always the same one.
        let chromes: Vec<_> = (0..8)
            .map(|n| view(n, Engine::Chromium, "DE", true))
            .collect();
        let mut chosen = std::collections::BTreeSet::new();
        for number in 0..64 {
            let site = format!("site{number}.example");
            let scout = pick_scout(&site, None, &chromes, &[], &open, 1).unwrap();
            assert_eq!(
                pick_scout(&site, None, &chromes, &[], &open, 1),
                Some(scout)
            );
            chosen.insert(scout);
        }
        assert!(chosen.len() >= 6, "{chosen:?}");
    }

    #[test]
    fn a_scout_of_the_sites_own_leaves_each_of_its_engines_a_reader_while_it_can() {
        let open = DomainPolicies::default().resolve("example.org");
        // The site's only Firefox stays its reader: the preference for a
        // Firefox goes to none, and a Chrome asks, whichever the site is.
        let one_firefox = [
            view(0, Engine::Chromium, "DE", true),
            view(1, Engine::Chromium, "DE", true),
            view(2, Engine::Firefox, "DE", true),
        ];
        for number in 0..32 {
            let site = format!("site{number}.example");
            let picked = pick_scout(&site, None, &one_firefox, &[], &open, 1);
            assert!(
                picked.is_some_and(|scout| scout != id(2)),
                "{site}: {picked:?}"
            );
        }
        // With a second Firefox, one of the two asks.
        let two_firefoxes = [
            view(0, Engine::Chromium, "DE", true),
            view(1, Engine::Firefox, "DE", true),
            view(2, Engine::Firefox, "DE", true),
        ];
        let picked = pick_scout("example.org", None, &two_firefoxes, &[], &open, 1);
        assert!(picked.is_some_and(|scout| scout != id(0)), "{picked:?}");
        // A Firefox that is not ready now reads the site again later: the
        // ready one beside it is not the last.
        let one_cooling = [
            view(0, Engine::Chromium, "DE", true),
            view(1, Engine::Chromium, "DE", true),
            view(2, Engine::Firefox, "DE", true),
            view(3, Engine::Firefox, "DE", false),
        ];
        assert_eq!(
            pick_scout("example.org", None, &one_cooling, &[], &open, 1),
            Some(id(2))
        );
        // A Firefox that reads the site is one of its Firefox readers.
        let firefox_reader = [
            view(0, Engine::Chromium, "DE", true),
            view(1, Engine::Chromium, "DE", true),
            view(2, Engine::Firefox, "DE", true),
            view(3, Engine::Firefox, "DE", true),
        ];
        assert_eq!(
            pick_scout("example.org", None, &firefox_reader, &[id(3)], &open, 1),
            Some(id(2))
        );
        // When every one that could ask is the last of its engine, one asks
        // all the same: a site without a scout may have no level 0, and one
        // with a reader less is read as before.
        let pair = [
            view(0, Engine::Chromium, "DE", true),
            view(1, Engine::Firefox, "DE", true),
        ];
        assert!(pick_scout("example.org", None, &pair, &[], &open, 1).is_some());
        // An outsider of the policy costs the site no reader at all.
        let chrome_only =
            DomainPolicies::from_yaml("domains:\n  example.org: { engines: [chromium] }\n")
                .unwrap()
                .resolve("example.org");
        assert_eq!(
            pick_scout("example.org", None, &one_firefox, &[], &chrome_only, 1),
            Some(id(2))
        );
    }

    #[test]
    fn a_reader_is_kept_from_scouting_for_a_month_unless_it_is_said() {
        assert_eq!(
            ScoutSettings::default(),
            ScoutSettings {
                quarantine: Duration::from_hours(30 * 24),
                own_scout: false,
            }
        );
    }

    #[tokio::test(start_paused = true)]
    async fn the_desk_remembers_scouts_for_a_while() {
        let desk = Desk::default();
        assert_eq!(desk.scout("example.org"), None);
        desk.note_scout("example.org", Some(id(3)));
        desk.note_scout("example.net", None);
        assert_eq!(desk.scout("example.org"), Some(Scouted(Some(id(3)))));
        assert_eq!(desk.scout("example.net"), Some(Scouted(None)));
        tokio::time::advance(Duration::from_secs(29)).await;
        assert_eq!(desk.scout("example.org"), Some(Scouted(Some(id(3)))));
        tokio::time::advance(Duration::from_secs(2)).await;
        assert_eq!(desk.scout("example.org"), None);

        // One choice at a time per site, and none waits for another site's.
        let first = desk.choosing("example.org");
        let held = first.lock().await;
        assert!(Arc::ptr_eq(&first, &desk.choosing("example.org")));
        assert!(desk.choosing("example.org").try_lock().is_err());
        assert!(desk.choosing("example.net").try_lock().is_ok());
        drop(held);
        assert!(desk.choosing("example.org").try_lock().is_ok());
    }
}
