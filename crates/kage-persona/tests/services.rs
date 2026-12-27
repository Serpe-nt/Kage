//! Sessions, per-domain state, the cookie handoff, warm-up and self-tests
//! of personas, against a real Postgres and mock sidecars.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::too_many_lines)]

mod common;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use common::{Harness, Log, selftest_answer};
use jiff::{SignedDuration, Timestamp};
use kage_core::alert::AlertKind;
use kage_core::config::{
    DelayRange, EgressMode, GapConfig, SelftestPageConfig, SelftestPageKind, VisitRange, WarmupSite,
};
use kage_core::domain::{
    ClaimedOs, CookieSameSite, CoolingReason, Declaration, Engine, HttpCookie, Persona,
    PersonaState, Render, SessionId,
};
use kage_core::duration::HumanDuration;
use kage_core::outcome::Outcome;
use kage_core::persona::mix::MixEntry;
use kage_core::persona::place::utc_day;
use kage_http::HttpClient;
use kage_http::cookies::CookieContext;
use kage_persona::handoff::Handoff;
use kage_persona::identity::{HttpPathOff, http_spec, profile_for};
use kage_persona::selftest::{Verdict, pages};
use kage_persona::{
    Eligibility, Held, Opening, PersonaError, PersonaEvent, PersonaManager, PersonaParts,
    SessionError, Sidecars, Via,
};
use kage_proxy::Clock;
use serde_json::{Value, json};
use uuid::Uuid;

fn id(text: &str) -> SessionId {
    SessionId::new(text).unwrap()
}

fn only(engine: Engine, os: ClaimedOs) -> Vec<MixEntry> {
    vec![MixEntry {
        engine,
        os,
        weight: 1,
    }]
}

/// F264: a key at its cap is refused before its caller does anything for
/// the session, and the count when the session is stored still decides.
#[tokio::test]
async fn a_key_at_its_cap_is_refused_before_and_when_a_session_is_stored() {
    let harness = Harness::start_with(|config| config.sessions.max_open_per_key = 1).await;
    harness.persona("DE").await;
    let sessions = harness.manager.sessions();
    let alice = harness.api_key("alice").await;
    let everyone = |_: &Persona| true;
    let mut prepared = Vec::new();
    for _ in 0..2 {
        match sessions.prepare(alice, None, everyone).await.unwrap() {
            Opening::New(new) => prepared.push(new),
            Opening::Open(_) => panic!("no session is open under no id"),
        }
    }
    let full = |error| matches!(error, SessionError::TooMany { open: 1, most: 1 });
    let late = prepared.pop().unwrap();
    let first = sessions
        .open_prepared(alice, prepared.pop().unwrap(), None, everyone)
        .await
        .unwrap();
    let stored = sessions.open_prepared(alice, late, None, everyone).await;
    assert!(full(stored.unwrap_err()));
    let refused = sessions.prepare(alice, Some(id("more")), everyone).await;
    assert!(full(refused.err().unwrap()));
    // The one it has is found all the same.
    let open = sessions.prepare(alice, Some(first.session.id), everyone);
    assert!(matches!(open.await.unwrap(), Opening::Open(_)));
}

/// F713: a use found late, at the end of a page, is one of the session the
/// page was asked for in, and of no other.
#[tokio::test]
async fn a_use_is_recorded_for_the_session_it_was_found_in() {
    let harness = Harness::start().await;
    harness.persona("DE").await;
    let sessions = harness.manager.sessions();
    let alice = harness.api_key("alice").await;
    let everyone = |_: &Persona| true;
    let name = id("checkout");
    let stored = || async {
        let session = harness.db.store.sessions().get(alice, &name).await;
        session.unwrap()
    };
    sessions
        .open(alice, Some(name.clone()), everyone)
        .await
        .unwrap();
    let first = sessions.resolve(alice, &name).await.unwrap().unwrap();

    // The idle time begins anew, and nothing else of the session moves.
    harness.clock.advance(SignedDuration::from_mins(9));
    assert!(sessions.used(&first.session).await.unwrap());
    let now = harness.clock.now();
    let used = stored().await.unwrap();
    assert_eq!(used.last_used_at, now);
    assert_eq!(used.expires_at, now + SignedDuration::from_mins(10));
    assert_eq!(used.created_at, first.session.created_at);

    // One that was ended comes back by no use, and one that was opened under
    // its id since is another.
    let sessions_of = harness.db.store.sessions();
    assert!(sessions_of.delete(alice, &name).await.unwrap());
    assert!(!sessions.used(&first.session).await.unwrap());
    assert_eq!(stored().await, None);
    let second = sessions
        .open(alice, Some(name.clone()), everyone)
        .await
        .unwrap();
    assert!(second.created);
    let reopened = stored().await;
    harness.clock.advance(SignedDuration::from_mins(1));
    assert!(!sessions.used(&first.session).await.unwrap());
    assert_eq!(stored().await, reopened);

    // However late the use, the session ends at its longest life.
    let second = sessions.resolve(alice, &name).await.unwrap().unwrap();
    harness.clock.advance(SignedDuration::from_hours(7));
    assert!(sessions.used(&second.session).await.unwrap());
    assert_eq!(
        stored().await.unwrap().expires_at,
        second.session.created_at + SignedDuration::from_hours(6)
    );
    assert_eq!(sessions.resolve(alice, &name).await.unwrap(), None);
}

#[tokio::test]
async fn sessions_pin_a_callers_requests_to_one_persona_until_they_end() {
    let harness = Harness::start().await;
    let (_, first) = harness.persona("DE").await;
    let (_, second) = harness.persona("FR").await;
    let sessions = harness.manager.sessions();
    let (alice, bob) = (harness.api_key("alice").await, harness.api_key("bob").await);
    let everyone = |_: &Persona| true;

    // A caller's id opens a session; the same id is the same session on
    // the same persona.
    let opened = sessions
        .open(alice, Some(id("checkout")), everyone)
        .await
        .unwrap();
    assert!(opened.created);
    assert_eq!(opened.session.id, id("checkout"));
    assert_eq!(opened.session.created_at, harness.clock.now());
    assert_eq!(
        opened.session.expires_at,
        harness.clock.now() + SignedDuration::from_mins(10)
    );
    harness.clock.advance(SignedDuration::from_mins(4));
    let again = sessions
        .open(alice, Some(id("checkout")), everyone)
        .await
        .unwrap();
    assert!(!again.created);
    assert_eq!(again.persona.id, opened.persona.id);
    // Its idle time started again.
    assert_eq!(
        again.session.expires_at,
        harness.clock.now() + SignedDuration::from_mins(10)
    );

    // Ids are unique per key: another key's `checkout` is another
    // session, and with one session on one persona it goes to the other.
    let other_key = sessions
        .open(bob, Some(id("checkout")), everyone)
        .await
        .unwrap();
    assert!(other_key.created);
    assert_ne!(other_key.persona.id, opened.persona.id);
    assert!(
        sessions
            .resolve(bob, &id("nothing"))
            .await
            .unwrap()
            .is_none()
    );

    // Without an id the server mints one.
    let minted = sessions.open(alice, None, everyone).await.unwrap();
    assert!(minted.created);
    assert!(minted.session.id.as_str().starts_with("s-"));
    // The caller may narrow the choice.
    let narrowed = sessions
        .open(alice, None, |persona| persona.id == second.id)
        .await
        .unwrap();
    assert_eq!(narrowed.persona.id, second.id);
    assert!(matches!(
        sessions.open(alice, None, |_| false).await,
        Err(SessionError::NoPersona)
    ));

    // Ten minutes without use end a session; the id then names a new one.
    harness.clock.advance(SignedDuration::from_mins(10));
    assert_eq!(
        sessions.resolve(alice, &id("checkout")).await.unwrap(),
        None
    );
    let reopened = sessions
        .open(alice, Some(id("checkout")), everyone)
        .await
        .unwrap();
    assert!(reopened.created);
    assert_eq!(reopened.session.created_at, harness.clock.now());

    // A busy session still ends six hours after it was opened.
    let born = harness.clock.now();
    for _ in 0..71 {
        harness.clock.advance(SignedDuration::from_mins(5));
        let used = sessions
            .resolve(alice, &id("checkout"))
            .await
            .unwrap()
            .expect("used every five minutes");
        assert!(used.session.expires_at <= born + SignedDuration::from_hours(6));
    }
    assert_eq!(harness.clock.now(), born + SignedDuration::from_mins(355));
    harness.clock.advance(SignedDuration::from_mins(5));
    assert_eq!(
        sessions.resolve(alice, &id("checkout")).await.unwrap(),
        None
    );

    // The sweep removes what has ended.
    let kept = sessions
        .open(alice, Some(id("kept")), everyone)
        .await
        .unwrap();
    sessions
        .open(alice, Some(id("stale")), everyone)
        .await
        .unwrap();
    harness.clock.advance(SignedDuration::from_mins(6));
    sessions.resolve(alice, &id("kept")).await.unwrap().unwrap();
    harness.clock.advance(SignedDuration::from_mins(6));
    assert!(harness.manager.sweep().await.sessions_ended >= 1);
    assert!(
        sessions
            .resolve(alice, &id("kept"))
            .await
            .unwrap()
            .is_some()
    );

    // Ending a session by hand.
    assert!(sessions.end(alice, &id("kept")).await.unwrap());
    assert!(!sessions.end(alice, &id("kept")).await.unwrap());

    // A persona that cools gets no new session; one that is retired
    // ends the sessions it had.
    let pinned = sessions
        .open(alice, Some(id("pinned")), |persona| {
            persona.id == kept.persona.id
        })
        .await
        .unwrap();
    harness
        .store()
        .personas()
        .modify(pinned.persona.id, |persona| {
            persona.state = PersonaState::Cooling;
            persona.cooling_reason = Some(CoolingReason::SelftestFailed);
        })
        .await
        .unwrap();
    let other = if pinned.persona.id == first.id {
        second.id
    } else {
        first.id
    };

    // Review of #113: a persona that stopped being ready after the
    // personas were ranked is passed over when the session is stored, and
    // the decision of who may not have it is the caller's at that moment.
    harness
        .store()
        .personas()
        .modify(pinned.persona.id, |persona| {
            persona.state = PersonaState::Active;
            persona.cooling_reason = None;
        })
        .await
        .unwrap();
    let pinned_only = |persona: &Persona| persona.id == pinned.persona.id;
    let Opening::New(prepared) = sessions.prepare(alice, None, pinned_only).await.unwrap() else {
        panic!("no session is open under no id");
    };
    harness
        .store()
        .personas()
        .modify(pinned.persona.id, |persona| {
            persona.state = PersonaState::Cooling;
            persona.cooling_reason = Some(CoolingReason::SelftestFailed);
        })
        .await
        .unwrap();
    assert!(matches!(
        sessions
            .open_prepared(alice, prepared, None, everyone)
            .await,
        Err(SessionError::NoPersona)
    ));
    let Opening::New(prepared) = sessions.prepare(alice, None, everyone).await.unwrap() else {
        panic!("no session is open under no id");
    };
    assert!(matches!(
        sessions
            .open_prepared(alice, prepared, None, |persona| persona.id != other)
            .await,
        Err(SessionError::NoPersona)
    ));
    for n in 0..6 {
        let new = sessions
            .open(alice, Some(id(&format!("new-{n}"))), everyone)
            .await
            .unwrap();
        assert_eq!(new.persona.id, other);
    }
    assert!(
        sessions
            .resolve(alice, &id("pinned"))
            .await
            .unwrap()
            .is_some()
    );
    harness
        .manager
        .retire(pinned.persona.id, "operator")
        .await
        .unwrap();
    assert_eq!(sessions.resolve(alice, &id("pinned")).await.unwrap(), None);
    assert_eq!(sessions.limits(), harness.config.sessions.limits());
}

/// The manager of a server that starts over the same store and pool after
/// `egress.mode` was changed to `mode`.
fn restarted_under(harness: &Harness, mode: EgressMode) -> PersonaManager {
    let mut config = harness.config.clone();
    config.egress.mode = mode;
    PersonaManager::new(PersonaParts {
        store: harness.store().clone(),
        pool: harness.pool.clone(),
        sidecars: Sidecars::from_config(&config).unwrap(),
        http: harness.http.clone(),
        alerts: harness.alerts.clone(),
        config,
        echo_trust_anchor: None,
    })
    .unwrap()
}

/// The host's place as an operator declares it.
fn austria() -> Declaration {
    Declaration {
        country: "AT".parse().unwrap(),
        locale: None,
        timezone: None,
    }
}

/// F648: after a change to `direct` the pool's personas stay stored and
/// ready. New sessions went to them, and nothing was fetched in one.
#[tokio::test]
async fn under_direct_after_proxies_a_session_is_a_host_personas() {
    let harness = Harness::start().await;
    harness.persona("DE").await;
    harness.persona("FR").await;
    let everyone = |_: &Persona| true;
    let alice = harness.api_key("alice").await;
    let before = harness.manager.sessions();
    for name in ["looked-up", "opened-again"] {
        before.open(alice, Some(id(name)), everyone).await.unwrap();
    }

    let direct = restarted_under(&harness, EgressMode::Direct);
    let sessions = direct.sessions();
    // While the host has no persona nobody can be chosen.
    let nobody = sessions.open(alice, None, everyone).await;
    assert!(matches!(nobody, Err(SessionError::NoPersona)), "{nobody:?}");
    let place = austria();
    harness.pool.keep_host_rows(1, Some(&place)).await.unwrap();
    let made = direct.reconcile().await.unwrap().generated;
    assert_eq!(made.len(), 1);
    for _ in 0..4 {
        let new = sessions.open(alice, None, everyone).await.unwrap();
        assert_eq!(new.persona.id, made[0]);
    }

    // One that was open has ended, and its id is free.
    let found = sessions.resolve(alice, &id("looked-up")).await.unwrap();
    assert_eq!(found, None);
    for name in ["looked-up", "opened-again"] {
        let again = sessions
            .open(alice, Some(id(name)), everyone)
            .await
            .unwrap();
        assert!(again.created, "{name}");
        assert_eq!(again.persona.id, made[0], "{name}");
    }
}

/// F648, the way back: a start under `proxies` retires the host's rows, and
/// their personas follow a moment later.
#[tokio::test]
async fn under_proxies_after_direct_a_session_is_a_pool_personas() {
    let harness = Harness::start_with(|config| config.egress.mode = EgressMode::Direct).await;
    let place = austria();
    harness.pool.keep_host_rows(1, Some(&place)).await.unwrap();
    let hosts = harness.manager.reconcile().await.unwrap().generated;
    assert_eq!(hosts.len(), 1);
    let everyone = |_: &Persona| true;
    let alice = harness.api_key("alice").await;
    let before = harness.manager.sessions();
    let kept = before
        .open(alice, Some(id("kept")), everyone)
        .await
        .unwrap();
    assert_eq!(kept.persona.id, hosts[0]);

    let pooled = restarted_under(&harness, EgressMode::Proxies);
    let sessions = pooled.sessions();
    harness.pool.keep_host_rows(0, None).await.unwrap();
    assert!(harness.reload(&kept.persona).await.is_ready());
    let nobody = sessions.open(alice, None, everyone).await;
    assert!(matches!(nobody, Err(SessionError::NoPersona)), "{nobody:?}");
    let proxy = harness.healthy_proxy("DE").await;
    let persona = pooled.ensure(proxy.id).await.unwrap().unwrap();
    assert!(harness.reload(&kept.persona).await.is_ready());
    for _ in 0..4 {
        let new = sessions.open(alice, None, everyone).await.unwrap();
        assert_eq!(new.persona.id, persona.id);
    }
    let again = sessions
        .open(alice, Some(id("kept")), everyone)
        .await
        .unwrap();
    assert!(again.created);
    assert_eq!(again.persona.id, persona.id);
}

#[tokio::test]
async fn a_persona_counts_its_requests_per_domain_on_its_own_calendar() {
    let harness = Harness::start().await;
    let (_, persona) = harness.persona("DE").await;
    let domains = harness.manager.domains();
    let domain = "shop.example";

    assert_eq!(
        domains
            .eligibility(&persona, domain, Some(3))
            .await
            .unwrap(),
        Eligibility::Eligible
    );
    // Noon UTC is two in the afternoon in Berlin, in October.
    let today = utc_day(harness.clock.now());
    for expected in 1..=3 {
        let state = domains.record_request(&persona, domain).await.unwrap();
        assert_eq!(state.requests_today, expected);
        assert_eq!(state.counter_day, Some(today));
        assert_eq!(state.last_request_at, Some(harness.clock.now()));
    }
    // The cap is reached: out until midnight in Berlin, 22:00 UTC.
    let capped = domains
        .eligibility(&persona, domain, Some(3))
        .await
        .unwrap();
    assert_eq!(
        capped,
        Eligibility::CapReached {
            until: harness.clock.now() + SignedDuration::from_hours(10)
        }
    );
    // Another domain, and a domain without a cap, are not affected.
    assert!(
        domains
            .eligibility(&persona, "other.example", Some(3))
            .await
            .unwrap()
            .is_eligible()
    );
    assert!(
        domains
            .eligibility(&persona, domain, None)
            .await
            .unwrap()
            .is_eligible()
    );
    harness.clock.advance(SignedDuration::from_hours(10));
    assert!(
        domains
            .eligibility(&persona, domain, Some(3))
            .await
            .unwrap()
            .is_eligible()
    );
    let state = domains.record_request(&persona, domain).await.unwrap();
    assert_eq!(state.requests_today, 1);
    assert_eq!(state.counter_day, Some(today.tomorrow().unwrap()));

    // A block cools the domain for this persona and counts.
    let blocked_at = harness.clock.now();
    let state = domains
        .record_outcome(
            &persona,
            domain,
            Outcome::RateLimited,
            Some(std::time::Duration::from_hours(2)),
        )
        .await
        .unwrap();
    assert_eq!(state.last_outcome, Some(Outcome::RateLimited));
    assert_eq!(state.block_count_24h, 1);
    assert_eq!(
        domains
            .eligibility(&persona, domain, Some(3))
            .await
            .unwrap(),
        Eligibility::CoolingDown {
            until: blocked_at + SignedDuration::from_hours(2)
        }
    );
    // A success does not end it; a second block counts and never
    // shortens it.
    harness.clock.advance(SignedDuration::from_mins(30));
    domains
        .record_outcome(&persona, domain, Outcome::Ok, None)
        .await
        .unwrap();
    let state = domains
        .record_outcome(
            &persona,
            domain,
            Outcome::Forbidden,
            Some(std::time::Duration::from_mins(10)),
        )
        .await
        .unwrap();
    assert_eq!(state.block_count_24h, 2);
    assert_eq!(
        state.cooldown_until,
        Some(blocked_at + SignedDuration::from_hours(2))
    );
    harness.clock.advance(SignedDuration::from_mins(91));
    assert!(
        domains
            .eligibility(&persona, domain, Some(3))
            .await
            .unwrap()
            .is_eligible()
    );

    // Requests counted at the same moment are all counted.
    let before = domains.record_request(&persona, domain).await.unwrap();
    let mut tasks = Vec::new();
    for _ in 0..12 {
        let domains = domains.clone();
        let persona = persona.clone();
        tasks.push(tokio::spawn(async move {
            domains.record_request(&persona, "shop.example").await
        }));
    }
    for task in tasks {
        task.await.unwrap().unwrap();
    }
    let after = harness
        .store()
        .persona_domain_state()
        .get(persona.id, domain)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(after.requests_today, before.requests_today + 12);
}

fn stored_cookie(domain: &str, name: &str) -> HttpCookie {
    HttpCookie {
        domain: domain.to_owned(),
        host_only: false,
        path: "/".to_owned(),
        name: name.to_owned(),
        value: "from-http".to_owned(),
        secure: true,
        http_only: false,
        same_site: Some(CookieSameSite::Lax),
        expires_at: Some(Timestamp::now() + SignedDuration::from_hours(30 * 24)),
        created_at: Timestamp::now(),
        last_used_at: Timestamp::now(),
    }
}

/// A cookie of `shop.example`'s pages as the sidecar exports one, for a
/// month.
fn held(domain: &str, name: &str, value: &str) -> Value {
    json!({
        "domain": domain, "host_only": false, "path": "/", "name": name, "value": value,
        "secure": true, "http_only": false, "same_site": "lax",
        "expires_at": (Timestamp::now() + SignedDuration::from_hours(30 * 24)).to_string(),
    })
}

/// A Firefox persona whose browser and http jar both hold what the site set:
/// the state after a page in the browser.
struct Shop {
    harness: Harness,
    persona: Persona,
    context: Uuid,
}

impl Shop {
    const ORIGIN: &str = "https://www.shop.example";
    const HTTP: &str = "http://www.shop.example";

    async fn after_a_page_with(cookies: &[(&str, &str)]) -> Self {
        let harness = Harness::with(155, 156, |config| {
            config.personas.mix = only(Engine::Firefox, ClaimedOs::Windows);
        })
        .await;
        let (_, persona) = harness.persona("DE").await;
        assert_eq!(persona.wreq_profile.as_deref(), Some("firefox_156"));
        let shop = Self {
            harness,
            persona,
            context: Uuid::now_v7(),
        };
        for (name, value) in cookies {
            shop.browser_gets(name, value);
        }
        shop.page_read().await.unwrap();
        shop
    }

    /// The browser holds a cookie from now on: a page's request renewed it.
    fn browser_gets(&self, name: &str, value: &str) {
        self.browser_loses(name);
        self.harness.firefox.with(|state| {
            let cookies = state.export_cookies.as_array_mut().unwrap();
            cookies.push(held("shop.example", name, value));
        });
    }

    fn browser_loses(&self, name: &str) {
        self.harness.firefox.with(|state| {
            let cookies = state.export_cookies.as_array_mut().unwrap();
            cookies.retain(|cookie| cookie["name"] != name);
        });
    }

    fn browser(&self) -> BTreeMap<String, String> {
        self.harness.firefox.with(|state| {
            state
                .export_cookies
                .as_array()
                .unwrap()
                .iter()
                .map(|cookie| {
                    let text = |field: &str| cookie[field].as_str().unwrap().to_owned();
                    (text("name"), text("value"))
                })
                .collect()
        })
    }

    async fn client(&self) -> Arc<HttpClient> {
        let (_, endpoint) = self.harness.manager.route(&self.persona).await.unwrap();
        self.harness
            .http
            .client(&http_spec(&self.persona).unwrap(), &endpoint)
            .await
            .unwrap()
    }

    /// A response at level 1 sets a cookie, from a host of the shop's.
    async fn level_one_sets(&self, from: &str, header: &str) {
        let client = self.client().await;
        client
            .jar()
            .store(&from.parse().unwrap(), header, Timestamp::now());
        client.persist().await;
    }

    async fn jar(&self) -> BTreeMap<String, String> {
        let client = self.client().await;
        client
            .jar()
            .snapshot(Timestamp::now())
            .into_iter()
            .map(|cookie| (cookie.name, cookie.value))
            .collect()
    }

    /// The process ends, and another reads the jar from the store.
    async fn restart(&self) {
        self.harness.http.forget_persona(self.persona.id).await;
    }

    async fn page_read(&self) -> Result<Handoff, PersonaError> {
        self.page_read_at(Self::ORIGIN).await
    }

    async fn page_read_at(&self, origin: &str) -> Result<Handoff, PersonaError> {
        self.harness
            .manager
            .browser_to_http(&self.persona, self.context, origin)
            .await
    }

    async fn next_page(&self) -> Result<Handoff, PersonaError> {
        self.next_page_at(Self::ORIGIN).await
    }

    async fn next_page_at(&self, origin: &str) -> Result<Handoff, PersonaError> {
        self.harness
            .manager
            .http_to_browser(&self.persona, self.context, origin)
            .await
    }

    /// The names the sidecar was asked to import, call by call.
    fn imports(&self) -> Vec<BTreeSet<String>> {
        self.harness.firefox.with(|state| {
            state
                .imported
                .iter()
                .map(|body| {
                    body["cookies"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .map(|cookie| cookie["name"].as_str().unwrap().to_owned())
                        .collect()
                })
                .collect()
        })
    }
}

fn pairs(cookies: &[(&str, &str)]) -> BTreeMap<String, String> {
    cookies
        .iter()
        .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
        .collect()
}

/// The review of 2.2: the jar's copy of the browser's own cookies was put
/// back before every page, over what a request in the background had
/// renewed or deleted since, though nobody ever asked for level 1.
#[tokio::test]
async fn a_browser_is_given_nothing_while_the_http_path_changed_nothing() {
    let shop = Shop::after_a_page_with(&[("sid", "v1"), ("consent", "yes")]).await;
    shop.browser_gets("sid", "v2");
    shop.browser_loses("consent");
    let asked = shop.harness.firefox.with(|state| state.exported.len());

    assert_eq!(shop.next_page().await.unwrap().moved, 0);
    assert_eq!(shop.browser(), pairs(&[("sid", "v2")]));
    assert_eq!(shop.imports(), []);
    // The sidecar is not asked at all.
    assert_eq!(
        shop.harness.firefox.with(|state| state.exported.len()),
        asked
    );

    // After a restart as before it.
    shop.restart().await;
    assert_eq!(shop.next_page().await.unwrap().moved, 0);
    assert_eq!(shop.imports(), []);

    // The next page's export replaces the jar's copy: what the browser no
    // longer has is gone from it, and another site's cookie is not.
    shop.level_one_sets("https://elsewhere.example/", "other=1; Path=/; Secure")
        .await;
    shop.page_read().await.unwrap();
    assert_eq!(shop.jar().await, pairs(&[("other", "1"), ("sid", "v2")]));
    shop.restart().await;
    assert_eq!(shop.jar().await, pairs(&[("other", "1"), ("sid", "v2")]));
}

#[tokio::test]
async fn a_browser_is_given_what_the_http_path_changed_and_nothing_else() {
    let shop =
        Shop::after_a_page_with(&[("sid", "v1"), ("consent", "yes"), ("theme", "dark")]).await;
    // Level 1 between two pages: one cookie renewed, one deleted, one new,
    // one that came and went, and one that runs out before the next page.
    for header in [
        "sid=v2; Domain=shop.example; Path=/; Secure; Max-Age=86400",
        "consent=; Domain=shop.example; Path=/; Secure; Max-Age=0",
        "cart=3; Domain=shop.example; Path=/; Secure",
        "flash=1; Path=/; Secure",
        "flash=; Path=/; Secure; Max-Age=0",
    ] {
        shop.level_one_sets("https://www.shop.example/a", header)
            .await;
    }
    // A page of the browser's renewed what the http path left alone.
    shop.browser_gets("theme", "light");
    // Kept across a restart, the deletion too.
    shop.restart().await;

    let handed = shop.next_page().await.unwrap();
    assert_eq!((handed.moved, handed.rejected.len()), (3, 0));
    assert_eq!(
        shop.imports(),
        [["cart", "consent", "sid"].map(str::to_owned).into()]
    );
    let holds = pairs(&[("cart", "3"), ("sid", "v2"), ("theme", "light")]);
    assert_eq!(shop.browser(), holds);
    assert_eq!(shop.jar().await, holds);

    // It is over with that, in the store as well.
    assert_eq!(shop.next_page().await.unwrap().moved, 0);
    shop.restart().await;
    assert_eq!(shop.next_page().await.unwrap().moved, 0);
    assert_eq!(shop.imports().len(), 1);

    // A cookie that replaced the browser's for a second and ran out: the
    // browser loses the one it replaced.
    shop.level_one_sets(
        "https://www.shop.example/a",
        "sid=short; Domain=shop.example; Path=/; Secure; Max-Age=1",
    )
    .await;
    tokio::time::sleep(std::time::Duration::from_millis(1_100)).await;
    assert_eq!(shop.next_page().await.unwrap().moved, 1);
    assert_eq!(shop.browser(), pairs(&[("cart", "3"), ("theme", "light")]));
}

#[tokio::test]
async fn a_browser_that_moved_on_since_keeps_its_own_cookies() {
    let shop =
        Shop::after_a_page_with(&[("sid", "v1"), ("consent", "yes"), ("theme", "dark")]).await;
    // Both sides changed the same cookies: the http path from the copy it
    // had, a request in the background from the browser's own.
    for header in [
        "sid=v2; Domain=shop.example; Path=/; Secure; Max-Age=86400",
        "consent=yes; Domain=shop.example; Path=/; Secure; Max-Age=86400",
        "theme=; Domain=shop.example; Path=/; Secure; Max-Age=0",
        "cart=1; Domain=shop.example; Path=/; Secure",
    ] {
        shop.level_one_sets("https://www.shop.example/a", header)
            .await;
    }
    shop.browser_gets("sid", "v3");
    shop.browser_loses("consent");
    shop.browser_gets("theme", "light");
    shop.browser_gets("cart", "2");
    let holds = shop.browser();

    assert_eq!(shop.next_page().await.unwrap().moved, 0);
    assert_eq!(shop.imports(), []);
    assert_eq!(shop.browser(), holds);
    // Nor does the http path go on with its own.
    assert_eq!(shop.jar().await, holds);
}

/// An export or an import that failed, a page that was a wall (nothing is
/// exported then) and a restart leave the jar behind the browser. None of
/// them brings an old value back.
#[tokio::test]
async fn nothing_that_fails_on_the_way_brings_an_old_cookie_back() {
    let shop = Shop::after_a_page_with(&[("sid", "v1"), ("consent", "yes")]).await;
    let site = "https://www.shop.example/a";

    // The page renewed one and deleted one, and its export failed.
    shop.browser_gets("sid", "v2");
    shop.browser_loses("consent");
    shop.harness.firefox.with(|state| state.failing = true);
    shop.page_read().await.unwrap_err();
    shop.harness.firefox.with(|state| state.failing = false);
    shop.restart().await;
    // Level 1 goes on with the old copy, and the site renews that.
    shop.level_one_sets(
        site,
        "consent=yes; Domain=shop.example; Path=/; Secure; Max-Age=60",
    )
    .await;
    assert_eq!(shop.next_page().await.unwrap().moved, 0);
    assert_eq!(shop.browser(), pairs(&[("sid", "v2")]));

    // An import that failed is made up for by the next one ...
    shop.level_one_sets(
        site,
        "sid=v3; Domain=shop.example; Path=/; Secure; Max-Age=60",
    )
    .await;
    shop.harness
        .firefox
        .with(|state| state.refuses_import = true);
    shop.next_page().await.unwrap_err();
    shop.harness
        .firefox
        .with(|state| state.refuses_import = false);
    shop.restart().await;
    assert_eq!(shop.next_page().await.unwrap().moved, 1);
    assert_eq!(shop.browser(), pairs(&[("sid", "v3")]));

    // ... unless a page came in between, one that was a wall and exported
    // nothing.
    shop.level_one_sets(
        site,
        "sid=v4; Domain=shop.example; Path=/; Secure; Max-Age=60",
    )
    .await;
    shop.harness
        .firefox
        .with(|state| state.refuses_import = true);
    shop.next_page().await.unwrap_err();
    shop.harness
        .firefox
        .with(|state| state.refuses_import = false);
    shop.browser_gets("sid", "v5");
    assert_eq!(shop.next_page().await.unwrap().moved, 0);
    assert_eq!(shop.browser(), pairs(&[("sid", "v5")]));
    assert_eq!(shop.jar().await, pairs(&[("sid", "v5")]));
}

/// The page is loaded though the import before it failed, and is read as
/// ever: what level 1 changed is still newer than what the browser holds.
#[tokio::test]
async fn a_page_after_a_failed_import_does_not_bring_the_old_cookie_back() {
    let shop = Shop::after_a_page_with(&[("sid", "v1"), ("consent", "yes")]).await;
    for header in [
        "sid=v2; Domain=shop.example; Path=/; Secure; Max-Age=60",
        "consent=; Domain=shop.example; Path=/; Secure; Max-Age=0",
    ] {
        shop.level_one_sets("https://www.shop.example/a", header)
            .await;
    }
    shop.harness
        .firefox
        .with(|state| state.refuses_import = true);
    shop.next_page().await.unwrap_err();
    shop.harness
        .firefox
        .with(|state| state.refuses_import = false);

    shop.browser_gets("theme", "dark");
    shop.page_read().await.unwrap();
    let newest = pairs(&[("sid", "v2"), ("theme", "dark")]);
    assert_eq!(shop.jar().await, newest);
    assert_eq!(shop.next_page().await.unwrap().moved, 2);
    assert_eq!(shop.browser(), newest);
}

/// An import whose answer never came may have arrived. A cookie the browser
/// lacks then is not sent again: the page may have ended it.
#[tokio::test]
async fn a_cookie_that_was_sent_and_is_gone_is_not_sent_again() {
    let shop = Shop::after_a_page_with(&[("sid", "v1")]).await;
    let cart = "cart=1; Domain=shop.example; Path=/; Secure";
    shop.level_one_sets("https://www.shop.example/a", cart)
        .await;
    shop.harness
        .firefox
        .with(|state| state.loses_import_answer = true);
    shop.next_page().await.unwrap_err();
    assert_eq!(shop.browser(), pairs(&[("cart", "1"), ("sid", "v1")]));
    shop.harness
        .firefox
        .with(|state| state.loses_import_answer = false);
    shop.browser_loses("cart");
    shop.restart().await;
    assert_eq!(shop.next_page().await.unwrap().moved, 0);
    assert_eq!(shop.browser(), pairs(&[("sid", "v1")]));
    assert_eq!(shop.jar().await, pairs(&[("sid", "v1")]));
}

/// A refused import certainly did not arrive: the executor waits for a busy
/// context and asks again, and a cookie the browser never held goes in then.
#[tokio::test]
async fn a_new_cookie_waits_for_a_context_that_is_busy() {
    let shop = Shop::after_a_page_with(&[("sid", "v1")]).await;
    let cart = "cart=1; Domain=shop.example; Path=/; Secure";
    shop.level_one_sets("https://www.shop.example/a", cart)
        .await;
    shop.harness.firefox.with(|state| state.import_busy = true);
    let refused = shop.next_page().await.unwrap_err();
    assert!(matches!(&refused, PersonaError::Browser(error) if error.is_context_busy()));
    shop.harness.firefox.with(|state| state.import_busy = false);
    shop.restart().await;
    assert_eq!(shop.next_page().await.unwrap().moved, 1);
    assert_eq!(shop.browser(), pairs(&[("cart", "1"), ("sid", "v1")]));
}

/// So did none of an import the sidecar would not take: the cookie goes in
/// once it does, after an upgrade of the sidecar say.
#[tokio::test]
async fn a_new_cookie_waits_for_a_sidecar_that_takes_it() {
    let shop = Shop::after_a_page_with(&[("sid", "v1")]).await;
    let cart = "cart=1; Domain=shop.example; Path=/; Secure";
    shop.level_one_sets("https://www.shop.example/a", cart)
        .await;
    shop.harness
        .firefox
        .with(|state| state.import_invalid = true);
    let refused = shop.next_page().await.unwrap_err();
    assert!(matches!(&refused, PersonaError::Browser(error) if error.is_invalid_request()));
    shop.harness
        .firefox
        .with(|state| state.import_invalid = false);
    shop.restart().await;
    assert_eq!(shop.next_page().await.unwrap().moved, 1);
    assert_eq!(shop.browser(), pairs(&[("cart", "1"), ("sid", "v1")]));
}

/// A cookie without a `Path` has its page's, which may be longer than the
/// sidecar takes: it keeps no other cookie from the browser.
#[tokio::test]
async fn a_cookie_with_too_long_a_path_holds_up_no_other() {
    let shop = Shop::after_a_page_with(&[("sid", "v1")]).await;
    let deep = format!("https://www.shop.example/{}/a", "p".repeat(2048));
    shop.level_one_sets(&deep, "deep=1; Domain=shop.example; Secure")
        .await;
    assert_eq!(shop.next_page().await.unwrap().moved, 0);
    let cart = "cart=1; Domain=shop.example; Path=/; Secure";
    shop.level_one_sets("https://www.shop.example/a", cart)
        .await;
    assert_eq!(shop.next_page().await.unwrap().moved, 1);
    assert_eq!(shop.browser(), pairs(&[("cart", "1"), ("sid", "v1")]));
    // Level 1 keeps it, also once a page of the browser's was read.
    let all = pairs(&[("cart", "1"), ("deep", "1"), ("sid", "v1")]);
    assert_eq!(shop.jar().await, all);
    shop.page_read().await.unwrap();
    assert_eq!(shop.jar().await, all);
}

/// A site at an IPv6 address has one jar too (F368): level 1 sends what the
/// browser got, and the browser gets what level 1 renewed.
#[tokio::test]
async fn the_cookies_of_an_ipv6_host_move_both_ways() {
    let shop = Shop::after_a_page_with(&[]).await;
    let mut sid = held("[2001:db8::1]", "sid", "v1");
    sid["host_only"] = json!(true);
    shop.harness
        .firefox
        .with(|state| state.export_cookies = json!([sid]));
    let site = "https://[2001:db8::1]";
    assert_eq!(shop.page_read_at(site).await.unwrap().moved, 1);
    let sent = shop.client().await.jar().matching(
        &site.parse().unwrap(),
        CookieContext::DIRECT,
        Timestamp::now(),
    );
    assert_eq!(sent, [("sid".to_owned(), "v1".to_owned())]);

    shop.level_one_sets(site, "sid=v2; Path=/; Secure; Max-Age=3600")
        .await;
    assert_eq!(shop.next_page_at(site).await.unwrap().moved, 1);
    // One cookie, not a second one under the address without its brackets.
    let now_held = shop
        .harness
        .firefox
        .with(|state| state.export_cookies.clone());
    let now_held = now_held.as_array().unwrap();
    assert_eq!(now_held.len(), 1);
    assert_eq!(now_held[0]["domain"], "[2001:db8::1]");
    assert_eq!(now_held[0]["value"], "v2");
}

/// What arrived without an answer is Kage's own, not the browser's: level 1
/// goes on from it, whether it renews, ends or keeps the cookie.
#[tokio::test]
async fn level_one_goes_on_from_what_arrived_without_an_answer() {
    let shop = Shop::after_a_page_with(&[("sid", "v1")]).await;
    let site = "https://www.shop.example/a";
    let set = |cookie: &str| format!("{cookie}; Domain=shop.example; Path=/; Secure");
    for cookie in ["sid=v2", "ended=1", "renewed=1", "kept=1"] {
        shop.level_one_sets(site, &set(cookie)).await;
    }
    shop.harness
        .firefox
        .with(|state| state.loses_import_answer = true);
    shop.next_page().await.unwrap_err();
    shop.harness
        .firefox
        .with(|state| state.loses_import_answer = false);
    for cookie in ["sid=v3", "ended=; Max-Age=0", "renewed=2"] {
        shop.level_one_sets(site, &set(cookie)).await;
    }
    shop.restart().await;
    shop.next_page().await.unwrap();
    let newest = pairs(&[("kept", "1"), ("renewed", "2"), ("sid", "v3")]);
    assert_eq!(shop.browser(), newest);
    assert_eq!(shop.jar().await, newest);
    // A deletion that arrived, and the cookie set anew at level 1.
    shop.level_one_sets(site, &set("sid=; Max-Age=0")).await;
    shop.harness
        .firefox
        .with(|state| state.loses_import_answer = true);
    shop.next_page().await.unwrap_err();
    shop.harness
        .firefox
        .with(|state| state.loses_import_answer = false);
    shop.level_one_sets(site, &set("sid=v4")).await;
    assert_eq!(shop.next_page().await.unwrap().moved, 1);
    assert_eq!(shop.browser()["sid"], "v4");
}

/// Level 1 made a cookie `Secure`, or no longer `Secure`, and nobody knows
/// whether that arrived. The browser is asked for what it holds before a page
/// over http as before one over https, so the change goes in there.
#[tokio::test]
async fn a_change_of_secure_without_an_answer_goes_in_before_an_http_page() {
    let cases = (0..8).map(|bits| (bits & 1 == 0, bits & 2 == 0, bits & 4 == 0));
    for (made_secure, arrives, ended) in cases {
        let case = format!("made secure: {made_secure}, arrives: {arrives}, ended: {ended}");
        let shop = Shop::after_a_page_with(&[]).await;
        shop.harness.firefox.with(|state| {
            let mut cookie = held("shop.example", "sid", "v1");
            cookie["secure"] = json!(!made_secure);
            state.export_cookies = json!([cookie]);
        });
        shop.page_read().await.unwrap();
        let site = "https://www.shop.example/a";
        let flag = if made_secure { "; Secure" } else { "" };
        shop.level_one_sets(site, &format!("sid=v2; Domain=shop.example; Path=/{flag}"))
            .await;
        let answers = |lost: bool| {
            shop.harness.firefox.with(|state| {
                state.loses_import_answer = lost && arrives;
                state.refuses_import = lost && !arrives;
            });
        };
        answers(true);
        shop.next_page().await.unwrap_err();
        answers(false);
        if ended {
            shop.level_one_sets(site, "sid=; Domain=shop.example; Path=/; Max-Age=0")
                .await;
        }
        shop.restart().await;
        let given = shop.next_page_at(Shop::HTTP).await.unwrap();
        assert_eq!(given.moved, 1, "{case}");
        shop.page_read_at(Shop::HTTP).await.unwrap();
        assert_eq!(shop.next_page().await.unwrap().moved, 0, "{case}");
        let newest = if ended {
            BTreeMap::new()
        } else {
            pairs(&[("sid", "v2")])
        };
        assert_eq!(shop.browser(), newest, "{case}");
        assert_eq!(shop.jar().await, newest, "{case}");
    }
}

/// F326: a page asked for over http led to https, where the site set a
/// `Secure` cookie. A plain one of level 1's never replaces it unless it is
/// newer, also where the browser renewed it or its export failed.
#[tokio::test]
async fn a_secure_cookie_behind_an_http_page_is_not_replaced_by_an_older_plain_one() {
    let plain = |value: &str| format!("sid={value}; Domain=shop.example; Path=/");
    let shop = Shop::after_a_page_with(&[]).await;
    shop.browser_gets("sid", "x");
    assert_eq!(shop.page_read_at(Shop::HTTP).await.unwrap().moved, 1);
    assert_eq!(shop.jar().await, pairs(&[("sid", "x")]));

    // An http response cannot replace it, at level 1 as in a browser.
    shop.level_one_sets("http://www.shop.example/a", &plain("y"))
        .await;
    assert_eq!(shop.next_page_at(Shop::HTTP).await.unwrap().moved, 0);
    assert_eq!(shop.browser(), pairs(&[("sid", "x")]));

    // One over https can, and goes in while the browser holds the old one.
    let site = "https://www.shop.example/a";
    shop.level_one_sets(site, &plain("y")).await;
    assert_eq!(shop.next_page_at(Shop::HTTP).await.unwrap().moved, 1);
    assert_eq!(shop.browser(), pairs(&[("sid", "y")]));

    // The browser got a newer one meanwhile: its own stands.
    shop.level_one_sets(site, &plain("y2")).await;
    shop.browser_gets("sid", "x2");
    assert_eq!(shop.next_page_at(Shop::HTTP).await.unwrap().moved, 0);
    assert_eq!(shop.browser(), pairs(&[("sid", "x2")]));
    assert_eq!(shop.jar().await, pairs(&[("sid", "x2")]));

    // The export after the http page failed: level 1 knows of no cookie, and
    // takes a plain one over http.
    let shop = Shop::after_a_page_with(&[]).await;
    shop.browser_gets("sid", "x");
    shop.harness.firefox.with(|state| state.failing = true);
    shop.page_read_at(Shop::HTTP).await.unwrap_err();
    shop.harness.firefox.with(|state| state.failing = false);
    shop.level_one_sets("http://www.shop.example/a", &plain("y"))
        .await;
    assert_eq!(shop.jar().await, pairs(&[("sid", "y")]));
    assert_eq!(shop.next_page_at(Shop::HTTP).await.unwrap().moved, 0);
    assert_eq!(shop.imports(), []);
    assert_eq!(shop.browser(), pairs(&[("sid", "x")]));
    assert_eq!(shop.jar().await, pairs(&[("sid", "x")]));
}

/// The browser's cookie would have run out by now, but it is not known that
/// it did: the open page may have ended it before.
#[tokio::test]
async fn a_cookie_the_browser_lost_before_it_would_run_out_stays_lost() {
    let shop = Shop::after_a_page_with(&[]).await;
    shop.harness.firefox.with(|state| {
        let mut short = held("shop.example", "sid", "v1");
        short["expires_at"] = json!((Timestamp::now() + SignedDuration::from_hours(1)).to_string());
        state.export_cookies = json!([short]);
    });
    shop.page_read().await.unwrap();
    let renewed = "sid=v2; Domain=shop.example; Path=/; Secure; Max-Age=86400";
    shop.level_one_sets("https://www.shop.example/a", renewed)
        .await;
    shop.browser_loses("sid");
    // Two hours on, as the persona's clock tells it.
    let clock = &shop.harness.clock;
    clock.advance(Timestamp::now() + SignedDuration::from_hours(2) - clock.now());
    assert_eq!(shop.next_page().await.unwrap().moved, 0);
    assert_eq!(shop.browser(), pairs(&[]));
}

/// A domain cookie is every host's of the site: whichever of them renewed
/// it last, no other host's page brings the old one back.
#[tokio::test]
async fn a_sibling_host_under_one_domain_cookie_brings_no_old_one_back() {
    let shop = Shop::after_a_page_with(&[("sid", "v1")]).await;
    let sibling = "https://api.shop.example/a";

    // Another host's page in the browser renewed it, unread by Kage, and
    // level 1 there renewed the old one.
    shop.level_one_sets(
        sibling,
        "sid=v2; Domain=shop.example; Path=/; Secure; Max-Age=60",
    )
    .await;
    shop.browser_gets("sid", "v3");
    assert_eq!(shop.next_page().await.unwrap().moved, 0);
    assert_eq!(shop.browser(), pairs(&[("sid", "v3")]));

    // What level 1 at the sibling renewed last goes to this host's page;
    // the sibling's own cookie does not.
    for header in [
        "sid=v4; Domain=shop.example; Path=/; Secure; Max-Age=60",
        "own=1; Path=/; Secure",
    ] {
        shop.level_one_sets(sibling, header).await;
    }
    assert_eq!(shop.next_page().await.unwrap().moved, 1);
    assert_eq!(shop.browser(), pairs(&[("sid", "v4")]));
    // And an export of this host leaves the sibling's own in the jar.
    shop.page_read().await.unwrap();
    assert_eq!(shop.jar().await, pairs(&[("own", "1"), ("sid", "v4")]));
}

/// A deletion ends exactly the cookie the site ended, whatever other cookie
/// has its name.
#[tokio::test]
async fn a_deletion_reaches_the_one_cookie_the_site_ended() {
    let shop = Shop::after_a_page_with(&[]).await;
    let twin = |path: &str, host_only: bool, value: &str| {
        let domain = if host_only {
            "www.shop.example"
        } else {
            "shop.example"
        };
        let mut cookie = held(domain, "sid", value);
        cookie["path"] = json!(path);
        cookie["host_only"] = json!(host_only);
        cookie
    };
    let same_host = |value: &str| {
        let mut cookie = twin("/", true, value);
        cookie["host_only"] = json!(false);
        cookie
    };
    shop.harness.firefox.with(|state| {
        state.export_cookies = json!([
            twin("/", true, "own"),
            twin("/account", true, "deeper"),
            same_host("host-and-below"),
            twin("/", false, "wide"),
        ]);
    });
    shop.page_read().await.unwrap();

    shop.level_one_sets(
        "https://www.shop.example/account/a",
        "sid=; Path=/; Secure; Max-Age=0",
    )
    .await;
    assert_eq!(shop.next_page().await.unwrap().moved, 1);
    let left = shop.harness.firefox.with(|state| {
        let cookies = state.export_cookies.as_array().unwrap();
        cookies
            .iter()
            .map(|cookie| cookie["value"].as_str().unwrap().to_owned())
            .collect::<Vec<_>>()
    });
    assert_eq!(left, ["deeper", "host-and-below", "wide"]);
}

/// Level 1 sends the cookies in the browser's order, from the first page a
/// persona reads, and the browser is asked to set a cookie anew that was
/// gone at level 1.
#[tokio::test]
async fn the_order_of_the_cookies_moves_with_them() {
    let order = |cookies: &[(String, String)]| -> String {
        cookies.iter().map(|(name, _)| name.as_str()).collect()
    };
    // The engine lists them by the browser's own order, which is not that of
    // their names; no sweep has asked the sidecar anything yet.
    let shop = Shop::after_a_page_with(&[("b", "1"), ("a", "1"), ("c", "1")]).await;
    let level_one = async || {
        let client = shop.client().await;
        let page = Shop::ORIGIN.parse().unwrap();
        order(
            &client
                .jar()
                .matching(&page, CookieContext::DIRECT, Timestamp::now()),
        )
    };
    assert_eq!(level_one().await, "bac");
    // The page got `a` and `b` anew.
    shop.browser_gets("a", "1");
    shop.browser_gets("b", "1");
    shop.page_read().await.unwrap();
    assert_eq!(level_one().await, "cab");

    for header in ["a=; Max-Age=0", "a=1", "b=2"] {
        let header = format!("{header}; Domain=shop.example; Path=/; Secure");
        shop.level_one_sets(Shop::ORIGIN, &header).await;
    }
    shop.restart().await;
    let handed = shop.next_page().await.unwrap();
    assert_eq!((handed.moved, handed.rejected.len()), (2, 0));
    let import = shop.harness.firefox.with(|state| state.imported[0].clone());
    let import: Vec<(String, String)> = import["cookies"]
        .as_array()
        .unwrap()
        .iter()
        .map(|cookie| {
            let text = |field: &str| cookie[field].as_str().unwrap().to_owned();
            (text("name"), text("value"))
        })
        .collect();
    assert_eq!(order(&import), "baa", "{import:?}");
    assert_eq!(shop.browser(), pairs(&[("a", "1"), ("b", "2"), ("c", "1")]));
}

/// A cookie the browser does not take is that one only: the others arrive,
/// and the browser's own stands.
#[tokio::test]
async fn a_cookie_the_sidecar_refuses_leaves_the_rest() {
    let shop = Shop::after_a_page_with(&[("sid", "v1"), ("consent", "yes")]).await;
    shop.harness
        .firefox
        .with(|state| state.refuses_cookie = Some("consent"));
    for header in [
        "sid=v2; Domain=shop.example; Path=/; Secure; Max-Age=60",
        "consent=no; Domain=shop.example; Path=/; Secure; Max-Age=60",
    ] {
        shop.level_one_sets("https://www.shop.example/a", header)
            .await;
    }
    let (log, _logging) = Log::start();
    let handed = shop.next_page().await.unwrap();
    assert_eq!(handed.moved, 1);
    assert_eq!(
        handed.rejected,
        ["consent (shop.example): refused_by_browser"]
    );
    // The log says how many and why, never which (F310).
    let said = log.take("");
    let refused: Vec<_> = said
        .iter()
        .filter(|line| line.contains("refused cookies"))
        .collect();
    assert_eq!(refused.len(), 1, "{said:?}");
    assert!(
        refused[0].contains("cookies=1 reason=\"refused_by_browser\""),
        "{said:?}"
    );
    for secret in ["consent", "yes", "shop.example"] {
        assert!(said.iter().all(|line| !line.contains(secret)), "{said:?}");
    }
    let holds = pairs(&[("consent", "yes"), ("sid", "v2")]);
    assert_eq!(shop.browser(), holds);
    // The page after it is read as ever, and nothing is left to hand over.
    shop.page_read().await.unwrap();
    assert_eq!(shop.jar().await, holds);
    assert_eq!(shop.next_page().await.unwrap().moved, 0);
    assert_eq!(shop.imports().len(), 1);
}

#[tokio::test]
async fn cookies_move_between_the_browser_and_the_http_jar_only_on_the_same_major() {
    // Chrome 149 has an emulation profile of its own major.
    let harness = Harness::with(149, 151, |config| {
        config.personas.mix = only(Engine::Chromium, ClaimedOs::Linux);
        config.selftest.http.echo_url = Some("https://echo.kage.test/".to_owned());
    })
    .await;
    let (proxy, persona) = harness.persona("DE").await;
    assert_eq!(persona.wreq_profile.as_deref(), Some("chrome_149"));
    let context = Uuid::now_v7();
    let origin = "https://www.shop.example";
    let expires = (Timestamp::now() + SignedDuration::from_hours(30 * 24)).to_string();

    // Browser to http: the cookies of the origin arrive in the persona's
    // own jar and in the store, under the persona.
    harness.chromium.with(|state| {
        state.export_cookies = json!([
            { "domain": "www.shop.example", "host_only": true, "path": "/", "name": "sid",
              "value": "from-browser", "secure": true, "http_only": true, "same_site": "lax",
              "expires_at": expires },
            { "domain": "shop.example", "host_only": false, "path": "/", "name": "consent",
              "value": "yes", "secure": false, "http_only": false, "same_site": null,
              "expires_at": expires },
            { "domain": "tracker.example", "host_only": false, "path": "/", "name": "third",
              "value": "x", "secure": true, "http_only": false, "same_site": "none",
              "expires_at": expires },
        ]);
    });
    let moved = harness
        .manager
        .browser_to_http(&persona, context, origin)
        .await
        .unwrap();
    assert_eq!((moved.moved, moved.rejected.len()), (2, 0));
    let exported = harness.chromium.with(|state| state.exported.clone());
    assert_eq!(
        exported,
        [json!({ "origin": origin, "include_storage": false })]
    );
    let stored = harness
        .store()
        .http_cookies()
        .list(proxy.id, Some(persona.id))
        .await
        .unwrap();
    let names: BTreeSet<&str> = stored.iter().map(|cookie| cookie.name.as_str()).collect();
    assert_eq!(names, BTreeSet::from(["consent", "sid"]));
    // The proxy's own jar of before M6 holds nothing of it.
    assert_eq!(
        harness
            .store()
            .http_cookies()
            .list(proxy.id, None)
            .await
            .unwrap(),
        []
    );
    let (_, endpoint) = harness.manager.route(&persona).await.unwrap();
    let client = harness
        .http
        .client(&http_spec(&persona).unwrap(), &endpoint)
        .await
        .unwrap();
    assert_eq!(client.persona(), Some(persona.id));
    assert_eq!(client.jar().len(), 2);

    // Http to browser: what the http path stored for the origin goes into
    // the context, and nothing of another site.
    let now = Timestamp::now();
    for (from, header) in [
        (origin, "cart=1; Domain=shop.example; Path=/; Secure"),
        ("https://elsewhere.example", "other=1; Path=/; Secure"),
    ] {
        client.jar().store(&from.parse().unwrap(), header, now);
    }
    let back = harness
        .manager
        .http_to_browser(&persona, context, origin)
        .await
        .unwrap();
    assert_eq!(back.moved, 1);
    let imported = harness.chromium.with(|state| state.imported.clone());
    assert_eq!(imported.len(), 1);
    assert_eq!(imported[0]["origin"], json!(origin));
    let names: BTreeSet<&str> = imported[0]["cookies"]
        .as_array()
        .unwrap()
        .iter()
        .map(|cookie| cookie["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, BTreeSet::from(["cart"]));
    // An origin the jar has nothing for asks the sidecar nothing.
    let nothing = harness
        .manager
        .http_to_browser(&persona, context, "https://empty.example")
        .await
        .unwrap();
    assert_eq!(nothing.moved, 0);
    assert_eq!(harness.chromium.with(|state| state.imported.len()), 1);
    assert!(matches!(
        harness
            .manager
            .browser_to_http(&persona, context, "https://www.shop.example/cart")
            .await,
        Err(PersonaError::Origin(_))
    ));

    // The http self-test runs as the persona. Nothing listens behind the
    // test proxy, so the echo cannot be read: no verdict, the run is on
    // record and the persona is what it was.
    let echo = "https://echo.kage.test/".parse().unwrap();
    let run = harness
        .manager
        .selftest_http(persona.id, &echo)
        .await
        .unwrap();
    assert_eq!(run.verdict, Verdict::Inconclusive);
    assert_eq!(run.report, None);
    assert_eq!(run.run.render, Render::Http);
    assert!(!run.run.passed);
    assert_eq!(run.run.findings["profile"], json!("chrome_149"));
    assert_eq!(run.persona.state, PersonaState::Active);
    assert_eq!(
        harness
            .store()
            .selftest_runs()
            .count(persona.id, Render::Http)
            .await
            .unwrap(),
        1
    );
    assert_eq!(
        harness
            .count_events(&persona, "persona_selftest_inconclusive")
            .await,
        1
    );
    // The schedule asks the operator's own echo, a few minutes after the
    // persona was generated and then not again for hours.
    assert_eq!(harness.manager.selftests_due().await.unwrap(), 0);
    harness.clock.advance(SignedDuration::from_hours(3));
    assert_eq!(harness.manager.selftests_due().await.unwrap(), 1);
    assert_eq!(harness.manager.selftests_due().await.unwrap(), 0);

    // The engine image moves to another major than the profile presents:
    // the cookies stay where they are, in both directions, and nothing is
    // asked of the sidecar.
    let upgraded = harness
        .store()
        .personas()
        .modify(persona.id, |persona| {
            persona.browser_major = 155;
            persona.clone()
        })
        .await
        .unwrap()
        .unwrap();
    for refused in [
        harness
            .manager
            .browser_to_http(&upgraded, context, origin)
            .await,
        harness
            .manager
            .http_to_browser(&upgraded, context, origin)
            .await,
    ] {
        assert!(
            matches!(
                &refused,
                Err(PersonaError::HttpPathOff {
                    persona: id,
                    reason: HttpPathOff::MajorMismatch { browser_major: 155, .. },
                }) if *id == persona.id
            ),
            "{refused:?}"
        );
    }
    assert!(matches!(
        harness.manager.selftest_http(persona.id, &echo).await,
        Err(PersonaError::HttpPathOff { .. })
    ));
    let (exports, imports) = harness
        .chromium
        .with(|state| (state.exported.len(), state.imported.len()));
    assert_eq!((exports, imports), (2, 1));

    // A browser-only persona has no jar to hand anything to.
    let browser_only = harness
        .store()
        .personas()
        .modify(persona.id, |persona| {
            persona.wreq_profile = None;
            persona.clone()
        })
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(
        harness
            .manager
            .browser_to_http(&browser_only, context, origin)
            .await,
        Err(PersonaError::HttpPathOff {
            reason: HttpPathOff::NoProfile,
            ..
        })
    ));
}

#[tokio::test]
async fn a_new_persona_warms_up_in_its_own_browser_before_it_is_ready() {
    let harness = Harness::start_with(|config| {
        let warmup = &mut config.personas.warmup;
        warmup.enabled = true;
        warmup.min_visits = 2;
        warmup.visits = VisitRange { min: 5, max: 5 };
        warmup.first_visit_after = DelayRange {
            min: HumanDuration::from_mins(3),
            max: HumanDuration::from_mins(20),
        };
        warmup.gap = GapConfig {
            median: HumanDuration::from_mins(10),
            p95: HumanDuration::from_mins(20),
        };
        warmup.sites = vec![
            WarmupSite {
                url: "https://{language}.encyclopedia.example/".to_owned(),
                countries: Vec::new(),
            },
            WarmupSite {
                url: "https://news.example/".to_owned(),
                countries: Vec::new(),
            },
        ];
    })
    .await;
    let mut events = harness.manager.subscribe();
    let (proxy, persona) = harness.persona("DE").await;
    let sidecar = harness.sidecar(persona.engine);

    // A new persona is not ready: the scheduler does not use it yet.
    assert_eq!(persona.warmed_at, None);
    assert!(!persona.is_ready());
    assert!(matches!(
        harness
            .manager
            .sessions()
            .open(harness.api_key("early").await, None, |_| true)
            .await,
        Err(SessionError::NoPersona)
    ));
    let plan = harness.manager.warmup_plan(&persona);
    assert_eq!(plan.len(), 5);
    assert_eq!(plan, harness.manager.warmup_plan(&persona));
    let first_after = plan[0].due_at.duration_since(persona.created_at);
    assert!((3..=20).contains(&first_after.as_mins()), "{first_after}");
    for visit in &plan {
        assert!(
            ["de.encyclopedia.example", "news.example"].contains(&visit.domain()),
            "{}",
            visit.url
        );
    }

    // Nothing is due yet.
    assert_eq!(harness.manager.warm_up_due().await.unwrap(), 0);
    assert_eq!(sidecar.with(|state| state.opened.len()), 0);

    // The first visit: the persona's own context through its own proxy,
    // a typed address read like a person reads, and the context closed.
    harness.clock.set(plan[0].due_at);
    assert_eq!(harness.manager.warm_up_due().await.unwrap(), 1);
    let (opened, navigated, closed) = sidecar.with(|state| {
        (
            state.opened.clone(),
            state.navigated.clone(),
            state.closed.len(),
        )
    });
    assert_eq!((opened.len(), navigated.len(), closed), (1, 1, 1));
    assert_eq!(opened[0]["persona_id"], json!(persona.id));
    assert_eq!(opened[0]["fingerprint"], persona.fingerprint);
    assert_eq!(opened[0]["profile_dir"], json!(persona.profile_dir));
    assert_eq!(opened[0]["locale"], json!(persona.locale));
    assert_eq!(opened[0]["languages"], json!(persona.languages));
    assert_eq!(opened[0]["timezone"], json!(persona.timezone));
    assert_eq!(opened[0]["proxy"]["server"], json!("http://127.0.0.1:9"));
    assert_eq!(navigated[0]["url"], json!(plan[0].url.as_str()));
    assert_eq!(navigated[0]["behavior"]["dwell"], json!("human"));
    assert_eq!(navigated[0]["behavior"].get("entry"), None);
    assert_eq!(navigated[0]["behavior"]["wander"], json!(true));
    // The document, for the classifier alone (F85).
    assert_eq!(navigated[0]["capture"]["dom"], json!(true));
    assert_eq!(navigated[0]["capture"]["raw"], json!(false));
    // The same sweep does not make the next visit.
    assert_eq!(harness.manager.warm_up_due().await.unwrap(), 0);
    let after_one = harness.reload(&persona).await;
    assert_eq!(after_one.warmup_visits, 1);
    assert_eq!(after_one.warmed_at, None);
    // The visit counts toward the persona's state on that site, and the
    // proxy saw traffic.
    let state = harness
        .store()
        .persona_domain_state()
        .get(persona.id, plan[0].domain())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(state.requests_today, 1);
    assert_eq!(state.last_outcome, Some(Outcome::Ok));
    assert_eq!(
        harness.pool.last_traffic(proxy.id),
        Some(harness.clock.now())
    );

    // A persona that cools does not browse.
    harness.clock.set(plan[1].due_at);
    harness.fail_into_backoff(proxy.id).await;
    harness.manager.ensure(proxy.id).await.unwrap();
    assert_eq!(harness.manager.warm_up_due().await.unwrap(), 0);
    let now = harness.clock.now();
    harness
        .recover(proxy.id, Some(common::capital("DE", now)))
        .await;
    harness.manager.ensure(proxy.id).await.unwrap();

    // The second visit is blocked: it is on record, that site cools for
    // this persona, and nothing is tried again. Two visits make the
    // persona ready whatever they found.
    while events.try_recv().is_ok() {}
    sidecar.with(|state| state.page_status = 403);
    assert_eq!(harness.manager.warm_up_due().await.unwrap(), 1);
    sidecar.with(|state| state.page_status = 200);
    let blocked = plan[1].domain().to_owned();
    let state = harness
        .store()
        .persona_domain_state()
        .get(persona.id, &blocked)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(state.last_outcome, Some(Outcome::Forbidden));
    assert_eq!(state.block_count_24h, 1);
    assert_eq!(
        state.cooldown_until,
        Some(harness.clock.now() + SignedDuration::from_hours(24))
    );
    let ready = harness.reload(&persona).await;
    assert_eq!(ready.warmup_visits, 2);
    assert_eq!(ready.warmed_at, Some(harness.clock.now()));
    assert!(ready.is_ready());
    assert_eq!(
        events.try_recv().unwrap(),
        PersonaEvent::Warmed {
            persona: persona.id
        }
    );
    assert_eq!(harness.count_events(&persona, "persona_warmed").await, 1);
    assert_eq!(sidecar.with(|state| state.navigated.len()), 2);

    // The rest of the plan is made afterwards; a visit to the site that
    // cools is skipped without a request.
    let mut made = 2;
    for visit in &plan[2..] {
        harness.clock.set(visit.due_at.max(harness.clock.now()));
        assert_eq!(harness.manager.warm_up_due().await.unwrap(), 1);
        if visit.domain() != blocked {
            made += 1;
        }
        assert_eq!(sidecar.with(|state| state.navigated.len()), made);
    }
    let done = harness.reload(&persona).await;
    assert_eq!(done.warmup_visits, 5);
    assert_eq!(done.warmed_at, ready.warmed_at);
    assert_eq!(
        sidecar.with(|state| (state.opened.len(), state.closed.len())),
        (made, made)
    );
    let visits = harness.events_of(&persona).await;
    let outcomes: Vec<&str> = visits
        .iter()
        .filter(|event| event.kind == "persona_warmup_visit")
        .map(|event| event.details["outcome"].as_str().unwrap())
        .collect();
    assert_eq!(outcomes.len(), 5);
    assert_eq!(&outcomes[..2], ["ok", "forbidden"]);
    assert_eq!(
        outcomes
            .iter()
            .filter(|outcome| **outcome == "skipped")
            .count(),
        5 - made
    );
    // The plan is over: nothing more is ever visited.
    harness.clock.advance(SignedDuration::from_hours(2 * 24));
    assert_eq!(harness.manager.warm_up_due().await.unwrap(), 0);

    // A persona whose warm-up cannot run is ready after the longest wait.
    let (_, waiting) = harness.persona("DE").await;
    harness
        .store()
        .personas()
        .modify(waiting.id, |persona| {
            persona.state = PersonaState::Cooling;
            persona.cooling_reason = Some(CoolingReason::SelftestFailed);
        })
        .await
        .unwrap();
    harness.clock.advance(SignedDuration::from_hours(11));
    harness.manager.warm_up_due().await.unwrap();
    assert_eq!(harness.reload(&waiting).await.warmed_at, None);
    harness.clock.advance(SignedDuration::from_hours(1));
    harness.manager.warm_up_due().await.unwrap();
    let waited = harness.reload(&waiting).await;
    assert_eq!(waited.warmed_at, Some(harness.clock.now()));
    assert_eq!(waited.warmup_visits, 0);
}

#[tokio::test]
async fn scheduled_self_tests_load_only_the_operators_pages_and_cool_a_failing_persona() {
    let harness = Harness::start_with(|config| {
        config.personas.mix = only(Engine::Firefox, ClaimedOs::Windows);
        config.selftest.browser.pages = vec![SelftestPageConfig {
            id: "probe".to_owned(),
            kind: SelftestPageKind::Probe,
            url: "https://fixture.kage.test/probe/".to_owned(),
        }];
    })
    .await;
    let (proxy, persona) = harness.persona("AT").await;
    let runs = || async {
        harness
            .store()
            .selftest_runs()
            .recent(persona.id, 50)
            .await
            .unwrap()
    };
    let failures = || {
        harness
            .alerts
            .alerts()
            .into_iter()
            .filter(|alert| alert.kind == AlertKind::BrowserSelftestFailed)
            .collect::<Vec<_>>()
    };

    // The first run comes a few minutes after the persona was generated.
    assert_eq!(harness.manager.selftests_due().await.unwrap(), 0);
    harness.clock.advance(SignedDuration::from_mins(31));
    assert_eq!(harness.manager.selftests_due().await.unwrap(), 1);
    assert_eq!(harness.manager.selftests_due().await.unwrap(), 0);

    // It ran in the persona's own context, was judged against the
    // persona as it is stored, and loaded the operator's own page only:
    // no page run by others, ever, on a timer.
    let (opened, tested, closed) = harness.firefox.with(|state| {
        (
            state.opened.clone(),
            state.selftested.clone(),
            state.closed.len(),
        )
    });
    assert_eq!((opened.len(), tested.len(), closed), (1, 1, 1));
    assert_eq!(opened[0]["fingerprint"], persona.fingerprint);
    assert_eq!(opened[0]["profile_dir"], json!(persona.profile_dir));
    let urls: Vec<&str> = tested[0]["pages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|page| page["url"].as_str().unwrap())
        .collect();
    assert_eq!(urls, ["https://fixture.kage.test/probe/"]);
    assert_eq!(
        tested[0]["expected"],
        json!({
            "browser_major": 156,
            "claimed_os": "windows",
            "languages": ["de", "en-US", "en"],
            "timezone": "Europe/Vienna",
        })
    );
    assert_eq!(tested[0]["min_score"], json!(90.0));
    // Camoufox 156 has a recorded capture for an echo page.
    assert!(tested[0]["echo"]["ja4"].is_string());
    let stored = runs().await;
    assert_eq!(stored.len(), 1);
    assert_eq!(stored[0].render, Render::Browser);
    assert_eq!(stored[0].engine, Engine::Firefox);
    assert!(stored[0].passed);
    assert_eq!(stored[0].score, Some(100.0));
    assert_eq!(stored[0].findings["verdict"], json!("passed"));
    assert_eq!(stored[0].finished_at, harness.clock.now());

    // A day later, give or take a quarter: the next one.
    harness.clock.advance(SignedDuration::from_hours(17));
    assert_eq!(harness.manager.selftests_due().await.unwrap(), 0);
    harness.clock.advance(SignedDuration::from_hours(14));
    assert_eq!(harness.manager.selftests_due().await.unwrap(), 1);

    // A test site that cannot be read is no verdict: nothing changes.
    let mut outage = selftest_answer(true);
    outage["complete"] = json!(false);
    outage["findings"][0]["status"] = json!("unknown");
    harness.firefox.with(|state| state.selftest = outage);
    harness.clock.advance(SignedDuration::from_hours(31));
    assert_eq!(harness.manager.selftests_due().await.unwrap(), 1);
    assert_eq!(harness.reload(&persona).await.state, PersonaState::Active);
    assert_eq!(runs().await[0].findings["verdict"], json!("inconclusive"));
    // The answer above still says a hundred, as every sidecar does for want
    // of a check: it is not stored (F77).
    assert_eq!(runs().await[0].score, None);
    assert_eq!(failures().len(), 0);

    // The page shows an automation flag: the persona cools until a
    // self-test passes, and the alert is raised once.
    harness
        .firefox
        .with(|state| state.selftest = selftest_answer(false));
    harness.clock.advance(SignedDuration::from_hours(3));
    assert_eq!(harness.manager.selftests_due().await.unwrap(), 1);
    let cooling = harness.reload(&persona).await;
    assert_eq!(cooling.state, PersonaState::Cooling);
    assert_eq!(cooling.cooling_reason, Some(CoolingReason::SelftestFailed));
    let failed = &runs().await[0];
    assert!(!failed.passed);
    assert_eq!(failed.score, Some(40.0));
    assert_eq!(failed.findings["verdict"], json!("failed"));
    assert_eq!(failures().len(), 1);
    let alert = &failures()[0];
    assert_eq!(alert.subject, Some(persona.id.as_uuid()));
    assert_eq!(
        alert.subject_kind,
        Some(kage_core::domain::SubjectKind::Persona)
    );
    assert_eq!(
        alert.details["failed"],
        json!(["probe/navigator.webdriver"])
    );
    assert_eq!(
        harness
            .count_events(&persona, "persona_selftest_failed")
            .await,
        1
    );
    // Its proxy coming back does not end that cooling.
    harness.manager.ensure(proxy.id).await.unwrap();
    assert_eq!(harness.reload(&persona).await.state, PersonaState::Cooling);

    // It is tested again after two hours, not after a day. Still
    // failing: still cooling, and the alert is not raised again.
    harness.clock.advance(SignedDuration::from_mins(80));
    assert_eq!(harness.manager.selftests_due().await.unwrap(), 0);
    harness.clock.advance(SignedDuration::from_mins(80));
    assert_eq!(harness.manager.selftests_due().await.unwrap(), 1);
    assert_eq!(failures().len(), 1);

    // An operator's run on demand may load the pages run by others, and
    // a pass ends the cooling.
    harness
        .firefox
        .with(|state| state.selftest = selftest_answer(true));
    let on_demand = harness
        .manager
        .selftest_browser(persona.id, pages(&harness.config.selftest.browser, true))
        .await
        .unwrap();
    assert_eq!(on_demand.verdict, Verdict::Passed);
    assert_eq!(on_demand.persona.state, PersonaState::Active);
    assert_eq!(on_demand.persona.cooling_reason, None);
    let last = harness
        .firefox
        .with(|state| state.selftested.last().cloned().unwrap());
    let ids: Vec<&str> = last["pages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|page| page["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, ["probe", "sannysoft", "creepjs"]);
    // The creepjs page names this engine's threshold, and no other page
    // names one (F23).
    let thresholds: Vec<Option<f64>> = last["pages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|page| {
            page.get("like_headless_warn")
                .map(|share| share.as_f64().unwrap())
        })
        .collect();
    assert_eq!(thresholds, [None, None, Some(10.0)]);
    assert_eq!(
        harness
            .count_events(&persona, "persona_selftest_passed")
            .await,
        3
    );
    // A later failure is said again.
    harness
        .firefox
        .with(|state| state.selftest = selftest_answer(false));
    harness
        .manager
        .selftest_browser(persona.id, pages(&harness.config.selftest.browser, false))
        .await
        .unwrap();
    assert_eq!(failures().len(), 2);

    // What cannot be tested says why.
    assert!(matches!(
        harness
            .manager
            .selftest_browser(persona.id, Vec::new())
            .await,
        Err(PersonaError::NothingToTest(_))
    ));
    // A persona with no http profile (as a Firefox 156 one was before Kage
    // had its own profile, ADR 0017) has no http path to test.
    assert_eq!(persona.wreq_profile.as_deref(), Some("firefox_156"));
    let set_profile = |profile: Option<&'static str>| {
        let store = harness.store().clone();
        async move {
            store
                .personas()
                .modify(persona.id, |stored| {
                    stored.wreq_profile = profile.map(str::to_owned);
                })
                .await
                .unwrap()
                .unwrap();
        }
    };
    set_profile(None).await;
    let echo = "https://echo.kage.test/".parse().unwrap();
    assert!(matches!(
        harness.manager.selftest_http(persona.id, &echo).await,
        Err(PersonaError::HttpPathOff {
            reason: HttpPathOff::NoProfile,
            ..
        })
    ));
    set_profile(Some("firefox_156")).await;
    // While a leak is on record or the proxy is down, nothing is sent.
    harness.fail_into_backoff(proxy.id).await;
    assert!(matches!(
        harness
            .manager
            .selftest_browser(persona.id, pages(&harness.config.selftest.browser, false))
            .await,
        Err(PersonaError::ProxyNotUsable { .. })
    ));
    harness.clock.advance(SignedDuration::from_hours(3 * 24));
    let before = harness.firefox.with(|state| state.selftested.len());
    assert_eq!(harness.manager.selftests_due().await.unwrap(), 0);
    assert_eq!(harness.firefox.with(|state| state.selftested.len()), before);
}

/// F241, review of #114: a context a killed server left running an
/// operation is taken up (the same parameters) but is not this process's
/// until the operation ends: the forwarder would refuse its traffic, so a
/// self-test waits as for a persona making an attempt, and a warm-up visit
/// waits, neither asking the sidecar for anything on it nor failing the
/// persona, and so it does while the sidecar cannot say what the context
/// runs. Once the context is free it is this process's, and the visit is
/// made.
#[tokio::test]
async fn a_context_another_process_runs_is_neither_tested_nor_visited_until_it_is_free() {
    let harness = Harness::start_with(|config| {
        let warmup = &mut config.personas.warmup;
        warmup.enabled = true;
        warmup.min_visits = 1;
        warmup.visits = VisitRange { min: 1, max: 1 };
        warmup.sites = vec![WarmupSite {
            url: "https://news.example/".to_owned(),
            countries: Vec::new(),
        }];
        config.selftest.browser.pages = probe_page();
    })
    .await;
    let (_, persona) = harness.persona("DE").await;
    let sidecar = harness.sidecar(persona.engine);
    // The context as the killed server opened it, still running its page.
    let (_, endpoint) = harness
        .manager
        .egress(&persona, Via::Browser)
        .await
        .unwrap();
    let opened =
        serde_json::to_value(kage_persona::sidecar::open_request(&persona, &endpoint).unwrap())
            .unwrap();
    let context = Uuid::now_v7().to_string();
    sidecar.with(|state| {
        state
            .contexts
            .insert(persona.id.to_string(), (context.clone(), opened));
        state.busy.insert(context.clone());
    });

    let tested = harness
        .manager
        .selftest_browser(persona.id, pages(&harness.config.selftest.browser, false))
        .await;
    assert!(
        matches!(
            tested,
            Err(PersonaError::Held {
                held: Held::PersonaBusy,
                ..
            })
        ),
        "{tested:?}"
    );
    let plan = harness.manager.warmup_plan(&persona);
    harness.clock.set(plan[0].due_at);
    assert_eq!(harness.manager.warm_up_due().await.unwrap(), 0);
    let asked = sidecar.with(|state| {
        (
            state.navigated.len(),
            state.selftested.len(),
            state.closed.len(),
        )
    });
    assert_eq!(asked, (0, 0, 0));
    assert!(!harness.egress.owns(persona.id));
    let runs = harness
        .store()
        .selftest_runs()
        .recent(persona.id, 5)
        .await
        .unwrap();
    assert_eq!(runs.len(), 0, "{runs:?}");

    // A sidecar that cannot say what the context runs (it failed, or the
    // busy browser starves it) does not make it this process's: owning it
    // is for the process's life (review of #114).
    sidecar.with(|state| {
        state.busy.clear();
        state.failing = true;
    });
    assert_eq!(harness.manager.warm_up_due().await.unwrap(), 0);
    assert!(!harness.egress.owns(persona.id));
    assert_eq!(sidecar.with(|state| state.navigated.len()), 0);
    // Nor does one that does not answer, and the visit waits no longer
    // than the probe's bound for it.
    sidecar.with(|state| {
        state.failing = false;
        state.stalled = true;
    });
    let asked = std::time::Instant::now();
    assert_eq!(harness.manager.warm_up_due().await.unwrap(), 0);
    let waited = asked.elapsed();
    assert!(waited < std::time::Duration::from_secs(15), "{waited:?}");
    assert!(!harness.egress.owns(persona.id));
    sidecar.with(|state| state.stalled = false);

    // The killed server's page is over: the context is this process's.
    sidecar.with(|state| state.failing = false);
    assert_eq!(harness.manager.warm_up_due().await.unwrap(), 1);
    assert!(harness.egress.owns(persona.id));
    assert_eq!(sidecar.with(|state| state.navigated.len()), 1);
}

fn probe_page() -> Vec<SelftestPageConfig> {
    vec![SelftestPageConfig {
        id: "probe".to_owned(),
        kind: SelftestPageKind::Probe,
        url: "https://fixture.kage.test/probe/".to_owned(),
    }]
}

#[tokio::test]
async fn a_persona_moves_with_its_engine_to_a_newer_browser_and_keeps_what_it_has() {
    // The configuration names no major: the engine's own is the one.
    let harness = Harness::with(155, 152, |config| {
        config.personas.mix = only(Engine::Firefox, ClaimedOs::Windows);
        config.engines.firefox.browser_major = None;
        config.selftest.browser.pages = probe_page();
    })
    .await;
    let (proxy, persona) = harness.persona("DE").await;
    assert_eq!(persona.browser_major, 152);
    assert_eq!(persona.wreq_profile, None);
    // What the persona has: a session, cookies in its jar, a record on a
    // site.
    let key = harness.api_key("mover").await;
    let session = harness
        .manager
        .sessions()
        .open(key, Some(id("before-the-move")), |_| true)
        .await
        .unwrap();
    assert_eq!(session.persona.id, persona.id);
    harness
        .store()
        .http_cookies()
        .replace(
            proxy.id,
            Some(persona.id),
            &[stored_cookie("shop.example", "cart")],
        )
        .await
        .unwrap();
    harness
        .manager
        .domains()
        .record_request(&persona, "shop.example")
        .await
        .unwrap();

    // The image moves to Firefox 156. The persona's next open is an
    // operator's self-test: the engine refuses the old document, the
    // sidecar moves it, Kage stores it and opens the context again.
    harness.firefox.with(|state| state.major = 156);
    let run = harness
        .manager
        .selftest_browser(persona.id, pages(&harness.config.selftest.browser, false))
        .await
        .unwrap();
    assert_eq!(run.verdict, Verdict::Passed);
    let (opened, upgraded, tested) = harness.firefox.with(|state| {
        (
            state.opened.clone(),
            state.upgraded.clone(),
            state.selftested.clone(),
        )
    });
    assert_eq!((opened.len(), upgraded.len(), tested.len()), (2, 1, 1));
    assert_eq!(upgraded[0]["fingerprint"], persona.fingerprint);
    assert_eq!(opened[0]["fingerprint"], persona.fingerprint);

    let moved = harness.reload(&persona).await;
    assert_eq!(moved.browser_major, 156);
    assert_eq!(
        moved.user_agent,
        "Mozilla/5.0 (Windows NT 10.0; Win64; x64; rv:156.0) Gecko/20100101 Firefox/156.0"
    );
    assert_eq!(moved.fingerprint["browser_version"], json!("156.0.1"));
    assert_eq!(opened[1]["fingerprint"], moved.fingerprint);
    // The device, the place and the profile are the persona's as before.
    assert_eq!(moved.fingerprint["native"], persona.fingerprint["native"]);
    assert_eq!(moved.seed, persona.seed);
    assert_eq!(
        (moved.screen, moved.hardware_concurrency),
        (persona.screen, persona.hardware_concurrency)
    );
    assert_eq!(moved.profile_dir, persona.profile_dir);
    assert_eq!(opened[1]["profile_dir"], json!(persona.profile_dir));
    // Firefox 156 has Kage's own profile (ADR 0017): the move gives the
    // persona the http path that 152 did not have.
    assert_eq!(moved.wreq_profile.as_deref(), Some("firefox_156"));
    assert_eq!(run.persona.browser_major, 156);
    // It was tested as what it is now.
    assert_eq!(tested[0]["expected"]["browser_major"], json!(156));
    let events: Vec<_> = harness
        .events_of(&persona)
        .await
        .into_iter()
        .filter(|event| event.kind == "persona_browser_upgraded")
        .collect();
    assert_eq!(events.len(), 1);
    assert_eq!(
        events[0].details,
        json!({
            "engine": "firefox",
            "from_major": 152,
            "to_major": 156,
            "browser_version": "156.0.1",
            "wreq_profile": "firefox_156",
            // What the persona was: the way back to the previous image.
            "previous": {
                "fingerprint": persona.fingerprint,
                "user_agent": persona.user_agent,
                "wreq_profile": null,
            },
        })
    );
    // Its session, its jar and its record on the site stay.
    let again = harness
        .manager
        .sessions()
        .open(key, Some(id("before-the-move")), |_| true)
        .await
        .unwrap();
    assert_eq!(again.persona.id, persona.id);
    assert_eq!(again.persona.browser_major, 156);
    let jar = harness
        .store()
        .http_cookies()
        .list(proxy.id, Some(persona.id))
        .await
        .unwrap();
    assert_eq!(jar.len(), 1);
    assert_eq!(jar[0].name, "cart");
    let site = harness
        .store()
        .persona_domain_state()
        .get(persona.id, "shop.example")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(site.requests_today, 1);

    // The next open takes the moved persona as it is: nothing moves twice.
    harness
        .manager
        .selftest_browser(persona.id, pages(&harness.config.selftest.browser, false))
        .await
        .unwrap();
    assert_eq!(harness.firefox.with(|state| state.upgraded.len()), 1);
    assert_eq!(
        harness
            .count_events(&persona, "persona_browser_upgraded")
            .await,
        1
    );

    // A browser never goes back: an image of an older major refuses the
    // moved persona and moves nothing.
    harness.firefox.with(|state| state.major = 152);
    let refused = harness
        .manager
        .selftest_browser(persona.id, pages(&harness.config.selftest.browser, false))
        .await
        .unwrap_err();
    assert!(
        matches!(&refused, PersonaError::Browser(error) if error.is_browser_major_mismatch()),
        "{refused}"
    );
    assert_eq!(harness.reload(&persona).await.browser_major, 156);

    // The operator's way back (docs/runbooks/upgrading-an-engine.md, "Going
    // back", step 3) restores the persona as it was before the move, from
    // the event alone, and the previous image opens it again.
    let runbook = include_str!("../../../docs/runbooks/upgrading-an-engine.md");
    let start = runbook.find("UPDATE personas p").unwrap();
    let end = start + runbook[start..].find("p.browser_major = 156").unwrap();
    let statement = &runbook[start..end + "p.browser_major = 156".len()];
    let restored = sqlx::query(statement)
        .execute(harness.store().pool())
        .await
        .unwrap();
    assert_eq!(restored.rows_affected(), 1);
    let back = harness.reload(&persona).await;
    assert_eq!(
        (
            &back.fingerprint,
            &back.user_agent,
            &back.wreq_profile,
            back.browser_major
        ),
        (
            &persona.fingerprint,
            &persona.user_agent,
            &persona.wreq_profile,
            152
        )
    );
    harness
        .manager
        .selftest_browser(persona.id, pages(&harness.config.selftest.browser, false))
        .await
        .unwrap();
    assert_eq!(
        harness
            .firefox
            .with(|state| state.opened.last().cloned().unwrap())["fingerprint"],
        persona.fingerprint
    );
}

/// Stores `persona` as an image of Firefox `major` had made it.
async fn made_by(harness: &Harness, persona: &Persona, major: u32) -> Persona {
    sqlx::query(
        "UPDATE personas
         SET browser_major = $2, user_agent = $3, wreq_profile = $4,
             fingerprint = jsonb_set(fingerprint, '{browser_version}', to_jsonb($5::text))
         WHERE id = $1",
    )
    .bind(persona.id.as_uuid())
    .bind(i32::try_from(major).unwrap())
    .bind(format!(
        "Mozilla/5.0 (Windows NT 10.0; Win64; x64; rv:{major}.0) Gecko/20100101 Firefox/{major}.0"
    ))
    .bind(profile_for(persona.engine, major, persona.claimed_os))
    .bind(format!("{major}.0.1"))
    .execute(harness.store().pool())
    .await
    .unwrap();
    harness.reload(persona).await
}

/// A Firefox persona whose engine runs 156, and its proxy.
async fn on_firefox_156() -> (Harness, kage_core::domain::Proxy, Persona) {
    let harness = Harness::with(155, 156, |config| {
        config.personas.mix = only(Engine::Firefox, ClaimedOs::Windows);
    })
    .await;
    let (proxy, persona) = harness.persona("DE").await;
    (harness, proxy, persona)
}

/// ADR 0024: level 1 never sends a major the persona's browser would not
/// send next, and needs no browser to be opened for that.
#[tokio::test]
async fn a_persona_moves_to_its_engines_browser_before_its_first_level_one_request() {
    let (harness, proxy, persona) = on_firefox_156().await;
    let cart = [stored_cookie("shop.example", "cart")];
    let jar = harness.store().http_cookies();
    jar.replace(proxy.id, Some(persona.id), &cart)
        .await
        .unwrap();

    // Of a major that had an http profile, and of one that had none.
    for (moves, major) in [(1, 151), (2, 152)] {
        let old = made_by(&harness, &persona, major).await;
        let (sent, spec) = harness.manager.for_level_one(&old).await.unwrap();
        assert_eq!(sent.browser_major, 156);
        assert_eq!(spec, http_spec(&sent).unwrap());
        assert_eq!(spec.profile.name(), "firefox_156");
        assert!(sent.user_agent.contains("Firefox/156.0"));
        assert_eq!(harness.reload(&persona).await, sent);
        assert_eq!(sent, persona, "nothing else of the persona moves");

        // Asked once, whoever read the persona before the move included.
        for read in [&sent, &old] {
            let (again, _) = harness.manager.for_level_one(read).await.unwrap();
            assert_eq!(again, sent);
        }
        let (upgraded, opened) = harness
            .firefox
            .with(|state| (state.upgraded.len(), state.opened.len()));
        assert_eq!((upgraded, opened), (moves, 0));
        let events = harness
            .count_events(&persona, "persona_browser_upgraded")
            .await;
        assert_eq!(events, moves);
    }
    let kept = jar.list(proxy.id, Some(persona.id)).await.unwrap();
    assert_eq!(kept.len(), 1);

    // The self-test tests what is sent.
    made_by(&harness, &persona, 152).await;
    let echo = "https://echo.kage.test/".parse().unwrap();
    let run = harness.manager.selftest_http(persona.id, &echo).await;
    assert_eq!(run.unwrap().persona.browser_major, 156);
}

#[tokio::test]
async fn a_persona_that_cannot_move_has_no_level_one() {
    let (harness, _, persona) = on_firefox_156().await;
    let old = made_by(&harness, &persona, 152).await;

    // The engine runs the persona's old browser still, or one the
    // configuration does not name.
    for runs in [152, 157] {
        harness.firefox.with(|state| state.major = runs);
        let refused = harness.manager.for_level_one(&old).await.unwrap_err();
        assert!(
            matches!(refused, PersonaError::Upgrade { .. }),
            "{runs}: {refused}"
        );
    }
    // Or an older one than the persona's.
    harness.firefox.with(|state| state.major = 151);
    let refused = harness.manager.for_level_one(&old).await.unwrap_err();
    assert!(
        matches!(&refused, PersonaError::Browser(error) if error.is_browser_major_mismatch()),
        "{refused}"
    );
    // A persona of a newer browser than the configuration names is not
    // asked about.
    let asked = harness.firefox.with(|state| state.upgraded.len());
    let newer = made_by(&harness, &persona, 157).await;
    assert!(matches!(
        harness.manager.for_level_one(&newer).await,
        Err(PersonaError::HttpPathOff {
            reason: HttpPathOff::Newer { .. },
            ..
        })
    ));
    assert_eq!(harness.firefox.with(|state| state.upgraded.len()), asked);
    assert_eq!(harness.reload(&persona).await, newer);
    let events = harness
        .count_events(&persona, "persona_browser_upgraded")
        .await;
    assert_eq!(events, 0);
}

#[tokio::test]
async fn level_one_and_a_browser_start_at_once_move_a_persona_once() {
    let (harness, _, persona) = on_firefox_156().await;
    let old = made_by(&harness, &persona, 152).await;
    let (_, endpoint) = harness.manager.egress(&old, Via::Browser).await.unwrap();

    let (sent, opened) = tokio::join!(
        harness.manager.for_level_one(&old),
        harness.manager.open_browser(&old, &endpoint)
    );

    let (sent, _) = sent.unwrap();
    let (_lease, opened) = opened.unwrap();
    assert_eq!(sent, persona);
    assert_eq!(opened, Some(sent));
    let events = harness
        .count_events(&persona, "persona_browser_upgraded")
        .await;
    assert_eq!(events, 1);
}

#[tokio::test]
async fn a_persona_of_a_major_that_gained_a_profile_gets_it_at_the_next_start() {
    // Camoufox 156 has Kage's own profile (ADR 0017); a persona generated
    // by a build that had none is stored without one.
    let harness = Harness::with(155, 156, |config| {
        config.personas.mix = only(Engine::Firefox, ClaimedOs::Windows);
    })
    .await;
    let (proxy, persona) = harness.persona("DE").await;
    assert_eq!(persona.wreq_profile.as_deref(), Some("firefox_156"));
    let earlier = harness
        .store()
        .personas()
        .modify(persona.id, |stored| {
            stored.wreq_profile = None;
            stored.clone()
        })
        .await
        .unwrap()
        .unwrap();
    assert_eq!(http_spec(&earlier), Err(HttpPathOff::NoProfile));

    // The next start loads it with the profile of its major.
    assert_eq!(harness.manager.load().await.unwrap(), 1);
    let loaded = harness.reload(&persona).await;
    assert_eq!(loaded.wreq_profile.as_deref(), Some("firefox_156"));
    assert_eq!(
        (loaded.browser_major, &loaded.user_agent),
        (156, &persona.user_agent)
    );
    let spec = harness.manager.directory().spec(proxy.id).unwrap();
    assert_eq!(spec.profile.name(), "firefox_156");
    assert_eq!(spec.persona, Some(persona.id));

    // A persona of a major that is still browser-only stays as it is.
    let chrome = Harness::with(155, 156, |config| {
        config.personas.mix = only(Engine::Chromium, ClaimedOs::Linux);
    })
    .await;
    let (proxy, persona) = chrome.persona("DE").await;
    assert_eq!(persona.wreq_profile, None);
    // Browser-only, and the alert says so, once.
    assert_eq!(chrome.alerts.kinds(), [AlertKind::HttpProfileMissing]);
    assert_eq!(chrome.manager.load().await.unwrap(), 1);
    assert_eq!(chrome.reload(&persona).await, persona);
    assert_eq!(chrome.manager.directory().spec(proxy.id), None);
}

/// The event of a persona that gained the http path at a start.
const GAINED: &str = "persona_http_profile_gained";

#[tokio::test]
async fn a_load_gains_each_profile_once_and_a_persona_the_store_refuses_waits_for_the_next() {
    let harness = Harness::with(155, 156, |config| {
        config.personas.mix = only(Engine::Firefox, ClaimedOs::Windows);
    })
    .await;
    let (refused_proxy, refused) = harness.persona("DE").await;
    let (gained_proxy, gained) = harness.persona("FR").await;
    let (kept_proxy, kept) = harness.persona("IT").await;
    for persona in [&refused, &gained] {
        harness
            .store()
            .personas()
            .modify(persona.id, |stored| stored.wreq_profile = None)
            .await
            .unwrap()
            .unwrap();
    }
    // The store refuses every change of one of them.
    let pool = harness.store().pool();
    sqlx::query(
        "CREATE FUNCTION refuse_persona_change() RETURNS trigger LANGUAGE plpgsql AS \
         $$ BEGIN RAISE EXCEPTION 'refused by the test'; END $$",
    )
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "CREATE TRIGGER refuse_persona_change BEFORE UPDATE ON personas FOR EACH ROW \
         WHEN (OLD.id = '{}') EXECUTE FUNCTION refuse_persona_change()",
        refused.id.as_uuid()
    )))
    .execute(pool)
    .await
    .unwrap();

    // Every persona is loaded: the refused one as it was read, without
    // the http path, and the others with theirs.
    assert_eq!(harness.manager.load().await.unwrap(), 3);
    assert_eq!(harness.reload(&refused).await.wreq_profile, None);
    assert_eq!(harness.manager.directory().spec(refused_proxy.id), None);
    for (proxy, persona) in [(&gained_proxy, &gained), (&kept_proxy, &kept)] {
        assert_eq!(
            harness.reload(persona).await.wreq_profile.as_deref(),
            Some("firefox_156")
        );
        let spec = harness.manager.directory().spec(proxy.id).unwrap();
        assert_eq!(spec.persona, Some(persona.id));
    }
    assert_eq!(harness.count_events(&gained, GAINED).await, 1);
    // One that had its profile gains nothing.
    assert_eq!(harness.count_events(&kept, GAINED).await, 0);
    assert_eq!(harness.count_events(&refused, GAINED).await, 0);

    // The next start gives the refused one its profile, and the others
    // nothing more.
    sqlx::query("DROP TRIGGER refuse_persona_change ON personas")
        .execute(pool)
        .await
        .unwrap();
    assert_eq!(harness.manager.load().await.unwrap(), 3);
    assert_eq!(
        harness.reload(&refused).await.wreq_profile.as_deref(),
        Some("firefox_156")
    );
    assert!(harness.manager.directory().spec(refused_proxy.id).is_some());
    assert_eq!(harness.count_events(&refused, GAINED).await, 1);
    assert_eq!(harness.count_events(&gained, GAINED).await, 1);
    assert_eq!(harness.count_events(&kept, GAINED).await, 0);
    let event = harness
        .events_of(&gained)
        .await
        .into_iter()
        .find(|event| event.kind == GAINED)
        .unwrap();
    assert_eq!(
        event.details,
        json!({
            "engine": "firefox",
            "browser_major": 156,
            "wreq_profile": "firefox_156",
        })
    );
}

#[tokio::test]
async fn a_move_to_another_major_than_the_configuration_names_is_refused() {
    let harness = Harness::with(155, 152, |config| {
        config.personas.mix = only(Engine::Firefox, ClaimedOs::Macos);
        config.selftest.browser.pages = probe_page();
    })
    .await;
    let (_, persona) = harness.persona("FR").await;
    // The image runs 156 while the configuration still names 152.
    harness.firefox.with(|state| state.major = 156);
    let refused = harness
        .manager
        .selftest_browser(persona.id, pages(&harness.config.selftest.browser, false))
        .await
        .unwrap_err();
    assert!(
        matches!(&refused, PersonaError::Upgrade { persona: moved, reason } if *moved == persona.id && reason.contains("configuration names 152")),
        "{refused}"
    );
    assert_eq!(harness.reload(&persona).await, persona);
    assert_eq!(
        harness
            .count_events(&persona, "persona_browser_upgraded")
            .await,
        0
    );
}

#[tokio::test]
async fn the_copies_kept_before_an_upgrade_go_after_the_backup_window() {
    let harness = Harness::start().await;
    let copies = harness.volume.path().join(".upgrade");
    let copy = |name: &str, note: Option<Timestamp>| {
        let dir = copies.join(name);
        std::fs::create_dir_all(dir.join("profile")).unwrap();
        std::fs::write(dir.join("profile").join("cookies.sqlite"), b"kept").unwrap();
        if let Some(at) = note {
            let note =
                json!({ "persona_id": name, "from_major": 152, "copied_at": at.to_string() });
            std::fs::write(dir.join("upgrade.json"), note.to_string()).unwrap();
        }
        dir
    };
    // No directory of copies: nothing to do.
    assert_eq!(harness.manager.sweep_upgrade_copies().await.unwrap(), 0);

    let now = harness.clock.now();
    let old = copy(
        "0199c1f2-0000-7000-8000-000000000001",
        Some(now - SignedDuration::from_hours(8 * 24)),
    );
    let young = copy(
        "0199c1f2-0000-7000-8000-000000000002",
        Some(now - SignedDuration::from_hours(6 * 24)),
    );
    // A copy without a note, and one that was never finished, are as old
    // as their last change: today, by the wall clock.
    let unnoted = copy("0199c1f2-0000-7000-8000-000000000003", None);
    let partial = copy("0199c1f2-0000-7000-8000-000000000004.partial", None);
    std::fs::write(copies.join("stray.txt"), b"not a copy").unwrap();

    assert_eq!(harness.manager.sweep_upgrade_copies().await.unwrap(), 1);
    assert!(!old.exists());
    assert!(young.exists() && unnoted.exists() && partial.exists());

    // A week and more after their last change, by the manager's clock.
    harness
        .clock
        .set(Timestamp::now() + SignedDuration::from_hours(8 * 24));
    assert_eq!(harness.manager.sweep_upgrade_copies().await.unwrap(), 3);
    assert!(!young.exists() && !unnoted.exists() && !partial.exists());
    assert!(copies.join("stray.txt").exists());
    // The manager's sweep does it as well.
    copy(
        "0199c1f2-0000-7000-8000-000000000005",
        Some(harness.clock.now() - SignedDuration::from_hours(30 * 24)),
    );
    assert_eq!(harness.manager.sweep().await.upgrade_copies_deleted, 1);
}

/// The sidecar's answer when its first load of the probe failed and the
/// second arrived (F95): the page is `ok` with two
/// attempts, judged by what the second load showed.
fn answer_after_a_second_load(passed: bool) -> Value {
    let mut answer = selftest_answer(passed);
    answer["pages"] = json!([{
        "id": "probe",
        "url": "https://fixture.kage.test/probe/",
        "kind": "probe",
        "status": "ok",
        "http_status": 200,
        "duration_ms": 52_000,
        "attempts": 2,
        "text": null,
        "screenshot": null,
    }]);
    answer
}

#[tokio::test]
async fn a_page_loaded_on_the_second_attempt_is_judged_as_if_it_had_loaded_first() {
    // F95: the first nightly live run (2026-10-30) lost a verdict on a page
    // whose first navigation timed out; the sidecar now loads such a page
    // once more and the run is judged by that load.
    let harness = Harness::start_with(|config| {
        config.personas.mix = only(Engine::Firefox, ClaimedOs::Windows);
        config.selftest.browser.pages = probe_page();
    })
    .await;
    let (_, persona) = harness.persona("AT").await;
    let runs = || async {
        harness
            .store()
            .selftest_runs()
            .recent(persona.id, 50)
            .await
            .unwrap()
    };

    // The page arrived on the second load and showed nothing wrong: the
    // run passes as any other, and the stored run says how many loads the
    // page took.
    harness
        .firefox
        .with(|state| state.selftest = answer_after_a_second_load(true));
    let run = harness
        .manager
        .selftest_browser(persona.id, pages(&harness.config.selftest.browser, false))
        .await
        .unwrap();
    assert_eq!(run.verdict, Verdict::Passed);
    assert_eq!(run.persona.state, PersonaState::Active);
    assert_eq!(run.report.pages[0].attempts, 2);
    let stored = runs().await;
    assert_eq!(stored.len(), 1);
    assert!(stored[0].passed);
    assert_eq!(stored[0].findings["verdict"], json!("passed"));
    assert_eq!(stored[0].findings["complete"], json!(true));
    assert_eq!(stored[0].findings["pages"][0]["attempts"], json!(2));
    assert_eq!(
        harness
            .count_events(&persona, "persona_selftest_passed")
            .await,
        1
    );
    // The sidecar was asked once: the second load is the sidecar's, through
    // the same context, the same proxy and the same persona.
    let (opened, tested) = harness
        .firefox
        .with(|state| (state.opened.len(), state.selftested.len()));
    assert_eq!((opened, tested), (1, 1));

    // The page arrived on the second load and showed an automation flag: a
    // failure like any other, which cools the persona; the alert names the
    // page that was loaded twice.
    harness
        .firefox
        .with(|state| state.selftest = answer_after_a_second_load(false));
    let failed = harness
        .manager
        .selftest_browser(persona.id, pages(&harness.config.selftest.browser, false))
        .await
        .unwrap();
    assert_eq!(failed.verdict, Verdict::Failed);
    assert_eq!(failed.persona.state, PersonaState::Cooling);
    assert_eq!(
        failed.persona.cooling_reason,
        Some(CoolingReason::SelftestFailed)
    );
    let alerts: Vec<_> = harness
        .alerts
        .alerts()
        .into_iter()
        .filter(|alert| alert.kind == AlertKind::BrowserSelftestFailed)
        .collect();
    assert_eq!(alerts.len(), 1);
    assert_eq!(alerts[0].details["retried"], json!(["probe"]));
    assert_eq!(
        alerts[0].details["failed"],
        json!(["probe/navigator.webdriver"])
    );
}

#[tokio::test]
async fn a_page_that_did_not_arrive_twice_is_unreachable_and_no_verdict() {
    let harness = Harness::start_with(|config| {
        config.personas.mix = only(Engine::Firefox, ClaimedOs::Windows);
        config.selftest.browser.pages = probe_page();
    })
    .await;
    let (_, persona) = harness.persona("AT").await;

    // Both loads failed: the page is unreachable exactly as before, with
    // the count of the loads, and nothing is known of the persona.
    let mut outage = selftest_answer(true);
    outage["complete"] = json!(false);
    outage["findings"] = json!([{
        "page": "probe",
        "check": "page",
        "status": "unknown",
        "hard": false,
        "weight": 1,
        "observed": "page.goto: Timeout 45000ms exceeded.",
        "expected": null,
    }]);
    outage["pages"] = json!([{
        "id": "probe",
        "url": "https://fixture.kage.test/probe/",
        "kind": "probe",
        "status": "unreachable",
        "http_status": null,
        "duration_ms": 95_000,
        "attempts": 2,
        "text": null,
        "screenshot": null,
    }]);
    harness.firefox.with(|state| state.selftest = outage);
    let run = harness
        .manager
        .selftest_browser(persona.id, pages(&harness.config.selftest.browser, false))
        .await
        .unwrap();
    assert_eq!(run.verdict, Verdict::Inconclusive);
    assert_eq!(run.persona.state, PersonaState::Active);
    assert_eq!(run.persona.cooling_reason, None);
    assert_eq!(run.report.pages[0].attempts, 2);
    let stored = harness
        .store()
        .selftest_runs()
        .recent(persona.id, 50)
        .await
        .unwrap();
    assert_eq!(stored.len(), 1);
    assert!(!stored[0].passed);
    assert_eq!(stored[0].findings["verdict"], json!("inconclusive"));
    assert_eq!(
        stored[0].findings["pages"][0]["status"],
        json!("unreachable")
    );
    assert_eq!(stored[0].findings["pages"][0]["attempts"], json!(2));
    assert_eq!(
        harness
            .count_events(&persona, "persona_selftest_inconclusive")
            .await,
        1
    );
    assert_eq!(
        harness
            .alerts
            .alerts()
            .into_iter()
            .filter(|alert| alert.kind == AlertKind::BrowserSelftestFailed)
            .count(),
        0
    );
}
