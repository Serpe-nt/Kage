//! The cookie jar on its real store (spec §6.4, §9): Postgres through
//! `kage-store`. Cookies survive a restart, belong to exactly one proxy and
//! to the persona behind it, are refused for a retired proxy or persona,
//! and the session ends after long idleness.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;
#[path = "common/db.rs"]
mod db;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use common::{TestProxy, spec};
use db::TestDb;
use futures_util::future::join_all;
use jiff::Timestamp;
use kage_core::domain::{ClaimedOs, CookieSameSite, HttpCookie, ProxyState};
use kage_core::ids::PersonaId;
use kage_core::ssrf::SsrfPolicy;
use kage_http::cookies::{CookieBackend, CookieBackendError, JarOwner, MemoryCookies, StoredJar};
use kage_http::{ClientFactory, ClientSpec, FetchSpec, HttpError, HttpSettings, StoreCookies};
use kage_store::StoreError;
use tokio::time::Instant;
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

/// How a store answers.
#[derive(Debug, Clone, Copy, Default)]
enum Answer {
    #[default]
    AtOnce,
    /// It has the answer after a while.
    After(Duration),
    /// It gives up after a while, as the pool does that has no connection
    /// to give.
    AwayAfter(Duration),
    /// It takes the call and never answers it, as a database does whose
    /// network was cut after the statement left.
    Never,
}

/// Jars in memory whose store answers as it is told to.
#[derive(Debug, Default)]
struct Told {
    jars: MemoryCookies,
    answer: Mutex<Answer>,
}

impl Told {
    fn to(&self, answer: Answer) {
        *self.answer.lock().unwrap() = answer;
    }

    async fn answer(&self) -> Result<(), CookieBackendError> {
        let answer = *self.answer.lock().unwrap();
        match answer {
            Answer::AtOnce => Ok(()),
            Answer::After(time) => {
                tokio::time::sleep(time).await;
                Ok(())
            }
            Answer::AwayAfter(time) => {
                tokio::time::sleep(time).await;
                Err(StoreError::Unreachable(time).into())
            }
            Answer::Never => std::future::pending().await,
        }
    }
}

#[async_trait]
impl CookieBackend for Told {
    async fn load(&self, owner: JarOwner) -> Result<StoredJar, CookieBackendError> {
        self.answer().await?;
        self.jars.load(owner).await
    }

    async fn save(&self, owner: JarOwner, jar: &StoredJar) -> Result<(), CookieBackendError> {
        self.answer().await?;
        self.jars.save(owner, jar).await
    }
}

/// The longest a load or a save may take (F359).
const PATIENCE: Duration = Duration::from_secs(10);

/// A persona nobody asked a client for yet.
fn stranger() -> ClientSpec {
    ClientSpec {
        persona: Some(PersonaId::new()),
        ..spec("chrome_149", ClaimedOs::Windows)
    }
}

/// F359: no client is made without its jar, so a load the store does not
/// answer fails, as a store that cannot be reached. The clients that wait
/// for each other fail together, not one bound after another, whether the
/// store says nothing or gives up by itself.
#[tokio::test(start_paused = true)]
async fn a_jar_the_store_does_not_answer_for_fails_the_client_in_time() {
    let proxy = TestProxy::start().await;
    let endpoint = proxy.endpoint();
    for answer in [Answer::Never, Answer::AwayAfter(Duration::from_secs(9))] {
        let backend = Arc::new(Told::default());
        let factory = ClientFactory::new(HttpSettings::default(), backend.clone());
        let known = stranger();
        factory.client(&known, &endpoint).await.unwrap();

        backend.to(answer);
        let since = Instant::now();
        let strangers = [(); 4].map(|()| stranger());
        let waiting = join_all(
            strangers
                .iter()
                .map(|stranger| factory.client(stranger, &endpoint)),
        );
        let both = async { tokio::join!(waiting, factory.client(&known, &endpoint)) };
        let (refused, held) = tokio::time::timeout(PATIENCE * 2, both)
            .await
            .expect("a load that is not answered ends");
        assert_eq!(since.elapsed(), PATIENCE, "{answer:?}");
        for refused in refused {
            let error = refused.unwrap_err();
            assert!(
                matches!(&error, HttpError::Cookies(CookieBackendError::Store(store)) if store.is_connection()),
                "{error:?}"
            );
        }
        held.expect("a client that is there needs no store");

        // Nothing of it stays: with the store back the client is made, and
        // has its whole time.
        backend.to(Answer::After(PATIENCE / 2));
        factory.client(&strangers[0], &endpoint).await.unwrap();
    }
}

/// F359: a store that is slow and answers fails nobody, however many wait
/// for one another.
#[tokio::test(start_paused = true)]
async fn clients_that_wait_for_loads_that_are_answered_are_all_made() {
    let proxy = TestProxy::start().await;
    let endpoint = proxy.endpoint();
    let backend = Arc::new(Told::default());
    let factory = ClientFactory::new(HttpSettings::default(), backend.clone());
    backend.to(Answer::After(Duration::from_secs(4)));
    let strangers = [(); 4].map(|()| stranger());
    let made = join_all(
        strangers
            .iter()
            .map(|stranger| factory.client(stranger, &endpoint)),
    )
    .await;
    for client in made {
        client.unwrap();
    }
}

/// F365: only what the store left unanswered is taken off the time of who
/// waited meanwhile. A refusal at once took none of it, and failed clients
/// that had waited for loads that were answered; a load whose caller was
/// cancelled took all of it, and was forgotten.
#[tokio::test(start_paused = true)]
async fn a_client_that_waited_loses_only_the_time_the_store_was_silent() {
    let proxy = TestProxy::start().await;
    let endpoint = proxy.endpoint();
    let backend = Arc::new(Told::default());
    let factory = ClientFactory::new(HttpSettings::default(), backend.clone());
    let [first, second, third] = [(); 3].map(|()| stranger());

    // Answered after 9 s, refused at once, answered after 9 s.
    backend.to(Answer::After(PATIENCE * 9 / 10));
    let turns = async {
        tokio::time::sleep(PATIENCE / 2).await;
        backend.to(Answer::AwayAfter(Duration::ZERO));
        tokio::time::sleep(PATIENCE / 2).await;
        backend.to(Answer::After(PATIENCE * 9 / 10));
    };
    let refused_at_once = async {
        let refused = factory.client(&second, &endpoint).await;
        backend.to(Answer::After(PATIENCE * 9 / 10));
        refused
    };
    let (made, refused, last, ()) = tokio::join!(
        factory.client(&first, &endpoint),
        refused_at_once,
        factory.client(&third, &endpoint),
        turns
    );
    made.unwrap();
    refused.unwrap_err();
    last.unwrap();

    // A silent load, cancelled after 6 s: who waited through it has 4 s.
    backend.to(Answer::Never);
    let [cancelled, waiting, late] = [(); 3].map(|()| stranger());
    let since = Instant::now();
    let (cancelled, refused) = tokio::join!(
        tokio::time::timeout(PATIENCE * 6 / 10, factory.client(&cancelled, &endpoint)),
        factory.client(&waiting, &endpoint),
    );
    assert!(cancelled.is_err());
    refused.unwrap_err();
    assert_eq!(since.elapsed(), PATIENCE);

    // Who asks later has its whole time.
    backend.to(Answer::After(PATIENCE * 9 / 10));
    factory.client(&late, &endpoint).await.unwrap();
}

/// F359: a save the store does not answer is given up in time, and what it
/// would have saved goes with the next; so it does when whoever waited for
/// the save was cancelled.
#[tokio::test(start_paused = true)]
async fn a_jar_that_was_not_saved_is_saved_the_next_time() {
    let proxy = TestProxy::start().await;
    let backend = Arc::new(Told::default());
    let factory = ClientFactory::new(HttpSettings::default(), backend.clone());
    let client = factory
        .client(&spec("chrome_149", ClaimedOs::Windows), &proxy.endpoint())
        .await
        .unwrap();
    let site = Url::parse("https://www.example.org/").unwrap();
    let owner = JarOwner::proxy(proxy.id);

    for (saved, cancelled) in [(1, false), (2, true)] {
        client
            .jar()
            .store(&site, &format!("c{saved}=v; Path=/"), Timestamp::now());
        backend.to(Answer::Never);
        let since = Instant::now();
        let patience = if cancelled {
            PATIENCE / 2
        } else {
            PATIENCE * 2
        };
        let ended = tokio::time::timeout(patience, client.persist()).await;
        assert_eq!(ended.is_err(), cancelled);
        assert_eq!(since.elapsed(), patience.min(PATIENCE));

        backend.to(Answer::AtOnce);
        let held = async || backend.load(owner).await.unwrap().cookies.len();
        assert_eq!(held().await, saved - 1);
        client.persist().await;
        assert_eq!(held().await, saved);
    }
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
    let now = kage_core::duration::whole_micros(Timestamp::now());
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
