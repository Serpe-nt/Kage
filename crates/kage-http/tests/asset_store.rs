//! What a persona remembers of a site's assets, on its real store (spec
//! §9, F26): Postgres through `kage-store`. It outlives a restart, is one
//! persona's alone, holds nothing the site forbids to keep and nothing of
//! level 0, and a fetch goes on without it when the database does not
//! answer.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;
#[path = "common/db.rs"]
mod db;

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use common::{TestProxy, spec};
use db::TestDb;
use kage_core::domain::{ClaimedOs, ProxyState};
use kage_core::ids::PersonaId;
use kage_core::seed::Seed;
use kage_core::ssrf::SsrfPolicy;
use kage_http::{
    AssetBackend, AssetBackendError, AssetOwner, ClientFactory, DigestKey, FetchSpec, Guard,
    HttpClient, HttpSettings, PlainSpec, StoreAssets, StoreCookies, SubresourceReport,
};
use kage_store::Store;
use kage_store::repo::HttpAsset;
use url::Url;
use wiremock::matchers::{header, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

const MASTER_KEY: [u8; 32] = [7; 32];

const PAGE: &str = "<!doctype html><html><head>\
     <link rel=stylesheet href=\"/fresh.css?build=7\">\
     <script src=\"/validated.js\"></script>\
     <script src=\"/secret.js\"></script>\
     <script src=\"/anyone.js\"></script>\
     <link rel=icon href=\"/icon.png\"></head><body></body></html>";

/// Every asset of [`PAGE`], in the order a browser asks.
const ALL: [&str; 5] = [
    "/fresh.css",
    "/validated.js",
    "/secret.js",
    "/anyone.js",
    "/icon.png",
];

async fn site() -> MockServer {
    let server = MockServer::start().await;
    let ok = || ResponseTemplate::new(200);
    for (at, response) in [
        ("/shop", ok().set_body_raw(PAGE, "text/html")),
        (
            "/fresh.css",
            ok().insert_header("cache-control", "max-age=86400"),
        ),
        ("/validated.js", ok().insert_header("etag", "\"v-1\"")),
        (
            "/secret.js",
            ok().insert_header("cache-control", "no-store, max-age=86400")
                .insert_header("etag", "\"s-1\""),
        ),
        (
            "/anyone.js",
            ok().insert_header("cache-control", "max-age=86400")
                .insert_header("etag", "\"a-1\"")
                .insert_header("vary", "*"),
        ),
        (
            "/icon.png",
            ok().insert_header("cache-control", "max-age=86400")
                .insert_header("vary", "Accept-Encoding"),
        ),
    ] {
        Mock::given(path(at))
            .respond_with(response)
            .mount(&server)
            .await;
    }
    server
}

/// The requests for assets since the last look: the path, and the
/// validator it carried.
async fn asked(server: &MockServer) -> Vec<(String, Option<String>)> {
    let mut seen: Vec<_> = server
        .received_requests()
        .await
        .unwrap()
        .iter()
        .filter(|request| request.url.path() != "/shop")
        .map(|request| {
            (
                request.url.path().to_owned(),
                (request.headers.get("if-none-match"))
                    .map(|value| value.to_str().unwrap().to_owned()),
            )
        })
        .collect();
    seen.sort_by_key(|(at, _)| ALL.iter().position(|known| known == at));
    seen
}

fn plainly(paths: &[&str]) -> Vec<(String, Option<String>)> {
    paths.iter().map(|at| ((*at).to_owned(), None)).collect()
}

/// A factory on this database, as a server that has just started has one.
fn factory(store: &Store) -> ClientFactory {
    ClientFactory::new(
        HttpSettings::default(),
        Arc::new(StoreCookies::new(store.clone())),
    )
    .with_assets(Arc::new(StoreAssets::new(store.clone(), MASTER_KEY)))
}

async fn client(factory: &ClientFactory, proxy: &TestProxy, persona: PersonaId) -> Arc<HttpClient> {
    let spec = spec("chrome_149", ClaimedOs::Linux).for_persona(persona);
    factory.client(&spec, &proxy.endpoint()).await.unwrap()
}

async fn visit(client: &HttpClient) -> SubresourceReport {
    let mut page = FetchSpec::get(
        Url::parse("http://site.kage.test/shop").unwrap(),
        SsrfPolicy::default(),
    );
    page.fetch_subresources = Some(true);
    page.seed = Some(Seed::from_u64(7));
    let fetched = client.fetch(&page).await.unwrap();
    assert_eq!(fetched.status, 200);
    let report = fetched.subresources.unwrap();
    assert!(
        report.assets.iter().all(|asset| asset.error.is_none()),
        "{report:?}"
    );
    report
}

async fn proxied(db: &TestDb, server: &MockServer) -> TestProxy {
    let proxy = TestProxy::start().await;
    proxy.route("site.kage.test:80", *server.address());
    db.adopt(proxy.id, ProxyState::Healthy).await;
    proxy
}

/// F26: a restart is not a cleared cache. The persona asks again only for
/// what a browser would ask again (`Vary: *` among it); another one asks for
/// everything, and a response the site forbids to keep left nothing in the
/// store.
#[tokio::test(flavor = "multi_thread")]
async fn a_personas_cache_outlives_a_restart_and_is_nobody_elses() {
    let db = TestDb::migrated().await;
    let server = site().await;
    let proxy = proxied(&db, &server).await;
    let persona = db.persona(proxy.id).await;
    let assets = db.store.http_assets();

    let before = factory(&db.store);
    visit(client(&before, &proxy, persona).await.as_ref()).await;
    assert_eq!(asked(&server).await, plainly(&ALL));
    let mut kept: Vec<String> = assets
        .list(persona, proxy.id)
        .await
        .unwrap()
        .into_iter()
        .map(|asset| asset.url)
        .collect();
    kept.sort();
    assert_eq!(
        kept,
        [
            "http://site.kage.test/anyone.js",
            "http://site.kage.test/fresh.css?build=7",
            "http://site.kage.test/icon.png",
            "http://site.kage.test/validated.js",
        ]
    );
    drop(before);

    // The server starts again.
    let after = factory(&db.store);
    let server = site().await;
    proxy.route("site.kage.test:80", *server.address());
    visit(client(&after, &proxy, persona).await.as_ref()).await;
    let again = vec![
        ("/validated.js".to_owned(), Some("\"v-1\"".to_owned())),
        ("/secret.js".to_owned(), None),
        ("/anyone.js".to_owned(), Some("\"a-1\"".to_owned())),
    ];
    assert_eq!(asked(&server).await, again);

    // Another persona, behind an address of its own, on the same pages.
    let server = site().await;
    let elsewhere = proxied(&db, &server).await;
    let other = db.persona(elsewhere.id).await;
    visit(client(&after, &elsewhere, other).await.as_ref()).await;
    assert_eq!(asked(&server).await, plainly(&ALL));
    assert_eq!(assets.count(other).await.unwrap(), 4);

    // A persona generated behind the first one's address, whose rows were
    // not reached yet: it starts with nothing.
    db.retire(persona).await;
    let successor = db.persona(proxy.id).await;
    assert_eq!(assets.count(persona).await.unwrap(), 4);
    let server = site().await;
    proxy.route("site.kage.test:80", *server.address());
    visit(client(&after, &proxy, successor).await.as_ref()).await;
    assert_eq!(asked(&server).await, plainly(&ALL));

    // The store gives a retired persona's cache to nobody, nor a live
    // one's to a client behind another address.
    let backend = StoreAssets::new(db.store.clone(), MASTER_KEY);
    for (proxy, persona) in [(proxy.id, persona), (elsewhere.id, successor)] {
        let owner = AssetOwner { proxy, persona };
        assert_eq!(backend.load(owner).await.unwrap(), []);
        assert!(matches!(
            backend.save(owner, &[], &["x".to_owned()]).await,
            Err(AssetBackendError::PersonaGone(id)) if id == persona
        ));
    }
}

/// A client that is rebuilt because its persona's proxy has a new login
/// keeps what it remembers, as it keeps its cookies.
#[tokio::test(flavor = "multi_thread")]
async fn a_new_login_at_the_proxy_leaves_the_cache_as_it_was() {
    let server = site().await;
    let proxy = TestProxy::start().await;
    proxy.route("site.kage.test:80", *server.address());
    let factory = ClientFactory::in_memory(HttpSettings::default());
    let first = client(&factory, &proxy, PersonaId::new()).await;
    visit(&first).await;
    assert_eq!(first.assets().len(), 4);

    let spec = spec("chrome_149", ClaimedOs::Linux).for_persona(first.persona().unwrap());
    let moved = factory
        .client(&spec, &proxy.endpoint_with("user", "another"))
        .await
        .unwrap();
    assert!(!Arc::ptr_eq(&first, &moved));
    assert_eq!(moved.assets().len(), 4);
}

/// A store that counts how often it is read.
#[derive(Debug, Default)]
struct Counted(AtomicUsize);

#[async_trait::async_trait]
impl AssetBackend for Counted {
    fn digest_key(&self, persona: PersonaId) -> DigestKey {
        DigestKey::new(&MASTER_KEY, persona)
    }

    async fn load(&self, _: AssetOwner) -> Result<Vec<HttpAsset>, AssetBackendError> {
        self.0.fetch_add(1, Ordering::Relaxed);
        Ok(Vec::new())
    }

    async fn save(
        &self,
        _: AssetOwner,
        _: &[HttpAsset],
        _: &[String],
    ) -> Result<(), AssetBackendError> {
        Ok(())
    }
}

/// The stored cache is read once, by the first fetch that wants assets:
/// not when the client is made, for which every other persona's waits, and
/// not by a fetch of the page alone.
#[tokio::test(flavor = "multi_thread")]
async fn the_stored_cache_is_read_when_a_fetch_first_wants_assets() {
    let server = site().await;
    let proxy = TestProxy::start().await;
    proxy.route("site.kage.test:80", *server.address());
    let backend = Arc::new(Counted::default());
    let shared: Arc<dyn AssetBackend> = backend.clone();
    let factory = ClientFactory::in_memory(HttpSettings::default()).with_assets(shared);
    let client = client(&factory, &proxy, PersonaId::new()).await;
    let mut page = FetchSpec::get(
        Url::parse("http://site.kage.test/shop").unwrap(),
        SsrfPolicy::default(),
    );
    page.fetch_subresources = Some(false);
    client.fetch(&page).await.unwrap();
    page.fetch_subresources = Some(true);
    page.method = http::Method::HEAD;
    client.fetch(&page).await.unwrap();
    assert_eq!(backend.0.load(Ordering::Relaxed), 0);
    visit(&client).await;
    visit(&client).await;
    assert_eq!(backend.0.load(Ordering::Relaxed), 1);
}

/// What was remembered goes with an answer that is no asset, a redirect to
/// another site among them, whatever became of its body.
#[tokio::test(flavor = "multi_thread")]
async fn an_answer_that_is_no_asset_ends_what_was_remembered() {
    let server = site().await;
    let proxy = TestProxy::start().await;
    proxy.route("site.kage.test:80", *server.address());
    let mut settings = HttpSettings::default();
    settings.subresources.max_bytes_each = 1024;
    let factory = ClientFactory::in_memory(settings);
    let client = client(&factory, &proxy, PersonaId::new()).await;
    visit(&client).await;
    assert_eq!(client.assets().len(), 4);
    let away = ResponseTemplate::new(302).insert_header("location", "http://other.test/a.js");
    for (at, answer) in [
        // Longer than an asset may be.
        (
            "/validated.js",
            ResponseTemplate::new(404).set_body_string("x".repeat(2048)),
        ),
        ("/anyone.js", away),
    ] {
        Mock::given(path(at))
            .respond_with(answer)
            .with_priority(1)
            .mount(&server)
            .await;
    }
    let mut page = FetchSpec::get(
        Url::parse("http://site.kage.test/shop").unwrap(),
        SsrfPolicy::default(),
    );
    page.fetch_subresources = Some(true);
    client.fetch(&page).await.unwrap();
    assert_eq!(client.assets().len(), 2);
}

/// An asset that varies by `Cookie` holds while the persona's own cookies
/// for it are as they were, over a restart too; when one changed the site
/// is asked by the validator. Nothing of a cookie is in the table. What a
/// redirect leads to is kept under its own address.
#[tokio::test(flavor = "multi_thread")]
async fn an_asset_that_varies_by_cookie_is_compared_with_the_personas_own() {
    let db = TestDb::migrated().await;
    let server = MockServer::start().await;
    let page = |cookie: &str| {
        ResponseTemplate::new(200)
            .insert_header("set-cookie", format!("visitor={cookie}; Max-Age=86400"))
            .set_body_raw(
                "<html><head><script src=\"/moved.js\"></script>\
                 <link rel=icon href=\"/icon.png\"></head></html>",
                "text/html",
            )
    };
    let kept = |status: u16| {
        ResponseTemplate::new(status)
            .insert_header("cache-control", "max-age=86400")
            .insert_header("etag", "\"v-1\"")
            .insert_header("vary", "Cookie")
    };
    for (at, response) in [
        ("/shop", page("s3cret-1")),
        (
            "/moved.js",
            ResponseTemplate::new(302).insert_header("location", "/visitor.js"),
        ),
        ("/visitor.js", kept(200)),
        (
            "/icon.png",
            ResponseTemplate::new(200).insert_header("cache-control", "max-age=86400"),
        ),
    ] {
        Mock::given(path(at))
            .respond_with(response)
            .with_priority(9)
            .mount(&server)
            .await;
    }
    let proxy = proxied(&db, &server).await;
    let persona = db.persona(proxy.id).await;
    let since = async |visits: usize| {
        let requests = server.received_requests().await.unwrap();
        let start = (requests.iter().enumerate())
            .filter(|(_, request)| request.url.path() == "/shop")
            .nth(visits - 1)
            .unwrap()
            .0;
        (requests[start + 1..].iter())
            .map(|request| {
                let validator = request.headers.get("if-none-match");
                format!(
                    "{}{}",
                    request.url.path(),
                    if validator.is_some() { "?" } else { "" }
                )
            })
            .collect::<Vec<_>>()
    };

    visit(client(&factory(&db.store), &proxy, persona).await.as_ref()).await;
    assert_eq!(since(1).await, ["/moved.js", "/visitor.js", "/icon.png"]);
    let report = visit(client(&factory(&db.store), &proxy, persona).await.as_ref()).await;
    assert_eq!(since(2).await, ["/moved.js"]);
    assert!(report.assets[0].from_cache);

    // The site gives the persona another cookie.
    Mock::given(path("/shop"))
        .respond_with(page("s3cret-2"))
        .with_priority(1)
        .mount(&server)
        .await;
    Mock::given(path("/visitor.js"))
        .and(header("if-none-match", "\"v-1\""))
        .respond_with(kept(304))
        .with_priority(1)
        .mount(&server)
        .await;
    visit(client(&factory(&db.store), &proxy, persona).await.as_ref()).await;
    assert_eq!(since(3).await, ["/moved.js", "/visitor.js?"]);
    // The answer was for the new cookie.
    visit(client(&factory(&db.store), &proxy, persona).await.as_ref()).await;
    assert_eq!(since(4).await, ["/moved.js"]);

    let rows: Vec<String> =
        sqlx::query_scalar("SELECT http_assets::text FROM http_assets ORDER BY url")
            .fetch_all(db.store.pool())
            .await
            .unwrap();
    assert_eq!(rows.len(), 2);
    assert!(
        rows[1].contains("/visitor.js") && rows[1].contains("cookie="),
        "{rows:?}"
    );
    assert!(!rows.concat().contains("s3cret"), "{rows:?}");

    // With another master key the digests say nothing: it is asked again.
    let rekeyed = ClientFactory::new(
        HttpSettings::default(),
        Arc::new(StoreCookies::new(db.store.clone())),
    )
    .with_assets(Arc::new(StoreAssets::new(db.store.clone(), [8; 32])));
    visit(client(&rekeyed, &proxy, persona).await.as_ref()).await;
    assert_eq!(since(5).await, ["/moved.js", "/visitor.js?"]);
}

/// Freshness is the clock's, not the process's: what ran out while Kage
/// was down is revalidated, or asked for plainly where there is nothing to
/// revalidate it with, and that row goes.
#[tokio::test(flavor = "multi_thread")]
async fn what_ran_out_while_kage_was_down_is_asked_for_again() {
    let db = TestDb::migrated().await;
    let server = site().await;
    let proxy = proxied(&db, &server).await;
    let persona = db.persona(proxy.id).await;
    visit(client(&factory(&db.store), &proxy, persona).await.as_ref()).await;

    // An hour goes by for the three that were fresh for a day; the icon
    // gets a validator.
    sqlx::query(
        "UPDATE http_assets SET fresh_until = now() - interval '1 hour',
                etag = CASE WHEN url LIKE '%icon%' THEN '\"i-1\"' ELSE etag END
         WHERE fresh_until IS NOT NULL",
    )
    .execute(db.store.pool())
    .await
    .unwrap();
    let server = site().await;
    // The site has nothing to keep of the stylesheet any more.
    Mock::given(path("/fresh.css"))
        .respond_with(ResponseTemplate::new(200))
        .with_priority(1)
        .mount(&server)
        .await;
    proxy.route("site.kage.test:80", *server.address());
    visit(client(&factory(&db.store), &proxy, persona).await.as_ref()).await;
    let expected = vec![
        ("/fresh.css".to_owned(), None),
        ("/validated.js".to_owned(), Some("\"v-1\"".to_owned())),
        ("/secret.js".to_owned(), None),
        ("/anyone.js".to_owned(), Some("\"a-1\"".to_owned())),
        ("/icon.png".to_owned(), Some("\"i-1\"".to_owned())),
    ];
    assert_eq!(asked(&server).await, expected);
    let left = db
        .store
        .http_assets()
        .list(persona, proxy.id)
        .await
        .unwrap();
    assert_eq!(left.len(), 3);
    assert!(left.iter().all(|asset| !asset.url.contains("fresh.css")));
}

/// The database stops answering while the client runs: its fetches are as
/// they were, the cache works on in memory, and what the store missed is
/// written once it is back.
#[tokio::test(flavor = "multi_thread")]
async fn a_fetch_goes_on_without_the_database_and_the_store_catches_up() {
    let db = TestDb::migrated().await;
    let server = site().await;
    let proxy = proxied(&db, &server).await;
    let persona = db.persona(proxy.id).await;
    let factory = factory(&db.store);
    let client = client(&factory, &proxy, persona).await;

    db.container.pause().await.unwrap();
    visit(&client).await;
    assert_eq!(asked(&server).await, plainly(&ALL));
    let report = visit(&client).await;
    let spared: Vec<&str> = (report.assets.iter())
        .filter(|asset| asset.from_cache)
        .map(|asset| asset.url.path())
        .collect();
    assert_eq!(spared, ["/fresh.css", "/icon.png"]);
    db.container.unpause().await.unwrap();

    // However long the database takes to come back: the next fetch that
    // finds it there writes all of it.
    let caught_up = tokio::time::timeout(Duration::from_secs(120), async {
        loop {
            visit(&client).await;
            if db.store.http_assets().count(persona).await.ok() == Some(4) {
                break;
            }
        }
    });
    caught_up.await.expect("the store never caught up");
}

/// D50: a request of level 0 leaves nothing here, least of all one that
/// carries the caller's own login. Neither does a client that is no
/// persona.
#[tokio::test(flavor = "multi_thread")]
async fn level_0_and_a_client_that_is_no_persona_leave_nothing() {
    let db = TestDb::migrated().await;
    let server = site().await;
    let proxy = proxied(&db, &server).await;
    db.persona(proxy.id).await;
    let factory = factory(&db.store);
    assert!(factory.keeps_assets());

    let plain = factory.plain(&proxy.endpoint(), "kage/test").unwrap();
    let page = Url::parse("http://site.kage.test/shop").unwrap();
    let fetched = plain
        .fetch(&PlainSpec {
            url: page.clone(),
            method: http::Method::GET,
            headers: vec![
                ("Cookie".to_owned(), "sid=callers-own".to_owned()),
                ("Authorization".to_owned(), "Bearer callers-own".to_owned()),
            ],
            body: None,
            guard: Guard::Target(SsrfPolicy::default()),
            timeout: None,
            max_body_bytes: None,
            max_redirects: None,
            hop_rules: None,
        })
        .await
        .unwrap();
    assert_eq!(fetched.status, 200);
    assert_eq!(fetched.subresources, None);

    let nobody = factory
        .client(&spec("chrome_149", ClaimedOs::Linux), &proxy.endpoint())
        .await
        .unwrap();
    visit(&nobody).await;
    assert_eq!(nobody.assets().len(), 4);
    let probe = factory
        .ephemeral(&spec("chrome_149", ClaimedOs::Linux), &proxy.endpoint())
        .unwrap();
    visit(&probe).await;

    let rows: i64 = sqlx::query_scalar("SELECT count(*) FROM http_assets")
        .fetch_one(db.store.pool())
        .await
        .unwrap();
    assert_eq!(rows, 0);
}
