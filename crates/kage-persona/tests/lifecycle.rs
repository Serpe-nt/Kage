//! Generation and life of personas against a real Postgres, an in-process
//! provider and mock sidecars (spec §6.1, §6.3), and the host's own
//! personas under `egress.mode: direct` (§25).

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::too_many_lines
)]

mod common;

use std::collections::BTreeSet;
use std::time::Duration;

use common::{Harness, capital, geo, tally};
use jiff::SignedDuration;
use kage_core::alert::AlertKind;
use kage_core::config::{Config, EgressMode, WarmupSite};
use kage_core::domain::{
    ClaimedOs, CoolingReason, Declaration, Engine, HttpCookie, Persona, PersonaState,
    ProxyProviderKind, ProxyState, SessionId,
};
use kage_core::ids::PersonaId;
use kage_core::persona::mix::MixEntry;
use kage_core::persona::{self, FirefoxGenerator, place, screen};
use kage_persona::lifecycle::GeoChange;
use kage_persona::manager::{REASON_OPERATOR, REASON_PROXY_RETIRED, REASON_REGENERATED};
use kage_persona::{PersonaError, PersonaEvent, PersonaManager, PersonaParts, Sidecars};
use kage_proxy::Clock;
use kage_proxy::health::GeoLookup;
use kage_proxy::machine::{ExitObservation, ProbeReport};
use kage_store::repo::HttpAsset;
use serde_json::json;

const COUNTRIES: [&str; 5] = ["AT", "DE", "FR", "GB", "IT"];

fn zone_of(country: &str) -> &'static str {
    match country {
        "AT" => "Europe/Vienna",
        "DE" => "Europe/Berlin",
        "FR" => "Europe/Paris",
        "GB" => "Europe/London",
        _ => "Europe/Rome",
    }
}

#[tokio::test]
async fn under_direct_the_host_has_personas_of_its_own_and_the_pools_wait() {
    let harness = Harness::start_with(|config| {
        config.egress.mode = EgressMode::Direct;
        config.egress.direct.personas = 2;
        config.egress.direct.country = Some("AT".parse().unwrap());
        config.egress.direct.locale = Some("de-AT".to_owned());
        config.egress.direct.engines = Some(vec![Engine::Firefox]);
    })
    .await;
    // A proxy of the pool gets no persona: nothing leaves through it.
    let pooled = harness.healthy_proxy("DE").await;
    assert_eq!(harness.manager.ensure(pooled.id).await.unwrap(), None);

    // The host's rows do, as declared on them: Austria, German, Firefox
    // only.
    let austria = Declaration {
        country: "AT".parse().unwrap(),
        locale: Some("de-AT".to_owned()),
        timezone: None,
    };
    let rows = harness
        .pool
        .keep_host_rows(2, Some(&austria))
        .await
        .unwrap();
    let report = harness.manager.reconcile().await.unwrap();
    assert_eq!(report.generated.len(), 2, "{report:?}");
    let mut hosts = Vec::new();
    for row in &rows {
        let persona = harness
            .store()
            .personas()
            .get_by_proxy(row.id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(persona.engine, Engine::Firefox);
        assert_eq!(
            persona
                .country
                .map(|country| country.to_string())
                .as_deref(),
            Some("AT")
        );
        assert_eq!(persona.locale, "de-AT");
        assert_eq!(persona.languages, ["de", "en-US", "en"]);
        assert_eq!(persona.timezone, "Europe/Vienna");
        let (proxy, _) = harness.manager.route(&persona).await.unwrap();
        assert_eq!(proxy.provider, ProxyProviderKind::Host);
        hosts.push(persona);
    }

    // A lookup that disagrees counts against the declared place and
    // changes nobody's identity.
    let at = harness.clock.now();
    let berlin = GeoLookup {
        country: "DE".parse().unwrap(),
        city: Some("Berlin".to_owned()),
        region: Some("Berlin".to_owned()),
        asn: Some("AS3320".to_owned()),
        org: None,
        timezone: Some("Europe/Berlin".to_owned()),
        loc: Some("52.5200,13.4050".to_owned()),
    };
    let ip = "203.0.113.77".parse().unwrap();
    harness
        .pool
        .record_host_place(rows[0].id, ip, berlin, at)
        .await
        .unwrap()
        .unwrap();
    let followed = harness.manager.ensure(rows[0].id).await.unwrap().unwrap();
    assert_eq!(
        followed
            .country
            .map(|country| country.to_string())
            .as_deref(),
        Some("AT")
    );
    assert_eq!(
        (followed.locale.as_str(), followed.timezone.as_str()),
        ("de-AT", "Europe/Vienna")
    );
    assert_eq!(followed.state, hosts[0].state);

    // A leak of the pool stops nothing that leaves from the host.
    harness
        .pool
        .record_probe(
            pooled.id,
            &ProbeReport {
                at,
                exit: Ok(ExitObservation {
                    ip,
                    latency_ms: 90,
                    connect_ms: None,
                    tls_ms: None,
                }),
                leak: Some(true),
                geo: None,
            },
        )
        .await
        .unwrap();
    assert!(harness.pool.egress_unsafe().await.unwrap());
    harness.manager.route(&hosts[1]).await.unwrap();
}

#[tokio::test]
async fn under_the_pool_the_hosts_own_rows_get_no_persona() {
    let harness = Harness::start().await;
    let (_, pooled) = harness.persona("DE").await;
    let rows = harness.pool.keep_host_rows(1, None).await.unwrap();

    assert_eq!(harness.manager.ensure(rows[0].id).await.unwrap(), None);
    assert_eq!(harness.manager.reconcile().await.unwrap().generated, []);
    assert!(harness.manager.route(&pooled).await.is_ok());
}

#[tokio::test]
async fn a_proxy_that_never_answered_gets_no_persona_when_its_backoff_ends() {
    let harness = Harness::start().await;
    let proxy = harness.add_proxy("AT").await;
    let failed = harness.fail_into_backoff(proxy.id).await;

    // Its backoff runs out: `degraded`, which is usable, though no probe
    // ever answered through it.
    let until = failed.backoff_until.unwrap();
    harness
        .clock
        .advance(until - harness.clock.now() + SignedDuration::from_secs(1));
    let tick = harness.pool.tick().await.unwrap();
    assert_eq!(tick.expired, [proxy.id]);
    let expired = harness.pool.get(proxy.id).await.unwrap().unwrap();
    assert_eq!(expired.state, ProxyState::Degraded);
    assert!(expired.state.is_usable() && !expired.has_answered());

    assert_eq!(harness.manager.ensure(proxy.id).await.unwrap(), None);
    assert_eq!(harness.manager.reconcile().await.unwrap().generated, []);
    for engine in [Engine::Chromium, Engine::Firefox] {
        let asked = harness.sidecar(engine).with(|state| state.generated.len());
        assert_eq!(asked, 0, "{engine:?} was asked for a fingerprint");
    }

    // Its first answer makes it one, and a later failure keeps what it
    // answered.
    let now = harness.clock.now();
    let answered = harness.probe_ok(proxy.id, Some(capital("AT", now))).await;
    assert!(answered.has_answered());
    let persona = harness.manager.ensure(proxy.id).await.unwrap().unwrap();
    assert_eq!(persona.proxy_id, proxy.id);
    let failed_again = harness.fail_into_backoff(proxy.id).await;
    assert!(failed_again.has_answered());
}

#[tokio::test]
async fn a_usable_proxy_gets_a_persona_derived_from_its_observed_geo() {
    let harness = Harness::start().await;
    let mut events = harness.manager.subscribe();

    // A proxy that was never probed has no persona yet.
    let proxy = harness.add_proxy("AT").await;
    assert_eq!(proxy.state, ProxyState::New);
    assert_eq!(harness.manager.ensure(proxy.id).await.unwrap(), None);
    assert!(matches!(
        harness.manager.generate(&proxy).await,
        Err(PersonaError::ProxyNotUsable {
            state: ProxyState::New,
            ..
        })
    ));

    // The provider says Austria; the lookup places the address in
    // Marseille. The observed record decides everything.
    let now = harness.clock.now();
    let observed = geo("FR", "Marseille", "Europe/Paris", "43.2965,5.3698", now);
    let proxy = harness.probe_ok(proxy.id, Some(observed)).await;
    assert_eq!(proxy.state, ProxyState::Healthy);
    let persona = harness.manager.ensure(proxy.id).await.unwrap().unwrap();

    assert_eq!(persona.proxy_id, proxy.id);
    assert_eq!(persona.country.unwrap().as_str(), "FR");
    assert_eq!(persona.timezone, "Europe/Paris");
    assert_eq!(persona.locale, "fr-FR");
    let stock: &[&str] = match persona.engine {
        Engine::Chromium => &["fr-FR", "fr", "en-US", "en"],
        Engine::Firefox => &["fr", "fr-FR", "en-US", "en"],
    };
    assert_eq!(persona.languages, stock);
    let position = persona.geolocation.unwrap();
    let off = place::distance_km((43.2965, 5.3698), (position.latitude, position.longitude));
    assert!((0.5..=4.0).contains(&off), "{off} km from the centre");

    // Everything hangs on the seed, which hangs on the id.
    assert_eq!(persona.seed, persona::seed_for(persona.id));
    assert_eq!(persona.tables_version, persona::TABLES_VERSION);
    assert_eq!(
        persona.profile_dir,
        persona::profile_dir(persona.engine, persona.id)
    );
    assert_eq!(persona.state, PersonaState::Active);
    assert_eq!(persona.created_at, now);
    // Warm-up is off in tests: ready at once.
    assert_eq!(persona.warmed_at, Some(now));
    assert!(persona.is_ready());
    match persona.engine {
        Engine::Chromium => {
            assert_eq!(persona.claimed_os, ClaimedOs::Linux);
            assert_eq!(persona.browser_major, 155);
        }
        Engine::Firefox => {
            assert!(matches!(
                persona.claimed_os,
                ClaimedOs::Windows | ClaimedOs::Macos
            ));
            assert_eq!(persona.browser_major, 156);
        }
    }

    // The sidecar was asked for exactly this persona: its seed, its
    // system, its languages, the engine's major, and one screen class of
    // the tables by exact bounds.
    let class = screen::draw(
        persona.engine,
        persona.claimed_os,
        FirefoxGenerator::CamoufoxJs,
        &persona.seed,
    )
    .unwrap();
    assert_eq!(
        (persona.screen.width, persona.screen.height),
        (class.width, class.height)
    );
    let asked = harness
        .sidecar(persona.engine)
        .with(|state| state.generated.clone());
    assert_eq!(asked.len(), 1);
    assert_eq!(asked[0]["seed"], json!(persona.seed.to_string()));
    assert_eq!(asked[0]["claimed_os"], json!(persona.claimed_os.as_str()));
    assert_eq!(asked[0]["languages"], json!(persona.languages));
    assert_eq!(asked[0]["browser_major"], json!(persona.browser_major));
    assert_eq!(
        asked[0]["screen"],
        json!({
            "min_width": class.width, "max_width": class.width,
            "min_height": class.height, "max_height": class.height,
        })
    );
    // What the sidecar generated is stored whole.
    assert_eq!(persona.fingerprint["seed"], json!(persona.seed.to_string()));
    assert_eq!(
        persona.fingerprint["native"]["hardware_concurrency"],
        json!(persona.hardware_concurrency)
    );
    assert!(
        persona
            .user_agent
            .contains(&persona.browser_major.to_string())
    );
    assert_eq!(harness.reload(&persona).await, persona);

    // A Firefox 156 persona has Kage's own http profile (ADR 0017): it is
    // on the http path, and nothing is missing. A Chrome 155 one is
    // browser-only and the alert says so, once.
    match persona.engine {
        Engine::Firefox => {
            assert_eq!(persona.wreq_profile.as_deref(), Some("firefox_156"));
            assert_eq!(harness.alerts.kinds(), Vec::<AlertKind>::new());
            assert_eq!(harness.manager.directory().len(), 1);
        }
        Engine::Chromium => {
            assert_eq!(persona.wreq_profile, None);
            assert_eq!(harness.alerts.kinds(), [AlertKind::HttpProfileMissing]);
            assert!(harness.manager.directory().is_empty());
        }
    }

    // The record and the events.
    let stored = harness.events_of(&persona).await;
    assert_eq!(stored.len(), 1);
    assert_eq!(stored[0].kind, "persona_generated");
    assert_eq!(stored[0].details["timezone_source"], json!("observed"));
    assert_eq!(stored[0].details["country"], json!("FR"));
    assert!(!stored[0].details.to_string().contains("secret-pass"));
    assert_eq!(
        events.try_recv().unwrap(),
        PersonaEvent::Generated {
            persona: persona.id,
            proxy: proxy.id
        }
    );
    assert_eq!(
        events.try_recv().unwrap(),
        PersonaEvent::Warmed {
            persona: persona.id
        }
    );

    // One persona per proxy: asking again answers with the same one.
    assert_eq!(
        harness.manager.ensure(proxy.id).await.unwrap().unwrap(),
        persona
    );
    assert_eq!(harness.manager.generate(&proxy).await.unwrap(), persona);
    assert_eq!(
        harness
            .sidecar(persona.engine)
            .with(|state| state.generated.len()),
        1
    );

    // No lookup has succeeded yet: the provider's country is the
    // fallback, its primary zone the time zone, and there is no position.
    let unplaced = harness.add_proxy("IT").await;
    let unplaced = harness.probe_ok(unplaced.id, None).await;
    let fallback = harness.manager.ensure(unplaced.id).await.unwrap().unwrap();
    assert_eq!(fallback.country.unwrap().as_str(), "IT");
    assert_eq!(fallback.timezone, "Europe/Rome");
    assert_eq!(fallback.locale, "it-IT");
    assert_eq!(fallback.geolocation, None);
    let generated = &harness.events_of(&fallback).await[0];
    assert_eq!(generated.details["timezone_source"], json!("country"));
    assert_eq!(generated.details["position"], json!(false));
    // Still one alert: the missing profile is said once per engine and
    // major, and both personas may well be of the same engine.
    assert!(harness.alerts.kinds().len() <= 2);
}

/// One pool of twenty proxies, four in each of five countries.
async fn pool_of_twenty(harness: &Harness) -> Vec<Persona> {
    let mut refs = Vec::new();
    for country in COUNTRIES {
        for _ in 0..4 {
            refs.push((harness.provider.add(country), country));
        }
    }
    harness.pool.reconcile().await.unwrap();
    let live = harness.pool.live().await.unwrap();
    let now = harness.clock.now();
    let mut personas = Vec::new();
    for (provider_ref, country) in refs {
        let proxy = live
            .iter()
            .find(|proxy| proxy.provider_ref == provider_ref)
            .unwrap();
        harness
            .probe_ok(proxy.id, Some(capital(country, now)))
            .await;
        personas.push(harness.manager.ensure(proxy.id).await.unwrap().unwrap());
    }
    personas
}

#[tokio::test]
async fn twenty_proxies_get_twenty_personas_in_the_configured_mix_with_varied_hardware() {
    const RUNS: usize = 8;
    let harness = Harness::start().await;
    let mut within_one = 0;
    let mut varied_screens = 0;
    let mut varied_processors = 0;
    let mut all = Vec::new();

    for run in 0..RUNS {
        let personas = pool_of_twenty(&harness).await;
        assert_eq!(personas.len(), 20);
        assert_eq!(
            personas
                .iter()
                .map(|persona| persona.proxy_id)
                .collect::<BTreeSet<_>>()
                .len(),
            20
        );

        // The default mix is 40 % chromium on Linux, 45 % firefox on
        // Windows, 15 % firefox on macOS: 8, 9 and 3 of twenty.
        let counts = tally(
            personas
                .iter()
                .map(|persona| (persona.engine.as_str(), persona.claimed_os.as_str())),
        );
        let got = [
            counts.get(&("chromium", "linux")).copied().unwrap_or(0),
            counts.get(&("firefox", "windows")).copied().unwrap_or(0),
            counts.get(&("firefox", "macos")).copied().unwrap_or(0),
        ];
        assert_eq!(got.iter().sum::<usize>(), 20, "run {run}: {counts:?}");
        let off = got
            .iter()
            .zip([8_usize, 9, 3])
            .map(|(got, want)| got.abs_diff(want))
            .max()
            .unwrap();
        assert!(off <= 2, "run {run}: {got:?}");
        if off <= 1 {
            within_one += 1;
        }

        for country in COUNTRIES {
            let here: Vec<&Persona> = personas
                .iter()
                .filter(|persona| persona.country.unwrap().as_str() == country)
                .collect();
            assert_eq!(here.len(), 4);
            // No country is all one browser.
            let engines: BTreeSet<&str> =
                here.iter().map(|persona| persona.engine.as_str()).collect();
            assert_eq!(engines.len(), 2, "run {run}, {country}");
            // Place and language are the country's.
            for persona in here {
                assert_eq!(persona.timezone, zone_of(country));
                assert!(
                    persona.locale.ends_with(&format!("-{country}")),
                    "{} in {country}",
                    persona.locale
                );
                assert!(persona.geolocation.is_some());
            }
        }

        // Screens come from the tables, each asked for by exact bounds;
        // processors are the generator's own.
        for persona in &personas {
            assert!(
                screen::classes(
                    persona.engine,
                    persona.claimed_os,
                    FirefoxGenerator::CamoufoxJs
                )
                .iter()
                .any(|class| (class.width, class.height)
                    == (persona.screen.width, persona.screen.height)),
                "{:?}",
                persona.screen
            );
        }
        let screens: BTreeSet<(u32, u32)> = personas
            .iter()
            .map(|persona| (persona.screen.width, persona.screen.height))
            .collect();
        if screens.len() >= 3 {
            varied_screens += 1;
        }
        let processors: BTreeSet<u32> = personas
            .iter()
            .map(|persona| persona.hardware_concurrency)
            .collect();
        if processors.len() >= 3 {
            varied_processors += 1;
        }

        // The next run starts from an empty pool.
        for persona in &personas {
            harness
                .manager
                .retire(persona.id, REASON_OPERATOR)
                .await
                .unwrap();
        }
        all.extend(personas);
    }

    // Over repeated runs: nearly always within one persona of the mix,
    // and the shares of all personas together are the configured ones.
    assert!(within_one >= RUNS - 1, "{within_one} of {RUNS} within one");
    assert!(varied_screens >= RUNS - 1, "{varied_screens} of {RUNS}");
    assert!(
        varied_processors >= RUNS - 1,
        "{varied_processors} of {RUNS}"
    );
    let share = |engine: Engine, os: ClaimedOs| {
        let count = all
            .iter()
            .filter(|persona| persona.engine == engine && persona.claimed_os == os)
            .count();
        #[allow(clippy::cast_precision_loss)]
        let share = count as f64 / all.len() as f64;
        share
    };
    assert!((share(Engine::Chromium, ClaimedOs::Linux) - 0.40).abs() < 0.03);
    assert!((share(Engine::Firefox, ClaimedOs::Windows) - 0.45).abs() < 0.03);
    assert!((share(Engine::Firefox, ClaimedOs::Macos) - 0.15).abs() < 0.03);
    // No two personas ever share a seed, a profile directory or a place.
    let seeds: BTreeSet<String> = all.iter().map(|persona| persona.seed.to_string()).collect();
    assert_eq!(seeds.len(), all.len());
    let positions: BTreeSet<String> = all
        .iter()
        .map(|persona| format!("{:?}", persona.geolocation))
        .collect();
    assert_eq!(positions.len(), all.len());
}

#[tokio::test]
async fn a_persona_cools_with_its_proxy_and_follows_its_geo_record() {
    // Failing probes are minutes apart: the session of this test must
    // not end for being idle meanwhile.
    let harness = Harness::start_with(|config| {
        config.sessions.idle_ttl = kage_core::duration::HumanDuration::from_hours(3);
    })
    .await;
    let mut pool_events = harness.pool.subscribe();
    let proxy = harness.healthy_proxy("DE").await;
    harness.pump(&mut pool_events).await;
    let persona = harness
        .store()
        .personas()
        .get_by_proxy(proxy.id)
        .await
        .unwrap()
        .expect("the pool's events generated the persona");
    let mut events = harness.manager.subscribe();
    let key = harness.api_key("caller").await;
    let sessions = harness.manager.sessions();
    let open = sessions
        .open(key, Some(SessionId::new("open").unwrap()), |_| true)
        .await
        .unwrap();
    assert_eq!(open.persona.id, persona.id);

    // The proxy fails into backoff: the persona cools. It gets no new
    // session; the open one goes on.
    harness.fail_into_backoff(proxy.id).await;
    harness.pump(&mut pool_events).await;
    let cooling = harness.reload(&persona).await;
    assert_eq!(cooling.state, PersonaState::Cooling);
    assert_eq!(cooling.cooling_reason, Some(CoolingReason::ProxyBackoff));
    assert!(!cooling.is_ready());
    assert_eq!(
        events.try_recv().unwrap(),
        PersonaEvent::StateChanged {
            persona: persona.id,
            from: PersonaState::Active,
            to: PersonaState::Cooling
        }
    );
    assert!(sessions.open(key, None, |_| true).await.is_err());
    assert!(
        sessions
            .resolve(key, &open.session.id)
            .await
            .unwrap()
            .is_some()
    );
    assert!(matches!(
        harness.manager.route(&cooling).await,
        Err(PersonaError::ProxyNotUsable {
            state: ProxyState::Backoff,
            ..
        })
    ));

    // The proxy answers again: the persona is active again.
    let now = harness.clock.now();
    harness.recover(proxy.id, Some(capital("DE", now))).await;
    harness.pump(&mut pool_events).await;
    let active = harness.reload(&persona).await;
    assert_eq!(active.state, PersonaState::Active);
    assert_eq!(active.cooling_reason, None);
    assert_eq!(
        harness
            .count_events(&persona, "persona_state_changed")
            .await,
        2
    );
    while events.try_recv().is_ok() {}

    // The lookup moves the address to Munich: same country, same zone;
    // the position follows and nothing else does.
    harness.clock.advance(SignedDuration::from_hours(25));
    let now = harness.clock.now();
    harness
        .probe_ok(
            proxy.id,
            Some(geo("DE", "Munich", "Europe/Berlin", "48.1374,11.5755", now)),
        )
        .await;
    harness.pump(&mut pool_events).await;
    let munich = harness.reload(&persona).await;
    assert_eq!(munich.state, PersonaState::Active);
    assert_eq!(munich.timezone, "Europe/Berlin");
    assert_eq!(munich.locale, persona.locale);
    assert_eq!(munich.languages, persona.languages);
    assert!((munich.geolocation.unwrap().latitude - 48.1374).abs() < 0.05);
    assert_eq!(
        events.try_recv().unwrap(),
        PersonaEvent::GeoUpdated {
            persona: persona.id,
            change: GeoChange::Place
        }
    );
    let moved = harness.events_of(&persona).await;
    let moved = moved.last().unwrap();
    assert_eq!(moved.kind, "persona_geo_updated");
    assert_eq!(moved.severity.as_str(), "info");
    assert_eq!(moved.details["change"], json!("place"));

    // The lookup moves it across a border: time zone, position, locale
    // and languages follow, the event is a warning, and the persona cools
    // until a self-test passes. What makes the persona never changes.
    harness.clock.advance(SignedDuration::from_hours(25));
    let now = harness.clock.now();
    harness
        .probe_ok(
            proxy.id,
            Some(geo("IT", "Milan", "Europe/Rome", "45.4643,9.1895", now)),
        )
        .await;
    harness.pump(&mut pool_events).await;
    let milan = harness.reload(&persona).await;
    assert_eq!(milan.country.unwrap().as_str(), "IT");
    assert_eq!(milan.timezone, "Europe/Rome");
    assert_eq!(milan.locale, "it-IT");
    assert_eq!(milan.languages, ["it-IT", "it", "en-US", "en"]);
    assert!((milan.geolocation.unwrap().longitude - 9.1895).abs() < 0.07);
    assert_eq!(milan.state, PersonaState::Cooling);
    assert_eq!(milan.cooling_reason, Some(CoolingReason::GeoChanged));
    assert_eq!(
        (
            milan.seed,
            &milan.fingerprint,
            milan.screen,
            &milan.profile_dir
        ),
        (
            persona.seed,
            &persona.fingerprint,
            persona.screen,
            &persona.profile_dir
        )
    );
    assert_eq!(
        events.try_recv().unwrap(),
        PersonaEvent::GeoUpdated {
            persona: persona.id,
            change: GeoChange::Identity
        }
    );
    let crossed = harness.events_of(&persona).await;
    let crossed = crossed
        .iter()
        .rev()
        .find(|event| event.kind == "persona_geo_updated")
        .unwrap();
    assert_eq!(crossed.severity.as_str(), "warning");
    assert_eq!(crossed.details["from"]["locale"], json!("de-DE"));
    assert_eq!(crossed.details["to"]["locale"], json!("it-IT"));
    assert_eq!(crossed.details["cooling"], json!("geo_changed"));

    // The proxy coming and going does not end that cooling.
    harness.fail_into_backoff(proxy.id).await;
    harness.pump(&mut pool_events).await;
    let now = harness.clock.now();
    harness
        .recover(
            proxy.id,
            Some(geo("IT", "Milan", "Europe/Rome", "45.4643,9.1895", now)),
        )
        .await;
    harness.pump(&mut pool_events).await;
    assert!(
        harness
            .pool
            .get(proxy.id)
            .await
            .unwrap()
            .unwrap()
            .state
            .is_usable()
    );
    let still = harness.reload(&persona).await;
    assert_eq!(still.state, PersonaState::Cooling);
    assert_eq!(still.cooling_reason, Some(CoolingReason::GeoChanged));
}

/// An asset as a persona's http path remembers it.
fn remembered(url: &str) -> HttpAsset {
    HttpAsset {
        url: url.to_owned(),
        host: "shop.example".to_owned(),
        etag: Some("\"1\"".to_owned()),
        last_modified: None,
        fresh_until: None,
        policy: String::new(),
        varied_by: None,
        stored_at: jiff::Timestamp::now(),
    }
}

/// A persona whose retirement was cut off before its deletions, with rows of
/// its http path left (F26): the sweep deletes them, and leaves a live
/// persona's.
#[tokio::test]
async fn the_sweep_deletes_what_a_retired_personas_http_path_still_remembers() {
    let harness = Harness::with(149, 151, |_| {}).await;
    let assets = harness.store().http_assets();
    let asset = remembered("https://shop.example/a.js");
    let (_, cut_off) = harness.persona("DE").await;
    let (_, live) = harness.persona("IT").await;
    for owner in [&cut_off, &live] {
        let saved = assets
            .save(owner.id, owner.proxy_id, std::slice::from_ref(&asset), &[])
            .await;
        assert!(saved.unwrap());
    }
    harness
        .store()
        .personas()
        .modify(cut_off.id, |persona| {
            persona.state = PersonaState::Retired;
            persona.retired_at = Some(harness.clock.now());
        })
        .await
        .unwrap();
    harness.manager.archive_due().await.unwrap();
    assert_eq!(assets.count(cut_off.id).await.unwrap(), 0);
    assert_eq!(assets.count(live.id).await.unwrap(), 1);
}

/// So it does with its http cookies, where the database went away between the
/// end of the persona and their removal.
#[tokio::test]
async fn the_sweep_deletes_the_http_cookies_a_retired_persona_still_has() {
    let harness = Harness::with(149, 151, |_| {}).await;
    let cookies = harness.store().http_cookies();
    let cookie = HttpCookie {
        domain: "shop.example".to_owned(),
        host_only: true,
        path: "/".to_owned(),
        name: "sid".to_owned(),
        value: "1".to_owned(),
        secure: true,
        http_only: true,
        same_site: None,
        expires_at: None,
        created_at: harness.clock.now(),
        last_used_at: harness.clock.now(),
    };
    let (_, gone) = harness.persona("DE").await;
    let (_, live) = harness.persona("IT").await;
    for owner in [&gone, &live] {
        let jar = std::slice::from_ref(&cookie);
        let saved = cookies.replace(owner.proxy_id, Some(owner.id), jar).await;
        saved.unwrap();
    }
    // The deletion at the retirement fails once.
    sqlx::raw_sql(
        "CREATE SEQUENCE asked;
         CREATE FUNCTION away() RETURNS trigger LANGUAGE plpgsql AS $$
         BEGIN
             IF nextval('asked') = 1 THEN
                 RAISE EXCEPTION 'not now' USING ERRCODE = '57P03';
             END IF;
             RETURN NULL;
         END $$;
         CREATE TRIGGER away BEFORE DELETE ON http_cookies
             FOR EACH STATEMENT EXECUTE FUNCTION away();",
    )
    .execute(harness.store().pool())
    .await
    .unwrap();
    let retired = harness.manager.retire(gone.id, REASON_OPERATOR).await;
    retired.unwrap_err();
    assert_eq!(cookies.count(gone.proxy_id).await.unwrap(), 1);

    harness.manager.archive_due().await.unwrap();

    assert_eq!(cookies.count(gone.proxy_id).await.unwrap(), 0);
    assert_eq!(cookies.count(live.proxy_id).await.unwrap(), 1);
}

#[tokio::test]
async fn replacing_a_proxy_retires_its_persona_and_its_profile_is_archived_then_deleted() {
    let harness = Harness::with(149, 151, |_| {}).await;
    let mut pool_events = harness.pool.subscribe();
    let old_proxy = harness.healthy_proxy("DE").await;
    let keep_proxy = harness.healthy_proxy("FR").await;
    harness.pump(&mut pool_events).await;
    let personas = harness.store().personas();
    let old = personas.get_by_proxy(old_proxy.id).await.unwrap().unwrap();
    let kept = personas.get_by_proxy(keep_proxy.id).await.unwrap().unwrap();
    // These engines have emulation profiles: the personas are on the
    // http path and in the probe's directory.
    assert!(old.wreq_profile.is_some());
    assert_eq!(
        harness
            .manager
            .directory()
            .spec(old_proxy.id)
            .unwrap()
            .persona,
        Some(old.id)
    );

    // What the old persona leaves behind: a session, http cookies, state
    // on a domain, and a browser profile on the volume.
    let key = harness.api_key("caller").await;
    let sessions = harness.manager.sessions();
    let session = sessions
        .open(key, Some(SessionId::new("old").unwrap()), |persona| {
            persona.id == old.id
        })
        .await
        .unwrap();
    let (_, endpoint) = harness.manager.route(&old).await.unwrap();
    let spec = kage_persona::identity::http_spec(&old).unwrap();
    let client = harness.http.client(&spec, &endpoint).await.unwrap();
    client.jar().store(
        &"https://shop.example/".parse().unwrap(),
        "sid=old-persona; Path=/; Max-Age=86400",
        jiff::Timestamp::now(),
    );
    client.persist().await;
    let cookies = harness.store().http_cookies();
    assert_eq!(cookies.count(old_proxy.id).await.unwrap(), 1);
    // What its http path remembers of a site's assets (F26), and the same
    // of a persona that stays.
    let assets = harness.store().http_assets();
    let asset = remembered("https://shop.example/a.js");
    for (owner, proxy) in [(old.id, old_proxy.id), (kept.id, kept.proxy_id)] {
        assert!(
            assets
                .save(owner, proxy, std::slice::from_ref(&asset), &[])
                .await
                .unwrap()
        );
    }
    harness
        .manager
        .domains()
        .record_request(&old, "shop.example")
        .await
        .unwrap();
    let profile = harness.in_volume(&old.profile_dir);
    std::fs::create_dir_all(profile.join("storage")).unwrap();
    std::fs::write(profile.join("storage").join("cookies.sqlite"), b"profile").unwrap();

    // The provider swaps the address: the old one is gone from its list
    // and a new one is there.
    harness.provider.remove(&old_proxy.provider_ref);
    let new_ref = harness.provider.add("DE");
    harness.pool.reconcile().await.unwrap();
    let seen = harness.pump(&mut pool_events).await;
    assert!(seen.iter().any(|event| matches!(
        event,
        kage_proxy::PoolEvent::StateChanged { proxy, to: ProxyState::Retired, .. }
            if *proxy == old_proxy.id
    )));

    // The persona is retired with it; its session has ended and its
    // cookies are deleted at once.
    let retired = harness.reload(&old).await;
    assert_eq!(retired.state, PersonaState::Retired);
    assert_eq!(retired.retired_at, Some(harness.clock.now()));
    assert_eq!(retired.retire_reason.as_deref(), Some(REASON_PROXY_RETIRED));
    assert_eq!(
        sessions.resolve(key, &session.session.id).await.unwrap(),
        None
    );
    assert_eq!(cookies.count(old_proxy.id).await.unwrap(), 0);
    assert_eq!(harness.manager.directory().spec(old_proxy.id), None);
    let event = harness.events_of(&old).await;
    let event = event.last().unwrap();
    assert_eq!(event.kind, "persona_retired");
    assert_eq!(event.details["sessions_ended"], json!(1));
    assert_eq!(event.details["http_cookies_deleted"], json!(1));
    assert_eq!(event.details["http_assets_deleted"], json!(1));
    assert_eq!(assets.count(old.id).await.unwrap(), 0);
    assert_eq!(assets.count(kept.id).await.unwrap(), 1);
    assert!(matches!(
        harness.manager.route(&retired).await,
        Err(PersonaError::Retired(id)) if id == old.id
    ));
    // The other persona is untouched.
    assert_eq!(harness.reload(&kept).await, kept);

    // The replacement gets a new persona once it is usable, and it
    // inherits nothing.
    let new_proxy = harness
        .pool
        .live()
        .await
        .unwrap()
        .into_iter()
        .find(|proxy| proxy.provider_ref == new_ref)
        .unwrap();
    assert_eq!(personas.get_by_proxy(new_proxy.id).await.unwrap(), None);
    let now = harness.clock.now();
    harness
        .probe_ok(new_proxy.id, Some(capital("DE", now)))
        .await;
    harness.pump(&mut pool_events).await;
    let new = personas.get_by_proxy(new_proxy.id).await.unwrap().unwrap();
    assert_ne!(new.id, old.id);
    assert_ne!(new.seed, old.seed);
    assert_ne!(new.profile_dir, old.profile_dir);
    assert_ne!(new.fingerprint, old.fingerprint);
    assert_eq!(cookies.count(new_proxy.id).await.unwrap(), 0);
    assert_eq!(
        harness
            .store()
            .persona_domain_state()
            .list_for_persona(new.id)
            .await
            .unwrap(),
        []
    );
    assert_eq!(personas.list_live().await.unwrap().len(), 2);

    // The profile stays where it is while a browser may still have it
    // open, and is archived ten minutes after the retirement.
    assert_eq!(harness.manager.archive_due().await.unwrap(), (0, 0));
    harness.clock.advance(SignedDuration::from_mins(9));
    assert_eq!(harness.manager.archive_due().await.unwrap(), (0, 0));
    assert!(profile.exists());
    harness.clock.advance(SignedDuration::from_mins(2));
    assert_eq!(harness.manager.archive_due().await.unwrap(), (1, 0));
    let archive = harness.in_volume(&persona::archive_dir(old.id));
    assert!(!profile.exists());
    assert_eq!(
        std::fs::read(archive.join("storage").join("cookies.sqlite")).unwrap(),
        b"profile"
    );
    let description = std::fs::read_to_string(archive.join("persona.json")).unwrap();
    let described: serde_json::Value = serde_json::from_str(&description).unwrap();
    assert_eq!(described["persona_id"], json!(old.id));
    assert_eq!(described["proxy_id"], json!(old_proxy.id));
    assert_eq!(described["proxy"], json!("127.0.0.1:9"));
    assert_eq!(described["engine"], json!(old.engine.as_str()));
    assert_eq!(described["retire_reason"], json!(REASON_PROXY_RETIRED));
    // The address, never the login.
    assert!(!description.contains("secret-pass"), "{description}");
    assert!(!description.contains("user-"), "{description}");
    let archived = harness.reload(&old).await;
    assert_eq!(archived.profile_archived_at, Some(harness.clock.now()));
    assert_eq!(archived.profile_archive, Some(persona::archive_dir(old.id)));
    assert_eq!(archived.profile_deleted_at, None);
    // Archiving happens once.
    assert_eq!(harness.manager.archive_due().await.unwrap(), (0, 0));

    // The archive is kept for the retention and then removed whole.
    harness.clock.advance(SignedDuration::from_hours(6 * 24));
    assert_eq!(harness.manager.archive_due().await.unwrap(), (0, 0));
    assert!(archive.exists());
    harness
        .clock
        .advance(SignedDuration::from_hours(24) + SignedDuration::from_mins(1));
    assert_eq!(harness.manager.archive_due().await.unwrap(), (0, 1));
    assert!(!archive.exists());
    let deleted = harness.reload(&old).await;
    assert_eq!(deleted.profile_deleted_at, Some(harness.clock.now()));
    assert_eq!(harness.manager.archive_due().await.unwrap(), (0, 0));
    assert_eq!(
        harness.count_events(&old, "persona_profile_archived").await,
        1
    );
    assert_eq!(
        harness.count_events(&old, "persona_profile_deleted").await,
        1
    );

    // The row, its fingerprint and what it did on a domain stay.
    assert_eq!(deleted.fingerprint, old.fingerprint);
    assert_eq!(
        harness
            .store()
            .persona_domain_state()
            .list_for_persona(old.id)
            .await
            .unwrap()
            .len(),
        1
    );
    // The live personas' profiles were never touched.
    assert_eq!(harness.reload(&new).await.profile_archived_at, None);
}

#[tokio::test]
async fn an_operator_retires_and_regenerates_and_the_sweep_catches_what_events_missed() {
    let harness = Harness::start().await;
    let (proxy, first) = harness.persona("GB").await;

    // Regenerate: the old persona is retired, the proxy gets a new one.
    let second = harness.manager.regenerate(first.id).await.unwrap();
    assert_ne!(second.id, first.id);
    assert_eq!(second.proxy_id, proxy.id);
    assert_eq!(second.state, PersonaState::Active);
    let retired = harness.reload(&first).await;
    assert_eq!(retired.state, PersonaState::Retired);
    assert_eq!(retired.retire_reason.as_deref(), Some(REASON_REGENERATED));
    // A retired persona is not regenerated again, an unknown one neither.
    assert!(matches!(
        harness.manager.regenerate(first.id).await,
        Err(PersonaError::Retired(id)) if id == first.id
    ));
    let nobody = PersonaId::new();
    assert!(matches!(
        harness.manager.regenerate(nobody).await,
        Err(PersonaError::NotFound(id)) if id == nobody
    ));
    assert!(matches!(
        harness.manager.retire(nobody, REASON_OPERATOR).await,
        Err(PersonaError::NotFound(_))
    ));

    // While the proxy cannot carry traffic nothing is regenerated, and
    // nothing is retired for it.
    harness.fail_into_backoff(proxy.id).await;
    assert!(matches!(
        harness.manager.regenerate(second.id).await,
        Err(PersonaError::ProxyNotUsable { .. })
    ));
    assert!(harness.reload(&second).await.is_live());

    // Retire by hand: final, and saying it twice changes nothing.
    let gone = harness
        .manager
        .retire(second.id, REASON_OPERATOR)
        .await
        .unwrap();
    assert_eq!(gone.state, PersonaState::Retired);
    assert_eq!(gone.retire_reason.as_deref(), Some(REASON_OPERATOR));
    let again = harness
        .manager
        .retire(second.id, "something else")
        .await
        .unwrap();
    assert_eq!(again, gone);
    assert_eq!(harness.count_events(&second, "persona_retired").await, 1);

    // Nothing announced any of the following; the sweep finds it in the
    // store. The proxy without a persona gets one once it is usable.
    let report = harness.manager.sweep().await;
    assert_eq!(report.reconcile.generated, []);
    let now = harness.clock.now();
    harness.recover(proxy.id, Some(capital("GB", now))).await;
    let other = harness.healthy_proxy("FR").await;
    let report = harness.manager.sweep().await;
    assert_eq!(report.reconcile.generated.len(), 2);
    assert_eq!(report.reconcile.failed, []);
    let third = harness
        .store()
        .personas()
        .get_by_proxy(proxy.id)
        .await
        .unwrap()
        .unwrap();
    let fourth = harness
        .store()
        .personas()
        .get_by_proxy(other.id)
        .await
        .unwrap()
        .unwrap();

    // A proxy that went into backoff unseen cools its persona, and one
    // that left the pool unseen retires its persona.
    harness.fail_into_backoff(proxy.id).await;
    harness.provider.remove(&other.provider_ref);
    harness.provider.add("FR");
    harness.pool.reconcile().await.unwrap();
    let report = harness.manager.sweep().await;
    assert_eq!(report.reconcile.retired, [fourth.id]);
    assert_eq!(harness.reload(&third).await.state, PersonaState::Cooling);
    assert_eq!(harness.reload(&fourth).await.state, PersonaState::Retired);

    // Where the volume is out of reach nothing is archived, and the row
    // says so instead of waiting for ever.
    // (The first persona never had a profile on the volume: the same.)
    let never_opened = harness.reload(&first).await;
    assert!(never_opened.profile_archived_at.is_some());
    assert_eq!(never_opened.profile_archive, None);
    std::fs::remove_dir_all(harness.volume.path()).unwrap();
    harness.clock.advance(SignedDuration::from_mins(11));
    let report = harness.manager.sweep().await;
    assert_eq!((report.archived, report.deleted), (0, 0));
    let unarchived = harness.reload(&fourth).await;
    assert_eq!(unarchived.profile_archived_at, Some(harness.clock.now()));
    assert_eq!(unarchived.profile_archive, None);
    assert_eq!(unarchived.profile_deleted_at, None);
    harness.clock.advance(SignedDuration::from_hours(8 * 24));
    let report = harness.manager.sweep().await;
    assert_eq!((report.archived, report.deleted), (0, 0));
    assert_eq!(
        harness.reload(&fourth).await.profile_deleted_at,
        Some(harness.clock.now())
    );
}

#[tokio::test]
async fn a_persona_that_cannot_be_generated_raises_an_alert_and_is_tried_again() {
    let harness = Harness::start().await;
    // Only firefox on Windows: every generation asks the firefox sidecar.
    let config = {
        let mut config = harness.config.clone();
        config.personas.mix = vec![MixEntry {
            engine: Engine::Firefox,
            os: ClaimedOs::Windows,
            weight: 1,
        }];
        config
    };
    let manager = PersonaManager::new(PersonaParts {
        store: harness.store().clone(),
        pool: harness.pool.clone(),
        sidecars: Sidecars::from_config(&config).unwrap(),
        http: harness.http.clone(),
        alerts: harness.alerts.clone(),
        config: config.clone(),
        echo_trust_anchor: None,
    })
    .unwrap();
    let failures = || {
        harness
            .alerts
            .alerts()
            .into_iter()
            .filter(|alert| alert.kind == AlertKind::PersonaGenerationFailed)
            .collect::<Vec<_>>()
    };
    let proxy = harness.healthy_proxy("DE").await;

    // The container is full: time may cure that, so two failures are
    // only logged and the third raises the alert, once.
    harness.firefox.with(|state| {
        state.refuse_generate = Some((
            503,
            json!({ "code": "context_limit", "message": "this container already runs 3 contexts" }),
        ));
    });
    for expected in [0, 0, 1, 1] {
        let error = manager.ensure(proxy.id).await.unwrap_err();
        assert!(error.is_transient(), "{error}");
        assert_eq!(failures().len(), expected);
    }
    let alert = &failures()[0];
    assert_eq!(alert.subject, Some(proxy.id.as_uuid()));
    assert!(alert.message.contains(&proxy.id.to_string()));
    let report = manager.reconcile().await.unwrap();
    assert_eq!(report.failed, [proxy.id]);
    assert_eq!(report.generated, []);
    assert_eq!(
        harness
            .store()
            .personas()
            .get_by_proxy(proxy.id)
            .await
            .unwrap(),
        None
    );

    // The sidecar answers again: the persona exists and a later failure
    // would be said again.
    harness.firefox.with(|state| state.refuse_generate = None);
    let persona = manager.ensure(proxy.id).await.unwrap().unwrap();
    assert_eq!(
        (persona.engine, persona.claimed_os),
        (Engine::Firefox, ClaimedOs::Windows)
    );

    // A sidecar that generates something else than it was asked for is
    // not a matter of time: the alert is raised at once and nothing is
    // stored.
    let second = harness.healthy_proxy("DE").await;
    harness.firefox.with(|state| state.wrong_seed = true);
    let error = manager.ensure(second.id).await.unwrap_err();
    assert!(
        matches!(&error, PersonaError::Generation { engine: Engine::Firefox, reason } if reason.contains("another seed")),
        "{error}"
    );
    assert!(!error.is_transient());
    assert_eq!(failures().len(), 2);
    assert_eq!(
        harness
            .store()
            .personas()
            .get_by_proxy(second.id)
            .await
            .unwrap(),
        None
    );

    // A mix no persona can be drawn from is refused before anything
    // runs: a chromium persona claims the system its Chrome runs on.
    let mut cross = config.clone();
    cross.personas.mix = vec![MixEntry {
        engine: Engine::Chromium,
        os: ClaimedOs::Windows,
        weight: 1,
    }];
    let refused = PersonaManager::new(PersonaParts {
        store: harness.store().clone(),
        pool: harness.pool.clone(),
        sidecars: Sidecars::from_config(&cross).unwrap(),
        http: harness.http.clone(),
        alerts: harness.alerts.clone(),
        config: cross,
        echo_trust_anchor: None,
    });
    assert!(
        matches!(&refused, Err(PersonaError::Mix(reason)) if reason.contains("chromium")),
        "{refused:?}"
    );
}

/// Waits for something the running manager does in its own time.
async fn eventually<T, F, Fut>(what: &str, mut check: F) -> T
where
    F: FnMut() -> Fut,
    Fut: Future<Output = Option<T>>,
{
    for _ in 0..200 {
        if let Some(found) = check().await {
            return found;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("never happened: {what}");
}

#[tokio::test]
async fn the_manager_follows_the_pool_until_it_is_told_to_stop() {
    let harness = Harness::with(149, 151, |config| {
        config.personas.sweep_interval = kage_core::duration::HumanDuration::from_secs(3600);
    })
    .await;
    // A persona from before this start: the directory is filled from the
    // store before anything is probed.
    let (before_proxy, before) = harness.persona("AT").await;
    let fresh = PersonaManager::new(PersonaParts {
        store: harness.store().clone(),
        pool: harness.pool.clone(),
        sidecars: Sidecars::from_config(&harness.config).unwrap(),
        http: harness.http.clone(),
        alerts: harness.alerts.clone(),
        config: harness.config.clone(),
        echo_trust_anchor: None,
    })
    .unwrap();
    let manager = std::sync::Arc::new(fresh);
    assert!(manager.directory().is_empty());
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let running = tokio::spawn(manager.clone().run(async move {
        let _ = stopped.await;
    }));

    eventually("the stored persona is in the directory", || async {
        manager
            .directory()
            .spec(before_proxy.id)
            .filter(|spec| spec.persona == Some(before.id))
    })
    .await;

    // A proxy becomes healthy while the manager runs.
    let proxy = harness.healthy_proxy("DE").await;
    let persona = eventually("a persona for the new proxy", || async {
        harness
            .store()
            .personas()
            .get_by_proxy(proxy.id)
            .await
            .unwrap()
    })
    .await;
    // The manager stores the persona, then records it in the directory; the
    // test may look between the two (F206). Only the health probes read the
    // directory, and a probe in that moment presents as one a moment before
    // the persona existed; a request reads the store.
    eventually("the new persona is in the directory", || async {
        manager.directory().spec(proxy.id)
    })
    .await;

    // The provider swaps it.
    harness.provider.remove(&proxy.provider_ref);
    harness.provider.add("DE");
    harness.pool.reconcile().await.unwrap();
    eventually("the persona is retired with its proxy", || async {
        let stored = harness.reload(&persona).await;
        (stored.state == PersonaState::Retired).then_some(())
    })
    .await;
    eventually("no probe presents as the retired persona", || async {
        manager.directory().spec(proxy.id).is_none().then_some(())
    })
    .await;

    stop.send(()).unwrap();
    tokio::time::timeout(Duration::from_secs(5), running)
        .await
        .expect("the manager stops when told to")
        .unwrap();
}

/// A manager on a harness's store, pool and sidecars, as the server has one
/// after a restart with another configuration.
fn restarted(harness: &Harness, change: impl FnOnce(&mut Config)) -> PersonaManager {
    let mut config = harness.config.clone();
    change(&mut config);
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

/// A configuration whose personas are all Firefox on Windows, by `generator`.
fn firefox_by(generator: FirefoxGenerator) -> impl Fn(&mut Config) {
    move |config| {
        config.engines.firefox.generator = generator;
        config.personas.mix = vec![MixEntry {
            engine: Engine::Firefox,
            os: ClaimedOs::Windows,
            weight: 100,
        }];
    }
}

/// ADR 0019: the setting is asked for new personas only. The sidecar is told
/// of the second generator and never of the first, the screen comes from
/// that generator's own table, and the tables' version says who drew it.
#[tokio::test]
async fn the_generator_that_is_set_draws_new_personas_and_changes_no_other() {
    let harness = Harness::start_with(firefox_by(FirefoxGenerator::CamoufoxJs)).await;
    let (_, old) = harness.persona("AT").await;
    assert_eq!(old.tables_version, "v1");

    let switched = restarted(&harness, firefox_by(FirefoxGenerator::Camoufox));
    let kept = switched.ensure(old.proxy_id).await.unwrap().unwrap();
    assert_eq!((kept.id, &kept.fingerprint), (old.id, &old.fingerprint));

    for _ in 0..6 {
        let proxy = harness.healthy_proxy("DE").await;
        let new = switched.ensure(proxy.id).await.unwrap().unwrap();
        assert_eq!(new.tables_version, "camoufox-v1");
        let class = screen::draw(
            new.engine,
            new.claimed_os,
            FirefoxGenerator::Camoufox,
            &new.seed,
        )
        .unwrap();
        assert_eq!(
            (new.screen.width, new.screen.height),
            (class.width, class.height)
        );
    }
    let asked = harness.firefox.with(|state| state.generated.clone());
    assert_eq!(asked.len(), 7);
    assert_eq!(asked[0]["generator"], "camoufox-js");
    assert!(
        asked[1..]
            .iter()
            .all(|request| request["generator"] == json!("camoufox"))
    );

    // Replaced because the operator asked for another one, it is a new
    // persona like any: the setting decides.
    switched.regenerate(old.id).await.unwrap();
    let replaced = harness
        .store()
        .personas()
        .get_by_proxy(old.proxy_id)
        .await
        .unwrap()
        .unwrap();
    assert_ne!(replaced.id, old.id);
    assert_eq!(replaced.tables_version, "camoufox-v1");
}

/// ADR 0019: the second generator makes no macOS persona. One that is asked
/// for while it is set is the first generator's, and its record says so.
#[tokio::test]
async fn a_macos_persona_is_the_first_generators_whatever_is_set() {
    let harness = Harness::start_with(|config| {
        firefox_by(FirefoxGenerator::Camoufox)(config);
        config.personas.mix[0].os = ClaimedOs::Macos;
    })
    .await;
    let (_, persona) = harness.persona("DE").await;
    assert_eq!(persona.claimed_os, ClaimedOs::Macos);
    assert_eq!(persona.tables_version, "v1");
    let class = screen::draw(
        persona.engine,
        persona.claimed_os,
        FirefoxGenerator::CamoufoxJs,
        &persona.seed,
    )
    .unwrap();
    assert_eq!(
        (persona.screen.width, persona.screen.height),
        (class.width, class.height)
    );
    let asked = harness.firefox.with(|state| state.generated.clone());
    assert_eq!(asked.len(), 1);
    assert_eq!(asked[0]["generator"], "camoufox-js");
}

/// The planning rule of F63: a persona made again because its declared
/// country or locale was corrected keeps its own generator, in both
/// directions, and again when it is corrected again.
#[tokio::test]
async fn a_corrected_persona_keeps_its_generator_whatever_is_set() {
    for (own, set) in [
        (FirefoxGenerator::CamoufoxJs, FirefoxGenerator::Camoufox),
        (FirefoxGenerator::Camoufox, FirefoxGenerator::CamoufoxJs),
    ] {
        let harness = Harness::declared(firefox_by(own)).await;
        let vienna = harness
            .provider
            .add_declared(Some("AT"), Some("de-AT"), None);
        harness.pool.reconcile().await.unwrap();
        let proxy = entry(&harness, &vienna).await;
        harness.probe_ok(proxy.id, None).await;
        let mut before = harness.manager.ensure(proxy.id).await.unwrap().unwrap();
        assert_eq!(before.tables_version, own.tables_version());

        let switched = restarted(&harness, firefox_by(set));
        // Another proxy's persona, made by the generator that is set and
        // retired later than this one's, says nothing about this one.
        let elsewhere = harness.provider.add_declared(Some("DE"), None, None);
        harness.pool.reconcile().await.unwrap();
        let other = entry(&harness, &elsewhere).await;
        harness.probe_ok(other.id, None).await;
        let stranger = switched.ensure(other.id).await.unwrap().unwrap();
        assert_eq!(stranger.tables_version, set.tables_version());
        harness
            .store()
            .personas()
            .modify(stranger.id, |stored| {
                stored.state = PersonaState::Retired;
                stored.retired_at = Some(jiff::Timestamp::now() + SignedDuration::from_hours(24));
                stored.retire_reason = Some("declaration_changed".to_owned());
            })
            .await
            .unwrap();
        for (country, locale) in [("FR", "fr-FR"), ("IT", "it-IT")] {
            harness.provider.change(&vienna, |entry| {
                entry.country = country.parse().ok();
                entry.locale = None;
            });
            harness.pool.reconcile().await.unwrap();
            let after = switched.ensure(proxy.id).await.unwrap().unwrap();
            assert_ne!(after.id, before.id);
            assert_eq!(after.locale, locale);
            assert_eq!(after.tables_version, own.tables_version(), "{country}");
            before = after;
        }
        let last = harness
            .firefox
            .with(|state| state.generated.last().cloned())
            .unwrap();
        assert_eq!(
            last["generator"],
            match own {
                FirefoxGenerator::Camoufox => "camoufox",
                FirefoxGenerator::CamoufoxJs => "camoufox-js",
            }
        );
        // Replaced because the operator asked for another one, it follows
        // the setting, though the last one that went was a corrected one.
        let replaced = switched.regenerate(before.id).await.unwrap();
        assert_eq!(replaced.tables_version, set.tables_version());
    }
}

/// F563: `regenerate` retired the old persona first, so a call that failed
/// left the proxy with none.
#[tokio::test]
async fn a_persona_stays_until_the_one_that_replaces_it_was_generated() {
    let harness = Harness::start_with(firefox_by(FirefoxGenerator::CamoufoxJs)).await;
    let (proxy, old) = harness.persona("DE").await;

    // The sidecar has no room, then it generates something else than it was
    // asked for.
    harness.firefox.with(|state| {
        state.refuse_generate = Some((
            503,
            json!({ "code": "context_limit", "message": "this container already runs 3 contexts" }),
        ));
    });
    assert!(matches!(
        harness.manager.regenerate(old.id).await,
        Err(PersonaError::Browser(_))
    ));
    harness.firefox.with(|state| {
        state.refuse_generate = None;
        state.wrong_seed = true;
    });
    assert!(matches!(
        harness.manager.regenerate(old.id).await,
        Err(PersonaError::Generation { .. })
    ));
    assert_eq!(harness.reload(&old).await, old);
    assert_eq!(harness.count_events(&old, "persona_retired").await, 0);

    harness.firefox.with(|state| state.wrong_seed = false);
    let new = harness.manager.regenerate(old.id).await.unwrap();
    assert_eq!(new.proxy_id, proxy.id);
    assert_eq!(harness.reload(&new).await, new);
    assert_eq!(
        harness.reload(&old).await.retire_reason.as_deref(),
        Some(REASON_REGENERATED)
    );
    assert_eq!(harness.count_events(&old, "persona_retired").await, 1);
}

/// The persona that goes is not counted when the one in its place is drawn:
/// of two personas, one of each engine, the new one has the engine of the one
/// it replaces.
#[tokio::test]
async fn a_replaced_persona_leaves_its_place_in_the_mix() {
    let harness = Harness::start_with(|config| {
        config.personas.mix = [
            (Engine::Chromium, ClaimedOs::Linux),
            (Engine::Firefox, ClaimedOs::Windows),
        ]
        .map(|(engine, os)| MixEntry {
            engine,
            os,
            weight: 50,
        })
        .to_vec();
    })
    .await;
    let (_, mut persona) = harness.persona("DE").await;
    let (_, other) = harness.persona("DE").await;
    assert_ne!(persona.engine, other.engine);
    for _ in 0..12 {
        persona = harness.manager.regenerate(persona.id).await.unwrap();
        assert_ne!(persona.engine, other.engine);
    }
}

/// The one exception (ADR 0019): made again as a macOS persona, which the
/// second generator does not make, it is the first one's.
#[tokio::test]
async fn a_corrected_persona_that_claims_macos_now_is_the_first_generators() {
    let second = firefox_by(FirefoxGenerator::Camoufox);
    let harness = Harness::declared(&second).await;
    let vienna = harness
        .provider
        .add_declared(Some("AT"), Some("de-AT"), None);
    harness.pool.reconcile().await.unwrap();
    let proxy = entry(&harness, &vienna).await;
    harness.probe_ok(proxy.id, None).await;
    let before = harness.manager.ensure(proxy.id).await.unwrap().unwrap();
    assert_eq!(before.tables_version, "camoufox-v1");

    let switched = restarted(&harness, |config| {
        second(config);
        config.personas.mix[0].os = ClaimedOs::Macos;
    });
    harness.provider.change(&vienna, |entry| {
        entry.country = "FR".parse().ok();
        entry.locale = None;
    });
    harness.pool.reconcile().await.unwrap();
    let after = switched.ensure(proxy.id).await.unwrap().unwrap();
    assert_ne!(after.id, before.id);
    assert_eq!(after.claimed_os, ClaimedOs::Macos);
    assert_eq!(after.tables_version, "v1");
}

/// The stored proxy of the declared list's entry `provider_ref`.
async fn entry(harness: &Harness, provider_ref: &str) -> kage_core::domain::Proxy {
    harness
        .pool
        .live()
        .await
        .unwrap()
        .into_iter()
        .find(|proxy| proxy.provider_ref == provider_ref)
        .expect("the entry was adopted")
}

/// ADR 0013 and the acceptance of M15: a declared list makes personas of
/// what it declares: the country, the locale (or the country's language)
/// with the browser's own list for it, and the zone; an entry without a
/// country is a plain exit and gets none; a lookup that disagrees is a
/// mismatch, alerted, the proxy degraded, the identity kept; a corrected
/// identity is a new persona, a corrected zone the same one moved.
#[tokio::test]
async fn a_declared_list_makes_personas_of_what_it_declares() {
    let harness = Harness::declared(|_| {}).await;
    let provider = &harness.provider;
    let vienna = provider.add_declared(Some("AT"), Some("de-AT"), None);
    let geneva = provider.add_declared(Some("CH"), Some("fr-CH"), Some("Europe/Zurich"));
    let chicago = provider.add_declared(Some("US"), None, Some("America/Chicago"));
    let plain = provider.add_declared(None, None, None);
    harness.pool.reconcile().await.unwrap();
    let mut personas = Vec::new();
    for (provider_ref, country, locale, zone) in [
        (&vienna, "AT", "de-AT", "Europe/Vienna"),
        (&geneva, "CH", "fr-CH", "Europe/Zurich"),
        (&chicago, "US", "en-US", "America/Chicago"),
    ] {
        let proxy = entry(&harness, provider_ref).await;
        harness.probe_ok(proxy.id, None).await;
        let persona = harness.manager.ensure(proxy.id).await.unwrap().unwrap();
        assert_eq!(
            persona
                .country
                .map(|country| country.to_string())
                .as_deref(),
            Some(country)
        );
        assert_eq!(persona.locale, locale);
        assert_eq!(
            persona.languages,
            persona::locale::declared(locale, persona.engine)
                .unwrap()
                .languages,
            "{provider_ref}"
        );
        assert_eq!(persona.timezone, zone);
        personas.push(persona);
    }
    // No country: a plain exit, no persona.
    let exit = entry(&harness, &plain).await;
    let exit = harness.probe_ok(exit.id, None).await;
    assert!(exit.is_plain_exit());
    assert_eq!(harness.manager.ensure(exit.id).await.unwrap(), None);
    assert_eq!(
        harness
            .store()
            .personas()
            .get_by_proxy(exit.id)
            .await
            .unwrap(),
        None
    );

    // The lookup places Vienna in France, twice: a mismatch, alerted, the
    // proxy degraded and usable, the persona Austrian as declared.
    let proxy = entry(&harness, &vienna).await;
    for _ in 0..2 {
        let at = harness.clock.now();
        harness.probe_ok(proxy.id, Some(capital("FR", at))).await;
        harness.clock.advance(SignedDuration::from_hours(2 * 24));
    }
    let degraded = harness.pool.get(proxy.id).await.unwrap().unwrap();
    assert_eq!(degraded.state, ProxyState::Degraded);
    assert_eq!(
        harness
            .alerts
            .alerts()
            .iter()
            .filter(|alert| alert.kind == AlertKind::ProxyGeoMismatch)
            .count(),
        1
    );
    let kept = harness.manager.ensure(proxy.id).await.unwrap().unwrap();
    assert_eq!(kept.id, personas[0].id);
    assert_eq!(
        (kept.locale.as_str(), kept.timezone.as_str()),
        ("de-AT", "Europe/Vienna")
    );
    assert_eq!(kept.geolocation, None);

    // The operator corrects Vienna to France: another persona.
    provider.change(&vienna, |entry| {
        entry.country = "FR".parse().ok();
        entry.locale = None;
    });
    harness.pool.reconcile().await.unwrap();
    let french = harness.manager.ensure(proxy.id).await.unwrap().unwrap();
    assert_ne!(french.id, personas[0].id);
    assert_eq!(french.locale, "fr-FR");
    assert_eq!(french.timezone, "Europe/Paris");
    let old = harness.reload(&personas[0]).await;
    assert_eq!(old.state, PersonaState::Retired);
    assert_eq!(old.retire_reason.as_deref(), Some("declaration_changed"));

    // Chicago moves to Denver: the same persona, moved.
    provider.change(&chicago, |entry| {
        entry.timezone = Some("America/Denver".to_owned());
    });
    harness.pool.reconcile().await.unwrap();
    let chicago_proxy = entry(&harness, &chicago).await;
    let moved = harness
        .manager
        .ensure(chicago_proxy.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(moved.id, personas[2].id);
    assert_eq!(moved.timezone, "America/Denver");
    assert_eq!(moved.state, PersonaState::Active);

    // Geneva loses its country: its persona goes, the proxy is a plain
    // exit from then on; the sweep does it as an event would.
    provider.change(&geneva, |entry| {
        entry.country = None;
        entry.locale = None;
        entry.timezone = None;
    });
    harness.pool.reconcile().await.unwrap();
    let report = harness.manager.reconcile().await.unwrap();
    assert!(report.retired.contains(&personas[1].id), "{report:?}");
    let gone = harness.reload(&personas[1]).await;
    assert_eq!(gone.retire_reason.as_deref(), Some("undeclared"));
    assert!(entry(&harness, &geneva).await.is_plain_exit());
}

/// F343: the proxy of a former provider that the list now names too keeps
/// its persona. Where the operator declares another place for it, it is a
/// corrected declaration like any other: a new persona. And one that is
/// retired by the operator takes its persona with it.
#[tokio::test]
async fn a_persona_outlives_a_change_of_provider_where_the_proxy_does() {
    let harness = Harness::declared(|_| {}).await;
    let provider = &harness.provider;
    let mut had = Vec::new();
    for _ in 0..3 {
        let provider_ref = provider.add_declared(Some("AT"), Some("de-AT"), None);
        harness.pool.reconcile().await.unwrap();
        let proxy = entry(&harness, &provider_ref).await;
        harness.probe_ok(proxy.id, None).await;
        let persona = harness.manager.ensure(proxy.id).await.unwrap().unwrap();
        had.push((provider_ref, proxy.id, persona));
    }
    // They came from a list at a URL, under ids of its own.
    for (number, (_, proxy, _)) in had.iter().enumerate() {
        harness
            .store()
            .proxies()
            .modify(*proxy, |stored| {
                stored.provider = ProxyProviderKind::ListUrl;
                stored.provider_ref = format!("served-{number}");
            })
            .await
            .unwrap();
    }
    provider.change(&had[1].0, |entry| {
        entry.country = "FR".parse().ok();
        entry.locale = None;
    });
    provider.remove(&had[2].0);

    let synced = harness.pool.reconcile().await.unwrap();
    harness.manager.reconcile().await.unwrap();

    assert!(synced.added.is_empty(), "{synced:?}");
    assert_eq!(synced.updated, [had[0].1, had[1].1]);
    let kept = harness.manager.ensure(had[0].1).await.unwrap().unwrap();
    assert_eq!(kept.id, had[0].2.id);
    assert_eq!(kept.state, PersonaState::Active);
    let corrected = harness.reload(&had[1].2).await;
    assert_eq!(
        corrected.retire_reason.as_deref(),
        Some("declaration_changed")
    );
    let former = harness.pool.unlisted().await.unwrap().former;
    assert_eq!(former.len(), 1);
    assert_eq!(former[0].id, had[2].1);
    let unnamed = harness.reload(&had[2].2).await;
    assert_eq!(unnamed.state, PersonaState::Active);

    harness.pool.retire_unlisted(&former).await.unwrap();
    harness.manager.reconcile().await.unwrap();

    let ended = harness.reload(&had[2].2).await;
    assert_eq!(ended.state, PersonaState::Retired);
    assert_eq!(ended.retire_reason.as_deref(), Some(REASON_PROXY_RETIRED));
}

/// F343: from Webshare to a declared list with the same proxies. The personas
/// were made from what the lookup saw, and the list's word is a declaration
/// from now on; one that says the same country ends nobody.
#[tokio::test]
async fn a_persona_made_from_the_lookup_outlives_the_move_to_a_declared_list() {
    let harness = Harness::declared(|_| {}).await;
    let at = harness.clock.now();
    let seen = [
        ("AT", capital("AT", at)),
        (
            "US",
            geo("US", "Chicago", "America/Chicago", "41.8500,-87.6500", at),
        ),
    ];
    let listed = seen
        .each_ref()
        .map(|(country, _)| harness.provider.add_declared(Some(country), None, None));
    harness.pool.reconcile().await.unwrap();
    let mut had = Vec::new();
    for ((country, place), provider_ref) in seen.into_iter().zip(&listed) {
        let proxy = entry(&harness, provider_ref).await;
        let webshares = |stored: &mut kage_core::domain::Proxy| {
            stored.provider = ProxyProviderKind::Webshare;
            stored.provider_ref = format!("d-{country}");
        };
        let proxies = harness.store().proxies();
        proxies.modify(proxy.id, webshares).await.unwrap();
        harness.probe_ok(proxy.id, Some(place)).await;
        let persona = harness.manager.ensure(proxy.id).await.unwrap().unwrap();
        had.push((country, proxy, persona));
    }

    let synced = harness.pool.reconcile().await.unwrap();
    harness.manager.reconcile().await.unwrap();

    assert_eq!(synced.updated.len(), 2, "{synced:?}");
    for (country, proxy, persona) in &had {
        let kept = harness.manager.ensure(proxy.id).await.unwrap().unwrap();
        assert_eq!(kept.id, persona.id, "{country}");
        assert_eq!(kept.state, PersonaState::Active, "{country}");
        assert_eq!(
            (&kept.locale, &kept.timezone),
            (&persona.locale, &persona.timezone),
            "{country}"
        );
    }
}

/// F74 across a change of provider: a persona that keeps its proxy is still
/// kept from the sites that know the entry as a plain exit, whether its own
/// row was the exit or one the entry had before; and a plain exit that is
/// kept is still not the exit of a site that met the entry as a person.
/// Every row here leaves by an address of its own, so only the entry tells.
#[tokio::test]
async fn what_the_sites_know_of_a_proxy_outlives_the_change_of_provider() {
    let harness = Harness::declared(|_| {}).await;
    let (provider, store) = (&harness.provider, harness.store());
    let exits = store.site_exits();
    // An exit that is given a country; one whose entry comes back with one;
    // and a persona's proxy whose entry comes back without.
    let own = provider.add_declared(None, None, None);
    let again = provider.add_declared(None, None, None);
    let reader = provider.add_declared(Some("AT"), None, None);
    harness.pool.reconcile().await.unwrap();
    for provider_ref in [&own, &again, &reader] {
        harness
            .probe_ok(entry(&harness, provider_ref).await.id, None)
            .await;
    }
    for (site, provider_ref) in [("own.example", &own), ("again.example", &again)] {
        let exit = entry(&harness, provider_ref).await;
        exits.set(site, exit.id, harness.clock.now()).await.unwrap();
    }
    let read = entry(&harness, &reader).await;
    let persona = harness.manager.ensure(read.id).await.unwrap().unwrap();
    sqlx::query(
        "INSERT INTO persona_domain_state (persona_id, domain, last_request_at)
         VALUES ($1, 'read.example', now())",
    )
    .bind(persona.id.as_uuid())
    .execute(store.pool())
    .await
    .unwrap();
    let declare = |provider_ref: &str, country: Option<&str>| {
        provider.change(provider_ref, |entry| {
            entry.country = country.map(|country| country.parse().unwrap());
        });
    };
    declare(&own, Some("AT"));
    declare(&again, Some("AT"));
    declare(&reader, None);
    // Retired and adopted anew, as one that was off the list for a while.
    for provider_ref in [&again, &reader] {
        let row = entry(&harness, provider_ref).await;
        harness.pool.retire_unlisted(&[row]).await.unwrap();
    }
    harness.pool.reconcile().await.unwrap();
    harness.manager.reconcile().await.unwrap();
    let mut personas = Vec::new();
    for provider_ref in [&own, &again] {
        let proxy = harness
            .probe_ok(entry(&harness, provider_ref).await.id, None)
            .await;
        personas.push(harness.manager.ensure(proxy.id).await.unwrap().unwrap());
    }
    let plain = entry(&harness, &reader).await;
    harness.probe_ok(plain.id, None).await;
    let holds = async |when: &str| {
        let sites = ["own.example".to_owned(), "again.example".to_owned()];
        assert_eq!(
            exits.former(&sites).await.unwrap(),
            [
                ("again.example".to_owned(), personas[1].id),
                ("own.example".to_owned(), personas[0].id)
            ],
            "{when}"
        );
        for (persona, site) in personas.iter().zip(sites) {
            assert!(
                exits.was_exit_of(persona.id, &site).await.unwrap(),
                "{when}"
            );
            let kept = exits.kept_from(Some(persona.proxy_id), 9).await.unwrap();
            assert_eq!(kept[0].sites, [site], "{when}");
        }
        assert_eq!(
            exits.read_by_persona("read.example", None).await.unwrap(),
            [plain.id],
            "{when}"
        );
    };
    holds("before").await;
    // All of it, the rows of before included, came from a list at a URL.
    sqlx::query("UPDATE proxies SET provider = 'list_url', provider_ref = 'at-' || provider_ref")
        .execute(store.pool())
        .await
        .unwrap();
    holds("with the former provider").await;

    let synced = harness.pool.reconcile().await.unwrap();

    assert_eq!(synced.updated.len(), 3, "{synced:?}");
    holds("with the new provider").await;
}

/// F74: a plain exit whose entry is given a country carries a persona, and
/// the sites it served at level 0 choose another exit. The persona warms up
/// on none of them: the site would see one address first as a program and
/// then as a person. The event says how many sites there were.
#[tokio::test]
async fn a_former_plain_exits_persona_does_not_visit_the_sites_it_served() {
    let harness = Harness::declared(|config| {
        let warmup = &mut config.personas.warmup;
        warmup.enabled = true;
        warmup.sites = vec![WarmupSite {
            url: "https://www.shop.example/".to_owned(),
            countries: Vec::new(),
        }];
    })
    .await;
    let exit = harness.provider.add_declared(None, None, None);
    let fresh = harness.provider.add_declared(Some("AT"), None, None);
    harness.pool.reconcile().await.unwrap();
    let proxy = entry(&harness, &exit).await;
    harness.probe_ok(proxy.id, None).await;
    let exits = harness.store().site_exits();
    let now = harness.clock.now();
    exits.set("shop.example", proxy.id, now).await.unwrap();

    harness.provider.change(&exit, |entry| {
        entry.country = "AT".parse().ok();
    });
    harness.pool.reconcile().await.unwrap();
    let persona = harness.manager.ensure(proxy.id).await.unwrap().unwrap();
    assert_eq!(exits.get("shop.example").await.unwrap(), None);
    let released: serde_json::Value = sqlx::query_scalar(
        "SELECT details FROM health_events WHERE kind = 'plain_exit_released' AND subject_id = $1",
    )
    .bind(proxy.id.as_uuid())
    .fetch_one(harness.store().pool())
    .await
    .unwrap();
    assert_eq!(released, json!({ "sites": 1 }));

    // Every visit of its plan is due, and none is made.
    let visits = harness.manager.warmup_plan(&persona);
    harness.clock.set(visits.last().unwrap().due_at);
    for _ in &visits {
        harness.manager.warm_up_due().await.unwrap();
    }
    let navigated = |persona: &Persona| {
        let sidecar = harness.sidecar(persona.engine);
        sidecar.with(|state| state.navigated.len())
    };
    assert_eq!(navigated(&persona), 0);

    // A persona the list had from the start visits the site.
    let proxy = entry(&harness, &fresh).await;
    harness.probe_ok(proxy.id, None).await;
    let other = harness.manager.ensure(proxy.id).await.unwrap().unwrap();
    let visits = harness.manager.warmup_plan(&other);
    harness.clock.set(visits.last().unwrap().due_at);
    harness.manager.warm_up_due().await.unwrap();
    assert!(navigated(&other) > 0);
}
