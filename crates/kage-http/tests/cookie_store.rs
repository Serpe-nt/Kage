//! The cookie jar on its real store (spec §6.4, §9): Postgres through
//! `kage-store`. Cookies survive a restart, belong to exactly one proxy and
//! to the persona behind it, are refused for a retired proxy or persona,
//! and the session ends after long idleness.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;
#[path = "common/db.rs"]
mod db;

use std::sync::Arc;
use std::time::Duration;

use chrono::{SubsecRound, Utc};
use common::{TestProxy, spec};
use db::TestDb;
use kage_core::domain::{ClaimedOs, CookieSameSite, HttpCookie, ProxyState};
use kage_core::ids::PersonaId;
use kage_core::ssrf::SsrfPolicy;
use kage_http::cookies::{CookieBackend, CookieBackendError, JarOwner, StoredJar};
use kage_http::{ClientFactory, FetchSpec, HttpError, HttpSettings, StoreCookies};
use url::Url;
use wiremock::matchers::path;
use wiremock::{Mock, MockServer, ResponseTemplate};

fn get(text: &str) -> FetchSpec {
    FetchSpec::get(Url::parse(text).unwrap(), SsrfPolicy::default())
}

async fn site(proxy: &TestProxy) -> MockServer {
    let server = MockServer::start().await;
    Mock::given(path("/login"))
        .respond_with(
            ResponseTemplate::new(200)
                .append_header("set-cookie", "sid=abc; Path=/; HttpOnly; SameSite=Lax")
                .append_header("set-cookie", "theme=dark; Path=/; Max-Age=86400"),
        )
        .mount(&server)
        .await;
    Mock::given(path("/account"))
        .respond_with(ResponseTemplate::new(200))
        .mount(&server)
        .await;
    proxy.route("site.kage.test:80", *server.address());
    server
}

async fn last_cookie_header(server: &MockServer) -> Option<String> {
    server
        .received_requests()
        .await
        .unwrap()
        .last()
        .and_then(|request| request.headers.get("cookie"))
        .map(|value| value.to_str().unwrap().to_owned())
}

#[tokio::test(flavor = "multi_thread")]
async fn cookies_are_stored_in_postgres_and_found_again_after_a_restart() {
    let db = TestDb::migrated().await;
    let proxy = TestProxy::start().await;
    let server = site(&proxy).await;
    db.adopt(proxy.id, ProxyState::Healthy).await;
    let chrome = spec("chrome_149", ClaimedOs::Windows);

    let before = ClientFactory::new(
        HttpSettings::default(),
        Arc::new(StoreCookies::new(db.store.clone())),
    );
    let client = before.client(&chrome, &proxy.endpoint()).await.unwrap();
    client
        .fetch(&get("http://site.kage.test/login"))
        .await
        .unwrap();

    // One row per cookie, with every attribute.
    let stored = db.store.http_cookies().list(proxy.id, None).await.unwrap();
    assert_eq!(stored.len(), 2);
    let sid = &stored[0];
    assert_eq!((sid.name.as_str(), sid.value.as_str()), ("sid", "abc"));
    assert_eq!(sid.domain, "site.kage.test");
    assert!(sid.host_only && sid.http_only && !sid.secure);
    assert_eq!(sid.same_site.map(CookieSameSite::as_str), Some("lax"));
    assert_eq!(sid.expires_at, None);
    assert_eq!(stored[1].name, "theme");
    assert!(stored[1].expires_at.is_some());

    // A new process: another factory on the same database.
    drop(client);
    drop(before);
    let after = ClientFactory::new(
        HttpSettings::default(),
        Arc::new(StoreCookies::new(db.store.clone())),
    );
    let revived = after.client(&chrome, &proxy.endpoint()).await.unwrap();
    revived
        .fetch(&get("http://site.kage.test/account"))
        .await
        .unwrap();
    assert_eq!(
        last_cookie_header(&server).await.as_deref(),
        Some("sid=abc; theme=dark")
    );

    // Another proxy has a jar of its own.
    let stranger = TestProxy::start().await;
    stranger.route("site.kage.test:80", *server.address());
    db.adopt(stranger.id, ProxyState::Healthy).await;
    let other = after.client(&chrome, &stranger.endpoint()).await.unwrap();
    other
        .fetch(&get("http://site.kage.test/account"))
        .await
        .unwrap();
    assert_eq!(last_cookie_header(&server).await, None);
    assert_eq!(db.store.http_cookies().count(stranger.id).await.unwrap(), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_jar_that_sat_idle_for_long_has_lost_its_session_cookies() {
    let db = TestDb::migrated().await;
    let proxy = TestProxy::start().await;
    let server = site(&proxy).await;
    db.adopt(proxy.id, ProxyState::Degraded).await;
    let chrome = spec("chrome_149", ClaimedOs::Windows);
    let backend = Arc::new(StoreCookies::new(db.store.clone()));
    let factory = |idle: Duration| {
        ClientFactory::new(
            HttpSettings {
                session_cookie_idle: idle,
                ..HttpSettings::default()
            },
            backend.clone(),
        )
    };

    let first = factory(Duration::from_hours(12));
    let client = first.client(&chrome, &proxy.endpoint()).await.unwrap();
    client
        .fetch(&get("http://site.kage.test/login"))
        .await
        .unwrap();
    assert_eq!(db.store.http_cookies().count(proxy.id).await.unwrap(), 2);

    // The browser stayed closed longer than the session allows: on the
    // next start only the cookie with an expiry of its own is left.
    tokio::time::sleep(Duration::from_millis(30)).await;
    let later = factory(Duration::from_millis(10));
    let revived = later.client(&chrome, &proxy.endpoint()).await.unwrap();
    assert_eq!(revived.jar().len(), 1);
    revived
        .fetch(&get("http://site.kage.test/account"))
        .await
        .unwrap();
    assert_eq!(
        last_cookie_header(&server).await.as_deref(),
        Some("theme=dark")
    );
    // The store follows.
    let stored: Vec<String> = db
        .store
        .http_cookies()
        .list(proxy.id, None)
        .await
        .unwrap()
        .into_iter()
        .map(|cookie| cookie.name)
        .collect();
    assert_eq!(stored, ["theme"]);
}

/// Spec §6.4: the jar is the persona's. A persona generated behind the same
/// address never sends what its predecessor earned there, and a retired
/// persona's jar is neither loaded nor written.
#[tokio::test(flavor = "multi_thread")]
async fn a_personas_jar_is_its_own_and_is_never_inherited() {
    let db = TestDb::migrated().await;
    let proxy = TestProxy::start().await;
    let server = site(&proxy).await;
    db.adopt(proxy.id, ProxyState::Healthy).await;
    let first = db.persona(proxy.id).await;
    let backend = StoreCookies::new(db.store.clone());
    let factory = ClientFactory::new(HttpSettings::default(), Arc::new(backend.clone()));
    let chrome = |persona| spec("chrome_149", ClaimedOs::Linux).for_persona(persona);

    let client = factory
        .client(&chrome(first), &proxy.endpoint())
        .await
        .unwrap();
    assert_eq!(client.persona(), Some(first));
    client
        .fetch(&get("http://site.kage.test/login"))
        .await
        .unwrap();
    // The rows are the persona's.
    let cookies = db.store.http_cookies();
    assert_eq!(cookies.list(proxy.id, Some(first)).await.unwrap().len(), 2);
    assert_eq!(cookies.list(proxy.id, None).await.unwrap(), []);
    // A client of the same proxy that is no persona has a jar of its own.
    let nobody = factory
        .client(&spec("chrome_149", ClaimedOs::Linux), &proxy.endpoint())
        .await
        .unwrap();
    assert!(nobody.jar().is_empty());

    // The persona is retired, and another one is generated behind the
    // same address. Even with the old rows still in the table, the new
    // persona starts with nothing and sends nothing.
    db.retire(first).await;
    let second = db.persona(proxy.id).await;
    assert_eq!(cookies.count(proxy.id).await.unwrap(), 2);
    let successor = factory
        .client(&chrome(second), &proxy.endpoint())
        .await
        .unwrap();
    assert!(successor.jar().is_empty());
    successor
        .fetch(&get("http://site.kage.test/account"))
        .await
        .unwrap();
    assert_eq!(last_cookie_header(&server).await, None);

    // The retired persona's jar is refused both ways.
    let owner = JarOwner::persona(proxy.id, first);
    assert!(matches!(
        backend.load(owner).await,
        Err(CookieBackendError::PersonaGone(id)) if id == first
    ));
    assert!(matches!(
        backend.save(owner, &StoredJar::default()).await,
        Err(CookieBackendError::PersonaGone(_))
    ));
    factory.forget_persona(first).await;
    let error = factory
        .client(&chrome(first), &proxy.endpoint())
        .await
        .unwrap_err();
    assert!(
        matches!(
            &error,
            HttpError::Cookies(CookieBackendError::PersonaGone(_))
        ),
        "{error:?}"
    );
    // So is a persona nobody knows, and one that lives behind another
    // proxy.
    let stranger = PersonaId::new();
    assert!(matches!(
        backend.load(JarOwner::persona(proxy.id, stranger)).await,
        Err(CookieBackendError::UnknownPersona(id)) if id == stranger
    ));
    let elsewhere = TestProxy::start().await;
    db.adopt(elsewhere.id, ProxyState::Healthy).await;
    assert!(matches!(
        backend.load(JarOwner::persona(elsewhere.id, second)).await,
        Err(CookieBackendError::PersonaGone(id)) if id == second
    ));

    // What the successor earns replaces what was left behind the proxy;
    // retiring it deletes its rows outright.
    successor
        .fetch(&get("http://site.kage.test/login"))
        .await
        .unwrap();
    assert_eq!(cookies.list(proxy.id, Some(second)).await.unwrap().len(), 2);
    assert_eq!(cookies.list(proxy.id, Some(first)).await.unwrap(), []);
    assert_eq!(cookies.delete_for_persona(second).await.unwrap(), 2);
    assert_eq!(cookies.count(proxy.id).await.unwrap(), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_jar_of_a_retired_or_unknown_proxy_is_never_loaded_or_saved() {
    let db = TestDb::migrated().await;
    let retired = TestProxy::start().await;
    let unknown = TestProxy::start().await;
    db.adopt(retired.id, ProxyState::Retired).await;
    // Cookies left over from the proxy's life.
    let now = Utc::now().trunc_subsecs(6);
    db.store
        .http_cookies()
        .replace(
            retired.id,
            None,
            &[HttpCookie {
                domain: "site.kage.test".to_owned(),
                host_only: true,
                path: "/".to_owned(),
                name: "sid".to_owned(),
                value: "old".to_owned(),
                secure: false,
                http_only: false,
                same_site: None,
                expires_at: None,
                created_at: now,
                last_used_at: now,
            }],
        )
        .await
        .unwrap();
    let backend = StoreCookies::new(db.store.clone());
    let factory = ClientFactory::new(HttpSettings::default(), Arc::new(backend.clone()));
    let chrome = spec("chrome_149", ClaimedOs::Windows);

    // A new address must never present the old cookies.
    let error = factory
        .client(&chrome, &retired.endpoint())
        .await
        .unwrap_err();
    assert!(
        matches!(&error, HttpError::Cookies(CookieBackendError::ProxyRetired(id)) if *id == retired.id),
        "{error:?}"
    );
    assert!(error.to_string().contains("retired"));
    assert!(matches!(
        backend
            .save(JarOwner::proxy(retired.id), &StoredJar::default())
            .await,
        Err(CookieBackendError::ProxyRetired(_))
    ));
    assert_eq!(db.store.http_cookies().count(retired.id).await.unwrap(), 1);

    let error = factory
        .client(&chrome, &unknown.endpoint())
        .await
        .unwrap_err();
    assert!(matches!(
        error,
        HttpError::Cookies(CookieBackendError::UnknownProxy(id)) if id == unknown.id
    ));

    // A probe needs no jar and works for any proxy.
    assert!(factory.ephemeral(&chrome, &retired.endpoint()).is_ok());

    // Saving fails quietly for the fetch: a proxy retired mid-flight.
    let live = TestProxy::start().await;
    let server = site(&live).await;
    db.adopt(live.id, ProxyState::Healthy).await;
    let client = factory.client(&chrome, &live.endpoint()).await.unwrap();
    db.store
        .proxies()
        .modify(live.id, |proxy| proxy.state = ProxyState::Retired)
        .await
        .unwrap();
    let fetched = client
        .fetch(&get("http://site.kage.test/login"))
        .await
        .unwrap();
    assert_eq!(fetched.status, 200);
    assert_eq!(db.store.http_cookies().count(live.id).await.unwrap(), 0);
    drop(server);
}
