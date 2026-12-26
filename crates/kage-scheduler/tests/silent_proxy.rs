//! F517 for real: a proxy that takes the connection and never answers the
//! `CONNECT`, under the timeouts Kage ships with. The attempt is the proxy's
//! failure at levels 0 and 1, and the pool is told, so that the proxy is
//! probed at the health checker's next turn.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::time::{Duration, Instant};

use common::lab::{FAST, Lab};
use kage_core::domain::{Level, Persona};
use kage_core::outcome::Outcome;
use kage_core::schedule::queue::Priority;
use kage_scheduler::FetchOrder;
use tokio::net::TcpListener;

#[tokio::test]
async fn a_proxy_that_never_answers_the_tunnel_is_not_the_sites_timeout() {
    let mut lab = Lab::start(2, 149, FAST).await;
    let silent = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = silent.local_addr().unwrap();
    let holding = tokio::spawn(async move {
        let mut held = Vec::new();
        while let Ok((connection, _)) = silent.accept().await {
            held.push(connection);
        }
    });
    sqlx::query("UPDATE proxies SET host = $1, port = $2")
        .bind(address.ip().to_string())
        .bind(i32::from(address.port()))
        .execute(lab.store().pool())
        .await
        .unwrap();

    let fetch = async |level, host: &str| {
        let order = FetchOrder {
            level,
            max_retries: Some(0),
            ..FetchOrder::get(format!("https://{host}/a").parse().unwrap(), Priority::Sync)
        };
        let began = Instant::now();
        let report = lab.pipeline.fetch(order).await.unwrap();
        assert_eq!(report.attempts.len(), 1);
        (report, began.elapsed())
    };
    // When the pool was last told of a failure of each persona's proxy.
    let told = || {
        let failure = |persona: &Persona| lab.pool.last_traffic_failure(persona.proxy_id);
        lab.personas.iter().map(failure).collect::<Vec<_>>()
    };

    let (plain, plain_took) = fetch(Level::Plain, "plain.kage.test").await;
    let after_plain = told();
    let (emulated, emulated_took) = fetch(Level::Emulated, "emulated.kage.test").await;
    let after_both = told();

    // Both at once, so that a failure shows what each level said.
    let said = [&plain, &emulated].map(|report| (report.outcome, report.reason.as_deref()));
    assert_eq!(
        said,
        [(Outcome::ProviderError, Some("proxy_failed")); 2],
        "after {plain_took:?} and {emulated_took:?}; the pool was told: {after_both:?}"
    );
    for took in [plain_took, emulated_took] {
        assert!(took >= Duration::from_secs(20), "{took:?}");
    }
    assert!(after_plain.iter().any(Option::is_some));
    assert_ne!(after_plain, after_both);
    holding.abort();
    lab.shut_down().await;
}
