//! The client factory (spec §9): one wreq client per persona, emulation
//! profile and proxy, with that persona's cookie jar.
//!
//! A [`ClientSpec`] says who the client is (the persona, its profile, its
//! languages and its own identity values); a
//! [`kage_core::domain::ProxyEndpoint`] says where it leaves from. The
//! factory keeps one [`HttpClient`] per pair, so a persona's requests share
//! their connections, their TLS sessions and their cookies, as one browser's
//! do. A spec that names no persona (a probe, the self-test of a profile)
//! is keyed by its proxy alone.
//!
//! Every client the factory builds
//!
//! - presents the TLS and HTTP/2 fingerprint of its wreq-util profile;
//! - sends every request through its proxy and nowhere else: setting a proxy
//!   also switches off the proxies named in the environment, and there is no
//!   direct fallback (decision D17);
//! - never follows a redirect by itself: [`HttpClient::fetch`] does, one hop
//!   at a time, so that each hop passes the SSRF guard and gets its own
//!   headers and cookies;
//! - has no default headers: [`crate::headers`] builds the whole list for
//!   each request.

use std::collections::HashMap;
use std::fmt;
use std::net::IpAddr;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use jiff::Timestamp;
use kage_core::config::{HttpConfig, SubresourceScope};
use kage_core::domain::{ClaimedOs, ProxyEndpoint};
use kage_core::ids::{PersonaId, ProxyId};
use kage_store::StoreError;
use tokio::sync::Mutex;
use tokio::time::{Instant, timeout, timeout_at};

use crate::asset_cache::{AssetBackend, AssetCache, AssetOwner};
use crate::cookies::{
    CookieBackend, CookieBackendError, CookieJar, JarOwner, MemoryCookies, StoredJar,
};
use crate::error::HttpError;
use crate::headers::{DEFAULT_LANGUAGES, Identity, IdentityOverride};
use crate::preflight::PreflightCache;
use crate::profile::ProfileChoice;
use crate::reuse::connector_layers;
use crate::timing::TimedSessionCache;

/// What subresource emulation may fetch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SubresourceSettings {
    /// Which assets count as the page's own.
    pub scope: SubresourceScope,
    /// Most assets per page, the icon included.
    pub max: usize,
    /// Most assets in flight at once.
    pub max_concurrent: usize,
    /// An asset is read up to this many bytes.
    pub max_bytes_each: usize,
    /// All assets of one page together are read up to this many bytes.
    pub max_bytes_total: usize,
}

/// Longest a jar's load or its save may take (F359). The store bounds each
/// wait for a connection (`database.connect_timeout`, 10 s unless set) and
/// nothing after it: a statement a cut network or a lock holds up is waited
/// for without end. This is one bound for all of a load, or of a save: as
/// long as that default, whatever is set there.
const JAR_PATIENCE: Duration = Duration::from_secs(10);

/// What a load or a save comes to that was not answered within
/// [`JAR_PATIENCE`]: a store that cannot be reached.
const fn jar_not_answered() -> CookieBackendError {
    CookieBackendError::Store(StoreError::Unreachable(JAR_PATIENCE))
}

/// The limits and timeouts of the http path, from the `http` section of the
/// configuration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HttpSettings {
    /// Longest one fetch may take: every hop and the body together.
    pub timeout: Duration,
    /// Longest the setup of one connection may take.
    pub connect_timeout: Duration,
    /// How long an unused connection is kept open.
    pub idle_connection_timeout: Duration,
    /// Redirect hops followed before a fetch fails.
    pub max_redirects: usize,
    /// A body is read up to this many bytes.
    pub max_body_bytes: usize,
    /// Session cookies are dropped when a jar was idle for this long.
    pub session_cookie_idle: Duration,
    /// Whether a fetch also fetches the page's own assets, unless the fetch
    /// says otherwise.
    pub fetch_subresources: bool,
    /// What subresource emulation may fetch.
    pub subresources: SubresourceSettings,
}

fn bytes(value: u64) -> usize {
    usize::try_from(value).unwrap_or(usize::MAX)
}

impl HttpSettings {
    /// The settings the configuration describes.
    pub fn from_config(config: &HttpConfig) -> Self {
        Self {
            timeout: config.timeout.get(),
            connect_timeout: config.connect_timeout.get(),
            idle_connection_timeout: config.idle_connection_timeout.get(),
            max_redirects: bytes(u64::from(config.max_redirects)),
            max_body_bytes: bytes(config.max_body_bytes),
            session_cookie_idle: config.session_cookie_idle.get(),
            fetch_subresources: config.fetch_subresources,
            subresources: SubresourceSettings {
                scope: config.subresources.scope,
                max: bytes(u64::from(config.subresources.max)),
                max_concurrent: bytes(u64::from(config.subresources.max_concurrent)),
                max_bytes_each: bytes(config.subresources.max_bytes_each),
                max_bytes_total: bytes(config.subresources.max_bytes_total),
            },
        }
    }
}

impl Default for HttpSettings {
    fn default() -> Self {
        Self::from_config(&HttpConfig::default())
    }
}

/// The roots a client trusts when the operator added authorities of its
/// own: the public ones wreq trusts by default (Mozilla's, through
/// `webpki-root-certs`) and each PEM of `anchors`. A store set on a wreq
/// client replaces its default roots, so the public ones are named again.
/// The persona's clients, the plain client of level 0 and the proxy
/// provider's API client build theirs here (F191).
///
/// # Errors
///
/// [`HttpError::Build`] when an anchor holds no valid PEM certificate.
pub fn public_roots_and(
    anchors: &[impl AsRef<[u8]>],
) -> Result<wreq::tls::trust::CertStore, HttpError> {
    let mut store = wreq::tls::trust::CertStore::builder()
        .add_der_certs(webpki_root_certs::TLS_SERVER_ROOT_CERTS);
    for anchor in anchors {
        if !holds_certificate(anchor.as_ref()) {
            return Err(HttpError::Build(
                "a trusted certificate authority is not valid PEM".to_owned(),
            ));
        }
        store = store.add_stack_pem_certs(anchor.as_ref());
    }
    store.build().map_err(|_| {
        HttpError::Build("a trusted certificate authority is not valid PEM".to_owned())
    })
}

/// Whether PEM text holds a certificate at all: a file without one would
/// add nothing to the roots and say nothing of it.
pub(crate) fn holds_certificate(pem: &[u8]) -> bool {
    const BEGIN: &[u8] = b"-----BEGIN CERTIFICATE-----";
    pem.windows(BEGIN.len()).any(|window| window == BEGIN)
}

/// Who a client is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClientSpec {
    /// The emulation profile and the operating system it claims.
    pub profile: ProfileChoice,
    /// The languages the client prefers, most preferred first. They become
    /// `Accept-Language` in the browser family's own format.
    pub languages: Vec<String>,
    /// The persona's own identity values, where they replace the profile's.
    pub identity: IdentityOverride,
    /// The persona the client is, when it is one: its cookie jar is its
    /// own (spec §6.4).
    pub persona: Option<PersonaId>,
}

impl ClientSpec {
    /// A client of this profile that speaks English (United States), the
    /// way both browsers do out of the box.
    pub fn new(profile: ProfileChoice) -> Self {
        Self {
            profile,
            languages: DEFAULT_LANGUAGES
                .iter()
                .map(|&tag| tag.to_owned())
                .collect(),
            identity: IdentityOverride::default(),
            persona: None,
        }
    }

    /// The same client as a persona: it keeps that persona's cookies and
    /// no one else's.
    #[must_use]
    pub const fn for_persona(mut self, persona: PersonaId) -> Self {
        self.persona = Some(persona);
        self
    }

    /// The same client speaking other languages, most preferred first.
    #[must_use]
    pub fn with_languages<L: Into<String>>(
        mut self,
        languages: impl IntoIterator<Item = L>,
    ) -> Self {
        self.languages = languages.into_iter().map(Into::into).collect();
        self
    }

    /// The same client with the persona's own identity values.
    #[must_use]
    pub fn with_identity(mut self, identity: IdentityOverride) -> Self {
        self.identity = identity;
        self
    }
}

/// Resolves host names for the address check of the SSRF guard (spec §19).
///
/// On the http path the proxy resolves every name itself; a lookup here is
/// an extra one, made from the Kage host. None is made unless a resolver is
/// given to the factory: a lookup from the host shows the operator's
/// resolver to the target's name servers, which a per-session host name
/// turns into a link between the operator's network and the request.
/// `kage serve` and the persona commands give the factory the host's
/// resolver under `security.resolve_on_host`; every client the factory
/// then builds, the persona's and the plain one of level 0, resolves each
/// hop before asking for it (`fetch::check_addresses`).
#[async_trait]
pub trait HopResolver: Send + Sync + fmt::Debug {
    /// The addresses `host` resolves to.
    ///
    /// # Errors
    ///
    /// A description of why the name could not be resolved.
    async fn resolve(&self, host: &str) -> Result<Vec<IpAddr>, String>;

    /// Whether `host` (a checked name, lower case, in its normal form) may
    /// resolve into the operator's own networks: a name of
    /// `egress.direct.private_names` under `egress.mode: direct` (F181),
    /// which the forwarder lets reach such an address too. None by default.
    fn may_be_private(&self, host: &str) -> bool {
        let _ = host;
        false
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct ClientKey {
    proxy: ProxyId,
    persona: Option<PersonaId>,
    profile: String,
    os: ClaimedOs,
}

/// Whether two endpoints are the same place with the same login.
fn same_endpoint(left: &ProxyEndpoint, right: &ProxyEndpoint) -> bool {
    left.id == right.id
        && left.host == right.host
        && left.port == right.port
        && left.scheme == right.scheme
        && left.username.expose() == right.username.expose()
        && left.password.expose() == right.password.expose()
}

/// The way through `proxy`. The address holds no credentials; they are
/// added as a header, and none is where the proxy takes no login (F73).
pub(crate) fn proxied(proxy: &ProxyEndpoint) -> Result<wreq::Proxy, HttpError> {
    let through = wreq::Proxy::all(proxy.url())
        .map_err(|_| HttpError::Build("the proxy address is not valid".to_owned()))?;
    Ok(match proxy.login() {
        Some((username, password)) => through.basic_auth(username.expose(), password.expose()),
        None => through,
    })
}

struct Cached {
    client: Arc<HttpClient>,
    spec: ClientSpec,
    endpoint: ProxyEndpoint,
}

/// Builds and keeps the clients of the http path.
pub struct ClientFactory {
    settings: HttpSettings,
    cookies: Arc<dyn CookieBackend>,
    assets: Option<Arc<dyn AssetBackend>>,
    resolver: Option<Arc<dyn HopResolver>>,
    trust_anchors: Vec<Vec<u8>>,
    clients: Mutex<Clients>,
}

/// The clients a factory keeps.
#[derive(Default)]
struct Clients {
    kept: HashMap<ClientKey, Cached>,
    /// Since when the store has answered no load: when the first of them
    /// began. A load that was cancelled was not answered either.
    silent_since: Option<Instant>,
}

impl Clients {
    /// Until when a jar asked for at `asked` may load, now that its turn
    /// has come. The loads come one after another: what the store left
    /// unanswered while it waited is taken off its time, and what it waited
    /// for others that were answered is not.
    fn patience(&self, asked: Instant) -> Instant {
        let now = Instant::now();
        let unanswered = self.silent_since.map_or(Duration::ZERO, |since| {
            now.saturating_duration_since(since.max(asked))
        });
        now + JAR_PATIENCE.saturating_sub(unanswered)
    }

    /// Loads `owner`'s jar, which was asked for at `asked`.
    async fn load(
        &mut self,
        cookies: &dyn CookieBackend,
        owner: JarOwner,
        asked: Instant,
    ) -> Result<StoredJar, CookieBackendError> {
        let patience = self.patience(asked);
        // Noted before the load: whoever waits for it may be cancelled.
        self.silent_since.get_or_insert_with(Instant::now);
        let loaded = timeout_at(patience, cookies.load(owner))
            .await
            .unwrap_or_else(|_| Err(jar_not_answered()));
        if !matches!(&loaded, Err(CookieBackendError::Store(store)) if store.is_connection()) {
            self.silent_since = None;
        }
        loaded
    }
}

impl fmt::Debug for ClientFactory {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ClientFactory")
            .field("settings", &self.settings)
            .field("cookies", &self.cookies)
            .field("assets", &self.assets)
            .field("resolver", &self.resolver)
            .field("trust_anchors", &self.trust_anchors.len())
            .finish_non_exhaustive()
    }
}

impl ClientFactory {
    /// A factory whose clients keep their cookies in `cookies`.
    pub fn new(settings: HttpSettings, cookies: Arc<dyn CookieBackend>) -> Self {
        Self {
            settings,
            cookies,
            assets: None,
            resolver: None,
            trust_anchors: Vec::new(),
            clients: Mutex::default(),
        }
    }

    /// A factory whose clients keep their cookies in memory only.
    pub fn in_memory(settings: HttpSettings) -> Self {
        Self::new(settings, Arc::new(MemoryCookies::new()))
    }

    /// Keeps what a persona's clients remember of the assets they fetched
    /// in `assets` across restarts (F26). Without it, and for a client that
    /// is no persona, that is kept in memory only.
    #[must_use]
    pub fn with_assets(mut self, assets: Arc<dyn AssetBackend>) -> Self {
        self.assets = Some(assets);
        self
    }

    /// Whether a persona's cache is kept across restarts
    /// ([`ClientFactory::with_assets`]).
    pub const fn keeps_assets(&self) -> bool {
        self.assets.is_some()
    }

    /// Runs the address check of the SSRF guard on every hop with this
    /// resolver. See [`HopResolver`] for why there is none by default.
    #[must_use]
    pub fn with_resolver(mut self, resolver: Arc<dyn HopResolver>) -> Self {
        self.resolver = Some(resolver);
        self
    }

    /// Makes the clients trust a certificate authority in addition to the
    /// public ones: the one of the operator's own fingerprint echo, or the
    /// operator's own authorities of `http.ca_file` (F191), which the
    /// persona's clients and the plain client of level 0 alike add to their
    /// roots. `pem` holds one or more certificates.
    #[must_use]
    pub fn with_trust_anchor(mut self, pem: impl Into<Vec<u8>>) -> Self {
        self.trust_anchors.push(pem.into());
        self
    }

    /// The limits and timeouts of the clients.
    pub const fn settings(&self) -> &HttpSettings {
        &self.settings
    }

    /// How many sets of the operator's own authorities the clients trust
    /// besides the public ones ([`ClientFactory::with_trust_anchor`]).
    pub fn trust_anchors(&self) -> usize {
        self.trust_anchors.len()
    }

    /// The resolver every client of the factory checks each hop with, when
    /// one was given; `None` leaves the names to the proxy.
    pub const fn resolver(&self) -> Option<&Arc<dyn HopResolver>> {
        self.resolver.as_ref()
    }

    /// The client of `spec` that leaves through `proxy`. It is built on
    /// first use, with the proxy's stored cookies, and kept; what a persona
    /// remembers of its assets is read when a fetch first wants assets. When
    /// the proxy's address or login, or the client's identity, changed since
    /// then, the client is rebuilt and keeps both.
    ///
    /// # Errors
    ///
    /// Fails when the identity is refused, the cookies cannot be loaded
    /// (the jar of a retired proxy never is) or are not within 10 s, or wreq
    /// rejects the options.
    pub async fn client(
        &self,
        spec: &ClientSpec,
        proxy: &ProxyEndpoint,
    ) -> Result<Arc<HttpClient>, HttpError> {
        let owner = JarOwner {
            proxy: proxy.id,
            persona: spec.persona,
        };
        let key = ClientKey {
            proxy: proxy.id,
            persona: spec.persona,
            profile: spec.profile.name().to_owned(),
            os: spec.profile.os(),
        };
        let asked = Instant::now();
        let mut clients = self.clients.lock().await;
        let (jar, assets, preflights) = match clients.kept.get(&key) {
            Some(cached) if cached.spec == *spec && same_endpoint(&cached.endpoint, proxy) => {
                return Ok(Arc::clone(&cached.client));
            }
            // Same persona, new address or login: the cookies stay, and so
            // do the caches.
            Some(cached) => (
                Arc::clone(&cached.client.jar),
                Arc::clone(&cached.client.assets),
                Arc::clone(&cached.client.preflights),
            ),
            None => {
                let stored = clients.load(&*self.cookies, owner, asked).await?;
                let jar = Arc::new(CookieJar::from_stored(
                    stored.cookies,
                    stored.changes,
                    Timestamp::now(),
                    self.settings.session_cookie_idle,
                ));
                // Read when a fetch first wants assets, not here: every
                // client waits for this lock.
                let assets = match (&self.assets, spec.persona) {
                    (Some(backend), Some(persona)) => {
                        AssetCache::stored(backend.digest_key(persona))
                    }
                    _ => AssetCache::default(),
                };
                (jar, Arc::new(assets), Arc::default())
            }
        };
        let mut client = self.build(spec, proxy, jar, Some(Arc::clone(&self.cookies)))?;
        client.assets = assets;
        client.preflights = preflights;
        client.asset_backend.clone_from(&self.assets);
        let client = Arc::new(client);
        clients.kept.insert(
            key,
            Cached {
                client: Arc::clone(&client),
                spec: spec.clone(),
                endpoint: proxy.clone(),
            },
        );
        Ok(client)
    }

    /// A client of `spec` through `proxy` that starts with no cookies,
    /// stores none and is not kept: for health probes and self-tests, which
    /// must open a fresh connection every time and leave no trace.
    ///
    /// # Errors
    ///
    /// Fails when the identity is refused or wreq rejects the options.
    pub fn ephemeral(
        &self,
        spec: &ClientSpec,
        proxy: &ProxyEndpoint,
    ) -> Result<HttpClient, HttpError> {
        self.build(spec, proxy, Arc::new(CookieJar::new()), None)
    }

    /// Forgets the clients of a proxy, closing their idle connections. For
    /// a proxy that was retired.
    pub async fn forget(&self, proxy: ProxyId) {
        self.clients
            .lock()
            .await
            .kept
            .retain(|key, _| key.proxy != proxy);
    }

    /// Forgets the clients of a persona, closing their idle connections and
    /// dropping the cookies they hold in memory. For a persona that was
    /// retired while its proxy stays.
    pub async fn forget_persona(&self, persona: PersonaId) {
        self.clients
            .lock()
            .await
            .kept
            .retain(|key, _| key.persona != Some(persona));
    }

    /// The public authorities and the operator's own, when the factory was
    /// given one; `None` for the public ones alone (wreq's default).
    pub(crate) fn trust_store(&self) -> Result<Option<wreq::tls::trust::CertStore>, HttpError> {
        if self.trust_anchors.is_empty() {
            return Ok(None);
        }
        public_roots_and(&self.trust_anchors).map(Some)
    }

    fn build(
        &self,
        spec: &ClientSpec,
        proxy: &ProxyEndpoint,
        jar: Arc<CookieJar>,
        backend: Option<Arc<dyn CookieBackend>>,
    ) -> Result<HttpClient, HttpError> {
        let identity = Identity::new(&spec.profile, &spec.languages, &spec.identity)?;
        let through = proxied(proxy)?;
        let sessions = Arc::new(TimedSessionCache::of(spec.profile.family()));
        let mut builder = wreq::Client::builder()
            .emulation(spec.profile.transport())
            // Kage undoes the codings itself, as a browser does (F643).
            .no_gzip()
            .no_deflate()
            .no_brotli()
            .no_zstd()
            // Setting a proxy also switches off every proxy named in the
            // environment; there is no direct fallback.
            .proxy(through)
            .redirect(wreq::redirect::Policy::none())
            .connect_timeout(self.settings.connect_timeout)
            .pool_idle_timeout(self.settings.idle_connection_timeout)
            .tls_session_cache(Arc::clone(&sessions))
            .connector_layer(connector_layers(self.settings.connect_timeout));
        if let Some(store) = self.trust_store()? {
            builder = builder.tls_cert_store(store);
        }
        let wreq = builder
            .build()
            .map_err(|_| HttpError::Build("the HTTP client rejected its options".to_owned()))?;
        Ok(HttpClient {
            wreq,
            sessions,
            identity,
            profile: spec.profile.clone(),
            proxy: proxy.id,
            persona: spec.persona,
            jar,
            backend,
            settings: self.settings,
            resolver: self.resolver.clone(),
            assets: Arc::new(AssetCache::default()),
            asset_backend: None,
            preflights: Arc::default(),
        })
    }
}

/// One client of the http path: a wreq client that presents as one browser
/// through one proxy, with its cookies.
pub struct HttpClient {
    pub(crate) wreq: wreq::Client,
    pub(crate) sessions: Arc<TimedSessionCache>,
    pub(crate) identity: Identity,
    pub(crate) profile: ProfileChoice,
    pub(crate) proxy: ProxyId,
    pub(crate) persona: Option<PersonaId>,
    pub(crate) jar: Arc<CookieJar>,
    pub(crate) backend: Option<Arc<dyn CookieBackend>>,
    pub(crate) settings: HttpSettings,
    pub(crate) resolver: Option<Arc<dyn HopResolver>>,
    pub(crate) assets: Arc<AssetCache>,
    pub(crate) asset_backend: Option<Arc<dyn AssetBackend>>,
    pub(crate) preflights: Arc<PreflightCache>,
}

impl fmt::Debug for HttpClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HttpClient")
            .field("profile", &self.profile)
            .field("proxy", &self.proxy)
            .field("jar", &self.jar)
            .finish_non_exhaustive()
    }
}

impl HttpClient {
    /// The emulation profile.
    pub const fn profile(&self) -> &ProfileChoice {
        &self.profile
    }

    /// The identity behind every request.
    pub const fn identity(&self) -> &Identity {
        &self.identity
    }

    /// The proxy every request leaves through.
    pub const fn proxy(&self) -> ProxyId {
        self.proxy
    }

    /// The persona the client is, when it is one.
    pub const fn persona(&self) -> Option<PersonaId> {
        self.persona
    }

    /// The client's cookies.
    pub fn jar(&self) -> &CookieJar {
        &self.jar
    }

    /// The limits and timeouts of the client.
    pub const fn settings(&self) -> &HttpSettings {
        &self.settings
    }

    /// The resolver each hop is checked with before it is asked for, when
    /// the factory was given one.
    pub const fn resolver(&self) -> Option<&Arc<dyn HopResolver>> {
        self.resolver.as_ref()
    }

    /// What the client remembers of the assets it fetched.
    pub fn assets(&self) -> &AssetCache {
        &self.assets
    }

    /// Saves the cookies and what the client remembers of its assets, each
    /// when it changed and the client keeps any.
    ///
    /// A failure, or a save that takes too long (10 s for the cookies, 2 s for
    /// the assets), is logged and what changed stays marked, so the next fetch
    /// tries again: losing a save must not fail a fetch that worked.
    pub async fn persist(&self) {
        // At the same time: without a database a fetch waits for the cookies,
        // and no longer for the assets.
        tokio::join!(self.persist_cookies(), self.persist_assets());
    }

    /// Where the client's asset cache is stored, and whose it is.
    fn stored_assets(&self) -> Option<(&dyn AssetBackend, AssetOwner)> {
        let owner = AssetOwner {
            proxy: self.proxy,
            persona: self.persona?,
        };
        Some((self.asset_backend.as_deref()?, owner))
    }

    /// Reads the stored asset cache, when there is one that was not read
    /// yet.
    pub(crate) async fn read_assets(&self) {
        if let Some((backend, owner)) = self.stored_assets() {
            self.assets.read(backend, owner).await;
        }
    }

    async fn persist_assets(&self) {
        if let Some((backend, owner)) = self.stored_assets() {
            self.assets.save(backend, owner).await;
        }
    }

    async fn persist_cookies(&self) {
        let Some(backend) = &self.backend else {
            return;
        };
        if !self.jar.take_dirty() {
            return;
        }
        let mut unsaved = Unsaved(Some(&self.jar));
        let jar = self.jar.stored(Timestamp::now());
        let owner = JarOwner {
            proxy: self.proxy,
            persona: self.persona,
        };
        let saved = timeout(JAR_PATIENCE, backend.save(owner, &jar))
            .await
            .unwrap_or_else(|_| Err(jar_not_answered()));
        match saved {
            Ok(()) => unsaved.0 = None,
            Err(error) => {
                tracing::warn!(proxy = %self.proxy, %error, "the cookie jar could not be saved");
            }
        }
    }
}

/// A jar whose save is under way. Dropped with the jar in it, it marks the
/// jar as changed again: the save failed, or whoever waited for it was
/// cancelled.
struct Unsaved<'a>(Option<&'a CookieJar>);

impl Drop for Unsaved<'_> {
    fn drop(&mut self) {
        if let Some(jar) = self.0 {
            jar.mark_dirty();
        }
    }
}
