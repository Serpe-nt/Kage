//! A script's request that needs a preflight, on the wire (spec §9, F32):
//! every case of the capture of Camoufox that the http path can express is
//! asked for again, against servers that answer as the capture's did, and
//! each request is compared with the browser's, byte for byte of its header
//! list (`scripts/capture-browser-preflight.sh`).
//!
//! What a preflight's answer is remembered for, and for how long, is
//! compared in the unit tests of `src/preflight.rs`, on a clock of their
//! own.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::too_many_lines
)]

mod common;

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use bytes::Bytes;
use common::{TestCertificates, TestProxy, spec};
use http::{HeaderName, HeaderValue, Method};
use kage_core::domain::ClaimedOs;
use kage_core::ssrf::SsrfPolicy;
use kage_http::headers::{HeaderError, RequestKind};
use kage_http::{ClientFactory, FetchSpec, HttpClient, HttpError, HttpSettings};
use rustls::ServerConfig;
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio_rustls::TlsAcceptor;
use url::Url;

const SECURE: [&str; 5] = [
    "www.kage.test",
    "api.kage.test",
    "api.other.test",
    "h1.other.test",
    "api.third.test",
];

type Line = (String, String);

#[derive(serde::Deserialize)]
struct Capture {
    /// The headers every request carries alike, by lower-case name.
    usual: BTreeMap<String, String>,
    cases: BTreeMap<String, Recorded>,
}

#[derive(serde::Deserialize)]
struct Recorded {
    case: Case,
    requests: Vec<CapturedRequest>,
}

#[derive(serde::Deserialize, Clone, Default)]
struct Case {
    page: String,
    target: String,
    steps: Vec<Step>,
    preflight: Option<Reply>,
    answer: Option<Reply>,
    onward: Option<String>,
    /// What the page got, by visit and step: a status or an error's name.
    outcomes: Vec<Vec<serde_json::Value>>,
}

#[derive(serde::Deserialize, Clone, Default)]
struct Step {
    #[serde(default)]
    headers: Vec<Line>,
    method: Option<String>,
    body: Option<String>,
    api: Option<String>,
    #[serde(default)]
    at: String,
    /// Milliseconds the page waited before the step.
    #[serde(default)]
    wait: u64,
}

impl Step {
    fn kind(&self) -> RequestKind {
        if self.api.as_deref() == Some("xhr") {
            RequestKind::Xhr
        } else {
            RequestKind::Fetch
        }
    }
}

#[derive(serde::Deserialize, Clone, Default)]
struct Reply {
    status: Option<u16>,
    #[serde(default)]
    headers: BTreeMap<String, Values>,
}

#[derive(serde::Deserialize, Clone)]
#[serde(untagged)]
enum Values {
    One(String),
    Many(Vec<String>),
}

#[derive(serde::Deserialize)]
struct CapturedRequest {
    #[serde(default)]
    host: String,
    #[serde(default)]
    connection: usize,
    #[serde(default)]
    http: String,
    method: String,
    path: String,
    /// `name: value`, or the name alone where the value is the usual one.
    #[serde(default)]
    headers: Vec<String>,
}

fn capture() -> Capture {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../tests/fixtures/http-preflight/firefox-156.json"
    );
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

/// One request as a server saw it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Asked {
    host: String,
    connection: usize,
    http: &'static str,
    method: String,
    path: String,
    headers: Vec<Line>,
}

#[derive(Default)]
struct Site {
    cases: BTreeMap<String, Case>,
    asked: Mutex<Vec<Asked>>,
    connections: AtomicUsize,
}

impl Site {
    /// What the capture's servers answered.
    fn answer(&self, asked: Asked) -> (u16, Vec<Line>) {
        let get = |wanted: &str| {
            asked
                .headers
                .iter()
                .find(|(name, _)| name.eq_ignore_ascii_case(wanted))
                .map(|(_, value)| value.clone())
        };
        let mut parts = asked.path.split(['/', '?']).skip(1);
        let first = parts.next().unwrap_or_default();
        let landed = first == "landing";
        let name = if landed {
            parts.next().unwrap_or_default()
        } else {
            first
        }
        .to_owned();
        let further = parts.next().is_some();
        let Some(case) = self.cases.get(&name) else {
            // The page itself, which leaves a cookie for its whole site.
            let site = asked.host.split_once('.').unwrap().1;
            let cookie = format!("visitor=7; Max-Age=86400; Domain={site}");
            return (200, vec![("set-cookie".to_owned(), cookie)]);
        };
        let method = get("access-control-request-method");
        let preflight = asked.method == "OPTIONS" && method.is_some();
        let mut headers: BTreeMap<String, Vec<String>> = BTreeMap::new();
        let mut set = |name: &str, value: String| headers.insert(name.to_owned(), vec![value]);
        if let Some(origin) = get("origin") {
            set("access-control-allow-origin", origin);
            if preflight {
                set("access-control-allow-methods", method.unwrap_or_default());
                // The capture's say nothing here, which is five seconds: a
                // slow machine must not make the second step ask again.
                set("access-control-max-age", "600".to_owned());
                if let Some(names) = get("access-control-request-headers") {
                    set("access-control-allow-headers", names);
                }
            }
        }
        let mut status = if preflight { 204 } else { 200 };
        let onward = case
            .onward
            .as_ref()
            .filter(|_| !further)
            .map(|onward| Reply {
                status: case.answer.as_ref().and_then(|answer| answer.status),
                headers: BTreeMap::from([(
                    "location".to_owned(),
                    Values::One(format!("{onward}{}/on", asked.path)),
                )]),
            });
        let own = match (preflight, landed) {
            (true, false) => case.preflight.clone(),
            (true, true) => None,
            (false, false) => case.answer.clone(),
            (false, true) => onward,
        };
        if let Some(own) = own {
            status = own.status.unwrap_or(status);
            for (header, values) in own.headers {
                let values = match values {
                    Values::One(value) => {
                        vec![value.replace("$landing", &format!("landing/{name}"))]
                    }
                    Values::Many(values) => values,
                };
                headers.insert(header, values);
            }
        }
        self.asked.lock().unwrap().push(asked);
        let lines = headers
            .into_iter()
            .flat_map(|(name, values)| values.into_iter().map(move |value| (name.clone(), value)))
            .filter(|(_, value)| !value.is_empty())
            .collect();
        (status, lines)
    }

    /// Serves one connection of HTTP/1.1.
    async fn serve_http1<S: AsyncRead + AsyncWrite + Unpin>(&self, mut stream: S) {
        let connection = self.connections.fetch_add(1, Ordering::SeqCst);
        let mut buffer = Vec::new();
        loop {
            let end = loop {
                if let Some(at) = buffer.windows(4).position(|four| four == b"\r\n\r\n") {
                    break at + 4;
                }
                if !matches!(stream.read_buf(&mut buffer).await, Ok(read) if read > 0) {
                    return;
                }
            };
            let head = String::from_utf8(buffer.drain(..end).collect()).unwrap();
            let mut lines = head.trim_end().split("\r\n");
            let mut words = lines.next().unwrap().split(' ');
            let (method, path) = (words.next().unwrap(), words.next().unwrap());
            let headers: Vec<Line> = lines
                .map(|line| line.split_once(':').unwrap())
                .map(|(name, value)| (name.to_owned(), value.trim().to_owned()))
                .collect();
            let get = |wanted: &str| {
                let found = headers
                    .iter()
                    .find(|(name, _)| name.eq_ignore_ascii_case(wanted));
                found.map(|(_, value)| value.clone())
            };
            let length: usize = get("content-length").map_or(0, |text| text.parse().unwrap());
            while buffer.len() < length {
                if !matches!(stream.read_buf(&mut buffer).await, Ok(read) if read > 0) {
                    return;
                }
            }
            buffer.drain(..length);
            let head_only = method == "HEAD";
            // The test proxy asks for one request a connection.
            let last = headers
                .iter()
                .any(|(name, value)| name.eq_ignore_ascii_case("connection") && value == "close");
            let (status, answer) = self.answer(Asked {
                host: get("host").unwrap(),
                connection,
                http: "1.1",
                method: method.to_owned(),
                path: path.to_owned(),
                headers,
            });
            let mut text = format!("HTTP/1.1 {status} Answered\r\n");
            for (name, value) in answer {
                write!(text, "{name}: {value}\r\n").unwrap();
            }
            if last {
                // Said, or the client may send its next request into a
                // connection that is closing.
                text.push_str("connection: close\r\n");
            }
            if text.contains("\r\ntransfer-encoding: chunked\r\n") {
                // A body that never ends: one chunk, and then nothing until
                // the client hangs up.
                text.push_str("\r\n2\r\nok\r\n");
                let _ = stream.write_all(text.as_bytes()).await;
                let _ = stream.flush().await;
                while matches!(stream.read(&mut [0; 64]).await, Ok(read) if read > 0) {}
                return;
            }
            text.push_str(match status {
                204 | 304 => "\r\n",
                _ if head_only => "content-length: 2\r\n\r\n",
                _ => "content-length: 2\r\n\r\nok",
            });
            let sent = stream.write_all(text.as_bytes()).await.is_ok();
            if !sent || stream.flush().await.is_err() || last {
                let _ = stream.shutdown().await;
                return;
            }
        }
    }

    /// Serves one connection of HTTP/2. The header map keeps the order the
    /// fields came in.
    async fn serve_http2<S: AsyncRead + AsyncWrite + Unpin>(self: Arc<Self>, stream: S) {
        let connection = self.connections.fetch_add(1, Ordering::SeqCst);
        let Ok(mut served) = h2::server::handshake(stream).await else {
            return;
        };
        while let Some(Ok((request, mut respond))) = served.accept().await {
            let site = Arc::clone(&self);
            tokio::spawn(async move {
                let (head, mut body) = request.into_parts();
                while let Some(Ok(data)) = body.data().await {
                    let _ = body.flow_control().release_capacity(data.len());
                }
                let headers = head
                    .headers
                    .iter()
                    .map(|(name, value)| (name.to_string(), value.to_str().unwrap().to_owned()))
                    .collect();
                let (status, answer) = site.answer(Asked {
                    host: head.uri.host().unwrap().to_owned(),
                    connection,
                    http: "2.0",
                    method: head.method.to_string(),
                    path: head.uri.path_and_query().unwrap().to_string(),
                    headers,
                });
                let mut response = http::Response::builder().status(status).body(()).unwrap();
                for (name, value) in answer {
                    response.headers_mut().append(
                        HeaderName::try_from(name).unwrap(),
                        HeaderValue::try_from(value).unwrap(),
                    );
                }
                let empty = head.method == Method::HEAD || matches!(status, 204 | 304);
                if let Ok(mut stream) = respond.send_response(response, empty)
                    && !empty
                {
                    let _ = stream.send_data(Bytes::from_static(b"ok"), true);
                }
            });
        }
    }
}

struct World {
    proxy: TestProxy,
    site: Arc<Site>,
    client: HttpClient,
}

fn acceptor(certificates: &TestCertificates, protocol: &[u8]) -> TlsAcceptor {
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
    config.alpn_protocols = vec![protocol.to_vec()];
    TlsAcceptor::from(Arc::new(config))
}

/// Listens on loopback and gives each connection to the site.
async fn listen(site: &Arc<Site>, tls: Option<TlsAcceptor>, http2: bool) -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let site = Arc::clone(site);
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let (site, tls) = (Arc::clone(&site), tls.clone());
            tokio::spawn(async move {
                match tls {
                    None => site.serve_http1(stream).await,
                    Some(tls) => {
                        let Ok(stream) = tls.accept(stream).await else {
                            return;
                        };
                        if http2 {
                            site.serve_http2(stream).await;
                        } else {
                            site.serve_http1(stream).await;
                        }
                    }
                }
            });
        }
    });
    addr
}

impl World {
    async fn start(cases: BTreeMap<String, Case>, profile: &str) -> Self {
        let certificates = TestCertificates::for_names(&SECURE.map(str::to_owned));
        let site = Arc::new(Site {
            cases,
            ..Site::default()
        });
        let h2 = listen(&site, Some(acceptor(&certificates, b"h2")), true).await;
        let h1 = listen(&site, Some(acceptor(&certificates, b"http/1.1")), false).await;
        let plain = listen(&site, None, false).await;
        let proxy = TestProxy::start().await;
        for host in SECURE {
            let to = if host.starts_with("h1.") { h1 } else { h2 };
            proxy.route(&format!("{host}:443"), to);
        }
        for host in ["www.plain.test", "api.other.test"] {
            proxy.route(&format!("{host}:80"), plain);
        }
        let factory = ClientFactory::in_memory(HttpSettings::default())
            .with_trust_anchor(certificates.ca_pem.clone());
        let client = factory
            .ephemeral(&spec(profile, ClaimedOs::Windows), &proxy.endpoint())
            .unwrap();
        Self {
            proxy,
            site,
            client,
        }
    }

    async fn step(&self, name: &str, case: &Case, step: &Step) -> Result<u16, HttpError> {
        let address = format!("{}/{name}{}", case.target, step.at);
        let mut spec = FetchSpec::get(address.parse().unwrap(), SsrfPolicy::default());
        spec.kind = step.kind();
        spec.method = step.method.as_deref().unwrap_or("GET").parse().unwrap();
        spec.body = step.body.clone().map(Bytes::from);
        spec.headers.clone_from(&step.headers);
        spec.headers
            .push(("Referer".to_owned(), format!("{}/page", case.page)));
        self.client.fetch(&spec).await.map(|fetched| fetched.status)
    }

    /// What the servers were asked since the last call.
    ///
    /// The test proxy sends each plain request on by itself, so those are
    /// taken as the client sent them to the proxy.
    fn asked(&self, plain_seen: usize) -> Vec<Asked> {
        let mut asked = std::mem::take(&mut *self.site.asked.lock().unwrap());
        let plain = self.proxy.plain().split_off(plain_seen);
        if !plain.is_empty() {
            assert_eq!(asked.len(), plain.len());
        }
        for (asked, seen) in asked.iter_mut().zip(plain) {
            let url = Url::parse(&seen.target).unwrap();
            assert_eq!(url[url::Position::BeforePath..], asked.path);
            asked.connection = 0;
            asked.headers = seen.headers();
            asked
                .headers
                .retain(|(name, _)| name != "Proxy-Authorization");
        }
        asked
    }
}

/// The case without a caller's own credential, which this path never sends
/// (D50); `None` when that is all a preflight was for.
fn without_credential(recorded: &mut Recorded) -> Option<()> {
    let is_credential = |name: &str| name.eq_ignore_ascii_case("authorization");
    for step in &mut recorded.case.steps {
        let before = step.headers.len();
        step.headers.retain(|(name, _)| !is_credential(name));
        if step.headers.len() < before && step.headers.is_empty() {
            return None;
        }
    }
    for request in &mut recorded.requests {
        request
            .headers
            .retain(|line| !is_credential(line.split(':').next().unwrap()));
        for line in &mut request.headers {
            let name = "access-control-request-headers: ";
            if line.to_ascii_lowercase().starts_with(name) {
                let (head, names) = line.split_at(name.len());
                let kept: Vec<&str> = names.split(',').filter(|one| !is_credential(one)).collect();
                *line = format!("{head}{}", kept.join(","));
            }
        }
    }
    Some(())
}

fn expected(capture: &BTreeMap<String, String>, requests: &[CapturedRequest]) -> Vec<Asked> {
    requests
        .iter()
        .map(|request| Asked {
            host: request.host.clone(),
            connection: request.connection,
            http: if request.http == "1.1" { "1.1" } else { "2.0" },
            method: request.method.clone(),
            path: request.path.clone(),
            headers: request
                .headers
                .iter()
                .map(|line| match line.split_once(": ") {
                    Some((name, value)) => (name.to_owned(), value.to_owned()),
                    None => match line.strip_suffix(':') {
                        Some(name) => (name.to_owned(), String::new()),
                        None => (
                            line.clone(),
                            capture[line.to_ascii_lowercase().as_str()].clone(),
                        ),
                    },
                })
                .collect(),
        })
        .collect()
}

/// Numbers the connections by when they were first used, so that two
/// recordings compare.
fn renumber(asked: &mut [Asked], plain: bool) {
    let mut seen: Vec<usize> = Vec::new();
    for one in asked {
        let at = seen.iter().position(|id| *id == one.connection);
        let at = at.unwrap_or_else(|| {
            seen.push(one.connection);
            seen.len() - 1
        });
        one.connection = if plain { 0 } else { at };
    }
}

fn shown(asked: &[Asked]) -> String {
    let line = |one: &Asked| {
        let headers: Vec<String> = one
            .headers
            .iter()
            .map(|(name, value)| format!("{name}: {value}"))
            .collect();
        format!(
            "    {} #{} {} {}{} | {}",
            one.http,
            one.connection,
            one.method,
            one.host,
            one.path,
            headers.join("; ")
        )
    };
    asked.iter().map(line).collect::<Vec<_>>().join("\n")
}

#[tokio::test(flavor = "multi_thread")]
async fn a_scripts_request_and_its_preflight_go_out_as_the_browsers_were_captured() {
    let mut capture = capture();
    let cases = capture
        .cases
        .iter()
        .map(|(name, recorded)| (name.clone(), recorded.case.clone()))
        .collect();
    let world = World::start(cases, "firefox_156").await;
    for page in ["https://www.kage.test/page", "http://www.plain.test/page"] {
        let page = FetchSpec::get(page.parse().unwrap(), SsrfPolicy::default());
        assert_eq!(world.client.fetch(&page).await.unwrap().status, 200);
    }

    let mut differ = Vec::new();
    let (mut compared, mut credential_only) = (0, 0);
    for (name, recorded) in &mut capture.cases {
        // On a clock of their own in `src/preflight.rs`; of those only one
        // whose request is refused its page after the preflight.
        let answer_refused = name == "age__answer_refused";
        if name.starts_with("limit__") || (name.starts_with("age__") && !answer_refused) {
            continue;
        }
        assert!(recorded.case.steps.iter().all(|step| step.wait == 0));
        let full = recorded.case.clone();
        if without_credential(recorded).is_none() {
            credential_only += 1;
            let refused = world.step(name, &full, &full.steps[0]).await.unwrap_err();
            assert!(
                matches!(&refused, HttpError::Header(HeaderError::Denied { name, .. })
                    if name == "Authorization"),
                "{name}: {refused}"
            );
            assert_eq!(world.asked(world.proxy.plain().len()), []);
            continue;
        }
        compared += 1;
        let case = &recorded.case;
        let plain = case.page.starts_with("http://");
        let before = world.proxy.plain().len();
        let mut outcomes = Vec::new();
        for step in &case.steps {
            outcomes.push(match world.step(name, case, step).await {
                Ok(status) => serde_json::json!(status),
                Err(HttpError::CorsRefused { .. } | HttpError::MixedContent { .. }) => {
                    serde_json::json!("refused")
                }
                Err(other) => panic!("{name}: {other}"),
            });
        }
        let mut asked = world.asked(before);
        let mut wanted = expected(&capture.usual, &recorded.requests);
        renumber(&mut asked, plain);
        renumber(&mut wanted, plain);
        if asked != wanted {
            differ.push(format!(
                "{name}\n  sent\n{}\n  captured\n{}",
                shown(&asked),
                shown(&wanted)
            ));
        }
        // The page got an error where the fetch ends in one, but for an
        // answer the browser keeps from the page: Kage's caller gets it.
        let told: Vec<serde_json::Value> = case.outcomes[0]
            .iter()
            .map(|outcome| match outcome {
                serde_json::Value::String(_) if answer_refused => serde_json::json!(200),
                serde_json::Value::String(_) => serde_json::json!("refused"),
                status => status.clone(),
            })
            .collect();
        if outcomes != told {
            differ.push(format!("{name}: ended {outcomes:?}, not {told:?}"));
        }
    }
    assert!(
        differ.is_empty(),
        "{} differences\n{}",
        differ.len(),
        differ.join("\n")
    );
    // What the capture holds, so that a case cannot drop out unseen.
    assert_eq!((compared, credential_only), (1725, 6));
    // One of the sites sets a cookie with the answer to its preflight. It
    // is asked without credentials, so none is kept, as after any request
    // of a script to another origin.
    assert!(capture.cases.contains_key("answer__with_cookie"));
    let jar = world.client.jar().snapshot(jiff::Timestamp::now());
    let kept: BTreeSet<&str> = jar.iter().map(|cookie| cookie.name.as_str()).collect();
    assert_eq!(kept, BTreeSet::from(["visitor"]));
}

fn scripted(target: &str, page: &str, headers: &[(&str, &str)]) -> FetchSpec {
    let mut spec = FetchSpec::get(target.parse().unwrap(), SsrfPolicy::default());
    spec.kind = RequestKind::Fetch;
    spec.headers = headers
        .iter()
        .chain(&[("Referer", page)])
        .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
        .collect();
    spec
}

/// Chrome's preflight, which no capture settles, stays refused, with nothing
/// sent.
#[tokio::test(flavor = "multi_thread")]
async fn a_preflight_that_cannot_be_sent_as_the_browser_does_is_refused() {
    let page = "https://www.kage.test/page";
    let world = World::start(BTreeMap::new(), "chrome_149").await;
    let mut spec = scripted(
        "https://api.other.test/",
        page,
        &[("Content-Type", "application/json")],
    );
    spec.method = Method::POST;
    spec.body = Some(Bytes::from_static(b"{}"));
    let refused = world.client.fetch(&spec).await.unwrap_err();
    assert!(
        matches!(&refused, HttpError::PreflightRequired { method, .. } if method == "POST"),
        "{refused}"
    );
    assert!(refused.is_invalid_request());
    assert!(world.proxy.seen().is_empty());
}

/// The time a preflight takes is part of the fetch's, and its connection's
/// cost of the fetch's timing; it is no hop.
#[tokio::test(flavor = "multi_thread")]
async fn a_preflight_is_no_hop_but_its_connection_is_accounted_for() {
    let case = Case {
        target: "https://api.other.test".to_owned(),
        ..Case::default()
    };
    let world = World::start(BTreeMap::from([("asked".to_owned(), case)]), "firefox_156").await;
    let spec = scripted(
        "https://api.other.test/asked",
        "https://www.kage.test/page",
        &[("X-Requested-With", "XMLHttpRequest")],
    );
    let fetched = world.client.fetch(&spec).await.unwrap();
    assert_eq!(fetched.hops.len(), 1);
    assert!(
        fetched.hops[0].setup.tls.is_none(),
        "{:?}",
        fetched.hops[0].setup
    );
    assert!(fetched.timing.tls_ms.is_some());
    let methods: Vec<String> = world
        .asked(0)
        .into_iter()
        .map(|asked| asked.method)
        .collect();
    assert_eq!(methods, ["OPTIONS", "GET"]);
}

/// F567, http 080: Firefox sends the request once it has the headers of the
/// preflight's answer, and follows a redirect once it has the redirect's. A
/// body that never ends took all the time the fetch had, and the request was
/// never sent.
#[tokio::test(flavor = "multi_thread")]
async fn an_answer_whose_body_never_ends_does_not_hold_up_the_next_request() {
    let endless = |status: u16, more: &[(&str, &str)]| Reply {
        status: Some(status),
        headers: more
            .iter()
            .chain(&[("transfer-encoding", "chunked")])
            .map(|(name, value)| ((*name).to_owned(), Values::One((*value).to_owned())))
            .collect(),
    };
    let asked = Case {
        preflight: Some(endless(200, &[])),
        ..Case::default()
    };
    let moved = Case {
        answer: Some(endless(302, &[("location", "/$landing")])),
        ..Case::default()
    };
    let cases = BTreeMap::from([("asked".to_owned(), asked), ("moved".to_owned(), moved)]);
    let world = World::start(cases, "firefox_156").await;
    let script = scripted(
        "https://h1.other.test/asked",
        "https://www.kage.test/page",
        &[("X-Requested-With", "XMLHttpRequest")],
    );
    let page = FetchSpec::get(
        "https://h1.other.test/moved".parse().unwrap(),
        SsrfPolicy::default(),
    );
    for (mut spec, methods) in [(script, ["OPTIONS", "GET"]), (page, ["GET", "GET"])] {
        // Far more than it takes, and less than the test's patience.
        spec.timeout = Some(std::time::Duration::from_secs(20));
        let fetched = world.client.fetch(&spec).await.unwrap();
        assert_eq!((fetched.status, fetched.body.as_ref()), (200, &b"ok"[..]));
        let asked = world.asked(0);
        let seen: Vec<&str> = asked.iter().map(|one| one.method.as_str()).collect();
        assert_eq!(seen, methods, "{}", shown(&asked));
        assert_ne!(asked[0].connection, asked[1].connection);
    }
}

/// D50 goes before the browser here: a header that could be a caller's
/// credential stays with the origin it was given for, where Firefox would
/// take it along, and the preflight of the next origin does not name it.
#[tokio::test(flavor = "multi_thread")]
async fn an_unknown_header_stops_at_another_origin_and_so_does_its_name() {
    let case = Case {
        answer: Some(Reply {
            status: Some(302),
            headers: BTreeMap::from([(
                "location".to_owned(),
                Values::One("https://api.third.test/$landing".to_owned()),
            )]),
        }),
        ..Case::default()
    };
    let world = World::start(BTreeMap::from([("moved".to_owned(), case)]), "firefox_156").await;
    let spec = scripted(
        "https://api.other.test/moved",
        "https://www.kage.test/page",
        &[("X-Api-Key", "k"), ("X-Requested-With", "XMLHttpRequest")],
    );
    assert_eq!(world.client.fetch(&spec).await.unwrap().status, 200);

    let asked = world.asked(0);
    let names = |at: usize| {
        let found = asked[at]
            .headers
            .iter()
            .find(|(name, _)| name == "access-control-request-headers");
        found.map(|(_, names)| names.as_str())
    };
    assert_eq!(asked.len(), 4, "{}", shown(&asked));
    assert_eq!(names(0), Some("x-api-key,x-requested-with"));
    assert_eq!(names(2), Some("x-requested-with"));
    let has_key = |one: &Asked| one.headers.iter().any(|(name, _)| name == "x-api-key");
    assert!(has_key(&asked[1]) && !has_key(&asked[3]));
}
