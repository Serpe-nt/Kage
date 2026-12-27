//! The bodies of both clients of the http path (levels 0 and 1) as a
//! browser takes them from the wire: their content codings undone (F643),
//! and whole or not at all (F642). And what they say they take: undoing the
//! codings is Kage's own work, asking for them is the browser's word.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::io::Write;
use std::net::SocketAddr;
use std::sync::Arc;

use async_compression::tokio::write::{BrotliEncoder, ZstdEncoder};
use common::{TestCertificates, TestEcho, TestProxy, factory, spec};
use flate2::Compression;
use flate2::write::{DeflateEncoder, GzEncoder, ZlibEncoder};
use http::Method;
use kage_core::domain::ClaimedOs;
use kage_core::ssrf::SsrfPolicy;
use kage_http::selftest::Observed;
use kage_http::{
    ClientFactory, FetchSpec, Fetched, Guard, HttpClient, HttpError, HttpSettings, PlainClient,
    PlainSpec,
};
use rustls::ServerConfig;
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio_rustls::TlsAcceptor;
use url::Url;
use wiremock::matchers::path;
use wiremock::{Mock, MockServer, ResponseTemplate};

const STRICT: SsrfPolicy = SsrfPolicy::new(false);

const TEXT: &[u8] = b"what the site meant";

/// The plain client of level 0 and a persona's of level 1.
struct Clients {
    plain: PlainClient,
    chrome: HttpClient,
}

impl Clients {
    fn new(factory: &ClientFactory, proxy: &TestProxy) -> Self {
        Self {
            plain: factory.plain(&proxy.endpoint(), "kage/test").unwrap(),
            chrome: factory
                .ephemeral(&spec("chrome_149", ClaimedOs::Linux), &proxy.endpoint())
                .unwrap(),
        }
    }

    /// What each of them got, by its level.
    async fn fetch(&self, url: &str, cap: usize) -> [(u8, Result<Fetched, HttpError>); 2] {
        let mut emulated = FetchSpec::get(Url::parse(url).unwrap(), STRICT);
        emulated.max_body_bytes = Some(cap);
        [
            (0, self.plain.fetch(&plain(url, &[], cap)).await),
            (1, self.chrome.fetch(&emulated).await),
        ]
    }
}

fn plain(url: &str, headers: &[(&str, &str)], cap: usize) -> PlainSpec {
    PlainSpec {
        url: Url::parse(url).unwrap(),
        method: Method::GET,
        headers: headers
            .iter()
            .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
            .collect(),
        body: None,
        guard: Guard::Target(STRICT),
        timeout: None,
        max_body_bytes: Some(cap),
        max_redirects: None,
        hop_rules: None,
    }
}

fn gzip(bytes: &[u8]) -> Vec<u8> {
    let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
    encoder.write_all(bytes).unwrap();
    encoder.finish().unwrap()
}

fn zlib(bytes: &[u8]) -> Vec<u8> {
    let mut encoder = ZlibEncoder::new(Vec::new(), Compression::default());
    encoder.write_all(bytes).unwrap();
    encoder.finish().unwrap()
}

fn deflate(bytes: &[u8]) -> Vec<u8> {
    let mut encoder = DeflateEncoder::new(Vec::new(), Compression::default());
    encoder.write_all(bytes).unwrap();
    encoder.finish().unwrap()
}

async fn brotli(bytes: &[u8]) -> Vec<u8> {
    let mut encoder = BrotliEncoder::new(Vec::new());
    encoder.write_all(bytes).await.unwrap();
    encoder.shutdown().await.unwrap();
    encoder.into_inner()
}

async fn zstd(bytes: &[u8]) -> Vec<u8> {
    let mut encoder = ZstdEncoder::new(Vec::new());
    encoder.write_all(bytes).await.unwrap();
    encoder.shutdown().await.unwrap();
    encoder.into_inner()
}

/// F643: a coding is undone however the site writes its name, and several
/// from the last one back to the first, at both levels.
#[tokio::test(flavor = "multi_thread")]
async fn a_body_is_unpacked_as_a_browser_unpacks_it() {
    let proxy = TestProxy::start().await;
    let site = MockServer::start().await;
    proxy.route("site.kage.test:80", *site.address());
    let mut two_members = gzip(TEXT);
    two_members.extend(gzip(b" and more"));
    let cases: Vec<(&[&str], Vec<u8>)> = vec![
        (&["gzip"], gzip(TEXT)),
        (&["GZIP"], gzip(TEXT)),
        (&["x-gzip"], gzip(TEXT)),
        (&["Br"], brotli(TEXT).await),
        (&["ZSTD"], zstd(TEXT).await),
        (&["deflate"], zlib(TEXT)),
        (&["deflate"], deflate(TEXT)),
        (&["br, gzip"], gzip(&brotli(TEXT).await)),
        (&["gzip", "br"], brotli(&gzip(TEXT)).await),
        (&["identity, gzip"], gzip(TEXT)),
        // The browsers read the first member and no more.
        (&["gzip"], two_members),
    ];
    for (at, (codings, coded)) in cases.iter().enumerate() {
        let answer = codings
            .iter()
            .fold(ResponseTemplate::new(200), |answer, coding| {
                answer.append_header("content-encoding", *coding)
            });
        Mock::given(path(format!("/{at}")))
            .respond_with(answer.set_body_bytes(coded.clone()))
            .mount(&site)
            .await;
    }
    let factory = ClientFactory::in_memory(HttpSettings::default());
    let clients = Clients::new(&factory, &proxy);

    let mut wrong = Vec::new();
    for (at, (codings, _)) in cases.iter().enumerate() {
        let url = format!("http://site.kage.test/{at}");
        for (level, fetched) in clients.fetch(&url, 1000).await {
            let whole = fetched.as_ref().is_ok_and(|fetched| {
                fetched.body == TEXT
                    && !fetched.truncated
                    && fetched.header("content-encoding").is_none()
                    && fetched.header("content-length").is_none()
            });
            // The limit counts what the caller gets.
            let cut = clients.fetch(&url, 4).await;
            let cut = cut[usize::from(level)]
                .1
                .as_ref()
                .is_ok_and(|fetched| fetched.body == TEXT[..4] && fetched.truncated);
            if !whole || !cut {
                wrong.push((at, *codings, level, fetched.map(|fetched| fetched.body)));
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// A body whose codings Kage does not all know is the caller's as it came,
/// with the header that says so. A part of a resource is asked for uncoded.
#[tokio::test(flavor = "multi_thread")]
async fn a_body_of_an_unknown_coding_is_left_as_it_came() {
    let proxy = TestProxy::start().await;
    let site = MockServer::start().await;
    proxy.route("site.kage.test:80", *site.address());
    let coded = gzip(TEXT);
    Mock::given(path("/unknown"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-encoding", "gzip, own")
                .set_body_bytes(coded.clone()),
        )
        .mount(&site)
        .await;
    let factory = ClientFactory::in_memory(HttpSettings::default());
    let clients = Clients::new(&factory, &proxy);

    let url = "http://site.kage.test/unknown";
    for (level, fetched) in clients.fetch(url, 1000).await {
        let fetched = fetched.unwrap();
        assert_eq!(fetched.body, coded, "level {level}");
        assert_eq!(fetched.header("content-encoding"), Some("gzip, own"));
    }
    let part = plain(url, &[("Range", "bytes=0-9")], 1000);
    clients.plain.fetch(&part).await.unwrap();
    let asked = site.received_requests().await.unwrap();
    let accepts = |at: usize| asked[at].headers["accept-encoding"].to_str().unwrap();
    assert_eq!(accepts(0), kage_http::PLAIN_ACCEPT_ENCODING);
    assert_eq!(accepts(2), "identity");
}

/// What Chrome 155 and Firefox 156 send to an origin they trust
/// (`tests/fixtures/fingerprints/browser`), and Kage's plain client to any.
const EVERY_CODING: &str = "gzip, deflate, br, zstd";

/// Every client's `Accept-Encoding`, byte for byte as it goes on the wire:
/// over HTTP/2, HTTP/1.1 and plain `http://`, for a whole resource and for a
/// part of one. wreq adds or replaces the header by the decoders it has on,
/// and has none on.
#[tokio::test(flavor = "multi_thread")]
async fn each_client_asks_for_the_codings_its_browser_asks_for() {
    let proxy = TestProxy::start().await;
    let echo = TestEcho::start().await;
    echo.route_through(&proxy);
    let site = MockServer::start().await;
    proxy.route("site.kage.test:80", *site.address());
    let factory = factory(&echo);
    let level0 = factory.plain(&proxy.endpoint(), "kage/test").unwrap();
    let browsers = [
        ("chrome_149", ClaimedOs::Linux),
        ("firefox_156", ClaimedOs::Windows),
    ]
    .map(|(profile, os)| {
        let client = factory
            .ephemeral(&spec(profile, os), &proxy.endpoint())
            .unwrap();
        (profile, client)
    });

    let echoed = [(TestEcho::url("/"), true), (TestEcho::h1_url("/"), false)];
    for part in [None, Some(("Range", "bytes=0-9"))] {
        let expected = |whole| if part.is_some() { "identity" } else { whole };
        let headers: Vec<(&str, &str)> = part.into_iter().collect();
        let emulated = |url: &Url| {
            let mut asked = FetchSpec::get(url.clone(), STRICT);
            asked.headers = plain(url.as_str(), &headers, 1).headers;
            asked
        };
        for (url, http2) in &echoed {
            let asked = plain(url.as_str(), &headers, 100_000);
            let mut answers = vec![("level 0", level0.fetch(&asked).await.unwrap())];
            for (profile, client) in &browsers {
                answers.push((*profile, client.fetch(&emulated(url)).await.unwrap()));
            }
            for (who, answer) in answers {
                let seen = Observed::parse(&answer.body).unwrap();
                assert_eq!(seen.akamai.is_some(), *http2, "{who} at {url}");
                assert_eq!(
                    seen.header("accept-encoding"),
                    Some(expected(EVERY_CODING)),
                    "{who} at {url}, {part:?}"
                );
            }
        }
        // An origin no browser trusts is offered less.
        let url = Url::parse("http://site.kage.test/").unwrap();
        let sent = |who: &str, whole| {
            assert_eq!(
                proxy.plain().last().unwrap().header("Accept-Encoding"),
                Some(expected(whole).to_owned()),
                "{who} at {url}, {part:?}"
            );
        };
        let asked = plain(url.as_str(), &headers, 100_000);
        level0.fetch(&asked).await.unwrap();
        sent("level 0", EVERY_CODING);
        for (profile, client) in &browsers {
            client.fetch(&emulated(&url)).await.unwrap();
            sent(profile, "gzip, deflate");
        }
    }
}

/// A frame of HTTP/2 (RFC 9113, 4.1).
fn frame(kind: u8, flags: u8, stream: u32, payload: &[u8]) -> Vec<u8> {
    let length = u32::try_from(payload.len()).unwrap().to_be_bytes();
    let mut frame = length[1..].to_vec();
    frame.extend([kind, flags]);
    frame.extend(stream.to_be_bytes());
    frame.extend(payload);
    frame
}

/// A site of HTTP/2 that answers every request with `body` of the length
/// it has. `whole` or not: all of it, or all but the last four bytes and then
/// a reset of the stream with no error, all in one write.
async fn answers(certificates: &TestCertificates, body: Vec<u8>, whole: bool) -> SocketAddr {
    let chain = CertificateDer::pem_slice_iter(certificates.cert_pem.as_bytes())
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    let key = PrivateKeyDer::from_pem_slice(certificates.key_pem.as_bytes()).unwrap();
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let mut config = ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(chain, key)
        .unwrap();
    config.alpn_protocols = vec![b"h2".to_vec()];
    let tls = TlsAcceptor::from(Arc::new(config));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    // `:status: 200` of the static table, `content-length` by its name
    // there, and `content-encoding` the same way (RFC 7541, 6.1, 6.2.2).
    let length = body.len().to_string();
    let mut head = vec![0x88, 0x0f, 0x0d, u8::try_from(length.len()).unwrap()];
    head.extend(length.as_bytes());
    if body.starts_with(&[0x1f, 0x8b]) {
        head.extend([0x0f, 0x0b, 4]);
        head.extend(b"gzip");
    }
    let answer = move |stream: u32| {
        let mut answer = frame(1, 4, stream, &head);
        if whole {
            answer.extend(frame(0, 1, stream, &body));
        } else {
            answer.extend(frame(0, 0, stream, &body[..body.len() - 4]));
            answer.extend(frame(3, 0, stream, &[0; 4]));
        }
        answer
    };
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            tokio::spawn(serve(tls.clone(), stream, answer.clone()));
        }
    });
    address
}

/// Answers each request of a connection until the client leaves.
async fn serve(
    tls: TlsAcceptor,
    stream: TcpStream,
    answer: impl Fn(u32) -> Vec<u8>,
) -> std::io::Result<()> {
    let mut stream = tls.accept(stream).await?;
    let mut preface = [0; 24];
    stream.read_exact(&mut preface).await?;
    stream.write_all(&frame(4, 0, 0, &[])).await?;
    loop {
        let mut head = [0; 9];
        stream.read_exact(&mut head).await?;
        let [a, b, c, kind, flags, id @ ..] = head;
        let mut payload = vec![0; u32::from_be_bytes([0, a, b, c]) as usize];
        stream.read_exact(&mut payload).await?;
        match kind {
            1 => stream.write_all(&answer(u32::from_be_bytes(id))).await?,
            4 if flags & 1 == 0 => stream.write_all(&frame(4, 1, 0, &[])).await?,
            _ => {}
        }
        stream.flush().await?;
    }
}

/// F642: a stream of HTTP/2 that is reset before the length its answer gave
/// is a transfer that broke off, whatever the reset's reason.
#[tokio::test(flavor = "multi_thread")]
async fn an_answer_reset_before_its_length_is_not_whole() {
    let names = ["whole", "packed", "half"].map(|name| format!("{name}.kage.test"));
    let certificates = TestCertificates::for_names(&names);
    let proxy = TestProxy::start().await;
    for (name, body, whole) in [
        (&names[0], TEXT.to_vec(), true),
        // The length is the one of the coded body.
        (&names[1], gzip(TEXT), true),
        (&names[2], TEXT.to_vec(), false),
    ] {
        let site = answers(&certificates, body, whole).await;
        proxy.route(&format!("{name}:443"), site);
    }
    let factory = ClientFactory::in_memory(HttpSettings::default())
        .with_trust_anchor(certificates.ca_pem.clone());
    let clients = Clients::new(&factory, &proxy);

    for name in &names {
        let url = format!("https://{name}/");
        for (level, fetched) in clients.fetch(&url, 1000).await {
            if *name != names[2] {
                let fetched = fetched.unwrap();
                assert_eq!(fetched.http_version, "h2", "{name} at level {level}");
                assert_eq!(fetched.body, TEXT, "{name} at level {level}");
                continue;
            }
            let failed = fetched.map(|fetched| fetched.body).unwrap_err();
            assert!(
                matches!(failed, HttpError::Body(_)),
                "{name} at level {level}: {failed}"
            );
        }
    }
}

/// The answer to a `HEAD` names the coding and the length of the body it
/// leaves out: they are among its headers as the site sent them, over both
/// versions of HTTP.
#[tokio::test(flavor = "multi_thread")]
async fn the_answer_to_a_head_keeps_what_it_says_of_the_body() {
    let proxy = TestProxy::start().await;
    let site = MockServer::start().await;
    proxy.route("site.kage.test:80", *site.address());
    Mock::given(path("/coded"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-encoding", "gzip")
                .set_body_bytes(gzip(TEXT)),
        )
        .mount(&site)
        .await;
    let factory = ClientFactory::in_memory(HttpSettings::default());
    let clients = Clients::new(&factory, &proxy);
    let url = "http://site.kage.test/coded";
    let mut asked = plain(url, &[], 1000);
    asked.method = Method::HEAD;
    let mut emulated = FetchSpec::get(Url::parse(url).unwrap(), STRICT);
    emulated.method = Method::HEAD;

    let answers = [
        clients.plain.fetch(&asked).await.unwrap(),
        clients.chrome.fetch(&emulated).await.unwrap(),
    ];
    let length = gzip(TEXT).len().to_string();
    for (level, answer) in answers.iter().enumerate() {
        assert_eq!(answer.header("content-encoding"), Some("gzip"), "{level}");
        assert_eq!(answer.header("content-length"), Some(&*length), "{level}");
        assert_eq!(answer.body, "", "{level}");
    }
}
