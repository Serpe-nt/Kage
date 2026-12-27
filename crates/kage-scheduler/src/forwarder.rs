//! The forwarder (follow-up F10): the one proxy every persona's browser
//! and http client is given.
//!
//! A client connects with a credential that only names its persona. The
//! forwarder looks up that persona's own proxy, connects to it and nowhere
//! else, adds the provider's credentials, relays, and counts every byte in
//! both directions. So the provider's credentials never enter a browser or
//! a sidecar container, the bytes are counted where the budget lives, and
//! what must not be sent is stopped where it would pass:
//!
//! - **Whose proxy.** The credential is the persona's id and a token made
//!   from the master key, so it is the same after a restart and names
//!   exactly one persona. A persona that is unknown, retired or cooling,
//!   or whose proxy cannot carry traffic, is refused, and an attempt that
//!   ended at it is told so ([`Meter::note_persona_gone`]). One that cools
//!   until a self-test passes is relayed, for that test (F682). One that an
//!   operator retired or replaced ends the page it reads: it is relayed
//!   still, its browser until that is closed ([`Egress::disown_browser`],
//!   F674). A context that outlived its persona can never leave through
//!   another one's address. Nor does the browser of a persona whose
//!   context this process does not own ([`ForwarderEgress::own_browser`]):
//!   a browser that a process killed while it read a page left open in a
//!   sidecar holds a credential still good after the restart, and its
//!   navigation would leave through the new process's forwarder (QA round
//!   four's lock-05, F241). A browser's token differs from its http client's, which is
//!   relayed always: an http client lives in this process only.
//! - **Where to.** `CONNECT host:port` and absolute-form `http://`
//!   requests only, and never to a target the SSRF guard refuses:
//!   loopback, private, link-local and metadata addresses, local names,
//!   port 0, credentials in the URL. The browsers send loopback through
//!   their proxy, so this is the last line between a page's redirect and
//!   the compose network. The operator's own self-test hosts are the one
//!   exception, by name and port.
//! - **Whether at all.** While a leak is on record, or the bandwidth
//!   budget is used up, no new connection is relayed: a browser's own
//!   background traffic stops too.
//!
//! A refusal looks like a network that does not answer, not like a proxy
//! with a name: a refused tunnel gets a bare `403`, which a browser turns
//! into a failed connection, and a refused plain request is closed without
//! an answer, so that no page ever reads a response that Kage wrote.
//!
//! Targets see none of this: TLS is end to end, and the connection they
//! see is the exit's.
//!
//! Since 2.0 (spec §25) two more kinds of route pass here:
//!
//! - **A plain client** (level 0) presents a credential that names no
//!   persona, only its exit: `plain-host`, or `plain-<proxy id>` for the
//!   one proxy of the pool that is the site's plain exit. Its bytes belong
//!   to no persona and count toward the host they went to.
//! - **No upstream.** A route to the host's own connection (a host persona
//!   under `egress.mode: direct`, or a plain client under
//!   `egress.plain: host`) has no proxy to resolve names: the forwarder
//!   resolves the target itself, refuses it when any of its addresses lies
//!   in a range the guard refuses (unless the operator named it in
//!   `egress.direct.private_names`; link-local, metadata and multicast
//!   addresses are refused for every name), connects to an address it
//!   checked and to no other, answers a `CONNECT` itself and sends an
//!   absolute-form request on in origin form. The stops of the pool (a
//!   leak, the provider's budget) do not hold it: it uses neither.
//!
//! Under `security.resolve_on_host` (F57, the security review's G1) every
//! name relayed through a proxy is looked up here too, as the http path
//! looks up its hops: a name with an address in a range the guard refuses,
//! or with no address the host can find, is refused before the proxy is
//! asked for it, and the refusal is kept for the caller like any other of
//! the guard's. The proxy resolves the name again where it connects (G2,
//! accepted). Each name is looked up once while its answer is kept
//! ([`NAME_KEPT`]); a page's many connections to one host wait for the
//! one lookup.

use std::collections::{HashMap, HashSet, VecDeque};
use std::fmt;
use std::future::Future;
use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use async_trait::async_trait;
use hmac::{Hmac, KeyInit, Mac};
use kage_core::domain::{Exit, IDLE_DOMAIN, Persona, ProxyEndpoint, ProxyScheme};
use kage_core::ids::{PersonaId, ProxyId};
use kage_core::secret::Secret;
use kage_core::ssrf::{DeniedRange, SsrfPolicy, check_url, classify_ip};
use kage_http::HopResolver;
use kage_persona::{Egress, Via};
use sha2::Sha256;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Semaphore, watch};
use tokio::time::Instant;
use url::Url;
use uuid::Uuid;

/// The guard of a target's URL that a proxy is asked for. A page may load
/// from a public address by number; what the guard refuses by range is
/// refused here too. Whether a request may *name* an address is decided
/// where requests are accepted.
static THROUGH_PROXY: SsrfPolicy = SsrfPolicy::new(true);

/// The longest request or response head the forwarder reads.
const HEAD_LIMIT: usize = 32 * 1024;

/// What a client hears once its tunnel is open, whoever opened it. Firefox
/// counts these bytes with the first answer that comes through the tunnel,
/// and its sidecar takes as many off to know whether that came whole
/// (`TUNNEL_OPENED` in `engine-firefox`'s `cut-answers.ts`; F645).
const TUNNEL_OPENED: &[u8; 39] = b"HTTP/1.1 200 Connection established\r\n\r\n";

/// How long a client may take to send its request head.
const HEAD_TIMEOUT: Duration = Duration::from_secs(30);

/// Bytes read at once while relaying.
const CHUNK: usize = 16 * 1024;

/// How long a client whose answer broke off may still read what had come of
/// it before its connection is reset too: a reset drops what the client has
/// not taken yet (F641).
const RESET_GRACE: Duration = Duration::from_millis(250);

/// What the token of a persona's browser is made from, besides the key.
/// The same since 1.x: it is part of what opened a context in a sidecar,
/// and a context is taken up after a restart or an upgrade only when it
/// was opened with the same.
const TOKEN_LABEL: &[u8] = b"kage-forwarder-token-v1";

/// What the token of a persona's http client is made from, besides the
/// key: another than its browser's, so that the forwarder tells the two
/// apart (F241). It never leaves the process.
const HTTP_TOKEN_LABEL: &[u8] = b"kage-forwarder-http-token-v1";

/// What the token of a plain client's exit is made from, besides the key.
const PLAIN_TOKEN_LABEL: &[u8] = b"kage-forwarder-plain-token-v1";

/// The user name of a plain client begins with this. Never a colon: a
/// Basic credential ends its user name at the first one.
const PLAIN_PREFIX: &str = "plain-";

/// Hexadecimal characters of a token: 128 bits.
const TOKEN_CHARS: usize = 32;

/// How long the forwarder keeps the answer of a name it looked up (F57).
/// The system's resolver does not say a name's TTL, so the forwarder keeps
/// every answer for less than a browser keeps one in its own host cache (a
/// minute in Chromium) and leaves longer caching to the resolver beneath
/// it, which honours the TTL. The answer decides what the forwarder lets
/// through, never where a proxy connects: the proxy resolves again (G2).
/// Only an answer with addresses is kept: a lookup that failed or found no
/// address is asked again by the next connection.
pub const NAME_KEPT: Duration = Duration::from_secs(30);

/// How many names' answers are kept at most.
const NAMES_KEPT: usize = 4096;

/// How long one lookup may take; a name without an answer by then has no
/// address.
const LOOKUP_TIMEOUT: Duration = Duration::from_secs(5);

/// How long the connection to a proxy itself may take, within
/// `forwarder.connect_timeout` (F197). One round trip to a provider's
/// gateway takes far less; a proxy that drops the SYN cost the whole
/// connect timeout (20 s) before F159's immediate refusals began. The
/// connect timeout still bounds the proxy's answer to a `CONNECT`, which
/// waits for the exit to reach the target.
pub const PROXY_CONNECT_TIMEOUT: Duration = Duration::from_secs(5);

/// How long a proxy that could not be reached is refused at once, without
/// another try (F159). A browser asks for its tunnel again at once, and
/// each try of a proxy that is gone cost a name lookup and the connect
/// timeout: 40 s per attempt in the QA world. Short, so that a proxy that
/// is back is tried again within seconds; the pool's probes never go
/// through the forwarder and are not held by it.
pub const UNREACHABLE_KEPT: Duration = Duration::from_secs(15);

/// How long a forwarder that stops waits for the connections under way to
/// end (F251). Each stops reading its client and reads what its proxy still
/// sends until the proxy is done, so that every byte a proxy sent for Kage
/// is counted, as the provider counts it: a proxy's answer to a `CONNECT`
/// that was on its way was lost when the connection was dropped at once.
/// What is still open at the end of this is dropped.
pub const DRAIN_WITHIN: Duration = Duration::from_secs(2);

/// How often the refusal of one persona's browser whose context this
/// process does not own is logged at `info` (F241); between, at `debug`.
pub const NOT_OWNED_LOGGED_EVERY: Duration = Duration::from_mins(1);

/// Where a plain client's traffic leaves (spec §25): the host's own
/// connection, or the one proxy of the pool that is a site's plain exit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PlainRoute {
    /// The host's own connection.
    Host,
    /// This proxy of the pool.
    Pool(ProxyId),
}

impl PlainRoute {
    /// The user name a plain client of this route presents.
    pub fn username(self) -> String {
        match self {
            Self::Host => format!("{PLAIN_PREFIX}host"),
            Self::Pool(proxy) => format!("{PLAIN_PREFIX}{}", proxy.as_uuid()),
        }
    }

    fn parse(rest: &str) -> Option<Self> {
        if rest == "host" {
            return Some(Self::Host);
        }
        Uuid::parse_str(rest)
            .ok()
            .map(|uuid| Self::Pool(ProxyId::from_uuid(uuid)))
    }

    /// The connection the route's bytes leave through.
    pub const fn exit(self) -> Exit {
        match self {
            Self::Host => Exit::Host,
            Self::Pool(_) => Exit::Pool,
        }
    }
}

/// Who presented a credential to the forwarder.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Caller {
    /// A persona's browser or http client.
    Persona(PersonaId),
    /// A plain client of level 0, by its exit.
    Plain(PlainRoute),
}

impl Caller {
    /// The persona, when it is one's.
    pub const fn persona(self) -> Option<PersonaId> {
        match self {
            Self::Persona(persona) => Some(persona),
            Self::Plain(_) => None,
        }
    }
}

/// Logs F211's refusal of a credential that names a caller under the
/// fields every other line uses for it: `persona` with the persona's id,
/// `proxy` with a plain client's proxy, `plain` `host` for the host's own
/// connection. Never the Debug form of an `Option` (`Some(PersonaId(..))`,
/// `None`), which no search by id finds (QA round four, guard-01); never
/// the token.
fn log_credential_refused(claimed: Caller, host: &str, port: u16) {
    const MESSAGE: &str = "the forwarder refused a credential that names a caller";
    match claimed {
        Caller::Persona(persona) => tracing::info!(persona = %persona, host, port, "{MESSAGE}"),
        Caller::Plain(PlainRoute::Pool(proxy)) => {
            tracing::info!(proxy = %proxy, host, port, "{MESSAGE}");
        }
        Caller::Plain(PlainRoute::Host) => tracing::info!(plain = "host", host, port, "{MESSAGE}"),
    }
}

// --- Credentials -----------------------------------------------------------

/// Makes and checks the credential a persona's clients present to the
/// forwarder: the persona's id and a token only this installation can
/// make.
#[derive(Clone)]
pub struct Tokens {
    key: [u8; 32],
}

impl fmt::Debug for Tokens {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Tokens(..)")
    }
}

fn hex(bytes: &[u8]) -> String {
    use fmt::Write as _;

    let mut text = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        // Writing to a String cannot fail.
        let _ = write!(text, "{byte:02x}");
    }
    text
}

impl Tokens {
    /// Tokens under a key derived from the master key, so that the master
    /// key itself signs nothing.
    pub fn new(master_key: &[u8; 32]) -> Self {
        let mut key = [0_u8; 32];
        if let Ok(mut mac) = Hmac::<Sha256>::new_from_slice(master_key) {
            mac.update(b"kage-forwarder-key-v1");
            key.copy_from_slice(&mac.finalize().into_bytes());
        }
        Self { key }
    }

    /// The token of a persona's browser.
    pub fn token(&self, persona: PersonaId) -> String {
        self.persona_token(TOKEN_LABEL, persona)
    }

    /// The token of a persona's http client (F241).
    pub fn http_token(&self, persona: PersonaId) -> String {
        self.persona_token(HTTP_TOKEN_LABEL, persona)
    }

    fn persona_token(&self, label: &[u8], persona: PersonaId) -> String {
        let mut text = Hmac::<Sha256>::new_from_slice(&self.key).map_or_else(
            |_| String::new(),
            |mut mac| {
                mac.update(label);
                mac.update(persona.as_uuid().as_bytes());
                hex(&mac.finalize().into_bytes())
            },
        );
        text.truncate(TOKEN_CHARS);
        text
    }

    /// The token of a plain client's exit.
    pub fn plain_token(&self, route: PlainRoute) -> String {
        let mut text = Hmac::<Sha256>::new_from_slice(&self.key).map_or_else(
            |_| String::new(),
            |mut mac| {
                mac.update(PLAIN_TOKEN_LABEL);
                match route {
                    PlainRoute::Host => mac.update(b"host"),
                    PlainRoute::Pool(proxy) => mac.update(proxy.as_uuid().as_bytes()),
                }
                hex(&mac.finalize().into_bytes())
            },
        );
        text.truncate(TOKEN_CHARS);
        text
    }

    /// The persona a credential names, when the token is that persona's.
    pub fn verify(&self, username: &str, password: &str) -> Option<PersonaId> {
        match self.verify_caller(username, password)? {
            Caller::Persona(persona) => Some(persona),
            Caller::Plain(_) => None,
        }
    }

    /// Who a credential's user name names, whatever its token: a persona
    /// or a plain client's exit. Not a proof of anything: only for noting
    /// whose connection the forwarder refused a credential of (F211).
    pub fn claimed(username: &str) -> Option<Caller> {
        if let Some(rest) = username.strip_prefix(PLAIN_PREFIX) {
            return PlainRoute::parse(rest).map(Caller::Plain);
        }
        let persona = PersonaId::from_uuid(Uuid::parse_str(username).ok()?);
        Some(Caller::Persona(persona))
    }

    /// Who a credential names: a persona or a plain client's exit, when the
    /// token is theirs.
    pub fn verify_caller(&self, username: &str, password: &str) -> Option<Caller> {
        self.verify_client(username, password)
            .map(|(caller, _)| caller)
    }

    /// Who a credential names and which of its clients presents it.
    fn verify_client(&self, username: &str, password: &str) -> Option<(Caller, Client)> {
        let caller = Self::claimed(username)?;
        match caller {
            Caller::Plain(route) => {
                same(&self.plain_token(route), password).then_some((caller, Client::Plain))
            }
            Caller::Persona(persona) => {
                if same(&self.token(persona), password) {
                    Some((caller, Client::Browser))
                } else if same(&self.http_token(persona), password) {
                    Some((caller, Client::Http))
                } else {
                    None
                }
            }
        }
    }
}

/// Whether a token is the one expected, compared without stopping at the
/// first difference.
fn same(expected: &str, password: &str) -> bool {
    !expected.is_empty()
        && expected.len() == password.len()
        && expected
            .bytes()
            .zip(password.bytes())
            .fold(0_u8, |difference, (a, b)| difference | (a ^ b))
            == 0
}

/// Which client of a caller presents its credential.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Client {
    /// A persona's browser, in a sidecar: what this process opened, or a
    /// context another process left open (F241).
    Browser,
    /// A persona's http client: in this process only.
    Http,
    /// A plain client of level 0: in this process only.
    Plain,
}

/// Hands every persona the forwarder as its proxy, under the persona's own
/// credential.
#[derive(Debug, Clone)]
pub struct ForwarderEgress {
    tokens: Arc<Tokens>,
    /// The personas whose browser context this process owns, shared with
    /// the forwarder.
    owned: Arc<Owned>,
    /// The forwarder as the sidecars reach it.
    advertised: (String, u16),
    /// The forwarder as this process reaches it.
    local: SocketAddr,
}

impl ForwarderEgress {
    /// The forwarder as this process's plain client reaches it, under the
    /// credential of `route`. The endpoint's id is the route's proxy, or
    /// the nil id for the host.
    pub fn plain_endpoint(&self, route: PlainRoute) -> ProxyEndpoint {
        let id = match route {
            PlainRoute::Host => ProxyId::from_uuid(Uuid::nil()),
            PlainRoute::Pool(proxy) => proxy,
        };
        ProxyEndpoint {
            id,
            host: self.local.ip().to_string(),
            port: self.local.port(),
            username: Secret::new(route.username()),
            password: Secret::new(self.tokens.plain_token(route)),
            scheme: ProxyScheme::Http,
        }
    }
}

impl ForwarderEgress {
    /// The forwarder as a client that leaves `via` reaches it, under the
    /// credential of `persona`, for the proxy `upstream`: what a persona's
    /// browser or http client is handed, and what the stand-in of a proxy's
    /// self-test is handed (F105), which has an id and no persona row. A
    /// browser's and an http client's credential differ in their token.
    ///
    /// A browser's traffic is relayed only once this process owns its
    /// context ([`Self::own_browser`], F241); an http client's always.
    pub fn endpoint_for(&self, persona: PersonaId, upstream: ProxyId, via: Via) -> ProxyEndpoint {
        let (host, port, password) = match via {
            Via::Browser => (
                self.advertised.0.clone(),
                self.advertised.1,
                self.tokens.token(persona),
            ),
            Via::Http => (
                self.local.ip().to_string(),
                self.local.port(),
                self.tokens.http_token(persona),
            ),
        };
        ProxyEndpoint {
            id: upstream,
            host,
            port,
            username: Secret::new(persona.to_string()),
            password: Secret::new(password),
            scheme: ProxyScheme::Http,
        }
    }

    /// This process owns `persona`'s browser context: the forwarder relays
    /// its browser from now on (F241).
    pub fn own_browser(&self, persona: PersonaId) {
        self.owned.own(persona);
    }

    /// Whether this process owns `persona`'s browser context.
    pub fn owns_browser(&self, persona: PersonaId) -> bool {
        self.owned.contains(persona)
    }
}

impl Egress for ForwarderEgress {
    fn endpoint(&self, persona: &Persona, upstream: &ProxyEndpoint, via: Via) -> ProxyEndpoint {
        self.endpoint_for(persona.id, upstream.id, via)
    }

    fn own_browser(&self, persona: PersonaId) {
        Self::own_browser(self, persona);
    }

    fn disown_browser(&self, persona: PersonaId) {
        self.owned.disown(persona);
    }

    fn owns_browser(&self, persona: PersonaId) -> bool {
        Self::owns_browser(self, persona)
    }
}

/// When something was last logged loud of each persona.
#[derive(Debug, Default)]
struct Loud(Mutex<HashMap<PersonaId, Instant>>);

impl Loud {
    /// Whether this is the first time within `every` for `persona`; then
    /// it is the time of the persona's last.
    fn first_within(&self, persona: PersonaId, now: Instant, every: Duration) -> bool {
        let mut logged = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        logged.retain(|_, at| now.saturating_duration_since(*at) < every);
        match logged.entry(persona) {
            std::collections::hash_map::Entry::Occupied(_) => false,
            std::collections::hash_map::Entry::Vacant(entry) => {
                entry.insert(now);
                true
            }
        }
    }
}

/// The personas whose browser context this process owns: the only
/// browsers the forwarder relays (F241). A persona leaves it when it is
/// gone and its browser was closed or given up (F674).
#[derive(Debug, Default)]
struct Owned(Mutex<HashSet<PersonaId>>);

impl Owned {
    fn own(&self, persona: PersonaId) {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(persona);
    }

    fn disown(&self, persona: PersonaId) {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&persona);
    }

    fn contains(&self, persona: PersonaId) -> bool {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .contains(&persona)
    }
}

// --- Routes ----------------------------------------------------------------

/// Why a persona's traffic is not relayed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RouteRefusal {
    /// There is no such persona.
    UnknownPersona,
    /// The route is one the configuration does not have: a plain client
    /// of the host under `egress.mode: proxies`, or of the pool under
    /// `direct`.
    NotConfigured,
    /// The persona cools for its proxy, or is retired for a reason that lies
    /// with its proxy or its address.
    PersonaNotActive,
    /// Its proxy is in backoff, being replaced, or gone.
    ProxyNotUsable,
    /// The answer could not be found out: the database could not be reached,
    /// or did not answer in time.
    StoreUnavailable,
    /// The answer could not be found out for another reason: a row that does
    /// not parse, credentials that cannot be opened.
    Unavailable,
}

impl RouteRefusal {
    /// A stable name for logs and metrics.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::UnknownPersona => "unknown_persona",
            Self::NotConfigured => "not_configured",
            Self::PersonaNotActive => "persona_not_active",
            Self::ProxyNotUsable => "proxy_not_usable",
            Self::StoreUnavailable => "store_unavailable",
            Self::Unavailable => "unavailable",
        }
    }
}

/// Where the forwarder connects for a caller.
#[derive(Debug, Clone)]
pub enum Upstream {
    /// A proxy of the pool, with the provider's credentials.
    Proxy(ProxyEndpoint),
    /// The host's own connection: no proxy.
    Direct,
}

impl Upstream {
    /// The connection the bytes leave through.
    pub const fn exit(&self) -> Exit {
        match self {
            Self::Proxy(_) => Exit::Pool,
            Self::Direct => Exit::Host,
        }
    }
}

/// Finds the one way a caller's traffic may leave.
#[async_trait]
pub trait Routes: Send + Sync + fmt::Debug {
    /// The persona's own proxy with the provider's credentials, or the
    /// host's connection for a host persona.
    async fn upstream(&self, persona: PersonaId) -> Result<Upstream, RouteRefusal>;

    /// The exit of a plain client: the host's connection, or the proxy it
    /// names when that proxy can carry traffic.
    async fn plain(&self, route: PlainRoute) -> Result<Upstream, RouteRefusal>;
}

/// Resolves names with the system's resolver, for the routes that have no
/// proxy to resolve them.
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemResolver;

#[async_trait]
impl HopResolver for SystemResolver {
    async fn resolve(&self, host: &str) -> Result<Vec<IpAddr>, String> {
        let found = tokio::net::lookup_host((host, 0))
            .await
            .map_err(|error| error.to_string())?;
        let mut addresses: Vec<IpAddr> = found.map(|address| address.ip()).collect();
        addresses.dedup();
        Ok(addresses)
    }
}

/// One lookup of a name, shared by everyone who asks while it is kept.
type Lookup = Arc<tokio::sync::OnceCell<Result<Vec<IpAddr>, String>>>;

/// The forwarder's lookups: one per name while its answer is kept
/// ([`NAME_KEPT`]), however many connections ask for the name at once.
#[derive(Debug)]
struct Names {
    resolver: Arc<dyn HopResolver>,
    kept: Mutex<HashMap<String, (Instant, Lookup)>>,
}

impl Names {
    fn new(resolver: Arc<dyn HopResolver>) -> Self {
        Self {
            resolver,
            kept: Mutex::new(HashMap::new()),
        }
    }

    /// The addresses of `host` (lower case), looked up now or kept.
    async fn resolve(&self, host: &str) -> Result<Vec<IpAddr>, String> {
        let lookup = {
            let now = Instant::now();
            let mut kept = self.kept.lock().unwrap_or_else(PoisonError::into_inner);
            match kept.get(host) {
                Some((at, lookup)) if now.duration_since(*at) < NAME_KEPT => Arc::clone(lookup),
                _ => {
                    if kept.len() >= NAMES_KEPT {
                        kept.retain(|_, (at, _)| now.duration_since(*at) < NAME_KEPT);
                        if kept.len() >= NAMES_KEPT {
                            kept.clear();
                        }
                    }
                    let lookup = Lookup::default();
                    kept.insert(host.to_owned(), (now, Arc::clone(&lookup)));
                    lookup
                }
            }
        };
        let answer = lookup
            .get_or_init(|| async {
                tokio::time::timeout(LOOKUP_TIMEOUT, self.resolver.resolve(host))
                    .await
                    .unwrap_or_else(|_| Err(format!("no answer within {LOOKUP_TIMEOUT:?}")))
            })
            .await
            .clone();
        // Only an answer with addresses is kept. A lookup that failed, ran
        // out of time or found no address is the answer of the connections
        // that waited for it, and the next connection asks again at once:
        // one hiccup of the resolver must not refuse a name for every
        // caller while it is kept, as the http path's own check never keeps
        // a failure either. A name that keeps failing costs one lookup per
        // connection, which the resolver beneath caches by its own rules.
        if !matches!(&answer, Ok(addresses) if !addresses.is_empty()) {
            let mut kept = self.kept.lock().unwrap_or_else(PoisonError::into_inner);
            if kept
                .get(host)
                .is_some_and(|(_, held)| Arc::ptr_eq(held, &lookup))
            {
                kept.remove(host);
            }
        }
        answer
    }
}

// --- The meter -------------------------------------------------------------

/// Bytes one persona, or the plain client, exchanged through one exit
/// while one domain was being fetched.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Counted {
    /// The persona; `None` for a plain client.
    pub persona: Option<PersonaId>,
    /// The connection the bytes left through.
    pub egress: Exit,
    /// The domain being fetched, or `(idle)`.
    pub domain: String,
    /// Bytes sent towards the proxy.
    pub bytes_up: u64,
    /// Bytes received from the proxy.
    pub bytes_down: u64,
}

/// Whose bytes the meter counts: a persona's, or a plain client's toward
/// the host it went to, and through which exit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Payer {
    /// The persona; `None` for a plain client.
    pub persona: Option<PersonaId>,
    /// The connection the bytes leave through.
    pub egress: Exit,
    /// The domain a plain client's connection goes to; a persona's bytes
    /// count toward its label instead.
    pub domain: Option<String>,
}

type MeterKey = (Option<PersonaId>, Exit, String);

/// A caller's connection to one target: the caller, the target's host in
/// lower case, and its port.
type Unrelayed = (Caller, String, u16);

/// How long a connection the forwarder could not relay is remembered:
/// longer than any attempt waits for its page.
const UNRELAYED_KEPT: Duration = Duration::from_mins(30);

#[derive(Debug, Default)]
struct MeterState {
    labels: HashMap<PersonaId, String>,
    bytes: HashMap<MeterKey, (u64, u64)>,
    /// When each caller's connection to each target was last not relayed
    /// because its proxy failed.
    unrelayed: HashMap<Unrelayed, Instant>,
    /// When each caller's tunnel to each target was last refused by its
    /// proxy, and with which status (F189).
    refused: HashMap<Unrelayed, (Instant, u16)>,
    /// The tunnels of each caller to each target the proxy (or the
    /// forwarder, with no upstream) opened: how many are open now, and when
    /// one was last opened or closed. What came through them was the
    /// site's (F170).
    relayed: HashMap<Unrelayed, Relayed>,
    /// When the forwarder last refused a credential that names each caller
    /// for a connection to each target (F211).
    credential_refused: HashMap<Unrelayed, Instant>,
    /// When the forwarder last refused each persona a connection to each
    /// target because the persona may send nothing any more (F674).
    persona_gone: HashMap<Unrelayed, Instant>,
    /// When a connection of each caller to each target last got no route
    /// because the database did not answer.
    store_unavailable: HashMap<Unrelayed, Instant>,
    /// When each caller's proxy last answered a tunnel to each target with
    /// a `5xx`: its exit could not reach the target (QA round four's
    /// guard-03).
    unreached: HashMap<Unrelayed, Instant>,
    /// When a tunnel of each client to each target last failed before its
    /// proxy could ask the target for anything (F450, F459).
    kept_out: HashMap<(Client, Unrelayed), Instant>,
    /// What each persona's browser asked its proxy for, to whatever target
    /// (F459). One entry per persona, never pruned, as for [`Owned`].
    browsers: HashMap<PersonaId, Asking>,
    /// The connections whose proxy has said nothing yet, by a number of
    /// their own (F569).
    waiting: HashMap<u64, Waiting>,
    /// The number of the next of them.
    next_wait: u64,
}

/// A connection whose proxy has said nothing yet ([`Meter::waits_for_proxy`]).
#[derive(Debug)]
struct Waiting {
    of: Unrelayed,
    since: Instant,
    /// Whether the proxy took the connection.
    taken: bool,
}

/// How a proxy kept a connection waiting until its attempt's time was up
/// (F569).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ProxySilence {
    /// It had not taken the connection: whatever the site is like, it was
    /// asked for nothing.
    NotReached,
    /// It took the connection and what was asked on it, and had said nothing.
    /// It may wait for a site that is silent itself.
    Unanswered,
}

/// A connection that waits for its proxy's first word, until that comes or
/// the guard is dropped ([`Meter::waits_for_proxy`]).
#[derive(Debug)]
struct ProxyWait<'a> {
    meter: &'a Meter,
    number: u64,
    over: AtomicBool,
}

impl ProxyWait<'_> {
    /// The proxy took the connection.
    fn taken(&self) {
        if let Some(waiting) = self.meter.state().waiting.get_mut(&self.number) {
            waiting.taken = true;
        }
    }

    /// The proxy said something: it is no longer waited for.
    fn over(&self) {
        if !self.over.swap(true, Ordering::Relaxed) {
            self.meter.state().waiting.remove(&self.number);
        }
    }
}

impl Drop for ProxyWait<'_> {
    fn drop(&mut self) {
        self.over();
    }
}

/// The connections of one browser ([`Meter::browser_asks`]).
#[derive(Debug, Clone, Copy, Default)]
struct Asking {
    /// How many are open now, those still on their way to the proxy
    /// included.
    open: usize,
    /// When one last closed on which something may have been passed on.
    last: Option<Instant>,
}

impl Asking {
    /// Whether anything may have been passed on at `since` or later, or may
    /// be yet.
    fn since(self, since: Instant) -> bool {
        self.open > 0 || self.last.is_some_and(|at| at >= since)
    }
}

/// A connection of a persona's browser, until it closes
/// ([`Meter::browser_asks`]).
#[derive(Debug)]
struct BrowserAsks<'a> {
    meter: &'a Meter,
    persona: PersonaId,
    /// Whether anything of it may have gone on to a target.
    passed_on: bool,
}

impl Drop for BrowserAsks<'_> {
    fn drop(&mut self) {
        if let Some(asking) = self.meter.state().browsers.get_mut(&self.persona) {
            asking.open = asking.open.saturating_sub(1);
            if self.passed_on {
                asking.last = Some(Instant::now());
            }
        }
    }
}

/// Who asks the forwarder for a connection.
#[derive(Debug)]
struct Asker<'a> {
    caller: Caller,
    client: Client,
    /// A browser's connection, held as open.
    asks: Option<BrowserAsks<'a>>,
    /// The connection's wait for its proxy's first word.
    waits: Option<ProxyWait<'a>>,
}

impl Asker<'_> {
    /// Something goes out from here on, which may reach a target.
    fn passes_on(&mut self) {
        if let Some(asks) = &mut self.asks {
            asks.passed_on = true;
        }
    }

    /// The proxy said that it passed nothing on: the connection is over, as
    /// if it was never asked for.
    fn asked_in_vain(&mut self) {
        if let Some(mut asks) = self.asks.take() {
            asks.passed_on = false;
        }
    }
}

/// The tunnels of one caller to one target ([`Meter::open_tunnel`]).
#[derive(Debug, Clone, Copy)]
struct Relayed {
    /// How many are open now.
    open: usize,
    /// When one was last opened or closed.
    last: Instant,
}

/// A tunnel the forwarder holds open for a caller to a target, from the
/// moment its proxy said yes until it closes ([`Meter::open_tunnel`]).
#[derive(Debug)]
pub struct OpenTunnel<'a> {
    meter: &'a Meter,
    key: Unrelayed,
}

impl Drop for OpenTunnel<'_> {
    fn drop(&mut self) {
        let mut state = self.meter.state();
        if let Some(relayed) = state.relayed.get_mut(&self.key) {
            relayed.open = relayed.open.saturating_sub(1);
            relayed.last = Instant::now();
        }
    }
}

/// Counts what passes, per persona and per domain being fetched.
#[derive(Debug, Default)]
pub struct Meter {
    state: Mutex<MeterState>,
    total_up: AtomicU64,
    total_down: AtomicU64,
}

/// While it lives, a persona's bytes count toward a domain.
#[derive(Debug)]
pub struct Label {
    meter: Arc<Meter>,
    persona: PersonaId,
}

impl Drop for Label {
    fn drop(&mut self) {
        self.meter.state().labels.remove(&self.persona);
    }
}

impl Meter {
    fn state(&self) -> MutexGuard<'_, MeterState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Counts a persona's bytes toward `domain` until the label is
    /// dropped; outside any label they count as `(idle)`.
    pub fn label(self: &Arc<Self>, persona: PersonaId, domain: &str) -> Label {
        self.state().labels.insert(persona, domain.to_owned());
        Label {
            meter: Arc::clone(self),
            persona,
        }
    }

    /// Adds bytes of a persona through the pool.
    pub fn add(&self, persona: PersonaId, up: u64, down: u64) {
        self.add_for(
            &Payer {
                persona: Some(persona),
                egress: Exit::Pool,
                domain: None,
            },
            up,
            down,
        );
    }

    /// Adds bytes of whoever pays for them.
    pub fn add_for(&self, payer: &Payer, up: u64, down: u64) {
        if up == 0 && down == 0 {
            return;
        }
        let mut state = self.state();
        let domain = payer
            .domain
            .clone()
            .or_else(|| {
                payer
                    .persona
                    .and_then(|persona| state.labels.get(&persona).cloned())
            })
            .unwrap_or_else(|| IDLE_DOMAIN.to_owned());
        let entry = state
            .bytes
            .entry((payer.persona, payer.egress, domain))
            .or_default();
        entry.0 = entry.0.saturating_add(up);
        entry.1 = entry.1.saturating_add(down);
        drop(state);
        self.total_up.fetch_add(up, Ordering::Relaxed);
        self.total_down.fetch_add(down, Ordering::Relaxed);
    }

    /// Everything counted since the last call, and forgets it.
    pub fn drain(&self) -> Vec<Counted> {
        let mut counted: Vec<Counted> = std::mem::take(&mut self.state().bytes)
            .into_iter()
            .map(
                |((persona, egress, domain), (bytes_up, bytes_down))| Counted {
                    persona,
                    egress,
                    domain,
                    bytes_up,
                    bytes_down,
                },
            )
            .collect();
        counted.sort_by(|a, b| {
            (a.persona, a.egress, &a.domain).cmp(&(b.persona, b.egress, &b.domain))
        });
        counted
    }

    /// Notes that a caller's connection to `host`:`port` was not relayed
    /// because its proxy failed: the proxy could not be reached, did not
    /// answer, refused the provider's credential, or is not usable. A
    /// page of that target that fails meanwhile without an answer failed
    /// at the proxy, not at the site (F108). A proxy that answered a
    /// tunnel with a refusal of the target (`note_refused`) or a `5xx`
    /// for a target it could not reach (`note_unreached`), and a client
    /// that went away, are not the proxy's failure.
    pub fn note_unrelayed(&self, caller: Caller, host: &str, port: u16) {
        let now = Instant::now();
        let mut state = self.state();
        state
            .unrelayed
            .retain(|_, at| now.duration_since(*at) < UNRELAYED_KEPT);
        state
            .unrelayed
            .insert((caller, host.to_ascii_lowercase(), port), now);
    }

    /// Notes that a caller's tunnel to `host`:`port` was refused by its
    /// proxy with `status` (a `4xx` other than `407`): the provider will
    /// not carry that target, which says nothing of the site and is no
    /// failure of the proxy (F189). A page of that target that
    /// fails meanwhile failed at the proxy's refusal (`proxy_refused`).
    pub fn note_refused(&self, caller: Caller, host: &str, port: u16, status: u16) {
        let now = Instant::now();
        let mut state = self.state();
        state
            .refused
            .retain(|_, (at, _)| now.duration_since(*at) < UNRELAYED_KEPT);
        state
            .refused
            .insert((caller, host.to_ascii_lowercase(), port), (now, status));
    }

    /// Notes that a caller's proxy answered its tunnel to `host`:`port`
    /// with a `5xx` (a `502`, `503`, `504`): the exit could not reach the
    /// target, or the proxy is overloaded now. That is the target's failed
    /// connection and never the proxy's (spec §8.3, F108): a page of that
    /// target that fails meanwhile without an answer failed at the site
    /// (QA round four's guard-03). So did one of a target that a route
    /// with no upstream reached no address of (F246): the host's own
    /// connection is no proxy, and did not fail.
    pub fn note_unreached(&self, caller: Caller, host: &str, port: u16) {
        let now = Instant::now();
        let mut state = self.state();
        state
            .unreached
            .retain(|_, at| now.duration_since(*at) < UNRELAYED_KEPT);
        state
            .unreached
            .insert((caller, host.to_ascii_lowercase(), port), now);
    }

    /// Whether the proxy of `caller` answered a tunnel to one of
    /// `targets` (host and port) with a `5xx` at `since` or later
    /// ([`Meter::note_unreached`]).
    pub fn unreached_since<'a>(
        &self,
        caller: Caller,
        targets: impl IntoIterator<Item = (&'a str, u16)>,
        since: Instant,
    ) -> bool {
        let state = self.state();
        targets.into_iter().any(|(host, port)| {
            state
                .unreached
                .get(&(caller, host.to_ascii_lowercase(), port))
                .is_some_and(|at| *at >= since)
        })
    }

    /// Notes that a client's tunnel to `host`:`port` failed where its proxy
    /// certainly asked the target for nothing, besides what
    /// [`Meter::note_unrelayed`] notes of it: the proxy refused the
    /// provider's credential (`407`, F450), could not be connected to, or may
    /// not be used (F459). Of a proxy that was asked and did not answer that
    /// is not certain, and a plain request's `407` may be the site's own.
    pub(crate) fn note_kept_out(&self, (caller, client): (Caller, Client), host: &str, port: u16) {
        let now = Instant::now();
        let mut state = self.state();
        state
            .kept_out
            .retain(|_, at| now.duration_since(*at) < UNRELAYED_KEPT);
        let target = (caller, host.to_ascii_lowercase(), port);
        state.kept_out.insert((client, target), now);
    }

    /// Whether a tunnel of a client to `host`:`port` was kept from it at
    /// `since` or later ([`Meter::note_kept_out`]), and none of its caller to
    /// it was open since then: the target was asked for nothing (F450). Of a
    /// browser, moreover, no other connection to whatever host may have
    /// passed anything on since then, or be under way: it decides by itself
    /// which it opens and what it sends on which (F459).
    pub(crate) fn kept_out_since(
        &self,
        (caller, client): (Caller, Client),
        (host, port): (&str, u16),
        since: Instant,
    ) -> bool {
        let state = self.state();
        let target = (caller, host.to_ascii_lowercase(), port);
        let relayed = state
            .relayed
            .get(&target)
            .is_some_and(|relayed| relayed.open > 0 || relayed.last >= since);
        let elsewhere = client == Client::Browser
            && caller
                .persona()
                .and_then(|persona| state.browsers.get(&persona))
                .is_some_and(|asking| asking.since(since));
        let kept_out = state.kept_out.get(&(client, target));
        kept_out.is_some_and(|at| *at >= since) && !relayed && !elsewhere
    }

    /// Holds a connection of a persona's browser as open until the guard is
    /// dropped; `None` for any other client.
    fn browser_asks(&self, (caller, client): (Caller, Client)) -> Option<BrowserAsks<'_>> {
        let (Caller::Persona(persona), Client::Browser) = (caller, client) else {
            return None;
        };
        self.state().browsers.entry(persona).or_default().open += 1;
        Some(BrowserAsks {
            meter: self,
            persona,
            passed_on: false,
        })
    }

    /// Holds a connection of `caller` to `host`:`port` as one whose proxy
    /// has said nothing yet, until the guard is dropped or told otherwise.
    /// An attempt whose time is up before the forwarder gives the proxy up
    /// learns from it that the proxy never answered (F569).
    fn waits_for_proxy(&self, caller: Caller, host: &str, port: u16) -> ProxyWait<'_> {
        let mut state = self.state();
        let number = state.next_wait;
        state.next_wait = number.wrapping_add(1);
        let waiting = Waiting {
            of: (caller, host.to_ascii_lowercase(), port),
            since: Instant::now(),
            taken: false,
        };
        state.waiting.insert(number, waiting);
        ProxyWait {
            meter: self,
            number,
            over: AtomicBool::new(false),
        }
    }

    /// Whether `caller` waits for its proxy's first word on a connection to
    /// one of `targets` that it asked for at `since` or later, and how. A
    /// target the proxy opened a tunnel to since then is none of them: there
    /// it did answer. Where several connections wait, one the proxy took
    /// decides.
    pub(crate) fn silent_since<'a>(
        &self,
        caller: Caller,
        targets: impl IntoIterator<Item = (&'a str, u16)>,
        since: Instant,
    ) -> Option<ProxySilence> {
        let state = self.state();
        let mut silence = None;
        for (host, port) in targets {
            let target = (caller, host.to_ascii_lowercase(), port);
            let relayed = state.relayed.get(&target);
            if relayed.is_some_and(|relayed| relayed.open > 0 || relayed.last >= since) {
                continue;
            }
            let waiting = state.waiting.values();
            for one in waiting.filter(|one| one.of == target && one.since >= since) {
                if one.taken {
                    return Some(ProxySilence::Unanswered);
                }
                silence = Some(ProxySilence::NotReached);
            }
        }
        silence
    }

    /// Notes that the forwarder refused a credential that names `caller`
    /// (a token that is not the caller's own, an old one say) for a
    /// connection to `host`:`port`, with a `407` of its own: a page of that
    /// target that fails meanwhile without an answer failed at Kage's own
    /// forwarder, neither at the proxy nor at the site (F211).
    pub fn note_credential_refused(&self, caller: Caller, host: &str, port: u16) {
        let now = Instant::now();
        let mut state = self.state();
        state
            .credential_refused
            .retain(|_, at| now.duration_since(*at) < UNRELAYED_KEPT);
        state
            .credential_refused
            .insert((caller, host.to_ascii_lowercase(), port), now);
    }

    /// Whether the forwarder refused a credential naming `caller` for a
    /// connection to one of `targets` at `since` or later (F211).
    pub fn credential_refused_since<'a>(
        &self,
        caller: Caller,
        targets: impl IntoIterator<Item = (&'a str, u16)>,
        since: Instant,
    ) -> bool {
        let state = self.state();
        targets.into_iter().any(|(host, port)| {
            state
                .credential_refused
                .get(&(caller, host.to_ascii_lowercase(), port))
                .is_some_and(|at| *at >= since)
        })
    }

    /// Notes that the forwarder refused `caller`, a persona that is cooling
    /// or gone, a connection to `host`:`port`: a page of that target that
    /// fails meanwhile without an answer failed at Kage, neither at the
    /// proxy nor at the site (F674).
    pub fn note_persona_gone(&self, caller: Caller, host: &str, port: u16) {
        let now = Instant::now();
        let mut state = self.state();
        state
            .persona_gone
            .retain(|_, at| now.duration_since(*at) < UNRELAYED_KEPT);
        state
            .persona_gone
            .insert((caller, host.to_ascii_lowercase(), port), now);
    }

    /// Whether the forwarder refused `caller` a connection to one of
    /// `targets` at `since` or later as a persona that may send nothing
    /// ([`Meter::note_persona_gone`]).
    pub fn persona_gone_since<'a>(
        &self,
        caller: Caller,
        targets: impl IntoIterator<Item = (&'a str, u16)>,
        since: Instant,
    ) -> bool {
        let state = self.state();
        targets.into_iter().any(|(host, port)| {
            state
                .persona_gone
                .get(&(caller, host.to_ascii_lowercase(), port))
                .is_some_and(|at| *at >= since)
        })
    }

    /// Notes that a connection of `caller` to `host`:`port` got no route
    /// because the database did not answer: a page of that target that fails
    /// meanwhile without an answer failed at Kage, neither at the proxy, which
    /// may be as good as ever, nor at the site.
    pub fn note_store_unavailable(&self, caller: Caller, host: &str, port: u16) {
        let now = Instant::now();
        let mut state = self.state();
        state
            .store_unavailable
            .retain(|_, at| now.duration_since(*at) < UNRELAYED_KEPT);
        state
            .store_unavailable
            .insert((caller, host.to_ascii_lowercase(), port), now);
    }

    /// Whether a connection of `caller` to one of `targets` got no route at
    /// `since` or later because the database did not answer
    /// ([`Meter::note_store_unavailable`]).
    pub fn store_unavailable_since<'a>(
        &self,
        caller: Caller,
        targets: impl IntoIterator<Item = (&'a str, u16)>,
        since: Instant,
    ) -> bool {
        let state = self.state();
        targets.into_iter().any(|(host, port)| {
            state
                .store_unavailable
                .get(&(caller, host.to_ascii_lowercase(), port))
                .is_some_and(|at| *at >= since)
        })
    }

    /// Notes that a tunnel of a caller to `host`:`port` was opened (the
    /// proxy said yes, or, with no upstream, the forwarder reached the
    /// target itself) and holds it as open until the guard is dropped.
    /// Whatever ends a page of that target inside such a tunnel (a
    /// certificate the browser refuses, a site's own `407`) was the site's
    /// answer, not the proxy's failure (F170). A browser keeps a tunnel
    /// open from one page to the next, so one opened before an attempt
    /// counts for it while it is open.
    pub fn open_tunnel(&self, caller: Caller, host: &str, port: u16) -> OpenTunnel<'_> {
        let now = Instant::now();
        let key = (caller, host.to_ascii_lowercase(), port);
        let mut state = self.state();
        state.relayed.retain(|_, relayed| {
            relayed.open > 0 || now.duration_since(relayed.last) < UNRELAYED_KEPT
        });
        let relayed = state
            .relayed
            .entry(key.clone())
            .or_insert(Relayed { open: 0, last: now });
        relayed.open += 1;
        relayed.last = now;
        OpenTunnel { meter: self, key }
    }

    /// Whether a tunnel of `caller` to one of `targets` (host and port)
    /// was open at `since` or later: one is open now, or one was opened or
    /// closed since then.
    pub fn relayed_since<'a>(
        &self,
        caller: Caller,
        targets: impl IntoIterator<Item = (&'a str, u16)>,
        since: Instant,
    ) -> bool {
        let state = self.state();
        targets.into_iter().any(|(host, port)| {
            state
                .relayed
                .get(&(caller, host.to_ascii_lowercase(), port))
                .is_some_and(|relayed| relayed.open > 0 || relayed.last >= since)
        })
    }

    /// The status with which the proxy refused a tunnel of `caller` to one
    /// of `targets` (host and port) at `since` or later, when it did.
    pub fn refused_since<'a>(
        &self,
        caller: Caller,
        targets: impl IntoIterator<Item = (&'a str, u16)>,
        since: Instant,
    ) -> Option<u16> {
        let state = self.state();
        targets.into_iter().find_map(|(host, port)| {
            state
                .refused
                .get(&(caller, host.to_ascii_lowercase(), port))
                .filter(|(at, _)| *at >= since)
                .map(|(_, status)| *status)
        })
    }

    /// Whether a connection of `caller` to one of `targets` (host and
    /// port) was not relayed because its proxy failed, at `since` or later.
    pub fn unrelayed_since<'a>(
        &self,
        caller: Caller,
        targets: impl IntoIterator<Item = (&'a str, u16)>,
        since: Instant,
    ) -> bool {
        let state = self.state();
        targets.into_iter().any(|(host, port)| {
            state
                .unrelayed
                .get(&(caller, host.to_ascii_lowercase(), port))
                .is_some_and(|at| *at >= since)
        })
    }

    /// Everything counted since the forwarder started: up, down.
    pub fn totals(&self) -> (u64, u64) {
        (
            self.total_up.load(Ordering::Relaxed),
            self.total_down.load(Ordering::Relaxed),
        )
    }
}

// --- Requests --------------------------------------------------------------

/// A request head as a client sent it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Head {
    method: String,
    target: String,
    version: String,
    /// The header lines, without their line ends, in order.
    lines: Vec<String>,
}

fn header_name(line: &str) -> &str {
    line.split_once(':').map_or("", |(name, _)| name.trim())
}

impl Head {
    fn parse(text: &str) -> Option<Self> {
        let mut lines = text.split("\r\n");
        let mut parts = lines.next()?.split(' ');
        let (method, target, version) = (parts.next()?, parts.next()?, parts.next()?);
        if parts.next().is_some()
            || method.is_empty()
            || target.is_empty()
            || !version.starts_with("HTTP/1.")
        {
            return None;
        }
        Some(Self {
            method: method.to_owned(),
            target: target.to_owned(),
            version: version.to_owned(),
            lines: lines
                .filter(|line| !line.is_empty())
                .map(str::to_owned)
                .collect(),
        })
    }

    fn header(&self, name: &str) -> Option<&str> {
        self.lines
            .iter()
            .find(|line| header_name(line).eq_ignore_ascii_case(name))
            .and_then(|line| line.split_once(':'))
            .map(|(_, value)| value.trim())
    }

    /// The user name and password of `Proxy-Authorization: Basic`.
    fn credentials(&self) -> Option<(String, String)> {
        let value = self.header("proxy-authorization")?;
        let (scheme, encoded) = value.split_once(' ')?;
        if !scheme.eq_ignore_ascii_case("basic") {
            return None;
        }
        let decoded = String::from_utf8(base64_decode(encoded.trim())?).ok()?;
        let (username, password) = decoded.split_once(':')?;
        Some((username.to_owned(), password.to_owned()))
    }

    fn is_connect(&self) -> bool {
        self.method.eq_ignore_ascii_case("CONNECT")
    }

    /// The head as it goes upstream: its request target the one the
    /// forwarder checked (`target`, G5), its header lines as the client
    /// wrote them, with the provider's credentials in place of the
    /// persona's, or none where the proxy takes no login (F73).
    fn rewritten(&self, target: &str, upstream: &ProxyEndpoint) -> Vec<u8> {
        let mut text = format!("{} {} {}\r\n", self.method, target, self.version);
        for line in &self.lines {
            if !header_name(line).eq_ignore_ascii_case("proxy-authorization") {
                text.push_str(line);
                text.push_str("\r\n");
            }
        }
        if let Some((username, password)) = upstream.login() {
            let login = format!("{}:{}", username.expose(), password.expose());
            text.push_str("Proxy-Authorization: Basic ");
            text.push_str(&base64_encode(login.as_bytes()));
            text.push_str("\r\n");
        }
        text.push_str("\r\n");
        text.into_bytes()
    }

    /// The head as it goes to the target itself, with no proxy between: in
    /// origin form, without anything addressed to a proxy.
    fn origin_form(&self, url: &Url) -> Vec<u8> {
        let mut path = url.path().to_owned();
        if let Some(query) = url.query() {
            path.push('?');
            path.push_str(query);
        }
        let mut text = format!("{} {} {}\r\n", self.method, path, self.version);
        for line in &self.lines {
            let name = header_name(line);
            if !name.eq_ignore_ascii_case("proxy-authorization")
                && !name.eq_ignore_ascii_case("proxy-connection")
            {
                text.push_str(line);
                text.push_str("\r\n");
            }
        }
        text.push_str("\r\n");
        text.into_bytes()
    }

    /// How the body of a plain request is framed.
    fn body(&self) -> Body {
        if self
            .header("transfer-encoding")
            .is_some_and(|value| value.to_ascii_lowercase().contains("chunked"))
        {
            return Body::Chunked;
        }
        match self
            .header("content-length")
            .and_then(|value| value.parse::<u64>().ok())
        {
            Some(length) if length > 0 => Body::Length(length),
            _ => Body::None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Body {
    None,
    Length(u64),
    Chunked,
}

const BASE64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

fn base64_encode(bytes: &[u8]) -> String {
    let mut text = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let group = [
            chunk[0],
            chunk.get(1).copied().unwrap_or(0),
            chunk.get(2).copied().unwrap_or(0),
        ];
        let sextets = [
            group[0] >> 2,
            ((group[0] & 0x03) << 4) | (group[1] >> 4),
            ((group[1] & 0x0f) << 2) | (group[2] >> 6),
            group[2] & 0x3f,
        ];
        for (index, sextet) in sextets.iter().enumerate() {
            if index <= chunk.len() {
                text.push(char::from(BASE64[usize::from(*sextet)]));
            } else {
                text.push('=');
            }
        }
    }
    text
}

fn base64_decode(text: &str) -> Option<Vec<u8>> {
    let text = text.trim_end_matches('=');
    let mut bytes = Vec::with_capacity(text.len() * 3 / 4);
    let (mut buffer, mut bits) = (0_u32, 0_u32);
    for character in text.bytes() {
        let value = BASE64.iter().position(|known| *known == character)?;
        buffer = (buffer << 6) | u32::try_from(value).ok()?;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            bytes.push(u8::try_from((buffer >> bits) & 0xff).ok()?);
        }
    }
    Some(bytes)
}

/// What a request asks the proxy for, as the forwarder read and checks it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Asked {
    /// The URL the guard judges.
    url: Url,
    /// Its host, lower case, in its normal form: one trailing dot is the
    /// name's own and dropped (F104, F181).
    host: String,
    /// Its port, named or the scheme's default.
    port: u16,
    /// The request target that goes upstream: the authority the forwarder
    /// checked for a tunnel (`host:port`), the URL it checked otherwise,
    /// never the client's own text (G5): a proxy that would parse the
    /// client's text otherwise connects where the guard looked.
    relayed: String,
}

/// What a request asks the proxy for: the URL, its host and port, and the
/// target to relay ([`Asked`]).
fn target_of(head: &Head) -> Option<Asked> {
    let url = if head.is_connect() {
        // An authority: `host:port`. The scheme is not known and does not
        // matter to the guard.
        let url = Url::parse(&format!("http://{}/", head.target)).ok()?;
        // A tunnel names its port; a path or a query is no authority.
        if url.path() != "/" || url.query().is_some() || !head.target.contains(':') {
            return None;
        }
        url
    } else {
        let url = Url::parse(&head.target).ok()?;
        if url.scheme() != "http" {
            return None;
        }
        url
    };
    // The host's normal form: a name with an empty label keeps it, for the
    // guard to refuse.
    let mut url = kage_core::urlnorm::normal_url(&url).unwrap_or(url);
    url.set_fragment(None);
    let host = url.host_str()?.to_ascii_lowercase();
    let port = url.port_or_known_default()?;
    let relayed = if head.is_connect() {
        // `host_str` keeps an IPv6 address's brackets.
        format!("{host}:{port}")
    } else {
        url.as_str().to_owned()
    };
    Some(Asked {
        url,
        host,
        port,
        relayed,
    })
}

// --- The forwarder ---------------------------------------------------------

/// How the forwarder listens and relays.
#[derive(Debug, Clone)]
pub struct ForwarderSettings {
    /// The forwarder as the sidecars reach it: host and port.
    pub advertised: (String, u16),
    /// Longest the connection to a persona's proxy and its answer to a
    /// `CONNECT` may take.
    pub connect_timeout: Duration,
    /// A relayed connection on which nothing moved for this long is closed.
    pub idle_timeout: Duration,
    /// Connections relayed at once.
    pub max_connections: usize,
    /// The operator's own hosts, by lower-case name and port, that are
    /// relayed although the guard would refuse them: the self-test pages.
    pub operator_hosts: HashSet<(String, u16)>,
    /// Names, lower case, that may resolve to a private or loopback
    /// address on a route with no upstream (`egress.direct.private_names`).
    pub private_names: HashSet<String>,
    /// How a route with no upstream resolves its targets, and every route
    /// when `resolve_names` is on; also how a proxy given by name is found,
    /// within [`LOOKUP_TIMEOUT`] (F159).
    pub resolver: Arc<dyn HopResolver>,
    /// Whether every name relayed through a proxy is looked up here too
    /// and refused for an address in a denied range or for having none
    /// (`security.resolve_on_host`, F57). A route with no upstream always
    /// looks its names up.
    pub resolve_names: bool,
}

impl ForwarderSettings {
    /// The settings of the configuration, with the hosts of the operator's
    /// own self-test pages and echo as the exceptions of the guard.
    pub fn from_config(config: &kage_core::config::Config) -> Self {
        let advertised = Url::parse(&config.forwarder.advertise).ok();
        let host_of = |text: &str| {
            let url = Url::parse(text).ok()?;
            Some((
                url.host_str()?.to_ascii_lowercase(),
                url.port_or_known_default()?,
            ))
        };
        let selftest = &config.selftest;
        let operator_hosts = selftest
            .browser
            .pages
            .iter()
            .map(|page| page.url.as_str())
            .chain(selftest.http.echo_url.as_deref())
            .filter_map(host_of)
            .collect();
        Self {
            advertised: advertised
                .as_ref()
                .and_then(|url| Some((url.host_str()?.to_owned(), url.port_or_known_default()?)))
                .unwrap_or_else(|| ("kage".to_owned(), config.forwarder.bind.port())),
            connect_timeout: config.forwarder.connect_timeout.get(),
            idle_timeout: config.forwarder.idle_timeout.get(),
            max_connections: usize::try_from(config.forwarder.max_connections)
                .unwrap_or(usize::MAX),
            operator_hosts,
            private_names: config
                .egress
                .private_names()
                .iter()
                .filter_map(|name| kage_core::policy::normalize_host(name))
                .collect(),
            resolver: Arc::new(SystemResolver),
            resolve_names: config.security.resolve_on_host,
        }
    }
}

/// Why a target's name was refused for its addresses: on a route with no
/// upstream, or on every route under `resolve_names`.
#[derive(Debug, Clone, PartialEq, Eq)]
enum AddressRefusal {
    /// An address of the name lies in a range the guard refuses.
    Denied(String),
    /// The name has no address, or could not be looked up.
    Unresolved(String),
}

/// Why a connection ended without being relayed, for the log.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Refused {
    /// The request head was not one.
    BadRequest,
    /// No credential, or not a persona's.
    Credential,
    /// A persona's browser whose context this process does not own: one
    /// another process left open (F241).
    NotOwned,
    /// The forwarder stops: nothing new goes out (F251).
    Closing,
    /// Nothing may be fetched.
    Stopped(&'static str),
    /// The target is one the guard refuses.
    Target(String),
    /// The persona's traffic is not relayed.
    Route(RouteRefusal),
    /// A route with no upstream found no address it may connect to.
    Address(String),
    /// The persona's proxy could not be reached, did not answer, or
    /// refused the provider's credential: the proxy's own failure.
    Upstream(String),
    /// The client went away: not the proxy's own failure.
    Unreached(String),
    /// The proxy answered the tunnel with this `5xx` (a `502`, `503` or
    /// `504`): its exit could not reach the target, or it is overloaded
    /// now. The target's failed connection, never the proxy's (spec §8.3,
    /// F108; QA round four's guard-03).
    TargetUnreached(u16),
    /// A route with no upstream reached no address of the target, or
    /// found none where that is no refusal of the guard's: the target's
    /// failed connection, as a proxy's `5xx` for it is (F246).
    NoAddressAnswered,
    /// The proxy answered the tunnel with this `4xx`, not a `407`: the
    /// provider will not carry the target (its blocklist, its policy).
    /// Not the proxy's own failure, and not the site's answer (F189).
    Tunnel(u16),
}

// --- What the guard refused ------------------------------------------------

/// How many refusals are kept per caller: the latest of them.
const DENIALS_KEPT: usize = 32;

/// How long the refusals of a caller are kept after its latest: longer
/// than any attempt lasts (a flow's budget of 5 minutes and its margins),
/// so that every attempt that could still ask has its own. A caller
/// refused nothing for that long is forgotten (F163: a persona that
/// retired kept its queue for the life of the process).
pub const DENIALS_FORGOTTEN: Duration = Duration::from_mins(15);

/// One target the forwarder refused by the SSRF guard (F102).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Denial {
    /// Its place in the order of every refusal the forwarder recorded.
    pub seq: u64,
    /// The host the caller asked for, lower case, as it was asked for.
    pub host: String,
    /// Why the guard refused it.
    pub reason: String,
    /// Whether it was refused for having no address at all.
    pub unresolved: bool,
}

/// The targets the forwarder refused by the SSRF guard, per caller (F102).
///
/// A refusal looks like a network that does not answer to whoever asked
/// (a page must not read a response Kage wrote), so a browser or an http
/// client cannot say that the guard stopped it. The attempt executor can:
/// it takes a mark before an attempt and asks afterwards whether the
/// forwarder refused one of the hosts the attempt was going to. Only the
/// guard's refusals are kept: a target refused by name or range, and under
/// `egress.mode: direct` a name refused for one of its addresses. A name
/// that does not resolve, a stop or a route that is not usable are not the
/// guard's.
#[derive(Debug, Default)]
pub struct Denials {
    next: AtomicU64,
    kept: Mutex<HashMap<Caller, Refusals>>,
}

/// The refusals kept for one caller, and when the latest came.
#[derive(Debug)]
struct Refusals {
    latest: Instant,
    list: VecDeque<Denial>,
}

impl Denials {
    /// The mark of this moment: what is recorded afterwards comes after it.
    pub fn mark(&self) -> u64 {
        self.next.load(Ordering::SeqCst)
    }

    /// Records a refusal of `host` for `caller`.
    pub fn record(&self, caller: Caller, host: &str, reason: &str) {
        self.keep(caller, host, reason, false);
    }

    /// Records the refusal of a name that has no address.
    pub fn record_unresolved(&self, caller: Caller, host: &str, reason: &str) {
        self.keep(caller, host, reason, true);
    }

    fn keep(&self, caller: Caller, host: &str, reason: &str, unresolved: bool) {
        let seq = self.next.fetch_add(1, Ordering::SeqCst);
        let now = Instant::now();
        let mut kept = self.kept.lock().unwrap_or_else(PoisonError::into_inner);
        // Who was refused nothing for long has nothing an attempt still
        // asks for: the map holds the callers of the last minutes only.
        kept.retain(|_, refusals| now.duration_since(refusals.latest) < DENIALS_FORGOTTEN);
        let refusals = kept.entry(caller).or_insert_with(|| Refusals {
            latest: now,
            list: VecDeque::new(),
        });
        refusals.latest = now;
        let list = &mut refusals.list;
        if list.len() >= DENIALS_KEPT {
            list.pop_front();
        }
        list.push_back(Denial {
            seq,
            host: host.trim_end_matches('.').to_ascii_lowercase(),
            reason: reason.to_owned(),
            unresolved,
        });
    }

    /// How many callers have refusals kept.
    pub fn callers(&self) -> usize {
        self.kept
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .len()
    }

    /// The first refusal for `caller` since `mark` of one of `hosts`.
    pub fn since(&self, caller: Caller, mark: u64, hosts: &[String]) -> Option<Denial> {
        self.since_of(caller, mark, hosts, &[])
    }

    /// [`Self::since`], but for a name of `silent` that was refused for
    /// having no address: the hosts where nothing answered.
    pub fn since_of(
        &self,
        caller: Caller,
        mark: u64,
        hosts: &[String],
        silent: &[String],
    ) -> Option<Denial> {
        let named = |hosts: &[String], denial: &Denial| {
            let mut names = hosts.iter().map(|host| host.trim_end_matches('.'));
            names.any(|host| host.eq_ignore_ascii_case(&denial.host))
        };
        let kept = self.kept.lock().unwrap_or_else(PoisonError::into_inner);
        kept.get(&caller)?
            .list
            .iter()
            .find(|denial| {
                denial.seq >= mark
                    && named(hosts, denial)
                    && !(denial.unresolved && named(silent, denial))
            })
            .cloned()
    }
}

/// See the module documentation.
#[derive(Debug)]
pub struct Forwarder {
    settings: ForwarderSettings,
    /// The guard of a target's URL on a route with no upstream, which knows
    /// the operator's own names (F613).
    own: SsrfPolicy,
    tokens: Arc<Tokens>,
    routes: Arc<dyn Routes>,
    meter: Arc<Meter>,
    stop: Mutex<Option<&'static str>>,
    connections: Arc<Semaphore>,
    local: SocketAddr,
    refused: AtomicU64,
    relayed: AtomicU64,
    /// What the guard refused, per caller.
    denials: Arc<Denials>,
    /// The names looked up, and their answers while they are kept.
    names: Names,
    /// The proxies that could not be reached a moment ago, by where they
    /// are reached, and when.
    unreachable: Mutex<HashMap<(String, u16), Instant>>,
    /// Set when the forwarder stops: the connections under way wind down
    /// ([`DRAIN_WITHIN`]).
    closing: watch::Sender<bool>,
    /// The personas whose browser context this process owns (F241).
    owned: Arc<Owned>,
    /// How long a stop waits for the connections under way
    /// ([`DRAIN_WITHIN`], or none: [`Self::set_drain`]).
    drain: Mutex<Duration>,
    /// When the refusal of each persona's browser was last logged at
    /// `info` ([`NOT_OWNED_LOGGED_EVERY`]).
    not_owned_logged: Loud,
}

impl Forwarder {
    /// Binds the forwarder. A port of 0 takes a free one.
    ///
    /// # Errors
    ///
    /// Fails when the address cannot be bound.
    pub async fn bind(
        bind: SocketAddr,
        settings: ForwarderSettings,
        tokens: Tokens,
        routes: Arc<dyn Routes>,
    ) -> std::io::Result<(Arc<Self>, TcpListener)> {
        let listener = TcpListener::bind(bind).await?;
        let bound = listener.local_addr()?;
        // What this process connects to: the bound port on loopback, or on
        // the one address the forwarder listens on.
        let local = if bound.ip().is_unspecified() {
            SocketAddr::new(std::net::Ipv4Addr::LOCALHOST.into(), bound.port())
        } else {
            bound
        };
        let mut settings = settings;
        if settings.advertised.1 == 0 || bind.port() == 0 {
            // A port that was not fixed is advertised as it was bound.
            settings.advertised.1 = bound.port();
        }
        let forwarder = Arc::new(Self {
            connections: Arc::new(Semaphore::new(settings.max_connections.max(1))),
            names: Names::new(Arc::clone(&settings.resolver)),
            own: SsrfPolicy::new(true).with_private_names(&settings.private_names),
            settings,
            tokens: Arc::new(tokens),
            routes,
            meter: Arc::new(Meter::default()),
            stop: Mutex::new(None),
            local,
            refused: AtomicU64::new(0),
            relayed: AtomicU64::new(0),
            denials: Arc::new(Denials::default()),
            unreachable: Mutex::new(HashMap::new()),
            closing: watch::Sender::new(false),
            owned: Arc::new(Owned::default()),
            drain: Mutex::new(DRAIN_WITHIN),
            not_owned_logged: Loud::default(),
        });
        Ok((forwarder, listener))
    }

    /// The address this process reaches the forwarder at.
    pub const fn local_addr(&self) -> SocketAddr {
        self.local
    }

    /// The counters.
    pub const fn meter(&self) -> &Arc<Meter> {
        &self.meter
    }

    /// What the SSRF guard refused, per caller (F102): the attempt
    /// executor reads it to tell a refused target from a failed network.
    pub const fn denials(&self) -> &Arc<Denials> {
        &self.denials
    }

    /// The egress that hands every persona this forwarder.
    pub fn egress(&self) -> ForwarderEgress {
        ForwarderEgress {
            tokens: Arc::clone(&self.tokens),
            owned: Arc::clone(&self.owned),
            advertised: self.settings.advertised.clone(),
            local: self.local,
        }
    }

    /// Refuses every new connection through the pool for a reason (a leak,
    /// the provider's bandwidth cap), or relays again with `None`. A route
    /// with no upstream uses neither and is not stopped.
    pub fn set_stop(&self, stop: Option<&'static str>) {
        *self.stop.lock().unwrap_or_else(PoisonError::into_inner) = stop;
    }

    /// Connections relayed and connections refused since the start. A
    /// connection counts as relayed from the moment its first request went
    /// to the persona's proxy and, for a tunnel, the proxy opened it.
    pub fn counts(&self) -> (u64, u64) {
        (
            self.relayed.load(Ordering::Relaxed),
            self.refused.load(Ordering::Relaxed),
        )
    }

    fn stopped(&self) -> Option<&'static str> {
        *self.stop.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Whether the forwarder stops: nothing new goes out then (F251).
    fn is_closing(&self) -> bool {
        *self.closing.borrow()
    }

    /// How long the next stop waits for the connections under way:
    /// [`DRAIN_WITHIN`] by default, none for a server whose store is
    /// fenced, which writes no count and must close its browsers within
    /// its bound (review of #114).
    pub fn set_drain(&self, within: Duration) {
        *self.drain.lock().unwrap_or_else(PoisonError::into_inner) = within;
    }

    /// Resolves once the forwarder stops.
    async fn closed(&self) {
        let mut closing = self.closing.subscribe();
        let _ = closing.wait_for(|closing| *closing).await;
    }

    /// Accepts and relays until `shutdown` resolves. Then it takes no new
    /// connection, and the connections under way wind down: each stops
    /// reading its client, and reads and counts what its proxy still sends
    /// until the proxy is done (a `CONNECT` sent is answered). What has
    /// not ended within [`DRAIN_WITHIN`] is dropped (F251).
    pub async fn serve(
        self: Arc<Self>,
        listener: TcpListener,
        shutdown: impl Future<Output = ()> + Send,
    ) {
        let mut tasks = tokio::task::JoinSet::new();
        tokio::pin!(shutdown);
        loop {
            tokio::select! {
                () = &mut shutdown => break,
                // Finished connections are reaped as they end.
                Some(_) = tasks.join_next(), if !tasks.is_empty() => {}
                accepted = listener.accept() => {
                    let Ok((client, _)) = accepted else {
                        // Out of descriptors, or the like: let it pass.
                        tokio::time::sleep(Duration::from_millis(50)).await;
                        continue;
                    };
                    let Ok(permit) = Arc::clone(&self.connections).try_acquire_owned() else {
                        // Full: the client sees a connection that closes.
                        self.refused.fetch_add(1, Ordering::Relaxed);
                        continue;
                    };
                    let forwarder = Arc::clone(&self);
                    tasks.spawn(async move {
                        forwarder.connection(client).await;
                        drop(permit);
                    });
                }
            }
        }
        drop(listener);
        self.closing.send_replace(true);
        let within = *self.drain.lock().unwrap_or_else(PoisonError::into_inner);
        let drained = if within.is_zero() {
            Err(())
        } else {
            tokio::time::timeout(within, async { while tasks.join_next().await.is_some() {} })
                .await
                .map_err(|_| ())
        };
        if drained.is_err() && !tasks.is_empty() {
            tracing::debug!(
                open = tasks.len(),
                "the forwarder stops: connections still open are dropped"
            );
        }
        tasks.shutdown().await;
    }

    async fn connection(&self, mut client: TcpStream) {
        let _ = client.set_nodelay(true);
        let mut buffer = Vec::new();
        // Nothing sent, too much sent, or too slowly: no answer. Nothing
        // has gone to a proxy yet when the forwarder stops.
        let read = tokio::select! {
            biased;
            () = self.closed() => return,
            read = tokio::time::timeout(HEAD_TIMEOUT, read_head(&mut client, &mut buffer)) => read,
        };
        let Ok(Ok(Some(head))) = read else {
            return;
        };
        if let Err(refused) = self.relay(&mut client, head, buffer).await {
            self.refused.fetch_add(1, Ordering::Relaxed);
            tracing::debug!(reason = ?refused, "the forwarder refused a connection");
        }
        // One that is to be reset ends with that, not in order first.
        if client.linger().ok().flatten() != Some(Duration::ZERO) {
            let _ = client.shutdown().await;
        }
    }

    /// Logs the refusal of a browser whose context this process does not
    /// own: at `info` once per [`NOT_OWNED_LOGGED_EVERY`] per persona, at
    /// `debug` between, so that a leftover page that polls does not fill
    /// the log while its context idles.
    fn log_not_owned(&self, persona: PersonaId, host: &str, port: u16) {
        const MESSAGE: &str =
            "the forwarder refused a browser whose context this process does not own";
        if self
            .not_owned_logged
            .first_within(persona, Instant::now(), NOT_OWNED_LOGGED_EVERY)
        {
            tracing::info!(persona = %persona, host, port, "{MESSAGE}");
        } else {
            tracing::debug!(persona = %persona, host, port, "{MESSAGE}");
        }
    }

    /// Checks one request and relays its connection.
    /// Opens the connection to a proxy (F159): its name looked up within
    /// [`LOOKUP_TIMEOUT`] (a stopped container's name can take tens of
    /// seconds to fail), the connection made within the connect timeout,
    /// and a proxy that could not be reached refused at once for
    /// [`UNREACHABLE_KEPT`]. The reason names neither the proxy's address
    /// nor its name.
    async fn connect_upstream(&self, upstream: &ProxyEndpoint) -> Result<TcpStream, String> {
        let now = Instant::now();
        {
            let mut unreachable = self
                .unreachable
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            unreachable.retain(|_, at| now.duration_since(*at) < UNREACHABLE_KEPT);
            if unreachable.contains_key(&(upstream.host.clone(), upstream.port)) {
                return Err("the proxy could not be reached a moment ago".to_owned());
            }
        }
        let connected = self.try_upstream(upstream).await;
        if connected.is_err() {
            self.unreachable
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .insert((upstream.host.clone(), upstream.port), Instant::now());
        }
        connected
    }

    /// [`Self::connect_upstream`] for `by`, which waits for the proxy's first
    /// word on a connection to `host`:`port` from here on (F569).
    async fn reach_proxy<'a>(
        &'a self,
        by: &mut Asker<'a>,
        (host, port): (&str, u16),
        upstream: &ProxyEndpoint,
    ) -> Result<TcpStream, String> {
        let waits = self.meter.waits_for_proxy(by.caller, host, port);
        let connected = self.connect_upstream(upstream).await;
        if connected.is_ok() {
            waits.taken();
        }
        by.waits = Some(waits);
        connected
    }

    async fn try_upstream(&self, upstream: &ProxyEndpoint) -> Result<TcpStream, String> {
        let addresses: Vec<SocketAddr> = if let Ok(address) = upstream.host.parse::<IpAddr>() {
            vec![SocketAddr::new(address, upstream.port)]
        } else {
            let looked_up = self.settings.resolver.resolve(&upstream.host);
            match tokio::time::timeout(LOOKUP_TIMEOUT, looked_up).await {
                Ok(Ok(found)) => found
                    .into_iter()
                    .map(|address| SocketAddr::new(address, upstream.port))
                    .collect(),
                Ok(Err(_)) => return Err("the proxy's name cannot be looked up".to_owned()),
                Err(_) => {
                    return Err(format!(
                        "the proxy's name had no answer within {LOOKUP_TIMEOUT:?}"
                    ));
                }
            }
        };
        if addresses.is_empty() {
            return Err("the proxy's name has no address".to_owned());
        }
        let connecting = TcpStream::connect(addresses.as_slice());
        let bound = self.settings.connect_timeout.min(PROXY_CONNECT_TIMEOUT);
        match tokio::time::timeout(bound, connecting).await {
            Ok(Ok(server)) => Ok(server),
            Ok(Err(error)) => Err(error.to_string()),
            Err(_) => Err("the proxy did not answer".to_owned()),
        }
    }

    /// Answers a request without a credential the forwarder takes with a
    /// `407`, as any proxy asks for one. A credential that names a caller
    /// and is not its own (a token that is not the caller's, an old one
    /// say) is noted by the caller it names: Kage's own forwarder refused
    /// that caller's connection, which is neither the proxy's failure nor
    /// the site's answer (F211).
    async fn ask_for_credential(
        &self,
        client: &mut TcpStream,
        head: &Head,
        (host, port): (&str, u16),
    ) -> Result<(), Refused> {
        if let Some(claimed) = head
            .credentials()
            .and_then(|(username, _)| Tokens::claimed(&username))
        {
            self.meter.note_credential_refused(claimed, host, port);
            log_credential_refused(claimed, host, port);
        }
        let _ = client
            .write_all(
                b"HTTP/1.1 407 Proxy Authentication Required\r\n\
                  Proxy-Authenticate: Basic realm=\"proxy\"\r\n\
                  Content-Length: 0\r\nConnection: close\r\nProxy-Connection: close\r\n\r\n",
            )
            .await;
        Err(Refused::Credential)
    }

    async fn relay(
        &self,
        client: &mut TcpStream,
        head: Head,
        buffer: Vec<u8>,
    ) -> Result<(), Refused> {
        let Some(Asked {
            url,
            host,
            port,
            relayed,
        }) = target_of(&head)
        else {
            // Not a request to a proxy: no answer.
            return Err(Refused::BadRequest);
        };
        let Some((caller, from)) = head
            .credentials()
            .and_then(|(username, password)| self.tokens.verify_client(&username, &password))
        else {
            return self.ask_for_credential(client, &head, (&host, port)).await;
        };
        let tunnel = head.is_connect();
        if let (Caller::Persona(persona), Client::Browser) = (caller, from)
            && !self.owned.contains(persona)
        {
            // Its token is good, and this process does not own its
            // context: a browser another process left open, or one still
            // running another process's operation. Refused like a route,
            // noted nowhere: no attempt of this process is its.
            self.log_not_owned(persona, &host, port);
            return refuse(client, tunnel, Refused::NotOwned).await;
        }
        // Held from here on: a connection that is still on its way to the
        // proxy may yet ask a site for something (F459).
        let mut by = Asker {
            caller,
            client: from,
            asks: self.meter.browser_asks((caller, from)),
            waits: None,
        };
        if let Err(reason) = self.check_target(&url, &host, port, &self.own) {
            self.denials.record(caller, &host, &reason);
            return refuse(client, tunnel, Refused::Target(reason)).await;
        }
        let route = match caller {
            Caller::Persona(persona) => self.routes.upstream(persona).await,
            Caller::Plain(route) => self.routes.plain(route).await,
        };
        let upstream = match route {
            Ok(upstream) => upstream,
            Err(refusal) => {
                self.note_no_route(refusal, by, tunnel, (&host, port));
                return refuse(client, tunnel, Refused::Route(refusal)).await;
            }
        };
        let payer = Payer {
            persona: caller.persona(),
            egress: upstream.exit(),
            // A plain client's connection counts toward the host it goes to.
            domain: matches!(caller, Caller::Plain(_)).then(|| host.clone()),
        };
        let upstream = match upstream {
            Upstream::Proxy(upstream) => upstream,
            Upstream::Direct => {
                by.passes_on();
                return self
                    .direct(client, head, buffer, by, &payer, (&host, port))
                    .await;
            }
        };
        if let Some(reason) = self.stopped() {
            return refuse(client, tunnel, Refused::Stopped(reason)).await;
        }
        if let Err(refused) = self.screen(caller, &url, &host, port).await {
            return refuse(client, tunnel, refused).await;
        }
        // A connection whose head was read just before the forwarder
        // stopped opens nothing new (F251).
        if self.is_closing() {
            return refuse(client, tunnel, Refused::Closing).await;
        }
        let reached = self.reach_proxy(&mut by, (&host, port), &upstream);
        let mut server = match reached.await {
            // The forwarder stopped while the proxy was connected to:
            // nothing is written to it.
            Ok(_) if self.is_closing() => return refuse(client, tunnel, Refused::Closing).await,
            Ok(server) => server,
            Err(reason) => {
                self.note_unasked(by, tunnel, (&host, port));
                return refuse(client, tunnel, Refused::Upstream(reason)).await;
            }
        };
        let _ = server.set_nodelay(true);
        tracing::trace!(?caller, %host, port, tunnel = head.is_connect(), "relaying");

        if head.is_connect() {
            let tunnelled = self
                .tunnel(
                    client,
                    &mut server,
                    &head.rewritten(&relayed, &upstream),
                    buffer,
                    &payer,
                    (by, &host, port),
                )
                .await;
            self.note_tunnel(&tunnelled, caller, (&host, port), upstream.id);
            tunnelled
        } else {
            self.plain(client, server, head, buffer, by, &payer, Some(&upstream))
                .await;
            Ok(())
        }
    }

    /// Notes a connection that got no route, where the executor has to know
    /// why: its proxy may not be used, its persona may send nothing (F674), or
    /// the database did not say.
    fn note_no_route(
        &self,
        refusal: RouteRefusal,
        by: Asker<'_>,
        tunnel: bool,
        (host, port): (&str, u16),
    ) {
        match refusal {
            RouteRefusal::ProxyNotUsable => self.note_unasked(by, tunnel, (host, port)),
            RouteRefusal::PersonaNotActive => {
                self.meter.note_persona_gone(by.caller, host, port);
            }
            RouteRefusal::StoreUnavailable => {
                self.meter.note_store_unavailable(by.caller, host, port);
            }
            _ => {}
        }
    }

    /// Notes a connection whose proxy was asked for nothing, as it may not
    /// be used or could not be connected to: its failure (F108), and where a
    /// tunnel was wanted certainly nothing of the target's (F459). Its
    /// connection is over with that, before the client hears of it.
    fn note_unasked(&self, by: Asker<'_>, tunnel: bool, (host, port): (&str, u16)) {
        self.meter.note_unrelayed(by.caller, host, port);
        if tunnel {
            self.meter.note_kept_out((by.caller, by.client), host, port);
        }
        drop(by);
    }

    /// Notes how a tunnel through a proxy ended, for the executor: the
    /// proxy's failure (F108), its refusal of the target (F189), which is
    /// logged so that an operator sees a provider's blocklist at work, or
    /// a target its exit could not reach (guard-03), logged the same way.
    fn note_tunnel(
        &self,
        tunnelled: &Result<(), Refused>,
        caller: Caller,
        (host, port): (&str, u16),
        proxy: ProxyId,
    ) {
        match tunnelled {
            Err(Refused::Upstream(_)) => self.meter.note_unrelayed(caller, host, port),
            Err(Refused::Tunnel(status)) => {
                self.meter.note_refused(caller, host, port, *status);
                tracing::info!(
                    proxy = %proxy,
                    host = %host,
                    port,
                    status,
                    "the proxy refused a tunnel to the target"
                );
            }
            Err(Refused::TargetUnreached(status)) => {
                self.meter.note_unreached(caller, host, port);
                tracing::info!(
                    proxy = %proxy,
                    host = %host,
                    port,
                    status,
                    "the proxy could not reach the target of a tunnel"
                );
            }
            _ => {}
        }
    }

    /// A route with no upstream: resolves the target, checks every address,
    /// connects to a checked one, and relays a tunnel or plain requests.
    async fn direct(
        &self,
        client: &mut TcpStream,
        head: Head,
        buffer: Vec<u8>,
        by: Asker<'_>,
        payer: &Payer,
        (host, port): (&str, u16),
    ) -> Result<(), Refused> {
        let caller = by.caller;
        let tunnel = head.is_connect();
        let private = self.settings.private_names.contains(host);
        let addresses = match self.addresses(host, port, private).await {
            Ok(addresses) => addresses,
            Err(AddressRefusal::Unresolved(reason)) if !self.settings.resolve_names => {
                // A name with no address, where that is no refusal of the
                // guard's: the forwarder is the proxy here, and the target
                // cannot be reached, as a proxy answers `502` for it (F246).
                return self
                    .unreached_directly(client, tunnel, caller, (host, port), &reason)
                    .await;
            }
            Err(refusal) => {
                let reason = self.refused_address(caller, host, refusal);
                return refuse(client, tunnel, Refused::Address(reason)).await;
            }
        };
        let mut server = None;
        for address in addresses {
            // The forwarder stopped while an address before was tried.
            if self.is_closing() {
                return refuse(client, tunnel, Refused::Closing).await;
            }
            let connecting = TcpStream::connect(SocketAddr::new(address, port));
            if let Ok(Ok(connected)) =
                tokio::time::timeout(self.settings.connect_timeout, connecting).await
            {
                server = Some(connected);
                break;
            }
        }
        let Some(mut server) = server else {
            let reason = format!("no address of {host} answered");
            return self
                .unreached_directly(client, tunnel, caller, (host, port), &reason)
                .await;
        };
        // The forwarder stopped while the target was connected to: the
        // client is not told the tunnel is open, nor is anything written.
        if self.is_closing() {
            return refuse(client, tunnel, Refused::Closing).await;
        }
        let _ = server.set_nodelay(true);
        tracing::trace!(?caller, %host, port, tunnel, "relaying with no upstream");
        if !tunnel {
            self.plain(client, server, head, buffer, by, payer, None)
                .await;
            return Ok(());
        }
        // The forwarder is the proxy here: it opens the tunnel itself.
        let failed = |error: std::io::Error| Refused::Unreached(error.to_string());
        client.write_all(TUNNEL_OPENED).await.map_err(failed)?;
        self.relayed.fetch_add(1, Ordering::Relaxed);
        let _open = self.meter.open_tunnel(caller, host, port);
        if !buffer.is_empty() && !self.is_closing() {
            server.write_all(&buffer).await.map_err(failed)?;
            self.meter.add_for(payer, buffer.len() as u64, 0);
        }
        self.pump_both(client, &mut server, payer).await;
        Ok(())
    }

    /// A route with no upstream reached no address of the target: the
    /// target's failed connection, noted as a proxy's `5xx` for it is, so
    /// that a page of it that fails meanwhile is the site's failure and
    /// never a failure of the host's own connection, which is no proxy and
    /// nothing to report to the pool (F246, guard-03's road without a
    /// proxy). The client sees what it saw before: a bare `403` to a
    /// tunnel, no answer to a plain request.
    async fn unreached_directly(
        &self,
        client: &mut TcpStream,
        tunnel: bool,
        caller: Caller,
        (host, port): (&str, u16),
        reason: &str,
    ) -> Result<(), Refused> {
        const MESSAGE: &str =
            "the forwarder could not reach the target of a route with no upstream";
        self.meter.note_unreached(caller, host, port);
        // The caller's fields as every other line names it (guard-01).
        match caller {
            Caller::Persona(persona) => {
                tracing::info!(persona = %persona, host, port, %reason, "{MESSAGE}");
            }
            Caller::Plain(PlainRoute::Pool(proxy)) => {
                tracing::info!(proxy = %proxy, host, port, %reason, "{MESSAGE}");
            }
            Caller::Plain(PlainRoute::Host) => {
                tracing::info!(plain = "host", host, port, %reason, "{MESSAGE}");
            }
        }
        refuse(client, tunnel, Refused::NoAddressAnswered).await
    }

    /// Records a refusal of `host` for its addresses as the guard's, and
    /// says why. A name that resolves into a denied range always is the
    /// guard's refusal; a name with no address only under `resolve_names`,
    /// where a name the host cannot look up counts as one with no address
    /// (F98) and is never asked of a proxy that might know it. Otherwise it
    /// is a failed network.
    fn refused_address(&self, caller: Caller, host: &str, refusal: AddressRefusal) -> String {
        match refusal {
            AddressRefusal::Denied(reason) => {
                self.denials.record(caller, host, &reason);
                reason
            }
            AddressRefusal::Unresolved(reason) => {
                if self.settings.resolve_names {
                    self.denials.record_unresolved(caller, host, &reason);
                }
                reason
            }
        }
    }

    /// The address check of a name relayed through a proxy, under
    /// `resolve_names` (F57): the name is looked up here, and one with an
    /// address in a denied range, or with none, is refused before the
    /// proxy is asked for it. Only the operator's own self-test hosts may
    /// resolve to a private or loopback address; `egress.direct.private_names`
    /// is for the host's own connection and does not reach the pool.
    /// Without the setting the proxy resolves and nothing is looked up.
    ///
    /// The name itself is judged without that list first (F613).
    async fn screen(
        &self,
        caller: Caller,
        url: &Url,
        host: &str,
        port: u16,
    ) -> Result<(), Refused> {
        if let Err(reason) = self.check_target(url, host, port, &THROUGH_PROXY) {
            self.denials.record(caller, host, &reason);
            return Err(Refused::Target(reason));
        }
        if !self.settings.resolve_names {
            return Ok(());
        }
        match self.addresses(host, port, false).await {
            Ok(_) => Ok(()),
            Err(refusal) => {
                let reason = self.refused_address(caller, host, refusal);
                tracing::info!(
                    host,
                    port,
                    %reason,
                    "the forwarder refused a name by its addresses"
                );
                Err(Refused::Address(reason))
            }
        }
    }

    /// The addresses of a target that the forwarder may let a client reach:
    /// every address the name has must be one the guard allows, or a
    /// private or loopback one of a name the operator listed (`private`)
    /// or of the operator's own self-test hosts; link-local, metadata and
    /// multicast addresses never. A name the host cannot look up has no
    /// address.
    async fn addresses(
        &self,
        host: &str,
        port: u16,
        private: bool,
    ) -> Result<Vec<IpAddr>, AddressRefusal> {
        let operator = self
            .settings
            .operator_hosts
            .contains(&(host.to_owned(), port));
        let named = host
            .trim_start_matches('[')
            .trim_end_matches(']')
            .parse::<IpAddr>()
            .ok();
        let addresses = match named {
            Some(address) => vec![address],
            None => self.names.resolve(host).await.map_err(|reason| {
                AddressRefusal::Unresolved(format!("{host} could not be looked up: {reason}"))
            })?,
        };
        if addresses.is_empty() {
            return Err(AddressRefusal::Unresolved(format!("{host} has no address")));
        }
        let private = operator || private;
        for address in &addresses {
            match classify_ip(*address) {
                None => {}
                Some(
                    DeniedRange::Loopback
                    | DeniedRange::Private
                    | DeniedRange::Cgnat
                    | DeniedRange::UniqueLocal,
                ) if private => {}
                Some(range) => {
                    return Err(AddressRefusal::Denied(format!(
                        "{host} resolves to {address}, in {range:?}"
                    )));
                }
            }
        }
        Ok(addresses)
    }

    /// Relays both directions of an open tunnel, counting.
    async fn pump_both(&self, client: &mut TcpStream, server: &mut TcpStream, payer: &Payer) {
        let active = Activity::new();
        let (mut client_read, mut client_write) = client.split();
        let (mut server_read, mut server_write) = server.split();
        let idle = self.settings.idle_timeout;
        // The client's side ends when the forwarder stops; the proxy's
        // goes on until the proxy is done.
        let up = pump(
            (&mut client_read, &mut server_write),
            (idle, &active),
            Tally::Written,
            self.closed(),
            |bytes| {
                self.meter.add_for(payer, bytes, 0);
            },
        );
        let down = pump(
            (&mut server_read, &mut client_write),
            (idle, &active),
            Tally::Read,
            std::future::pending(),
            |bytes| {
                self.meter.add_for(payer, 0, bytes);
            },
        );
        tokio::join!(up, down);
    }

    /// The guard: whether the forwarder may ask for this target. `policy`
    /// is that of the connection with no upstream, which knows the
    /// operator's own names, or [`THROUGH_PROXY`].
    fn check_target(
        &self,
        url: &Url,
        host: &str,
        port: u16,
        policy: &SsrfPolicy,
    ) -> Result<(), String> {
        if self
            .settings
            .operator_hosts
            .contains(&(host.to_owned(), port))
        {
            return Ok(());
        }
        check_url(url, policy)
            .map(|_| ())
            .map_err(|denial| denial.to_string())
    }

    /// A `CONNECT`: asks the proxy for the tunnel and relays both ways.
    /// `Refused::Upstream` only when the proxy itself failed: it could not
    /// be written to, did not answer, or refused the credential (`407`).
    /// A tunnel the proxy opened counts as open for `caller` and its target
    /// (`Meter::open_tunnel`).
    async fn tunnel(
        &self,
        client: &mut TcpStream,
        server: &mut TcpStream,
        request: &[u8],
        early: Vec<u8>,
        payer: &Payer,
        (mut by, host, port): (Asker<'_>, &str, u16),
    ) -> Result<(), Refused> {
        let caller = by.caller;
        let failed = |error: std::io::Error| Refused::Upstream(error.to_string());
        let gone = |error: std::io::Error| Refused::Unreached(error.to_string());
        // The forwarder stopped while the proxy was being connected to:
        // nothing goes out (F251).
        if self.is_closing() {
            return refuse(client, true, Refused::Closing).await;
        }
        by.passes_on();
        server.write_all(request).await.map_err(failed)?;
        self.meter.add_for(payer, request.len() as u64, 0);

        let mut answer = Vec::new();
        let (status, end) = tokio::time::timeout(
            self.settings.connect_timeout,
            read_status(server, &mut answer),
        )
        .await
        .map_err(|_| Refused::Upstream("the proxy did not answer the tunnel".to_owned()))?
        .map_err(failed)?;
        by.waits = None;
        self.meter.add_for(payer, 0, answer.len() as u64);
        if status == 407 {
            // Before the client hears of it, whose attempt then ends and is
            // looked up here.
            self.meter.note_kept_out((caller, by.client), host, port);
            by.asked_in_vain();
        }
        // What opens a tunnel is said in the forwarder's own words, whatever
        // the proxy's were, with what came through it already (F645). A
        // refusal goes to the client as it came: to the browser it is a
        // failed tunnel.
        let refused = tunnel_refusal(status);
        if refused.is_none() {
            answer.splice(..end, TUNNEL_OPENED.iter().copied());
        }
        client.write_all(&answer).await.map_err(gone)?;
        if status == 407 {
            return Err(Refused::Upstream(
                "the proxy refused the provider's credential".to_owned(),
            ));
        }
        if let Some(refused) = refused {
            return Err(refused);
        }
        self.relayed.fetch_add(1, Ordering::Relaxed);
        let _open = self.meter.open_tunnel(caller, host, port);
        if !early.is_empty() && !self.is_closing() {
            server.write_all(&early).await.map_err(gone)?;
            self.meter.add_for(payer, early.len() as u64, 0);
        }
        self.pump_both(client, server, payer).await;
        Ok(())
    }

    /// Plain `http://` requests: every request head of the connection gets
    /// the provider's credentials (or, with no upstream, goes on in origin
    /// form to the one target the connection was opened to) and passes the
    /// guard; answers are relayed as they come. Where the other side breaks
    /// off after it began to answer, so does the client's connection: the
    /// end of the connection may be all that says where a body ends, and a
    /// clean one says that it is whole (F641).
    #[allow(clippy::too_many_arguments)] // One connection and what it is for.
    #[allow(clippy::too_many_lines)] // Both directions of one connection.
    async fn plain(
        &self,
        client: &mut TcpStream,
        mut server: TcpStream,
        first: Head,
        mut buffer: Vec<u8>,
        mut by: Asker<'_>,
        payer: &Payer,
        upstream: Option<&ProxyEndpoint>,
    ) {
        let caller = by.caller;
        // With no upstream the connection reaches one target, and only
        // requests for that target may follow on it.
        let opened_for = target_of(&first).map(|asked| (asked.host, asked.port));
        // Every request of the connection comes from the client the first
        // came from: a persona's browser and its http client are one
        // caller with two credentials, and only the first was admitted as
        // what it is (F241).
        let client_of = |head: &Head| {
            head.credentials()
                .and_then(|(username, password)| self.tokens.verify_client(&username, &password))
        };
        let first_client = client_of(&first).filter(|(first, _)| *first == caller);
        by.passes_on();
        let waits = by.waits.take();
        self.relayed.fetch_add(1, Ordering::Relaxed);
        let active = Activity::new();
        let idle = self.settings.idle_timeout;
        let (mut client_read, mut client_write) = client.split();
        let (mut server_read, mut server_write) = server.split();
        let down = async {
            let end = copy(
                (&mut server_read, &mut client_write),
                (idle, &active),
                Tally::Read,
                std::future::pending(),
                |bytes| {
                    if let Some(waits) = &waits {
                        waits.over();
                    }
                    self.meter.add_for(payer, 0, bytes);
                },
            )
            .await;
            if end == End::Over {
                let _ = client_write.shutdown().await;
            }
            end
        };
        let up = async {
            let mut head = first;
            loop {
                let request = match (upstream, target_of(&head)) {
                    (Some(upstream), Some(asked)) => head.rewritten(&asked.relayed, upstream),
                    (None, Some(asked)) => head.origin_form(&asked.url),
                    (_, None) => break,
                };
                // Nothing new goes out once the forwarder stops (F251).
                if self.is_closing() || server_write.write_all(&request).await.is_err() {
                    break;
                }
                self.meter.add_for(payer, request.len() as u64, 0);
                active.touch();
                // The body is counted as far as it went, and cut off when
                // the forwarder stops.
                let count = |bytes| self.meter.add_for(payer, bytes, 0);
                let sent = tokio::select! {
                    biased;
                    () = self.closed() => Err(std::io::ErrorKind::Interrupted.into()),
                    sent = send_body(
                        head.body(),
                        (&mut client_read, &mut server_write),
                        &mut buffer,
                        (idle, &active),
                        &count,
                    ) => sent,
                };
                if sent.is_err() {
                    break;
                }
                // The next request of the connection, when there is one.
                // None once the forwarder stops: the answers under way
                // still come.
                let next = loop {
                    let read = tokio::select! {
                        biased;
                        () = self.closed() => break None,
                        read = tokio::time::timeout(idle, read_head(&mut client_read, &mut buffer)) => read,
                    };
                    match read {
                        Ok(Ok(next)) => break next,
                        // Nothing came: fine while answers still flow.
                        Err(_) if active.within(idle) => {}
                        Ok(Err(_)) | Err(_) => break None,
                    }
                };
                let Some(next) = next else { break };
                let same_client = first_client.is_some() && client_of(&next) == first_client;
                let allowed = same_client
                    && !next.is_connect()
                    && (upstream.is_none() || self.stopped().is_none())
                    && self
                        .allows_next(&next, caller, upstream.is_some(), opened_for.as_ref())
                        .await;
                if !allowed {
                    // The connection ends: no answer of the forwarder's own
                    // may be mixed into the proxy's.
                    self.refused.fetch_add(1, Ordering::Relaxed);
                    break;
                }
                head = next;
            }
            let _ = server_write.shutdown().await;
        };
        if both(down, up).await == End::BrokeOff {
            let _ = client.set_zero_linger();
        }
    }

    /// Whether a later request of a kept plain connection of `caller` may
    /// go on: its target passes the guard (a refusal is kept for the
    /// caller), and through a proxy its name passes the address check
    /// under `resolve_names`; with no upstream it is the one target the
    /// connection was opened to and checked for.
    async fn allows_next(
        &self,
        next: &Head,
        caller: Caller,
        through_proxy: bool,
        opened_for: Option<&(String, u16)>,
    ) -> bool {
        let Some(Asked {
            url, host, port, ..
        }) = target_of(next)
        else {
            return false;
        };
        if through_proxy {
            return self.screen(caller, &url, &host, port).await.is_ok();
        }
        if let Err(reason) = self.check_target(&url, &host, port, &self.own) {
            self.denials.record(caller, &host, &reason);
            return false;
        }
        opened_for == Some(&(host, port))
    }
}

/// What a proxy's answer to a tunnel other than a success or a `407` is,
/// `None` for a success. A `4xx` is the provider's refusal of the target
/// (its blocklist, its policy), alike for every proxy of it: neither the
/// proxy's failure nor the site's answer (F189). A `5xx` (a `502`, `503`
/// or `504`: a target the exit could not reach, a proxy overloaded now) is
/// the target's failed connection, not the proxy's (F108, guard-03). Any
/// other (a `1xx`, a `3xx`: a proxy that does not speak `CONNECT` as it
/// should, a captive portal) is the proxy's own failure.
fn tunnel_refusal(status: u16) -> Option<Refused> {
    match status {
        200..=299 => None,
        400..=499 => Some(Refused::Tunnel(status)),
        500..=599 => Some(Refused::TargetUnreached(status)),
        _ => Some(Refused::Upstream(format!(
            "the proxy answered the tunnel with {status}"
        ))),
    }
}

/// Ends a connection that is not relayed. A tunnel that is refused is a
/// failed connection to the browser; a plain request gets no answer at
/// all, so that no page reads a response the forwarder wrote.
async fn refuse(client: &mut TcpStream, tunnel: bool, reason: Refused) -> Result<(), Refused> {
    if tunnel {
        let _ = client
            .write_all(b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\n\r\n")
            .await;
    }
    Err(reason)
}

/// When anything last moved on a relayed connection.
#[derive(Debug)]
struct Activity {
    started: Instant,
    last: AtomicU64,
}

impl Activity {
    fn new() -> Self {
        Self {
            started: Instant::now(),
            last: AtomicU64::new(0),
        }
    }

    fn touch(&self) {
        let now = u64::try_from(self.started.elapsed().as_millis()).unwrap_or(u64::MAX);
        self.last.store(now, Ordering::Relaxed);
    }

    /// Whether anything moved within the last `idle`.
    fn within(&self, idle: Duration) -> bool {
        let now = u64::try_from(self.started.elapsed().as_millis()).unwrap_or(u64::MAX);
        let idle = u64::try_from(idle.as_millis()).unwrap_or(u64::MAX);
        now.saturating_sub(self.last.load(Ordering::Relaxed)) < idle
    }
}

/// Which bytes of a direction are counted: those that crossed the proxy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tally {
    /// What was read from the proxy, whether or not the client still
    /// took it (F251: the provider counts what it sent).
    Read,
    /// What was written to the proxy.
    Written,
}

/// How one direction of a relayed connection ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum End {
    /// In order, after a silence, or on the side it was written to.
    Over,
    /// The side it was read from broke off (a reset), after it had sent
    /// something.
    BrokeOff,
}

/// Copies one direction until its end, or until `stop` resolves, counting,
/// and ends the side it was written to. A direction that is quiet stays open
/// while the other one moves.
async fn pump<R, W>(
    (from, to): (&mut R, &mut W),
    quiet: (Duration, &Activity),
    tally: Tally,
    stop: impl Future<Output = ()>,
    count: impl Fn(u64),
) where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    copy((from, &mut *to), quiet, tally, stop, count).await;
    let _ = to.shutdown().await;
}

/// [`pump`], which leaves the side it writes to open and says how the other
/// one ended.
async fn copy<R, W>(
    (from, to): (&mut R, &mut W),
    (idle, active): (Duration, &Activity),
    tally: Tally,
    stop: impl Future<Output = ()>,
    count: impl Fn(u64),
) -> End
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    let mut chunk = vec![0_u8; CHUNK];
    let mut began = false;
    tokio::pin!(stop);
    loop {
        let read = tokio::select! {
            biased;
            () = &mut stop => return End::Over,
            read = tokio::time::timeout(idle, from.read(&mut chunk)) => read,
        };
        let read = match read {
            Ok(Err(_)) if began => return End::BrokeOff,
            Ok(Ok(0) | Err(_)) => return End::Over,
            Ok(Ok(read)) => read,
            Err(_) if active.within(idle) => continue,
            Err(_) => return End::Over,
        };
        began = true;
        active.touch();
        if tally == Tally::Read {
            count(read as u64);
        }
        if to.write_all(&chunk[..read]).await.is_err() {
            return End::Over;
        }
        if tally == Tally::Written {
            count(read as u64);
        }
    }
}

/// Runs both directions of a connection to their ends and says how the
/// answers' one ended. Once they broke off, the other one goes on for
/// [`RESET_GRACE`] at most.
async fn both(down: impl Future<Output = End>, up: impl Future<Output = ()>) -> End {
    tokio::pin!(down, up);
    let end = tokio::select! {
        end = &mut down => end,
        () = &mut up => {
            let end = down.await;
            if end == End::BrokeOff {
                tokio::time::sleep(RESET_GRACE).await;
            }
            return end;
        }
    };
    match end {
        End::Over => up.await,
        End::BrokeOff => {
            let _ = tokio::time::timeout(RESET_GRACE, up).await;
        }
    }
    end
}

/// Reads until the end of a head (`\r\n\r\n`). Returns the offset just
/// after it; what follows stays in `buffer`. `None` when the connection
/// ended before any byte.
async fn fill_head<R: AsyncRead + Unpin>(
    from: &mut R,
    buffer: &mut Vec<u8>,
) -> std::io::Result<Option<usize>> {
    let mut chunk = [0_u8; 4096];
    loop {
        if let Some(end) = buffer.windows(4).position(|window| window == b"\r\n\r\n") {
            return Ok(Some(end + 4));
        }
        if buffer.len() > HEAD_LIMIT {
            return Err(std::io::Error::other("the head is too long"));
        }
        let read = from.read(&mut chunk).await?;
        if read == 0 {
            return if buffer.is_empty() {
                Ok(None)
            } else {
                Err(std::io::ErrorKind::UnexpectedEof.into())
            };
        }
        buffer.extend_from_slice(&chunk[..read]);
    }
}

/// Reads one request head. What follows it stays in `buffer`.
async fn read_head<R: AsyncRead + Unpin>(
    from: &mut R,
    buffer: &mut Vec<u8>,
) -> std::io::Result<Option<Head>> {
    let Some(end) = fill_head(from, buffer).await? else {
        return Ok(None);
    };
    let head = std::str::from_utf8(&buffer[..end - 4])
        .ok()
        .and_then(Head::parse)
        .ok_or_else(|| std::io::Error::other("not a request head"))?;
    buffer.drain(..end);
    Ok(Some(head))
}

/// Reads a response head into `buffer` and returns its status and where it
/// ends. Everything read stays in `buffer`, what came after the head too.
async fn read_status<R: AsyncRead + Unpin>(
    from: &mut R,
    buffer: &mut Vec<u8>,
) -> std::io::Result<(u16, usize)> {
    let end = fill_head(from, buffer)
        .await?
        .ok_or(std::io::ErrorKind::UnexpectedEof)?;
    std::str::from_utf8(&buffer[..end])
        .ok()
        .and_then(|text| text.split(' ').nth(1))
        .and_then(|status| status.parse().ok())
        .map(|status| (status, end))
        .ok_or_else(|| std::io::Error::other("not a response head"))
}

/// Relays the body of one plain request and returns its length. Bytes
/// already read are in `buffer`; what belongs to the next request stays
/// there.
async fn send_body<R, W>(
    body: Body,
    (from, to): (&mut R, &mut W),
    buffer: &mut Vec<u8>,
    (idle, active): (Duration, &Activity),
    count: &impl Fn(u64),
) -> std::io::Result<()>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    match body {
        Body::None => {}
        Body::Length(length) => {
            send_exact(length, (from, to), buffer, (idle, active), count).await?;
        }
        Body::Chunked => loop {
            // A chunk: its size line, its data, a line end. The last has
            // size zero and is followed by trailers and an empty line.
            let line = take_line(from, buffer, idle).await?;
            to.write_all(&line).await?;
            count(line.len() as u64);
            let size = std::str::from_utf8(&line)
                .ok()
                .and_then(|text| text.trim().split(';').next())
                .and_then(|hex| u64::from_str_radix(hex.trim(), 16).ok())
                .ok_or_else(|| std::io::Error::other("not a chunk size"))?;
            if size == 0 {
                loop {
                    let trailer = take_line(from, buffer, idle).await?;
                    to.write_all(&trailer).await?;
                    count(trailer.len() as u64);
                    if trailer == b"\r\n" {
                        break;
                    }
                }
                break;
            }
            send_exact(size + 2, (from, to), buffer, (idle, active), count).await?;
        },
    }
    active.touch();
    Ok(())
}

/// Relays exactly `length` bytes, first from `buffer`, then from `from`,
/// counting each write as it is made: a body cut off is counted as far as
/// it went.
async fn send_exact<R, W>(
    length: u64,
    (from, to): (&mut R, &mut W),
    buffer: &mut Vec<u8>,
    (idle, active): (Duration, &Activity),
    count: &impl Fn(u64),
) -> std::io::Result<()>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    let mut left = length;
    let buffered = usize::try_from(left).map_or(buffer.len(), |left| left.min(buffer.len()));
    if buffered > 0 {
        to.write_all(&buffer[..buffered]).await?;
        count(buffered as u64);
        buffer.drain(..buffered);
        left -= buffered as u64;
    }
    let mut chunk = vec![0_u8; CHUNK];
    while left > 0 {
        let want = usize::try_from(left).map_or(CHUNK, |left| left.min(CHUNK));
        let read = tokio::time::timeout(idle, from.read(&mut chunk[..want]))
            .await
            .map_err(|_| std::io::Error::from(std::io::ErrorKind::TimedOut))??;
        if read == 0 {
            return Err(std::io::ErrorKind::UnexpectedEof.into());
        }
        to.write_all(&chunk[..read]).await?;
        count(read as u64);
        active.touch();
        left -= read as u64;
    }
    Ok(())
}

/// Takes one line, with its line end, out of `buffer`, reading more as
/// needed.
async fn take_line<R: AsyncRead + Unpin>(
    from: &mut R,
    buffer: &mut Vec<u8>,
    idle: Duration,
) -> std::io::Result<Vec<u8>> {
    let mut chunk = [0_u8; 1024];
    loop {
        if let Some(end) = buffer.windows(2).position(|window| window == b"\r\n") {
            return Ok(buffer.drain(..end + 2).collect());
        }
        if buffer.len() > HEAD_LIMIT {
            return Err(std::io::Error::other("the line is too long"));
        }
        let read = tokio::time::timeout(idle, from.read(&mut chunk))
            .await
            .map_err(|_| std::io::Error::from(std::io::ErrorKind::TimedOut))??;
        if read == 0 {
            return Err(std::io::ErrorKind::UnexpectedEof.into());
        }
        buffer.extend_from_slice(&chunk[..read]);
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use kage_core::domain::{Exit, ProxyEndpoint, ProxyScheme};
    use kage_core::ids::{PersonaId, ProxyId};
    use kage_core::secret::Secret;

    use super::{
        Body, Caller, Client, Counted, DENIALS_FORGOTTEN, Denials, Head, Meter, Payer, PlainRoute,
        ProxySilence, Refused, RouteRefusal, Tokens, base64_decode, base64_encode, target_of,
    };

    fn head(text: &str) -> Head {
        Head::parse(text).unwrap()
    }

    #[test]
    fn base64_round_trips_every_length() {
        for (plain, encoded) in [
            ("", ""),
            ("f", "Zg=="),
            ("fo", "Zm8="),
            ("foo", "Zm9v"),
            ("foob", "Zm9vYg=="),
            ("fooba", "Zm9vYmE="),
            ("foobar", "Zm9vYmFy"),
            ("user:pa:ss", "dXNlcjpwYTpzcw=="),
        ] {
            assert_eq!(base64_encode(plain.as_bytes()), encoded);
            assert_eq!(base64_decode(encoded).unwrap(), plain.as_bytes());
        }
        let bytes: Vec<u8> = (0..=255).collect();
        assert_eq!(base64_decode(&base64_encode(&bytes)).unwrap(), bytes);
        // Without the padding it is the same; with a foreign character it
        // is nothing.
        assert_eq!(base64_decode("Zm8").unwrap(), b"fo");
        assert_eq!(base64_decode("Zm8*"), None);
    }

    #[test]
    fn a_token_names_one_persona_and_is_the_same_every_time() {
        let tokens = Tokens::new(&[7; 32]);
        let (one, other) = (PersonaId::new(), PersonaId::new());

        let token = tokens.token(one);
        assert_eq!(token.len(), 32);
        assert!(token.bytes().all(|byte| byte.is_ascii_hexdigit()));
        assert_eq!(token, tokens.token(one));
        assert_eq!(token, Tokens::new(&[7; 32]).token(one));
        assert_ne!(token, tokens.token(other));
        assert_ne!(token, Tokens::new(&[8; 32]).token(one));

        assert_eq!(tokens.verify(&one.to_string(), &token), Some(one));
        // Another persona's token, a shortened one, an empty one, a name
        // that is no id.
        assert_eq!(tokens.verify(&other.to_string(), &token), None);
        assert_eq!(tokens.verify(&one.to_string(), &token[..31]), None);
        assert_eq!(tokens.verify(&one.to_string(), ""), None);
        assert_eq!(tokens.verify("persona", &token), None);
        let mut wrong = token.clone().into_bytes();
        wrong[31] = if wrong[31] == b'0' { b'1' } else { b'0' };
        assert_eq!(
            tokens.verify(&one.to_string(), &String::from_utf8(wrong).unwrap()),
            None
        );
        assert_eq!(format!("{tokens:?}"), "Tokens(..)");
    }

    /// F241: a persona's browser and its http client present tokens of
    /// their own. The browser's is the one it always had (it is part of
    /// what opened its context, which is taken up after an upgrade only
    /// with the same); the values are pinned, and so is a plain client's,
    /// which the fetch e2e's latency measurement makes itself.
    #[test]
    fn a_personas_browser_and_http_client_have_tokens_of_their_own() {
        let tokens = Tokens::new(&[7; 32]);
        let id = uuid::Uuid::parse_str("01900000-0000-7000-8000-000000000001").unwrap();
        let persona = PersonaId::from_uuid(id);
        assert_eq!(tokens.token(persona), "969c72de38c96fd3648fe517e494f108");
        assert_eq!(
            tokens.http_token(persona),
            "3901f4a0ea1dcae3763a4d86419f9daf"
        );
        assert_eq!(
            tokens.plain_token(PlainRoute::Pool(ProxyId::from_uuid(id))),
            "7eb97ca7293096f49291d6aafa36d6cb"
        );
        let name = persona.to_string();
        assert_eq!(
            tokens.verify_client(&name, &tokens.token(persona)),
            Some((Caller::Persona(persona), Client::Browser))
        );
        assert_eq!(
            tokens.verify_client(&name, &tokens.http_token(persona)),
            Some((Caller::Persona(persona), Client::Http))
        );
        assert_eq!(
            tokens.verify(&name, &tokens.http_token(persona)),
            Some(persona)
        );
        // Another persona's http token is no token of this one.
        let other = PersonaId::new();
        assert_eq!(tokens.verify_client(&name, &tokens.http_token(other)), None);
    }

    /// Review of #114: a leftover page that polls is logged at `info` once
    /// a minute per persona, not at every connection.
    #[test]
    fn a_refused_browser_is_logged_loud_once_a_minute() {
        let loud = super::Loud::default();
        let (one, other) = (PersonaId::new(), PersonaId::new());
        let every = std::time::Duration::from_mins(1);
        let at = tokio::time::Instant::now();
        assert!(loud.first_within(one, at, every));
        assert!(!loud.first_within(one, at + every / 2, every));
        assert!(loud.first_within(other, at + every / 2, every));
        assert!(loud.first_within(one, at + every, every));
        assert!(!loud.first_within(one, at + every * 3 / 2, every));
    }

    /// Review of #114: a body cut off is counted as far as it went.
    #[tokio::test]
    async fn a_request_body_is_counted_as_far_as_it_went() {
        use std::sync::atomic::{AtomicU64, Ordering};

        let counted = AtomicU64::new(0);
        let mut from: &[u8] = b"abcd";
        let mut to = Vec::new();
        let mut buffer = b"xy".to_vec();
        let sent = super::send_body(
            Body::Length(10),
            (&mut from, &mut to),
            &mut buffer,
            (std::time::Duration::from_secs(1), &super::Activity::new()),
            &|bytes| {
                counted.fetch_add(bytes, Ordering::Relaxed);
            },
        )
        .await;
        assert!(sent.is_err());
        assert_eq!(to, b"xyabcd");
        assert_eq!(counted.load(Ordering::Relaxed), 6);
    }

    #[test]
    fn a_plain_clients_credential_names_its_exit_and_survives_basic_auth() {
        let tokens = Tokens::new(&[7; 32]);
        let proxy = ProxyId::new();
        let routes = [PlainRoute::Host, PlainRoute::Pool(proxy)];
        assert_eq!(routes[0].username(), "plain-host");
        assert_eq!(routes[1].username(), format!("plain-{}", proxy.as_uuid()));

        for route in routes {
            let token = tokens.plain_token(route);
            assert_eq!(token.len(), 32);
            // A Basic credential ends the user name at its first colon.
            let username = route.username();
            assert!(!username.contains(':'), "{username}");
            let encoded = base64_encode(format!("{username}:{token}").as_bytes());
            let decoded = String::from_utf8(base64_decode(&encoded).unwrap()).unwrap();
            let (user, password) = decoded.split_once(':').unwrap();
            assert_eq!(
                tokens.verify_caller(user, password),
                Some(Caller::Plain(route))
            );
            // Nobody's persona.
            assert_eq!(tokens.verify(user, password), None);
        }
        // One exit's token is not another's, nor a persona's.
        let host = tokens.plain_token(PlainRoute::Host);
        assert_eq!(tokens.verify_caller(&routes[1].username(), &host), None);
        let persona = PersonaId::new();
        assert_eq!(
            tokens.verify_caller("plain-host", &tokens.token(persona)),
            None
        );
        assert_eq!(tokens.verify_caller(&persona.to_string(), &host), None);
        assert_eq!(tokens.verify_caller("plain-nobody", &host), None);
    }

    #[test]
    fn a_head_is_parsed_as_it_was_sent() {
        let connect = head(
            "CONNECT example.org:443 HTTP/1.1\r\nHost: example.org:443\r\n\
             Proxy-Connection: keep-alive\r\nUser-Agent: Mozilla/5.0\r\n\
             Proxy-Authorization: Basic dXNlcjpwYTpzcw==",
        );
        assert!(connect.is_connect());
        assert_eq!(connect.target, "example.org:443");
        assert_eq!(connect.header("HOST"), Some("example.org:443"));
        assert_eq!(connect.header("missing"), None);
        assert_eq!(
            connect.credentials(),
            Some(("user".to_owned(), "pa:ss".to_owned()))
        );
        assert_eq!(connect.body(), Body::None);

        for refused in [
            "",
            "GET",
            "GET / extra HTTP/1.1",
            "GET /",
            "GET / SPDY/3",
            " / HTTP/1.1",
        ] {
            assert_eq!(Head::parse(refused), None, "{refused:?}");
        }
        // Other schemes of authorization, and what is no base64 or has no
        // colon, are no credential.
        for line in [
            "Proxy-Authorization: Bearer dXNlcjpwYXNz",
            "Proxy-Authorization: Basic ***",
            "Proxy-Authorization: Basic dXNlcg==",
            "Proxy-Authorization: Basic",
            "Authorization: Basic dXNlcjpwYXNz",
        ] {
            let request = head(&format!("GET http://example.org/ HTTP/1.1\r\n{line}"));
            assert_eq!(request.credentials(), None, "{line}");
        }
    }

    fn upstream() -> ProxyEndpoint {
        ProxyEndpoint {
            id: ProxyId::new(),
            host: "198.51.100.7".to_owned(),
            port: 8080,
            username: Secret::new("provider"),
            password: Secret::new("secret"),
            scheme: ProxyScheme::Http,
        }
    }

    #[test]
    fn a_head_goes_upstream_as_it_came_with_the_providers_credentials() {
        let request = head(
            "GET http://example.org/a?b=1 HTTP/1.1\r\nHost: example.org\r\n\
             proxy-authorization: Basic cGVyc29uYTp0b2tlbg==\r\nAccept: */*\r\n\
             Proxy-Connection: keep-alive",
        );

        let checked = target_of(&request).unwrap().relayed;
        let rewritten = String::from_utf8(request.rewritten(&checked, &upstream())).unwrap();

        assert_eq!(
            rewritten,
            "GET http://example.org/a?b=1 HTTP/1.1\r\nHost: example.org\r\nAccept: */*\r\n\
             Proxy-Connection: keep-alive\r\n\
             Proxy-Authorization: Basic cHJvdmlkZXI6c2VjcmV0\r\n\r\n"
        );
        // The persona's own credential never goes upstream.
        assert!(!rewritten.contains("cGVyc29uYTp0b2tlbg"));
    }

    /// F73: a proxy that knows the host by its address is sent no login at
    /// all, and still nothing of the persona's.
    #[test]
    fn a_proxy_without_a_login_is_sent_no_credential() {
        let request = head(
            "CONNECT example.org:443 HTTP/1.1\r\nHost: example.org:443\r\n\
             Proxy-Authorization: Basic cGVyc29uYTp0b2tlbg==",
        );
        let open = ProxyEndpoint {
            username: Secret::new(""),
            password: Secret::new(""),
            ..upstream()
        };

        let checked = target_of(&request).unwrap().relayed;
        let rewritten = String::from_utf8(request.rewritten(&checked, &open)).unwrap();

        assert_eq!(
            rewritten,
            "CONNECT example.org:443 HTTP/1.1\r\nHost: example.org:443\r\n\r\n"
        );
    }

    /// G5: what goes upstream is the target the forwarder checked, never
    /// the client's text; F181: a host's one trailing dot is the name's
    /// own, dropped before it is checked, matched or relayed.
    #[test]
    fn the_target_relayed_is_the_one_checked() {
        let relayed = |line: &str| target_of(&head(line)).map(|asked| (asked.host, asked.relayed));
        for (line, host, target) in [
            (
                "CONNECT Example.ORG:443 HTTP/1.1",
                "example.org",
                "example.org:443",
            ),
            (
                "CONNECT qa.kage.test.:8091 HTTP/1.1",
                "qa.kage.test",
                "qa.kage.test:8091",
            ),
            (
                "CONNECT [2001:DB8::1]:8443 HTTP/1.1",
                "[2001:db8::1]",
                "[2001:db8::1]:8443",
            ),
            // A decimal address is the address it names.
            (
                "CONNECT 3232235777:443 HTTP/1.1",
                "192.168.1.1",
                "192.168.1.1:443",
            ),
            (
                "GET http://QA.kage.test.:8091/a/../b?x=1#frag HTTP/1.1",
                "qa.kage.test",
                "http://qa.kage.test:8091/b?x=1",
            ),
            // The authority as the parser that checked it reads it: the
            // backslash ends it, so the proxy is asked for that host, never
            // for whatever it would make of the text.
            (
                "GET http://example.org\\@10.0.0.1/ HTTP/1.1",
                "example.org",
                "http://example.org/@10.0.0.1/",
            ),
            (
                "GET http://example.org:80/ HTTP/1.1",
                "example.org",
                "http://example.org/",
            ),
        ] {
            assert_eq!(
                relayed(line),
                Some((host.to_owned(), target.to_owned())),
                "{line}"
            );
        }
        let request = head(
            "GET http://Example.org.:80/a HTTP/1.1\r\nHost: example.org.\r\n\
             Proxy-Authorization: Basic cGVyc29uYTp0b2tlbg==",
        );
        let checked = target_of(&request).unwrap().relayed;
        let rewritten = String::from_utf8(request.rewritten(&checked, &upstream())).unwrap();
        assert!(
            rewritten.starts_with("GET http://example.org/a HTTP/1.1\r\nHost: example.org.\r\n"),
            "{rewritten}"
        );
        // Two trailing dots are an empty label: kept, for the guard.
        assert_eq!(
            relayed("CONNECT localhost..:443 HTTP/1.1").map(|(host, _)| host),
            Some("localhost..".to_owned())
        );
    }

    #[test]
    fn a_body_is_framed_by_its_length_or_in_chunks() {
        let framed =
            |lines: &str| head(&format!("POST http://example.org/ HTTP/1.1\r\n{lines}")).body();

        assert_eq!(framed("Content-Length: 12"), Body::Length(12));
        assert_eq!(framed("content-length: 0"), Body::None);
        assert_eq!(framed("Content-Length: many"), Body::None);
        assert_eq!(framed("Accept: */*"), Body::None);
        assert_eq!(framed("Transfer-Encoding: chunked"), Body::Chunked);
        assert_eq!(framed("Transfer-Encoding: gzip, Chunked"), Body::Chunked);
        // Chunked wins over a length, as the protocol says.
        assert_eq!(
            framed("Content-Length: 5\r\nTransfer-Encoding: chunked"),
            Body::Chunked
        );
        assert_eq!(framed("Transfer-Encoding: gzip"), Body::None);
    }

    #[test]
    fn a_target_is_an_authority_or_a_plain_http_url() {
        let target = |line: &str| {
            target_of(&head(line)).map(|asked| (asked.url.to_string(), asked.host, asked.port))
        };

        assert_eq!(
            target("CONNECT Example.org:443 HTTP/1.1"),
            Some((
                "http://example.org:443/".to_owned(),
                "example.org".to_owned(),
                443
            ))
        );
        assert_eq!(
            target("CONNECT [2001:db8::1]:8443 HTTP/1.1").map(|(_, host, port)| (host, port)),
            Some(("[2001:db8::1]".to_owned(), 8443))
        );
        assert_eq!(
            target("GET http://example.org/path?x=1 HTTP/1.1").map(|(_, host, port)| (host, port)),
            Some(("example.org".to_owned(), 80))
        );
        // A tunnel without a port, with a path, or to nothing; a request
        // that is not for a proxy; a scheme a proxy is not asked for.
        for refused in [
            "CONNECT example.org HTTP/1.1",
            "CONNECT example.org:443/path HTTP/1.1",
            "CONNECT example.org:443?x HTTP/1.1",
            "CONNECT :443 HTTP/1.1",
            "GET / HTTP/1.1",
            "GET https://example.org/ HTTP/1.1",
            "GET ftp://example.org/ HTTP/1.1",
            "OPTIONS * HTTP/1.1",
        ] {
            assert_eq!(target(refused), None, "{refused}");
        }
    }

    #[tokio::test(start_paused = true)]
    async fn the_meter_says_whose_connection_was_not_relayed_and_since_when() {
        let meter = Meter::default();
        let (one, other) = (PersonaId::new(), PersonaId::new());
        let before = tokio::time::Instant::now();
        tokio::time::advance(std::time::Duration::from_secs(1)).await;
        let site = [("shop.kage.test", 80)];
        assert!(!meter.unrelayed_since(Caller::Persona(one), site, before));

        meter.note_unrelayed(Caller::Persona(one), "Shop.Kage.Test", 80);
        assert!(meter.unrelayed_since(Caller::Persona(one), site, before));
        // Another target of the same caller is its own: a third party's
        // host, or the site on another port.
        let others = [("cdn.kage.test", 443), ("shop.kage.test", 443)];
        assert!(!meter.unrelayed_since(Caller::Persona(one), others, before));
        // One of the attempt's targets is enough: a redirect's host.
        let chain = [("cdn.kage.test", 443), ("shop.kage.test", 80)];
        assert!(meter.unrelayed_since(Caller::Persona(one), chain, before));
        // Another caller's route is its own.
        assert!(!meter.unrelayed_since(Caller::Persona(other), site, before));
        let exit = Caller::Plain(PlainRoute::Pool(ProxyId::new()));
        assert!(!meter.unrelayed_since(exit, site, before));
        meter.note_unrelayed(exit, "shop.kage.test", 80);
        assert!(meter.unrelayed_since(exit, site, before));
        // An attempt that began after it saw nothing of it.
        tokio::time::advance(std::time::Duration::from_secs(1)).await;
        let later = tokio::time::Instant::now();
        assert!(!meter.unrelayed_since(Caller::Persona(one), site, later));
        // What is older than any attempt is forgotten at the next note.
        tokio::time::advance(super::UNRELAYED_KEPT).await;
        meter.note_unrelayed(exit, "other.kage.test", 80);
        assert_eq!(meter.state().unrelayed.len(), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn the_meter_says_whose_tunnel_the_proxy_refused_and_with_what() {
        let meter = Meter::default();
        let (one, other) = (PersonaId::new(), PersonaId::new());
        let before = tokio::time::Instant::now();
        tokio::time::advance(std::time::Duration::from_secs(1)).await;
        let site = [("shop.kage.test", 443)];
        assert_eq!(
            meter.refused_since(Caller::Persona(one), site, before),
            None
        );

        meter.note_refused(Caller::Persona(one), "Shop.Kage.Test", 443, 403);
        assert_eq!(
            meter.refused_since(Caller::Persona(one), site, before),
            Some(403)
        );
        // A refusal is no failure of the proxy (F189).
        assert!(!meter.unrelayed_since(Caller::Persona(one), site, before));
        // One of the attempt's targets is enough; another caller's is its own.
        let chain = [("cdn.kage.test", 443), ("shop.kage.test", 443)];
        assert_eq!(
            meter.refused_since(Caller::Persona(one), chain, before),
            Some(403)
        );
        assert_eq!(
            meter.refused_since(Caller::Persona(other), site, before),
            None
        );
        assert_eq!(
            meter.refused_since(Caller::Persona(one), [("shop.kage.test", 80)], before),
            None
        );
        // An attempt that began after it saw nothing of it.
        tokio::time::advance(std::time::Duration::from_secs(1)).await;
        let later = tokio::time::Instant::now();
        assert_eq!(meter.refused_since(Caller::Persona(one), site, later), None);
        // What is older than any attempt is forgotten at the next note.
        tokio::time::advance(super::UNRELAYED_KEPT).await;
        meter.note_refused(Caller::Persona(other), "other.kage.test", 443, 451);
        assert_eq!(meter.state().refused.len(), 1);
    }

    /// QA round two's tls-03 (F170): a tunnel the proxy opened counts for
    /// an attempt that began after it while it stays open (a browser keeps
    /// it from one page to the next), and for one that began before it
    /// closed; never for another caller or another target.
    #[tokio::test(start_paused = true)]
    async fn the_meter_says_whose_tunnel_was_open_and_when() {
        let meter = Meter::default();
        let (one, other) = (PersonaId::new(), PersonaId::new());
        let site = [("shop.kage.test", 443)];
        let before = tokio::time::Instant::now();
        tokio::time::advance(std::time::Duration::from_secs(1)).await;
        assert!(!meter.relayed_since(Caller::Persona(one), site, before));

        let open = meter.open_tunnel(Caller::Persona(one), "Shop.Kage.Test", 443);
        let second = meter.open_tunnel(Caller::Persona(one), "shop.kage.test", 443);
        tokio::time::advance(std::time::Duration::from_secs(60)).await;
        let later = tokio::time::Instant::now();
        // Open since before the attempt began: it counts while it is open.
        assert!(meter.relayed_since(Caller::Persona(one), site, later));
        assert!(!meter.relayed_since(Caller::Persona(other), site, later));
        assert!(!meter.relayed_since(Caller::Persona(one), [("shop.kage.test", 80)], later));
        drop(second);
        assert!(meter.relayed_since(Caller::Persona(one), site, later));
        drop(open);
        // Closed now: it counts for an attempt that began before it closed,
        // not for one that begins afterwards.
        assert!(meter.relayed_since(Caller::Persona(one), site, later));
        tokio::time::advance(std::time::Duration::from_secs(1)).await;
        let after = tokio::time::Instant::now();
        assert!(!meter.relayed_since(Caller::Persona(one), site, after));
        // A closed one older than any attempt is forgotten at the next open;
        // an open one never is.
        let held = meter.open_tunnel(Caller::Persona(other), "cdn.kage.test", 443);
        tokio::time::advance(super::UNRELAYED_KEPT).await;
        let _new = meter.open_tunnel(Caller::Persona(other), "other.kage.test", 443);
        assert_eq!(meter.state().relayed.len(), 2);
        drop(held);
    }

    /// F569: a connection waits for its proxy until the proxy says its first
    /// word or the connection is over, for the caller and the target it was
    /// asked for and an attempt that began before it.
    #[tokio::test(start_paused = true)]
    async fn the_meter_says_whose_proxy_has_said_nothing_yet() {
        let meter = Meter::default();
        let [one, other] = [PersonaId::new(), PersonaId::new()].map(Caller::Persona);
        let site = [("shop.kage.test", 443)];
        let before = tokio::time::Instant::now();
        tokio::time::advance(std::time::Duration::from_secs(1)).await;
        assert_eq!(meter.silent_since(one, site, before), None);

        let first = meter.waits_for_proxy(one, "Shop.Kage.Test", 443);
        let not_reached = Some(ProxySilence::NotReached);
        assert_eq!(meter.silent_since(one, site, before), not_reached);
        assert_eq!(meter.silent_since(other, site, before), None);
        let plain = [("shop.kage.test", 80)];
        assert_eq!(meter.silent_since(one, plain, before), None);
        // One the proxy took decides over one it did not.
        first.taken();
        let second = meter.waits_for_proxy(one, "shop.kage.test", 443);
        let unanswered = Some(ProxySilence::Unanswered);
        assert_eq!(meter.silent_since(one, site, before), unanswered);
        tokio::time::advance(std::time::Duration::from_secs(1)).await;
        let later = tokio::time::Instant::now();
        assert_eq!(meter.silent_since(one, site, later), None);

        first.over();
        assert_eq!(meter.silent_since(one, site, before), not_reached);
        // The proxy opened a tunnel to the site: there it did answer.
        let open = meter.open_tunnel(one, "shop.kage.test", 443);
        assert_eq!(meter.silent_since(one, site, before), None);
        drop((first, second, open));
        assert!(meter.state().waiting.is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn the_meter_says_whose_tunnel_the_proxy_could_not_take_to_its_target() {
        let meter = Meter::default();
        let (one, other) = (PersonaId::new(), PersonaId::new());
        let before = tokio::time::Instant::now();
        tokio::time::advance(std::time::Duration::from_secs(1)).await;
        let site = [("shop.kage.test", 443)];
        assert!(!meter.unreached_since(Caller::Persona(one), site, before));

        meter.note_unreached(Caller::Persona(one), "Shop.Kage.Test", 443);
        assert!(meter.unreached_since(Caller::Persona(one), site, before));
        // A target the exit could not reach is neither the proxy's failure
        // nor its refusal (F108, guard-03).
        assert!(!meter.unrelayed_since(Caller::Persona(one), site, before));
        assert_eq!(
            meter.refused_since(Caller::Persona(one), site, before),
            None
        );
        // One of the attempt's targets is enough; another caller's, or
        // another port, is not this one.
        let chain = [("cdn.kage.test", 443), ("shop.kage.test", 443)];
        assert!(meter.unreached_since(Caller::Persona(one), chain, before));
        assert!(!meter.unreached_since(Caller::Persona(other), site, before));
        assert!(!meter.unreached_since(Caller::Persona(one), [("shop.kage.test", 80)], before));
        // An attempt that began after it saw nothing of it.
        tokio::time::advance(std::time::Duration::from_secs(1)).await;
        let later = tokio::time::Instant::now();
        assert!(!meter.unreached_since(Caller::Persona(one), site, later));
        // What is older than any attempt is forgotten at the next note.
        tokio::time::advance(super::UNRELAYED_KEPT).await;
        meter.note_unreached(Caller::Persona(other), "other.kage.test", 443);
        assert_eq!(meter.state().unreached.len(), 1);
    }

    /// F251: what the proxy sent counts though the client is gone, as the
    /// provider counts it; what goes to the proxy counts once written.
    #[tokio::test]
    async fn the_proxys_side_of_a_connection_is_what_is_counted() {
        use std::sync::atomic::{AtomicU64, Ordering};
        use std::time::Duration;

        use super::{Activity, Tally};

        for (tally, expected) in [(Tally::Read, 45), (Tally::Written, 0)] {
            let (mut gone, client) = tokio::io::duplex(64);
            drop(client);
            let mut from: &[u8] = b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\n\r\n";
            let counted = AtomicU64::new(0);
            super::pump(
                (&mut from, &mut gone),
                (Duration::from_secs(1), &Activity::new()),
                tally,
                std::future::pending(),
                |bytes| {
                    counted.fetch_add(bytes, Ordering::Relaxed);
                },
            )
            .await;
            assert_eq!(counted.load(Ordering::Relaxed), expected, "{tally:?}");
        }
        // A side told to stop stops reading.
        let (mut to, _kept) = tokio::io::duplex(64);
        let (_open, mut from) = tokio::io::duplex(64);
        let counted = AtomicU64::new(0);
        super::pump(
            (&mut from, &mut to),
            (Duration::from_secs(60), &Activity::new()),
            Tally::Written,
            std::future::ready(()),
            |bytes| {
                counted.fetch_add(bytes, Ordering::Relaxed);
            },
        )
        .await;
        assert_eq!(counted.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn only_a_4xx_to_a_tunnel_is_the_providers_refusal_of_the_target() {
        assert_eq!(super::tunnel_refusal(200), None);
        assert_eq!(super::tunnel_refusal(204), None);
        for status in [400, 403, 404, 451, 499] {
            assert_eq!(super::tunnel_refusal(status), Some(Refused::Tunnel(status)));
        }
        // A target the exit could not reach, a proxy overloaded now: the
        // target's failed connection (F108, guard-03), never a refusal.
        for status in [500, 502, 503, 504, 599] {
            assert_eq!(
                super::tunnel_refusal(status),
                Some(Refused::TargetUnreached(status)),
                "{status}"
            );
        }
        // Anything else is a proxy that failed at `CONNECT`.
        for status in [100, 101, 301, 302, 600] {
            assert!(
                matches!(super::tunnel_refusal(status), Some(Refused::Upstream(_))),
                "{status}"
            );
        }
    }

    #[test]
    fn bytes_count_toward_the_domain_being_fetched_or_as_idle() {
        let meter = Arc::new(Meter::default());
        let (one, other) = (PersonaId::new(), PersonaId::new());

        meter.add(one, 100, 1000);
        {
            let _fetching = meter.label(one, "example.org");
            meter.add(one, 10, 20);
            meter.add(one, 1, 2);
            // Another persona's bytes are its own.
            meter.add(other, 5, 6);
        }
        meter.add(one, 7, 0);
        meter.add(one, 0, 0);
        // A plain client's bytes are nobody's, counted by their exit
        // toward the host they went to.
        for egress in [Exit::Host, Exit::Pool] {
            meter.add_for(
                &Payer {
                    persona: None,
                    egress,
                    domain: Some("example.net".to_owned()),
                },
                3,
                4,
            );
        }

        let counted = |persona, egress, domain: &str, bytes_up, bytes_down| Counted {
            persona,
            egress,
            domain: domain.to_owned(),
            bytes_up,
            bytes_down,
        };
        let mut expected = vec![
            counted(Some(one), Exit::Pool, "(idle)", 107, 1000),
            counted(Some(one), Exit::Pool, "example.org", 11, 22),
            counted(Some(other), Exit::Pool, "(idle)", 5, 6),
            counted(None, Exit::Host, "example.net", 3, 4),
            counted(None, Exit::Pool, "example.net", 3, 4),
        ];
        expected.sort_by(|a, b| {
            (a.persona, a.egress, &a.domain).cmp(&(b.persona, b.egress, &b.domain))
        });
        assert_eq!(meter.drain(), expected);
        // Drained is forgotten; the totals are since the start.
        assert_eq!(meter.drain(), []);
        assert_eq!(meter.totals(), (129, 1036));
    }

    #[test]
    fn refusals_have_stable_names() {
        let names: Vec<&str> = [
            RouteRefusal::UnknownPersona,
            RouteRefusal::PersonaNotActive,
            RouteRefusal::ProxyNotUsable,
            RouteRefusal::Unavailable,
        ]
        .iter()
        .map(|refusal| refusal.as_str())
        .collect();

        assert_eq!(
            names,
            [
                "unknown_persona",
                "persona_not_active",
                "proxy_not_usable",
                "unavailable"
            ]
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_caller_refused_nothing_for_long_is_forgotten() {
        // F163: the queue of a caller (a persona that retired, a plain
        // exit that went) was kept for the life of the process.
        let denials = Denials::default();
        let gone = Caller::Persona(PersonaId::new());
        let here = Caller::Persona(PersonaId::new());
        let hosts = vec!["hidden.example".to_owned()];
        let mark = denials.mark();
        denials.record(gone, "hidden.example", "refused");
        assert_eq!(denials.callers(), 1);
        // Within the time an attempt may still ask, it is kept.
        tokio::time::advance(DENIALS_FORGOTTEN / 2).await;
        denials.record(here, "hidden.example", "refused");
        assert_eq!(denials.callers(), 2);
        assert!(denials.since(gone, mark, &hosts).is_some());
        // Past it, the next refusal of anybody forgets it.
        tokio::time::advance(DENIALS_FORGOTTEN / 2).await;
        denials.record(here, "hidden.example", "refused");
        assert_eq!(denials.callers(), 1);
        assert_eq!(denials.since(gone, mark, &hosts), None);
        assert!(denials.since(here, mark, &hosts).is_some());
    }

    /// The fields of each line a test's subscriber saw, as text.
    type Seen = Vec<Vec<(String, String)>>;

    /// The lines a test's subscriber saw.
    #[derive(Clone, Default)]
    struct Lines(Arc<std::sync::Mutex<Seen>>);

    #[derive(Default)]
    struct Fields(Vec<(String, String)>);

    impl tracing::field::Visit for Fields {
        fn record_str(&mut self, field: &tracing::field::Field, value: &str) {
            self.0.push((field.name().to_owned(), value.to_owned()));
        }

        fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
            self.0.push((field.name().to_owned(), format!("{value:?}")));
        }
    }

    impl tracing::Subscriber for Lines {
        fn enabled(&self, _: &tracing::Metadata<'_>) -> bool {
            true
        }

        fn new_span(&self, _: &tracing::span::Attributes<'_>) -> tracing::span::Id {
            tracing::span::Id::from_u64(1)
        }

        fn record(&self, _: &tracing::span::Id, _: &tracing::span::Record<'_>) {}

        fn record_follows_from(&self, _: &tracing::span::Id, _: &tracing::span::Id) {}

        fn event(&self, event: &tracing::Event<'_>) {
            let mut fields = Fields::default();
            event.record(&mut fields);
            self.0
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .push(fields.0);
        }

        fn enter(&self, _: &tracing::span::Id) {}

        fn exit(&self, _: &tracing::span::Id) {}
    }

    /// QA round four, guard-01: F211's line names the persona by its id, as
    /// every other line does, and a plain client by its proxy or the host;
    /// it wrote `Some(PersonaId(..))` and `None`.
    #[test]
    fn a_refused_credential_is_logged_under_the_callers_own_field() {
        let lines = Lines::default();
        let persona = PersonaId::new();
        let proxy = ProxyId::new();
        tracing::subscriber::with_default(lines.clone(), || {
            super::log_credential_refused(Caller::Persona(persona), "qa.kage.test", 8091);
            super::log_credential_refused(Caller::Plain(PlainRoute::Pool(proxy)), "a.test", 443);
            super::log_credential_refused(Caller::Plain(PlainRoute::Host), "b.test", 80);
        });
        let seen = lines
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        let field = |line: usize, name: &str| {
            seen[line]
                .iter()
                .find(|(field, _)| field == name)
                .map(|(_, value)| value.clone())
        };
        assert_eq!(seen.len(), 3, "{seen:?}");
        assert_eq!(field(0, "persona"), Some(persona.to_string()), "{seen:?}");
        assert_eq!(
            field(0, "host").as_deref(),
            Some("qa.kage.test"),
            "{seen:?}"
        );
        assert_eq!(field(1, "persona"), None, "{seen:?}");
        assert_eq!(field(1, "proxy"), Some(proxy.to_string()), "{seen:?}");
        assert_eq!(field(2, "plain").as_deref(), Some("host"), "{seen:?}");
        for line in &seen {
            for (_, value) in line {
                assert!(!value.contains("Some(") && value != "None", "{seen:?}");
            }
        }
    }
}
