//! The lists served at a URL (spec §7.1, F70), against a server of the
//! test's own and made-up entries: what the conformance suite does not see.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::sync::Arc;
use std::time::{Duration, Instant};

use common::{MASTER_KEY_BYTES, TestDb};
use kage_core::alert::{AlertKind, MemoryAlertSink};
use kage_core::config::{ListSource, ListUrlConfig};
use kage_core::duration::HumanDuration;
use kage_core::secret::Secret;
use kage_core::seed::Seed;
use kage_proxy::{
    CredentialCipher, ListUrlProvider, Pool, PoolParts, PoolRules, ProviderError, ProxyProvider,
    SystemClock,
};
use wiremock::matchers::path;
use wiremock::{Mock, MockServer, ResponseTemplate};

/// What opens the made-up lists.
const OPENER: &str = "made-up-list-opener";

fn source(name: &str, server: &MockServer, country: Option<&str>) -> ListSource {
    ListSource {
        name: name.to_owned(),
        url: Secret::new(format!("{}/{name}?t={OPENER}", server.uri())),
        country: country.map(|code| code.parse().unwrap()),
        locale: None,
        timezone: None,
        city: country.map(|_| "Vienna".to_owned()),
    }
}

fn config() -> ListUrlConfig {
    ListUrlConfig {
        requests_per_minute: 60_000,
        timeout: HumanDuration::from_secs(5),
        max_bytes: 2048,
        ..ListUrlConfig::default()
    }
}

fn provider(sources: Vec<ListSource>) -> ListUrlProvider {
    ListUrlProvider::new(sources, &config(), None).unwrap()
}

async fn serve(server: &MockServer, name: &str, answer: ResponseTemplate) {
    Mock::given(path(format!("/{name}")))
        .respond_with(answer)
        .mount(server)
        .await;
}

fn text(body: &str) -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_string(body)
}

fn lines(range: std::ops::Range<u8>) -> String {
    range
        .map(|n| format!("198.51.100.{n}:8080:user:pass"))
        .collect::<Vec<_>>()
        .join("\n")
}

#[tokio::test]
async fn every_source_gives_its_proxies_what_it_declares() {
    let server = MockServer::start().await;
    serve(&server, "vienna", text(&lines(1..3))).await;
    serve(&server, "exits", text("198.51.100.9:3128\n")).await;
    let provider = provider(vec![
        source("vienna", &server, Some("AT")),
        source("exits", &server, None),
    ]);

    let listed = provider.list().await.unwrap();

    assert_eq!(listed.len(), 3);
    assert_eq!(listed[0].provider_ref, "198.51.100.1:8080");
    assert_eq!(listed[1].country.unwrap().as_str(), "AT");
    assert_eq!(listed[1].city.as_deref(), Some("Vienna"));
    assert_eq!(listed[2].country, None);
    assert!(listed[2].username.is_empty() && listed[2].password.is_empty());
    // A plain client that says what it is.
    let asked = server.received_requests().await.unwrap();
    assert_eq!(asked.len(), 2);
    for request in asked {
        let agent = request.headers.get("user-agent").unwrap().to_str().unwrap();
        assert!(agent.starts_with("kage/"), "{agent}");
        assert!(request.headers.get("referer").is_none());
    }
}

/// Every answer that is no list, as the error it is: none names the URL,
/// where a redirect leads, or what the server said.
#[tokio::test]
async fn an_answer_that_is_no_list_is_an_error_that_tells_no_secret() {
    let server = MockServer::start().await;
    let elsewhere = format!("{}/elsewhere?t={OPENER}", server.uri());
    for (name, answer) in [
        (
            "moved",
            ResponseTemplate::new(302).insert_header("Location", elsewhere.as_str()),
        ),
        ("gone", ResponseTemplate::new(404).set_body_string(OPENER)),
        ("shut", ResponseTemplate::new(403).set_body_string(OPENER)),
        (
            "busy",
            ResponseTemplate::new(429).insert_header("Retry-After", "600"),
        ),
        ("long", text(&"x".repeat(2049))),
        ("page", text(&format!("<html>{OPENER}</html>"))),
        ("empty", text("\n")),
        ("own", text("198.51.100.1:8080:user:pass:DE")),
        (
            "bytes",
            ResponseTemplate::new(200).set_body_bytes([0xff, 0xfe]),
        ),
    ] {
        serve(&server, name, answer).await;
    }
    serve(&server, "elsewhere", text(&lines(1..3))).await;
    for (name, said) in [
        (
            "moved",
            "HTTP 302: the list moved: a redirect is not followed",
        ),
        ("gone", "HTTP 404: the list gone: no list was served"),
        (
            "shut",
            "the server refused the URL of the list shut (HTTP 403)",
        ),
        ("busy", "the server of the list busy is rate limiting"),
        (
            "long",
            "the list long is longer than list_url.max_bytes (2048)",
        ),
        ("page", "the list page: line 1"),
        ("empty", "the list empty: it names no proxy"),
        ("own", "the list own: proxy 1 has a country of its own"),
        ("bytes", "the list bytes is not plain text"),
    ] {
        let before = server.received_requests().await.unwrap().len();
        let error = provider(vec![source(name, &server, Some("AT"))])
            .list()
            .await
            .unwrap_err()
            .to_string();
        assert!(error.contains(said), "{name}: {error}");
        assert!(!error.contains(OPENER), "{error}");
        assert!(!error.contains("127.0.0.1"), "{error}");
        // Asked once: asking again would change nothing. And the redirect
        // was not followed.
        let asked = server.received_requests().await.unwrap();
        assert_eq!(asked.len(), before + 1, "{name}");
        assert_eq!(asked[before].url.path(), format!("/{name}"));
    }
}

/// A list exactly as long as allowed is read.
#[tokio::test]
async fn the_cap_is_the_longest_list() {
    let server = MockServer::start().await;
    let list = lines(1..3);
    let padded = format!("{list}#{}", "x".repeat(2047 - list.len()));
    assert_eq!(padded.len(), 2048);
    serve(&server, "full", text(&padded)).await;
    let listed = provider(vec![source("full", &server, Some("AT"))])
        .list()
        .await;
    assert_eq!(listed.unwrap().len(), 2);
}

#[tokio::test]
async fn one_address_in_two_places_is_refused_by_name() {
    let server = MockServer::start().await;
    serve(&server, "a", text(&lines(1..3))).await;
    serve(&server, "b", text(&lines(2..4))).await;
    serve(&server, "twice", text("H.example:1:u:a\nh.example:1:u:b\n")).await;
    for (sources, said) in [
        (
            ["a", "b"].as_slice(),
            "the list b names a host and port that the list a",
        ),
        (
            &["twice"],
            "the list twice names a host and port that the list twice",
        ),
    ] {
        let sources = sources
            .iter()
            .map(|name| source(name, &server, Some("AT")))
            .collect();
        let error = provider(sources).list().await.unwrap_err();
        assert!(matches!(error, ProviderError::Decode(_)), "{error:?}");
        assert!(error.to_string().contains(said), "{error}");
    }
}

/// An answer whose end is the connection's end may have been cut: half a
/// line would be a proxy with another password.
#[tokio::test]
async fn a_list_that_may_be_cut_is_no_list() {
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        for (coding, list) in [
            ("", "h.example:1:user:pa"),
            // A coding that is not `chunked` tells no end either (F639).
            ("Transfer-Encoding: identity\r\n", "h.example:1:user:pa"),
            ("", "h.example:1:user:pass\n"),
        ] {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut asked = Vec::new();
            while !asked.ends_with(b"\r\n\r\n") {
                asked.push(stream.read_u8().await.unwrap());
            }
            let answer = format!("HTTP/1.1 200 OK\r\nConnection: close\r\n{coding}\r\n{list}");
            stream.write_all(answer.as_bytes()).await.unwrap();
            stream.shutdown().await.unwrap();
        }
    });
    let provider = provider(vec![ListSource {
        name: "cut".to_owned(),
        url: Secret::new(format!("http://{address}/{OPENER}")),
        country: None,
        locale: None,
        timezone: None,
        city: None,
    }]);
    for _ in 0..2 {
        let error = provider.list().await.unwrap_err();
        assert!(matches!(error, ProviderError::Decode(_)), "{error:?}");
        assert!(
            error.to_string().contains("the list cut may be cut"),
            "{error}"
        );
    }
    let listed = provider.list().await.unwrap();
    assert_eq!(listed[0].password.expose(), "pass");
    server.await.unwrap();
}

/// A server error passes with another try; a limit that would hold the
/// sync for long ends it, and the source is not asked before its time.
#[tokio::test]
async fn failures_that_pass_are_waited_out_and_long_limits_are_kept() {
    let server = MockServer::start().await;
    Mock::given(path("/tired"))
        .respond_with(ResponseTemplate::new(503))
        .up_to_n_times(2)
        .mount(&server)
        .await;
    serve(&server, "tired", text(&lines(1..3))).await;
    let tired = provider(vec![source("tired", &server, Some("AT"))]);
    assert_eq!(tired.list().await.unwrap().len(), 2);

    serve(
        &server,
        "limited",
        ResponseTemplate::new(429).insert_header("Retry-After", "600"),
    )
    .await;
    let limited = provider(vec![source("limited", &server, Some("AT"))]);
    let started = Instant::now();
    for _ in 0..2 {
        assert!(matches!(
            limited.list().await,
            Err(ProviderError::RateLimited { retry_after, .. }) if retry_after > Duration::from_mins(9)
        ));
    }
    assert!(started.elapsed() < Duration::from_secs(20));
    let asked = server.received_requests().await.unwrap();
    let limited = asked
        .iter()
        .filter(|request| request.url.path() == "/limited");
    assert_eq!(limited.count(), 1);
}

/// A 429 may name its wait as a date as well as in seconds: one a few
/// seconds ahead is waited out, and the sync has its list.
#[tokio::test]
async fn a_wait_told_as_a_date_is_waited_out() {
    let server = MockServer::start().await;
    let at = jiff::Timestamp::now() + jiff::SignedDuration::from_secs(4);
    let date = jiff::fmt::rfc2822::DateTimePrinter::new()
        .timestamp_to_rfc9110_string(&at)
        .unwrap();
    Mock::given(path("/dated"))
        .respond_with(ResponseTemplate::new(429).insert_header("Retry-After", date.as_str()))
        .up_to_n_times(1)
        .mount(&server)
        .await;
    serve(&server, "dated", text(&lines(1..3))).await;
    let dated = provider(vec![source("dated", &server, Some("AT"))]);
    let started = Instant::now();
    assert_eq!(dated.list().await.unwrap().len(), 2);
    assert!(started.elapsed() >= Duration::from_secs(1));
}

/// The configured sources are asked over https with the operator's own
/// authorities besides the public ones, and never over anything else.
#[tokio::test]
async fn the_provider_is_built_from_the_configuration() {
    let from = |sources: Option<&str>, anchors: Option<&[u8]>| {
        let config = ListUrlConfig {
            sources: sources.map(Secret::new),
            ..ListUrlConfig::default()
        };
        ListUrlProvider::from_config(&config, anchors)
    };
    let good = "sources: [{name: a, url: 'https://localhost:9/made-up-list-opener'}]";
    let printed = format!("{:?}", from(Some(good), None).unwrap());
    assert_eq!(printed, r#"ListUrlProvider { sources: ["a"], .. }"#);
    for (sources, anchors, said) in [
        (None, None, "KAGE__LIST_URL__SOURCES is not set"),
        (
            Some("sources: [{name: a, url: 'http://localhost/made-up-list-opener'}]"),
            None,
            "must be https",
        ),
        (
            Some(good),
            Some(b"no certificate".as_slice()),
            "http.ca_file",
        ),
    ] {
        let error = from(sources, anchors).unwrap_err().to_string();
        assert!(error.contains(said), "{error}");
        assert!(!error.contains(OPENER), "{error}");
    }
}

/// Whoever builds the provider: a list is never asked for in the clear.
#[test]
fn a_source_that_is_not_https_builds_no_provider() {
    for url in [
        "http://vendor.example",
        "ftp://127.0.0.1",
        "http://localhost.example",
    ] {
        let source = ListSource {
            name: "a".to_owned(),
            url: Secret::new(format!("{url}/{OPENER}")),
            country: None,
            locale: None,
            timezone: None,
            city: None,
        };
        let error = ListUrlProvider::new(vec![source], &config(), None).unwrap_err();
        let said = "the provider client cannot be set up: the url of the list a must be https";
        assert_eq!(error.to_string(), said);
    }
}

/// Through the pool: a source that fails takes nobody's proxies away, a
/// list cut by more than half is doubted, since it is the vendor's word,
/// and no alert tells where a list is.
#[tokio::test]
async fn the_pool_doubts_a_served_list_and_keeps_what_it_has() {
    let db = TestDb::migrated().await;
    let server = MockServer::start().await;
    Mock::given(path("/a"))
        .respond_with(text(&lines(1..6)))
        .up_to_n_times(1)
        .mount(&server)
        .await;
    Mock::given(path("/a"))
        .respond_with(ResponseTemplate::new(404).set_body_string(OPENER))
        .up_to_n_times(1)
        .mount(&server)
        .await;
    serve(&server, "a", text(&lines(1..3))).await;
    let alerts = Arc::new(MemoryAlertSink::default());
    let pool = Pool::new(PoolParts {
        store: db.store.clone(),
        provider: Some(Arc::new(provider(vec![source("a", &server, Some("AT"))]))),
        cipher: CredentialCipher::new(&MASTER_KEY_BYTES),
        rules: PoolRules::default(),
        missing_syncs: 1,
        alerts: alerts.clone(),
        clock: Arc::new(SystemClock),
        seed: Seed::derive("test", &[b"list-url"]),
    });
    let first = pool.reconcile().await.unwrap();
    assert_eq!(first.added.len(), 5);
    let failed = pool.reconcile().await.unwrap_err().to_string();
    assert!(failed.contains("the list a"), "{failed}");
    let cut = pool.reconcile().await.unwrap();
    assert!(cut.suspect);
    assert_eq!((cut.missing.len(), cut.retired.len()), (3, 0));
    assert_eq!(db.store.proxies().list_live(None).await.unwrap().len(), 5);
    let raised = alerts.alerts();
    let kinds: Vec<AlertKind> = raised.iter().map(|alert| alert.kind).collect();
    assert!(kinds.contains(&AlertKind::ProviderSyncFailed), "{kinds:?}");
    assert!(kinds.contains(&AlertKind::ProviderListSuspect), "{kinds:?}");
    let printed = format!("{raised:?}");
    assert!(!printed.contains(OPENER) && !printed.contains(&server.uri()));
}
