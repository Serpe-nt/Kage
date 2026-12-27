//! The one owner of persona contexts and the gate above the manager's own
//! browser work (follow-up F27), against a real Postgres and mock
//! sidecars.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::too_many_lines)]

mod common;

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use common::{Harness, Log};
use jiff::SignedDuration;
use kage_browser::contract::{ConsentOptions, ConsentSetting};
use kage_browser::{BrowserError, Navigation};
use kage_core::config::{
    DelayRange, GapConfig, SelftestPageConfig, SelftestPageKind, VisitRange, WarmupSite,
};
use kage_core::domain::{
    ClaimedOs, CoolingReason, Engine, Persona, PersonaState, ProxyEndpoint, SessionId,
};
use kage_core::duration::HumanDuration;
use kage_core::ids::PersonaId;
use kage_core::outcome::Outcome;
use kage_core::persona::mix::MixEntry;
use kage_core::persona::place;
use kage_persona::contexts::Contexts;
use kage_persona::manager::{PersonaManager, PersonaParts, REASON_OPERATOR};
use kage_persona::selftest::{Verdict, pages};
use kage_persona::sidecar::Sidecars;
use kage_persona::{BrowserGate, Held, Judged, Permit, PersonaError, Purpose, Via};
use kage_proxy::Clock;
use serde_json::json;

fn chromium_only(config: &mut kage_core::config::Config) {
    config.personas.mix = vec![MixEntry {
        engine: Engine::Chromium,
        os: ClaimedOs::Linux,
        weight: 1,
    }];
}

async fn endpoint(harness: &Harness, persona: &Persona) -> ProxyEndpoint {
    harness
        .manager
        .egress(persona, Via::Browser)
        .await
        .unwrap()
        .1
}

fn closed(harness: &Harness) -> Vec<String> {
    harness.chromium.with(|sidecar| sidecar.closed.clone())
}

#[tokio::test]
async fn a_personas_context_is_held_by_one_piece_of_work_at_a_time() {
    let harness = Harness::start_with(chromium_only).await;
    let (_, persona) = harness.persona("DE").await;
    let contexts = harness.manager.contexts();
    let endpoint = endpoint(&harness, &persona).await;

    let lease = contexts.acquire(&persona, &endpoint).await.unwrap();

    assert!(!lease.reused());
    assert_eq!(lease.engine(), Engine::Chromium);
    assert_eq!(contexts.open(), [persona.id]);
    assert_eq!(contexts.open_on(Engine::Chromium), 1);
    assert_eq!(contexts.open_on(Engine::Firefox), 0);
    // Nobody else gets it meanwhile, and nobody closes it under its
    // holder.
    let second = tokio::time::timeout(
        Duration::from_millis(200),
        contexts.acquire(&persona, &endpoint),
    )
    .await;
    assert!(second.is_err());
    assert_eq!(contexts.close_all().await, 0);

    // Given back, it stays open: the next piece of work finds the
    // persona's session as it was.
    let context = lease.context();
    lease.keep(true);
    let again = contexts.acquire(&persona, &endpoint).await.unwrap();
    assert!(again.reused());
    assert_eq!(again.context(), context);
    assert_eq!(closed(&harness).len(), 0);

    // Closed by its holder, it is gone.
    again.close().await;
    assert_eq!(closed(&harness), [context.to_string()]);
    assert_eq!(contexts.open(), []);

    // A lease that is only dropped leaves the window open and free.
    let dropped = contexts.acquire(&persona, &endpoint).await.unwrap();
    let reopened = dropped.context();
    assert_ne!(reopened, context);
    drop(dropped);
    let next = contexts.acquire(&persona, &endpoint).await.unwrap();
    assert!(next.reused());
    assert_eq!(next.context(), reopened);
    next.keep(false);

    // A persona that leaves has its window closed, once.
    for _ in 0..2 {
        let gone = harness.manager.retire(persona.id, REASON_OPERATOR).await;
        assert!(!gone.unwrap().is_live());
        assert_eq!(closed(&harness).len(), 2);
    }
}

/// Waits until no browser is open.
async fn all_closed(contexts: &Contexts) {
    let closed = async {
        while !contexts.open().is_empty() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    let waited = tokio::time::timeout(Duration::from_secs(20), closed).await;
    assert!(waited.is_ok(), "still open: {:?}", contexts.open());
}

/// F649: the browser of a persona that was retired during a page stayed
/// open, with that page running, until it had been idle for five minutes.
#[tokio::test]
async fn a_persona_retired_during_its_page_has_its_browser_closed_once_the_page_is_over() {
    let harness = Harness::start_with(chromium_only).await;
    let (_, persona) = harness.persona("DE").await;
    let contexts = harness.manager.contexts();
    let endpoint = endpoint(&harness, &persona).await;
    let lease = contexts.acquire(&persona, &endpoint).await.unwrap();
    let context = lease.context().to_string();

    harness
        .manager
        .retire(persona.id, REASON_OPERATOR)
        .await
        .unwrap();

    // The page under way is not cut.
    assert_eq!(contexts.open(), [persona.id]);
    assert_eq!(closed(&harness), Vec::<String>::new());
    // It ends in the middle of a visit, and an operation that was cut off
    // runs in the browser for a moment longer.
    harness.chromium.with(|sidecar| sidecar.busy_closes = 1);
    lease.keep(true);
    all_closed(contexts).await;
    assert_eq!(closed(&harness), [context]);
    assert_eq!(harness.chromium.with(|sidecar| sidecar.busy_closes), 0);

    // Work that was given the persona before opens none again.
    assert!(contexts.hold(persona.id).await.is_none());
    let late = contexts.acquire(&persona, &endpoint).await;
    assert!(matches!(late, Err(PersonaError::Retired(id)) if id == persona.id));
    let late = harness.manager.egress(&persona, Via::Http).await;
    assert!(matches!(late, Err(PersonaError::Retired(id)) if id == persona.id));
    assert_eq!(harness.chromium.with(|sidecar| sidecar.opened.len()), 1);

    // An attempt that gave its page up closes the browser itself: it does
    // not wait for what still runs there.
    let (_, persona) = harness.persona("DE").await;
    let endpoint = self::endpoint(&harness, &persona).await;
    let lease = contexts.acquire(&persona, &endpoint).await.unwrap();
    let context = lease.context().to_string();
    let gone = harness.manager.retire(persona.id, REASON_OPERATOR).await;
    gone.unwrap();
    harness.chromium.with(|sidecar| sidecar.busy_closes = 1);
    lease.close().await;
    assert_eq!(contexts.open(), [persona.id]);
    all_closed(contexts).await;
    assert_eq!(closed(&harness).last(), Some(&context));
}

/// F649: a new persona was sent through its proxy while the browser of the
/// one before still had its page open there.
#[tokio::test]
async fn a_new_persona_waits_until_the_browser_before_it_is_closed() {
    let harness = Harness::start_with(chromium_only).await;
    let (_, old) = harness.persona("DE").await;
    let contexts = harness.manager.contexts();
    let old_endpoint = endpoint(&harness, &old).await;
    let page = contexts.acquire(&old, &old_endpoint).await.unwrap();
    let context = page.context().to_string();

    harness.clock.advance(SignedDuration::from_secs(1));
    let new = harness.manager.regenerate(old.id).await.unwrap();

    // By either way it has: both wait for the page.
    let sent: Vec<_> = [Via::Http, Via::Browser]
        .into_iter()
        .map(|via| {
            let (manager, new) = (Arc::clone(&harness.manager), new.clone());
            tokio::spawn(async move { manager.egress(&new, via).await.map(|_| ()) })
        })
        .collect();
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(sent.iter().all(|sent| !sent.is_finished()));
    assert_eq!(closed(&harness), Vec::<String>::new());

    page.keep(false);
    for sent in sent {
        let sent = tokio::time::timeout(Duration::from_secs(20), sent).await;
        sent.unwrap().unwrap().unwrap();
        assert_eq!(contexts.open(), []);
    }
    assert_eq!(closed(&harness), [context]);
}

/// F649: a browser its sidecar never gives back keeps the address silent for
/// a while and not for good. The page may take one second here, a call of the
/// sidecar five.
#[tokio::test]
async fn a_new_persona_does_not_wait_for_good() {
    let harness = Harness::start_with(|config| {
        chromium_only(config);
        config.browser.timeout = HumanDuration::from_secs(1);
        config.sidecar.timeout = HumanDuration::from_secs(5);
    })
    .await;
    let (_, old) = harness.persona("DE").await;
    let contexts = harness.manager.contexts();
    let old_endpoint = endpoint(&harness, &old).await;
    let page = contexts.acquire(&old, &old_endpoint).await.unwrap();
    harness.manager.own_browser(old.id);
    harness.clock.advance(SignedDuration::from_secs(1));
    let new = harness.manager.regenerate(old.id).await.unwrap();
    let sent = async || harness.manager.egress(&new, Via::Http).await.map(|_| ());
    let waited_in_vain = |sent: &Result<(), PersonaError>| matches!(sent, Err(PersonaError::Held { persona, held: Held::PersonaBusy }) if *persona == new.id);

    // One request waits no longer than a page may take.
    assert!(waited_in_vain(&sent().await));

    assert!(harness.egress.owns(old.id));

    // The page is over for Kage, and the browser is busy for ever.
    harness
        .chromium
        .with(|sidecar| sidecar.busy_closes = usize::MAX);
    page.keep(false);
    assert!(waited_in_vain(&sent().await));
    let free = async {
        while let Err(error) = sent().await {
            assert!(waited_in_vain(&Err(error)));
        }
    };
    let free = tokio::time::timeout(Duration::from_secs(60), free).await;
    assert!(free.is_ok());
    assert_eq!(contexts.open(), []);
    assert_eq!(closed(&harness), Vec::<String>::new());
    // The browser runs on in its sidecar. Nothing it sends is relayed beside
    // the new persona (F674).
    assert!(!harness.egress.owns(old.id));
}

/// F674: a request of the http path that is under way as the old persona holds
/// the next one back as an open browser does, and is held against nobody.
#[tokio::test]
async fn a_new_persona_waits_until_the_http_path_is_done_with_the_one_before() {
    let harness = Harness::start_with(|config| {
        chromium_only(config);
        config.browser.timeout = HumanDuration::from_secs(1);
    })
    .await;
    let (_, old) = harness.persona("DE").await;
    let contexts = harness.manager.contexts();
    harness.manager.egress(&old, Via::Http).await.unwrap();
    let two = [old.id; 2].map(|id| contexts.sends(id).unwrap());

    harness.clock.advance(SignedDuration::from_secs(1));
    let new = harness.manager.regenerate(old.id).await.unwrap();
    for via in [Via::Http, Via::Browser] {
        let early = harness.manager.egress(&new, via).await;
        assert!(
            matches!(&early, Err(PersonaError::Held { persona, held: Held::PersonaBusy }) if *persona == new.id),
            "{via:?}"
        );
    }
    // The old one asks nothing new.
    let late = contexts.sends(old.id);
    assert!(matches!(late, Err(PersonaError::Retired(id)) if id == old.id));

    // One of the two is over, and then the other.
    let [first, second] = two;
    drop(first);
    assert!(harness.manager.egress(&new, Via::Http).await.is_err());
    drop(second);
    harness.manager.egress(&new, Via::Http).await.unwrap();
}

/// F674: a browser that was busy as it was to be closed is forgotten, and may
/// run on. It is not relayed beside the next persona either, whichever process
/// retired its own.
#[tokio::test]
async fn a_browser_forgotten_before_its_persona_went_is_relayed_no_more() {
    let harness = Harness::start_with(chromium_only).await;
    let contexts = harness.manager.contexts();
    let command = another_process(&harness);
    for here in [true, false] {
        let (_, old) = harness.persona("DE").await;
        let old_endpoint = endpoint(&harness, &old).await;
        let lease = contexts.acquire(&old, &old_endpoint).await.unwrap();
        harness.manager.own_browser(old.id);
        harness.chromium.with(|sidecar| sidecar.busy_closes = 1);
        lease.close().await;
        assert_eq!(contexts.open(), []);
        assert!(harness.egress.owns(old.id));

        harness.clock.advance(SignedDuration::from_secs(1));
        let retiring: &PersonaManager = if here { &harness.manager } else { &command };
        let new = retiring.regenerate(old.id).await.unwrap();
        // Another process says nothing: the next persona's first request does.
        assert_eq!(harness.egress.owns(old.id), !here);
        harness.manager.egress(&new, Via::Http).await.unwrap();
        assert!(!harness.egress.owns(old.id), "here: {here}");
    }
}

/// A manager as another process has it: over the same store, and the server's
/// is told of nothing it does.
fn another_process(harness: &Harness) -> PersonaManager {
    PersonaManager::new(PersonaParts {
        store: harness.store().clone(),
        pool: harness.pool.clone(),
        sidecars: Sidecars::from_config(&harness.config).unwrap(),
        http: harness.http.clone(),
        alerts: harness.alerts.clone(),
        config: harness.config.clone(),
        echo_trust_anchor: None,
    })
    .unwrap()
}

/// F674: whoever starts something new asks the store whether the persona is
/// there still. It may have read it long before, as the warm-up reads all of
/// them at once, and the forwarder relays one that an operator let go.
#[tokio::test]
async fn nothing_new_starts_for_a_persona_that_another_process_retired() {
    let harness = Harness::start_with(|config| {
        chromium_only(config);
        config.selftest.browser.pages = vec![SelftestPageConfig {
            id: "probe".to_owned(),
            kind: SelftestPageKind::Probe,
            url: "https://fixture.kage.test/probe/".to_owned(),
        }];
    })
    .await;
    let (_, persona) = harness.persona("DE").await;
    let command = another_process(&harness);
    command.retire(persona.id, REASON_OPERATOR).await.unwrap();
    for via in [Via::Http, Via::Browser] {
        let late = harness.manager.egress(&persona, via).await;
        assert!(
            matches!(late, Err(PersonaError::Retired(id)) if id == persona.id),
            "{via:?}"
        );
    }

    // Between the way out and the browser: as a self-test gets its permit.
    let gate = Arc::new(FakeGate::default());
    *gate.retires.lock().unwrap() = Some(command);
    let as_gate: Arc<dyn BrowserGate> = gate;
    assert!(harness.manager.set_gate(as_gate));
    let (_, persona) = harness.persona("DE").await;
    let own_pages = pages(&harness.config.selftest.browser, false);
    let late = harness
        .manager
        .selftest_browser(persona.id, own_pages)
        .await;
    assert!(matches!(late, Err(PersonaError::Retired(id)) if id == persona.id));
    assert_eq!(harness.chromium.with(|sidecar| sidecar.selftested.len()), 0);
    assert_eq!(harness.manager.contexts().open(), []);
}

/// F649: `kage persona retire` and `regenerate` run in a process of their
/// own, which knows of no browser of the server's.
#[tokio::test]
async fn a_browser_whose_persona_another_process_retired_is_closed() {
    let harness = Harness::start_with(chromium_only).await;
    let (_, first) = harness.persona("DE").await;
    let contexts = harness.manager.contexts();
    let command = another_process(&harness);
    // A session has the first one, and is in the middle of its visit.
    let sessions = harness.manager.sessions();
    let key = harness.api_key("shop").await;
    let session = SessionId::new("basket").unwrap();
    let pinned = sessions
        .open(key, Some(session.clone()), |persona| persona.id == first.id)
        .await
        .unwrap();
    assert_eq!(pinned.persona.id, first.id);
    let first_endpoint = endpoint(&harness, &first).await;
    let lease = contexts.acquire(&first, &first_endpoint).await.unwrap();
    let mut expected = vec![lease.context().to_string()];
    lease.keep(true);

    // Replaced: its browser goes before the new one is sent anywhere, and
    // the session, which could be used for minutes yet, holds nothing back.
    harness.clock.advance(SignedDuration::from_secs(1));
    let second = command.regenerate(first.id).await.unwrap();
    assert_eq!(contexts.open(), [first.id]);
    let second_endpoint = endpoint(&harness, &second).await;
    assert_eq!(closed(&harness), expected);
    assert_eq!(contexts.open(), []);
    assert_eq!(sessions.resolve(key, &session).await.unwrap(), None);
    // The server may have given work to the first one just before, the
    // session's next page as well: it opens no browser again.
    let late = harness.manager.egress(&first, Via::Browser).await;
    assert!(matches!(late, Err(PersonaError::Retired(id)) if id == first.id));
    let late = contexts.acquire(&first, &first_endpoint).await;
    assert!(matches!(late, Err(PersonaError::Retired(id)) if id == first.id));

    // Retired, with nobody after it yet: the server's next sweep closes it,
    // and no other's. This process was never told: the store says so.
    let (_, other) = harness.persona("DE").await;
    let other_endpoint = endpoint(&harness, &other).await;
    let lease = contexts.acquire(&other, &other_endpoint).await.unwrap();
    lease.keep(true);
    let lease = contexts.acquire(&second, &second_endpoint).await.unwrap();
    expected.push(lease.context().to_string());
    lease.keep(true);
    command.retire(second.id, REASON_OPERATOR).await.unwrap();
    harness.manager.reconcile().await.unwrap();
    assert_eq!(closed(&harness), expected);
    assert_eq!(contexts.open(), [other.id]);

    // A server that started since and took up the browser it found closes it
    // the same way.
    let restarted = another_process(&harness);
    let (_, other_endpoint) = restarted.egress(&other, Via::Browser).await.unwrap();
    let taken = restarted.contexts().acquire(&other, &other_endpoint).await;
    let lease = taken.unwrap();
    assert!(lease.reused());
    expected.push(lease.context().to_string());
    lease.keep(true);
    command.retire(other.id, REASON_OPERATOR).await.unwrap();
    restarted.reconcile().await.unwrap();
    assert_eq!(closed(&harness), expected);
    assert_eq!(restarted.contexts().open(), []);
}

#[tokio::test]
async fn a_full_engine_makes_room_by_closing_the_least_recently_used_context_not_in_a_visit() {
    let harness = Harness::start_with(|config| {
        chromium_only(config);
        config.scheduler.max_contexts_per_engine = 2;
    })
    .await;
    let contexts = harness.manager.contexts();
    let mut personas = Vec::new();
    for _ in 0..3 {
        let (_, persona) = harness.persona("DE").await;
        let endpoint = endpoint(&harness, &persona).await;
        personas.push((persona, endpoint));
    }
    let lease = |index: usize| {
        let (persona, endpoint) = &personas[index];
        contexts.acquire(persona, endpoint)
    };

    // The first is done with its visit; the second is in the middle of
    // one.
    let first = lease(0).await.unwrap();
    let first_context = first.context().to_string();
    first.keep(false);
    harness.clock.advance(SignedDuration::from_mins(1));
    let second = lease(1).await.unwrap();
    let second_context = second.context().to_string();
    second.keep(true);
    harness.clock.advance(SignedDuration::from_mins(1));

    // The third needs a slot: the first one's window goes.
    let third = lease(2).await.unwrap();
    let third_context = third.context().to_string();
    assert_eq!(closed(&harness), std::slice::from_ref(&first_context));
    assert_eq!(contexts.open_on(Engine::Chromium), 2);
    third.keep(false);
    harness.clock.advance(SignedDuration::from_mins(1));

    // The first comes back: the third goes although the second was used
    // longer ago, because the second is in the middle of a visit.
    let first = lease(0).await.unwrap();
    assert!(!first.reused());
    assert_eq!(closed(&harness), [first_context, third_context]);
    first.keep(true);
    harness.clock.advance(SignedDuration::from_mins(1));

    // When everyone is visiting, the one used longest ago goes.
    let third = lease(2).await.unwrap();
    assert_eq!(closed(&harness).last(), Some(&second_context));
    assert_eq!(contexts.open(), {
        let mut open = vec![personas[0].0.id, personas[2].0.id];
        open.sort_unstable();
        open
    });
    third.keep(false);
}

#[tokio::test]
async fn when_every_context_of_the_engine_is_held_a_lease_waits_for_one() {
    let harness = Harness::start_with(|config| {
        chromium_only(config);
        config.scheduler.max_contexts_per_engine = 1;
    })
    .await;
    let contexts = Arc::clone(harness.manager.contexts());
    let (_, first) = harness.persona("DE").await;
    let (_, second) = harness.persona("DE").await;
    let first_endpoint = endpoint(&harness, &first).await;
    let second_endpoint = endpoint(&harness, &second).await;
    let held = contexts.acquire(&first, &first_endpoint).await.unwrap();
    let held_context = held.context().to_string();

    let waiting = tokio::spawn({
        let contexts = Arc::clone(&contexts);
        let second = second.clone();
        async move {
            let lease = contexts.acquire(&second, &second_endpoint).await.unwrap();
            let context = lease.context();
            lease.keep(false);
            context
        }
    });
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(!waiting.is_finished());
    assert_eq!(harness.chromium.with(|sidecar| sidecar.opened.len()), 1);

    held.keep(false);

    let context = waiting.await.unwrap();
    assert_eq!(closed(&harness), [held_context]);
    assert_eq!(contexts.open(), [second.id]);
    assert_ne!(context.to_string(), closed(&harness)[0]);
}

/// F525: the sidecar counts a browser from the moment it is asked for one,
/// and Kage did once it was open. Of two that started at once on a full
/// engine, one found the place the other had made and was refused.
#[tokio::test]
async fn two_browsers_that_start_at_once_on_a_full_engine_each_make_their_own_room() {
    let harness = Harness::start_with(|config| {
        chromium_only(config);
        config.scheduler.max_contexts_per_engine = 2;
    })
    .await;
    harness.chromium.with(|sidecar| {
        sidecar.capacity = 2;
        sidecar.opens_after = Duration::from_millis(300);
    });
    let contexts = harness.manager.contexts();
    let mut personas = Vec::new();
    for _ in 0..5 {
        let (_, persona) = harness.persona("DE").await;
        let endpoint = endpoint(&harness, &persona).await;
        personas.push((persona, endpoint));
    }
    let lease = |index: usize| {
        let (persona, endpoint) = &personas[index];
        contexts.acquire(persona, endpoint)
    };
    // Every place is kept by a persona that does nothing.
    lease(0).await.unwrap().keep(false);
    lease(1).await.unwrap().keep(false);

    let (third, fourth) = tokio::join!(lease(2), lease(3));
    let (third, fourth) = (third.unwrap(), fourth.unwrap());

    // Both may have asked for the first one's window to be closed.
    let mut both = vec![personas[2].0.id, personas[3].0.id];
    both.sort_unstable();
    assert_eq!(contexts.open(), both);
    third.keep(false);
    fourth.keep(false);

    // One that is refused gives its place back.
    harness.chromium.with(|sidecar| sidecar.capacity = 0);
    lease(4).await.unwrap_err();
    harness.chromium.with(|sidecar| sidecar.capacity = 2);
    let last = tokio::time::timeout(Duration::from_secs(10), lease(4)).await;
    last.unwrap().unwrap().keep(false);
}

/// F524: whoever wanted a browser may be cut off while it starts, as a
/// cancelled job is, or while it closes. The sidecar goes on, and Kage
/// forgot what it had opened, so nobody else had room beside it.
#[tokio::test]
async fn a_browser_that_starts_or_closes_for_nobody_any_more_is_still_kages() {
    let harness = Harness::start_with(|config| {
        chromium_only(config);
        config.scheduler.max_contexts_per_engine = 1;
    })
    .await;
    harness.chromium.with(|sidecar| {
        sidecar.capacity = 1;
        sidecar.opens_after = Duration::from_secs(1);
        sidecar.closes_after = Duration::from_secs(1);
    });
    let contexts = harness.manager.contexts();
    let (_, first) = harness.persona("DE").await;
    let (_, second) = harness.persona("DE").await;
    let first_endpoint = endpoint(&harness, &first).await;
    let second_endpoint = endpoint(&harness, &second).await;
    let soon = Duration::from_millis(500);
    let patience = Duration::from_secs(10);

    // Cut off while its browser starts: another persona waits for it and
    // has the room.
    let cut = tokio::time::timeout(soon, contexts.acquire(&first, &first_endpoint)).await;
    assert!(cut.is_err());
    assert_eq!(harness.chromium.with(|sidecar| sidecar.contexts.len()), 1);
    let lease = tokio::time::timeout(patience, contexts.acquire(&second, &second_endpoint))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(contexts.open(), [second.id]);
    assert_eq!(closed(&harness).len(), 1);

    // Cut off while it closes: the same.
    let context = lease.context().to_string();
    assert!(tokio::time::timeout(soon, lease.close()).await.is_err());
    let lease = tokio::time::timeout(patience, contexts.acquire(&first, &first_endpoint))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(contexts.open(), [first.id]);
    assert_eq!(closed(&harness).last(), Some(&context));
    lease.keep(false);

    // The persona itself finds the browser that started without it.
    contexts.close_all().await;
    let cut = tokio::time::timeout(soon, contexts.acquire(&first, &first_endpoint)).await;
    assert!(cut.is_err());
    let lease = tokio::time::timeout(patience, contexts.acquire(&first, &first_endpoint))
        .await
        .unwrap()
        .unwrap();
    assert!(lease.reused());
    lease.keep(false);
}

/// #76's review: while Kage waits for what a cut attempt left running on a
/// context, it holds the context, so that no other persona's room and no
/// idle close takes it. The sidecar would
/// refuse to close it, busy, and Kage would forget a context that still
/// fills the sidecar; the next open of another persona then failed
/// `context_limit`.
#[tokio::test]
async fn a_context_held_for_its_wait_is_nobodys_victim() {
    let harness = Harness::start_with(|config| {
        chromium_only(config);
        config.scheduler.max_contexts_per_engine = 1;
    })
    .await;
    let contexts = Arc::clone(harness.manager.contexts());
    let (_, first) = harness.persona("DE").await;
    let (_, second) = harness.persona("DE").await;
    let first_endpoint = endpoint(&harness, &first).await;
    let second_endpoint = endpoint(&harness, &second).await;
    assert!(contexts.hold(first.id).await.is_none());
    contexts
        .acquire(&first, &first_endpoint)
        .await
        .unwrap()
        .keep(false);

    let held = contexts.hold(first.id).await.unwrap();
    assert!(held.reused());
    assert_eq!(contexts.close_all().await, 0);
    let waiting = tokio::spawn({
        let contexts = Arc::clone(&contexts);
        async move {
            contexts
                .acquire(&second, &second_endpoint)
                .await
                .unwrap()
                .keep(false);
        }
    });
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(!waiting.is_finished());
    assert_eq!(closed(&harness), Vec::<String>::new());

    // Given back, it makes room as any other.
    let context = held.context().to_string();
    held.keep(false);
    waiting.await.unwrap();
    assert_eq!(closed(&harness), [context]);
}

#[tokio::test]
async fn idle_contexts_are_closed_and_held_ones_never() {
    let harness = Harness::start_with(chromium_only).await;
    let contexts = harness.manager.contexts();
    let (_, idle) = harness.persona("DE").await;
    let (_, busy) = harness.persona("DE").await;
    let idle_endpoint = endpoint(&harness, &idle).await;
    let busy_endpoint = endpoint(&harness, &busy).await;
    let started = harness.clock.now();
    contexts
        .acquire(&idle, &idle_endpoint)
        .await
        .unwrap()
        .keep(true);
    let held = contexts.acquire(&busy, &busy_endpoint).await.unwrap();

    // Not idle for long enough yet.
    assert_eq!(
        contexts
            .close_idle(started - SignedDuration::from_secs(1))
            .await,
        0
    );
    harness.clock.advance(SignedDuration::from_mins(6));

    // Five minutes without a page: the one nobody holds is closed,
    // visiting or not.
    let limit = harness.clock.now() - SignedDuration::from_mins(5);
    assert_eq!(contexts.close_idle(limit).await, 1);
    assert_eq!(contexts.open(), [busy.id]);

    // Given back now, it is fresh; at shutdown everything goes.
    held.keep(false);
    assert_eq!(contexts.close_idle(limit).await, 0);
    assert_eq!(contexts.close_all().await, 1);
    assert_eq!(contexts.open(), []);
    assert_eq!(closed(&harness).len(), 2);
}

/// A server that stops leaves no browser behind: one whose cut page still
/// runs, one that is held and one that is only starting are closed too.
#[tokio::test]
async fn a_server_that_stops_ends_every_browser() {
    let harness = Harness::start_with(chromium_only).await;
    let contexts = Arc::clone(harness.manager.contexts());
    let (_, cut) = harness.persona("DE").await;
    let (_, held) = harness.persona("DE").await;
    let (_, starting) = harness.persona("DE").await;
    let cut_endpoint = endpoint(&harness, &cut).await;
    let held_endpoint = endpoint(&harness, &held).await;
    let starting_endpoint = endpoint(&harness, &starting).await;
    let runs = contexts.acquire(&cut, &cut_endpoint).await.unwrap();
    let mut wanted = vec![runs.context().to_string()];
    runs.keep(false);
    let lease = contexts.acquire(&held, &held_endpoint).await.unwrap();
    wanted.push(lease.context().to_string());

    harness.chromium.with(|sidecar| {
        sidecar.busy_closes = usize::MAX;
        sidecar.opens_after = Duration::from_secs(2);
    });
    let soon = Duration::from_millis(300);
    let begins = tokio::time::timeout(soon, contexts.acquire(&starting, &starting_endpoint)).await;
    assert!(begins.is_err());

    let patience = Duration::from_secs(10);
    let ended = tokio::time::timeout(patience, contexts.end_all(patience)).await;
    assert_eq!(ended.unwrap(), 3);
    assert_eq!(contexts.open(), []);
    let mut gone = closed(&harness);
    assert_eq!(gone.len(), 3);
    assert_eq!(harness.chromium.with(|sidecar| sidecar.contexts.len()), 0);
    gone.truncate(2);
    gone.sort();
    wanted.sort();
    assert_eq!(gone, wanted);
    assert_eq!(contexts.end_all(patience).await, 0);
}

/// The close of a browser gives its room to whoever waits for one: at a stop
/// it opens none in it, and neither does anybody who asks later.
#[tokio::test]
async fn a_server_that_stops_opens_no_browser_any_more() {
    let harness = Harness::start_with(|config| {
        chromium_only(config);
        config.scheduler.max_contexts_per_engine = 1;
    })
    .await;
    let contexts = Arc::clone(harness.manager.contexts());
    let (_, first) = harness.persona("DE").await;
    let (_, second) = harness.persona("DE").await;
    let first_endpoint = endpoint(&harness, &first).await;
    let second_endpoint = endpoint(&harness, &second).await;
    let patience = Duration::from_secs(10);
    let taken = tokio::time::timeout(patience, contexts.acquire(&first, &first_endpoint)).await;
    let held = taken.unwrap().unwrap();
    let waiting = tokio::spawn({
        let contexts = Arc::clone(&contexts);
        async move { contexts.acquire(&second, &second_endpoint).await.map(drop) }
    });
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(!waiting.is_finished());

    assert_eq!(contexts.end_all(patience).await, 1);
    let refused = |outcome: Result<(), PersonaError>| {
        matches!(
            outcome,
            Err(PersonaError::Held {
                held: Held::Stopped("shutting_down"),
                ..
            })
        )
    };
    let waited = tokio::time::timeout(patience, waiting).await.unwrap();
    assert!(refused(waited.unwrap()));
    // Whoever asks for a persona waits first for the one who holds it.
    drop(held);
    let later = tokio::time::timeout(patience, contexts.acquire(&first, &first_endpoint)).await;
    assert!(refused(later.unwrap().map(drop)));
    assert_eq!(contexts.open(), []);
    assert_eq!(harness.chromium.with(|sidecar| sidecar.contexts.len()), 0);
    assert_eq!(closed(&harness).len(), 1);
}

/// A sidecar that hangs holds a stop no longer than the stop may take, be it
/// at a start or at a close.
#[tokio::test]
async fn a_server_that_stops_waits_for_no_sidecar_that_hangs() {
    let hangs = Duration::from_secs(60);
    let within = Duration::from_secs(1);
    let patience = Duration::from_secs(10);
    for at_start in [true, false] {
        let harness = Harness::start_with(chromium_only).await;
        let contexts = Arc::clone(harness.manager.contexts());
        let (_, persona) = harness.persona("DE").await;
        let endpoint = endpoint(&harness, &persona).await;
        harness.chromium.with(|sidecar| {
            if at_start {
                sidecar.opens_after = hangs;
            } else {
                sidecar.closes_after = hangs;
            }
        });
        let soon = Duration::from_secs(3);
        let opened = tokio::time::timeout(soon, contexts.acquire(&persona, &endpoint)).await;
        assert_eq!(opened.is_err(), at_start);
        drop(opened);
        let ended = tokio::time::timeout(patience, contexts.end_all(within)).await;
        assert_eq!(ended.unwrap(), 0, "at a start: {at_start}");
    }
}

/// F682: the browser of a persona whose self-test failed reads nothing until
/// one passes. It stayed open for the idle limit.
#[tokio::test]
async fn a_failed_self_test_closes_the_idle_browser() {
    let harness = Harness::start_with(|config| {
        chromium_only(config);
        config.selftest.browser.pages = vec![SelftestPageConfig {
            id: "probe".to_owned(),
            kind: SelftestPageKind::Probe,
            url: "https://fixture.kage.test/probe/".to_owned(),
        }];
    })
    .await;
    let contexts = harness.manager.contexts();
    let (_, persona) = harness.persona("DE").await;
    let (_, other) = harness.persona("DE").await;
    let mut open = Vec::new();
    for persona in [&persona, &other] {
        let endpoint = endpoint(&harness, persona).await;
        let lease = contexts.acquire(persona, &endpoint).await.unwrap();
        open.push(lease.context().to_string());
        lease.keep(true);
    }

    // One that passes leaves the browser it found open.
    for passes in [true, false] {
        harness
            .chromium
            .with(|sidecar| sidecar.selftest = common::selftest_answer(passes));
        let own_pages = pages(&harness.config.selftest.browser, false);
        let test = harness.manager.selftest_browser(persona.id, own_pages);
        let cools = test.await.unwrap().persona.state == PersonaState::Cooling;
        assert_eq!(cools, !passes);
        assert_eq!(closed(&harness), open[..usize::from(cools)]);
    }
    assert_eq!(contexts.open(), [other.id]);
}

/// F682: so with one whose address moved to another country: the open browser
/// has the zone and the languages of the old one. A page under way ends first.
#[tokio::test]
async fn a_move_to_another_country_closes_the_browser_when_nobody_uses_it() {
    let harness = Harness::start_with(chromium_only).await;
    let contexts = harness.manager.contexts();
    let (idle_proxy, idle) = harness.persona("DE").await;
    let (busy_proxy, busy) = harness.persona("DE").await;
    let mut leases = Vec::new();
    for persona in [&idle, &busy] {
        let endpoint = endpoint(&harness, persona).await;
        leases.push(contexts.acquire(persona, &endpoint).await.unwrap());
    }
    let reads = leases.pop().unwrap();
    leases.pop().unwrap().keep(true);

    harness.clock.advance(SignedDuration::from_hours(25));
    let now = harness.clock.now();
    for proxy in [&idle_proxy, &busy_proxy] {
        let moved = common::capital("IT", now);
        harness.probe_ok(proxy.id, Some(moved)).await;
    }
    harness.manager.reconcile().await.unwrap();
    for persona in [&idle, &busy] {
        let reason = harness.reload(persona).await.cooling_reason;
        assert_eq!(reason, Some(CoolingReason::GeoChanged));
    }
    assert_eq!(contexts.open(), [busy.id]);

    // The page is over; the next sweep closes its browser.
    reads.keep(true);
    assert_eq!(contexts.open(), [busy.id]);
    harness.manager.reconcile().await.unwrap();
    assert_eq!(contexts.open(), []);
    assert_eq!(closed(&harness).len(), 2);
}

/// F623: idle contexts are closed one after the other, and each close takes
/// its time. One that a request takes before its turn is idle no more; it
/// was closed under the request.
#[tokio::test]
async fn a_context_taken_while_another_idle_one_closes_stays_open() {
    let harness = Harness::start_with(|config| {
        chromium_only(config);
        config.scheduler.max_contexts_per_engine = 3;
    })
    .await;
    let contexts = Arc::clone(harness.manager.contexts());
    let mut personas = Vec::new();
    for _ in 0..3 {
        let (_, persona) = harness.persona("DE").await;
        let endpoint = endpoint(&harness, &persona).await;
        let lease = contexts.acquire(&persona, &endpoint).await.unwrap();
        let context = lease.context().to_string();
        lease.keep(false);
        personas.push((persona, endpoint, context));
    }
    harness.clock.advance(SignedDuration::from_mins(6));
    let limit = harness.clock.now() - SignedDuration::from_mins(5);
    harness
        .chromium
        .with(|sidecar| sidecar.closes_after = Duration::from_secs(2));

    let closing = tokio::spawn({
        let contexts = Arc::clone(&contexts);
        async move { contexts.close_idle(limit).await }
    });
    let patience = Duration::from_secs(10);
    let first = tokio::time::timeout(patience, async {
        loop {
            if let Some(context) = closed(&harness).first() {
                break context.clone();
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    // The first one is closing: of the others a request takes one, and
    // another is done with the last.
    let (gone, others): (Vec<_>, Vec<_>) = personas
        .iter()
        .partition(|(_, _, context)| *context == first);
    let held = contexts.acquire(&others[0].0, &others[0].1).await.unwrap();
    contexts
        .acquire(&others[1].0, &others[1].1)
        .await
        .unwrap()
        .keep(false);
    assert!(!closing.is_finished());
    // Whoever wants the one that is closing waits, and gets a new browser.
    let again = tokio::time::timeout(patience, contexts.acquire(&gone[0].0, &gone[0].1))
        .await
        .unwrap()
        .unwrap();
    assert!(!again.reused());
    again.keep(false);

    assert_eq!(closing.await.unwrap(), 1);
    assert_eq!(closed(&harness), [first]);
    assert_eq!(contexts.open().len(), 3);
    held.keep(false);
}

#[tokio::test]
async fn a_context_open_with_other_parameters_is_closed_and_opened_with_these() {
    let harness = Harness::start_with(chromium_only).await;
    let contexts = harness.manager.contexts();
    let (_, persona) = harness.persona("DE").await;
    let endpoint = endpoint(&harness, &persona).await;
    let lease = contexts.acquire(&persona, &endpoint).await.unwrap();
    let before = lease.context();
    lease.keep(false);

    // The persona's proxy moved since.
    let mut moved = endpoint.clone();
    moved.port = 10_001;
    let lease = contexts.acquire(&persona, &moved).await.unwrap();

    assert!(!lease.reused());
    assert_ne!(lease.context(), before);
    assert_eq!(closed(&harness), [before.to_string()]);
    let servers: Vec<String> = harness.chromium.with(|sidecar| {
        sidecar
            .opened
            .iter()
            .map(|request| request["proxy"]["server"].as_str().unwrap().to_owned())
            .collect()
    });
    assert_eq!(
        servers,
        [
            "http://127.0.0.1:9",
            "http://127.0.0.1:10001",
            "http://127.0.0.1:10001"
        ]
    );
    lease.close().await;

    // A container full of contexts Kage does not know refuses, and
    // nothing is believed to be open afterwards.
    harness.chromium.with(|sidecar| sidecar.capacity = 0);
    let refused = contexts.acquire(&persona, &endpoint).await.unwrap_err();
    assert!(
        matches!(&refused, PersonaError::Browser(error) if error.is_at_capacity()),
        "{refused}"
    );
    assert_eq!(contexts.open(), []);
    harness.chromium.with(|sidecar| sidecar.capacity = 3);
    contexts
        .acquire(&persona, &endpoint)
        .await
        .unwrap()
        .close()
        .await;
}

/// A gate that answers what a test set and records what it was asked.
#[derive(Debug, Default)]
struct FakeGate {
    held: Mutex<Option<Held>>,
    /// Another process, which retires the persona it is asked for next.
    retires: Mutex<Option<PersonaManager>>,
    /// The store in which the persona it is asked for next begins to cool.
    cools: Mutex<Option<kage_store::Store>>,
    verdict: Mutex<Option<Outcome>>,
    asked: Mutex<Vec<String>>,
    judged: Mutex<Vec<(PersonaId, String, bool)>>,
    /// The consent options handed out for each visit, told apart by their
    /// `look_ms`, and the ones each visit's count was noted under.
    consent_given: Mutex<Vec<Option<u64>>>,
    consent_noted: Mutex<Vec<Option<u64>>>,
    /// Permits that are out.
    live: Arc<AtomicUsize>,
}

#[derive(Debug)]
struct Token(Arc<AtomicUsize>);

impl Permit for Token {}

impl Drop for Token {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

#[async_trait]
impl BrowserGate for FakeGate {
    async fn reserve(
        &self,
        persona: &Persona,
        purpose: Purpose<'_>,
    ) -> Result<Box<dyn Permit>, Held> {
        let retires = self.retires.lock().unwrap().take();
        if let Some(process) = retires {
            process.retire(persona.id, REASON_OPERATOR).await.unwrap();
        }
        let cools = self.cools.lock().unwrap().take();
        if let Some(store) = cools {
            let cool = |persona: &mut Persona| {
                persona.state = PersonaState::Cooling;
                persona.cooling_reason = Some(CoolingReason::SelftestFailed);
            };
            let personas = store.personas();
            personas.modify(persona.id, cool).await.unwrap().unwrap();
        }
        self.asked.lock().unwrap().push(match purpose {
            Purpose::Warmup { domain } => format!("warmup:{domain}"),
            Purpose::Selftest { operator: true } => "selftest:operator".to_owned(),
            Purpose::Selftest { operator: false } => "selftest:scheduled".to_owned(),
        });
        if let Some(held) = self.held.lock().unwrap().clone() {
            return Err(held);
        }
        self.live.fetch_add(1, Ordering::SeqCst);
        Ok(Box::new(Token(Arc::clone(&self.live))))
    }

    async fn judge(
        &self,
        persona: &Persona,
        domain: &str,
        navigation: Result<&Navigation, &BrowserError>,
    ) -> Result<Judged, PersonaError> {
        // The permit is still out while the visit is judged.
        assert_eq!(self.live.load(Ordering::SeqCst), 1);
        self.judged
            .lock()
            .unwrap()
            .push((persona.id, domain.to_owned(), navigation.is_ok()));
        Ok(Judged {
            outcome: self.verdict.lock().unwrap().unwrap_or(Outcome::Ok),
            status: Some(200),
        })
    }

    fn consent(&self) -> Option<ConsentOptions> {
        // Each call answers differently, as a policy reloaded between the
        // visit and its count would.
        let mut given = self.consent_given.lock().unwrap();
        let look = Some(u64::try_from(given.len()).unwrap() + 1);
        given.push(look);
        Some(ConsentOptions {
            answer: ConsentSetting::Reject,
            sites: Vec::new(),
            look_ms: look,
            platforms: Vec::new(),
            text: None,
        })
    }

    fn note_consent(
        &self,
        _persona: &Persona,
        asked: Option<&ConsentOptions>,
        _navigation: Result<&Navigation, &BrowserError>,
    ) {
        self.consent_noted
            .lock()
            .unwrap()
            .push(asked.and_then(|asked| asked.look_ms));
    }
}

impl FakeGate {
    fn hold(&self, held: Option<Held>) {
        *self.held.lock().unwrap() = held;
    }

    fn asked(&self) -> Vec<String> {
        std::mem::take(&mut self.asked.lock().unwrap())
    }
}

/// F310: what a sidecar speaks is read at every sweep and said when it is
/// news.
#[tokio::test]
async fn a_sidecar_of_another_contract_is_said_once_and_again_when_it_changes() {
    const OTHER: &str = "the sidecar speaks another contract than Kage";
    let harness = Harness::start_with(chromium_only).await;
    let speaks = |contract: &str| {
        harness
            .chromium
            .with(|sidecar| contract.clone_into(&mut sidecar.contract));
    };
    let (log, _logging) = Log::start();

    // Of the same release: nothing to say.
    harness.manager.sweep().await;
    assert_eq!(log.take("the sidecar speaks"), Vec::<String>::new());

    speaks("1.18.0");
    harness.manager.sweep().await;
    let said = log.take(OTHER);
    assert_eq!(said.len(), 1, "{said:?}");
    let ours = format!(
        "kage_contract=\"{}\"",
        kage_browser::contract::CONTRACT_VERSION
    );
    for part in [
        "ERROR",
        "engine=\"chromium\"",
        "sidecar_contract=\"1.18.0\"",
        &ours,
    ] {
        assert!(said[0].contains(part), "{part}: {said:?}");
    }
    // Nothing new: the same version, a sidecar that is away, and the same
    // version after that.
    for contract in ["1.18.0", "", "1.18.0"] {
        speaks(contract);
        harness.manager.sweep().await;
        assert_eq!(log.take("the sidecar speaks"), Vec::<String>::new());
    }
    // A newer one is as little Kage's as an older one.
    speaks("9.0.0");
    harness.manager.sweep().await;
    assert_eq!(log.take(OTHER).len(), 1);
    speaks(kage_browser::contract::CONTRACT_VERSION);
    harness.manager.sweep().await;
    let said = log.take("the sidecar speaks");
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(said[0].contains("Kage's contract again"), "{said:?}");
}

/// A sidecar that runs another browser major than the configured one is
/// warned of where a sweep hears it, with both numbers, once per change.
#[tokio::test]
async fn a_sidecar_of_another_browser_major_is_said_once_and_again_when_it_changes() {
    const OTHER: &str = "the sidecar runs another browser major";
    // Configured for 155.
    let harness = Harness::start_with(chromium_only).await;
    let runs = |major: u64| harness.chromium.with(|sidecar| sidecar.major = major);
    let (log, _logging) = Log::start();

    runs(155);
    harness.manager.sweep().await;
    assert_eq!(log.take(OTHER), Vec::<String>::new());

    for major in [156, 157, 154] {
        runs(major);
        harness.manager.sweep().await;
        let said = log.take(OTHER);
        assert_eq!(said.len(), 1, "{said:?}");
        for part in [
            "WARN",
            "engine=\"chromium\"",
            &format!("sidecar_major={major}"),
            "configured_major=155",
        ] {
            assert!(said[0].contains(part), "{part}: {said:?}");
        }
        harness.manager.sweep().await;
        assert_eq!(log.take(OTHER), Vec::<String>::new());
    }

    // Set right, and wrong again: that is a change.
    for (major, times) in [(155, 0), (154, 1)] {
        runs(major);
        harness.manager.sweep().await;
        assert_eq!(log.take(OTHER).len(), times, "{major}");
    }
}

/// No persona is generated by a sidecar of another contract, and the first
/// refusal is told as one: it does not pass by itself.
#[tokio::test]
async fn a_sidecar_of_another_contract_generates_no_persona() {
    let harness = Harness::start_with(chromium_only).await;
    harness
        .chromium
        .with(|sidecar| "1.18.0".clone_into(&mut sidecar.contract));
    let proxy = harness.healthy_proxy("DE").await;
    let refused = harness.manager.ensure(proxy.id).await.unwrap_err();
    let said = refused.to_string();
    for version in ["1.18.0", kage_browser::contract::CONTRACT_VERSION] {
        assert!(said.contains(version), "{said}");
    }
    assert_eq!(harness.chromium.with(|sidecar| sidecar.generated.len()), 0);

    harness.chromium.with(|sidecar| {
        kage_browser::contract::CONTRACT_VERSION.clone_into(&mut sidecar.contract);
    });
    assert!(harness.manager.ensure(proxy.id).await.unwrap().is_some());
}

/// A visit the sidecar refuses before anything leaves (F310): nothing was
/// visited, so nothing counts, and the next try comes a visit's wait later,
/// not at every sweep.
#[tokio::test]
async fn a_warm_up_visit_the_sidecar_refuses_counts_for_nothing() {
    let harness = Harness::start_with(|config| {
        chromium_only(config);
        let warmup = &mut config.personas.warmup;
        warmup.enabled = true;
        warmup.min_visits = 1;
        warmup.max_wait = HumanDuration::from_hours(100);
        warmup.visits = VisitRange { min: 1, max: 1 };
        warmup.gap = GapConfig {
            median: HumanDuration::from_mins(10),
            p95: HumanDuration::from_mins(20),
        };
        warmup.sites = vec![WarmupSite {
            url: "https://news.example/".to_owned(),
            countries: Vec::new(),
        }];
    })
    .await;
    let gate = Arc::new(FakeGate::default());
    let as_gate: Arc<dyn BrowserGate> = gate.clone();
    assert!(harness.manager.set_gate(as_gate));
    let (proxy, persona) = harness.persona("DE").await;
    let traffic = harness.pool.last_traffic(proxy.id);
    let refuse = |refuses| {
        harness
            .chromium
            .with(|sidecar| sidecar.refuses_navigation = refuses);
    };
    let tries = || harness.chromium.with(|sidecar| sidecar.navigated.len());
    let due = harness.manager.warmup_plan(&persona)[0].due_at;
    // Noon of a later day in Germany: the active hours have not begun or
    // ended anywhere near the tries below.
    let due =
        place::utc_instant(place::utc_day(due + SignedDuration::from_hours(24)).at(11, 0, 0, 0));

    // The sidecar was replaced once the browser was open: the visit never
    // began, and the next sweep tries again.
    refuse(Some((404, "context_not_found")));
    harness.clock.set(due - SignedDuration::from_mins(1));
    assert_eq!(harness.manager.warm_up_due().await.unwrap(), 0);
    assert_eq!(tries(), 1);
    assert_eq!(harness.reload(&persona).await.warmup_visits, 0);

    refuse(Some((400, "invalid_request")));
    harness.clock.set(due);
    assert_eq!(harness.manager.warm_up_due().await.unwrap(), 0);
    assert_eq!(tries(), 2);
    let after = harness.reload(&persona).await;
    assert_eq!((after.warmup_visits, after.warmed_at), (0, None));
    assert_eq!(gate.live.load(Ordering::SeqCst), 0);
    assert_eq!(*gate.judged.lock().unwrap(), []);
    assert!(
        harness
            .events_of(&persona)
            .await
            .iter()
            .all(|event| event.kind != "persona_warmup_visit")
    );
    let state = harness
        .store()
        .persona_domain_state()
        .get(persona.id, "news.example")
        .await
        .unwrap()
        .unwrap();
    assert_eq!((state.requests_today, state.last_outcome), (0, None));
    // Nor is it a reader of the site: it may still be its scout.
    assert_eq!(state.last_request_at, None);
    assert_eq!(harness.pool.last_traffic(proxy.id), traffic);
    // The browser opened for each is closed again.
    assert_eq!(harness.chromium.with(|sidecar| sidecar.closed.len()), 2);

    // The sweeps of the wait leave it alone; the one after it tries again.
    harness.clock.set(due + SignedDuration::from_mins(9));
    assert_eq!(harness.manager.warm_up_due().await.unwrap(), 0);
    assert_eq!(tries(), 2);
    harness.clock.set(due + SignedDuration::from_mins(10));
    assert_eq!(harness.manager.warm_up_due().await.unwrap(), 0);
    assert_eq!(tries(), 3);

    // The sidecar was upgraded: the same visit is made and counts.
    refuse(None);
    harness.clock.set(due + SignedDuration::from_mins(20));
    assert_eq!(harness.manager.warm_up_due().await.unwrap(), 1);
    let warmed = harness.reload(&persona).await;
    assert_eq!(warmed.warmup_visits, 1);
    assert!(warmed.warmed_at.is_some());
}

#[tokio::test]
async fn warm_up_visits_ask_the_gate_first_and_are_judged_by_it() {
    let harness = Harness::start_with(|config| {
        chromium_only(config);
        let warmup = &mut config.personas.warmup;
        warmup.enabled = true;
        warmup.min_visits = 2;
        warmup.visits = VisitRange { min: 3, max: 3 };
        warmup.first_visit_after = DelayRange {
            min: HumanDuration::from_mins(3),
            max: HumanDuration::from_mins(20),
        };
        warmup.gap = GapConfig {
            median: HumanDuration::from_mins(10),
            p95: HumanDuration::from_mins(20),
        };
        warmup.sites = vec![WarmupSite {
            url: "https://news.example/".to_owned(),
            countries: Vec::new(),
        }];
    })
    .await;
    let gate = Arc::new(FakeGate::default());
    let as_gate: Arc<dyn BrowserGate> = gate.clone();
    assert!(harness.manager.set_gate(as_gate));
    // The first gate stays.
    let other: Arc<dyn BrowserGate> = Arc::new(FakeGate::default());
    assert!(!harness.manager.set_gate(other));
    assert!(harness.manager.gate().is_some());
    let (_, persona) = harness.persona("DE").await;
    let plan = harness.manager.warmup_plan(&persona);
    harness.clock.set(plan[0].due_at);

    // Whatever holds the persona, the visit waits and stays due.
    for held in [
        Held::PersonaBusy,
        Held::NoSession,
        Held::Stopped("egress_unsafe"),
        Held::DomainPaused { until: None },
    ] {
        gate.hold(Some(held));
        assert_eq!(harness.manager.warm_up_due().await.unwrap(), 0);
        assert_eq!(gate.asked(), ["warmup:news.example"]);
    }
    assert_eq!(harness.chromium.with(|sidecar| sidecar.opened.len()), 0);
    assert_eq!(harness.reload(&persona).await.warmup_visits, 0);

    // Nor is it made as a persona that begins to cool meanwhile, which the
    // forwarder relays for a self-test (F682).
    gate.hold(None);
    *gate.cools.lock().unwrap() = Some(harness.store().clone());
    assert_eq!(harness.manager.warm_up_due().await.unwrap(), 0);
    assert_eq!(gate.asked(), ["warmup:news.example"]);
    assert_eq!(harness.chromium.with(|sidecar| sidecar.navigated.len()), 0);
    assert_eq!(harness.reload(&persona).await.warmup_visits, 0);
    for via in [Via::Http, Via::Browser] {
        let late = harness.manager.egress_for_page(&persona, via).await;
        assert!(
            matches!(
                &late,
                Err(PersonaError::Held {
                    held: Held::Cooling,
                    ..
                })
            ),
            "{via:?}"
        );
    }
    let again = |persona: &mut Persona| {
        persona.state = PersonaState::Active;
        persona.cooling_reason = None;
    };
    let personas = harness.store().personas();
    personas.modify(persona.id, again).await.unwrap().unwrap();
    harness.chromium.with(|sidecar| {
        sidecar.opened.clear();
        sidecar.closed.clear();
    });

    // Free: the visit is made under the gate's permit, and what it found
    // is the gate's to judge and to settle.
    gate.hold(None);
    *gate.verdict.lock().unwrap() = Some(Outcome::Forbidden);
    assert_eq!(harness.manager.warm_up_due().await.unwrap(), 1);
    assert_eq!(gate.asked(), ["warmup:news.example"]);
    assert_eq!(
        *gate.judged.lock().unwrap(),
        [(persona.id, "news.example".to_owned(), true)]
    );
    assert_eq!(gate.live.load(Ordering::SeqCst), 0);
    assert_eq!(
        harness.chromium.with(|sidecar| (
            sidecar.opened.len(),
            sidecar.navigated.len(),
            sidecar.closed.len()
        )),
        (1, 1, 1)
    );
    assert_eq!(harness.reload(&persona).await.warmup_visits, 1);
    let visits = harness.events_of(&persona).await;
    let visit = visits
        .iter()
        .find(|event| event.kind == "persona_warmup_visit")
        .unwrap();
    assert_eq!(visit.details["outcome"], json!("forbidden"));
    // The manager counted the page; the outcome and the cooldown are for
    // the gate to write, once.
    let state = harness
        .store()
        .persona_domain_state()
        .get(persona.id, "news.example")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(state.requests_today, 1);
    assert_eq!(state.last_outcome, None);
    assert_eq!(state.cooldown_until, None);

    // A visit while real work has the persona's window open leaves it
    // open.
    let endpoint = endpoint(&harness, &persona).await;
    let contexts = harness.manager.contexts();
    let lease = contexts.acquire(&persona, &endpoint).await.unwrap();
    let working = lease.context();
    lease.keep(true);
    *gate.verdict.lock().unwrap() = None;
    harness.clock.set(plan[1].due_at.max(harness.clock.now()));
    assert_eq!(harness.manager.warm_up_due().await.unwrap(), 1);
    assert_eq!(harness.chromium.with(|sidecar| sidecar.closed.len()), 1);
    assert_eq!(contexts.open(), [persona.id]);
    let visited_in = harness.chromium.with(|sidecar| sidecar.navigated.len());
    assert_eq!(visited_in, 2);
    let again = contexts.acquire(&persona, &endpoint).await.unwrap();
    assert_eq!(again.context(), working);
    again.close().await;

    // Each visit asked the gate which consent answer to give, and what came
    // of it is counted under the options that visit sent (F89).
    let given = gate.consent_given.lock().unwrap().clone();
    assert_eq!(given, [Some(1), Some(2)]);
    assert_eq!(*gate.consent_noted.lock().unwrap(), given);
    let sent: Vec<Option<u64>> = harness.chromium.with(|sidecar| {
        sidecar
            .navigated
            .iter()
            .map(|request| request["behavior"]["consent"]["look_ms"].as_u64())
            .collect()
    });
    assert_eq!(sent, given);
}

#[tokio::test]
async fn self_tests_ask_the_gate_and_a_scheduled_one_waits_where_it_holds() {
    let harness = Harness::start_with(|config| {
        chromium_only(config);
        config.selftest.browser.pages = vec![SelftestPageConfig {
            id: "probe".to_owned(),
            kind: SelftestPageKind::Probe,
            url: "https://fixture.kage.test/probe/".to_owned(),
        }];
    })
    .await;
    let gate = Arc::new(FakeGate::default());
    let as_gate: Arc<dyn BrowserGate> = gate.clone();
    assert!(harness.manager.set_gate(as_gate));
    let (_, persona) = harness.persona("DE").await;
    let own_pages = pages(&harness.config.selftest.browser, false);
    harness.clock.advance(SignedDuration::from_mins(31));

    // Held: the scheduled run is not an error, it is tried at the next
    // sweep; an operator's run says why it cannot be made.
    gate.hold(Some(Held::NoSession));
    assert_eq!(harness.manager.selftests_due().await.unwrap(), 0);
    assert_eq!(gate.asked(), ["selftest:scheduled"]);
    let refused = harness
        .manager
        .selftest_browser(persona.id, own_pages.clone())
        .await
        .unwrap_err();
    assert!(
        matches!(
            &refused,
            PersonaError::Held { persona: held, held: Held::NoSession } if *held == persona.id
        ),
        "{refused}"
    );
    assert_eq!(gate.asked(), ["selftest:operator"]);
    assert_eq!(harness.chromium.with(|sidecar| sidecar.opened.len()), 0);

    // Free: both run, each under a permit that is given back.
    gate.hold(None);
    assert_eq!(harness.manager.selftests_due().await.unwrap(), 1);
    let run = harness
        .manager
        .selftest_browser(persona.id, own_pages)
        .await
        .unwrap();
    assert_eq!(run.verdict, Verdict::Passed);
    assert_eq!(gate.asked(), ["selftest:scheduled", "selftest:operator"]);
    assert_eq!(gate.live.load(Ordering::SeqCst), 0);
    assert_eq!(
        harness.chromium.with(|sidecar| (
            sidecar.selftested.len(),
            sidecar.opened.len(),
            sidecar.closed.len()
        )),
        (2, 2, 2)
    );
    // A self-test is not judged as a visit to a site.
    assert_eq!(gate.judged.lock().unwrap().len(), 0);
}
