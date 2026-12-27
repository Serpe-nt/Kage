//! The forwarder on real sockets (follow-up F10): a persona's client
//! reaches its own proxy and no other, the provider's credentials are
//! added on the way, every byte is counted, and what must not be relayed
//! is not. Since 2.0 (spec §25) also a plain client's exit, and the route
//! with no upstream, which resolves and checks its targets itself.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::too_many_lines)]

mod common;

use std::collections::{HashMap, HashSet};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use common::proxy::{PROXY_PASS, PROXY_USER, TestProxy, basic};
use common::{config, id, persona};
use kage_core::domain::{Exit, IDLE_DOMAIN, ProxyEndpoint, ProxyScheme};
use kage_core::ids::{PersonaId, ProxyId};
use kage_http::HopResolver;
use kage_persona::{Egress, Via};
use kage_scheduler::forwarder::{DRAIN_WITHIN, RouteRefusal};
use kage_scheduler::{Caller, Forwarder, ForwarderSettings, PlainRoute, Routes, Tokens, Upstream};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::oneshot;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

const KEY: [u8; 32] = [7; 32];

/// Which proxy each persona's traffic leaves through, and each plain
/// client's.
#[derive(Debug, Default)]
struct Table {
    routes: Mutex<HashMap<PersonaId, Result<Upstream, RouteRefusal>>>,
    plain: Mutex<Vec<(PlainRoute, Result<Upstream, RouteRefusal>)>>,
}

impl Table {
    fn set(&self, persona: PersonaId, route: Result<ProxyEndpoint, RouteRefusal>) {
        self.routes
            .lock()
            .unwrap()
            .insert(persona, route.map(Upstream::Proxy));
    }

    /// The persona leaves from the host's own connection.
    fn set_direct(&self, persona: PersonaId) {
        self.routes
            .lock()
            .unwrap()
            .insert(persona, Ok(Upstream::Direct));
    }

    fn set_plain(&self, route: PlainRoute, upstream: Result<Upstream, RouteRefusal>) {
        self.plain.lock().unwrap().push((route, upstream));
    }
}

#[async_trait]
impl Routes for Table {
    async fn upstream(&self, persona: PersonaId) -> Result<Upstream, RouteRefusal> {
        self.routes
            .lock()
            .unwrap()
            .get(&persona)
            .cloned()
            .unwrap_or(Err(RouteRefusal::UnknownPersona))
    }

    async fn plain(&self, route: PlainRoute) -> Result<Upstream, RouteRefusal> {
        self.plain
            .lock()
            .unwrap()
            .iter()
            .find(|(known, _)| *known == route)
            .map_or(Err(RouteRefusal::NotConfigured), |(_, upstream)| {
                upstream.clone()
            })
    }
}

/// Names the forwarder resolves for a route with no upstream, from a
/// table: `shop.kage.test` and `other.kage.test` are this machine, one
/// name is the cloud's metadata address, and one has a public and a
/// private address.
#[derive(Debug)]
struct Names(HashMap<&'static str, Vec<IpAddr>>);

impl Default for Names {
    fn default() -> Self {
        let loopback = IpAddr::V4(Ipv4Addr::LOCALHOST);
        Self(HashMap::from([
            ("shop.kage.test", vec![loopback]),
            ("other.kage.test", vec![loopback]),
            (
                "metadata.kage.test",
                vec![IpAddr::V4(Ipv4Addr::new(169, 254, 169, 254))],
            ),
            (
                "mixed.kage.test",
                vec![
                    IpAddr::V4(Ipv4Addr::new(93, 184, 216, 34)),
                    IpAddr::V4(Ipv4Addr::new(10, 0, 0, 7)),
                ],
            ),
        ]))
    }
}

#[async_trait]
impl HopResolver for Names {
    async fn resolve(&self, host: &str) -> Result<Vec<IpAddr>, String> {
        self.0
            .get(host)
            .cloned()
            .ok_or_else(|| format!("{host} is unknown"))
    }
}

/// A forwarder on a free loopback port, in front of one provider proxy
/// that persona 0 leaves through.
struct Rig {
    forwarder: Arc<Forwarder>,
    table: Arc<Table>,
    provider: TestProxy,
    tokens: Tokens,
    stop: Option<oneshot::Sender<()>>,
    serving: Option<tokio::task::JoinHandle<()>>,
}

fn settings() -> ForwarderSettings {
    ForwarderSettings {
        advertised: ("kage".to_owned(), 0),
        connect_timeout: Duration::from_secs(2),
        idle_timeout: Duration::from_secs(5),
        max_connections: 64,
        operator_hosts: HashSet::new(),
        private_names: HashSet::new(),
        resolver: Arc::new(Names::default()),
        resolve_names: false,
    }
}

impl Rig {
    async fn start(settings: ForwarderSettings) -> Self {
        let provider = TestProxy::start().await;
        let table = Arc::new(Table::default());
        table.set(id(0), Ok(provider.endpoint()));
        let routes: Arc<dyn Routes> = table.clone();
        let (forwarder, listener) = Forwarder::bind(
            "127.0.0.1:0".parse().unwrap(),
            settings,
            Tokens::new(&KEY),
            routes,
        )
        .await
        .unwrap();
        let (stop, stopped) = oneshot::channel::<()>();
        let serving = tokio::spawn(Arc::clone(&forwarder).serve(listener, async move {
            let _ = stopped.await;
        }));
        Self {
            forwarder,
            table,
            provider,
            tokens: Tokens::new(&KEY),
            stop: Some(stop),
            serving: Some(serving),
        }
    }

    /// The `Proxy-Authorization` of a persona's clients, as this
    /// forwarder hands it out (F241: it relays no persona it did not).
    fn credential(&self, persona: PersonaId) -> String {
        let handed = self
            .forwarder
            .egress()
            .endpoint_for(persona, ProxyId::new(), Via::Http);
        basic(handed.username.expose(), handed.password.expose())
    }

    /// The `Proxy-Authorization` of a plain client of `route`.
    fn plain_credential(&self, route: PlainRoute) -> String {
        basic(&route.username(), &self.tokens.plain_token(route))
    }

    /// A client that asked for a tunnel with `credential`, and the head
    /// of the answer.
    async fn tunnel_with(&self, credential: &str, authority: &str) -> (Client, String) {
        let mut client = self.client().await;
        client
            .send(&format!(
                "CONNECT {authority} HTTP/1.1\r\nHost: {authority}\r\nProxy-Authorization: {credential}\r\n\r\n"
            ))
            .await;
        let head = client.head().await;
        (client, head)
    }

    async fn client(&self) -> Client {
        Client::connect(self.forwarder.local_addr()).await
    }

    /// A client that asked for a tunnel to `authority` as `persona`, and
    /// the head of the answer.
    async fn tunnel(&self, persona: PersonaId, authority: &str) -> (Client, String) {
        let mut client = self.client().await;
        client
            .send(&format!(
                "CONNECT {authority} HTTP/1.1\r\nHost: {authority}\r\nProxy-Authorization: {}\r\n\r\n",
                self.credential(persona)
            ))
            .await;
        let head = client.head().await;
        (client, head)
    }

    async fn stop(&mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        if let Some(serving) = self.serving.take() {
            serving.await.unwrap();
        }
    }
}

/// A client on a raw socket: what it reads is exactly what was sent to it.
struct Client {
    stream: TcpStream,
    sent: usize,
    received: Vec<u8>,
    /// Bytes of `received` already handed out.
    taken: usize,
}

impl Client {
    async fn connect(to: SocketAddr) -> Self {
        Self {
            stream: TcpStream::connect(to).await.unwrap(),
            sent: 0,
            received: Vec::new(),
            taken: 0,
        }
    }

    async fn send(&mut self, text: &str) {
        self.stream.write_all(text.as_bytes()).await.unwrap();
        self.sent += text.len();
    }

    /// Reads more; `false` at the end of the connection or after three
    /// seconds of nothing.
    async fn more(&mut self) -> bool {
        let mut chunk = [0_u8; 8192];
        let read = tokio::time::timeout(Duration::from_secs(3), self.stream.read(&mut chunk)).await;
        match read {
            Ok(Ok(read)) if read > 0 => {
                self.received.extend_from_slice(&chunk[..read]);
                true
            }
            _ => false,
        }
    }

    /// The next response head, with the empty line that ends it; what was
    /// received when the connection ended first.
    async fn head(&mut self) -> String {
        loop {
            let unread = &self.received[self.taken..];
            if let Some(end) = unread.windows(4).position(|window| window == b"\r\n\r\n") {
                let head = String::from_utf8_lossy(&unread[..end + 4]).into_owned();
                self.taken += end + 4;
                return head;
            }
            if !self.more().await {
                let rest = String::from_utf8_lossy(&self.received[self.taken..]).into_owned();
                self.taken = self.received.len();
                return rest;
            }
        }
    }

    /// Everything up to and including `needle`.
    async fn until(&mut self, needle: &str) -> String {
        loop {
            let unread = &self.received[self.taken..];
            if let Some(at) = unread
                .windows(needle.len())
                .position(|window| window == needle.as_bytes())
            {
                let text = String::from_utf8_lossy(&unread[..at + needle.len()]).into_owned();
                self.taken += at + needle.len();
                return text;
            }
            let more = self.more().await;
            assert!(
                more,
                "the connection ended before {needle:?}: {:?}",
                String::from_utf8_lossy(&self.received[self.taken..])
            );
        }
    }

    /// Everything until the connection ends.
    async fn rest(&mut self) -> String {
        while self.more().await {}
        let rest = String::from_utf8_lossy(&self.received[self.taken..]).into_owned();
        self.taken = self.received.len();
        rest
    }
}

async fn shop() -> MockServer {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/page"))
        .respond_with(ResponseTemplate::new(200).set_body_string("hello from the shop"))
        .mount(&server)
        .await;
    server
}

#[tokio::test]
async fn a_tunnel_goes_through_the_personas_own_proxy_and_every_byte_is_counted() {
    let mut rig = Rig::start(settings()).await;
    let shop = shop().await;
    rig.provider.route("shop.kage.test:443", *shop.address());
    let fetching = rig.forwarder.meter().label(id(0), "shop.kage.test");

    let (mut client, head) = rig.tunnel(id(0), "shop.kage.test:443").await;

    assert_eq!(head, "HTTP/1.1 200 Connection established\r\n\r\n");
    client
        .send("GET /page HTTP/1.1\r\nHost: shop.kage.test\r\nConnection: close\r\n\r\n")
        .await;
    let answer = client.rest().await;
    assert!(answer.starts_with("HTTP/1.1 200 OK"), "{answer}");
    assert!(answer.ends_with("hello from the shop"), "{answer}");

    // The provider saw its own credentials, never the persona's token.
    let tunnels = rig.provider.tunnels();
    assert_eq!(tunnels.len(), 1);
    assert_eq!(tunnels[0].target, "shop.kage.test:443");
    assert_eq!(
        tunnels[0].header("proxy-authorization"),
        Some(basic(PROXY_USER, PROXY_PASS))
    );
    assert!(!tunnels[0].head.contains(&rig.tokens.token(id(0))));
    assert_eq!(rig.provider.refused(), 0);

    // What the forwarder counted is what the provider would bill: every
    // byte it received from Kage and every byte it sent back.
    drop(fetching);
    tokio::time::sleep(Duration::from_millis(100)).await;
    let counted = rig.forwarder.meter().drain();
    assert_eq!(counted.len(), 1, "{counted:?}");
    assert_eq!(counted[0].persona, Some(id(0)));
    assert_eq!(counted[0].egress, Exit::Pool);
    assert_eq!(counted[0].domain, "shop.kage.test");
    assert_eq!(
        (counted[0].bytes_up, counted[0].bytes_down),
        rig.provider.bytes()
    );
    assert_eq!(counted[0].bytes_down, client.received.len() as u64);
    assert!(counted[0].bytes_up > 100 && counted[0].bytes_down > 100);
    assert_eq!(rig.forwarder.counts(), (1, 0));
    assert_eq!(
        rig.forwarder.meter().totals(),
        (counted[0].bytes_up, counted[0].bytes_down)
    );
    rig.stop().await;
}

#[tokio::test]
async fn bytes_outside_a_fetch_count_as_idle() {
    let mut rig = Rig::start(settings()).await;
    let shop = shop().await;
    rig.provider.route("shop.kage.test:443", *shop.address());

    // A browser's own background traffic: nobody is fetching anything.
    let (mut client, _) = rig.tunnel(id(0), "shop.kage.test:443").await;
    client
        .send("GET /page HTTP/1.1\r\nHost: shop.kage.test\r\nConnection: close\r\n\r\n")
        .await;
    client.rest().await;
    tokio::time::sleep(Duration::from_millis(100)).await;

    let counted = rig.forwarder.meter().drain();
    assert_eq!(counted.len(), 1, "{counted:?}");
    assert_eq!(counted[0].domain, IDLE_DOMAIN);
    assert_eq!(
        (counted[0].bytes_up, counted[0].bytes_down),
        rig.provider.bytes()
    );
    rig.stop().await;
}

#[tokio::test]
async fn a_client_without_a_personas_credential_is_asked_for_one() {
    let mut rig = Rig::start(settings()).await;
    let other = rig.tokens.token(id(1));
    let attempts = [
        String::new(),
        format!("Proxy-Authorization: {}\r\n", basic(PROXY_USER, PROXY_PASS)),
        // Another persona's token under this persona's name.
        format!(
            "Proxy-Authorization: {}\r\n",
            basic(&id(0).to_string(), &other)
        ),
        format!("Proxy-Authorization: {}\r\n", basic(&id(0).to_string(), "")),
        format!("Proxy-Authorization: Bearer {other}\r\n"),
        "Proxy-Authorization: Basic !!!not-base64!!!\r\n".to_owned(),
    ];

    for credential in &attempts {
        let mut client = rig.client().await;
        client
            .send(&format!(
                "CONNECT shop.kage.test:443 HTTP/1.1\r\nHost: shop.kage.test:443\r\n{credential}\r\n"
            ))
            .await;

        let answer = client.rest().await;

        assert!(
            answer.starts_with("HTTP/1.1 407 Proxy Authentication Required\r\n"),
            "{credential:?}: {answer}"
        );
        assert!(answer.contains("Proxy-Authenticate: Basic realm=\"proxy\"\r\n"));
    }
    // Nothing reached the provider and nothing was counted.
    assert_eq!(rig.provider.seen().len(), 0);
    assert_eq!(rig.provider.refused(), 0);
    assert_eq!(rig.forwarder.meter().totals(), (0, 0));
    assert_eq!(rig.forwarder.counts(), (0, attempts.len() as u64));
    rig.stop().await;
}

/// F241 (QA round four, lock-05; review of #114): a server killed while a
/// page was read left the page's browser open in its sidecar, under a
/// credential as good after the restart (it is made from the master key);
/// the new server's forwarder relayed its navigation, and the site was
/// asked for a page of a cancelled job. A forwarder relays a persona's
/// browser only once this process owns its context: what another process
/// left open is refused like a route, and noted nowhere an attempt of this
/// one reads. A persona's http client has a token of its own, relayed
/// always (it lives in this process only), and handing it out admits no
/// browser.
#[tokio::test]
async fn a_browser_whose_context_this_process_does_not_own_is_not_relayed() {
    let mut rig = Rig::start(settings()).await;
    let shop = shop().await;
    rig.provider.route("shop.kage.test:443", *shop.address());
    let meter = Arc::clone(rig.forwarder.meter());
    let began = tokio::time::Instant::now();
    // What a killed process handed its persona's browser: the same as this
    // process hands it, since the token is made from the key.
    let egress = rig.forwarder.egress();
    let handed = egress.endpoint_for(id(0), ProxyId::new(), Via::Browser);
    let left_open = basic(handed.username.expose(), handed.password.expose());
    assert_eq!(
        left_open,
        basic(&id(0).to_string(), &rig.tokens.token(id(0)))
    );
    assert!(!egress.owns_browser(id(0)));

    // A tunnel gets the bare `403` of a refused route, and a plain request
    // no answer at all.
    let (mut client, head) = rig.tunnel_with(&left_open, "shop.kage.test:443").await;
    assert_eq!(head, "HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\n\r\n");
    assert_eq!(client.rest().await, "");
    let mut client = rig.client().await;
    client
        .send(&format!(
            "GET http://shop.kage.test/page HTTP/1.1\r\nHost: shop.kage.test\r\n\
             Proxy-Authorization: {left_open}\r\n\r\n"
        ))
        .await;
    assert_eq!(client.rest().await, "");

    // The persona's http client is handed a credential of its own, and is
    // relayed; the browser is not, for all that.
    let http = rig.credential(id(0));
    assert_ne!(http, left_open);
    let (_client, head) = rig.tunnel_with(&http, "shop.kage.test:443").await;
    assert_eq!(head, "HTTP/1.1 200 Connection established\r\n\r\n");
    let (_client, head) = rig.tunnel_with(&left_open, "shop.kage.test:443").await;
    assert!(head.starts_with("HTTP/1.1 403 "), "{head}");
    // Nothing of the browser reached the provider, and nothing was noted
    // for an attempt: no attempt of this process is the browser's.
    assert_eq!(rig.provider.tunnels().len(), 1);
    assert_eq!(rig.forwarder.counts(), (1, 3));
    let caller = Caller::Persona(id(0));
    for target in [("shop.kage.test", 443), ("shop.kage.test", 80)] {
        assert!(!meter.unrelayed_since(caller, [target], began));
        assert!(!meter.unreached_since(caller, [target], began));
        assert!(!meter.credential_refused_since(caller, [target], began));
        assert_eq!(meter.refused_since(caller, [target], began), None);
    }

    // Once this process owns the context (it opened it, or found it
    // running nothing), the browser is relayed under the same credential.
    egress.own_browser(id(0));
    assert!(egress.owns_browser(id(0)));
    let (_client, head) = rig.tunnel_with(&left_open, "shop.kage.test:443").await;
    assert_eq!(head, "HTTP/1.1 200 Connection established\r\n\r\n");
    // Owning one persona's context owns no other's.
    rig.table.set(id(1), Ok(rig.provider.endpoint()));
    let other = basic(&id(1).to_string(), &rig.tokens.token(id(1)));
    let (_client, head) = rig.tunnel_with(&other, "shop.kage.test:443").await;
    assert!(head.starts_with("HTTP/1.1 403 "), "{head}");
    assert_eq!(rig.provider.tunnels().len(), 2);
    rig.stop().await;
}

#[tokio::test]
async fn what_the_guard_refuses_is_not_relayed() {
    let mut rig = Rig::start(settings()).await;
    let mark = rig.forwarder.denials().mark();
    let denied = [
        "localhost:8080",
        "127.0.0.1:9222",
        "10.0.0.5:443",
        "192.168.1.1:80",
        "169.254.169.254:80",
        "[::1]:8080",
        // The names of the compose network.
        "sidecar-chromium:8080",
        "postgres:5432",
        "kage.internal:443",
        "printer.local:631",
        "shop.kage.test:0",
        // The ports the browsers refuse (G3).
        "shop.kage.test:25",
        "shop.kage.test:6667",
    ];

    for authority in denied {
        let (mut client, head) = rig.tunnel(id(0), authority).await;

        // A bare refusal: to a browser, a connection that failed.
        assert_eq!(
            head, "HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\n\r\n",
            "{authority}"
        );
        assert_eq!(client.rest().await, "", "{authority}");
    }
    // A plain request for such a target gets no answer at all: no page
    // ever reads a response the forwarder wrote.
    for url in [
        "http://localhost:8080/",
        "http://127.0.0.1/admin",
        "http://sidecar-firefox:8080/v1/contexts",
        "http://user:secret@shop.kage.test/",
    ] {
        let mut client = rig.client().await;
        client
            .send(&format!(
                "GET {url} HTTP/1.1\r\nHost: x\r\nProxy-Authorization: {}\r\n\r\n",
                rig.credential(id(0))
            ))
            .await;
        assert_eq!(client.rest().await, "", "{url}");
    }
    assert_eq!(rig.provider.seen().len(), 0);
    assert_eq!(rig.forwarder.counts(), (0, denied.len() as u64 + 4));
    // Every refusal is kept for the caller it refused (F102): the executor
    // tells a target the guard refused from a network that failed.
    let denials = rig.forwarder.denials();
    for authority in denied {
        let host = authority
            .rsplit_once(':')
            .map_or(authority, |(host, _)| host)
            // As a URL names it, an IPv6 address in brackets.
            .to_owned();
        let denial = denials.since(Caller::Persona(id(0)), mark, std::slice::from_ref(&host));
        assert!(
            denial.is_some_and(|denial| !denial.reason.is_empty()),
            "{authority}"
        );
        // Never for another caller, and never before the mark.
        assert_eq!(
            denials.since(Caller::Persona(id(1)), mark, std::slice::from_ref(&host)),
            None
        );
        assert_eq!(
            denials.since(Caller::Persona(id(0)), denials.mark(), &[host]),
            None
        );
    }
    assert!(
        denials
            .since(
                Caller::Persona(id(0)),
                mark,
                &["sidecar-firefox".to_owned()]
            )
            .is_some()
    );

    // A public address by number is a target like any other: a page may
    // load from one.
    let shop = shop().await;
    rig.provider.route("93.184.216.34:443", *shop.address());
    let (_client, head) = rig.tunnel(id(0), "93.184.216.34:443").await;
    assert_eq!(head, "HTTP/1.1 200 Connection established\r\n\r\n");
    rig.stop().await;
}

#[tokio::test]
async fn the_operators_own_self_test_hosts_pass_the_guard_by_name_and_port() {
    let mut rig = Rig::start(ForwarderSettings {
        operator_hosts: HashSet::from([("echo".to_owned(), 8443)]),
        ..settings()
    })
    .await;
    let shop = shop().await;
    for authority in ["echo:8443", "ECHO:8443", "echo:9000"] {
        rig.provider.route(authority, *shop.address());
    }

    let (_client, head) = rig.tunnel(id(0), "echo:8443").await;
    assert_eq!(head, "HTTP/1.1 200 Connection established\r\n\r\n");
    // In any spelling of the name.
    let (_client, head) = rig.tunnel(id(0), "ECHO:8443").await;
    assert_eq!(head, "HTTP/1.1 200 Connection established\r\n\r\n");

    // Only that port.
    let (_client, head) = rig.tunnel(id(0), "echo:9000").await;
    assert!(head.starts_with("HTTP/1.1 403 "), "{head}");
    rig.stop().await;
}

#[tokio::test]
async fn a_persona_that_may_not_send_is_not_relayed() {
    let mut rig = Rig::start(settings()).await;
    let refusals = [
        RouteRefusal::UnknownPersona,
        RouteRefusal::PersonaNotActive,
        RouteRefusal::ProxyNotUsable,
        RouteRefusal::Unavailable,
        RouteRefusal::StoreUnavailable,
    ];

    for (number, refusal) in (1_u8..).zip(refusals) {
        rig.table.set(id(number), Err(refusal));

        let (mut client, head) = rig.tunnel(id(number), "shop.kage.test:443").await;

        assert!(head.starts_with("HTTP/1.1 403 "), "{refusal:?}: {head}");
        assert_eq!(client.rest().await, "");
    }
    // A persona nobody ever heard of holds a valid token all the same:
    // the token only says who is asking.
    let (_client, head) = rig.tunnel(id(77), "shop.kage.test:443").await;
    assert!(head.starts_with("HTTP/1.1 403 "), "{head}");
    assert_eq!(rig.provider.seen().len(), 0);
    assert_eq!(rig.forwarder.counts(), (0, 6));
    rig.stop().await;
}

#[tokio::test]
async fn each_persona_leaves_through_its_own_proxy_only() {
    let mut rig = Rig::start(settings()).await;
    let second = TestProxy::start().await;
    rig.table.set(id(1), Ok(second.endpoint()));
    let shop = shop().await;
    rig.provider.route("shop.kage.test:443", *shop.address());
    second.route("shop.kage.test:443", *shop.address());

    let (_first, head) = rig.tunnel(id(0), "shop.kage.test:443").await;
    assert!(head.starts_with("HTTP/1.1 200 "), "{head}");
    let (_other, head) = rig.tunnel(id(1), "shop.kage.test:443").await;
    assert!(head.starts_with("HTTP/1.1 200 "), "{head}");
    let (_again, head) = rig.tunnel(id(1), "shop.kage.test:443").await;
    assert!(head.starts_with("HTTP/1.1 200 "), "{head}");

    assert_eq!(rig.provider.tunnels().len(), 1);
    assert_eq!(second.tunnels().len(), 2);
    rig.stop().await;
}

#[tokio::test]
async fn while_stopped_no_new_connection_is_relayed() {
    let mut rig = Rig::start(settings()).await;
    let shop = shop().await;
    rig.provider.route("shop.kage.test:443", *shop.address());
    let (mut open, _) = rig.tunnel(id(0), "shop.kage.test:443").await;

    rig.forwarder.set_stop(Some("egress_unsafe"));

    let (mut client, head) = rig.tunnel(id(0), "shop.kage.test:443").await;
    assert!(head.starts_with("HTTP/1.1 403 "), "{head}");
    assert_eq!(client.rest().await, "");
    let mut plain = rig.client().await;
    plain
        .send(&format!(
            "GET http://shop.kage.test/page HTTP/1.1\r\nHost: shop.kage.test\r\nProxy-Authorization: {}\r\n\r\n",
            rig.credential(id(0))
        ))
        .await;
    assert_eq!(plain.rest().await, "");
    assert_eq!(rig.provider.seen().len(), 1);

    // A tunnel that was open is not cut: closing browsers is what ends
    // those.
    open.send("GET /page HTTP/1.1\r\nHost: shop.kage.test\r\nConnection: close\r\n\r\n")
        .await;
    assert!(open.rest().await.ends_with("hello from the shop"));

    rig.forwarder.set_stop(None);
    let (_client, head) = rig.tunnel(id(0), "shop.kage.test:443").await;
    assert!(head.starts_with("HTTP/1.1 200 "), "{head}");
    rig.stop().await;
}

#[tokio::test]
async fn a_plain_request_is_relayed_with_the_providers_credentials() {
    let mut rig = Rig::start(settings()).await;
    let shop = shop().await;
    rig.provider.route("shop.kage.test:80", *shop.address());
    let mut client = rig.client().await;

    client
        .send(&format!(
            "GET http://shop.kage.test/page HTTP/1.1\r\nHost: shop.kage.test\r\nAccept: text/html\r\nProxy-Authorization: {}\r\nProxy-Connection: keep-alive\r\n\r\n",
            rig.credential(id(0))
        ))
        .await;
    let answer = client.rest().await;

    assert!(answer.starts_with("HTTP/1.1 200 OK"), "{answer}");
    assert!(answer.ends_with("hello from the shop"), "{answer}");
    let plain = rig.provider.plain();
    assert_eq!(plain.len(), 1);
    assert_eq!(plain[0].target, "http://shop.kage.test/page");
    // The head went on as the client wrote it, line for line, with the
    // provider's credential in place of the persona's.
    assert_eq!(
        plain[0].head,
        format!(
            "GET http://shop.kage.test/page HTTP/1.1\r\nHost: shop.kage.test\r\nAccept: text/html\r\nProxy-Connection: keep-alive\r\nProxy-Authorization: {}",
            basic(PROXY_USER, PROXY_PASS)
        )
    );
    tokio::time::sleep(Duration::from_millis(100)).await;
    let counted = rig.forwarder.meter().drain();
    assert_eq!(
        (counted[0].bytes_up, counted[0].bytes_down),
        rig.provider.bytes()
    );
    assert_eq!(counted[0].bytes_down, client.received.len() as u64);
    rig.stop().await;
}

/// A site that hangs up in the middle of every answer: 4 bytes of 1000.
async fn breaks_off() -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let mut asked = Vec::new();
            let mut chunk = [0_u8; 1024];
            while !asked.windows(4).any(|window| window == b"\r\n\r\n") {
                match stream.read(&mut chunk).await {
                    Ok(read) if read > 0 => asked.extend_from_slice(&chunk[..read]),
                    _ => break,
                }
            }
            let _ = stream
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 1000\r\n\r\npart")
                .await;
        }
    });
    address
}

/// A proxy that opens every tunnel in words of its own, and goes on in the
/// same breath with what the target said first.
async fn wordy_proxy() -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let mut asked = Vec::new();
            let mut chunk = [0_u8; 1024];
            while !asked.windows(4).any(|window| window == b"\r\n\r\n") {
                match stream.read(&mut chunk).await {
                    Ok(read) if read > 0 => asked.extend_from_slice(&chunk[..read]),
                    _ => break,
                }
            }
            let _ = stream
                .write_all(b"HTTP/1.1 200 OK\r\nProxy-Agent: wordy\r\n\r\nhello")
                .await;
        }
    });
    address
}

/// The Firefox sidecar counts the bytes of the tunnel's answer: they are the
/// same whatever the proxy said, and nothing behind them is lost (F645).
#[tokio::test]
async fn a_tunnel_is_open_in_the_forwarders_own_words_whatever_the_proxys_were() {
    let mut rig = Rig::start(settings()).await;
    let mut endpoint = rig.provider.endpoint();
    endpoint.port = wordy_proxy().await.port();
    rig.table.set(id(0), Ok(endpoint));

    let (mut client, head) = rig.tunnel(id(0), "shop.kage.test:443").await;
    assert_eq!(head, "HTTP/1.1 200 Connection established\r\n\r\n");
    assert_eq!(client.rest().await, "hello");
    rig.stop().await;
}

/// The browser must hear that a site hung up: it would wait for the rest of
/// a file for as long as its connection stands (F389).
#[tokio::test]
async fn a_site_that_hangs_up_in_the_middle_of_its_answer_ends_the_clients_connection() {
    let mut rig = Rig::start(settings()).await;
    let site = breaks_off().await;
    rig.provider.route("shop.kage.test:443", site);
    rig.provider.route("shop.kage.test:80", site);

    let (mut tunnel, head) = rig.tunnel(id(0), "shop.kage.test:443").await;
    assert_eq!(head, "HTTP/1.1 200 Connection established\r\n\r\n");
    tunnel
        .send("GET /file HTTP/1.1\r\nHost: shop.kage.test\r\n\r\n")
        .await;
    let mut plain = rig.client().await;
    plain
        .send(&format!(
            "GET http://shop.kage.test/file HTTP/1.1\r\nHost: shop.kage.test\r\nProxy-Authorization: {}\r\n\r\n",
            rig.credential(id(0))
        ))
        .await;

    for (kind, mut client) in [("tunnel", tunnel), ("plain", plain)] {
        client.until("\r\n\r\npart").await;
        // The end of the connection itself, not a client that gave up.
        let mut more = [0_u8; 16];
        let read = tokio::time::timeout(Duration::from_secs(10), client.stream.read(&mut more))
            .await
            .unwrap_or_else(|_| panic!("{kind}: the connection stays open"));
        assert_eq!(read.unwrap(), 0, "{kind}");
    }
    rig.stop().await;
}

/// F641: an answer over plain `http://` that names no length is whole when
/// its connection ends in order. One whose proxy broke off in the middle of
/// it is not, and the client must be able to tell.
#[tokio::test]
async fn an_answer_the_proxy_broke_off_does_not_end_in_order() {
    for reset in [true, false] {
        let mut rig = Rig::start(settings()).await;
        let proxy = HeldProxy::start().await;
        rig.table.set(id(0), Ok(proxy.endpoint.clone()));
        let (go_on, seen) = oneshot::channel::<()>();
        let provider = tokio::spawn(async move {
            let (mut stream, _) = proxy.listener.accept().await.unwrap();
            let mut request = Vec::new();
            while !request.windows(4).any(|window| window == b"\r\n\r\n") {
                assert!(stream.read_buf(&mut request).await.unwrap() > 0);
            }
            stream
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/html\r\n\r\nhalf")
                .await
                .unwrap();
            seen.await.unwrap();
            if reset {
                stream.set_zero_linger().unwrap();
            }
        });
        let mut client = rig.client().await;
        client
            .send(&format!(
                "GET http://shop.kage.test/ HTTP/1.1\r\nHost: shop.kage.test\r\nProxy-Authorization: {}\r\n\r\n",
                rig.credential(id(0))
            ))
            .await;
        // What came before the end is the client's all the same.
        client.until("\r\n\r\nhalf").await;
        go_on.send(()).unwrap();
        provider.await.unwrap();

        let mut more = [0_u8; 16];
        let end = tokio::time::timeout(Duration::from_secs(10), client.stream.read(&mut more))
            .await
            .expect("the connection stays open");
        if reset {
            assert_eq!(end.unwrap_err().kind(), std::io::ErrorKind::ConnectionReset);
        } else {
            assert_eq!(end.unwrap(), 0);
        }
        rig.stop().await;
    }
}

/// Every request a [`KeepAlive`] proxy saw: its head and its body.
type Requests = Arc<Mutex<Vec<(String, Vec<u8>)>>>;

/// A provider proxy that keeps a connection and answers every request on
/// it, so that several requests of one connection can be told apart.
struct KeepAlive {
    addr: SocketAddr,
    seen: Requests,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for KeepAlive {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl KeepAlive {
    async fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let seen: Requests = Arc::new(Mutex::new(Vec::new()));
        let task = tokio::spawn({
            let seen = Arc::clone(&seen);
            async move {
                while let Ok((stream, _)) = listener.accept().await {
                    tokio::spawn(Self::serve(stream, Arc::clone(&seen)));
                }
            }
        });
        Self { addr, seen, task }
    }

    fn endpoint(&self) -> ProxyEndpoint {
        ProxyEndpoint {
            id: ProxyId::new(),
            host: self.addr.ip().to_string(),
            port: self.addr.port(),
            username: kage_core::secret::Secret::new(PROXY_USER),
            password: kage_core::secret::Secret::new(PROXY_PASS),
            scheme: ProxyScheme::Http,
        }
    }

    async fn serve(mut stream: TcpStream, seen: Requests) {
        let mut buffer: Vec<u8> = Vec::new();
        loop {
            let end = loop {
                if let Some(end) = buffer.windows(4).position(|window| window == b"\r\n\r\n") {
                    break end + 4;
                }
                let mut chunk = [0_u8; 4096];
                match stream.read(&mut chunk).await {
                    Ok(read) if read > 0 => buffer.extend_from_slice(&chunk[..read]),
                    _ => return,
                }
            };
            let head = String::from_utf8_lossy(&buffer[..end]).into_owned();
            buffer.drain(..end);
            let lower = head.to_ascii_lowercase();
            let length = lower
                .split("\r\n")
                .find_map(|line| line.strip_prefix("content-length:"))
                .and_then(|value| value.trim().parse::<usize>().ok());
            let body = if lower.contains("transfer-encoding: chunked") {
                // Read to the last chunk and its empty trailer.
                loop {
                    if let Some(end) = buffer.windows(5).position(|window| window == b"0\r\n\r\n") {
                        break buffer.drain(..end + 5).collect();
                    }
                    let mut chunk = [0_u8; 4096];
                    match stream.read(&mut chunk).await {
                        Ok(read) if read > 0 => buffer.extend_from_slice(&chunk[..read]),
                        _ => return,
                    }
                }
            } else {
                let length = length.unwrap_or(0);
                while buffer.len() < length {
                    let mut chunk = [0_u8; 4096];
                    match stream.read(&mut chunk).await {
                        Ok(read) if read > 0 => buffer.extend_from_slice(&chunk[..read]),
                        _ => return,
                    }
                }
                buffer.drain(..length).collect::<Vec<u8>>()
            };
            let number = {
                let mut seen = seen.lock().unwrap();
                seen.push((head, body));
                seen.len()
            };
            let text = format!("answer {number}");
            let answer = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{text}",
                text.len()
            );
            if stream.write_all(answer.as_bytes()).await.is_err() {
                return;
            }
        }
    }
}

#[tokio::test]
async fn every_request_of_a_kept_connection_is_checked_and_relayed_whole() {
    let mut rig = Rig::start(settings()).await;
    let provider = KeepAlive::start().await;
    rig.table.set(id(0), Ok(provider.endpoint()));
    let credential = rig.credential(id(0));
    let mut client = rig.client().await;

    // A request with a body of a known length.
    client
        .send(&format!(
            "POST http://shop.kage.test/form HTTP/1.1\r\nHost: shop.kage.test\r\nContent-Length: 11\r\nProxy-Authorization: {credential}\r\n\r\nhello=world"
        ))
        .await;
    assert!(
        client
            .until("answer 1")
            .await
            .starts_with("HTTP/1.1 200 OK")
    );
    // One with a chunked body, and the next request right behind it in
    // the same write.
    client
        .send(&format!(
            "POST http://shop.kage.test/upload HTTP/1.1\r\nHost: shop.kage.test\r\nTransfer-Encoding: chunked\r\nProxy-Authorization: {credential}\r\n\r\n5\r\nhello\r\n6;ext=1\r\n world\r\n0\r\n\r\nGET http://shop.kage.test/next HTTP/1.1\r\nHost: shop.kage.test\r\nProxy-Authorization: {credential}\r\n\r\n"
        ))
        .await;
    client.until("answer 2").await;
    client.until("answer 3").await;

    {
        let seen = provider.seen.lock().unwrap();
        assert_eq!(seen.len(), 3);
        assert!(
            seen[0]
                .0
                .starts_with("POST http://shop.kage.test/form HTTP/1.1\r\n")
        );
        assert_eq!(seen[0].1, b"hello=world");
        assert_eq!(seen[1].1, b"5\r\nhello\r\n6;ext=1\r\n world\r\n0\r\n\r\n");
        assert!(
            seen[2]
                .0
                .starts_with("GET http://shop.kage.test/next HTTP/1.1\r\n")
        );
        for (head, _) in seen.iter() {
            assert!(
                head.contains(&format!(
                    "Proxy-Authorization: {}\r\n",
                    basic(PROXY_USER, PROXY_PASS)
                )),
                "{head}"
            );
            assert!(!head.contains(&credential), "{head}");
        }
    }

    // A later request of the connection for a target the guard refuses
    // ends the connection without an answer.
    client
        .send(&format!(
            "GET http://localhost:8080/ HTTP/1.1\r\nHost: localhost\r\nProxy-Authorization: {credential}\r\n\r\n"
        ))
        .await;
    assert_eq!(client.rest().await, "");
    assert_eq!(provider.seen.lock().unwrap().len(), 3);

    // So does one under another credential (another persona's, or the
    // same persona's browser's, which is relayed on a connection of its
    // own), and a tunnel asked for inside a plain connection.
    rig.forwarder.egress().own_browser(id(0));
    let browser = basic(&id(0).to_string(), &rig.tokens.token(id(0)));
    for second in [
        format!(
            "GET http://shop.kage.test/b HTTP/1.1\r\nHost: shop.kage.test\r\nProxy-Authorization: {}\r\n\r\n",
            rig.credential(id(1))
        ),
        format!(
            "GET http://shop.kage.test/b HTTP/1.1\r\nHost: shop.kage.test\r\nProxy-Authorization: {browser}\r\n\r\n"
        ),
        format!(
            "CONNECT shop.kage.test:443 HTTP/1.1\r\nHost: shop.kage.test:443\r\nProxy-Authorization: {credential}\r\n\r\n"
        ),
    ] {
        let before = provider.seen.lock().unwrap().len();
        let mut client = rig.client().await;
        client
            .send(&format!(
                "GET http://shop.kage.test/a HTTP/1.1\r\nHost: shop.kage.test\r\nProxy-Authorization: {credential}\r\n\r\n"
            ))
            .await;
        client.until("answer").await;
        client.send(&second).await;
        let rest = client.rest().await;
        assert!(!rest.contains("HTTP/1.1"), "{rest}");
        assert_eq!(provider.seen.lock().unwrap().len(), before + 1);
    }
    rig.stop().await;
}

#[tokio::test]
async fn a_proxy_that_refuses_or_is_gone_is_a_failed_connection() {
    let mut rig = Rig::start(ForwarderSettings {
        connect_timeout: Duration::from_millis(400),
        ..settings()
    })
    .await;
    let began = tokio::time::Instant::now();
    let meter = Arc::clone(rig.forwarder.meter());

    // The provider does not know the credentials Kage holds: its answer
    // reaches the client as it came, and no tunnel exists. That is the
    // proxy's own failure (F108).
    rig.table
        .set(id(1), Ok(rig.provider.endpoint_with("stale", "stale")));
    let (mut client, head) = rig.tunnel(id(1), "shop.kage.test:443").await;
    assert!(
        head.starts_with("HTTP/1.1 407 Proxy Authentication Required\r\n"),
        "{head}"
    );
    assert!(head.contains("realm=\"provider\""), "{head}");
    assert_eq!(client.rest().await, "");
    let stale = [("shop.kage.test", 443)];
    assert!(meter.unrelayed_since(Caller::Persona(id(1)), stale, began));
    assert_eq!(
        meter.refused_since(Caller::Persona(id(1)), stale, began),
        None
    );
    assert!(!meter.unreached_since(Caller::Persona(id(1)), stale, began));

    // The provider cannot reach the target: its answer reaches the client
    // as it came, and it is neither the proxy's failure nor a refusal of
    // the target (F108), but noted as the target's failed connection
    // (QA round four's guard-03).
    let (mut client, head) = rig.tunnel(id(0), "nowhere.kage.test:443").await;
    assert!(head.starts_with("HTTP/1.1 502 "), "{head}");
    assert_eq!(client.rest().await, "");
    let nowhere = [("nowhere.kage.test", 443)];
    assert_eq!(
        meter.refused_since(Caller::Persona(id(0)), nowhere, began),
        None
    );
    assert!(!meter.unrelayed_since(Caller::Persona(id(0)), nowhere, began));
    assert!(meter.unreached_since(Caller::Persona(id(0)), nowhere, began));

    // The provider will not carry the target: its refusal reaches the
    // client as it came, and is noted as the proxy's refusal of the
    // target, not as its failure (F189).
    let (mut client, head) = rig.tunnel(id(0), "refused.kage.test:443").await;
    assert!(head.starts_with("HTTP/1.1 403 "), "{head}");
    assert_eq!(client.rest().await, "");
    let refused = [("refused.kage.test", 443)];
    assert_eq!(
        meter.refused_since(Caller::Persona(id(0)), refused, began),
        Some(403)
    );
    assert!(!meter.unrelayed_since(Caller::Persona(id(0)), refused, began));
    assert!(!meter.unreached_since(Caller::Persona(id(0)), refused, began));

    // Nothing listens where the proxy should be.
    let gone = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let closed = gone.local_addr().unwrap();
    drop(gone);
    let mut endpoint = rig.provider.endpoint();
    endpoint.port = closed.port();
    rig.table.set(id(2), Ok(endpoint));
    let (_client, head) = rig.tunnel(id(2), "shop.kage.test:443").await;
    assert!(head.starts_with("HTTP/1.1 403 "), "{head}");

    // A proxy that accepts and then says nothing.
    let silent = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut endpoint = rig.provider.endpoint();
    endpoint.port = silent.local_addr().unwrap().port();
    rig.table.set(id(3), Ok(endpoint));
    let holding = tokio::spawn(async move {
        let accepted = silent.accept().await;
        tokio::time::sleep(Duration::from_secs(3)).await;
        drop(accepted);
    });
    let started = std::time::Instant::now();
    let (_client, head) = rig.tunnel(id(3), "shop.kage.test:443").await;
    assert_eq!(head, "");
    assert!(started.elapsed() < Duration::from_secs(2));
    holding.abort();

    assert_eq!(rig.forwarder.counts().0, 0);
    rig.stop().await;
}

#[tokio::test]
async fn what_is_not_a_request_to_a_proxy_gets_no_answer() {
    let mut rig = Rig::start(settings()).await;
    let credential = rig.credential(id(0));

    for request in [
        "HELLO\r\n\r\n".to_owned(),
        // A request to a web server, not to a proxy.
        format!("GET / HTTP/1.1\r\nHost: kage\r\nProxy-Authorization: {credential}\r\n\r\n"),
        format!(
            "GET https://shop.kage.test/ HTTP/1.1\r\nProxy-Authorization: {credential}\r\n\r\n"
        ),
        format!("CONNECT shop.kage.test HTTP/1.1\r\nProxy-Authorization: {credential}\r\n\r\n"),
        format!(
            "CONNECT shop.kage.test:443/path HTTP/1.1\r\nProxy-Authorization: {credential}\r\n\r\n"
        ),
        format!("GET http://shop.kage.test/ HTTP/2\r\nProxy-Authorization: {credential}\r\n\r\n"),
    ] {
        let mut client = rig.client().await;
        client.send(&request).await;
        assert_eq!(client.rest().await, "", "{request}");
    }
    // A client that connects and says nothing, then leaves.
    drop(rig.client().await);
    assert_eq!(rig.provider.seen().len(), 0);
    rig.stop().await;
}

#[tokio::test]
async fn no_more_connections_are_relayed_than_the_limit() {
    let mut rig = Rig::start(ForwarderSettings {
        max_connections: 1,
        ..settings()
    })
    .await;
    let shop = shop().await;
    rig.provider.route("shop.kage.test:443", *shop.address());
    let (open, head) = rig.tunnel(id(0), "shop.kage.test:443").await;
    assert!(head.starts_with("HTTP/1.1 200 "), "{head}");

    // Full: the next client sees a connection that closes.
    let (_client, head) = rig.tunnel(id(0), "shop.kage.test:443").await;
    assert_eq!(head, "");

    drop(open);
    tokio::time::sleep(Duration::from_millis(200)).await;
    let (_client, head) = rig.tunnel(id(0), "shop.kage.test:443").await;
    assert!(head.starts_with("HTTP/1.1 200 "), "{head}");
    rig.stop().await;
}

#[tokio::test]
async fn a_tunnel_on_which_nothing_moves_is_closed() {
    let mut rig = Rig::start(ForwarderSettings {
        idle_timeout: Duration::from_millis(300),
        ..settings()
    })
    .await;
    let shop = shop().await;
    rig.provider.route("shop.kage.test:443", *shop.address());
    let (mut client, head) = rig.tunnel(id(0), "shop.kage.test:443").await;
    assert!(head.starts_with("HTTP/1.1 200 "), "{head}");

    let started = std::time::Instant::now();
    assert_eq!(client.rest().await, "");

    let idle = started.elapsed();
    assert!(
        idle >= Duration::from_millis(250) && idle < Duration::from_secs(2),
        "{idle:?}"
    );
    rig.stop().await;
}

#[tokio::test]
async fn stopping_the_forwarder_ends_what_is_under_way_and_takes_nothing_new() {
    let mut rig = Rig::start(settings()).await;
    let shop = shop().await;
    rig.provider.route("shop.kage.test:443", *shop.address());
    let (mut client, _) = rig.tunnel(id(0), "shop.kage.test:443").await;

    let started = std::time::Instant::now();
    rig.stop().await;

    assert!(
        started.elapsed() < DRAIN_WITHIN + Duration::from_secs(1),
        "{:?}",
        started.elapsed()
    );
    assert_eq!(client.rest().await, "");
    assert!(
        TcpStream::connect(rig.forwarder.local_addr())
            .await
            .is_err()
    );
}

/// A proxy's empty refusal of a tunnel, as the e2e's proxies send it.
const EMPTY_REFUSAL: &str = "HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\n\r\n";

/// F251: a proxy's answer to a `CONNECT` that was on its way when the
/// forwarder stopped is read, counted and relayed; the connection was
/// dropped at once, and the 45 bytes of an empty `403` that the proxy sent
/// were in the provider's count and not in Kage's. The proxy holds its
/// answer until the forwarder has stopped taking connections, so the test
/// waits for nothing but the events themselves.
#[tokio::test]
async fn a_proxys_answer_on_its_way_when_the_forwarder_stops_is_counted() {
    let mut rig = Rig::start(settings()).await;
    let held = HeldProxy::start().await;
    rig.table.set(id(0), Ok(held.endpoint.clone()));
    let mut client = rig.client().await;
    client
        .send(&format!(
            "CONNECT shop.kage.test:443 HTTP/1.1\r\nHost: shop.kage.test:443\r\nProxy-Authorization: {}\r\n\r\n",
            rig.credential(id(0))
        ))
        .await;
    let (sent, answer, provider) = held.heard().await;

    // The forwarder stops while the proxy's answer is on its way: once it
    // takes no new connection, the proxy answers.
    rig.stop.take().unwrap().send(()).unwrap();
    no_longer_taken(rig.forwarder.local_addr()).await;
    answer.send(()).unwrap();
    rig.serving.take().unwrap().await.unwrap();
    provider.await.unwrap();

    assert_eq!(client.head().await, EMPTY_REFUSAL);
    assert_eq!(EMPTY_REFUSAL.len(), 45);
    assert_eq!(rig.forwarder.meter().totals(), (sent as u64, 45));
}

/// Waits, at most 10 s, until the forwarder at `address` takes no new
/// connection: it began to stop.
async fn no_longer_taken(address: SocketAddr) {
    tokio::time::timeout(Duration::from_secs(10), async {
        while TcpStream::connect(address).await.is_ok() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the forwarder still takes connections");
}

/// A provider proxy that says when a `CONNECT` came and answers it with an
/// empty `403` only when told.
struct HeldProxy {
    endpoint: ProxyEndpoint,
    listener: TcpListener,
}

impl HeldProxy {
    async fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let proxy = listener.local_addr().unwrap();
        let endpoint = ProxyEndpoint {
            id: ProxyId::new(),
            host: proxy.ip().to_string(),
            port: proxy.port(),
            username: kage_core::secret::Secret::new(PROXY_USER),
            password: kage_core::secret::Secret::new(PROXY_PASS),
            scheme: ProxyScheme::Http,
        };
        Self { endpoint, listener }
    }

    /// Once the forwarder's `CONNECT` came: its length, what tells the
    /// proxy to answer, and the proxy's task.
    async fn heard(self) -> (usize, oneshot::Sender<()>, tokio::task::JoinHandle<()>) {
        let (heard, connect_heard) = oneshot::channel::<usize>();
        let (answer, answer_now) = oneshot::channel::<()>();
        let listener = self.listener;
        let provider = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut request = Vec::new();
            while !request.windows(4).any(|window| window == b"\r\n\r\n") {
                let mut chunk = [0_u8; 4096];
                let read = stream.read(&mut chunk).await.unwrap();
                assert!(read > 0, "the forwarder closed before its CONNECT");
                request.extend_from_slice(&chunk[..read]);
            }
            heard.send(request.len()).unwrap();
            let _ = answer_now.await;
            // Before F251 the forwarder had dropped the connection by now.
            let _ = stream.write_all(EMPTY_REFUSAL.as_bytes()).await;
            let _ = stream.shutdown().await;
        });
        (connect_heard.await.unwrap(), answer, provider)
    }
}

/// A forwarder whose store is fenced stops at once (review of #114): it
/// writes no count, so waiting for what the proxies still send gains
/// nothing and would eat the bound its browsers have to close in.
#[tokio::test]
async fn a_forwarder_told_not_to_drain_stops_at_once() {
    let mut rig = Rig::start(settings()).await;
    let held = HeldProxy::start().await;
    rig.table.set(id(0), Ok(held.endpoint.clone()));
    let mut client = rig.client().await;
    client
        .send(&format!(
            "CONNECT shop.kage.test:443 HTTP/1.1\r\nHost: shop.kage.test:443\r\nProxy-Authorization: {}\r\n\r\n",
            rig.credential(id(0))
        ))
        .await;
    let (sent, answer, provider) = held.heard().await;

    rig.forwarder.set_drain(Duration::ZERO);
    rig.stop.take().unwrap().send(()).unwrap();
    // The proxy has not answered and never will before the stop is over:
    // a drain would wait for it, up to DRAIN_WITHIN.
    tokio::time::timeout(DRAIN_WITHIN / 2, rig.serving.take().unwrap())
        .await
        .expect("the forwarder waited for its connections")
        .unwrap();
    answer.send(()).unwrap();
    provider.await.unwrap();
    assert_eq!(client.rest().await, "");
    assert_eq!(rig.forwarder.meter().totals(), (sent as u64, 0));
}

/// Routes that say when a persona's route was asked for and answer only
/// when told: a connection whose head was read before the forwarder
/// stopped, and whose route is looked up after.
#[derive(Debug)]
struct HeldRoutes {
    table: Arc<Table>,
    asked: tokio::sync::mpsc::UnboundedSender<PersonaId>,
    release: Arc<tokio::sync::Semaphore>,
}

#[async_trait]
impl Routes for HeldRoutes {
    async fn upstream(&self, persona: PersonaId) -> Result<Upstream, RouteRefusal> {
        let _ = self.asked.send(persona);
        self.release.acquire().await.unwrap().forget();
        self.table.upstream(persona).await
    }

    async fn plain(&self, route: PlainRoute) -> Result<Upstream, RouteRefusal> {
        self.table.plain(route).await
    }
}

/// F251, review of #114: a request body under way when the forwarder
/// stops is cut off there. What the client sends of it after the stop goes
/// nowhere, and what went before is counted, write by write.
#[tokio::test]
async fn a_request_body_under_way_when_the_forwarder_stops_is_cut_off() {
    let mut rig = Rig::start(settings()).await;
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let proxy = listener.local_addr().unwrap();
    rig.table.set(
        id(0),
        Ok(ProxyEndpoint {
            id: ProxyId::new(),
            host: proxy.ip().to_string(),
            port: proxy.port(),
            username: kage_core::secret::Secret::new(PROXY_USER),
            password: kage_core::secret::Secret::new(PROXY_PASS),
            scheme: ProxyScheme::Http,
        }),
    );
    // The provider reads until the forwarder closes, and says how much it
    // has as it goes.
    let (got, mut gets) = tokio::sync::mpsc::unbounded_channel::<Vec<u8>>();
    let provider = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        let mut received = Vec::new();
        let mut chunk = [0_u8; 4096];
        loop {
            match tokio::time::timeout(Duration::from_secs(5), stream.read(&mut chunk)).await {
                Ok(Ok(read)) if read > 0 => {
                    received.extend_from_slice(&chunk[..read]);
                    let _ = got.send(received.clone());
                }
                _ => break,
            }
        }
        received
    });
    let mut client = rig.client().await;
    client
        .send(&format!(
            "POST http://shop.kage.test/form HTTP/1.1\r\nHost: shop.kage.test\r\nContent-Length: 20\r\nProxy-Authorization: {}\r\n\r\n0123456789",
            rig.credential(id(0))
        ))
        .await;
    // The head and the first ten bytes of the body reached the provider.
    let head_and_half = loop {
        let had = tokio::time::timeout(Duration::from_secs(10), gets.recv())
            .await
            .expect("the provider got the half body")
            .unwrap();
        if had.ends_with(b"\r\n\r\n0123456789") {
            break had.len();
        }
    };
    tokio::time::timeout(Duration::from_secs(5), async {
        while rig.forwarder.meter().totals().0 != head_and_half as u64 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the head and the half body are counted");

    rig.stop.take().unwrap().send(()).unwrap();
    no_longer_taken(rig.forwarder.local_addr()).await;
    client.send("abcdefghij").await;
    rig.serving.take().unwrap().await.unwrap();
    let received = provider.await.unwrap();
    assert_eq!(received.len(), head_and_half);
    assert!(received.ends_with(b"\r\n\r\n0123456789"));
    assert_eq!(rig.forwarder.meter().totals(), (head_and_half as u64, 0));
}

/// F251, review of #114: a forwarder that stops opens nothing new. A
/// connection whose head was read just before the stop and whose route
/// came after connects to no proxy, through the pool, and to no target,
/// with no upstream: the client gets the bare `403` of a refusal.
#[tokio::test]
async fn a_forwarder_that_stops_opens_no_new_connection() {
    // A proxy, and a target with no upstream: neither may be connected to.
    let proxy = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let target = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = ProxyEndpoint {
        id: ProxyId::new(),
        host: "127.0.0.1".to_owned(),
        port: proxy.local_addr().unwrap().port(),
        username: kage_core::secret::Secret::new(PROXY_USER),
        password: kage_core::secret::Secret::new(PROXY_PASS),
        scheme: ProxyScheme::Http,
    };
    let target_port = target.local_addr().unwrap().port();
    let table = Arc::new(Table::default());
    table.set(id(0), Ok(endpoint));
    table.set_direct(id(1));
    for (persona, authority) in [
        (id(0), "shop.kage.test:443".to_owned()),
        (id(1), format!("shop.kage.test:{target_port}")),
    ] {
        let (asked, mut was_asked) = tokio::sync::mpsc::unbounded_channel();
        let release = Arc::new(tokio::sync::Semaphore::new(0));
        let routes: Arc<dyn Routes> = Arc::new(HeldRoutes {
            table: Arc::clone(&table),
            asked,
            release: Arc::clone(&release),
        });
        let (forwarder, listener) = Forwarder::bind(
            "127.0.0.1:0".parse().unwrap(),
            ForwarderSettings {
                private_names: HashSet::from(["shop.kage.test".to_owned()]),
                ..settings()
            },
            Tokens::new(&KEY),
            routes,
        )
        .await
        .unwrap();
        let (stop, stopped) = oneshot::channel::<()>();
        let serving = tokio::spawn(Arc::clone(&forwarder).serve(listener, async move {
            let _ = stopped.await;
        }));
        let credential = {
            let handed = forwarder
                .egress()
                .endpoint_for(persona, ProxyId::new(), Via::Http);
            basic(handed.username.expose(), handed.password.expose())
        };
        let mut client = Client::connect(forwarder.local_addr()).await;
        client
            .send(&format!(
                "CONNECT {authority} HTTP/1.1\r\nHost: {authority}\r\nProxy-Authorization: {credential}\r\n\r\n"
            ))
            .await;
        // The head is read and the route asked for; the forwarder stops
        // before the route answers.
        assert_eq!(was_asked.recv().await, Some(persona));
        stop.send(()).unwrap();
        no_longer_taken(forwarder.local_addr()).await;
        release.add_permits(1);
        serving.await.unwrap();

        assert_eq!(client.head().await, EMPTY_REFUSAL, "{authority}");
        assert_eq!(forwarder.meter().totals(), (0, 0), "{authority}");
        assert_eq!(forwarder.counts().0, 0, "{authority}");
    }
    // Neither the proxy nor the target was connected to.
    assert!(
        tokio::time::timeout(Duration::from_millis(200), proxy.accept())
            .await
            .is_err()
    );
    assert!(
        tokio::time::timeout(Duration::from_millis(200), target.accept())
            .await
            .is_err()
    );
}

#[tokio::test]
async fn every_persona_is_handed_the_forwarder_under_its_own_credential() {
    let mut rig = Rig::start(settings()).await;
    let egress = rig.forwarder.egress();
    let upstream = rig.provider.endpoint();
    let bound = rig.forwarder.local_addr();

    let browser = egress.endpoint(&persona(4, false), &upstream, Via::Browser);
    let http = egress.endpoint(&persona(4, false), &upstream, Via::Http);

    // The sidecars reach it by its name on the compose network, this
    // process on loopback; a port that was not fixed is the bound one.
    assert_eq!(
        (browser.host.as_str(), browser.port),
        ("kage", bound.port())
    );
    assert_eq!((http.host.as_str(), http.port), ("127.0.0.1", bound.port()));
    for endpoint in [&browser, &http] {
        assert_eq!(endpoint.id, upstream.id);
        assert_eq!(endpoint.scheme, ProxyScheme::Http);
        assert_eq!(endpoint.username.expose(), id(4).to_string());
        assert_eq!(endpoint.password.expose().len(), 32);
        assert_eq!(
            rig.tokens
                .verify(endpoint.username.expose(), endpoint.password.expose()),
            Some(id(4))
        );
        // Nothing of the provider's is in it.
        assert_ne!(endpoint.username.expose(), PROXY_USER);
        assert_ne!(endpoint.password.expose(), PROXY_PASS);
    }
    let other = egress.endpoint(&persona(5, false), &upstream, Via::Browser);
    assert_ne!(other.password.expose(), browser.password.expose());
    // In front of a proxy that takes no login (F73) as well: neither a
    // browser nor a client ever talks to the forwarder without one.
    let open = ProxyEndpoint {
        username: kage_core::secret::Secret::new(""),
        password: kage_core::secret::Secret::new(""),
        ..upstream
    };
    for via in [Via::Browser, Via::Http] {
        let handed = egress.endpoint(&persona(4, false), &open, via);
        let (username, password) = handed.login().unwrap();
        assert_eq!(
            rig.tokens.verify(username.expose(), password.expose()),
            Some(id(4))
        );
    }
    rig.stop().await;
}

#[tokio::test]
async fn a_route_with_no_upstream_connects_only_to_addresses_it_checked() {
    let mut rig = Rig::start(ForwarderSettings {
        private_names: HashSet::from([
            "shop.kage.test".to_owned(),
            "metadata.kage.test".to_owned(),
        ]),
        ..settings()
    })
    .await;
    rig.table.set_plain(PlainRoute::Host, Ok(Upstream::Direct));
    rig.table.set_direct(id(1));
    let shop = shop().await;
    let port = shop.address().port();
    let host = rig.plain_credential(PlainRoute::Host);

    // A plain request is sent on in origin form, without the credential.
    let mut client = rig.client().await;
    client
        .send(&format!(
            "GET http://shop.kage.test:{port}/page HTTP/1.1\r\nHost: shop.kage.test:{port}\r\n\
             Proxy-Authorization: {host}\r\nConnection: close\r\n\r\n"
        ))
        .await;
    let answer = client.rest().await;
    assert!(answer.starts_with("HTTP/1.1 200 OK"), "{answer}");
    assert!(answer.ends_with("hello from the shop"), "{answer}");
    let received = shop.received_requests().await.unwrap();
    assert_eq!(received.len(), 1);
    assert_eq!(received[0].url.path(), "/page");
    assert!(!received[0].headers.contains_key("proxy-authorization"));

    // The forwarder opens a tunnel itself, for a plain client and for a
    // host persona alike.
    let authority = format!("shop.kage.test:{port}");
    for credential in [host.clone(), rig.credential(id(1))] {
        let (mut client, head) = rig.tunnel_with(&credential, &authority).await;
        assert_eq!(head, "HTTP/1.1 200 Connection established\r\n\r\n");
        client
            .send("GET /page HTTP/1.1\r\nHost: shop.kage.test\r\nConnection: close\r\n\r\n")
            .await;
        let answer = client.rest().await;
        assert!(answer.ends_with("hello from the shop"), "{answer}");
    }
    // Nothing went through the pool.
    assert_eq!(rig.provider.seen().len(), 0);

    // A name the operator did not list may not resolve to this machine;
    // a listed one never to the metadata address; and one the operator did
    // not list may not resolve to a private address beside a public one
    // either. Each is refused by the check, before anything is dialled:
    // nothing here reaches the internet (the public address of
    // `mixed.kage.test` once was, and on a network that answers any
    // connection the tunnel was opened).
    let mark = rig.forwarder.denials().mark();
    for refused in [
        format!("other.kage.test:{port}"),
        "metadata.kage.test:80".to_owned(),
        "unknown.kage.test:443".to_owned(),
        "mixed.kage.test:9443".to_owned(),
    ] {
        let (mut client, head) = rig.tunnel_with(&host, &refused).await;
        assert!(head.starts_with("HTTP/1.1 403 "), "{refused}: {head}");
        assert_eq!(client.rest().await, "", "{refused}");
    }
    // A name refused for its address is the guard's refusal and is kept
    // for the caller (F102); a name with no address is a failed network.
    let denials = rig.forwarder.denials();
    let of = |name: &str| denials.since(Caller::Plain(PlainRoute::Host), mark, &[name.to_owned()]);
    for name in ["other.kage.test", "metadata.kage.test", "mixed.kage.test"] {
        let denial = of(name).unwrap_or_else(|| panic!("{name} is kept"));
        assert!(denial.reason.contains("resolves to"), "{denial:?}");
    }
    assert_eq!(of("unknown.kage.test"), None);

    // The bytes are counted by their exit: the plain client's toward the
    // host it went to, the host persona's as its own.
    tokio::time::sleep(Duration::from_millis(100)).await;
    let counted = rig.forwarder.meter().drain();
    assert!(
        counted
            .iter()
            .all(|counted| counted.egress == Exit::Host && counted.bytes_down > 0),
        "{counted:?}"
    );
    let plain: Vec<_> = counted
        .iter()
        .filter(|counted| counted.persona.is_none())
        .collect();
    assert_eq!(plain.len(), 1, "{counted:?}");
    assert_eq!(plain[0].domain, "shop.kage.test");
    assert!(
        counted
            .iter()
            .any(|counted| counted.persona == Some(id(1)) && counted.domain == IDLE_DOMAIN)
    );

    // The stops of the pool do not hold the host's connection.
    rig.forwarder.set_stop(Some("bandwidth_exhausted"));
    let (_client, head) = rig.tunnel_with(&host, &authority).await;
    assert_eq!(head, "HTTP/1.1 200 Connection established\r\n\r\n");
    let (_client, head) = rig.tunnel(id(0), "shop.kage.test:443").await;
    assert!(head.starts_with("HTTP/1.1 403 "), "{head}");
    rig.stop().await;
}

/// F246 (#92's review, guard-03's road without a proxy): a route with no
/// upstream that reaches no address of its target, or finds none where
/// that is no refusal of the guard's, notes the target's failed
/// connection, as a proxy's `5xx` for it is noted, and never a failure of
/// its exit: the client's failed proxy is the site's failure, and the
/// host's own connection is nothing to report to the pool.
#[tokio::test]
async fn a_route_with_no_upstream_that_reaches_no_address_notes_the_targets_failure() {
    let mut rig = Rig::start(ForwarderSettings {
        private_names: HashSet::from(["shop.kage.test".to_owned()]),
        connect_timeout: Duration::from_millis(500),
        ..settings()
    })
    .await;
    rig.table.set_plain(PlainRoute::Host, Ok(Upstream::Direct));
    rig.table.set_direct(id(1));
    let host = rig.plain_credential(PlainRoute::Host);
    let meter = Arc::clone(rig.forwarder.meter());
    // Bound and never listening: a connection to it is refused, and no
    // other test's listener takes the port meanwhile.
    let closed = tokio::net::TcpSocket::new_v4().unwrap();
    closed.bind("127.0.0.1:0".parse().unwrap()).unwrap();
    let dead = closed.local_addr().unwrap().port();
    let began = tokio::time::Instant::now();

    for (caller, credential) in [
        (Caller::Plain(PlainRoute::Host), host.clone()),
        (Caller::Persona(id(1)), rig.credential(id(1))),
    ] {
        // No address of the name answers: a tunnel gets the bare `403` it
        // got before, and a plain request no answer.
        let authority = format!("shop.kage.test:{dead}");
        let (mut client, head) = rig.tunnel_with(&credential, &authority).await;
        assert!(head.starts_with("HTTP/1.1 403 "), "{head}");
        assert_eq!(client.rest().await, "");
        let mut client = rig.client().await;
        client
            .send(&format!(
                "GET http://shop.kage.test:{dead}/page HTTP/1.1\r\nHost: shop.kage.test:{dead}\r\n\
                 Proxy-Authorization: {credential}\r\n\r\n"
            ))
            .await;
        assert_eq!(client.rest().await, "");
        // And a name with no address at all, which is no refusal of the
        // guard's without `security.resolve_on_host`.
        let (mut client, head) = rig.tunnel_with(&credential, "unknown.kage.test:443").await;
        assert!(head.starts_with("HTTP/1.1 403 "), "{head}");
        assert_eq!(client.rest().await, "");

        for target in [("shop.kage.test", dead), ("unknown.kage.test", 443)] {
            assert!(
                meter.unreached_since(caller, [target], began),
                "{caller:?} {target:?}"
            );
            assert!(
                !meter.unrelayed_since(caller, [target], began),
                "{target:?}"
            );
            assert_eq!(meter.refused_since(caller, [target], began), None);
        }
    }
    // Another caller's, or another port's, is not noted.
    assert!(!meter.unreached_since(Caller::Persona(id(2)), [("shop.kage.test", dead)], began));
    assert!(!meter.unreached_since(
        Caller::Plain(PlainRoute::Host),
        [("shop.kage.test", 443)],
        began
    ));
    // Nothing went through the pool.
    assert_eq!(rig.provider.seen().len(), 0);
    drop(closed);
    rig.stop().await;

    // Under `security.resolve_on_host` a name with no address is the
    // guard's refusal (F98, F57): kept for the caller, and no failure of
    // the target's.
    let mut rig = Rig::start(ForwarderSettings {
        resolve_names: true,
        ..settings()
    })
    .await;
    rig.table.set_plain(PlainRoute::Host, Ok(Upstream::Direct));
    let host = rig.plain_credential(PlainRoute::Host);
    let mark = rig.forwarder.denials().mark();
    let began = tokio::time::Instant::now();
    let (mut client, head) = rig.tunnel_with(&host, "unknown.kage.test:443").await;
    assert!(head.starts_with("HTTP/1.1 403 "), "{head}");
    assert_eq!(client.rest().await, "");
    let caller = Caller::Plain(PlainRoute::Host);
    assert!(
        rig.forwarder
            .denials()
            .since(caller, mark, &["unknown.kage.test".to_owned()])
            .is_some()
    );
    assert!(
        !rig.forwarder
            .meter()
            .unreached_since(caller, [("unknown.kage.test", 443)], began)
    );
    rig.stop().await;
}

#[tokio::test]
async fn a_plain_clients_credential_names_its_exit_and_nothing_else() {
    let mut rig = Rig::start(settings()).await;
    let shop = shop().await;
    rig.provider.route("shop.kage.test:443", *shop.address());
    let (exit, other) = (
        ProxyId::from_uuid(uuid::Uuid::from_u128(41)),
        ProxyId::from_uuid(uuid::Uuid::from_u128(42)),
    );
    rig.table.set_plain(
        PlainRoute::Pool(exit),
        Ok(Upstream::Proxy(rig.provider.endpoint())),
    );
    rig.table
        .set_plain(PlainRoute::Pool(other), Err(RouteRefusal::ProxyNotUsable));

    // The site's plain exit: through that proxy, with the provider's
    // credentials, counted toward the host for nobody.
    let credential = rig.plain_credential(PlainRoute::Pool(exit));
    let (mut client, head) = rig.tunnel_with(&credential, "shop.kage.test:443").await;
    assert_eq!(head, "HTTP/1.1 200 Connection established\r\n\r\n");
    client
        .send("GET /page HTTP/1.1\r\nHost: shop.kage.test\r\nConnection: close\r\n\r\n")
        .await;
    assert!(client.rest().await.ends_with("hello from the shop"));
    let tunnels = rig.provider.tunnels();
    assert_eq!(tunnels.len(), 1);
    assert_eq!(
        tunnels[0].header("proxy-authorization"),
        Some(basic(PROXY_USER, PROXY_PASS))
    );
    tokio::time::sleep(Duration::from_millis(100)).await;
    let counted = rig.forwarder.meter().drain();
    assert_eq!(counted.len(), 1, "{counted:?}");
    assert_eq!(
        (
            counted[0].persona,
            counted[0].egress,
            counted[0].domain.as_str()
        ),
        (None, Exit::Pool, "shop.kage.test")
    );

    // Another exit's token under this exit's name is no credential.
    let forged = basic(
        &PlainRoute::Pool(exit).username(),
        &rig.tokens.plain_token(PlainRoute::Pool(other)),
    );
    let (_client, head) = rig.tunnel_with(&forged, "shop.kage.test:443").await;
    assert!(head.starts_with("HTTP/1.1 407 "), "{head}");
    // Nor is a persona's token, nor a plain token under a persona's name.
    let as_persona = basic(&PlainRoute::Host.username(), &rig.tokens.token(id(0)));
    let (_client, head) = rig.tunnel_with(&as_persona, "shop.kage.test:443").await;
    assert!(head.starts_with("HTTP/1.1 407 "), "{head}");
    let as_plain = basic(
        &id(0).to_string(),
        &rig.tokens.plain_token(PlainRoute::Host),
    );
    let (_client, head) = rig.tunnel_with(&as_plain, "shop.kage.test:443").await;
    assert!(head.starts_with("HTTP/1.1 407 "), "{head}");

    // An exit that cannot carry traffic, and the host's connection where
    // the operator did not configure it, are refused.
    for route in [PlainRoute::Pool(other), PlainRoute::Host] {
        let credential = rig.plain_credential(route);
        let (_client, head) = rig.tunnel_with(&credential, "shop.kage.test:443").await;
        assert!(head.starts_with("HTTP/1.1 403 "), "{route:?}: {head}");
    }
    assert_eq!(rig.provider.tunnels().len(), 1);
    rig.stop().await;
}

/// A resolver over [`Names`] that counts its lookups and answers slowly
/// enough that connections asking at once meet the same lookup.
#[derive(Debug, Default)]
struct Counting {
    names: Names,
    lookups: Mutex<Vec<String>>,
}

#[async_trait]
impl HopResolver for Counting {
    async fn resolve(&self, host: &str) -> Result<Vec<IpAddr>, String> {
        self.lookups.lock().unwrap().push(host.to_owned());
        tokio::time::sleep(Duration::from_millis(50)).await;
        if host == "public.kage.test" {
            return Ok(vec![IpAddr::V4(Ipv4Addr::new(93, 184, 216, 34))]);
        }
        if host == "lan.kage.test" {
            return Ok(vec![IpAddr::V4(Ipv4Addr::new(10, 0, 0, 7))]);
        }
        self.names.resolve(host).await
    }
}

/// F57 (the security review's G1): under `security.resolve_on_host` the
/// forwarder looks up every name it relays through a proxy, the browsers'
/// tunnels and plain requests and every request of a kept connection, and
/// refuses one with an address in a denied range, or with none, before
/// the proxy is asked for it; the refusal is the guard's, kept for the
/// caller. Each name is looked up once while its answer is kept.
#[tokio::test]
async fn with_resolve_on_host_every_name_relayed_through_a_proxy_is_judged_by_its_addresses() {
    let resolver = Arc::new(Counting::default());
    let mut rig = Rig::start(ForwarderSettings {
        resolver: Arc::<Counting>::clone(&resolver),
        resolve_names: true,
        // Not for the pool: the host's own connection only.
        private_names: HashSet::from(["lan.kage.test".to_owned()]),
        ..settings()
    })
    .await;
    let shop = shop().await;
    rig.provider.route("public.kage.test:443", *shop.address());
    let mark = rig.forwarder.denials().mark();

    // A name of the operator's networks, one the cloud's metadata address,
    // one with a public and a private address, and one the host cannot
    // look up: never asked of the proxy.
    for authority in [
        "lan.kage.test:443",
        "metadata.kage.test:80",
        "mixed.kage.test:443",
        "unknown.kage.test:443",
    ] {
        let (mut client, head) = rig.tunnel(id(0), authority).await;
        assert_eq!(
            head, "HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\n\r\n",
            "{authority}"
        );
        assert_eq!(client.rest().await, "", "{authority}");
    }
    // A plain request for such a name gets no answer at all.
    let mut client = rig.client().await;
    client
        .send(&format!(
            "GET http://lan.kage.test/admin HTTP/1.1\r\nHost: lan.kage.test\r\nProxy-Authorization: {}\r\n\r\n",
            rig.credential(id(0))
        ))
        .await;
    assert_eq!(client.rest().await, "");
    assert_eq!(rig.provider.seen().len(), 0);

    // Each refusal is the guard's, kept for the caller it refused (F102):
    // an address in a denied range, and a name with no address (F98).
    let denials = rig.forwarder.denials();
    let of = |name: &str| denials.since(Caller::Persona(id(0)), mark, &[name.to_owned()]);
    for name in ["lan.kage.test", "metadata.kage.test", "mixed.kage.test"] {
        let denial = of(name).unwrap_or_else(|| panic!("{name} is kept"));
        assert!(denial.reason.contains("resolves to"), "{denial:?}");
    }
    let unknown = of("unknown.kage.test").expect("a name with no address is kept");
    assert!(unknown.reason.contains("unknown.kage.test"), "{unknown:?}");
    // Where nothing answered, a name with no address is no refusal, and one
    // with an address in a denied range is (F53).
    let where_silent = |name: &str| {
        let hosts = [name.to_owned()];
        denials.since_of(Caller::Persona(id(0)), mark, &hosts, &hosts)
    };
    assert_eq!(where_silent("unknown.kage.test"), None);
    assert!(where_silent("lan.kage.test").is_some());
    assert_eq!(
        denials.since(Caller::Persona(id(1)), mark, &["lan.kage.test".to_owned()]),
        None
    );

    // A public name passes, and connections that ask for it at once wait
    // for one lookup, which serves the next ones while it is kept.
    let at_once = tokio::join!(
        rig.tunnel(id(0), "public.kage.test:443"),
        rig.tunnel(id(0), "public.kage.test:443"),
        rig.tunnel(id(0), "public.kage.test:443"),
    );
    for (_client, head) in [at_once.0, at_once.1, at_once.2] {
        assert_eq!(head, "HTTP/1.1 200 Connection established\r\n\r\n");
    }
    let (_client, head) = rig.tunnel(id(0), "public.kage.test:443").await;
    assert_eq!(head, "HTTP/1.1 200 Connection established\r\n\r\n");
    let looked_up = |name: &str| {
        resolver
            .lookups
            .lock()
            .unwrap()
            .iter()
            .filter(|seen| *seen == name)
            .count()
    };
    assert_eq!(looked_up("public.kage.test"), 1);
    assert_eq!(looked_up("lan.kage.test"), 1, "kept, refused again");
    // A literal address is judged by the guard as it is: nothing to look up.
    rig.provider.route("93.184.216.34:443", *shop.address());
    let (_client, head) = rig.tunnel(id(0), "93.184.216.34:443").await;
    assert_eq!(head, "HTTP/1.1 200 Connection established\r\n\r\n");
    assert_eq!(resolver.lookups.lock().unwrap().len(), 5);

    // A later request of a kept plain connection is judged the same way.
    let provider = KeepAlive::start().await;
    rig.table.set(id(0), Ok(provider.endpoint()));
    let credential = rig.credential(id(0));
    let mut client = rig.client().await;
    client
        .send(&format!(
            "GET http://public.kage.test/a HTTP/1.1\r\nHost: public.kage.test\r\nProxy-Authorization: {credential}\r\n\r\n"
        ))
        .await;
    client.until("answer 1").await;
    let mark = rig.forwarder.denials().mark();
    client
        .send(&format!(
            "GET http://lan.kage.test/b HTTP/1.1\r\nHost: lan.kage.test\r\nProxy-Authorization: {credential}\r\n\r\n"
        ))
        .await;
    assert!(!client.rest().await.contains("HTTP/1.1"));
    assert_eq!(provider.seen.lock().unwrap().len(), 1);
    assert!(
        rig.forwarder
            .denials()
            .since(Caller::Persona(id(0)), mark, &["lan.kage.test".to_owned()])
            .is_some()
    );
    rig.stop().await;
}

/// A resolver whose first lookup of every name fails, as one that hiccups
/// or runs out of time does, and whose later lookups answer a public address.
#[derive(Debug, Default)]
struct FailsFirst {
    asked: Mutex<Vec<String>>,
}

#[async_trait]
impl HopResolver for FailsFirst {
    async fn resolve(&self, host: &str) -> Result<Vec<IpAddr>, String> {
        let mut asked = self.asked.lock().unwrap();
        let first = !asked.iter().any(|seen| seen == host);
        asked.push(host.to_owned());
        if first {
            return Err("the resolver did not answer".to_owned());
        }
        Ok(vec![IpAddr::V4(Ipv4Addr::new(93, 184, 216, 34))])
    }
}

/// A lookup that failed is the answer of the connection that asked, and of
/// nobody after it: the next connection to the name asks again at once and
/// is let through, while an answer with addresses is kept (F57).
#[tokio::test]
async fn a_lookup_that_failed_is_asked_again_by_the_next_connection() {
    let resolver = Arc::new(FailsFirst::default());
    let mut rig = Rig::start(ForwarderSettings {
        resolver: Arc::<FailsFirst>::clone(&resolver),
        resolve_names: true,
        ..settings()
    })
    .await;
    let shop = shop().await;
    rig.provider.route("flaky.kage.test:443", *shop.address());
    let mark = rig.forwarder.denials().mark();

    // The first connection meets the failed lookup: no address, refused.
    let (mut client, head) = rig.tunnel(id(0), "flaky.kage.test:443").await;
    assert_eq!(head, "HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\n\r\n");
    assert_eq!(client.rest().await, "");
    assert!(
        rig.forwarder
            .denials()
            .since(
                Caller::Persona(id(0)),
                mark,
                &["flaky.kage.test".to_owned()]
            )
            .is_some()
    );
    assert_eq!(rig.provider.seen().len(), 0);

    // The next one asks again, gets the answer, and goes through; the
    // answer is kept for the one after it.
    for _ in 0..2 {
        let (_client, head) = rig.tunnel(id(0), "flaky.kage.test:443").await;
        assert_eq!(head, "HTTP/1.1 200 Connection established\r\n\r\n");
    }
    assert_eq!(resolver.asked.lock().unwrap().len(), 2);
    rig.stop().await;
}

/// Without the setting the proxy resolves: the forwarder looks nothing up
/// for a route through the pool.
#[tokio::test]
async fn without_resolve_on_host_the_pool_looks_up_no_name() {
    let resolver = Arc::new(Counting::default());
    let mut rig = Rig::start(ForwarderSettings {
        resolver: Arc::<Counting>::clone(&resolver),
        ..settings()
    })
    .await;
    let shop = shop().await;
    rig.provider.route("lan.kage.test:443", *shop.address());
    let (_client, head) = rig.tunnel(id(0), "lan.kage.test:443").await;
    assert_eq!(head, "HTTP/1.1 200 Connection established\r\n\r\n");
    assert_eq!(resolver.lookups.lock().unwrap().len(), 0);
    rig.stop().await;
}

#[test]
fn the_settings_come_from_the_configuration() {
    let mut config = config(&[
        ("KAGE__FORWARDER__ADVERTISE", "http://kage-host:9911"),
        ("KAGE__FORWARDER__CONNECT_TIMEOUT", "7s"),
        ("KAGE__FORWARDER__IDLE_TIMEOUT", "2m"),
        ("KAGE__FORWARDER__MAX_CONNECTIONS", "12"),
        ("KAGE__SELFTEST__HTTP__ECHO_URL", "https://Echo:8443/"),
    ]);
    config.egress.direct.private_names = vec!["Fixture.Kage.Test.".to_owned()];
    // The list is for the host's own connection (F613).
    let pool = ForwarderSettings::from_config(&config);
    assert_eq!(pool.private_names, HashSet::new());
    config.egress.mode = kage_core::config::EgressMode::Direct;

    let settings = ForwarderSettings::from_config(&config);

    assert_eq!(settings.advertised, ("kage-host".to_owned(), 9911));
    assert_eq!(settings.connect_timeout, Duration::from_secs(7));
    assert_eq!(settings.idle_timeout, Duration::from_mins(2));
    assert_eq!(settings.max_connections, 12);
    assert!(settings.operator_hosts.contains(&("echo".to_owned(), 8443)));
    // A listed name in any spelling is its lower-case form.
    assert_eq!(
        settings.private_names,
        HashSet::from(["fixture.kage.test".to_owned()])
    );
    // The proxy resolves unless the operator asks the host to (F57).
    assert!(!settings.resolve_names);
    config.security.resolve_on_host = true;
    assert!(ForwarderSettings::from_config(&config).resolve_names);
}

/// A resolver for proxies given by name: one name never answers, as a
/// stopped container's name did in the QA world, and another is found.
#[derive(Debug, Default)]
struct ProxyNames {
    asked: Mutex<Vec<String>>,
}

#[async_trait]
impl HopResolver for ProxyNames {
    async fn resolve(&self, host: &str) -> Result<Vec<IpAddr>, String> {
        self.asked.lock().unwrap().push(host.to_owned());
        if host == "stopped-proxy.kage.test" {
            std::future::pending::<()>().await;
        }
        Ok(vec![IpAddr::V4(Ipv4Addr::LOCALHOST)])
    }
}

/// F159: an attempt through a proxy nobody answers for fails within
/// seconds. The lookup of a proxy's name is bounded (five seconds), and a
/// proxy that could not be reached is refused at once for a short while,
/// so that the tunnel a browser asks for again at once costs nothing; a
/// proxy found by its name is relayed through as before.
#[tokio::test]
async fn a_proxy_that_cannot_be_reached_fails_within_seconds_and_once() {
    let names = Arc::new(ProxyNames::default());
    let mut rig = Rig::start(ForwarderSettings {
        resolver: Arc::<ProxyNames>::clone(&names),
        ..settings()
    })
    .await;
    let shop = shop().await;
    rig.provider.route("shop.kage.test:443", *shop.address());
    let mut stopped = rig.provider.endpoint();
    stopped.host = "stopped-proxy.kage.test".to_owned();
    rig.table.set(id(1), Ok(stopped));

    // The first try waits for the lookup's bound, not for ever.
    let started = std::time::Instant::now();
    let mut raw = TcpStream::connect(rig.forwarder.local_addr())
        .await
        .unwrap();
    raw.write_all(
        format!(
            "CONNECT shop.kage.test:443 HTTP/1.1\r\nHost: shop.kage.test:443\r\nProxy-Authorization: {}\r\n\r\n",
            rig.credential(id(1))
        )
        .as_bytes(),
    )
    .await
    .unwrap();
    let mut answer = Vec::new();
    let mut chunk = [0_u8; 1024];
    while !answer.windows(4).any(|window| window == b"\r\n\r\n") {
        let read = tokio::time::timeout(Duration::from_secs(10), raw.read(&mut chunk))
            .await
            .expect("an answer within ten seconds")
            .unwrap();
        if read == 0 {
            break;
        }
        answer.extend_from_slice(&chunk[..read]);
    }
    let took = started.elapsed();
    let head = String::from_utf8_lossy(&answer).into_owned();
    assert!(head.starts_with("HTTP/1.1 403 "), "{head}");
    assert!(
        took >= Duration::from_millis(4500) && took < Duration::from_secs(8),
        "{took:?}"
    );

    // The tunnel asked for again at once is refused at once, with no
    // second lookup.
    let started = std::time::Instant::now();
    let (_client, head) = rig.tunnel(id(1), "shop.kage.test:443").await;
    assert!(head.starts_with("HTTP/1.1 403 "), "{head}");
    assert!(
        started.elapsed() < Duration::from_secs(1),
        "{:?}",
        started.elapsed()
    );
    assert_eq!(names.asked.lock().unwrap().len(), 1);
    assert_eq!(rig.provider.seen().len(), 0);

    // A proxy found by its name is relayed through.
    let mut by_name = rig.provider.endpoint();
    by_name.host = "proxy.kage.test".to_owned();
    rig.table.set(id(2), Ok(by_name));
    let (_client, head) = rig.tunnel(id(2), "shop.kage.test:443").await;
    assert_eq!(head, "HTTP/1.1 200 Connection established\r\n\r\n");
    assert_eq!(
        *names.asked.lock().unwrap(),
        ["stopped-proxy.kage.test", "proxy.kage.test"]
    );
    rig.stop().await;
}

/// G5 and F181: the proxy is asked for the target the guard checked, never
/// for the client's own text: the authority of a tunnel and the URL of a
/// plain request in the forms the forwarder read and judged, a host's one
/// trailing dot dropped as the name's own (ssrf-05: the proxy was asked
/// for `name.:port`, a name it does not relay).
#[tokio::test]
async fn the_proxy_is_asked_for_the_target_the_guard_checked() {
    let mut rig = Rig::start(settings()).await;
    let shop = shop().await;
    rig.provider.route("shop.kage.test:443", *shop.address());
    rig.provider.route("shop.kage.test:80", *shop.address());

    let (_client, head) = rig.tunnel(id(0), "Shop.Kage.Test.:443").await;
    assert_eq!(head, "HTTP/1.1 200 Connection established\r\n\r\n");
    let tunnels = rig.provider.tunnels();
    assert_eq!(tunnels.len(), 1);
    assert_eq!(tunnels[0].target, "shop.kage.test:443");
    assert!(
        tunnels[0]
            .head
            .starts_with("CONNECT shop.kage.test:443 HTTP/1.1\r\n"),
        "{}",
        tunnels[0].head
    );

    let mut client = rig.client().await;
    client
        .send(&format!(
            "GET http://SHOP.kage.test.:80/a/../page#top HTTP/1.1\r\nHost: shop.kage.test.\r\n\
             Proxy-Authorization: {}\r\nConnection: close\r\n\r\n",
            rig.credential(id(0))
        ))
        .await;
    let answer = client.rest().await;
    assert!(answer.starts_with("HTTP/1.1 200 OK"), "{answer}");
    let plain = rig.provider.plain();
    assert_eq!(plain.len(), 1);
    assert_eq!(plain[0].target, "http://shop.kage.test/page");
    // The header lines go on as the client wrote them.
    assert!(
        plain[0]
            .head
            .starts_with("GET http://shop.kage.test/page HTTP/1.1\r\nHost: shop.kage.test.\r\n"),
        "{}",
        plain[0].head
    );
    rig.stop().await;
}

/// F181 (QA round two's ssrf-05): under `egress.mode: direct` a hop to a
/// listed private name spelled with its one trailing dot is that name: the
/// forwarder matches `egress.direct.private_names` without the dot and
/// reaches it, as it reaches the name without one.
#[tokio::test]
async fn a_listed_private_names_trailing_dot_is_the_same_name() {
    let mut rig = Rig::start(ForwarderSettings {
        private_names: HashSet::from(["shop.kage.test".to_owned()]),
        ..settings()
    })
    .await;
    rig.table.set_plain(PlainRoute::Host, Ok(Upstream::Direct));
    rig.table.set_direct(id(1));
    let shop = shop().await;
    let port = shop.address().port();
    let host = rig.plain_credential(PlainRoute::Host);
    let mark = rig.forwarder.denials().mark();

    for credential in [host.clone(), rig.credential(id(1))] {
        let (mut client, head) = rig
            .tunnel_with(&credential, &format!("shop.kage.test.:{port}"))
            .await;
        assert_eq!(head, "HTTP/1.1 200 Connection established\r\n\r\n");
        client
            .send("GET /page HTTP/1.1\r\nHost: shop.kage.test\r\nConnection: close\r\n\r\n")
            .await;
        assert!(client.rest().await.ends_with("hello from the shop"));
    }
    let mut client = rig.client().await;
    client
        .send(&format!(
            "GET http://shop.kage.test.:{port}/page HTTP/1.1\r\nHost: shop.kage.test.:{port}\r\n\
             Proxy-Authorization: {host}\r\nConnection: close\r\n\r\n"
        ))
        .await;
    let answer = client.rest().await;
    assert!(answer.ends_with("hello from the shop"), "{answer}");
    assert_eq!(
        rig.forwarder.denials().since(
            Caller::Plain(PlainRoute::Host),
            mark,
            &["shop.kage.test".to_owned()]
        ),
        None
    );
    // A name not listed is still refused, with the dot or without.
    let (_client, head) = rig
        .tunnel_with(&host, &format!("other.kage.test.:{port}"))
        .await;
    assert_eq!(head, "HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\n\r\n");
    rig.stop().await;
}

/// A listener whose accept queue is full and that never accepts: the
/// kernel drops every further SYN, as a proxy that is gone behind a
/// firewall does. Linux only: other systems answer a full queue with a
/// reset.
#[cfg(target_os = "linux")]
async fn a_proxy_that_drops_the_syn() -> (SocketAddr, TcpListener, Vec<TcpStream>) {
    let socket = tokio::net::TcpSocket::new_v4().unwrap();
    socket.bind("127.0.0.1:0".parse().unwrap()).unwrap();
    let listener = socket.listen(1).unwrap();
    let address = listener.local_addr().unwrap();
    let mut held = Vec::new();
    for _ in 0..16 {
        match tokio::time::timeout(Duration::from_millis(300), TcpStream::connect(address)).await {
            Ok(Ok(stream)) => held.push(stream),
            // The queue is full: this SYN was dropped.
            _ => return (address, listener, held),
        }
    }
    unreachable!("the accept queue never filled");
}

/// F197 (F159's rest): a proxy that drops the SYN costs the bound of the
/// connection to a proxy (`PROXY_CONNECT_TIMEOUT`, 5 s), not the whole
/// `forwarder.connect_timeout`, and is then refused at once.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_proxy_that_drops_the_syn_fails_within_seconds_and_once() {
    let mut rig = Rig::start(ForwarderSettings {
        connect_timeout: Duration::from_secs(20),
        ..settings()
    })
    .await;
    let (address, _listener, _held) = a_proxy_that_drops_the_syn().await;
    let mut silent = rig.provider.endpoint();
    silent.host = address.ip().to_string();
    silent.port = address.port();
    rig.table.set(id(1), Ok(silent));

    // The first try waits for the bound; the client's own reads wait
    // three seconds only.
    let started = std::time::Instant::now();
    let mut raw = TcpStream::connect(rig.forwarder.local_addr())
        .await
        .unwrap();
    raw.write_all(
        format!(
            "CONNECT shop.kage.test:443 HTTP/1.1\r\nHost: shop.kage.test:443\r\nProxy-Authorization: {}\r\n\r\n",
            rig.credential(id(1))
        )
        .as_bytes(),
    )
    .await
    .unwrap();
    let mut answer = Vec::new();
    let mut chunk = [0_u8; 1024];
    while !answer.windows(4).any(|window| window == b"\r\n\r\n") {
        let read = tokio::time::timeout(Duration::from_secs(15), raw.read(&mut chunk))
            .await
            .expect("an answer within fifteen seconds")
            .unwrap();
        if read == 0 {
            break;
        }
        answer.extend_from_slice(&chunk[..read]);
    }
    let took = started.elapsed();
    let head = String::from_utf8_lossy(&answer).into_owned();
    assert!(head.starts_with("HTTP/1.1 403 "), "{head}");
    assert_eq!(
        kage_scheduler::forwarder::PROXY_CONNECT_TIMEOUT,
        Duration::from_secs(5)
    );
    assert!(
        took >= Duration::from_millis(4500) && took < Duration::from_secs(8),
        "{took:?}"
    );
    // The connection was the proxy's failure, noted for the persona.
    assert!(rig.forwarder.meter().unrelayed_since(
        Caller::Persona(id(1)),
        [("shop.kage.test", 443)],
        tokio::time::Instant::now() - took,
    ));
    // Asked again at once: refused at once.
    let started = std::time::Instant::now();
    let (_client, head) = rig.tunnel(id(1), "shop.kage.test:443").await;
    assert!(head.starts_with("HTTP/1.1 403 "), "{head}");
    assert!(
        started.elapsed() < Duration::from_secs(1),
        "{:?}",
        started.elapsed()
    );
    rig.stop().await;
}

/// Every name is this machine.
#[derive(Debug)]
struct AllHere;

#[async_trait]
impl HopResolver for AllHere {
    async fn resolve(&self, _: &str) -> Result<Vec<IpAddr>, String> {
        Ok(vec![IpAddr::V4(Ipv4Addr::LOCALHOST)])
    }
}

/// F613: a name of the operator's own network that no public site has is
/// relayed from the host's own connection when it is listed, for a plain
/// client and for a host persona's browser; a name beside it or under it is
/// not, and through a proxy none is, listed or not.
#[tokio::test]
async fn a_listed_name_no_public_site_has_is_relayed_without_a_proxy_only() {
    let mut rig = Rig::start(ForwarderSettings {
        private_names: ["nas.home.arpa", "printer", "localhost"]
            .map(str::to_owned)
            .into(),
        resolver: Arc::new(AllHere),
        ..settings()
    })
    .await;
    rig.table.set_plain(PlainRoute::Host, Ok(Upstream::Direct));
    rig.table.set_direct(id(1));
    let shop = shop().await;
    let port = shop.address().port();
    let host = rig.plain_credential(PlainRoute::Host);
    let mark = rig.forwarder.denials().mark();

    for credential in [host.clone(), rig.credential(id(1))] {
        for listed in ["nas.home.arpa", "NAS.home.arpa.", "printer"] {
            let (mut client, head) = rig
                .tunnel_with(&credential, &format!("{listed}:{port}"))
                .await;
            assert_eq!(
                head, "HTTP/1.1 200 Connection established\r\n\r\n",
                "{listed}"
            );
            client
                .send("GET /page HTTP/1.1\r\nHost: nas.home.arpa\r\nConnection: close\r\n\r\n")
                .await;
            assert!(client.rest().await.ends_with("hello from the shop"));
        }
        for near in ["tv.home.arpa", "disk.nas.home.arpa", "nas", "localhost"] {
            let (_client, head) = rig
                .tunnel_with(&credential, &format!("{near}:{port}"))
                .await;
            assert!(head.starts_with("HTTP/1.1 403 "), "{near}: {head}");
        }
    }
    let denied = rig.forwarder.denials().since(
        Caller::Plain(PlainRoute::Host),
        mark,
        &["tv.home.arpa".to_owned()],
    );
    assert!(denied.is_some());

    // Persona 0 leaves through a proxy: it is not asked for a listed name.
    for listed in ["nas.home.arpa", "printer"] {
        let (_client, head) = rig.tunnel(id(0), &format!("{listed}:{port}")).await;
        assert!(head.starts_with("HTTP/1.1 403 "), "{listed}: {head}");
        let denied =
            rig.forwarder
                .denials()
                .since(Caller::Persona(id(0)), mark, &[listed.to_owned()]);
        assert!(denied.is_some(), "{listed}");
    }
    assert_eq!(rig.provider.seen().len(), 0);
    rig.stop().await;
}
