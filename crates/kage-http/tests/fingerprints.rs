//! The fingerprint regression gate (spec §7.4, §21): every mapped emulation
//! profile, sent through a local proxy to the in-repo echo, must look on the
//! wire exactly as recorded in `tests/fixtures/fingerprints/`.
//!
//! A change of the wreq or wreq-util pin, or of Kage's header code, that
//! moves a JA4, an HTTP/2 fingerprint or a header order fails here, on the
//! change itself, with no network involved.
//!
//! To record the fixtures after a deliberate change:
//!
//! ```text
//! KAGE_RECORD_FINGERPRINTS=1 cargo test -p kage-http --test fingerprints
//! ```
//!
//! and review the diff of the fixture files like any other change.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use common::{TestCertificates, TestEcho, TestProxy, factory, observation, spec};
use futures_util::future::join_all;
use kage_core::domain::{ClaimedOs, Engine};
use kage_http::echo::{EchoTls, Observation, TlsObservation};
use kage_http::headers::{DEFAULT_LANGUAGES, IdentityOverride, accept_language};
use kage_http::profile::{
    self, BROWSER_ONLY_MAJORS, Family, OWN_PROFILES, VERIFIED_MAJORS, mapping_table,
};
use kage_http::selftest::{self, BrowserCapture, CapturedEch, CapturedTls, Expected, Observed};
use kage_http::{
    ClientFactory, ClientSpec, FetchSpec, HttpClient, HttpSettings, ProfileChoice, RequestKind,
};
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use rustls::server::ProducesTickets;
use rustls::{HandshakeKind, ServerConfig, SupportedProtocolVersion};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Barrier;
use tokio_rustls::TlsAcceptor;

fn fixture_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/fingerprints")
}

fn recording() -> bool {
    std::env::var("KAGE_RECORD_FINGERPRINTS").is_ok_and(|value| value == "1")
}

fn read_fixture(stem: &str) -> Option<Expected> {
    let text = std::fs::read_to_string(fixture_dir().join(format!("{stem}.json"))).ok()?;
    Some(serde_json::from_str(&text).unwrap_or_else(|error| panic!("{stem}.json: {error}")))
}

/// A name or an address as a URL writes it: an IPv6 address in brackets.
fn in_url(host: &str) -> String {
    if host.contains(':') {
        format!("[{host}]")
    } else {
        host.to_owned()
    }
}

struct Bench {
    proxy: TestProxy,
    echo: TestEcho,
    factory: ClientFactory,
}

impl Bench {
    async fn start() -> Self {
        Self::start_for(&[]).await
    }

    /// A bench whose echo is also reached by `names`, which are host names
    /// or addresses without brackets.
    async fn start_for(names: &[String]) -> Self {
        let bench = Self::with(TestEcho::start_for(names).await).await;
        for name in names {
            let authority = format!("{}:443", in_url(name));
            bench.proxy.route(&authority, bench.echo.addr);
        }
        bench
    }

    async fn with(echo: TestEcho) -> Self {
        let proxy = TestProxy::start().await;
        echo.route_through(&proxy);
        let factory = factory(&echo);
        Self {
            proxy,
            echo,
            factory,
        }
    }

    /// One typed navigation of a fresh client to the echo: what the
    /// self-test compares, the echo's whole answer, and the client's
    /// `User-Agent`.
    async fn wire(&self, spec: &ClientSpec) -> (Observed, Observation, String) {
        let client = self
            .factory
            .ephemeral(spec, &self.proxy.endpoint())
            .unwrap();
        let fetched = client
            .fetch(&FetchSpec::operator_get(TestEcho::url("/")))
            .await
            .unwrap_or_else(|error| panic!("{}: {error}", spec.profile));
        assert_eq!(fetched.status, 200);
        let user_agent = client.identity().user_agent().to_str().unwrap().to_owned();
        (
            Observed::parse(&fetched.body).unwrap(),
            observation(&fetched.body),
            user_agent,
        )
    }

    /// One typed navigation of a fresh client, on a connection of its own,
    /// to the echo at `url`: everything the echo saw.
    async fn at(&self, spec: &ClientSpec, url: url::Url) -> Observation {
        let client = self
            .factory
            .ephemeral(spec, &self.proxy.endpoint())
            .unwrap();
        let fetched = client
            .fetch(&FetchSpec::operator_get(url))
            .await
            .unwrap_or_else(|error| panic!("{}: {error}", spec.profile));
        assert_eq!(fetched.status, 200);
        observation(&fetched.body)
    }

    /// The first hello of a kept client to `url`, and the first one after it
    /// that offers a session: the proxy closes the tunnels in between, so
    /// that the client has to connect again.
    async fn resumed(&self, spec: &ClientSpec, url: &url::Url) -> (TlsObservation, TlsObservation) {
        let client = self
            .factory
            .client(spec, &self.proxy.endpoint())
            .await
            .unwrap();
        let first = self.again(&client, url).await;
        for _ in 0..20 {
            let tls = self.again(&client, url).await;
            if tls.pre_shared_key_len.is_some() {
                return (first, tls);
            }
        }
        panic!("{}: no session was offered to {url}", spec.profile);
    }

    /// The hello of a kept client on a connection of its own to `url`: the
    /// proxy closes the tunnels first.
    async fn again(&self, client: &HttpClient, url: &url::Url) -> TlsObservation {
        for _ in 0..20 {
            self.proxy.drop_tunnels();
            tokio::time::sleep(Duration::from_millis(20)).await;
            // A request may still meet the closed connection.
            if let Ok(fetched) = client.fetch(&FetchSpec::operator_get(url.clone())).await {
                return observation(&fetched.body).tls;
            }
        }
        panic!("no answer from {url}");
    }

    /// One typed navigation of a fresh client to the echo.
    async fn observe(&self, spec: &ClientSpec) -> (Observed, String) {
        let (observed, _, user_agent) = self.wire(spec).await;
        (observed, user_agent)
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn every_mapped_profile_looks_on_the_wire_as_recorded() {
    let bench = Bench::start().await;
    let table = mapping_table();
    // wreq-util's newest profile per family and Kage's own profiles, each
    // on three systems.
    assert_eq!(table.len(), (2 + OWN_PROFILES.len()) * 3);
    assert_eq!(table.len(), 9);
    let mut problems = Vec::new();

    for row in &table {
        let spec = spec(&row.profile, row.os);
        let (observed, user_agent) = bench.observe(&spec).await;
        let stem = spec.profile.fixture_stem();
        if recording() {
            std::fs::create_dir_all(fixture_dir()).unwrap();
            std::fs::write(
                fixture_dir().join(format!("{stem}.json")),
                Expected::record(&spec.profile, &observed).to_json(),
            )
            .unwrap();
            continue;
        }
        let Some(expected) = read_fixture(&stem) else {
            problems.push(format!(
                "{stem}: no fixture; record it (see this file's header)"
            ));
            continue;
        };
        for finding in selftest::compare(&expected, &user_agent, &observed) {
            if !finding.passed {
                problems.push(format!(
                    "{stem}: {} differs\n    recorded: {}\n    on the wire: {}",
                    finding.check, finding.expected, finding.observed
                ));
            }
        }
    }

    assert!(
        problems.is_empty(),
        "the wire fingerprint of {} profile(s) is not the recorded one:\n{}",
        problems.len(),
        problems.join("\n")
    );
    // Every request went through the proxy, as a tunnel to the echo's name.
    let tunnels = bench.proxy.tunnels();
    assert_eq!(tunnels.len(), table.len());
    assert!(
        tunnels
            .iter()
            .all(|seen| seen.target == "echo.kage.test:443")
    );
}

/// Kage's own profile looks like its browser's capture, on every system it
/// can claim.
fn own_fixture_is_its_capture(
    choice: &ProfileChoice,
    engine: Engine,
    major: u32,
    fixture: &Expected,
) {
    let capture = selftest::browser_capture(engine.as_str(), major)
        .unwrap_or_else(|| panic!("{choice} has no browser capture"));
    assert_eq!(fixture.ja4, capture.ja4, "{choice}");
    assert_eq!(fixture.akamai, capture.akamai, "{choice}");
    assert_eq!(fixture.headers, capture.headers, "{choice}");
}

/// The fixtures themselves: one transport fingerprint per wreq-util
/// profile, whichever system it claims, the well-known shapes, Kage's own
/// profiles equal to their browser's capture, and no fixture without a mapped profile.
#[test]
fn the_fixtures_say_what_is_known_about_each_browser() {
    if recording() {
        return;
    }
    let table = mapping_table();
    let mut stems = BTreeSet::new();
    let mut by_family: [BTreeSet<(String, String, Vec<String>)>; 2] = Default::default();
    let mut own = BTreeSet::new();
    for row in &table {
        let choice = ProfileChoice::named(&row.profile, row.os).unwrap();
        let fixture = read_fixture(&choice.fixture_stem())
            .unwrap_or_else(|| panic!("no fixture for {choice}"));
        assert_eq!(fixture.profile, row.profile);
        assert_eq!(fixture.os, row.os.as_str());
        stems.insert(choice.fixture_stem());
        if choice.own().is_some() {
            own_fixture_is_its_capture(&choice, row.engine, row.browser_major, &fixture);
            own.insert(row.profile.clone());
            continue;
        }
        let index = usize::from(choice.family() == Family::Firefox);
        by_family[index].insert((fixture.ja4, fixture.akamai, fixture.headers));
    }
    assert_eq!(own.len(), OWN_PROFILES.len(), "{own:#?}");
    let on_disk: BTreeSet<String> = std::fs::read_dir(fixture_dir())
        .unwrap()
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| {
            path.extension()
                .is_some_and(|extension| extension == "json")
        })
        .filter_map(|path| path.file_stem()?.to_str().map(str::to_owned))
        // The plain client of level 0 is no profile's (tests/plain.rs).
        .filter(|stem| stem != "plain")
        .collect();
    assert_eq!(on_disk, stems, "fixture files and mapped profiles differ");

    let [chrome, firefox] = by_family;
    assert_eq!(
        chrome.len(),
        1,
        "Chrome profiles differ among themselves: {chrome:#?}"
    );
    assert_eq!(
        firefox.len(),
        1,
        "Firefox profiles differ among themselves: {firefox:#?}"
    );
    let (chrome_ja4, chrome_akamai, chrome_headers) = chrome.into_iter().next().unwrap();
    let (firefox_ja4, firefox_akamai, firefox_headers) = firefox.into_iter().next().unwrap();

    // Chrome: TLS 1.3, a server name, 15 ciphers and 16 extensions without
    // GREASE, HTTP/2 first; its HTTP/2 settings and pseudo-header order.
    assert!(chrome_ja4.starts_with("t13d1516h2_"), "{chrome_ja4}");
    assert_eq!(
        chrome_akamai,
        "1:65536;2:0;4:6291456;6:262144|15663105|0|m,a,s,p"
    );
    assert_eq!(
        chrome_headers,
        [
            "sec-ch-ua",
            "sec-ch-ua-mobile",
            "sec-ch-ua-platform",
            "upgrade-insecure-requests",
            "user-agent",
            "accept",
            "sec-fetch-site",
            "sec-fetch-mode",
            "sec-fetch-user",
            "sec-fetch-dest",
            "accept-encoding",
            "accept-language",
            "priority",
        ]
    );
    // Firefox: its own TLS shape, settings and pseudo-header order.
    assert!(firefox_ja4.starts_with("t13d17"), "{firefox_ja4}");
    assert!(firefox_ja4.contains("h2_"), "{firefox_ja4}");
    assert!(firefox_akamai.ends_with("|m,p,a,s"), "{firefox_akamai}");
    assert!(
        firefox_akamai.starts_with("1:65536;2:0;4:131072;5:16384|"),
        "{firefox_akamai}"
    );
    assert_eq!(
        firefox_headers,
        [
            "user-agent",
            "accept",
            "accept-language",
            "accept-encoding",
            "upgrade-insecure-requests",
            "sec-fetch-dest",
            "sec-fetch-mode",
            "sec-fetch-site",
            "sec-fetch-user",
            "priority",
            "te",
        ]
    );
    assert_ne!(chrome_ja4, firefox_ja4);
}

#[tokio::test(flavor = "multi_thread")]
async fn chrome_shuffles_its_extensions_and_keeps_its_fingerprint() {
    let bench = Bench::start().await;
    let chrome = spec("chrome_149", ClaimedOs::Windows);
    let firefox = spec("firefox_151", ClaimedOs::Windows);
    let hello = |profile: ClientSpec| {
        let bench = &bench;
        async move {
            let client = bench
                .factory
                .ephemeral(&profile, &bench.proxy.endpoint())
                .unwrap();
            let fetched = client
                .fetch(&FetchSpec::operator_get(TestEcho::url("/")))
                .await
                .unwrap();
            observation(&fetched.body).tls
        }
    };

    let mut chrome_orders = BTreeSet::new();
    let mut chrome_ja4 = BTreeSet::new();
    let mut firefox_orders = BTreeSet::new();
    for _ in 0..5 {
        let tls = hello(chrome.clone()).await;
        assert_eq!(tls.sni.as_deref(), Some("echo.kage.test"));
        assert_eq!(tls.alpn, ["h2", "http/1.1"]);
        chrome_orders.insert(tls.extensions);
        chrome_ja4.insert(tls.ja4);
        firefox_orders.insert(hello(firefox.clone()).await.extensions);
    }

    // Chrome sends its extensions in a new order on every connection; JA4
    // sorts them, so the fingerprint holds. Firefox keeps one order.
    assert!(
        chrome_orders.len() > 1,
        "Chrome's extension order never changed"
    );
    assert_eq!(chrome_ja4.len(), 1, "{chrome_ja4:?}");
    assert_eq!(firefox_orders.len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_self_test_passes_through_a_proxy_and_says_what_it_compared() {
    if recording() {
        return;
    }
    let bench = Bench::start().await;
    bench.proxy.set_delay(Duration::from_millis(40));

    for (profile, os) in [
        ("chrome_149", ClaimedOs::Windows),
        ("firefox_151", ClaimedOs::Macos),
    ] {
        let client = bench
            .factory
            .ephemeral(&spec(profile, os), &bench.proxy.endpoint())
            .unwrap();

        let report = selftest::run(
            &client,
            &TestEcho::url("/?probe=1"),
            Duration::from_secs(20),
        )
        .await
        .unwrap();

        assert!(report.passed, "{profile}: {:#?}", report.findings);
        assert_eq!(report.profile, profile);
        assert_eq!(report.os, os.as_str());
        // The query is not part of what is reported.
        assert_eq!(report.echo, "https://echo.kage.test/");
        assert_eq!(
            report
                .findings
                .iter()
                .map(|finding| finding.check)
                .collect::<Vec<_>>(),
            [
                "http_version",
                "ja4",
                "akamai",
                "header_order",
                "user_agent"
            ]
        );
        assert_eq!(report.observed.peer.as_deref(), Some("127.0.0.1"));
        // A fresh connection: tunnel and handshake were both timed.
        assert!(
            report.timing.connect_ms.is_some_and(|ms| ms >= 40),
            "{:?}",
            report.timing
        );
        assert!(report.timing.tls_ms.is_some());
        assert!(report.timing.ttfb_ms.is_some());
        let json = serde_json::to_value(&report).unwrap();
        assert_eq!(json["passed"], true);
        assert_eq!(json["observed"]["source"], "kage");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_self_test_that_cannot_be_judged_says_why() {
    let bench = Bench::start().await;
    let client = bench
        .factory
        .ephemeral(
            &spec("chrome_149", ClaimedOs::Windows),
            &bench.proxy.endpoint(),
        )
        .unwrap();

    // A URL the proxy cannot reach.
    let error = selftest::run(
        &client,
        &"https://nowhere.kage.test/".parse().unwrap(),
        Duration::from_secs(10),
    )
    .await
    .unwrap_err();
    assert!(
        matches!(error, selftest::SelftestError::Fetch(_)),
        "{error}"
    );
    assert!(error.to_string().contains("could not be reached"));
}

/// The derivation of consult 4: the newest profile's transport, presenting
/// the engine's real major. No persona is served this way (a verified
/// major gets Kage's own profile, ADR 0017); it is what a browser-only
/// major's capture is compared with, and what it sends is pinned here.
#[tokio::test(flavor = "multi_thread")]
async fn a_derived_profile_keeps_the_transport_and_presents_the_engines_major() {
    if recording() {
        return;
    }
    let bench = Bench::start().await;

    for (family, major, base) in [
        (Family::Chrome, 156, "chrome_149-windows"),
        (Family::Firefox, 156, "firefox_151-windows"),
    ] {
        let resolved = profile::derive(family, major, ClaimedOs::Windows).unwrap();
        let spec = ClientSpec::new(resolved.choice.clone()).with_identity(IdentityOverride {
            user_agent: resolved.user_agent.clone(),
            client_hint_brands: resolved.client_hint_brands.clone(),
        });

        let (observed, user_agent) = bench.observe(&spec).await;

        let expected = read_fixture(base).unwrap();
        let findings = selftest::compare(&expected, &user_agent, &observed);
        assert!(
            findings.iter().all(|finding| finding.passed),
            "{findings:#?}"
        );
        assert!(user_agent.contains(&format!("/{major}.0")), "{user_agent}");
        assert_eq!(observed.header("user-agent"), Some(user_agent.as_str()));
        if family == Family::Chrome {
            assert_eq!(
                observed.header("sec-ch-ua"),
                Some(profile::chrome_brands(major).as_str())
            );
        }
    }
}

/// The operating system a capture's browser claimed.
fn claimed_os(capture: &BrowserCapture) -> ClaimedOs {
    profile::os_named(&capture.os).unwrap_or_else(|error| {
        panic!(
            "the capture of {} {}: {error}",
            capture.engine, capture.browser_version
        )
    })
}

/// The client the http path builds for a verified major: Kage's own
/// profile, as a persona of that engine claiming the system the captured
/// browser claimed would get it (spec §6.1 step 4).
fn served(engine: Engine, major: u32, capture: &BrowserCapture) -> ClientSpec {
    let resolved = profile::resolve(engine, major, claimed_os(capture))
        .unwrap_or_else(|| panic!("{engine} {major} is verified but resolves to nothing"));
    assert!(resolved.is_exact());
    assert!(resolved.choice.own().is_some(), "{}", resolved.choice);
    ClientSpec::new(resolved.choice)
}

/// The newest wreq-util profile presenting a browser-only major: what the
/// gate compares that major's capture with.
fn derived(engine: Engine, major: u32, capture: &BrowserCapture) -> ClientSpec {
    // The derived profile claims the system the captured browser claimed:
    // Linux for Chrome, Windows for Camoufox. The transport and the header
    // names are the family's on every system, so this decides nothing
    // about the transport; it keeps the comparison one of like with like.
    // wreq-util's Firefox on Linux names an Ubuntu build in its
    // `User-Agent`, which the http path refuses to send until a persona
    // supplies the real one (M6): one more reason the Firefox capture
    // claims Windows.
    let resolved = profile::derive(Family::of_engine(engine), major, claimed_os(capture))
        .unwrap_or_else(|| panic!("{engine} {major} is not newer than the newest profile"));
    ClientSpec::new(resolved.choice.clone()).with_identity(IdentityOverride {
        user_agent: resolved.user_agent.clone(),
        client_hint_brands: resolved.client_hint_brands.clone(),
    })
}

/// What of a browser capture differs from what a client sends: any of
/// `ja4`, `akamai`, `header_order` (the navigation's header names in
/// order), `header_values` (its headers with their values, in order),
/// `http1_header_values` (the same of a navigation over HTTP/1.1, names as
/// spelled), and, only where the capture records them, `tls_order` (the
/// cipher suites, groups, signature algorithms, key share groups and ALPN
/// protocols in the order sent, and the extensions too for a browser that
/// does not shuffle them), `tls_bodies` (the extensions whose content does
/// not change between connections), `ech` (the shape of the GREASE
/// `encrypted_client_hello`, by [`same_ech`]) and `headers_priority` (the priority fields of the navigation's `HEADERS`
/// frame); and what differs.
async fn differences(
    bench: &Bench,
    spec: &ClientSpec,
    capture: &BrowserCapture,
) -> (Vec<&'static str>, String) {
    let (observed, raw, _) = bench.wire(spec).await;
    let mut differing = Vec::new();
    let mut detail = String::new();
    if observed.ja4 != capture.ja4 {
        differing.push("ja4");
    }
    if observed.akamai.as_deref() != Some(capture.akamai.as_str()) {
        differing.push("akamai");
    }
    if observed.header_names() != capture.headers {
        differing.push("header_order");
    }
    let navigation = &capture.requests["navigation"].headers;
    if &observed.headers != navigation {
        differing.push("header_values");
    }
    if let Some(captured) = &capture.tls {
        let sent = CapturedTls::of(&raw.tls);
        // Chrome shuffles its extensions on every connection; Firefox
        // sends them in one order.
        let shuffles = spec.profile.family() == Family::Chrome;
        for (name, sent, captured) in [
            ("ciphers", &sent.ciphers, &captured.ciphers),
            ("groups", &sent.groups, &captured.groups),
            (
                "signature_algorithms",
                &sent.signature_algorithms,
                &captured.signature_algorithms,
            ),
            ("key_shares", &sent.key_shares, &captured.key_shares),
            ("alpn", &sent.alpn, &captured.alpn),
            ("extensions", &sent.extensions, &captured.extensions),
        ] {
            if sent != captured && !(shuffles && name == "extensions") {
                write!(detail, "{name} sent {sent:?}, captured {captured:?}; ").unwrap();
                differing.push("tls_order");
            }
        }
        differing.dedup();
        if sent.extension_bodies != captured.extension_bodies {
            write!(
                detail,
                "extension bodies sent {:?}, captured {:?}; ",
                sent.extension_bodies, captured.extension_bodies
            )
            .unwrap();
            differing.push("tls_bodies");
        }
        if let Some(ech) = &captured.ech
            && !same_ech(spec, sent.ech.as_ref(), ech)
        {
            write!(detail, "ech sent {:?}, captured {ech:?}; ", sent.ech).unwrap();
            differing.push("ech");
        }
    }
    if let Some(priority) = &capture.headers_priority {
        // `exclusive:dependency:weight`: the stream id depends on what the
        // connection carried before.
        let fields = |priority: &str| priority.split_once(':').map(|(_, rest)| rest.to_owned());
        let sent = raw
            .http2
            .as_ref()
            .and_then(|http2| http2.headers_priority.as_deref());
        if sent.and_then(fields) != fields(priority) {
            write!(
                detail,
                "HEADERS priority sent {sent:?}, captured {priority:?}; "
            )
            .unwrap();
            differing.push("headers_priority");
        }
    }
    if let Some(captured) = capture.requests.get("navigation_http1") {
        let over_http1 = bench.at(spec, TestEcho::h1_url("/")).await;
        let sent = over_http1
            .http1
            .map(|http1| http1.headers)
            .unwrap_or_default();
        if without_port(&sent) != without_port(&captured.headers) {
            write!(
                detail,
                "HTTP/1.1 navigation sent {sent:?}, captured {:?}; ",
                captured.headers
            )
            .unwrap();
            differing.push("http1_header_values");
        }
    }
    (differing, detail)
}

/// Header lines with the port taken out of `Host`: the capture's echo
/// listens on another port than the test's.
fn without_port(headers: &[(String, String)]) -> Vec<(String, String)> {
    headers
        .iter()
        .map(|(name, value)| {
            let value = if name.eq_ignore_ascii_case("host") {
                value.split(':').next().unwrap_or_default().to_owned()
            } else {
                value.clone()
            };
            (name.clone(), value)
        })
        .collect()
}

/// How many fresh connections a verified major's hello is compared on.
const CONNECTIONS: usize = 24;

/// A verified major's `ClientHello` on many fresh connections, half of them
/// to another name: every list and every stable body as the capture's, the
/// GREASE `encrypted_client_hello` of the capture's shape and payload
/// length, and its AEAD one of the two that Firefox and BoringSSL both draw
/// from. What varies per connection (the AEAD, `random_aes_hw_override`)
/// must not move anything else.
async fn same_on_every_connection(bench: &Bench, spec: &ClientSpec, capture: &BrowserCapture) {
    let captured = capture.tls.as_ref().unwrap();
    for round in 0..CONNECTIONS {
        let url = if round % 2 == 0 {
            TestEcho::url("/")
        } else {
            TestEcho::h1_url("/")
        };
        let raw = bench.at(spec, url).await;
        let sent = CapturedTls::of(&raw.tls);
        let ech = raw.tls.ech.as_ref().unwrap_or_else(|| {
            panic!(
                "{}: connection {round} sent no encrypted_client_hello",
                spec.profile
            )
        });
        assert!(
            ["0001", "0003"].contains(&ech.aead.as_str()),
            "{}: connection {round}: AEAD {}",
            spec.profile,
            ech.aead
        );
        assert!(
            captured
                .ech
                .as_ref()
                .is_some_and(|ech| same_ech(spec, sent.ech.as_ref(), ech)),
            "{}: connection {round} sent {:?}, captured {:?}",
            spec.profile,
            sent.ech,
            captured.ech
        );
        let sent = CapturedTls {
            ech: captured.ech.clone(),
            ..sent
        };
        assert_eq!(
            &sent, captured,
            "{}: connection {round} sent another ClientHello",
            spec.profile
        );
    }
}

/// The first value of a header of a captured navigation.
fn navigation_header<'a>(capture: &'a BrowserCapture, name: &str) -> Option<&'a str> {
    capture
        .requests
        .get("navigation")?
        .headers
        .iter()
        .find(|(found, _)| found == name)
        .map(|(_, value)| value.as_str())
}

/// What Kage's own profile for Firefox 156 changes of `firefox_151`, as the
/// capture shows it (ADR 0017): the cipher list, and the rule of one
/// header's value.
fn firefox_156_is_what_kage_builds(capture: &BrowserCapture) {
    // `c009` (gone since 152) and `c00a` (gone since 156) are missing from
    // what the browser offers; the 15 that remain are in the order of
    // `FIREFOX_156_CIPHERS`.
    let ciphers = capture.ja4_r.split('_').nth(1).unwrap_or_default();
    assert_eq!(ciphers.split(',').count(), 15, "{ciphers}");
    assert!(!ciphers.contains("c009"), "{ciphers}");
    assert!(!ciphers.contains("c00a"), "{ciphers}");
    let tls = capture
        .tls
        .as_ref()
        .expect("the capture of a verified major records the ClientHello's lists");
    assert_eq!(
        tls.ciphers,
        [
            "1301", "1303", "1302", "c02b", "c02f", "cca9", "cca8", "c02c", "c030", "c013", "c014",
            "009c", "009d", "002f", "0035"
        ]
    );
    // Five key exchange groups: `firefox_151`'s without `ffdhe2048` and
    // `ffdhe3072`, which JA4 does not show.
    assert_eq!(tls.groups, ["11ec", "001d", "0017", "0018", "0019"]);
    // Three key shares, the post-quantum hybrid first, and both protocols.
    assert_eq!(tls.key_shares, ["11ec", "001d", "0017"]);
    assert_eq!(tls.alpn, ["h2", "http/1.1"]);
    // The part of the JA4 that hashes the extensions and the signature
    // algorithms is `firefox_151`'s.
    let newest = read_fixture("firefox_151-windows").unwrap();
    assert_eq!(
        capture.ja4.rsplit('_').next(),
        newest.ja4.rsplit('_').next()
    );
    // Firefox weights its languages like Chrome, and the http path writes
    // them so.
    assert_eq!(
        navigation_header(capture, "accept-language"),
        Some("en-US,en;q=0.9")
    );
    assert_eq!(
        accept_language(&DEFAULT_LANGUAGES).unwrap(),
        "en-US,en;q=0.9"
    );
}

/// A capture file is the capture its name says, is consistent with itself,
/// and shows the browser its engine runs.
fn capture_says_what_its_name_says(stem: &str, capture: &BrowserCapture) {
    let (engine, major) = stem.split_once('-').unwrap();
    assert_eq!(capture.engine, engine, "{stem}");
    assert!(
        capture.browser_version.starts_with(&format!("{major}.")),
        "{stem}: {}",
        capture.browser_version
    );
    assert!(capture.ja4.starts_with("t13d"), "{stem}: {}", capture.ja4);

    // The navigation's header names are the list the comparison uses.
    let navigation = capture
        .requests
        .get("navigation")
        .unwrap_or_else(|| panic!("{stem}: no typed navigation was captured"));
    assert_eq!(navigation.http_version, "h2", "{stem}");
    let names: Vec<String> = navigation
        .headers
        .iter()
        .map(|(name, _)| name.clone())
        .collect();
    assert_eq!(names, capture.headers, "{stem}");
    let value = |name: &str| navigation_header(capture, name);
    if engine == "chromium" {
        // The browser says what the brand computation says for its major.
        assert_eq!(
            value("sec-ch-ua"),
            Some(profile::chrome_brands(major.parse().unwrap()).as_str()),
            "{stem}"
        );
        assert!(
            value("user-agent")
                .is_some_and(|agent| agent.contains(&format!("Chrome/{major}.0.0.0"))),
            "{stem}"
        );
        // Chrome claims the system it runs on (docs/adr/0009).
        assert_eq!(capture.os, "linux", "{stem}");
    }
    if engine == "firefox" {
        assert!(
            value("user-agent")
                .is_some_and(|agent| agent
                    .ends_with(&format!("rv:{major}.0) Gecko/20100101 Firefox/{major}.0"))),
            "{stem}"
        );
        // Firefox sends no client hints.
        assert_eq!(value("sec-ch-ua"), None, "{stem}");
        // Camoufox does not claim Linux by default, and a Firefox profile
        // claiming Linux has no `User-Agent` of its own that the http path
        // would send.
        assert_ne!(capture.os, "linux", "{stem}");
    }
    // The `User-Agent` the http path would write for this major on the
    // system the capture claims is the browser's own, to the letter.
    let family = Family::of_engine(
        engine
            .parse::<Engine>()
            .unwrap_or_else(|_| panic!("{stem}: {engine} is no engine")),
    );
    let derived = profile::derive(family, major.parse().unwrap(), claimed_os(capture))
        .unwrap_or_else(|| panic!("{stem}: no profile is derived for it"));
    assert_eq!(value("user-agent"), derived.user_agent.as_deref(), "{stem}");
    // What a later milestone builds the fetch()/XHR request kind from
    // (follow-up F6).
    for kind in [
        "fetch_get",
        "fetch_post_json",
        "xhr_get",
        "navigation_http1",
    ] {
        assert!(capture.requests.contains_key(kind), "{stem}: no {kind}");
    }
}

/// A verified major's capture against what the http path sends for it:
/// equal in everything compared, where the newest wreq-util profile alone
/// would not be.
async fn verified_as_recorded(bench: &Bench, engine: Engine, major: u32, capture: &BrowserCapture) {
    let tls = capture.tls.as_ref().unwrap_or_else(|| {
        panic!("{engine}-{major}: a verified major's capture records the ClientHello's lists")
    });
    assert!(
        !tls.extension_bodies.is_empty() && tls.ech.is_some() && capture.headers_priority.is_some(),
        "{engine}-{major}: a verified major's capture records the stable extension bodies, \
         the shape of the GREASE encrypted_client_hello and the HEADERS priority"
    );
    let spec = served(engine, major, capture);
    let (differing, detail) = differences(bench, &spec, capture).await;
    assert_eq!(
        differing,
        Vec::<&str>::new(),
        "{engine}-{major} is in VERIFIED_MAJORS but its capture differs from {}: {detail}",
        spec.profile
    );
    let (alone, detail) = differences(bench, &derived(engine, major, capture), capture).await;
    if (engine, major) == (Engine::Firefox, 156) {
        assert_eq!(
            alone,
            ["ja4", "tls_order", "headers_priority"],
            "{} {detail}",
            capture.ja4_r
        );
        assert!(
            detail.contains("ciphers sent")
                && detail.contains("groups sent")
                && detail.contains("HEADERS priority sent Some(\"3:0:0:22\")"),
            "{detail}"
        );
        firefox_156_is_what_kage_builds(capture);
        same_on_every_connection(bench, &spec, capture).await;
    }
}

/// The payload lengths of BoringSSL's GREASE `encrypted_client_hello`:
/// `32 · rand{4..7} + 16`, drawn per connection
/// (`ssl/encrypted_client_hello.cc`, `setup_ech_grease`).
const BORINGSSL_ECH_PAYLOADS: [usize; 4] = [144, 176, 208, 240];

/// Whether the profile's browser computes the length of its GREASE ECH
/// payload, so that every fresh connection to the echo's names has the same:
/// Firefox does (NSS), and Kage's patch does it for exactly wreq-util's
/// Firefox profiles (ADR 0022; `kage-http`'s own tests pin the list). Every
/// other browser with ECH GREASE is BoringSSL's and draws a length per
/// connection.
fn pads_ech(spec: &ClientSpec) -> bool {
    spec.profile.to_string().starts_with("firefox")
}

/// Whether the GREASE `encrypted_client_hello` sent is of the captured
/// one's shape: the same key derivation function and key length, and the
/// same payload length where the browser has one length. Where it draws one
/// per connection, a capture holds that of one connection, so both lengths
/// must be among the four it draws from, and need not be equal.
fn same_ech(spec: &ClientSpec, sent: Option<&CapturedEch>, captured: &CapturedEch) -> bool {
    let Some(sent) = sent else {
        return false;
    };
    let same_length = if pads_ech(spec) {
        sent.payload_len == captured.payload_len
    } else {
        [sent, captured]
            .iter()
            .all(|ech| BORINGSSL_ECH_PAYLOADS.contains(&ech.payload_len))
    };
    sent.kdf == captured.kdf && sent.enc_len == captured.enc_len && same_length
}

/// The gate's rule for the length of the ECH payload: exact for a browser
/// that has one, any of BoringSSL's four for one that draws it.
#[test]
fn the_ech_payload_is_compared_exactly_only_where_its_length_is_fixed() {
    let ech = |payload_len| CapturedEch {
        kdf: "0001".to_owned(),
        enc_len: 32,
        payload_len,
    };
    let firefox = spec("firefox_156", ClaimedOs::Windows);
    let chrome = spec("chrome_149", ClaimedOs::Windows);
    for sent in BORINGSSL_ECH_PAYLOADS {
        assert_eq!(
            same_ech(&firefox, Some(&ech(sent)), &ech(240)),
            sent == 240,
            "firefox_156 sent {sent}"
        );
        for captured in BORINGSSL_ECH_PAYLOADS {
            assert!(
                same_ech(&chrome, Some(&ech(sent)), &ech(captured)),
                "chrome_149 sent {sent}, captured {captured}"
            );
        }
    }
    for spec in [&firefox, &chrome] {
        // A length BoringSSL never draws, on either side; another key
        // derivation function or key length; no ECH at all.
        assert!(!same_ech(spec, Some(&ech(272)), &ech(240)));
        assert!(!same_ech(spec, Some(&ech(240)), &ech(272)));
        let mut other = ech(240);
        other.kdf = "0002".to_owned();
        assert!(!same_ech(spec, Some(&other), &ech(240)));
        let mut other = ech(240);
        other.enc_len = 65;
        assert!(!same_ech(spec, Some(&other), &ech(240)));
        assert!(!same_ech(spec, None, &ech(240)));
    }
}

/// The payload length of the GREASE `encrypted_client_hello` that NSS, as
/// Firefox 156 has it, sends with a `ClientHello` of these ciphers and
/// extensions (`tls13_MaybeGreaseEch` in NSS's `tls13ech.c`): that of the
/// inner hello it would encrypt, padded, and the AEAD's tag. `host` is the
/// server's name, or its address without brackets, and `session` the length
/// of the body of `pre_shared_key`.
fn nss_ech_payload(
    ciphers: usize,
    extensions: &[String],
    host: usize,
    session: Option<usize>,
) -> usize {
    // Not sent in an inner hello, which offers TLS 1.3 only:
    // `extended_master_secret`, `renegotiation_info`, `ec_point_formats` and
    // `session_ticket`.
    const TLS12_ONLY: [&str; 4] = ["0017", "ff01", "000b", "0023"];
    // Written out: `server_name`, `supported_versions`, `pre_shared_key` and
    // `encrypted_client_hello`. Every other extension is a reference of two
    // bytes to the outer hello's.
    const IN_FULL: [&str; 4] = ["0000", "002b", "0029", "fe0d"];
    let referenced = extensions
        .iter()
        .filter(|kind| !TLS12_ONLY.contains(&kind.as_str()) && !IN_FULL.contains(&kind.as_str()))
        .count();
    // Version, random, an empty session id, the ciphers, the compression
    // methods and the length of the extensions.
    let head = 2 + 32 + 1 + (2 + 2 * ciphers) + 2 + 2;
    let inner_marker = 4 + 1;
    let supported_versions = 4 + 1 + 2;
    let outer_extensions = 4 + 1 + 2 * referenced;
    // An address has no `server_name`, and its text counts for the padding.
    let server_name = if extensions.iter().any(|kind| kind == "0000") {
        9 + host
    } else {
        0
    };
    let name_padding = 100_usize.saturating_sub(host);
    let pre_shared_key = session.map_or(0, |body| 4 + body);
    let inner = head
        + inner_marker
        + supported_versions
        + outer_extensions
        + server_name
        + name_padding
        + pre_shared_key;
    inner.next_multiple_of(32) + 16
}

/// [`nss_ech_payload`] against what the pinned Camoufox 156.0.1-beta.39 sent
/// on loopback on 2026-12-23 (ADR 0022): the captures are the reference, the
/// rule explains them. The rows on both sides of a border are measured, too.
#[test]
fn the_ech_length_rule_fits_every_length_measured_from_firefox() {
    // Whether the host is a name, its length, the length of the body of
    // `pre_shared_key`, and the payload Firefox sent.
    const MEASURED: &[(bool, usize, Option<usize>, usize)] = &[
        (true, 11, None, 240),
        (true, 20, None, 240),
        (true, 107, None, 240),
        (true, 108, None, 272),
        (true, 139, None, 272),
        (true, 140, None, 304),
        (true, 165, None, 304),
        (true, 200, None, 336),
        (true, 240, None, 400),
        (true, 20, Some(75), 336),
        (true, 120, Some(75), 336),
        (true, 20, Some(91), 336),
        (true, 108, Some(91), 336),
        (true, 109, Some(91), 368),
        (true, 20, Some(235), 496),
        (true, 20, Some(267), 528),
        (true, 20, Some(299), 560),
        (false, 3, None, 240),
        (false, 9, None, 240),
        (false, 15, None, 240),
        (false, 16, None, 208),
        (false, 39, None, 208),
        (false, 9, Some(75), 304),
        (false, 28, Some(75), 304),
        (false, 39, Some(75), 272),
        (false, 9, Some(267), 496),
        (false, 39, Some(267), 464),
    ];
    let capture = selftest::browser_capture("firefox", 156).unwrap();
    let tls = capture.tls.unwrap();
    for &(named, host, session, payload) in MEASURED {
        // As Firefox does: no `server_name` for an address, and with a
        // session `pre_shared_key` in place of `session_ticket`.
        let mut extensions = tls.extensions.clone();
        extensions
            .retain(|kind| (named || kind != "0000") && (session.is_none() || kind != "0023"));
        extensions.extend(session.map(|_| "0029".to_owned()));
        assert_eq!(
            nss_ech_payload(tls.ciphers.len(), &extensions, host, session),
            payload,
            "named {named}, host of {host}, session {session:?}"
        );
    }
}

/// A host name of `length` bytes below `kage.test`.
fn name_of(length: usize) -> String {
    let mut name = "kage.test".to_owned();
    while name.len() < length {
        // The dot and a label of at most 63 bytes; never a dot alone.
        let left = length - name.len();
        let label = if left == 65 {
            62
        } else {
            left.saturating_sub(1).min(63)
        };
        assert!(label > 0, "no name of {length} bytes");
        name = format!("{}.{name}", "a".repeat(label));
    }
    name
}

/// ADR 0022, F299: `firefox_156` computes the length of its GREASE ECH payload
/// as Firefox 156 does, on a first connection and on one that resumes a
/// session, for host names on both sides of each border and for addresses.
/// `chrome_149` goes on drawing its length on both.
#[tokio::test(flavor = "multi_thread")]
async fn the_ech_payload_has_firefoxs_length_with_a_session_and_for_every_host() {
    // The echo's sessions make a `pre_shared_key` of 75 bytes: with it the
    // length changes between names of 124 and 125 bytes, without it between
    // 107 and 108, and for addresses between 15 and 16.
    let names = [20, 100, 107, 108, 124, 125, 140, 200].map(name_of);
    let addresses = [
        "192.0.2.7",
        "198.51.100.100",
        "2001:db8::1:123",
        "2001:db8::1:1234",
        "2001:db8:1111:2222:3333:4444:5555:6666",
    ]
    .map(str::to_owned);
    let hosts = [names.as_slice(), addresses.as_slice()].concat();
    let bench = Bench::start_for(&hosts).await;
    let firefox = spec("firefox_156", ClaimedOs::Windows);
    let mut sent = Vec::new();
    for host in &hosts {
        let url = format!("https://{}/", in_url(host)).parse().unwrap();
        let (first, resumed) = bench.resumed(&firefox, &url).await;
        assert_eq!(first.pre_shared_key_len, None, "{host}");
        let mut lengths = Vec::new();
        for tls in [&first, &resumed] {
            let payload = tls.ech.as_ref().unwrap().payload_len;
            assert_eq!(
                payload,
                nss_ech_payload(
                    tls.ciphers.len(),
                    &tls.extensions,
                    host.len(),
                    tls.pre_shared_key_len
                ),
                "{host} of {} bytes, session {:?}",
                host.len(),
                tls.pre_shared_key_len
            );
            lengths.push(payload);
        }
        // As Firefox: `pre_shared_key` comes last, in place of
        // `session_ticket`, and nothing else moves.
        let mut expected = first.extensions.clone();
        expected.retain(|kind| kind != "0023");
        expected.push("0029".to_owned());
        assert_eq!(resumed.extensions, expected, "{host}");
        assert_eq!(resumed.pre_shared_key_len, Some(75), "{host}");
        sent.push((host.len(), lengths[0], lengths[1]));
    }
    // The numbers themselves, so that a mistake in the reading of a hello
    // cannot move both sides of the comparison above.
    assert_eq!(
        sent,
        [
            (20, 240, 336),
            (100, 240, 336),
            (107, 240, 336),
            (108, 272, 336),
            (124, 272, 336),
            (125, 272, 368),
            (140, 304, 368),
            (200, 336, 432),
            (9, 240, 304),
            (14, 240, 304),
            (15, 240, 304),
            (16, 208, 304),
            (38, 208, 272),
        ]
    );

    let chrome = spec("chrome_149", ClaimedOs::Windows);
    let (first, resumed) = bench.resumed(&chrome, &TestEcho::url("/")).await;
    for tls in [first, resumed] {
        let payload = tls.ech.unwrap().payload_len;
        assert!(BORINGSSL_ECH_PAYLOADS.contains(&payload), "{payload}");
    }
}

/// Tickets of rustls whose stated lifetime the test sets, in seconds.
#[derive(Debug)]
struct Tickets {
    inner: Arc<dyn ProducesTickets>,
    lifetime: AtomicU32,
}

impl Tickets {
    fn lasting(seconds: u32) -> Arc<Self> {
        Arc::new(Self {
            inner: rustls::crypto::ring::Ticketer::new().unwrap(),
            lifetime: AtomicU32::new(seconds),
        })
    }
}

impl ProducesTickets for Tickets {
    fn enabled(&self) -> bool {
        true
    }

    fn lifetime(&self) -> u32 {
        self.lifetime.load(Ordering::SeqCst)
    }

    fn encrypt(&self, plain: &[u8]) -> Option<Vec<u8>> {
        self.inner.encrypt(plain)
    }

    fn decrypt(&self, cipher: &[u8]) -> Option<Vec<u8>> {
        self.inner.decrypt(cipher)
    }
}

/// A server of `version` only with the certificate of `certificates`.
fn server_config(
    certificates: &TestCertificates,
    version: &'static SupportedProtocolVersion,
) -> ServerConfig {
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    ServerConfig::builder_with_provider(provider)
        .with_protocol_versions(&[version])
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(
            vec![CertificateDer::from_pem_slice(certificates.cert_pem.as_bytes()).unwrap()],
            PrivateKeyDer::from_pem_slice(certificates.key_pem.as_bytes()).unwrap(),
        )
        .unwrap()
}

/// An echo that speaks `version` only and gives out `tickets`.
async fn echo_with(
    version: &'static SupportedProtocolVersion,
    tickets: Arc<dyn ProducesTickets>,
) -> TestEcho {
    let certificates = TestCertificates::generate();
    let mut config = server_config(&certificates, version);
    config.alpn_protocols = vec![b"h2".to_vec(), b"http/1.1".to_vec()];
    config.ticketer = tickets;
    TestEcho::serve(certificates.ca_pem, EchoTls::from_config(config)).await
}

/// ADR 0017: where the TLS library would not offer the stored session,
/// because it is one of TLS 1.2 or has expired, `firefox_156` sends the
/// hello of a first visit. Firefox always sends `session_ticket` or
/// `pre_shared_key`.
#[tokio::test(flavor = "multi_thread")]
async fn a_session_that_cannot_be_offered_leaves_the_hello_of_a_first_visit() {
    let firefox = spec("firefox_156", ClaimedOs::Windows);
    let url = TestEcho::url("/");

    let echo = echo_with(&rustls::version::TLS12, Tickets::lasting(3600)).await;
    let bench = Bench::with(echo).await;
    let proxy = bench.proxy.endpoint();
    let client = bench.factory.client(&firefox, &proxy).await.unwrap();
    let first = bench.again(&client, &url).await;
    assert!(first.extensions.contains(&"0023".to_owned()));
    for visit in 2..=4 {
        let tls = bench.again(&client, &url).await;
        assert_eq!(tls.extensions, first.extensions, "TLS 1.2, visit {visit}");
        assert_eq!(tls.ja4, first.ja4, "TLS 1.2, visit {visit}");
    }

    let tickets = Tickets::lasting(1);
    let echo = echo_with(&rustls::version::TLS13, tickets.clone()).await;
    let bench = Bench::with(echo).await;
    let proxy = bench.proxy.endpoint();
    let client = bench.factory.client(&firefox, &proxy).await.unwrap();
    let first = bench.again(&client, &url).await;
    tokio::time::sleep(Duration::from_millis(1100)).await;
    tickets.lifetime.store(3600, Ordering::SeqCst);
    let late = bench.again(&client, &url).await;
    assert_eq!(late.extensions, first.extensions, "expired sessions");
    assert_eq!(late.ja4, first.ja4, "expired sessions");
    // The expired ones are gone, and of the two new ones the second is
    // offered.
    let resumed = bench.again(&client, &url).await;
    assert!(resumed.pre_shared_key_len.is_some());
}

/// A site over HTTP/1.1 that gives `tickets` on every connection. It answers
/// no hello of a round before the last one is there, so that no ticket of a
/// round is used in it, and closes each connection after its answer.
struct Rounds {
    proxy: TestProxy,
    client: Arc<HttpClient>,
    /// Which connections of the round resumed a session, as the server says.
    seen: Arc<Mutex<Vec<bool>>>,
    together: Arc<Mutex<Arc<Barrier>>>,
}

impl Rounds {
    async fn start(profile: &'static str, tickets: usize) -> Self {
        let certificates = TestCertificates::generate();
        let mut config = server_config(&certificates, &rustls::version::TLS13);
        config.alpn_protocols = vec![b"http/1.1".to_vec()];
        config.send_tls13_tickets = tickets;
        let acceptor = TlsAcceptor::from(Arc::new(config));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let proxy = TestProxy::start().await;
        proxy.route("echo.kage.test:443", listener.local_addr().unwrap());
        // A tunnel takes a moment, so that the sockets of one round are all
        // open before the first handshake begins.
        proxy.set_delay(Duration::from_millis(150));
        let seen = Arc::new(Mutex::new(Vec::new()));
        let together = Arc::new(Mutex::new(Arc::new(Barrier::new(1))));
        tokio::spawn({
            let (seen, together) = (Arc::clone(&seen), Arc::clone(&together));
            async move {
                while let Ok((stream, _)) = listener.accept().await {
                    tokio::spawn(Self::serve(
                        stream,
                        acceptor.clone(),
                        Arc::clone(&seen),
                        Arc::clone(&together),
                    ));
                }
            }
        });
        let client = ClientFactory::in_memory(HttpSettings::default())
            .with_trust_anchor(certificates.ca_pem)
            .client(&spec(profile, ClaimedOs::Windows), &proxy.endpoint())
            .await
            .unwrap();
        Self {
            proxy,
            client,
            seen,
            together,
        }
    }

    async fn serve(
        stream: TcpStream,
        acceptor: TlsAcceptor,
        seen: Arc<Mutex<Vec<bool>>>,
        together: Arc<Mutex<Arc<Barrier>>>,
    ) {
        // The hello is there once there is a byte to read.
        stream.peek(&mut [0]).await.unwrap();
        let round = Arc::clone(&together.lock().unwrap());
        round.wait().await;
        let mut stream = acceptor.accept(stream).await.unwrap();
        let resumed = stream.get_ref().1.handshake_kind() == Some(HandshakeKind::Resumed);
        seen.lock().unwrap().push(resumed);
        let mut head = Vec::new();
        while !head.ends_with(b"\r\n\r\n") {
            head.push(stream.read_u8().await.unwrap());
        }
        stream
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok")
            .await
            .unwrap();
        stream.shutdown().await.unwrap();
    }

    /// Sends `requests` at once and counts the connections that resumed.
    async fn round(&self, requests: usize) -> usize {
        *self.together.lock().unwrap() = Arc::new(Barrier::new(requests));
        let before = self.proxy.tunnels().len();
        let visit = FetchSpec::operator_get(TestEcho::url("/"));
        for fetched in join_all((0..requests).map(|_| self.client.fetch(&visit))).await {
            assert_eq!(fetched.unwrap().status, 200);
        }
        assert_eq!(self.proxy.tunnels().len() - before, requests);
        let seen = std::mem::take(&mut *self.seen.lock().unwrap());
        assert_eq!(seen.len(), requests);
        seen.into_iter().filter(|&resumed| resumed).count()
    }

    async fn all(&self, rounds: &[usize]) -> Vec<usize> {
        let mut resumed = Vec::new();
        for &requests in rounds {
            resumed.push(self.round(requests).await);
        }
        resumed
    }
}

/// ADR 0017: as Firefox behind an HTTP proxy, `firefox_156` takes two stored
/// sessions for each connection, the first when the socket to the proxy
/// opens and the second, which it offers, when the handshake begins. It keeps
/// ten per host.
#[tokio::test(flavor = "multi_thread")]
async fn firefox_takes_two_sessions_for_each_connection() {
    // One ticket a connection: the opening socket takes the only one. After
    // two connections at once there are two, and the next one resumes.
    let one = Rounds::start("firefox_156", 1).await;
    assert_eq!(
        one.all(&[1, 1, 1, 2, 1, 1]).await,
        [0, 0, 0, 0, 1, 0],
        "one ticket"
    );

    // Two tickets: two sockets opened at once take both before either
    // handshake begins, and leave four.
    let two = Rounds::start("firefox_156", 2).await;
    assert_eq!(
        two.all(&[1, 1, 2, 2, 3, 3]).await,
        [0, 1, 0, 2, 1, 3],
        "two tickets"
    );

    // Four tickets: sixteen come in the second round and ten are kept, of
    // which six sockets take six.
    let four = Rounds::start("firefox_156", 4).await;
    assert_eq!(four.all(&[1, 4, 6]).await, [0, 0, 4], "four tickets");

    // The profile of a Chrome takes one session for each connection.
    let chrome = Rounds::start("chrome_149", 1).await;
    assert_eq!(chrome.all(&[1, 1, 1, 2, 2]).await, [0, 1, 1, 1, 2]);
}

/// ADR 0022: Kage's BoringSSL gives the GREASE `encrypted_client_hello` of
/// a context without GREASE the length NSS computes, 240 bytes on a fresh
/// connection to a short name, and leaves the random length of one with
/// GREASE, as Chrome sends it. Each profile over many fresh connections.
#[tokio::test(flavor = "multi_thread")]
async fn firefox_pads_its_grease_ech_and_chrome_draws_its_length() {
    let bench = Bench::start().await;
    let lengths = |profile: &'static str| {
        let bench = &bench;
        async move {
            let spec = spec(profile, ClaimedOs::Windows);
            let mut lengths = BTreeSet::new();
            for round in 0..CONNECTIONS {
                let url = if round % 2 == 0 {
                    TestEcho::url("/")
                } else {
                    TestEcho::h1_url("/")
                };
                let tls = bench.at(&spec, url).await.tls;
                let ech = tls
                    .ech
                    .unwrap_or_else(|| panic!("{profile}: no ECH GREASE"));
                lengths.insert(ech.payload_len);
            }
            lengths
        }
    };
    for profile in ["firefox_156", "firefox_151"] {
        assert_eq!(lengths(profile).await, BTreeSet::from([240]), "{profile}");
    }
    let chrome = lengths("chrome_149").await;
    assert!(
        chrome.len() > 1
            && chrome
                .iter()
                .all(|length| BORINGSSL_ECH_PAYLOADS.contains(length)),
        "chrome_149 over {CONNECTIONS} connections: {chrome:?}"
    );
}

/// Consult 4 of M3, follow-up F5 and ADR 0017: a major beyond wreq-util's
/// profiles is served only by Kage's own profile, and only when a capture
/// from the real browser proves that its TLS fingerprint (and the order of
/// its lists), its HTTP/2 fingerprint and its navigation headers with their
/// values equal what that profile sends. A major whose capture proves that
/// no profile this build can make fits is listed as browser-only, and this
/// test notices the day the newest profile alone would fit it.
#[tokio::test(flavor = "multi_thread")]
async fn every_browser_capture_is_accounted_for() {
    let bench = Bench::start().await;
    let mut listed = BTreeSet::new();
    let load = |engine: Engine, major: u32| {
        selftest::browser_capture(engine.as_str(), major).unwrap_or_else(|| {
            panic!(
                "{engine}-{major} is listed without tests/fixtures/fingerprints/browser/\
                 {engine}-{major}.json: record the capture from the engine against the echo first \
                 (`just capture-browser-fingerprint`)"
            )
        })
    };

    for &(engine, major) in VERIFIED_MAJORS {
        listed.insert(format!("{engine}-{major}"));
        verified_as_recorded(&bench, engine, major, &load(engine, major)).await;
    }

    for &(engine, major) in BROWSER_ONLY_MAJORS {
        let capture = load(engine, major);
        listed.insert(format!("{engine}-{major}"));
        let (differing, detail) =
            differences(&bench, &derived(engine, major, &capture), &capture).await;
        assert!(
            differing.contains(&"ja4"),
            "the capture of {engine}-{major} now has the newest profile's TLS fingerprint: build \
             Kage's own profile for it and move it from BROWSER_ONLY_MAJORS to VERIFIED_MAJORS \
             (docs/runbooks/fingerprint-echo.md): {differing:?} {detail}"
        );
        if (engine, major) == (Engine::Chromium, 155) {
            // The recorded reason: one more TLS extension and three more
            // signature algorithms, which no published BoringSSL binding
            // can send (ADR 0017); and `accept` names `image/jxl`, over
            // HTTP/2 and HTTP/1.1 alike. HTTP/2 and the header order are
            // equal.
            assert_eq!(
                differing,
                ["ja4", "header_values", "http1_header_values"],
                "{} {detail}",
                capture.ja4_r
            );
            assert!(
                detail.contains("image/jxl,image/avif") && detail.matches("image/jxl").count() == 1,
                "{detail}"
            );
            assert!(capture.ja4_r.contains("ca34"), "{}", capture.ja4_r);
            assert!(
                capture
                    .ja4_r
                    .ends_with("_0904,0905,0906,0403,0804,0401,0503,0805,0501,0806,0601")
            );
            assert!(
                navigation_header(&capture, "accept")
                    .is_some_and(|accept| accept.contains("image/jxl"))
            );
        }
    }

    // A capture nobody lists verifies nothing and would mislead; one that
    // does not parse is worse.
    for (stem, capture) in selftest::browser_captures() {
        assert!(
            listed.contains(stem),
            "{stem}.json is in neither VERIFIED_MAJORS nor BROWSER_ONLY_MAJORS"
        );
        let capture = capture.unwrap_or_else(|error| panic!("{stem}.json: {error}"));
        capture_says_what_its_name_says(stem, &capture);
    }
}

/// Each request of `firefox_156` has the weight of its kind, as Firefox's
/// (ADR 0022), and those of a profile of wreq-util keep the one priority the
/// profile has, on the first request of a connection and on the next ones.
#[tokio::test(flavor = "multi_thread")]
async fn a_request_carries_the_priority_of_its_kind() {
    let bench = Bench::start().await;
    for (profile, navigation, scripted) in [
        ("firefox_156", "0:0:42", "0:0:22"),
        ("firefox_151", "0:0:22", "0:0:22"),
        ("chrome_149", "1:0:220", "1:0:220"),
    ] {
        let client = bench
            .factory
            .ephemeral(&spec(profile, ClaimedOs::Windows), &bench.proxy.endpoint())
            .unwrap();
        for (kind, expected) in [
            (RequestKind::Document, navigation),
            (RequestKind::Fetch, scripted),
            (RequestKind::Xhr, scripted),
            (RequestKind::Document, navigation),
        ] {
            let mut fetch = FetchSpec::operator_get(TestEcho::url("/"));
            fetch.kind = kind;
            if kind != RequestKind::Document {
                let page = TestEcho::url("/page").to_string();
                fetch.headers.push(("Referer".to_owned(), page));
            }
            let fetched = client.fetch(&fetch).await.unwrap();
            let http2 = observation(&fetched.body).http2.unwrap();
            let priority = http2.headers_priority.unwrap();
            let (_, sent) = priority.split_once(':').unwrap();
            assert_eq!(sent, expected, "{profile} {kind:?}");
        }
    }
}
