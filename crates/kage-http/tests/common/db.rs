//! The Postgres the store-backed tests of the http path run on, and the
//! rows of the proxies and personas they need.

// Each test binary uses a different subset of these helpers.
#![allow(dead_code, unreachable_pub)]

use jiff::Timestamp;
use kage_core::config::DatabaseConfig;
use kage_core::domain::{
    ClaimedOs, Engine, Persona, PersonaState, Proxy, ProxyProviderKind, ProxyScheme, ProxyState,
    Screen,
};
use kage_core::duration::HumanDuration;
use kage_core::ids::{PersonaId, ProxyId};
use kage_core::secret::{SealedSecret, Secret};
use kage_store::Store;
use testcontainers::runners::AsyncRunner;
use testcontainers::{ContainerAsync, ImageExt};
use testcontainers_modules::postgres::Postgres;

/// The Postgres release the compose file pins (docs/versions.md).
const POSTGRES_TAG: &str = "17.11-trixie";

/// A Postgres of its own, migrated.
pub struct TestDb {
    pub store: Store,
    pub container: ContainerAsync<Postgres>,
}

impl TestDb {
    pub async fn migrated() -> Self {
        let container = Postgres::default()
            .with_tag(POSTGRES_TAG)
            .start()
            .await
            .expect("cannot start the Postgres test container; is Docker running?");
        let host = container.get_host().await.unwrap();
        let port = container.get_host_port_ipv4(5432).await.unwrap();
        let store = Store::connect(&DatabaseConfig {
            url: Secret::new(format!(
                "postgres://postgres:postgres@{host}:{port}/postgres"
            )),
            max_connections: 4,
            connect_timeout: HumanDuration::from_secs(20),
        })
        .await
        .unwrap();
        store.migrate().await.unwrap();
        Self { store, container }
    }

    /// Stores the row of a test proxy, so that cookies can refer to it.
    pub async fn adopt(&self, id: ProxyId, state: ProxyState) {
        let proxy = Proxy {
            id,
            provider: ProxyProviderKind::Static,
            provider_ref: id.to_string(),
            host: "127.0.0.1".to_owned(),
            port: 8080,
            username: SealedSecret::new(vec![1]),
            password: SealedSecret::new(vec![2]),
            scheme: ProxyScheme::Http,
            country: None,
            locale: None,
            timezone: None,
            city: None,
            asn: None,
            state,
            consecutive_failures: 0,
            backoff_count: 0,
            backoff_until: None,
            failing_since: None,
            replacement: None,
            last_health: None,
            created_at: kage_core::duration::whole_micros(Timestamp::now()),
            retired_at: (state == ProxyState::Retired)
                .then(|| kage_core::duration::whole_micros(Timestamp::now())),
        };
        self.store.proxies().insert(&proxy).await.unwrap();
    }

    /// Stores a persona behind a proxy and returns its id.
    pub async fn persona(&self, proxy: ProxyId) -> PersonaId {
        let id = PersonaId::new();
        let persona = Persona {
            id,
            proxy_id: proxy,
            engine: Engine::Chromium,
            claimed_os: ClaimedOs::Linux,
            browser_major: 149,
            seed: kage_core::persona::seed_for(id),
            fingerprint: serde_json::json!({ "schema": 1 }),
            user_agent: "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like \
                         Gecko) Chrome/149.0.0.0 Safari/537.36"
                .to_owned(),
            hardware_concurrency: 8,
            wreq_profile: Some("chrome_149".to_owned()),
            country: Some("DE".parse().unwrap()),
            locale: "de-DE".to_owned(),
            languages: vec!["de-DE".to_owned(), "de".to_owned()],
            timezone: "Europe/Berlin".to_owned(),
            geolocation: None,
            screen: Screen {
                width: 1920,
                height: 1080,
                dpr: 1.0,
                color_depth: 24,
            },
            tables_version: kage_core::persona::TABLES_VERSION.to_owned(),
            profile_dir: kage_core::persona::profile_dir(Engine::Chromium, id),
            state: PersonaState::Active,
            cooling_reason: None,
            warmup_visits: 0,
            warmed_at: None,
            created_at: kage_core::duration::whole_micros(Timestamp::now()),
            retired_at: None,
            retire_reason: None,
            profile_archived_at: None,
            profile_archive: None,
            profile_deleted_at: None,
        };
        self.store.personas().insert(&persona).await.unwrap();
        id
    }

    /// Retires a persona in the store alone.
    pub async fn retire(&self, persona: PersonaId) {
        self.store
            .personas()
            .modify(persona, |persona| {
                persona.state = PersonaState::Retired;
                persona.retired_at = Some(kage_core::duration::whole_micros(Timestamp::now()));
            })
            .await
            .unwrap();
    }
}
