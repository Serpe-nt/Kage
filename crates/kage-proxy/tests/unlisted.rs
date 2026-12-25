//! Proxies no list in force names, against a real Postgres (F343, F344): what
//! a changed provider leaves behind, a list truly cut by more than half,
//! and the proxy both providers name, which keeps its row.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::sync::Arc;
use std::time::Duration;

use common::{MASTER_KEY_BYTES, MockWebshare, TestDb, WEBSHARE_TOKEN};
use jiff::Timestamp;
use kage_core::alert::{AlertKind, MemoryAlertSink};
use kage_core::config::{StaticProxy, WebshareConfig};
use kage_core::domain::{
    HealthFailure, Proxy, ProxyHealth, ProxyProviderKind, ProxyReplacement, ProxyState,
    ReplaceReason,
};
use kage_core::duration::HumanDuration;
use kage_core::ids::ProxyId;
use kage_core::secret::Secret;
use kage_core::seed::Seed;
use kage_proxy::machine::{ExitObservation, ProbeReport};
use kage_proxy::{
    Clock, CredentialCipher, ListRead, ManualClock, Pool, PoolEvent, PoolParts, PoolRules,
    ProxyProvider, ReplacementOutcome, StaticListProvider, WebshareProvider,
};

struct World {
    db: TestDb,
    clock: Arc<ManualClock>,
    alerts: Arc<MemoryAlertSink>,
}

fn start() -> Timestamp {
    "2026-10-15T12:00:00Z".parse::<Timestamp>().unwrap()
}

fn webshare(mock: &MockWebshare) -> Arc<dyn ProxyProvider> {
    Arc::new(
        WebshareProvider::new(&WebshareConfig {
            api_key: Some(Secret::new(WEBSHARE_TOKEN)),
            base_url: mock.base_url(),
            timeout: HumanDuration::from_secs(5),
            rate_limit_backoff: HumanDuration::new(Duration::from_millis(20)),
            requests_per_minute: 60_000,
            list_requests_per_minute: 60_000,
            max_retries: 0,
            ..WebshareConfig::default()
        })
        .unwrap(),
    )
}

fn declared(lines: &str) -> Arc<dyn ProxyProvider> {
    Arc::new(StaticListProvider::new(
        StaticProxy::parse_list(lines).unwrap(),
    ))
}

impl World {
    async fn new() -> Self {
        Self {
            db: TestDb::migrated().await,
            clock: Arc::new(ManualClock::new(start())),
            alerts: Arc::new(MemoryAlertSink::new()),
        }
    }

    fn sealed_with(&self, provider: Option<Arc<dyn ProxyProvider>>, key: &[u8; 32]) -> Pool {
        Pool::new(PoolParts {
            store: self.db.store.clone(),
            provider,
            cipher: CredentialCipher::new(key),
            rules: PoolRules::default(),
            missing_syncs: 1,
            alerts: self.alerts.clone(),
            clock: self.clock.clone(),
            seed: Seed::from_u64(7),
        })
    }

    /// The pool as a server with this provider has it.
    fn pool(&self, provider: Option<Arc<dyn ProxyProvider>>) -> Pool {
        self.sealed_with(provider, &MASTER_KEY_BYTES)
    }

    /// Puts a proxy where a long outage puts it: due for a replacement.
    async fn make_due(&self, id: ProxyId) {
        let now = self.clock.now();
        self.db
            .store
            .proxies()
            .modify(id, |stored| {
                stored.state = ProxyState::Backoff;
                stored.backoff_count = 6;
                stored.backoff_until = Some(now + jiff::SignedDuration::from_hours(1));
                stored.failing_since = Some(now - jiff::SignedDuration::from_hours(2 * 24));
                stored.last_health = Some(ProxyHealth {
                    failure: Some(HealthFailure::Unreachable),
                    ..ProxyHealth::new(now, false)
                });
            })
            .await
            .unwrap();
    }

    /// Whether the event `kind` is on record about this proxy, how often.
    async fn events(&self, kind: &str, id: ProxyId) -> usize {
        let recent = self.db.store.health_events().recent(None, 1000).await;
        recent
            .unwrap()
            .iter()
            .filter(|event| event.kind == kind && event.subject_id == Some(id.as_uuid()))
            .count()
    }
}

/// A probe of the proxy that left by `exit`, or failed.
async fn probe(pool: &Pool, proxy: &Proxy, exit: Option<&str>) -> Proxy {
    let report = ProbeReport {
        at: pool.clock().now(),
        exit: exit
            .map(|ip| ExitObservation {
                ip: ip.parse().unwrap(),
                latency_ms: 90,
                connect_ms: None,
                tls_ms: None,
            })
            .ok_or(HealthFailure::Unreachable),
        leak: exit.map(|_| false),
        geo: None,
    };
    pool.record_probe(proxy.id, &report).await.unwrap().unwrap()
}

fn ids(proxies: &[Proxy]) -> Vec<ProxyId> {
    proxies.iter().map(|proxy| proxy.id).collect()
}

/// F343: the pool asks Webshare for nothing about a proxy of the declared
/// list it had before, however long that one has been dead, whoever asks;
/// and a replacement the former provider was asked for ends, in place of
/// holding up every other for good.
#[tokio::test]
async fn a_former_providers_proxy_is_never_the_new_ones_business() {
    let world = World::new().await;
    let before = world.pool(Some(declared(
        "192.0.2.10:8080:u:p:DE\n192.0.2.11:8080:u:p:DE\n",
    )));
    before.reconcile().await.unwrap();
    let old = before.live().await.unwrap();
    world.make_due(old[0].id).await;
    world
        .db
        .store
        .proxies()
        .modify(old[1].id, |stored| {
            stored.state = ProxyState::Replacing;
            stored.replacement = Some(ProxyReplacement {
                requested_at: start(),
                reason: ReplaceReason::Unreachable,
                ticket: Some("77".to_owned()),
            });
        })
        .await
        .unwrap();

    let mock = MockWebshare::start().await;
    mock.with(|state| {
        state.now = start();
        state.add_proxies(2, "DE");
    });
    let pool = world.pool(Some(webshare(&mock)));
    pool.reconcile().await.unwrap();
    let summary = pool.summary().await.unwrap();
    assert_eq!((summary.live, summary.former_provider), (4, 2));
    let own = pool
        .live()
        .await
        .unwrap()
        .into_iter()
        .find(|proxy| !pool.is_former(proxy))
        .unwrap();
    world.make_due(own.id).await;

    let report = pool.tick().await.unwrap();

    // The former one's replacement is over, and the pool's own goes out.
    let ended = pool.get(old[1].id).await.unwrap().unwrap();
    assert_eq!(ended.state, ProxyState::Backoff);
    assert_eq!(report.requested, [own.id]);
    let asked = |state: &mut common::WebshareState| -> Vec<String> {
        let all = state.replacements.iter();
        all.map(|replacement| replacement.ip.clone()).collect()
    };
    assert_eq!(mock.with(asked), [own.host.as_str()]);
    // The dead one is said to be nobody's to replace, once; an operator
    // hears the same.
    pool.tick().await.unwrap();
    assert_eq!(world.events("replacement_unsupported", old[0].id).await, 1);
    assert_eq!(
        pool.request_replacement(old[0].id, ReplaceReason::Operator)
            .await
            .unwrap(),
        ReplacementOutcome::Unsupported
    );
    assert_eq!(mock.with(asked).len(), 1);
}

/// The same with no provider at all: a key that went missing for a restart
/// gives nothing up, since it may be back tomorrow.
#[tokio::test]
async fn without_a_provider_every_proxy_is_a_former_ones_and_nothing_is_given_up() {
    let world = World::new().await;
    let before = world.pool(Some(declared("192.0.2.10:8080:u:p:DE\n")));
    before.reconcile().await.unwrap();
    let old = before.live().await.unwrap().remove(0);
    let replacing = |stored: &mut Proxy| {
        stored.state = ProxyState::Replacing;
        stored.replacement = Some(ProxyReplacement {
            requested_at: start(),
            reason: ReplaceReason::Unreachable,
            ticket: None,
        });
    };
    let proxies = world.db.store.proxies();
    proxies.modify(old.id, replacing).await.unwrap();

    let pool = world.pool(None);
    assert_eq!(pool.tick().await.unwrap().failed, []);
    let kept = pool.get(old.id).await.unwrap().unwrap();
    assert_eq!(kept.state, ProxyState::Replacing);
    // They can be retired, whatever they are doing.
    let unlisted = pool.unlisted().await.unwrap();
    assert_eq!(unlisted.list, ListRead::NoProvider);
    assert_eq!(unlisted.gone, []);
    let retired = pool.retire_unlisted(&unlisted.former).await.unwrap();
    assert_eq!(retired, [old.id]);
}

/// F344: a plan cut from 20 proxies to 9. No sync believes the list, and the
/// eleven that are dead hold the outage guard. Retired by the operator, both
/// end: the next sync believes the list, and failures count again.
#[tokio::test]
async fn a_list_truly_cut_by_more_than_half_is_believed_once_the_rest_is_retired() {
    let world = World::new().await;
    let mock = MockWebshare::start().await;
    mock.with(|state| {
        state.now = start();
        state.add_proxies(20, "DE");
    });
    let pool = world.pool(Some(webshare(&mock)));
    pool.reconcile().await.unwrap();
    for proxy in pool.live().await.unwrap() {
        probe(&pool, &proxy, Some(&proxy.host)).await;
    }
    mock.with(|state| state.proxies.truncate(9));
    let left: Vec<String> =
        mock.with(|state| state.proxies.iter().map(|proxy| proxy.id.clone()).collect());
    for proxy in pool.live().await.unwrap() {
        if !left.contains(&proxy.provider_ref) {
            probe(&pool, &proxy, None).await;
        }
    }
    for _ in 0..4 {
        let report = pool.reconcile().await.unwrap();
        assert!(report.suspect && report.retired.is_empty());
    }
    assert!(kage_proxy::outage_suspected(&pool.live().await.unwrap()));

    let unlisted = pool.unlisted().await.unwrap();
    assert_eq!(unlisted.list, ListRead::Read(9));
    assert_eq!((unlisted.gone.len(), unlisted.former.len()), (11, 0));
    // Looking changes nothing.
    assert_eq!(pool.live().await.unwrap().len(), 20);

    let retired = pool.retire_unlisted(&unlisted.gone).await.unwrap();

    assert_eq!(retired, ids(&unlisted.gone));
    let live = pool.live().await.unwrap();
    assert_eq!(live.len(), 9);
    assert!(!kage_proxy::outage_suspected(&live));
    let report = pool.reconcile().await.unwrap();
    assert!(!report.suspect);
    assert_eq!(report.gone, 0);
    // The episode is over: another one is alerted again.
    mock.with(|state| state.proxies.clear());
    assert!(pool.reconcile().await.unwrap().suspect);
    let raised = world.alerts.kinds();
    let suspect = raised
        .iter()
        .filter(|kind| **kind == AlertKind::ProviderListSuspect);
    assert_eq!(suspect.count(), 2);
}

/// A list that cannot be read says nothing about anybody: a proxy of the
/// former provider may be on it, and would keep its persona.
#[tokio::test]
async fn an_unreadable_list_offers_nobody() {
    let world = World::new().await;
    let before = world.pool(Some(declared("192.0.2.10:8080:u:p:DE\n")));
    before.reconcile().await.unwrap();
    let old = before.live().await.unwrap().remove(0);
    let mock = MockWebshare::start().await;
    mock.with(|state| {
        state.add_proxies(2, "DE");
    });
    let pool = world.pool(Some(webshare(&mock)));
    pool.reconcile().await.unwrap();
    mock.inject(
        None,
        "/api/v2/proxy/list/",
        500,
        serde_json::json!({ "detail": "boom" }),
        1,
    );

    let unlisted = pool.unlisted().await.unwrap();

    assert!(matches!(unlisted.list, ListRead::Failed(_)));
    assert_eq!(unlisted.gone, []);
    assert_eq!(unlisted.former, []);
    let readable = pool.unlisted().await.unwrap();
    assert_eq!(ids(&readable.former), [old.id]);
}

/// F343, the owner's word: a proxy both providers name keeps its row, and
/// so its persona. The new provider's declaration is taken over, and from
/// then on the proxy is synced like any other.
#[tokio::test]
async fn a_proxy_both_providers_name_goes_over_with_its_row() {
    let world = World::new().await;
    let mock = MockWebshare::start().await;
    mock.with(|state| {
        state.now = start();
        state.add_proxies(2, "DE");
    });
    let before = world.pool(Some(webshare(&mock)));
    before.reconcile().await.unwrap();
    let old = before.live().await.unwrap();
    let line = {
        let login = before.endpoint(&old[0]).unwrap();
        let (user, password) = (login.username.expose(), login.password.expose());
        format!("{}:{}:{user}:{password}:DE\n", old[0].host, old[0].port)
    };

    let pool = world.pool(Some(declared(&line)));
    let mut events = pool.subscribe();
    // What the next sync keeps is not offered for retirement.
    assert_eq!(ids(&pool.unlisted().await.unwrap().former), [old[1].id]);
    let report = pool.reconcile().await.unwrap();

    assert_eq!(report.updated, [old[0].id]);
    assert!(report.added.is_empty() && report.retired.is_empty());
    let kept = pool.get(old[0].id).await.unwrap().unwrap();
    assert_eq!(kept.provider, ProxyProviderKind::Static);
    assert_eq!(kept.provider_ref, format!("{}:{}", kept.host, kept.port));
    // Nothing about its place differs, and yet what the list says of it is
    // a declaration only now.
    assert_eq!(kept.country, old[0].country);
    assert_eq!(
        events.try_recv().unwrap(),
        PoolEvent::DeclarationChanged { proxy: kept.id }
    );
    assert_eq!(world.events("proxy_provider_changed", kept.id).await, 1);
    // It is this provider's now: the next sync changes nothing.
    let again = pool.reconcile().await.unwrap();
    assert!(again.updated.is_empty() && again.added.is_empty());
    assert_eq!(pool.summary().await.unwrap().former_provider, 1);
}

/// Who is not the same proxy: another login on a gateway's one address, a
/// plain exit that would carry a persona, and one whose stored login does
/// not open.
#[tokio::test]
async fn what_is_not_the_same_proxy_is_not_carried_over() {
    let same = "192.0.2.10:8080:session-1:p:DE\n";
    let others = [
        (
            "another login",
            same,
            "192.0.2.10:8080:session-2:p:DE\n",
            MASTER_KEY_BYTES,
        ),
        (
            "a plain exit",
            "192.0.2.10:8080:session-1:p\n",
            same,
            MASTER_KEY_BYTES,
        ),
        ("another key", same, same, [9; 32]),
    ];
    for (what, had, names, key) in others {
        let world = World::new().await;
        let before = world.pool(Some(declared(had)));
        before.reconcile().await.unwrap();
        // The declared list's rows as a provider's that is none of its own.
        let old = before.live().await.unwrap().remove(0);
        let served = |stored: &mut Proxy| stored.provider = ProxyProviderKind::ListUrl;
        world
            .db
            .store
            .proxies()
            .modify(old.id, served)
            .await
            .unwrap();

        let pool = world.sealed_with(Some(declared(names)), &key);
        let report = pool.reconcile().await.unwrap();

        assert_eq!(report.added.len(), 1, "{what}");
        let kept = pool.get(old.id).await.unwrap().unwrap();
        assert_eq!(kept.provider, ProxyProviderKind::ListUrl, "{what}");
        // Who has the same address and login, or may have, is told apart
        // from who is on no list.
        let unlisted = pool.unlisted().await.unwrap();
        let (on_none, on_both) = match what {
            "another login" => (vec![old.id], vec![]),
            _ => (vec![], vec![old.id]),
        };
        assert_eq!(ids(&unlisted.former), on_none, "{what}");
        assert_eq!(ids(&unlisted.also_listed), on_both, "{what}");
    }
}

/// A pool that had the proxy twice before stays as it is: nothing is
/// retired without the operator, who is shown the former provider's row.
#[tokio::test]
async fn a_proxy_that_was_in_the_pool_twice_is_left_to_the_operator() {
    let world = World::new().await;
    let entry = "192.0.2.10:8080:u:p:DE\n";
    let pool = world.pool(Some(declared(entry)));
    pool.reconcile().await.unwrap();
    let older = pool.live().await.unwrap().remove(0);
    let served = |stored: &mut Proxy| stored.provider = ProxyProviderKind::ListUrl;
    let proxies = world.db.store.proxies();
    proxies.modify(older.id, served).await.unwrap();
    // As if adopted before this version: another key keeps them apart.
    let apart = world.sealed_with(Some(declared(entry)), &[9; 32]);
    apart.reconcile().await.unwrap();

    let report = pool.reconcile().await.unwrap();

    assert_eq!(report.retired, []);
    assert_eq!(pool.live().await.unwrap().len(), 2);
    let unlisted = pool.unlisted().await.unwrap();
    assert_eq!(unlisted.former, []);
    assert_eq!(ids(&unlisted.also_listed), [older.id]);
}

/// A gateway that tells its exits apart by the password: the persona stays
/// with its own, whatever the order of the list, and where the password
/// changed too nobody guesses.
#[tokio::test]
async fn behind_a_gateway_the_password_tells_who_is_who() {
    let list = |sessions: &[&str]| {
        let entries = sessions.iter().map(|session| {
            format!(
                "  - {{ id: {session}, host: gw.example, port: 8000, username: u, \
                 password: {session}, country: DE }}\n"
            )
        });
        declared(&format!("proxies:\n{}", entries.collect::<String>()))
    };
    for had in [&["s2"][..], &["s1", "s2"]] {
        let world = World::new().await;
        let before = world.pool(Some(list(had)));
        before.reconcile().await.unwrap();
        let old = before.live().await.unwrap();
        let proxies = world.db.store.proxies();
        for proxy in &old {
            let served = |stored: &mut Proxy| {
                stored.provider = ProxyProviderKind::ListUrl;
                stored.provider_ref = format!("old-{}", proxy.provider_ref);
            };
            proxies.modify(proxy.id, served).await.unwrap();
        }

        let pool = world.pool(Some(list(&["s7", "s2", "s8"])));
        let report = pool.reconcile().await.unwrap();

        let own = old.iter().find(|one| one.provider_ref == "s2").unwrap();
        assert_eq!(report.updated, [own.id], "{had:?}");
        assert_eq!(report.added.len(), 2, "{had:?}");
        let kept = pool.get(own.id).await.unwrap().unwrap();
        assert_eq!(kept.provider_ref, "s2");
        let former = pool.summary().await.unwrap().former_provider;
        assert_eq!(former, had.len() - 1);
    }
}

/// The only proxy at its address with this user name: a vendor that changed
/// the password meanwhile did not change the proxy.
#[tokio::test]
async fn a_changed_password_alone_is_no_other_proxy() {
    let world = World::new().await;
    let before = world.pool(Some(declared("192.0.2.10:8080:u:old:DE\n")));
    before.reconcile().await.unwrap();
    let old = before.live().await.unwrap().remove(0);
    let served = |stored: &mut Proxy| stored.provider = ProxyProviderKind::ListUrl;
    let proxies = world.db.store.proxies();
    proxies.modify(old.id, served).await.unwrap();

    let pool = world.pool(Some(declared("192.0.2.10:8080:u:new:DE\n")));
    let report = pool.reconcile().await.unwrap();

    assert_eq!(report.updated, [old.id]);
    let kept = pool.get(old.id).await.unwrap().unwrap();
    assert_eq!(pool.endpoint(&kept).unwrap().password.expose(), "new");
}

/// An id that the list gives to the former one's address: the row that had
/// the id goes, as at any changed address, and the former one's stays.
#[tokio::test]
async fn an_id_that_moves_to_the_former_ones_address_takes_its_row() {
    let world = World::new().await;
    let list = |host: u8| {
        declared(&format!(
            "proxies:\n  - id: a\n    host: 192.0.2.{host}\n    port: 8080\n    username: u\n    \
             password: p\n    country: DE\n"
        ))
    };
    let pool = world.pool(Some(list(10)));
    pool.reconcile().await.unwrap();
    let older = pool.live().await.unwrap().remove(0);
    let served = |stored: &mut Proxy| stored.provider = ProxyProviderKind::ListUrl;
    let proxies = world.db.store.proxies();
    proxies.modify(older.id, served).await.unwrap();
    world.pool(Some(list(11))).reconcile().await.unwrap();
    let live = pool.live().await.unwrap();
    assert_eq!(live.len(), 2);
    let other = live.iter().find(|proxy| proxy.id != older.id).unwrap();

    let report = pool.reconcile().await.unwrap();

    assert_eq!(report.retired, [(other.id, "address_changed".to_owned())]);
    assert_eq!(report.updated, [older.id]);
    assert_eq!(ids(&pool.live().await.unwrap()), [older.id]);
}

/// What is in the pool is only retired as it was shown: a row that went over
/// to the configured provider in between stays.
#[tokio::test]
async fn a_proxy_that_changed_hands_since_it_was_shown_stays() {
    let world = World::new().await;
    let pool = world.pool(Some(declared("192.0.2.10:8080:u:p:DE\n")));
    pool.reconcile().await.unwrap();
    let shown = Proxy {
        provider: ProxyProviderKind::ListUrl,
        ..pool.live().await.unwrap().remove(0)
    };

    let retired = pool.retire_unlisted(std::slice::from_ref(&shown)).await;

    assert_eq!(retired.unwrap(), []);
    assert_eq!(pool.live().await.unwrap().len(), 1);
}
