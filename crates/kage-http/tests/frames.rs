//! The HTTP/2 frames a client writes, as bytes (ADR 0022). http2 is built with
//! a patch of Kage's, and Chrome's profile must not show it: its frames are
//! compared with those recorded from the published http2
//! (`tests/fixtures/http2-frames/`). After a deliberate change of the profile
//! they are recorded with `KAGE_RECORD_FINGERPRINTS=1`, as the fingerprints
//! are.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::fmt::Write as _;
use std::path::Path;
use std::sync::{Arc, Mutex};

use common::{ECHO_HOST, TestCertificates, TestEcho, TestProxy, spec};
use kage_core::domain::ClaimedOs;
use kage_http::{ClientFactory, FetchSpec, HttpSettings, RequestKind};
use rustls::ServerConfig;
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio_rustls::TlsAcceptor;

const DATA: u8 = 0;
const HEADERS: u8 = 1;
const SETTINGS: u8 = 4;
const WINDOW_UPDATE: u8 = 8;
const ACK: u8 = 1;
const END_STREAM: u8 = 1;
const END_HEADERS: u8 = 4;
const PRIORITY: u8 = 0x20;

/// Whole frames, in the order they came.
type Frames = Arc<Mutex<Vec<Vec<u8>>>>;

/// The header block of a `200` with these headers.
fn ok(headers: &[(&str, &str)]) -> Vec<u8> {
    // `:status: 200`, of the static table.
    let mut block = vec![0x88];
    for (name, value) in headers {
        block.push(0);
        for text in [name, value] {
            block.push(u8::try_from(text.len()).unwrap());
            block.extend(text.as_bytes());
        }
    }
    block
}

fn frame(kind: u8, flags: u8, stream: &[u8], payload: &[u8]) -> Vec<u8> {
    let [high, low] = u16::try_from(payload.len()).unwrap().to_be_bytes();
    [&[0, high, low, kind, flags], stream, payload].concat()
}

/// Answers the first request on a connection with `page`, if there is one, and
/// every other with nothing but leave for a script to read it. Keeps the frames
/// the client opens the connection with and those of its requests.
async fn serve(stream: TcpStream, tls: TlsAcceptor, frames: Frames, mut page: Option<&str>) {
    let mut stream = tls.accept(stream).await.unwrap();
    let mut preface = [0; 24];
    stream.read_exact(&mut preface).await.unwrap();
    let settings = frame(SETTINGS, 0, &[0; 4], &[]);
    stream.write_all(&settings).await.unwrap();
    stream.flush().await.unwrap();
    loop {
        let mut head = [0; 9];
        if stream.read_exact(&mut head).await.is_err() {
            return;
        }
        let [a, b, c, kind, flags, ..] = head;
        let mut payload = vec![0; u32::from_be_bytes([0, a, b, c]).try_into().unwrap()];
        stream.read_exact(&mut payload).await.unwrap();
        // The acknowledgement of the settings comes when it comes.
        if (kind == SETTINGS && flags == ACK) || ![HEADERS, SETTINGS, WINDOW_UPDATE].contains(&kind)
        {
            continue;
        }
        frames.lock().unwrap().push([&head[..], &payload].concat());
        let reply = match kind {
            SETTINGS => frame(SETTINGS, ACK, &[0; 4], &[]),
            HEADERS => {
                assert_ne!(flags & END_HEADERS, 0, "the header block goes on");
                let stream = &head[5..];
                if let Some(page) = page.take() {
                    let headers = ok(&[("content-type", "text/html")]);
                    [
                        frame(HEADERS, END_HEADERS, stream, &headers),
                        frame(DATA, END_STREAM, stream, page.as_bytes()),
                    ]
                    .concat()
                } else {
                    let headers = ok(&[
                        ("access-control-allow-origin", "*"),
                        ("access-control-allow-headers", "x-asks"),
                    ]);
                    frame(HEADERS, END_HEADERS | END_STREAM, stream, &headers)
                }
            }
            _ => continue,
        };
        stream.write_all(&reply).await.unwrap();
        stream.flush().await.unwrap();
    }
}

struct World {
    proxy: TestProxy,
    factory: ClientFactory,
    frames: Frames,
}

impl World {
    async fn start(page: Option<&'static str>) -> Self {
        let certificates = TestCertificates::generate();
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let mut config = ServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(
                vec![CertificateDer::from_pem_slice(certificates.cert_pem.as_bytes()).unwrap()],
                PrivateKeyDer::from_pem_slice(certificates.key_pem.as_bytes()).unwrap(),
            )
            .unwrap();
        config.alpn_protocols = vec![b"h2".to_vec()];
        let tls = TlsAcceptor::from(Arc::new(config));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let proxy = TestProxy::start().await;
        proxy.route(&format!("{ECHO_HOST}:443"), listener.local_addr().unwrap());
        let frames = Frames::default();
        let kept = Arc::clone(&frames);
        tokio::spawn(async move {
            loop {
                let (stream, _) = listener.accept().await.unwrap();
                tokio::spawn(serve(stream, tls.clone(), Arc::clone(&kept), page));
            }
        });
        Self {
            proxy,
            factory: ClientFactory::in_memory(HttpSettings::default())
                .with_trust_anchor(certificates.ca_pem),
            frames,
        }
    }

    /// The frames of these fetches of one new client.
    async fn frames_of(&self, profile: &str, os: ClaimedOs, fetches: &[FetchSpec]) -> Vec<Vec<u8>> {
        let client = self
            .factory
            .ephemeral(&spec(profile, os), &self.proxy.endpoint())
            .unwrap();
        for fetch in fetches {
            assert_eq!(client.fetch(fetch).await.unwrap().status, 200);
        }
        std::mem::take(&mut *self.frames.lock().unwrap())
    }
}

/// The weight of each request among `frames` of `firefox_156`, as sent: one
/// less than it means.
fn weights(frames: &[Vec<u8>]) -> Vec<u8> {
    let requests = frames.iter().filter(|frame| frame[3] == HEADERS);
    requests
        .map(|request| {
            assert_ne!(request[4] & PRIORITY, 0);
            assert_eq!(request[9..13], [0; 4], "on no stream, not exclusive");
            request[13]
        })
        .collect()
}

/// A navigation, or a `fetch()` of the page `from`.
fn fetch(from: Option<&str>) -> FetchSpec {
    let mut fetch = FetchSpec::operator_get(TestEcho::url("/"));
    if let Some(page) = from {
        fetch.kind = RequestKind::Fetch;
        fetch.headers.push(("Referer".to_owned(), page.to_owned()));
    }
    fetch
}

#[tokio::test(flavor = "multi_thread")]
async fn chromes_frames_are_those_of_the_published_http2() {
    let world = World::start(None).await;
    let page = TestEcho::url("/page").to_string();
    let mut sent = String::new();
    for os in [ClaimedOs::Windows, ClaimedOs::Macos, ClaimedOs::Linux] {
        writeln!(sent, "{os}").unwrap();
        let fetches = [fetch(None), fetch(Some(&page)), fetch(None)];
        for frame in world.frames_of("chrome_149", os, &fetches).await {
            for byte in frame {
                write!(sent, "{byte:02x}").unwrap();
            }
            sent.push('\n');
        }
    }
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures/http2-frames/chrome_149.txt");
    if std::env::var("KAGE_RECORD_FINGERPRINTS").is_ok_and(|value| value == "1") {
        std::fs::write(&path, &sent).unwrap();
    }
    assert_eq!(sent, std::fs::read_to_string(&path).unwrap());
}

/// The preflight of a script's request to another origin, and the request.
#[tokio::test(flavor = "multi_thread")]
async fn a_preflight_has_the_weight_of_its_request() {
    let world = World::start(None).await;
    let mut asks = fetch(Some("https://www.page.test/"));
    asks.headers.push(("X-Asks".to_owned(), "1".to_owned()));
    let frames = world
        .frames_of("firefox_156", ClaimedOs::Windows, &[asks])
        .await;
    assert_eq!(weights(&frames), [21, 21]);
}

/// What the markup says of an asset arrives in its frame.
#[tokio::test(flavor = "multi_thread")]
async fn an_asset_has_the_weight_its_markup_gives_it() {
    let world = World::start(Some(
        "<head><link rel=preload as=style href=/preload.css>\
         <link rel=stylesheet href=/style.css>\
         <script fetchpriority=high src=/high.js></script>\
         <script fetchpriority=low src=/low.js></script></head>",
    ))
    .await;
    let mut page = fetch(None);
    page.fetch_subresources = Some(true);
    let frames = world
        .frames_of("firefox_156", ClaimedOs::Windows, &[page])
        .await;
    let mut weights = weights(&frames);
    assert_eq!(weights.remove(0), 41, "the page");
    weights.sort_unstable();
    // The low script, the stylesheet and the icon, the high script, the preload.
    assert_eq!(weights, [11, 21, 21, 31, 41]);
}
