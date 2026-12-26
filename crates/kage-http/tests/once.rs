//! A `POST` goes out once (F628). The HTTP client under both clients of the
//! http path (levels 0 and 1) makes a request again by itself, on another
//! connection, when the site turned its stream away or closed the connection
//! on it. A `GET` it may; of a `POST` it has no copy to send.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use bytes::Bytes;
use common::{TestCertificates, TestProxy, spec};
use http::Method;
use kage_core::domain::ClaimedOs;
use kage_core::ssrf::SsrfPolicy;
use kage_http::{ClientFactory, FetchSpec, Fetched, Guard, HttpError, HttpSettings, PlainSpec};
use rustls::ServerConfig;
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio_rustls::TlsAcceptor;
use url::Url;
use wiremock::{Mock, MockServer, ResponseTemplate, matchers};

const STRICT: SsrfPolicy = SsrfPolicy::new(false);

/// How a site turns a request away unread (RFC 9113, 8.7).
#[derive(Clone, Copy, Debug)]
enum TurnsAway {
    /// It resets the stream: `REFUSED_STREAM`.
    Stream,
    /// It closes the connection, and names no stream it took (`GOAWAY`).
    Connection,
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

/// A site of HTTP/2 that turns its first request away and answers any later
/// one with an empty `200`.
struct Site {
    address: SocketAddr,
    asked: Arc<AtomicUsize>,
}

impl Site {
    async fn start(certificates: &TestCertificates, turns: TurnsAway) -> Self {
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
        let asked = Arc::new(AtomicUsize::new(0));
        let count = Arc::clone(&asked);
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                tokio::spawn(serve(tls.clone(), stream, turns, Arc::clone(&count)));
            }
        });
        Self { address, asked }
    }
}

/// Counts and answers each request of a connection once all of it is there.
async fn serve(
    tls: TlsAcceptor,
    stream: TcpStream,
    turns: TurnsAway,
    asked: Arc<AtomicUsize>,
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
            // The end of a request: of its headers, or of its body.
            0 | 1 if flags & 1 == 1 => {
                let id = u32::from_be_bytes(id);
                let answer = match (asked.fetch_add(1, Ordering::SeqCst), turns) {
                    (0, TurnsAway::Stream) => frame(3, 0, id, &[0, 0, 0, 7]),
                    (0, TurnsAway::Connection) => frame(7, 0, 0, &[0; 8]),
                    // `:status: 200` of the static table (RFC 7541, 6.1).
                    _ => frame(1, 5, id, &[0x88]),
                };
                stream.write_all(&answer).await?;
            }
            4 if flags & 1 == 0 => stream.write_all(&frame(4, 1, 0, &[])).await?,
            _ => {}
        }
        stream.flush().await?;
    }
}

/// `method` with `body` at `url`, by the client of `level`.
async fn sent(
    factory: &ClientFactory,
    proxy: &TestProxy,
    level: u8,
    url: &str,
    (method, body): (&Method, Option<&'static [u8]>),
) -> Result<Fetched, HttpError> {
    let url = Url::parse(url).unwrap();
    let body = body.map(Bytes::from_static);
    if level == 0 {
        let client = factory.plain(&proxy.endpoint(), "kage/test").unwrap();
        let asked = PlainSpec {
            url,
            method: method.clone(),
            headers: Vec::new(),
            body,
            guard: Guard::Target(STRICT),
            timeout: None,
            max_body_bytes: None,
            max_redirects: None,
            hop_rules: None,
        };
        return client.fetch(&asked).await;
    }
    let client = factory
        .ephemeral(&spec("chrome_149", ClaimedOs::Linux), &proxy.endpoint())
        .unwrap();
    let mut asked = FetchSpec::get(url, STRICT);
    asked.method = method.clone();
    asked.body = body;
    client.fetch(&asked).await
}

/// Both ways a site turns a request away, at both levels: a `GET` is made
/// again and read, a `POST` is not, with a body or without.
#[tokio::test(flavor = "multi_thread")]
async fn a_post_that_was_turned_away_is_not_sent_again_by_the_client() {
    let certificates = TestCertificates::for_names(&["once.kage.test".to_owned()]);
    let factory = ClientFactory::in_memory(HttpSettings::default())
        .with_trust_anchor(certificates.ca_pem.clone());
    let requests: [(Method, Option<&'static [u8]>); 3] = [
        (Method::GET, None),
        (Method::POST, Some(b"a=1")),
        (Method::POST, None),
    ];
    for turns in [TurnsAway::Stream, TurnsAway::Connection] {
        for level in [0, 1] {
            for (method, body) in &requests {
                let what = format!("{method} {body:?} at level {level}, {turns:?}");
                let proxy = TestProxy::start().await;
                let site = Site::start(&certificates, turns).await;
                proxy.route("once.kage.test:443", site.address);
                let url = "https://once.kage.test/";
                let answer = sent(&factory, &proxy, level, url, (method, *body)).await;
                let asked = site.asked.load(Ordering::SeqCst);
                if *method == Method::GET {
                    assert_eq!(answer.unwrap().status, 200, "{what}");
                    assert_eq!(asked, 2, "{what}");
                } else {
                    assert!(answer.is_err(), "{what}");
                    assert_eq!(asked, 1, "{what}");
                }
            }
        }
    }
}

/// A site reads the same `POST` as if it could be copied: with its length and
/// in one piece. One without a body says that its length is 0 (F663).
#[tokio::test(flavor = "multi_thread")]
async fn a_post_says_its_length() {
    let proxy = TestProxy::start().await;
    let echo = common::TestEcho::start().await;
    echo.route_through(&proxy);
    let site = MockServer::start().await;
    Mock::given(matchers::any())
        .respond_with(ResponseTemplate::new(200))
        .mount(&site)
        .await;
    proxy.route("site.kage.test:80", *site.address());
    let factory = common::factory(&echo);
    for level in [0, 1] {
        for (body, length) in [
            (Some(&b"a=1&b=2"[..]), "7"),
            (Some(&b""[..]), "0"),
            (None, "0"),
        ] {
            let what = format!("{body:?} at level {level}");
            let form = (&Method::POST, body);
            sent(&factory, &proxy, level, "http://site.kage.test/", form)
                .await
                .unwrap();
            let received = site.received_requests().await.unwrap();
            let last = received.last().unwrap();
            assert_eq!(last.body, body.unwrap_or_default(), "{what}");
            let told = last.headers.get("content-length");
            let told = told.map(|told| told.to_str().unwrap());
            assert_eq!(told, Some(length), "{what}");
            assert!(!last.headers.contains_key("transfer-encoding"), "{what}");

            let over_h2 = common::TestEcho::url("/");
            let answer = sent(&factory, &proxy, level, over_h2.as_str(), form)
                .await
                .unwrap();
            let seen = kage_http::selftest::Observed::parse(&answer.body).unwrap();
            assert!(seen.akamai.is_some(), "{what}");
            assert_eq!(seen.header("content-length"), Some(length), "{what}");
        }
    }
}
