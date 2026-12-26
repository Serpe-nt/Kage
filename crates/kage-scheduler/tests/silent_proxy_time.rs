//! F569 for real: a caller's time is up before the forwarder gives up a
//! proxy that took the connection and says nothing. Nobody knows by then
//! whether the proxy or the site behind it is silent: the attempt is a
//! `timeout`, the persona is not set aside, and the pool is told, so that the
//! proxy is probed at the health checker's next turn.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::time::Duration;

use common::lab::{FAST, Lab};
use kage_core::domain::{Level, Persona};
use kage_core::outcome::Outcome;
use kage_core::schedule::queue::Priority;
use kage_scheduler::FetchOrder;
use tokio::net::TcpListener;

#[tokio::test]
async fn a_short_time_that_a_silent_proxy_used_up_is_told_to_the_pool() {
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
    // When the pool was last told of a failure of each persona's proxy.
    let told = || {
        let failure = |persona: &Persona| lab.pool.last_traffic_failure(persona.proxy_id);
        lab.personas.iter().map(failure).collect::<Vec<_>>()
    };

    // Four sites, so that no failure of one holds up the next.
    for (level, url) in [
        (Level::Plain, "https://one.test/a"),
        (Level::Plain, "http://two.test/a"),
        (Level::Emulated, "https://three.test/a"),
        (Level::Emulated, "http://four.test/a"),
    ] {
        let before = told();
        let order = FetchOrder {
            level,
            timeout: Some(Duration::from_secs(2)),
            max_retries: Some(0),
            ..FetchOrder::get(url.parse().unwrap(), Priority::Sync)
        };
        let report = lab.pipeline.fetch(order).await.unwrap();
        assert_eq!(report.outcome, Outcome::Timeout, "{level:?} {url}");
        assert_eq!(report.reason.as_deref(), Some("timeout"), "{level:?} {url}");
        assert_ne!(told(), before, "{level:?} {url}: the pool was not told");
    }
    holding.abort();
    lab.shut_down().await;
}
