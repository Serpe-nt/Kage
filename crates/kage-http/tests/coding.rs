//! The bodies of both clients of the http path (levels 0 and 1) as a
//! browser takes them from the wire: their content codings undone (F643).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::io::Write;

use async_compression::tokio::write::{BrotliEncoder, ZstdEncoder};
use common::{TestProxy, spec};
use flate2::Compression;
use flate2::write::{DeflateEncoder, GzEncoder, ZlibEncoder};
use http::Method;
use kage_core::domain::ClaimedOs;
use kage_core::ssrf::SsrfPolicy;
use kage_http::{
    ClientFactory, FetchSpec, Fetched, Guard, HttpClient, HttpError, HttpSettings, PlainClient,
    PlainSpec,
};
use tokio::io::AsyncWriteExt;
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
