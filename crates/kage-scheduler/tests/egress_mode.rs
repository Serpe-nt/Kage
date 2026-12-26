//! Whose personas are scheduled and routed after `egress.mode` was changed
//! (spec §25, F648): the host's own under `direct`, the pool's under
//! `proxies`, though both are stored and ready.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::sync::Arc;

use common::lab::{FAST, Lab};
use kage_core::config::EgressMode;
use kage_core::domain::Declaration;
use kage_core::ids::PersonaId;
use kage_persona::{PersonaManager, PersonaParts};
use kage_scheduler::{Backend, PoolRoutes, Routes, StoreBackend};

async fn scheduled(backend: &StoreBackend) -> Vec<PersonaId> {
    let personas = backend.personas().await.unwrap();
    personas.iter().map(|persona| persona.id).collect()
}

#[tokio::test]
async fn each_mode_schedules_and_routes_its_own_personas() {
    let mut lab = Lab::start(1, 149, FAST).await;
    let pooled = lab.personas[0].id;
    let mut config = lab.config.clone();
    config.egress.mode = EgressMode::Direct;
    let manager = PersonaManager::new(PersonaParts {
        store: lab.store().clone(),
        pool: Arc::clone(&lab.pool),
        sidecars: lab.manager.sidecars().clone(),
        http: Arc::clone(lab.manager.http()),
        alerts: lab.alerts.clone(),
        config,
        echo_trust_anchor: None,
    })
    .unwrap();
    let declared = Declaration {
        country: "DE".parse().unwrap(),
        locale: None,
        timezone: None,
    };
    let rows = lab.pool.keep_host_rows(1, Some(&declared)).await.unwrap();
    let host = manager.ensure(rows[0].id).await.unwrap().unwrap().id;

    let backend = || {
        let pool = Arc::clone(&lab.pool);
        StoreBackend::new(lab.store().clone(), pool, lab.config.engines)
    };
    assert_eq!(scheduled(&backend()).await, [pooled]);
    assert_eq!(scheduled(&backend().direct()).await, [host]);

    let routes = || PoolRoutes::new(lab.store().clone(), Arc::clone(&lab.pool));
    assert!(routes().upstream(pooled).await.is_ok());
    assert!(routes().upstream(host).await.is_err());
    let direct = routes().direct();
    assert!(direct.upstream(host).await.is_ok());
    assert!(direct.upstream(pooled).await.is_err());
    lab.shut_down().await;
}
