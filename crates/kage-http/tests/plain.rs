//! The plain client of level 0 (spec §25) end to end, through a local
//! proxy: to wiremock over plain HTTP, and to the fingerprint echo over TLS.
//!
//! Covered here: Kage's minimal header set and its order on the wire, a
//! caller's headers and body as given, what stays denied, the cookies of
//! one redirect chain and nothing kept after it, the caller's credentials
//! only to the request's origin, redirects through the SSRF guard, and the
//! wire fingerprint against its recorded fixture.
//!
//! To record the fixture after a deliberate change (a wreq bump):
//!
//! ```text
//! KAGE_RECORD_FINGERPRINTS=1 cargo test -p kage-http --test plain
//! ```

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::path::{Path, PathBuf};

use bytes::Bytes;
use common::{ClosedHops, ScriptedResolver, TestEcho, TestProxy, factory};
use http::Method;
use kage_core::ssrf::{DeniedRange, SsrfDenial, SsrfPolicy};
use kage_http::headers::HeaderError;
use kage_http::selftest::Observed;
use kage_http::{
    ClientFactory, Guard, HttpError, PLAIN_ACCEPT, PLAIN_ACCEPT_ENCODING, PlainClient, PlainSpec,
};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use url::Url;
use wiremock::matchers::path;
use wiremock::{Mock, MockServer, ResponseTemplate};

const STRICT: SsrfPolicy = SsrfPolicy {
    allow_ip_targets: false,
};

const AGENT: &str = concat!("kage/", env!("CARGO_PKG_VERSION"));

fn url(text: &str) -> Url {
    Url::parse(text).unwrap()
}

fn get(text: &str) -> PlainSpec {
    PlainSpec {
        url: url(text),
        method: Method::GET,
        headers: Vec::new(),
        body: None,
        guard: Guard::Target(STRICT),
        timeout: None,
        max_body_bytes: None,
        max_redirects: None,
        hop_rules: None,
    }
}

fn with_headers(mut spec: PlainSpec, headers: &[(&str, &str)]) -> PlainSpec {
    spec.headers = headers
        .iter()
        .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
        .collect();
    spec
}

/// A proxy with two plain sites behind it, `site.kage.test` and
/// `other.kage.test`, and the echo.
struct World {
    proxy: TestProxy,
    site: MockServer,
    other: MockServer,
    echo: TestEcho,
}

impl World {
    async fn start() -> Self {
        let proxy = TestProxy::start().await;
        let site = MockServer::start().await;
        let other = MockServer::start().await;
        let echo = TestEcho::start().await;
        proxy.route("site.kage.test:80", *site.address());
        proxy.route("other.kage.test:80", *other.address());
        echo.route_through(&proxy);
        Self {
            proxy,
            site,
            other,
            echo,
        }
    }

    fn factory(&self) -> ClientFactory {
        factory(&self.echo)
    }

    fn client(&self) -> PlainClient {
        self.factory().plain(&self.proxy.endpoint(), AGENT).unwrap()
    }
}

async fn page(server: &MockServer, at: &str, response: ResponseTemplate) {
    Mock::given(path(at))
        .respond_with(response)
        .mount(server)
        .await;
}

fn redirect(status: u16, location: &str) -> ResponseTemplate {
    ResponseTemplate::new(status).insert_header("location", location)
}

async fn received(server: &MockServer) -> Vec<wiremock::Request> {
    server.received_requests().await.unwrap()
}

fn header(request: &wiremock::Request, name: &str) -> Option<String> {
    request
        .headers
        .get(name)
        .map(|value| value.to_str().unwrap().to_owned())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_plain_request_says_who_it_is_in_a_well_formed_head() {
    let world = World::start().await;
    page(
        &world.site,
        "/page",
        ResponseTemplate::new(200).set_body_string("hi"),
    )
    .await;

    let fetched = world
        .client()
        .fetch(&get("http://site.kage.test/page"))
        .await
        .unwrap();
    assert_eq!(fetched.status, 200);
    assert_eq!(fetched.text(), "hi");

    // On HTTP/1.1, as the proxy saw the head: Host first, then Kage's own
    // three, nothing else.
    let seen = world.proxy.plain();
    assert_eq!(seen.len(), 1);
    let names = seen[0].header_names();
    assert_eq!(
        &names[..4],
        ["Host", "User-Agent", "Accept", "Accept-Encoding"]
    );
    // After them, only what the proxy is told.
    assert!(
        names[4..]
            .iter()
            .all(|name| name.eq_ignore_ascii_case("proxy-authorization")),
        "{names:?}"
    );
    assert_eq!(seen[0].header("User-Agent").as_deref(), Some(AGENT));
    assert_eq!(seen[0].header("Accept").as_deref(), Some(PLAIN_ACCEPT));
    assert_eq!(
        seen[0].header("Accept-Encoding").as_deref(),
        Some(PLAIN_ACCEPT_ENCODING)
    );
    // Nothing of a browser: no fetch metadata, no client hints, no language.
    for absent in [
        "Sec-Fetch-Mode",
        "Sec-CH-UA",
        "Accept-Language",
        "Upgrade-Insecure-Requests",
        "Cookie",
    ] {
        assert_eq!(seen[0].header(absent), None, "{absent}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn on_http2_and_http1_over_tls_the_echo_sees_the_same_set() {
    let world = World::start().await;
    let client = world.client();
    for (target, version) in [
        (TestEcho::url("/"), "h2"),
        (TestEcho::h1_url("/"), "http/1.1"),
    ] {
        let fetched = client.fetch(&get(target.as_str())).await.unwrap();
        let observed = Observed::parse(&fetched.body).unwrap();
        assert_eq!(observed.http_version, version);
        let names: Vec<&str> = observed
            .headers
            .iter()
            .map(|(name, _)| name.as_str())
            .collect();
        if version == "h2" {
            assert_eq!(names, ["user-agent", "accept", "accept-encoding"]);
        } else {
            // The echo reports HTTP/1.1 names as written.
            assert_eq!(names, ["Host", "User-Agent", "Accept", "Accept-Encoding"]);
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_callers_headers_and_body_go_as_given_and_its_own_agent_replaces_kages() {
    let world = World::start().await;
    page(&world.site, "/api", ResponseTemplate::new(201)).await;
    let mut spec = with_headers(
        get("http://site.kage.test/api"),
        &[
            ("User-Agent", "my-tool/3.1"),
            ("X-Request-Trace", "abc"),
            ("Content-Type", "application/json"),
            ("Accept", "application/json"),
            ("Cookie", "session=s1"),
            ("Authorization", "Bearer t0ken"),
            ("Sec-CH-UA", "\"Any\";v=\"1\""),
        ],
    );
    spec.method = Method::POST;
    spec.body = Some(Bytes::from_static(b"{\"a\":1}"));

    let fetched = world.client().fetch(&spec).await.unwrap();
    assert_eq!(fetched.status, 201);

    let seen = &world.proxy.plain()[0];
    assert_eq!(seen.method, "POST");
    let names = seen.header_names();
    let at = |name: &str| names.iter().position(|found| found == name).unwrap();
    // Kage's place for the caller's own agent and accept; the rest in the
    // caller's order and spelling, after Kage's.
    assert_eq!(
        &names[..4],
        ["Host", "User-Agent", "Accept", "Accept-Encoding"]
    );
    assert!(at("X-Request-Trace") < at("Content-Type"));
    assert!(at("Content-Type") < at("Cookie"));
    assert!(at("Cookie") < at("Authorization"));
    assert!(at("Authorization") < at("Sec-CH-UA"));
    assert_eq!(seen.header("User-Agent").as_deref(), Some("my-tool/3.1"));
    assert_eq!(seen.header("Accept").as_deref(), Some("application/json"));

    let request = &received(&world.site).await[0];
    assert_eq!(request.body, b"{\"a\":1}");
    assert_eq!(header(request, "cookie").as_deref(), Some("session=s1"));
    assert_eq!(
        header(request, "authorization").as_deref(),
        Some("Bearer t0ken")
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn the_transport_the_proxy_and_the_forwarding_family_stay_kages() {
    let world = World::start().await;
    let client = world.client();
    for name in [
        "Host",
        "Connection",
        "Content-Length",
        "Transfer-Encoding",
        "Proxy-Authorization",
        "Proxy-Connection",
        "X-Forwarded-For",
        "Forwarded",
        "X-Real-IP",
        "CF-Connecting-IP",
        "Accept-Encoding",
        "Via",
    ] {
        let error = client
            .fetch(&with_headers(get("http://site.kage.test/"), &[(name, "x")]))
            .await
            .unwrap_err();
        assert!(
            matches!(&error, HttpError::Header(HeaderError::Denied { name: denied, .. }) if denied == name),
            "{name}: {error}"
        );
    }
    assert_eq!(world.proxy.plain().len(), 0, "nothing was sent");
    // Methods beyond the three are refused.
    let mut put = get("http://site.kage.test/");
    put.method = Method::PUT;
    assert!(matches!(
        client.fetch(&put).await,
        Err(HttpError::Method(_))
    ));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_cookie_set_in_the_chain_goes_to_its_later_hops_and_is_kept_by_nobody() {
    let world = World::start().await;
    page(
        &world.site,
        "/start",
        redirect(302, "/check").insert_header("set-cookie", "check=1; Path=/"),
    )
    .await;
    page(
        &world.site,
        "/check",
        ResponseTemplate::new(200).set_body_string("ok"),
    )
    .await;
    let client = world.client();

    let fetched = client
        .fetch(&get("http://site.kage.test/start"))
        .await
        .unwrap();
    assert_eq!(fetched.status, 200);
    assert_eq!(fetched.redirects().len(), 1);
    let requests = received(&world.site).await;
    assert_eq!(header(&requests[0], "cookie"), None);
    assert_eq!(header(&requests[1], "cookie").as_deref(), Some("check=1"));

    // The next request of the same client is a new chain: nothing kept.
    client
        .fetch(&get("http://site.kage.test/check"))
        .await
        .unwrap();
    assert_eq!(header(&received(&world.site).await[2], "cookie"), None);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_callers_own_headers_stay_with_the_requests_origin_and_go_again_on_the_way_back() {
    let world = World::start().await;
    page(&world.site, "/go", redirect(302, "/near")).await;
    page(
        &world.site,
        "/near",
        redirect(302, "http://other.kage.test/land"),
    )
    .await;
    page(
        &world.other,
        "/land",
        redirect(302, "http://site.kage.test/back"),
    )
    .await;
    page(&world.site, "/back", ResponseTemplate::new(200)).await;

    let fetched = world
        .client()
        .fetch(&with_headers(
            get("http://site.kage.test/go"),
            &[
                ("Cookie", "session=s1"),
                ("Authorization", "Bearer t0ken"),
                ("X-Api-Key", "k-1"),
                ("User-Agent", "my-tool/3.1"),
                ("Referer", "http://site.kage.test/list?q=1"),
                ("X-Requested-With", "kage-test"),
            ],
        ))
        .await
        .unwrap();
    assert_eq!(fetched.status, 200);
    assert_eq!(fetched.final_url.as_str(), "http://site.kage.test/back");

    let site = received(&world.site).await;
    let other = received(&world.other).await;
    // At the request's origin, a redirect within it and the way back from
    // another one included: everything the caller gave.
    assert_eq!(site.len(), 3);
    for request in &site {
        assert_eq!(header(request, "cookie").as_deref(), Some("session=s1"));
        assert_eq!(
            header(request, "authorization").as_deref(),
            Some("Bearer t0ken")
        );
        assert_eq!(header(request, "x-api-key").as_deref(), Some("k-1"));
        assert_eq!(
            header(request, "referer").as_deref(),
            Some("http://site.kage.test/list?q=1")
        );
        assert_eq!(
            header(request, "user-agent").as_deref(),
            Some("my-tool/3.1")
        );
        assert_eq!(
            header(request, "x-requested-with").as_deref(),
            Some("kage-test")
        );
    }
    // At another origin: who asks, and what is known to carry no credential.
    assert_eq!(other.len(), 1);
    for name in ["cookie", "authorization", "x-api-key", "referer"] {
        assert_eq!(header(&other[0], name), None, "{name}");
    }
    assert_eq!(
        header(&other[0], "user-agent").as_deref(),
        Some("my-tool/3.1")
    );
    assert_eq!(
        header(&other[0], "x-requested-with").as_deref(),
        Some("kage-test")
    );
}

/// F307: an origin is a scheme, a host and a port. A redirect that changes
/// any of them takes along the caller's `User-Agent`, `Accept-Language` and
/// the headers known to carry no credential, and nothing else.
#[tokio::test(flavor = "multi_thread")]
async fn a_change_of_scheme_host_or_port_leaves_a_callers_own_headers_behind() {
    let world = World::start().await;
    // The echo's name over plain HTTP too, so that only the scheme changes.
    world
        .proxy
        .route("echo.kage.test:80", *world.site.address());
    world
        .proxy
        .route("www.site.kage.test:80", *world.other.address());
    world
        .proxy
        .route("site.kage.test:8080", *world.other.address());
    page(&world.other, "/land", ResponseTemplate::new(200)).await;
    let https = TestEcho::url("/land");
    let client = world.client();

    for (at, from, to) in [
        ("/scheme", "http://echo.kage.test", https.as_str()),
        (
            "/host",
            "http://site.kage.test",
            "http://www.site.kage.test/land",
        ),
        (
            "/port",
            "http://site.kage.test",
            "http://site.kage.test:8080/land",
        ),
        (
            "/site",
            "http://site.kage.test",
            "http://other.kage.test/land",
        ),
    ] {
        page(&world.site, at, redirect(302, to)).await;
        let fetched = client
            .fetch(&with_headers(
                get(&format!("{from}{at}")),
                &[
                    ("User-Agent", "my-tool/3.1"),
                    ("Accept", "application/json"),
                    ("Accept-Language", "de"),
                    ("Cookie", "session=s1"),
                    ("Authorization", "Bearer t0ken"),
                    ("X-Api-Key", "k-1"),
                    ("X-Trace", "7"),
                    ("Referer", "http://site.kage.test/list?q=1"),
                    ("X-Requested-With", "kage-test"),
                ],
            ))
            .await
            .unwrap();
        assert_eq!(fetched.status, 200, "{at}");
        assert_eq!(fetched.final_url.as_str(), to);
        // The echo says what it was asked with; the proxy saw the others.
        let arrived = if to == https.as_str() {
            Observed::parse(&fetched.body).unwrap().headers
        } else {
            let seen = world.proxy.plain().pop().unwrap();
            assert_eq!(seen.target, to);
            seen.headers()
        };
        let value = |name: &str| {
            arrived
                .iter()
                .find(|(found, _)| found.eq_ignore_ascii_case(name))
                .map(|(_, value)| value.as_str())
        };
        for name in ["cookie", "authorization", "x-api-key", "x-trace", "referer"] {
            assert_eq!(value(name), None, "{at}: {name}");
        }
        assert_eq!(value("user-agent"), Some("my-tool/3.1"), "{at}");
        assert_eq!(value("accept-language"), Some("de"), "{at}");
        assert_eq!(value("accept"), Some("application/json"), "{at}");
        assert_eq!(value("x-requested-with"), Some("kage-test"), "{at}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_traced_fetch_names_every_address_it_sent_a_request_to_the_failed_one_included() {
    let world = World::start().await;
    page(
        &world.site,
        "/moved",
        redirect(302, "http://other.kage.test/there"),
    )
    .await;
    page(&world.other, "/there", ResponseTemplate::new(200)).await;
    page(
        &world.site,
        "/away",
        redirect(302, "http://gone.kage.test/nowhere"),
    )
    .await;
    let client = world.client();

    // Every hop, in order (F102: the executor matches what the forwarder
    // refused against these).
    let mut asked = Vec::new();
    let fetched = client
        .fetch_traced(&get("http://site.kage.test/moved"), &mut asked)
        .await
        .unwrap();
    assert_eq!(fetched.status, 200);
    assert_eq!(
        asked,
        [
            url("http://site.kage.test/moved"),
            url("http://other.kage.test/there")
        ]
    );

    // A hop that fails (here the proxy answers that it cannot reach it; a
    // refused tunnel is an error) is named all the same, last.
    let mut asked = Vec::new();
    let failed = client
        .fetch_traced(&get("http://site.kage.test/away"), &mut asked)
        .await;
    assert!(failed.is_err() || failed.is_ok_and(|fetched| fetched.status == 502));
    assert_eq!(
        asked,
        [
            url("http://site.kage.test/away"),
            url("http://gone.kage.test/nowhere")
        ]
    );
}

/// F53: whoever makes the request says whether a redirect's target may be
/// asked for. The first address is not asked about; a hop that is refused
/// is never sent, and the error names it and why.
#[tokio::test(flavor = "multi_thread")]
async fn a_hop_the_requests_rules_refuse_is_never_asked_for() {
    let world = World::start().await;
    page(&world.site, "/go", redirect(302, "/next")).await;
    page(&world.site, "/next", redirect(302, "/closed")).await;
    page(&world.site, "/closed", ResponseTemplate::new(200)).await;
    let rules = std::sync::Arc::new(ClosedHops::default());
    let spec = PlainSpec {
        hop_rules: Some(std::sync::Arc::<ClosedHops>::clone(&rules)),
        ..get("http://site.kage.test/go")
    };
    let mut asked = Vec::new();
    let error = world
        .client()
        .fetch_traced(&spec, &mut asked)
        .await
        .unwrap_err();
    let HttpError::HopRefused { url, reason } = &error else {
        panic!("{error:?}");
    };
    assert_eq!(
        (url.as_str(), *reason),
        ("http://site.kage.test/closed", "closed")
    );
    assert!(!error.is_ssrf_denied());
    let asked: Vec<&str> = asked.iter().map(Url::path).collect();
    assert_eq!(asked, ["/go", "/next"]);
    let sent: Vec<String> = received(&world.site)
        .await
        .iter()
        .map(|request| request.url.path().to_owned())
        .collect();
    assert_eq!(sent, ["/go", "/next"]);
    assert_eq!(rules.seen(), ["/next", "/closed"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn redirects_are_followed_through_the_guard_and_a_303_drops_the_body() {
    let world = World::start().await;
    page(&world.site, "/form", redirect(303, "/done")).await;
    page(&world.site, "/done", ResponseTemplate::new(200)).await;
    page(
        &world.site,
        "/inside",
        redirect(302, "http://10.0.0.5/admin"),
    )
    .await;
    let client = world.client();

    let mut post = with_headers(
        get("http://site.kage.test/form"),
        &[("Content-Type", "application/x-www-form-urlencoded")],
    );
    post.method = Method::POST;
    post.body = Some(Bytes::from_static(b"a=1"));
    let fetched = client.fetch(&post).await.unwrap();
    assert_eq!(fetched.status, 200);
    let requests = received(&world.site).await;
    assert_eq!(requests[1].method.as_str(), "GET");
    assert_eq!(requests[1].body, b"");
    assert_eq!(header(&requests[1], "content-type"), None);

    // A hop the guard refuses is never asked for.
    let error = client
        .fetch(&get("http://site.kage.test/inside"))
        .await
        .unwrap_err();
    assert!(matches!(error, HttpError::RedirectDenied(_)), "{error}");
    assert!(
        !world
            .proxy
            .plain()
            .iter()
            .any(|seen| seen.target.contains("10.0.0.5"))
    );
    // And the target itself.
    let refused = client
        .fetch(&get("http://169.254.169.254/latest"))
        .await
        .unwrap_err();
    assert!(
        matches!(
            refused,
            HttpError::Denied(SsrfDenial::Address { .. } | SsrfDenial::IpLiteral(_))
        ),
        "{refused}"
    );
}

/// A `Location` in Latin-1 is asked for by its own bytes, as the browsers do;
/// one in UTF-8 as before.
#[tokio::test(flavor = "multi_thread")]
async fn a_location_that_is_no_utf8_is_asked_for_by_its_bytes() {
    let world = World::start().await;
    let moved = |to: &[u8]| {
        let to = http::HeaderValue::from_bytes(to).unwrap();
        ResponseTemplate::new(302).insert_header("location", to)
    };
    page(&world.site, "/latin", moved(b"/f\xFCr?q=\xE9")).await;
    page(&world.site, "/utf8", moved("/f\u{fc}r?q=\u{e9}".as_bytes())).await;
    let client = world.client();
    for (from, to) in [
        ("latin", "http://site.kage.test/f%FCr?q=%E9"),
        ("utf8", "http://site.kage.test/f%C3%BCr?q=%C3%A9"),
    ] {
        let spec = get(&format!("http://site.kage.test/{from}"));
        let fetched = client.fetch(&spec).await.unwrap();
        assert_eq!(fetched.final_url.as_str(), to, "{from}");
        let asked = received(&world.site).await;
        let asked = asked.last().unwrap();
        assert!(
            to.ends_with(&asked.url[url::Position::BeforePath..]),
            "{}",
            asked.url
        );
    }
}

/// F358: as at level 1, only a `POST` that a redirect turns into a `GET`
/// leaves the headers of its body behind, all four of them. Within one
/// origin, where a redirect drops no header for another reason.
#[tokio::test(flavor = "multi_thread")]
async fn only_a_post_turned_into_a_get_leaves_its_bodys_headers_behind() {
    const OF_THE_BODY: [(&str, &str); 4] = [
        ("Content-Type", "application/json"),
        ("Content-Encoding", "identity"),
        ("Content-Language", "de"),
        ("Content-Location", "/form"),
    ];
    let world = World::start().await;
    page(&world.site, "/done", ResponseTemplate::new(200)).await;
    let client = world.client();

    for status in [301_u16, 302, 303, 307, 308] {
        let from = format!("/{status}");
        page(&world.site, &from, redirect(status, "/done")).await;
        for method in [Method::GET, Method::HEAD, Method::POST] {
            let case = format!("{method} {status}");
            let mut asked =
                with_headers(get(&format!("http://site.kage.test{from}")), &OF_THE_BODY);
            asked.method = method.clone();
            if method == Method::POST {
                asked.body = Some(Bytes::from_static(b"{}"));
            }
            assert_eq!(client.fetch(&asked).await.unwrap().status, 200, "{case}");

            let requests = received(&world.site).await;
            let last = requests.last().unwrap();
            assert_eq!(last.url.path(), "/done", "{case}");
            let turned = method == Method::POST && matches!(status, 301..=303);
            let expected = if turned { Method::GET } else { method };
            assert_eq!(last.method.as_str(), expected.as_str(), "{case}");
            for (name, value) in OF_THE_BODY {
                let kept = (!turned).then(|| value.to_owned());
                assert_eq!(header(last, name), kept, "{case}: {name}");
            }
        }
    }
}

/// F567: a redirect whose body never ends is followed all the same, as a
/// browser follows it; it took all the time the fetch had.
#[tokio::test(flavor = "multi_thread")]
async fn a_redirect_whose_body_never_ends_is_followed() {
    let world = World::start().await;
    page(
        &world.site,
        "/landed",
        ResponseTemplate::new(200).set_body_string("landed"),
    )
    .await;
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    world
        .proxy
        .route("endless.kage.test:80", listener.local_addr().unwrap());
    tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        let _ = stream.read(&mut [0; 4096]).await;
        let _ = stream
            .write_all(
                b"HTTP/1.1 302 Found\r\nLocation: http://site.kage.test/landed\r\n\
                  Transfer-Encoding: chunked\r\n\r\n2\r\nno\r\n",
            )
            .await;
        // Nothing more until the client hangs up.
        while matches!(stream.read(&mut [0; 4096]).await, Ok(read) if read > 0) {}
    });
    let mut spec = get("http://endless.kage.test/");
    spec.timeout = Some(std::time::Duration::from_secs(20));
    let fetched = world.client().fetch(&spec).await.unwrap();
    assert_eq!(fetched.text(), "landed");
    assert_eq!(fetched.hops.len(), 2);
}

#[tokio::test(flavor = "multi_thread")]
#[allow(clippy::too_many_lines)] // One client, every way a hop is refused by its addresses.
async fn with_a_resolver_the_plain_client_resolves_every_hop_before_asking_for_it() {
    let world = World::start().await;
    page(
        &world.site,
        "/go",
        redirect(302, "http://other.kage.test/in"),
    )
    .await;
    page(
        &world.other,
        "/in",
        ResponseTemplate::new(200).set_body_string("INTERNAL"),
    )
    .await;
    let resolver = ScriptedResolver::new();
    let client = world
        .factory()
        .with_resolver(resolver.clone())
        .plain(&world.proxy.endpoint(), AGENT)
        .unwrap();
    let asked_for = |host: &str| {
        world
            .proxy
            .plain()
            .iter()
            .filter(|seen| seen.target.contains(host))
            .count()
    };

    // Public addresses on both hops: the fetch goes through, and both
    // names were looked up, each before its request.
    let fetched = client
        .fetch(&get("http://site.kage.test/go"))
        .await
        .unwrap();
    assert_eq!(fetched.status, 200);
    assert_eq!(fetched.text(), "INTERNAL");
    assert_eq!(resolver.asked(), ["site.kage.test", "other.kage.test"]);
    assert_eq!(asked_for("other.kage.test"), 1);

    // The hop's name points into a private network, alone or among public
    // addresses: the fetch ends as a refused hop, with the hop named, and
    // the hop is never asked for.
    for addresses in [vec!["10.0.0.7"], vec!["93.184.216.34", "10.0.0.7"]] {
        resolver.answer("other.kage.test", &addresses);
        let error = client
            .fetch(&get("http://site.kage.test/go"))
            .await
            .unwrap_err();
        let HttpError::RedirectDenied(denied) = &error else {
            panic!("expected a denied redirect, got {error:?}");
        };
        assert!(error.is_ssrf_denied());
        assert_eq!(denied.hop, 1);
        assert_eq!(denied.location, "http://other.kage.test/in");
        assert_eq!(
            denied.reason,
            SsrfDenial::Address {
                address: "10.0.0.7".parse().unwrap(),
                range: DeniedRange::Private
            }
        );
        assert_eq!(asked_for("other.kage.test"), 1);
    }

    // A hop whose name has no address, or that the host cannot look up,
    // is refused the same way.
    resolver.answer("other.kage.test", &[]);
    let error = client
        .fetch(&get("http://site.kage.test/go"))
        .await
        .unwrap_err();
    assert!(
        matches!(&error, HttpError::RedirectDenied(denied) if denied.hop == 1
            && denied.reason == SsrfDenial::Unresolved("other.kage.test".to_owned())),
        "{error:?}"
    );
    resolver.fail("other.kage.test", "SERVFAIL");
    let error = client
        .fetch(&get("http://site.kage.test/go"))
        .await
        .unwrap_err();
    assert!(
        matches!(&error, HttpError::RedirectDenied(denied) if denied.hop == 1
            && denied.reason == SsrfDenial::Unresolved("other.kage.test".to_owned())),
        "{error:?}"
    );
    assert_eq!(asked_for("other.kage.test"), 1);
    assert_eq!(received(&world.other).await.len(), 1);

    // The first URL itself points at this machine: nothing is sent at all.
    resolver.answer("site.kage.test", &["127.0.0.1"]);
    let before = world.proxy.plain().len();
    let error = client
        .fetch(&get("http://site.kage.test/go"))
        .await
        .unwrap_err();
    assert!(matches!(
        error,
        HttpError::Denied(SsrfDenial::Address {
            range: DeniedRange::Loopback,
            ..
        })
    ));
    assert_eq!(world.proxy.plain().len(), before);

    // Without a resolver (the default) the proxy resolves: the same
    // redirect is followed, as before, and nobody is asked here.
    let asked = resolver.asked().len();
    let fetched = world
        .client()
        .fetch(&get("http://site.kage.test/go"))
        .await
        .unwrap();
    assert_eq!(fetched.status, 200);
    assert_eq!(fetched.text(), "INTERNAL");
    assert_eq!(asked_for("other.kage.test"), 2);
    assert_eq!(resolver.asked().len(), asked);
}

/// What the plain client looks like on the wire, as recorded.
#[derive(Debug, PartialEq, Serialize, Deserialize)]
struct Recorded {
    h2: Wire,
    http1: Wire,
}

#[derive(Debug, PartialEq, Serialize, Deserialize)]
struct Wire {
    ja4: String,
    akamai: Option<String>,
    headers: Vec<String>,
}

fn fixture() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/fingerprints/plain.json")
}

#[tokio::test(flavor = "multi_thread")]
async fn the_wire_fingerprint_is_the_recorded_one() {
    let world = World::start().await;
    let client = world.client();
    let mut wire = Vec::new();
    for target in [TestEcho::url("/"), TestEcho::h1_url("/")] {
        let fetched = client.fetch(&get(target.as_str())).await.unwrap();
        let observed = Observed::parse(&fetched.body).unwrap();
        wire.push(Wire {
            ja4: observed.ja4,
            akamai: observed.akamai,
            headers: observed
                .headers
                .into_iter()
                .map(|(name, _)| name.to_ascii_lowercase())
                .collect(),
        });
    }
    let http1 = wire.pop().unwrap();
    let h2 = wire.pop().unwrap();
    let observed = Recorded { h2, http1 };
    if std::env::var("KAGE_RECORD_FINGERPRINTS").is_ok_and(|value| value == "1") {
        let mut text = serde_json::to_string_pretty(&observed).unwrap();
        text.push('\n');
        std::fs::write(fixture(), text).unwrap();
        return;
    }
    let text = std::fs::read_to_string(fixture())
        .unwrap_or_else(|_| panic!("no fixture; record it (see this file's header)"));
    let recorded: Recorded = serde_json::from_str(&text).unwrap();
    assert_eq!(
        observed, recorded,
        "the plain client's wire fingerprint moved; record it again if that was meant"
    );
}

/// QA round one's extract-03 and crawl-04 (F100): the plain client's body is
/// read as text in the encoding a browser takes for it, by the header or by
/// the document's `<meta>`, and a redirect hop with two trailing dots in its
/// host is refused before it is asked for (F104).
#[tokio::test(flavor = "multi_thread")]
async fn a_body_is_read_in_the_encoding_it_declares_and_a_hop_without_a_host_is_refused() {
    let world = World::start().await;
    let latin1 = b"<!doctype html><title>Caf\xe9</title><p>Stra\xdfe M\xfcnchen</p>".to_vec();
    page(
        &world.site,
        "/latin1",
        ResponseTemplate::new(200).set_body_raw(latin1.clone(), "text/html; charset=iso-8859-1"),
    )
    .await;
    let mut sjis = b"<!doctype html><meta charset=\"shift_jis\"><title>".to_vec();
    sjis.extend_from_slice(&[0x93, 0xfa, 0x96, 0x7b, 0x8c, 0xea]);
    sjis.extend_from_slice(b"</title>");
    page(
        &world.site,
        "/sjis",
        ResponseTemplate::new(200).set_body_raw(sjis.clone(), "text/html"),
    )
    .await;
    page(&world.site, "/away", redirect(302, "http://127.0.0.1../")).await;
    let client = world.client();

    let read = client
        .fetch(&get("http://site.kage.test/latin1"))
        .await
        .unwrap();
    // The bytes are as the site sent them; the text is what they say.
    assert_eq!(read.body.as_ref(), latin1.as_slice());
    assert_eq!(
        read.text(),
        "<!doctype html><title>Café</title><p>Straße München</p>"
    );
    let read = client
        .fetch(&get("http://site.kage.test/sjis"))
        .await
        .unwrap();
    assert_eq!(read.body.as_ref(), sjis.as_slice());
    assert!(
        read.text().ends_with("<title>日本語</title>"),
        "{}",
        read.text()
    );

    let error = client
        .fetch(&get("http://site.kage.test/away"))
        .await
        .unwrap_err();
    let HttpError::RedirectDenied(denied) = &error else {
        panic!("{error}");
    };
    assert_eq!(denied.hop, 1);
    assert!(
        matches!(&denied.reason, SsrfDenial::Name { host, .. } if host == "127.0.0.1.."),
        "{denied}"
    );
    assert!(
        !world
            .proxy
            .plain()
            .iter()
            .any(|seen| seen.target.contains("127.0.0.1"))
    );
}

/// The exits of a fetch's hops in the test below: `other.kage.test` leaves
/// through a proxy of its own, `closed.kage.test` has no exit now, and every
/// other site leaves where the fetch began.
struct TwoExits {
    other: std::sync::Arc<PlainClient>,
}

#[async_trait::async_trait]
impl kage_http::HopExits for TwoExits {
    async fn client_for(&self, url: &Url) -> Result<Option<std::sync::Arc<PlainClient>>, String> {
        match url.host_str() {
            Some("other.kage.test") => Ok(Some(std::sync::Arc::clone(&self.other))),
            Some("closed.kage.test") => Err("its plain exit cannot carry traffic now".to_owned()),
            _ => Ok(None),
        }
    }
}

/// F166 (QA round two, http-02): a site's level 0 traffic leaves through
/// that site's own exit. A redirect hop to another site is asked for from
/// the other site's exit, the way back from the first one's, and a hop
/// whose site has no exit now is not asked for at all.
#[tokio::test(flavor = "multi_thread")]
async fn a_hop_to_another_site_leaves_from_that_sites_own_exit_or_not_at_all() {
    let world = World::start().await;
    let other_exit = TestProxy::start().await;
    other_exit.route("other.kage.test:80", *world.other.address());
    page(
        &world.site,
        "/go",
        redirect(302, "http://other.kage.test/land"),
    )
    .await;
    page(
        &world.other,
        "/land",
        redirect(302, "http://site.kage.test/back"),
    )
    .await;
    page(&world.site, "/back", ResponseTemplate::new(200)).await;
    page(
        &world.site,
        "/shut",
        redirect(302, "http://closed.kage.test/x"),
    )
    .await;
    let exits = TwoExits {
        other: std::sync::Arc::new(
            world
                .factory()
                .plain(&other_exit.endpoint(), AGENT)
                .unwrap(),
        ),
    };
    let client = world.client();

    let mut asked = Vec::new();
    let fetched = client
        .fetch_routed(&get("http://site.kage.test/go"), &mut asked, Some(&exits))
        .await
        .unwrap();
    assert_eq!(fetched.status, 200);
    assert_eq!(fetched.final_url.as_str(), "http://site.kage.test/back");
    assert_eq!(asked.len(), 3);
    let targets = |proxy: &TestProxy| -> Vec<String> {
        proxy.seen().into_iter().map(|seen| seen.target).collect()
    };
    // The first site's exit carried only its own site's requests,
    assert_eq!(
        targets(&world.proxy),
        ["http://site.kage.test/go", "http://site.kage.test/back"]
    );
    // and the other site's exit the hop to it, saying the same.
    assert_eq!(targets(&other_exit), ["http://other.kage.test/land"]);
    assert_eq!(
        other_exit.seen()[0].header("user-agent").as_deref(),
        Some(AGENT)
    );

    // A hop whose site's exit cannot be had is not asked for anywhere.
    let mut asked = Vec::new();
    let refused = client
        .fetch_routed(&get("http://site.kage.test/shut"), &mut asked, Some(&exits))
        .await
        .unwrap_err();
    assert!(
        matches!(&refused, HttpError::HopExitUnavailable { url, .. } if url == "http://closed.kage.test/x"),
        "{refused:?}"
    );
    assert_eq!(asked, [url("http://site.kage.test/shut")]);
    assert_eq!(world.proxy.seen().len(), 3);
    assert_eq!(other_exit.seen().len(), 1);

    // Without exits every hop leaves where the fetch began, as before.
    let mut asked = Vec::new();
    client
        .fetch_routed(&get("http://site.kage.test/go"), &mut asked, None)
        .await
        .unwrap();
    assert!(targets(&world.proxy).contains(&"http://other.kage.test/land".to_owned()));
}

/// A site's certificate the client does not trust is the site's answer:
/// the proxy opened the tunnel and the site's TLS was refused, so the error
/// is `Tls`, never the proxy's `Connect` (F170, QA round two's tls-01),
/// for the plain client and the persona's alike. The operator's trust
/// anchor (`http.ca_file`, F191) makes the same site readable.
#[tokio::test(flavor = "multi_thread")]
async fn a_certificate_the_client_refuses_is_the_sites_answer_and_a_trust_anchor_admits_it() {
    let world = World::start().await;
    let untrusting = ClientFactory::in_memory(kage_http::HttpSettings::default());
    let refused = untrusting
        .plain(&world.proxy.endpoint(), AGENT)
        .unwrap()
        .fetch(&get(TestEcho::url("/").as_str()))
        .await
        .unwrap_err();
    assert!(
        matches!(
            refused,
            HttpError::Tls("the site's certificate was refused")
        ),
        "{refused:?}"
    );
    assert!(!refused.is_proxy_failure());
    assert_eq!(
        refused.to_string(),
        "the TLS handshake with the target failed: the site's certificate was refused"
    );
    let persona = untrusting
        .client(
            &common::spec("chrome_149", kage_core::domain::ClaimedOs::Windows),
            &world.proxy.endpoint(),
        )
        .await
        .unwrap();
    let refused = persona
        .fetch(&kage_http::FetchSpec::operator_get(TestEcho::h1_url("/")))
        .await
        .unwrap_err();
    assert!(matches!(refused, HttpError::Tls(_)), "{refused:?}");
    // The proxy did its part both times.
    assert_eq!(world.proxy.tunnels().len(), 2);

    // With the authority as an anchor, the same site answers.
    let fetched = world
        .client()
        .fetch(&get(TestEcho::url("/").as_str()))
        .await
        .unwrap();
    assert_eq!(fetched.status, 200);

    // A tunnel the proxy will not open stays the proxy's.
    world.proxy.set_up(false);
    let down = world
        .client()
        .fetch(&get(TestEcho::url("/").as_str()))
        .await
        .unwrap_err();
    assert!(down.is_proxy_failure(), "{down:?}");
}

/// What level 0, a Chrome and a Firefox persona send back to a site that sets
/// `cookies` in one response.
async fn sent_back(cookies: &[&[u8]]) -> [Vec<u8>; 3] {
    let world = World::start().await;
    let mut sets = redirect(302, "/next");
    for cookie in cookies {
        let cookie = http::HeaderValue::from_bytes(cookie).unwrap();
        sets = sets.append_header("set-cookie", cookie);
    }
    page(&world.site, "/set", sets).await;
    page(&world.site, "/next", ResponseTemplate::new(200)).await;

    let from = "http://site.kage.test/set";
    let persona = async |profile: &str| {
        let spec = common::spec(profile, kage_core::domain::ClaimedOs::Linux);
        let client = world.factory().client(&spec, &world.proxy.endpoint()).await;
        let page = kage_http::FetchSpec::get(url(from), STRICT);
        client.unwrap().fetch(&page).await.unwrap().status
    };
    let plain = world.client().fetch(&get(from)).await.unwrap();
    let seen = [
        plain.status,
        persona("chrome_149").await,
        persona("firefox_156").await,
    ];
    assert_eq!(seen, [200, 200, 200]);

    let requests = received(&world.site).await;
    let sent: Vec<_> = requests
        .iter()
        .filter(|request| request.url.path() == "/next")
        .map(|request| request.headers["cookie"].as_bytes().to_vec())
        .collect();
    sent.try_into().unwrap()
}

/// A site can write a cookie in Latin-1. Chrome sends its bytes back as they
/// are and Firefox those of a name; of those of a value Firefox makes U+FFFD.
/// Level 0 and level 1 send such a cookie only where they send the same.
#[tokio::test(flavor = "multi_thread")]
async fn a_cookie_that_is_no_text_is_sent_only_as_the_browser_sends_it() {
    let sent = sent_back(&[b"value=\xf6v", b"n\xf6x=1", b"\xf6", b"plain=1"]).await;
    let firefox: &[u8] = b"value=\xef\xbf\xbdv; plain=1";
    assert_eq!(sent, [b"plain=1", b"plain=1", firefox]);
}

/// Of a text without `=` Chrome makes a value and Firefox a name; Firefox
/// takes no cookie without a name (F429).
#[tokio::test(flavor = "multi_thread")]
async fn a_cookie_without_a_name_is_sent_as_the_personas_browser_sends_it() {
    let sent = sent_back(&[b"plain=1", b"=first", b"flag", b"=a=b"]).await;
    let level_zero: &[u8] = b"plain=1; a=b";
    assert_eq!(sent, [level_zero, b"plain=1; flag", b"plain=1; flag="]);
}

/// Chrome refuses a header with a tab inside, and the older cookie stays;
/// Firefox sends the tab back (F430).
#[tokio::test(flavor = "multi_thread")]
async fn a_cookie_with_a_tab_is_sent_only_where_the_personas_browser_keeps_it() {
    let sent = sent_back(&[b"old=1", b"old=a\tb", b"plain=1; Comment=a\tb"]).await;
    let kept: &[u8] = b"old=a\tb; plain=1";
    assert_eq!(sent, [kept, b"old=1", kept]);
}
