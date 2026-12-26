//! A persona's self-test through the real forwarder, against Kage's own
//! fingerprint echo: the tests of `kage-persona` have an egress of their own.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

// The echo and its certificates of kage-http's tests.
#[path = "../../kage-http/tests/common/mod.rs"]
mod http_support;

use std::sync::Arc;

use common::lab::{FAST, Lab};
use http_support::{ECHO_HOST, TestEcho};
use kage_core::domain::{CoolingReason, Persona, PersonaState};
use kage_persona::selftest::Verdict;
use kage_persona::{Egress, PersonaManager, PersonaParts, Sidecars};
use url::Url;

/// F682: the forwarder refused every connection of a persona that cooled, its
/// self-test's too. No run could be judged, and only a passing one ends such a
/// cooling: the persona never came back.
#[tokio::test]
async fn a_self_test_that_passes_ends_the_cooling_that_waits_for_it() {
    let mut lab = Lab::start(1, 149, FAST).await;
    let echo = TestEcho::start().await;
    let persona = lab.personas[0].clone();
    lab.proxy_of(&persona)
        .route(&format!("{ECHO_HOST}:443"), echo.addr);
    let egress: Arc<dyn Egress> = Arc::new(lab.forwarder.egress());
    let manager = PersonaManager::new(PersonaParts {
        store: lab.store().clone(),
        pool: Arc::clone(&lab.pool),
        sidecars: Sidecars::from_config(&lab.config).unwrap(),
        http: Arc::clone(lab.manager.http()),
        alerts: lab.alerts.clone(),
        config: lab.config.clone(),
        echo_trust_anchor: Some(echo.ca_pem.clone().into_bytes()),
    })
    .unwrap()
    .with_egress(egress);
    let asked = Url::parse(&format!("https://{ECHO_HOST}/")).unwrap();

    for reason in [CoolingReason::SelftestFailed, CoolingReason::GeoChanged] {
        let cools = |persona: &mut Persona| {
            persona.state = PersonaState::Cooling;
            persona.cooling_reason = Some(reason);
        };
        let personas = lab.store().personas();
        personas.modify(persona.id, cools).await.unwrap().unwrap();
        let run = manager.selftest_http(persona.id, &asked).await.unwrap();
        let found = &run.run.findings;
        assert_eq!(run.verdict, Verdict::Passed, "{reason}: {found}");
        assert_eq!(run.persona.state, PersonaState::Active, "{reason}");
        assert_eq!(run.persona.cooling_reason, None);
    }
    // Each through the persona's own proxy.
    assert_eq!(lab.proxy_of(&persona).tunnels().len(), 2);
    lab.shut_down().await;
}
