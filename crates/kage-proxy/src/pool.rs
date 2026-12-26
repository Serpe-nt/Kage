//! The proxy pool (spec §7.2, §7.3): the proxies Kage knows, kept in step
//! with the provider, moved through the state machine by health checks, and
//! replaced within the monthly budget.
//!
//! The pool keeps its state in Postgres through `kage-store`. Every change
//! to a proxy reads the row, applies a function of [`crate::machine`] and
//! writes it back inside one transaction that holds the row lock, so the
//! server and a CLI command running next to it never overwrite each other.
//! The decision that spends the replacement budget additionally takes one
//! advisory lock, so the budget cannot be overspent by two callers.
//!
//! # The `egress_unsafe` flag: a contract with the scheduler
//!
//! A proxy whose probe sees the host's own address as the exit address has
//! leaked. A leak is a fault on Kage's path to the proxies, not in one
//! address, so one recorded leak makes the whole pool unsafe:
//! [`Pool::egress_unsafe`] returns `true`.
//!
//! **While the flag is set nothing may be fetched.** The scheduler refuses
//! to dispatch any request, on any proxy, and answers `provider_error`
//! instead: the host address must never reach a target (decision D17).
//!
//! The flag clears only when a probe through the same proxy shows a
//! distinct exit address again, or when an operator clears it with
//! `kage proxy egress --clear` after fixing the cause. Retiring the proxy
//! does not clear it. The flag lives in the stored health record, so it
//! survives a restart and is the same for every process.
//!
//! # Hooks
//!
//! [`Pool::subscribe`] delivers [`PoolEvent`]s. Personas are generated
//! when a proxy first becomes `healthy`, cool down when it enters `backoff`
//! and retire when it is `retired`; a changed geo record means the
//! persona's timezone and locale no longer match its address.
//! [`Pool::report_traffic_ok`] tells the pool that a real request just went
//! through a proxy, which postpones that proxy's next active probe.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use jiff::Timestamp;
use kage_core::alert::{Alert, AlertKind, AlertSeverity, AlertSink};
use kage_core::config::{Config, ResolvedProvider};
// `ProxyEndpoint` lives in kage-core so that the http path can take one
// without depending on this crate; it stays reachable under its old path.
pub use kage_core::domain::ProxyEndpoint;
use kage_core::domain::{
    CountryCode, HealthEvent, Proxy, ProxyProviderKind, ProxyScheme, ProxyState, ReplaceReason,
    SubjectKind,
};
use kage_core::ids::{HealthEventId, ProxyId};
use kage_core::persona::place::{next_local_midnight, utc_day, utc_midnight};
use kage_core::seed::Seed;
use kage_store::{Store, StoreError};
use serde_json::json;
use tokio::sync::broadcast;

use crate::clock::{Clock, SystemClock};
use crate::crypto::{CredentialCipher, CredentialField, CryptoError};
use crate::machine::{
    self, Effect, PoolRules, ProbeReport, ReplacementDecision, ReputationReport,
    budget_window_start,
};
use crate::provider::{
    AccountInfo, Capabilities, ListUrlProvider, Operation, ProviderError, ProviderProxy,
    ProxyProvider, ReplaceSpec, ReplaceState, ReplaceTicket, ReplacedProxy, StaticListProvider,
    WebshareProvider,
};

mod host;
mod unlisted;

pub use self::host::{HOST_ADDRESS, host_ref};
pub use self::unlisted::{ListRead, Unlisted};

/// A replacement whose request left no trace at the provider is given up
/// after this long, and its place in the budget freed.
const UNTRACED_REPLACEMENT_GRACE: jiff::SignedDuration = jiff::SignedDuration::from_mins(5);

/// A replacement still pending at the provider after this long raises an
/// alert. It is not given up: the provider may still finish it.
const SLOW_REPLACEMENT: jiff::SignedDuration = jiff::SignedDuration::from_hours(1);

/// A replacement in flight is asked about at most this often.
const REPLACEMENT_POLL: jiff::SignedDuration = jiff::SignedDuration::from_secs(15);

/// How far back the provider's log of replaced proxies is read when a proxy
/// is missing from its list.
const REPLACED_LOOKBACK: jiff::SignedDuration = jiff::SignedDuration::from_hours(31 * 24);

/// The outage guard and the capacity alert only apply to pools of at least
/// this many proxies: in a smaller pool a single proxy is already a large
/// share.
const MIN_POOL_FOR_SHARES: usize = 4;

/// Why a pool operation failed.
#[derive(Debug, thiserror::Error)]
pub enum PoolError {
    /// The store failed.
    #[error(transparent)]
    Store(#[from] StoreError),
    /// The provider failed.
    #[error(transparent)]
    Provider(#[from] ProviderError),
    /// A credential could not be sealed or opened.
    #[error(transparent)]
    Crypto(#[from] CryptoError),
    /// No proxy provider is configured.
    #[error(
        "no proxy provider is configured: set KAGE__WEBSHARE__API_KEY, KAGE__PROXIES__STATIC_LIST \
         or KAGE__LIST_URL__SOURCES"
    )]
    NoProvider,
    /// There is no such proxy.
    #[error("there is no proxy {0}")]
    NotFound(ProxyId),
    /// The pool could not be built from the configuration.
    #[error("the proxy pool cannot be set up: {0}")]
    Setup(String),
}

impl PoolError {
    /// Whether the provider does not offer what was asked: an answer, not
    /// a failure (spec §7.1).
    pub const fn is_unsupported(&self) -> bool {
        matches!(self, Self::Provider(ProviderError::Unsupported { .. }))
    }
}

/// Something that happened in the pool, for subscribers in other crates.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PoolEvent {
    /// The provider listed a proxy the pool did not know.
    Added {
        /// The new proxy.
        proxy: ProxyId,
    },
    /// A proxy changed state.
    StateChanged {
        /// The proxy.
        proxy: ProxyId,
        /// The state before.
        from: ProxyState,
        /// The state after.
        to: ProxyState,
    },
    /// A geo lookup placed a proxy somewhere else than before, or for the
    /// first time.
    GeoChanged {
        /// The proxy.
        proxy: ProxyId,
    },
    /// What the operator declared about a proxy changed: its country,
    /// locale or time zone, or whether it declares one at all (ADR 0013).
    /// Its persona is made again when the identity changed.
    DeclarationChanged {
        /// The proxy.
        proxy: ProxyId,
    },
    /// A probe found that a proxy leaves by an older proxy's exit address,
    /// or that it no longer does: whether it may carry a persona changed
    /// (decision D6).
    ExitShared {
        /// The proxy.
        proxy: ProxyId,
    },
    /// The `egress_unsafe` flag was set or cleared.
    EgressUnsafe(bool),
}

/// What one sync with the provider did.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ReconcileReport {
    /// Proxies the provider listed.
    pub listed: usize,
    /// Proxies added to the pool.
    pub added: Vec<ProxyId>,
    /// Proxies whose address, credentials or location were updated.
    pub updated: Vec<ProxyId>,
    /// Proxies retired, with the reason.
    pub retired: Vec<(ProxyId, String)>,
    /// Proxies missing from the list but not retired yet.
    pub missing: Vec<ProxyId>,
    /// How many of the pool's proxies the list no longer holds: those this
    /// sync retired for it and those in `missing`.
    pub gone: usize,
    /// The list was empty, or, unless it is the operator's own, much
    /// shorter than the pool, so nothing was retired on its word.
    pub suspect: bool,
}

/// What became of a request to replace a proxy.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReplacementOutcome {
    /// The provider accepted the request, or may have: without a ticket its
    /// outcome is not known yet and the pool keeps looking.
    Requested {
        /// The provider's handle for the request.
        ticket: Option<String>,
    },
    /// This month's budget is used up.
    BudgetExhausted {
        /// Replacements requested this month.
        used: u32,
        /// The budget.
        budget: u32,
    },
    /// The provider's plan has no replacements left.
    QuotaExhausted,
    /// The provider has no proxy to offer in the same country, and Kage
    /// does not trade the pool's country mix for a faster replacement.
    CountryUnavailable {
        /// The country.
        country: CountryCode,
    },
    /// The provider cannot replace proxies.
    Unsupported,
    /// The proxy is already being replaced or is retired.
    NotEligible {
        /// The state it is in.
        state: ProxyState,
    },
    /// The provider refused the request; the proxy is back in `backoff`.
    Failed {
        /// Why.
        error: ProviderError,
    },
}

/// The pool at a glance.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct PoolSummary {
    /// Proxies per state, retired ones included.
    pub by_state: BTreeMap<ProxyState, usize>,
    /// Proxies that belong to the pool (every state but `retired`).
    pub live: usize,
    /// Those of them whose provider is no longer the configured one: they
    /// stay in use and nothing syncs them (F343).
    pub former_provider: usize,
    /// Proxies a request may use (`healthy` or `degraded`).
    pub usable: usize,
    /// Whether a leak is on record; see the module documentation.
    pub egress_unsafe: bool,
    /// Replacements requested in the current budget window.
    pub replacements_this_month: u32,
    /// The budget of one window.
    pub replacements_per_month: u32,
    /// Where the current budget window began.
    pub budget_window_start: Timestamp,
    /// What the window is: the provider's subscription term, or the UTC
    /// calendar month when the account reports none.
    pub budget_window: BudgetWindow,
}

/// What the replacement budget is counted over.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum BudgetWindow {
    /// The provider's subscription term, which is what the provider counts
    /// its own quota over.
    Term,
    /// The UTC calendar month: the provider reported no term.
    Month,
}

impl BudgetWindow {
    /// The stable lowercase name.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Term => "term",
            Self::Month => "month",
        }
    }
}

/// What one maintenance pass did.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TickReport {
    /// Proxies whose backoff ran out.
    pub expired: Vec<ProxyId>,
    /// Proxies the provider finished replacing.
    pub replaced: Vec<ProxyId>,
    /// Proxies whose replacement the provider failed, or lost.
    pub failed: Vec<ProxyId>,
    /// Proxies for which a replacement was requested.
    pub requested: Vec<ProxyId>,
}

/// What the pool is built from.
pub struct PoolParts {
    /// The store.
    pub store: Store,
    /// The provider; `None` when none is configured.
    pub provider: Option<Arc<dyn ProxyProvider>>,
    /// The cipher for credentials at rest.
    pub cipher: CredentialCipher,
    /// The state machine's numbers.
    pub rules: PoolRules,
    /// Syncs in a row a proxy must be missing before it is retired.
    pub missing_syncs: u32,
    /// Where alerts go.
    pub alerts: Arc<dyn AlertSink>,
    /// The source of time.
    pub clock: Arc<dyn Clock>,
    /// Seed of every random choice the pool and its health checks make.
    pub seed: Seed,
}

impl std::fmt::Debug for PoolParts {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PoolParts")
            .field("provider", &self.provider)
            .field("rules", &self.rules)
            .field("missing_syncs", &self.missing_syncs)
            .field("seed", &self.seed)
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Default)]
struct Memory {
    /// Syncs in a row each proxy has been missing from the provider's list.
    missing: HashMap<ProxyId, u32>,
    /// The account as last read.
    account: Option<AccountInfo>,
    /// Alerts that were raised and whose cause still stands.
    standing: HashSet<(AlertKind, Option<ProxyId>)>,
    /// When real traffic last went through each proxy.
    traffic: HashMap<ProxyId, Timestamp>,
    /// When real traffic last failed at each proxy.
    traffic_failed: HashMap<ProxyId, Timestamp>,
    /// When each replacement in flight was last asked about.
    polled: HashMap<ProxyId, Timestamp>,
    /// The budget window the budget alert was last raised for.
    budget_alert: Option<Timestamp>,
    /// The account problems last alerted on.
    account_problems: Vec<String>,
    /// The accepted automatic replacement settings last noted as on.
    accepted_auto_replace: Vec<&'static str>,
    /// Proxies due for a replacement the provider cannot make, whose
    /// `replacement_unsupported` event is written for this episode.
    unreplaceable: HashSet<ProxyId>,
    /// Proxies whose replacement did not happen, until they need none: how
    /// often it was tried, and when it may be tried again (F657).
    refused: HashMap<ProxyId, (u32, Timestamp)>,
}

/// The proxy pool. See the module documentation.
pub struct Pool {
    store: Store,
    provider: Option<Arc<dyn ProxyProvider>>,
    cipher: CredentialCipher,
    rules: PoolRules,
    missing_syncs: u32,
    alerts: Arc<dyn AlertSink>,
    clock: Arc<dyn Clock>,
    seed: Seed,
    memory: Mutex<Memory>,
    events: broadcast::Sender<PoolEvent>,
}

impl std::fmt::Debug for Pool {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Pool")
            .field("provider", &self.provider)
            .field("rules", &self.rules)
            .field("missing_syncs", &self.missing_syncs)
            .field("seed", &self.seed)
            .finish_non_exhaustive()
    }
}

impl Pool {
    /// A pool from its parts.
    pub fn new(parts: PoolParts) -> Self {
        let (events, _) = broadcast::channel(256);
        Self {
            store: parts.store,
            provider: parts.provider,
            cipher: parts.cipher,
            rules: parts.rules,
            missing_syncs: parts.missing_syncs.max(1),
            alerts: parts.alerts,
            clock: parts.clock,
            seed: parts.seed,
            memory: Mutex::new(Memory::default()),
            events,
        }
    }

    /// The pool the configuration describes: its provider, its rules, the
    /// system clock and a fresh seed, which is logged.
    ///
    /// # Errors
    ///
    /// Fails when the provider client cannot be built. A configuration that
    /// loaded has a valid master key and static list.
    pub fn from_config(
        config: &Config,
        store: Store,
        alerts: Arc<dyn AlertSink>,
    ) -> Result<Self, PoolError> {
        let provider: Option<Arc<dyn ProxyProvider>> = match config.proxy_provider() {
            // The operator's own authorities (`http.ca_file`, F191) reach
            // the provider's API client too.
            ResolvedProvider::Webshare => Some(Arc::new(WebshareProvider::trusting(
                &config.webshare,
                kage_http::trust_anchor(&config.http)
                    .map_err(PoolError::Setup)?
                    .as_deref(),
            )?)),
            ResolvedProvider::Static => Some(Arc::new(
                StaticListProvider::from_config(&config.proxies)
                    .map_err(|error| PoolError::Setup(error.to_string()))?,
            )),
            ResolvedProvider::ListUrl => Some(Arc::new(ListUrlProvider::from_config(
                &config.list_url,
                kage_http::trust_anchor(&config.http)
                    .map_err(PoolError::Setup)?
                    .as_deref(),
            )?)),
            ResolvedProvider::None => None,
        };
        // A UUIDv7 carries 74 random bits; the seed spreads schedules, it
        // does not protect anything.
        let seed = Seed::derive("proxy-pool", &[uuid::Uuid::now_v7().as_bytes()]);
        tracing::info!(
            provider = config.proxy_provider().as_str(),
            %seed,
            "proxy pool configured"
        );
        Ok(Self::new(PoolParts {
            store,
            provider,
            cipher: CredentialCipher::from_config(&config.secrets)?,
            rules: PoolRules::from_config(config),
            missing_syncs: config.proxies.missing_syncs,
            alerts,
            clock: Arc::new(SystemClock),
            seed,
        }))
    }

    /// The state machine's numbers.
    pub const fn rules(&self) -> &PoolRules {
        &self.rules
    }

    /// The pool's source of time.
    pub fn clock(&self) -> &Arc<dyn Clock> {
        &self.clock
    }

    /// The seed of the pool's random choices.
    pub const fn seed(&self) -> &Seed {
        &self.seed
    }

    /// Which provider the pool syncs with, if any.
    pub fn provider_kind(&self) -> Option<ProxyProviderKind> {
        self.provider.as_ref().map(|provider| provider.kind())
    }

    /// What the provider can do besides listing; `None` without a
    /// provider.
    pub fn capabilities(&self) -> Option<Capabilities> {
        self.provider
            .as_ref()
            .map(|provider| provider.capabilities())
    }

    /// Whether the provider offers `operation`; `false` without one.
    pub fn offers(&self, operation: Operation) -> bool {
        self.capabilities()
            .is_some_and(|capabilities| capabilities.offers(operation))
    }

    /// Pool events as they happen. A subscriber that falls more than 256
    /// events behind loses the oldest ones; the stored health events are
    /// the complete record.
    pub fn subscribe(&self) -> broadcast::Receiver<PoolEvent> {
        self.events.subscribe()
    }

    fn memory(&self) -> MutexGuard<'_, Memory> {
        self.memory.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn provider(&self) -> Result<&Arc<dyn ProxyProvider>, PoolError> {
        self.provider.as_ref().ok_or(PoolError::NoProvider)
    }

    /// A number in `0..1` that depends only on the pool seed and `parts`,
    /// so a recorded seed replays the same choices.
    pub(crate) fn unit(&self, label: &str, parts: &[&[u8]]) -> f64 {
        let mut all: Vec<&[u8]> = Vec::with_capacity(parts.len() + 1);
        all.push(self.seed.as_bytes());
        all.extend_from_slice(parts);
        Seed::derive(label, &all).rng().unit()
    }

    fn backoff_jitter(&self, proxy: ProxyId, at: Timestamp) -> f64 {
        self.unit(
            "proxy-backoff",
            &[
                proxy.as_uuid().as_bytes(),
                &at.as_millisecond().to_le_bytes(),
            ],
        )
    }

    // --- Reading ----------------------------------------------------------

    /// Every proxy, retired ones included, oldest first.
    ///
    /// # Errors
    ///
    /// Fails when the store fails.
    pub async fn proxies(&self) -> Result<Vec<Proxy>, PoolError> {
        Ok(self.store.proxies().list(None).await?)
    }

    /// Every proxy that still belongs to the pool, oldest first.
    ///
    /// # Errors
    ///
    /// Fails when the store fails.
    pub async fn live(&self) -> Result<Vec<Proxy>, PoolError> {
        Ok(self.store.proxies().list_live(None).await?)
    }

    /// One proxy.
    ///
    /// # Errors
    ///
    /// Fails when the store fails.
    pub async fn get(&self, id: ProxyId) -> Result<Option<Proxy>, PoolError> {
        Ok(self.store.proxies().get(id).await?)
    }

    /// The proxy's address with its credentials opened.
    ///
    /// # Errors
    ///
    /// Fails when a credential does not open: the master key is not the one
    /// it was sealed with. The next sync with the provider seals the
    /// credentials again.
    pub fn endpoint(&self, proxy: &Proxy) -> Result<ProxyEndpoint, CryptoError> {
        Ok(ProxyEndpoint {
            id: proxy.id,
            host: proxy.host.clone(),
            port: proxy.port,
            username: self
                .cipher
                .open(proxy.id, CredentialField::Username, &proxy.username)?,
            password: self
                .cipher
                .open(proxy.id, CredentialField::Password, &proxy.password)?,
            scheme: proxy.scheme,
        })
    }

    /// Whether a leak is on record. While this is `true` nothing may be
    /// fetched; see the module documentation for the contract.
    ///
    /// # Errors
    ///
    /// Fails when the store fails. A caller that cannot read the flag must
    /// treat it as set.
    pub async fn egress_unsafe(&self) -> Result<bool, PoolError> {
        Ok(self.store.proxies().any_leak().await?)
    }

    /// The account as the provider last reported it.
    pub fn account(&self) -> Option<AccountInfo> {
        self.memory().account.clone()
    }

    /// The pool at a glance.
    ///
    /// # Errors
    ///
    /// Fails when the store fails.
    pub async fn summary(&self) -> Result<PoolSummary, PoolError> {
        let proxies = self.proxies().await?;
        let mut by_state: BTreeMap<ProxyState, usize> =
            ProxyState::ALL.iter().map(|state| (*state, 0)).collect();
        for proxy in &proxies {
            *by_state.entry(proxy.state).or_insert(0) += 1;
        }
        let now = self.clock.now();
        let (window, kind) = self.budget_window(now);
        Ok(PoolSummary {
            live: proxies.iter().filter(|proxy| proxy.state.is_live()).count(),
            former_provider: proxies
                .iter()
                .filter(|proxy| proxy.state.is_live() && self.is_former(proxy))
                .count(),
            usable: proxies
                .iter()
                .filter(|proxy| proxy.state.is_usable())
                .count(),
            by_state,
            egress_unsafe: proxies.iter().any(Proxy::leak_detected),
            replacements_this_month: self.store.proxies().replacements_since(window).await?,
            replacements_per_month: self.rules.replacements_per_month,
            budget_window_start: window,
            budget_window: kind,
        })
    }

    /// Where the window of the replacement budget began at `now`, and what
    /// it is. The provider counts its own quota per subscription term, so
    /// the budget follows the term the account last reported (spec §7.2);
    /// before the account was read, or for a provider without terms, it is
    /// the UTC calendar month.
    pub fn budget_window(&self, now: Timestamp) -> (Timestamp, BudgetWindow) {
        let term = self
            .memory()
            .account
            .as_ref()
            .and_then(|account| account.term_started_at.zip(account.term_ends_at));
        let start = budget_window_start(now, term);
        let kind = if term.is_some_and(|(from, to)| from < to && from <= now) {
            BudgetWindow::Term
        } else {
            BudgetWindow::Month
        };
        (start, kind)
    }

    /// When the window of [`Pool::budget_window`] ends: the end of the
    /// provider's term, or the start of the next UTC month.
    pub fn budget_window_end(&self, now: Timestamp) -> Timestamp {
        let (start, kind) = self.budget_window(now);
        let term = self
            .memory()
            .account
            .as_ref()
            .and_then(|account| account.term_started_at.zip(account.term_ends_at));
        if let (BudgetWindow::Term, Some((from, to))) = (kind, term) {
            return start + (to - from);
        }
        // The first day of the month after the one `start` is in.
        next_local_midnight(utc_midnight(utc_day(start).last_of_month()), "UTC")
    }

    /// The bytes the provider counted for the whole account from `since`
    /// on: what it bills, whoever sent them. `None` without a provider, or
    /// when the provider reports no traffic figures.
    ///
    /// # Errors
    ///
    /// Fails when the provider cannot be asked.
    pub async fn provider_traffic_since(&self, since: Timestamp) -> Result<Option<u64>, PoolError> {
        let Some(provider) = &self.provider else {
            return Ok(None);
        };
        // A provider that counts nothing leaves Kage's own count to judge.
        if !provider.capabilities().stats {
            return Ok(None);
        }
        let hours = provider.stats(since).await?;
        if hours.is_empty() {
            return Ok(None);
        }
        Ok(Some(hours.iter().fold(0_u64, |total, hour| {
            total.saturating_add(hour.bytes)
        })))
    }

    // --- Hooks ------------------------------------------------------------

    /// Tells the pool that a real request just succeeded through a proxy.
    /// The health checker postpones that proxy's next active probe: a proxy
    /// that just served a page is known to be reachable.
    pub fn report_traffic_ok(&self, proxy: ProxyId) {
        let now = self.clock.now();
        self.memory().traffic.insert(proxy, now);
    }

    /// Tells the pool that a real request just failed at a proxy, before
    /// the site had a say: the proxy could not be reached or refused the
    /// tunnel, or it had said nothing when the request's time was up (F569).
    /// The health checker probes that proxy at its next turn
    /// instead of when it is due (F108); the probe, not the request, says
    /// what the proxy is.
    pub fn report_traffic_failed(&self, proxy: ProxyId) {
        let now = self.clock.now();
        self.memory().traffic_failed.insert(proxy, now);
    }

    /// When real traffic last failed at a proxy, as reported with
    /// [`Pool::report_traffic_failed`].
    pub fn last_traffic_failure(&self, proxy: ProxyId) -> Option<Timestamp> {
        self.memory().traffic_failed.get(&proxy).copied()
    }

    /// When real traffic last succeeded through a proxy, as reported with
    /// [`Pool::report_traffic_ok`].
    pub fn last_traffic(&self, proxy: ProxyId) -> Option<Timestamp> {
        self.memory().traffic.get(&proxy).copied()
    }

    // --- Alerts and events ------------------------------------------------

    /// Raises an alert unless the same one is already standing.
    pub(crate) fn raise_once(&self, alert: Alert) {
        let key = (alert.kind, alert.subject.map(ProxyId::from_uuid));
        if self.memory().standing.insert(key) {
            self.alerts.raise(alert);
        }
    }

    /// Marks an alert's cause as gone, so it is raised again next time.
    /// Returns whether it was standing.
    pub(crate) fn settle(&self, kind: AlertKind, proxy: Option<ProxyId>) -> bool {
        self.memory().standing.remove(&(kind, proxy))
    }

    pub(crate) fn alert(
        &self,
        kind: AlertKind,
        severity: AlertSeverity,
        message: &str,
        details: serde_json::Value,
    ) -> Alert {
        Alert::new(kind, severity, message, details).at(self.clock.now())
    }

    /// A health event about a proxy, or about the pool when `subject` is
    /// `None`, dated now.
    fn health_event(
        &self,
        subject: Option<ProxyId>,
        kind: &str,
        severity: AlertSeverity,
        details: serde_json::Value,
    ) -> HealthEvent {
        HealthEvent {
            id: HealthEventId::new(),
            at: self.clock.now(),
            subject_kind: if subject.is_some() {
                SubjectKind::Proxy
            } else {
                SubjectKind::System
            },
            subject_id: subject.map(|proxy| proxy.as_uuid()),
            kind: kind.to_owned(),
            severity,
            details,
        }
    }

    /// Stores a health event that records nothing the pool wrote at the
    /// same moment. A failure to store it is logged and does not fail the
    /// operation it describes.
    async fn event(
        &self,
        subject: Option<ProxyId>,
        kind: &str,
        severity: AlertSeverity,
        details: serde_json::Value,
    ) {
        let event = self.health_event(subject, kind, severity, details);
        if let Err(error) = self.store.health_events().insert(&event).await {
            tracing::error!(%error, kind, "cannot store the health event");
        }
    }

    fn publish(&self, event: PoolEvent) {
        // No subscriber is not an error.
        let _ = self.events.send(event);
    }

    /// The health events that record what the state machine did to a proxy,
    /// `proxy` being the proxy as it is afterwards. They are written in the
    /// transaction that changes the proxy (`modify_noting`), so that nobody
    /// reads a proxy in a state whose event is not there yet (follow-up
    /// F65); what [`Pool::handle`] does afterwards is only announced.
    fn records(&self, proxy: &Proxy, effects: &[Effect], cause: &str) -> Vec<HealthEvent> {
        let subject = Some(proxy.id);
        effects
            .iter()
            .filter_map(|effect| match effect {
                Effect::StateChanged { from, to } => Some(self.health_event(
                    subject,
                    "proxy_state_changed",
                    AlertSeverity::Info,
                    json!({
                        "from": from, "to": to, "cause": cause,
                        "consecutive_failures": proxy.consecutive_failures,
                        "backoff_count": proxy.backoff_count,
                        "backoff_until": proxy.backoff_until,
                    }),
                )),
                Effect::GeoObserved { current } => Some(self.health_event(
                    subject,
                    "proxy_geo_observed",
                    AlertSeverity::Info,
                    json!({ "current": current, "provider_country": proxy.country }),
                )),
                Effect::GeoChanged { previous, current } => Some(self.health_event(
                    subject,
                    "proxy_geo_changed",
                    AlertSeverity::Warning,
                    json!({ "previous": previous, "current": current }),
                )),
                Effect::GeoMismatchCleared => Some(self.health_event(
                    subject,
                    "proxy_geo_mismatch_cleared",
                    AlertSeverity::Info,
                    json!({}),
                )),
                Effect::ExitSharedCleared => Some(self.health_event(
                    subject,
                    "proxy_exit_shared_cleared",
                    AlertSeverity::Info,
                    json!({}),
                )),
                Effect::ReputationRecovered => Some(self.health_event(
                    subject,
                    "proxy_reputation_recovered",
                    AlertSeverity::Info,
                    json!({}),
                )),
                Effect::Leak { .. }
                | Effect::LeakCleared
                | Effect::GeoMismatch { .. }
                | Effect::ExitShared { .. }
                | Effect::ReputationBad { .. }
                | Effect::UsageTypeSuspicious { .. } => None,
            })
            .collect()
    }

    /// Announces what the state machine reported, once the proxy and the
    /// events of [`Pool::records`] are stored: the log, the alerts and the
    /// published events.
    // One arm per effect; splitting it would only scatter the list.
    #[allow(clippy::too_many_lines)]
    async fn handle(&self, proxy: &Proxy, effects: Vec<Effect>, cause: &str) {
        let mut state_changed = false;
        for effect in effects {
            match effect {
                Effect::StateChanged { from, to } => {
                    state_changed = true;
                    tracing::info!(
                        proxy = %proxy.id,
                        from = from.as_str(),
                        to = to.as_str(),
                        cause,
                        "proxy changed state"
                    );
                    self.publish(PoolEvent::StateChanged {
                        proxy: proxy.id,
                        from,
                        to,
                    });
                }
                Effect::Leak { exit_ip } => {
                    self.raise_once(
                        self.alert(
                            AlertKind::ProxyLeak,
                            AlertSeverity::Critical,
                            "a proxy let the host's own address through; it is parked in backoff",
                            json!({ "host": proxy.host, "port": proxy.port, "exit_ip": exit_ip }),
                        )
                        .about(proxy.id),
                    );
                    self.raise_once(self.alert(
                        AlertKind::EgressUnsafe,
                        AlertSeverity::Critical,
                        "egress is unsafe: a proxy leaked the host address, so nothing may be \
                         fetched until a probe through it shows a distinct exit address or an \
                         operator clears the flag",
                        json!({ "proxy": proxy.id }),
                    ));
                    self.publish(PoolEvent::EgressUnsafe(true));
                }
                Effect::LeakCleared => self.leak_cleared(proxy.id, "probe").await,
                Effect::GeoObserved { .. } => {
                    self.publish(PoolEvent::GeoChanged { proxy: proxy.id });
                }
                Effect::GeoChanged { .. } => {
                    tracing::warn!(proxy = %proxy.id, "the geo record of a proxy changed");
                    self.publish(PoolEvent::GeoChanged { proxy: proxy.id });
                }
                Effect::GeoMismatch { provider, observed } => {
                    self.raise_once(geo_mismatch(proxy, provider, observed).at(self.clock.now()));
                }
                Effect::GeoMismatchCleared => {
                    self.settle(AlertKind::ProxyGeoMismatch, Some(proxy.id));
                }
                Effect::ExitShared { with } => {
                    self.raise_once(
                        self.alert(
                            AlertKind::ProxyExitShared,
                            AlertSeverity::Warning,
                            "a proxy leaves by the exit address of an older one: two personas \
                             would share one address, so it carries nothing (neither a persona \
                             nor level 0) until the list is fixed",
                            json!({
                                "with": with,
                                "exit_ip": proxy.last_health.as_ref().and_then(|health| health.exit_ip),
                                "host": proxy.host, "port": proxy.port,
                            }),
                        )
                        .about(proxy.id),
                    );
                    self.publish(PoolEvent::ExitShared { proxy: proxy.id });
                }
                Effect::ExitSharedCleared => {
                    self.settle(AlertKind::ProxyExitShared, Some(proxy.id));
                    self.publish(PoolEvent::ExitShared { proxy: proxy.id });
                }
                Effect::ReputationBad { score } => self.raise_once(
                    self.alert(
                        AlertKind::ProxyReputationBad,
                        AlertSeverity::Warning,
                        "the reputation provider scores a proxy's address as bad",
                        json!({ "score": score, "bad_score": self.rules.bad_score }),
                    )
                    .about(proxy.id),
                ),
                Effect::ReputationRecovered => {
                    self.settle(AlertKind::ProxyReputationBad, Some(proxy.id));
                }
                Effect::UsageTypeSuspicious { usage_type } => {
                    // Raised on every change into a suspicious type.
                    self.settle(AlertKind::ReputationUsageTypeSuspicious, Some(proxy.id));
                    self.raise_once(
                        self.alert(
                            AlertKind::ReputationUsageTypeSuspicious,
                            AlertSeverity::Warning,
                            "the reputation provider classifies a residential proxy's address as \
                             data center or hosting space; consider `kage proxy replace`",
                            json!({ "usage_type": usage_type, "host": proxy.host }),
                        )
                        .about(proxy.id),
                    );
                }
            }
        }
        if state_changed {
            self.republish_states().await;
        }
    }

    /// A leak record is gone; if it was the last one the flag is cleared.
    async fn leak_cleared(&self, proxy: ProxyId, by: &str) {
        self.settle(AlertKind::ProxyLeak, Some(proxy));
        match self.store.proxies().any_leak().await {
            Ok(false) => {
                self.settle(AlertKind::EgressUnsafe, None);
                tracing::warn!(%proxy, by, "egress is safe again: no leak is on record");
                self.event(
                    None,
                    "egress_safe",
                    AlertSeverity::Warning,
                    json!({ "proxy": proxy, "cleared_by": by }),
                )
                .await;
                self.publish(PoolEvent::EgressUnsafe(false));
            }
            Ok(true) => {}
            Err(error) => tracing::error!(%error, "cannot read the egress flag"),
        }
    }

    /// An operator declares every recorded leak dealt with. Returns the
    /// proxies whose leak record was cleared. The proxies stay parked until
    /// their next probe, which decides again.
    ///
    /// # Errors
    ///
    /// Fails when the store fails.
    pub async fn clear_egress_unsafe(&self) -> Result<Vec<ProxyId>, PoolError> {
        let mut cleared = Vec::new();
        for proxy in self.proxies().await? {
            if !proxy.leak_detected() {
                continue;
            }
            let changed = self
                .store
                .proxies()
                .modify(proxy.id, machine::clear_leak)
                .await?;
            if changed == Some(true) {
                cleared.push(proxy.id);
                self.leak_cleared(proxy.id, "operator").await;
            }
        }
        Ok(cleared)
    }

    // --- Health -------------------------------------------------------------

    /// The live proxies of the pool, without the host's own rows, which
    /// no upkeep touches.
    async fn pooled_live(&self) -> Result<Vec<Proxy>, PoolError> {
        let mut live = self.store.proxies().list_live(None).await?;
        live.retain(|proxy| proxy.provider != ProxyProviderKind::Host);
        Ok(live)
    }

    /// Whether more than half of the pool is failing right now, counting
    /// `failing` as failed whatever its record says. The cause is then on
    /// the path (the host's network, the provider's gateway, the echo), not
    /// in the addresses.
    fn outage_suspected(live: &[Proxy], failing: Option<ProxyId>) -> bool {
        let probed: Vec<&Proxy> = live
            .iter()
            // The host's own rows are never probed.
            .filter(|proxy| proxy.provider != ProxyProviderKind::Host)
            .filter(|proxy| {
                matches!(
                    proxy.state,
                    ProxyState::New
                        | ProxyState::Healthy
                        | ProxyState::Degraded
                        | ProxyState::Backoff
                )
            })
            .collect();
        if probed.len() < MIN_POOL_FOR_SHARES {
            return false;
        }
        let down = probed
            .iter()
            .filter(|proxy| {
                failing == Some(proxy.id)
                    || proxy
                        .last_health
                        .as_ref()
                        .is_some_and(|health| !health.reachable)
            })
            .count();
        down * 2 > probed.len()
    }

    /// The oldest other live proxy whose last probe saw the exit address
    /// this report saw, when it is older than proxy `id`: the later of two
    /// proxies that leave by one address carries nothing (decision D6).
    /// The host's own rows share the host's address by design and are
    /// never compared.
    ///
    /// Only a latest probe that read an address counts (F177): one whose
    /// latest probe failed (down, in backoff) leaves by no address now, and
    /// the address it kept from its last good probe may be another proxy's
    /// today (a restarted container, a provider's reassignment). Comparing
    /// with that stale address would mark the proxy that has it now, and
    /// retire its persona for good.
    fn shared_exit(live: &[Proxy], id: ProxyId, report: &ProbeReport) -> Option<ProxyId> {
        let exit = report.exit.as_ref().ok()?.ip;
        let this = live.iter().find(|proxy| proxy.id == id)?;
        live.iter()
            .filter(|other| other.id != id && other.provider != ProxyProviderKind::Host)
            .filter(|other| {
                other
                    .last_health
                    .as_ref()
                    .filter(|health| health.reachable)
                    .and_then(|health| health.exit_ip)
                    == Some(exit)
            })
            .filter(|other| (other.created_at, other.id) < (this.created_at, this.id))
            .min_by_key(|other| (other.created_at, other.id))
            .map(|other| other.id)
    }

    /// The older proxy that `report` would mark proxy `id` for
    /// ([`Self::shared_exit`]), where its own address was read before `since`
    /// and it can be asked again. Addresses may have moved since then, as over
    /// a restart, and the mark retires a persona for good (F651).
    pub(crate) async fn unconfirmed_sharer(
        &self,
        id: ProxyId,
        report: &ProbeReport,
        since: Timestamp,
    ) -> Result<Option<Proxy>, PoolError> {
        if report.exit.is_err() || report.leak == Some(true) {
            return Ok(None);
        }
        let live = self.store.proxies().list_live(None).await?;
        let Some(sharer) = Self::shared_exit(&live, id, report) else {
            return Ok(None);
        };
        Ok(live.into_iter().find(|proxy| {
            proxy.id == sharer
                && matches!(
                    proxy.state,
                    ProxyState::New | ProxyState::Healthy | ProxyState::Degraded
                )
                && proxy
                    .last_health
                    .as_ref()
                    .is_some_and(|health| health.checked_at < since)
        }))
    }

    /// Applies one probe to a proxy and stores the result. Returns the
    /// proxy as it is afterwards, or `None` when it does not exist.
    ///
    /// # Errors
    ///
    /// Fails when the store fails; nothing is changed in that case.
    pub async fn record_probe(
        &self,
        id: ProxyId,
        report: &ProbeReport,
    ) -> Result<Option<Proxy>, PoolError> {
        let live = self.store.proxies().list_live(None).await?;
        let failed = report.exit.is_err();
        let outage = failed && Self::outage_suspected(&live, Some(id));
        // Under the outage guard what a probe says moves the published
        // states without a change of state (F151): before, during and at
        // the end of a suspected outage the gauge is published again.
        let guarded = outage || Self::outage_suspected(&live, None);
        let shared = Self::shared_exit(&live, id, report);
        let jitter = self.backoff_jitter(id, report.at);
        let rules = self.rules;
        let cause = match (&report.exit, report.leak) {
            (Ok(_), Some(true)) => "leak",
            (Ok(_), _) => "probe_ok",
            (Err(failure), _) => failure.as_str(),
        };
        let Some((proxy, effects)) = self
            .store
            .proxies()
            .modify_noting(id, |proxy| {
                let mut effects = machine::mark_shared_exit(proxy, report, shared);
                // A probe of a proxy still in backoff (an operator's look,
                // F129) ends the backoff when it passes; one that fails is
                // only recorded: the cycle is the backoff's, not the look's.
                effects.extend(machine::end_backoff_on_pass(proxy, report));
                effects.extend(machine::apply_probe(proxy, report, outage, jitter, &rules));
                let records = self.records(proxy, &effects, cause);
                ((proxy.clone(), effects), records)
            })
            .await?
        else {
            return Ok(None);
        };

        if outage {
            self.raise_once(self.alert(
                AlertKind::PoolOutageSuspected,
                AlertSeverity::Critical,
                "more than half of the proxy pool is failing at once; failure counters are \
                 frozen because the cause is on the path, not in the addresses",
                json!({ "live": live.len() }),
            ));
        } else if !failed {
            // This proxy answers: see whether the outage is over.
            let rest: Vec<Proxy> = live.into_iter().filter(|other| other.id != id).collect();
            let mut now_live = rest;
            now_live.push(proxy.clone());
            if !Self::outage_suspected(&now_live, None)
                && self.settle(AlertKind::PoolOutageSuspected, None)
            {
                self.event(None, "pool_outage_cleared", AlertSeverity::Info, json!({}))
                    .await;
            }
        }
        self.handle(&proxy, effects, cause).await;
        if guarded {
            self.republish_states().await;
        }
        Ok(Some(proxy))
    }

    /// Applies one reputation lookup to a proxy and stores the result.
    ///
    /// # Errors
    ///
    /// Fails when the store fails.
    pub async fn record_reputation(
        &self,
        id: ProxyId,
        report: &ReputationReport,
    ) -> Result<Option<Proxy>, PoolError> {
        let rules = self.rules;
        let Some((proxy, effects)) = self
            .store
            .proxies()
            .modify_noting(id, |proxy| {
                let effects = machine::apply_reputation(proxy, report, &rules);
                let records = self.records(proxy, &effects, "reputation");
                ((proxy.clone(), effects), records)
            })
            .await?
        else {
            return Ok(None);
        };
        self.handle(&proxy, effects, "reputation").await;
        Ok(Some(proxy))
    }

    /// Ends a proxy's backoff now, whatever time it has left, so that it
    /// can be probed at once. For an operator's `kage proxy health`.
    ///
    /// # Errors
    ///
    /// Fails when the store fails.
    pub async fn end_backoff(&self, id: ProxyId) -> Result<Option<Proxy>, PoolError> {
        self.expire(id, true).await
    }

    async fn expire(&self, id: ProxyId, force: bool) -> Result<Option<Proxy>, PoolError> {
        let now = self.clock.now();
        let cause = if force { "operator" } else { "backoff_expired" };
        let Some((proxy, effects)) = self
            .store
            .proxies()
            .modify_noting(id, |proxy| {
                let effects = machine::expire_backoff(proxy, now, force);
                let records = self.records(proxy, &effects, cause);
                ((proxy.clone(), effects), records)
            })
            .await?
        else {
            return Ok(None);
        };
        self.handle(&proxy, effects, cause).await;
        Ok(Some(proxy))
    }

    // --- Sync with the provider ---------------------------------------------

    /// Brings the pool in step with the provider's list (spec §7.2): new
    /// addresses are added as `new`, changed credentials and locations are
    /// taken over, and addresses the provider no longer lists are retired,
    /// carefully. A proxy is retired at once only when the provider's own
    /// log says it was replaced; otherwise only after it has been missing
    /// from `missing_syncs` lists in a row; and never on the word of a list
    /// that is empty, or shorter than half the pool unless it is the
    /// operator's own ([`ProxyProvider::list_is_the_operators_own`], F72).
    /// A listed address a former provider's proxy already has is that proxy:
    /// its row goes over to this provider, with its persona (F343).
    ///
    /// Without a provider this does nothing.
    ///
    /// # Errors
    ///
    /// Fails when the provider or the store fails; an alert is raised for
    /// a provider failure.
    // The steps of one sync, in the order they must happen.
    #[allow(clippy::too_many_lines)]
    pub async fn reconcile(&self) -> Result<ReconcileReport, PoolError> {
        let Some(provider) = &self.provider else {
            return Ok(ReconcileReport::default());
        };
        let kind = provider.kind();
        let listed = match provider.list().await {
            Ok(listed) => {
                self.settle(AlertKind::ProviderSyncFailed, None);
                self.settle(AlertKind::StaticListInvalid, None);
                listed
            }
            Err(error) => {
                let (alert, message, why) = match &error {
                    ProviderError::InvalidList(why) => (
                        AlertKind::StaticListInvalid,
                        "the declared proxy list's file changed and does not parse; the last \
                         good list stays in force",
                        why.clone(),
                    ),
                    ProviderError::UnreadableList(why) => (
                        AlertKind::StaticListInvalid,
                        "the declared proxy list's file cannot be read; the last good list \
                         stays in force",
                        why.clone(),
                    ),
                    _ => (
                        AlertKind::ProviderSyncFailed,
                        "the proxy provider's list could not be read; the pool keeps what it has",
                        error.to_string(),
                    ),
                };
                let details = json!({ "error": why });
                self.raise_once(self.alert(alert, AlertSeverity::Warning, message, details));
                return Err(error.into());
            }
        };
        let now = self.clock.now();
        self.end_former_replacements(&self.former().await?, now)
            .await?;
        let former = self.former().await?;
        let live = self.store.proxies().list_live(Some(kind)).await?;
        let mut report = ReconcileReport {
            listed: listed.len(),
            ..ReconcileReport::default()
        };

        for item in &listed {
            let known = live
                .iter()
                .find(|proxy| proxy.provider_ref == item.provider_ref);
            if let Some(carried) = self.to_carry_over(&former, &live, &listed, item) {
                if let Some(known) = known {
                    // The provider gave the id to this address.
                    self.retire(known, now, "address_changed", &mut report)
                        .await?;
                }
                self.carry_over(carried, kind, item, &mut report).await?;
                continue;
            }
            match known {
                Some(known) if known.host == item.host && known.port == item.port => {
                    if self.take_over(known, kind, item).await? {
                        report.updated.push(known.id);
                    }
                }
                Some(known) => {
                    // The provider gave the id to another address: to the
                    // pool that is one proxy gone and another one arrived.
                    self.retire(known, now, "address_changed", &mut report)
                        .await?;
                    self.adopt(kind, item, now, &mut report).await?;
                }
                None => self.adopt(kind, item, now, &mut report).await?,
            }
        }

        let gone: Vec<&Proxy> = live
            .iter()
            .filter(|proxy| {
                !listed
                    .iter()
                    .any(|item| item.provider_ref == proxy.provider_ref)
            })
            .collect();
        report.gone = gone.len();
        // A proxy that is listed again starts from zero, also when the list
        // that names it is not believed below: only syncs in a row count.
        self.memory()
            .missing
            .retain(|id, _| gone.iter().any(|proxy| proxy.id == *id));
        // The operator's own file is taken at its word (F72): only an empty
        // one is doubted, which is what a file emptied by mistake looks like.
        let short = listed.len() * 2 < live.len();
        let own = provider.list_is_the_operators_own();
        report.suspect = !live.is_empty() && (listed.is_empty() || (short && !own));
        if report.suspect {
            self.raise_once(self.alert(
                AlertKind::ProviderListSuspect,
                AlertSeverity::Critical,
                if own {
                    "the declared proxy list is empty; nothing was retired on its word"
                } else {
                    "the provider's proxy list is empty or shorter than half the pool; nothing \
                     was retired on its word (`kage proxy retire` shows what it no longer names, \
                     and retires it where the list is right)"
                },
                json!({ "listed": listed.len(), "known": live.len() }),
            ));
            report.missing = gone.iter().map(|proxy| proxy.id).collect();
            return Ok(report);
        }
        self.settle(AlertKind::ProviderListSuspect, None);

        // Without a log of replaced proxies, a missing proxy is retired
        // after `missing_syncs` syncs only.
        let replaced = if gone.is_empty() || !provider.capabilities().replaced_log {
            Vec::new()
        } else {
            match provider.replaced(now - REPLACED_LOOKBACK).await {
                Ok(replaced) => replaced,
                Err(error) => {
                    tracing::warn!(%error, "cannot read the provider's log of replaced proxies");
                    Vec::new()
                }
            }
        };
        for proxy in &gone {
            let confirmed = replaced.iter().find(|entry| replaced_this(entry, proxy));
            let missed = {
                let mut memory = self.memory();
                let count = memory.missing.entry(proxy.id).or_insert(0);
                *count += 1;
                *count
            };
            if let Some(entry) = confirmed {
                if proxy.state != ProxyState::Replacing {
                    // Not a replacement Kage asked for.
                    let details = json!({
                        "reason": entry.reason, "host": proxy.host,
                        "replaced_with": entry.new_host, "at": entry.at,
                    });
                    if self
                        .rules
                        .accepted_auto_replace
                        .covers_reason(&entry.reason)
                    {
                        // The operator accepted this setting (decision D31):
                        // the swap is noted, and handled like any other.
                        tracing::info!(
                            proxy = %proxy.id, reason = %entry.reason,
                            "the provider replaced a proxy by itself, as accepted"
                        );
                        self.event(
                            Some(proxy.id),
                            "provider_replaced_proxy",
                            AlertSeverity::Info,
                            details,
                        )
                        .await;
                    } else {
                        self.alerts.raise(
                            self.alert(
                                AlertKind::ProviderReplacedProxy,
                                AlertSeverity::Warning,
                                "the provider replaced a proxy by itself",
                                details,
                            )
                            .about(proxy.id),
                        );
                    }
                }
                self.retire(proxy, now, &entry.reason, &mut report).await?;
            } else if missed >= self.missing_syncs {
                self.retire(proxy, now, "missing_from_provider", &mut report)
                    .await?;
            } else {
                report.missing.push(proxy.id);
            }
        }
        // One that is retired is counted no longer.
        self.memory()
            .missing
            .retain(|id, _| report.missing.contains(id));
        if report.gone > 0 {
            tracing::info!(
                listed = report.listed,
                gone = report.gone,
                retired = report.gone - report.missing.len(),
                waiting = report.missing.len(),
                missing_syncs = self.missing_syncs,
                "entries are gone from the proxy list; each is retired once it was missing from \
                 enough syncs in a row"
            );
        }
        Ok(report)
    }

    /// Adds a proxy the provider lists and the pool does not know.
    async fn adopt(
        &self,
        kind: ProxyProviderKind,
        item: &ProviderProxy,
        now: Timestamp,
        report: &mut ReconcileReport,
    ) -> Result<(), PoolError> {
        let id = ProxyId::new();
        let proxy = Proxy {
            id,
            provider: kind,
            provider_ref: item.provider_ref.clone(),
            host: item.host.clone(),
            port: item.port,
            username: self
                .cipher
                .seal(id, CredentialField::Username, item.username.expose())?,
            password: self
                .cipher
                .seal(id, CredentialField::Password, item.password.expose())?,
            scheme: ProxyScheme::Http,
            country: item.country,
            locale: item.locale.clone(),
            timezone: item.timezone.clone(),
            city: item.city.clone(),
            asn: item.asn.clone(),
            state: ProxyState::New,
            consecutive_failures: 0,
            backoff_count: 0,
            backoff_until: None,
            failing_since: None,
            replacement: None,
            last_health: None,
            created_at: now,
            retired_at: None,
        };
        // The proxy and the event of its arrival are one write: a probe that
        // finds the proxy finds the event too.
        let added = self.health_event(
            Some(id),
            "proxy_added",
            AlertSeverity::Info,
            json!({
                "provider": kind, "provider_ref": proxy.provider_ref, "host": proxy.host,
                "port": proxy.port, "country": proxy.country, "locale": proxy.locale,
                "timezone": proxy.timezone, "city": proxy.city,
            }),
        );
        match self.store.proxies().insert_noting(&proxy, &[added]).await {
            Ok(()) => {}
            // Another process adopted it a moment ago.
            Err(error) if error.is_conflict() => return Ok(()),
            Err(error) => return Err(error.into()),
        }
        // A proxy's address is the operator's and a log may be public (the
        // nightly's on GitHub, F153): by its id at INFO, its address at DEBUG.
        tracing::info!(
            proxy = %id,
            country = proxy.country.map(|country| country.to_string()),
            "proxy added to the pool"
        );
        tracing::debug!(proxy = %id, host = %proxy.host, port = proxy.port, "the added proxy's address");
        self.publish(PoolEvent::Added { proxy: id });
        report.added.push(id);
        Ok(())
    }

    /// Takes over credentials and location the provider changed, and the
    /// row itself where it is a former provider's (F343): in one step, since
    /// a row that is the new provider's with the old one's country would
    /// cost its persona. Returns whether anything changed.
    async fn take_over(
        &self,
        known: &Proxy,
        kind: ProxyProviderKind,
        item: &ProviderProxy,
    ) -> Result<bool, PoolError> {
        let moves = known.provider != kind;
        let mut changed = Vec::new();
        // Credentials that no longer open (the master key was replaced) are
        // sealed again like changed ones.
        let stored = self.endpoint(known).ok();
        let same_login = stored.as_ref().is_some_and(|stored| {
            stored.username.expose() == item.username.expose()
                && stored.password.expose() == item.password.expose()
        });
        if !same_login {
            changed.push("credentials");
        }
        if known.country != item.country {
            changed.push("country");
        }
        if known.locale != item.locale {
            changed.push("locale");
        }
        if known.timezone != item.timezone {
            changed.push("timezone");
        }
        // What a declaring provider says of a proxy is its persona's
        // identity (ADR 0013); Webshare's country is a fallback only, and
        // what was one is a declaration once the row moves.
        let declaration_changed = kind.declares_identity()
            && (!known.provider.declares_identity()
                || changed
                    .iter()
                    .any(|field| matches!(*field, "country" | "locale" | "timezone")));
        if known.city != item.city {
            changed.push("city");
        }
        // An observed network wins over the provider's word.
        let fill_asn = known.asn.is_none() && item.asn.is_some();
        if fill_asn {
            changed.push("asn");
        }
        if changed.is_empty() && !moves {
            return Ok(false);
        }

        let username =
            self.cipher
                .seal(known.id, CredentialField::Username, item.username.expose())?;
        let password =
            self.cipher
                .seal(known.id, CredentialField::Password, item.password.expose())?;
        let noted = moves.then(|| {
            self.health_event(
                Some(known.id),
                "proxy_provider_changed",
                AlertSeverity::Info,
                json!({
                    "from": { "provider": known.provider, "provider_ref": known.provider_ref },
                    "to": { "provider": kind, "provider_ref": item.provider_ref },
                }),
            )
        });
        let written = self
            .store
            .proxies()
            .modify_noting(known.id, |proxy| {
                if moves && (!proxy.state.is_live() || proxy.provider != known.provider) {
                    return (false, Vec::new());
                }
                proxy.provider = kind;
                proxy.provider_ref.clone_from(&item.provider_ref);
                if !same_login {
                    proxy.username = username;
                    proxy.password = password;
                }
                proxy.country = item.country;
                proxy.locale.clone_from(&item.locale);
                proxy.timezone.clone_from(&item.timezone);
                proxy.city.clone_from(&item.city);
                if proxy.asn.is_none() {
                    proxy.asn.clone_from(&item.asn);
                }
                (true, noted.into_iter().collect())
            })
            .await;
        match written {
            Ok(Some(true)) => {}
            // Retired or moved by another process a moment ago, or that one
            // adopted the listed proxy.
            Ok(_) => return Ok(false),
            Err(error) if moves && error.is_conflict() => return Ok(false),
            Err(error) => return Err(error.into()),
        }
        if !changed.is_empty() {
            self.event(
                Some(known.id),
                "proxy_updated",
                AlertSeverity::Info,
                json!({ "changed": changed }),
            )
            .await;
        }
        if declaration_changed {
            self.publish(PoolEvent::DeclarationChanged { proxy: known.id });
        }
        Ok(true)
    }

    async fn retire(
        &self,
        proxy: &Proxy,
        now: Timestamp,
        reason: &str,
        report: &mut ReconcileReport,
    ) -> Result<(), PoolError> {
        let from = proxy.state;
        let retired = self
            .store
            .proxies()
            .modify_noting(proxy.id, |stored| {
                // One that went over to another provider since it was read is
                // not the one this was decided for.
                let same = stored.provider == proxy.provider
                    && stored.provider_ref == proxy.provider_ref;
                if !same || !machine::retire(stored, now) {
                    return (false, Vec::new());
                }
                let event = self.health_event(
                    Some(proxy.id),
                    "proxy_retired",
                    AlertSeverity::Warning,
                    json!({ "reason": reason, "from": from, "host": proxy.host, "port": proxy.port }),
                );
                (true, vec![event])
            })
            .await?;
        if retired != Some(true) {
            return Ok(());
        }
        tracing::warn!(proxy = %proxy.id, reason, "proxy retired");
        tracing::debug!(proxy = %proxy.id, host = %proxy.host, port = proxy.port, "the retired proxy's address");
        self.publish(PoolEvent::StateChanged {
            proxy: proxy.id,
            from,
            to: ProxyState::Retired,
        });
        {
            let mut memory = self.memory();
            memory.missing.remove(&proxy.id);
            memory.traffic.remove(&proxy.id);
            memory.polled.remove(&proxy.id);
            memory
                .standing
                .retain(|(_, subject)| *subject != Some(proxy.id));
        }
        report.retired.push((proxy.id, reason.to_owned()));
        Ok(())
    }

    /// Reads the provider account and alerts on what needs attention:
    /// automatic replacement switched on, a paused or throttled
    /// subscription, no replacements left. Kage reports these settings; it
    /// never changes them.
    ///
    /// # Errors
    ///
    /// Fails when there is no provider or it fails, and with
    /// [`ProviderError::Unsupported`] without asking when the provider
    /// keeps no account ([`PoolError::is_unsupported`]).
    pub async fn sync_account(&self) -> Result<AccountInfo, PoolError> {
        let provider = self.provider()?;
        if !provider.capabilities().account {
            return Err(ProviderError::unsupported(provider.kind(), Operation::Account).into());
        }
        let account = provider.account().await?;
        let previous = self.memory().account.replace(account.clone());
        if previous.as_ref() != Some(&account) {
            self.event(
                None,
                "provider_account",
                AlertSeverity::Info,
                serde_json::to_value(&account).unwrap_or_default(),
            )
            .await;
        }

        // A setting the operator accepted (`webshare.accepted_auto_replace`)
        // is noted when it is found on; any other one is an alert.
        let on = account.auto_replace.unwrap_or_default();
        let accepted = on.both(&self.rules.accepted_auto_replace).enabled();
        let unexpected = on.without(&self.rules.accepted_auto_replace).enabled();
        let newly_noted = {
            let mut memory = self.memory();
            let changed = memory.accepted_auto_replace != accepted;
            memory.accepted_auto_replace.clone_from(&accepted);
            changed && !accepted.is_empty()
        };
        if newly_noted {
            tracing::info!(
                enabled = ?accepted,
                "the provider account replaces proxies automatically, as accepted in \
                 webshare.accepted_auto_replace"
            );
            self.event(
                None,
                "provider_auto_replace_accepted",
                AlertSeverity::Info,
                json!({ "enabled": accepted }),
            )
            .await;
        }
        if unexpected.is_empty() {
            self.settle(AlertKind::ProviderAutoReplaceEnabled, None);
        } else {
            self.raise_once(self.alert(
                AlertKind::ProviderAutoReplaceEnabled,
                AlertSeverity::Warning,
                "the provider account replaces proxies automatically, so an address and its \
                 persona can change without Kage deciding it; switch these settings off in \
                 the provider's dashboard, or name them in webshare.accepted_auto_replace",
                json!({ "enabled": unexpected, "accepted": accepted }),
            ));
        }

        let mut problems = Vec::new();
        if account.paused == Some(true) {
            problems.push("the subscription is paused".to_owned());
        }
        if account.throttled == Some(true) {
            problems.push("the account is throttled".to_owned());
        }
        if account.replacements_available == Some(0) && account.replacements_total != Some(0) {
            problems.push("the plan has no proxy replacements left".to_owned());
        }
        let changed = {
            let mut memory = self.memory();
            let changed = memory.account_problems != problems;
            memory.account_problems.clone_from(&problems);
            changed
        };
        if changed && !problems.is_empty() {
            self.alerts.raise(self.alert(
                AlertKind::ProviderAccount,
                AlertSeverity::Warning,
                "the proxy provider account needs attention",
                json!({ "problems": problems }),
            ));
        }
        Ok(account)
    }

    // --- Replacement --------------------------------------------------------

    /// Asks the provider to replace a proxy, if the monthly budget, the
    /// provider's own quota and its stock in the same country allow it.
    ///
    /// # Errors
    ///
    /// Fails when there is no provider, no such proxy, or the store fails.
    /// A refusal by the budget or by the provider is an outcome, not an
    /// error.
    // Every way a request can end, in one place.
    #[allow(clippy::too_many_lines)]
    pub async fn request_replacement(
        &self,
        id: ProxyId,
        reason: ReplaceReason,
    ) -> Result<ReplacementOutcome, PoolError> {
        let stored = self.store.proxies().get(id).await?;
        // The host's own connection is nobody's to replace.
        if stored
            .as_ref()
            .is_some_and(|proxy| proxy.provider == ProxyProviderKind::Host)
        {
            return Ok(ReplacementOutcome::Unsupported);
        }
        let provider = self.provider()?;
        let proxy = stored.ok_or(PoolError::NotFound(id))?;
        // A former provider's proxy is none of this one's: it is never asked
        // to replace an address it does not have (F343).
        if !provider.capabilities().replacement || self.is_former(&proxy) {
            return Ok(ReplacementOutcome::Unsupported);
        }
        let account = self.account();
        // The provider's stock is counted by the country it states.
        let country = proxy.country.or_else(|| proxy.effective_country());
        if let (Some(country), Some(stock)) = (
            country,
            account
                .as_ref()
                .and_then(|account| account.available_countries.as_ref()),
        ) && stock.get(country.as_str()).copied().unwrap_or(0) == 0
            && matches!(
                proxy.state,
                ProxyState::New | ProxyState::Healthy | ProxyState::Degraded | ProxyState::Backoff
            )
        {
            self.raise_once(
                self.alert(
                    AlertKind::ReplacementFailed,
                    AlertSeverity::Warning,
                    "a proxy qualifies for replacement but the provider has none to offer in \
                     the same country; no request was sent",
                    json!({ "country": country, "reason": reason }),
                )
                .about(id),
            );
            return Ok(ReplacementOutcome::CountryUnavailable { country });
        }

        let now = self.clock.now();
        let rules = self.rules;
        let available = account.and_then(|account| account.replacements_available);
        let (window, _) = self.budget_window(now);
        let decision = self
            .store
            .proxies()
            .modify_counting_replacements(id, window, |stored, used| {
                // The pool decided on what it read a moment ago; a probe may
                // have passed since. Only an operator's request is taken
                // whatever the proxy's health.
                if reason != ReplaceReason::Operator
                    && machine::replacement_due(stored, now, &rules) != Some(reason)
                {
                    let state = stored.state;
                    return (ReplacementDecision::NotEligible { state }, Vec::new());
                }
                let decision =
                    machine::start_replacement(stored, reason, used, available, now, &rules);
                // The request is on record with the state it put the proxy in.
                let events = if decision == ReplacementDecision::Started {
                    vec![self.health_event(
                        Some(id),
                        "proxy_replacement_requested",
                        AlertSeverity::Warning,
                        json!({
                            "reason": reason, "from": proxy.state, "host": proxy.host,
                            "country": country,
                        }),
                    )]
                } else {
                    Vec::new()
                };
                (decision, events)
            })
            .await?
            .ok_or(PoolError::NotFound(id))?;

        match decision {
            ReplacementDecision::Started => {}
            ReplacementDecision::BudgetExhausted { used, budget } => {
                self.budget_exhausted(id, reason, used, budget, now);
                return Ok(ReplacementOutcome::BudgetExhausted { used, budget });
            }
            ReplacementDecision::QuotaExhausted => {
                self.quota_exhausted(id, reason);
                return Ok(ReplacementOutcome::QuotaExhausted);
            }
            ReplacementDecision::NotEligible { state } => {
                return Ok(ReplacementOutcome::NotEligible { state });
            }
        }

        metrics::counter!("kage_replacements_total", "reason" => reason.as_str()).increment(1);
        tracing::warn!(proxy = %id, reason = reason.as_str(), "requesting a proxy replacement");
        tracing::debug!(proxy = %id, host = %proxy.host, port = proxy.port, "the address to be replaced");
        self.publish(PoolEvent::StateChanged {
            proxy: id,
            from: proxy.state,
            to: ProxyState::Replacing,
        });

        match provider.replace(&proxy, ReplaceSpec { country }).await {
            Ok(ticket) => {
                self.store
                    .proxies()
                    .modify(id, |proxy| {
                        if let Some(replacement) = proxy.replacement.as_mut() {
                            replacement.ticket = Some(ticket.0.clone());
                        }
                    })
                    .await?;
                Ok(ReplacementOutcome::Requested {
                    ticket: Some(ticket.0),
                })
            }
            // The request may have reached the provider. The proxy stays
            // `replacing`; the maintenance pass finds out what became of it.
            Err(ProviderError::OutcomeUnknown(detail)) => {
                tracing::warn!(proxy = %id, detail, "the outcome of the replacement request is unknown");
                Ok(ReplacementOutcome::Requested { ticket: None })
            }
            Err(error) => {
                self.give_up(&proxy, &error.to_string(), now).await?;
                if error == ProviderError::QuotaExhausted {
                    self.quota_exhausted(id, reason);
                }
                Ok(ReplacementOutcome::Failed { error })
            }
        }
    }

    fn budget_exhausted(
        &self,
        id: ProxyId,
        reason: ReplaceReason,
        used: u32,
        budget: u32,
        now: Timestamp,
    ) {
        // Once per budget window, however many proxies wait.
        let (window, kind) = self.budget_window(now);
        if self.memory().budget_alert.replace(window) == Some(window) {
            return;
        }
        self.alerts.raise(
            self.alert(
                AlertKind::ReplacementBudgetExhausted,
                AlertSeverity::Critical,
                "a proxy qualifies for replacement but the replacement budget of this \
                 subscription term or month is used up; it stays where it is and recovers by \
                 itself if the address comes back",
                json!({
                    "used": used, "budget": budget, "reason": reason,
                    "window_start": window, "window": kind,
                }),
            )
            .about(id),
        );
    }

    fn quota_exhausted(&self, id: ProxyId, reason: ReplaceReason) {
        self.raise_once(
            self.alert(
                AlertKind::ReplacementBudgetExhausted,
                AlertSeverity::Critical,
                "a proxy qualifies for replacement but the provider's plan has no replacements \
                 left",
                json!({ "reason": reason, "limit": "provider_quota" }),
            )
            .about(id),
        );
    }

    /// A replacement did not happen: back to `backoff`, slot freed, alert. The
    /// alert comes once for as long as the proxy needs a replacement, and the
    /// pool asks for the next one after a pause, which grows as the backoff's
    /// does (F657).
    async fn give_up(&self, proxy: &Proxy, why: &str, now: Timestamp) -> Result<(), PoolError> {
        let jitter = self.backoff_jitter(proxy.id, now);
        let rules = self.rules;
        self.store
            .proxies()
            .modify(proxy.id, |proxy| {
                machine::fail_replacement(proxy, now, jitter, &rules)
            })
            .await?;
        let tries = {
            let mut memory = self.memory();
            memory.polled.remove(&proxy.id);
            let (tries, again_at) = memory.refused.entry(proxy.id).or_insert((0, now));
            *again_at = now + machine::backoff_delay(*tries, &rules, jitter);
            *tries = tries.saturating_add(1);
            *tries
        };
        if tries == 1 {
            self.alerts.raise(
                self.alert(
                    AlertKind::ReplacementFailed,
                    AlertSeverity::Warning,
                    "a proxy replacement did not happen; the proxy is back in backoff and its \
                     place in the budget is free again",
                    json!({ "error": why, "host": proxy.host }),
                )
                .about(proxy.id),
            );
        } else {
            tracing::warn!(proxy = %proxy.id, tries, why, "a proxy replacement did not happen again");
        }
        self.publish(PoolEvent::StateChanged {
            proxy: proxy.id,
            from: ProxyState::Replacing,
            to: ProxyState::Backoff,
        });
        Ok(())
    }

    /// Forgets the refused replacements of proxies that need none any more: a
    /// probe passed, the bad reputation is gone, or the proxy is. A backoff
    /// that ran out is no end: the proxy has still to answer.
    fn forget_refusals(&self, live: &[Proxy]) {
        self.memory().refused.retain(|id, _| {
            live.iter().any(|proxy| {
                proxy.id == *id
                    && (proxy.state == ProxyState::Replacing
                        || proxy.failing_since.is_some()
                        || proxy.last_health.as_ref().is_some_and(|health| {
                            health.reputation_bad_lookups >= self.rules.bad_lookups
                        }))
            })
        });
    }

    /// Whether the pool may ask for a proxy's replacement at `now`: none was
    /// refused, or the pause after the last refusal is over.
    fn may_ask_again(&self, proxy: ProxyId, now: Timestamp) -> bool {
        self.memory()
            .refused
            .get(&proxy)
            .is_none_or(|(_, again_at)| *again_at <= now)
    }

    /// Finds out what became of a replacement in flight.
    // Every way a replacement can end, in one place.
    #[allow(clippy::too_many_lines)]
    async fn follow_replacement(
        &self,
        proxy: &Proxy,
        now: Timestamp,
        report: &mut TickReport,
    ) -> Result<(), PoolError> {
        let provider = self.provider()?;
        let Some(replacement) = &proxy.replacement else {
            // `replacing` without a record cannot be followed.
            self.give_up(proxy, "the replacement record is missing", now)
                .await?;
            report.failed.push(proxy.id);
            return Ok(());
        };
        {
            let mut memory = self.memory();
            if memory
                .polled
                .get(&proxy.id)
                .is_some_and(|last| now.duration_since(*last) < REPLACEMENT_POLL)
            {
                return Ok(());
            }
            memory.polled.insert(proxy.id, now);
        }
        let age = now.duration_since(replacement.requested_at);

        let state = match &replacement.ticket {
            Some(ticket) => match provider
                .replace_status(&ReplaceTicket(ticket.clone()))
                .await
            {
                Ok(state) => state,
                Err(error) => {
                    tracing::warn!(proxy = %proxy.id, %error, "cannot read the replacement status");
                    return Ok(());
                }
            },
            // The request's outcome was unknown, or the process stopped
            // before the ticket was stored: the provider's log tells.
            None => match provider
                .replaced(replacement.requested_at - jiff::SignedDuration::from_mins(1))
                .await
            {
                Ok(replaced) if replaced.iter().any(|entry| replaced_this(entry, proxy)) => {
                    ReplaceState::Done {
                        removed: 1,
                        added: 1,
                    }
                }
                Ok(_) if age >= UNTRACED_REPLACEMENT_GRACE => ReplaceState::Failed {
                    code: None,
                    message: "the request left no trace at the provider".to_owned(),
                },
                Ok(_) => ReplaceState::Pending,
                Err(error) => {
                    tracing::warn!(proxy = %proxy.id, %error, "cannot read the provider's log of replaced proxies");
                    return Ok(());
                }
            },
        };

        match state {
            ReplaceState::Pending => {
                if age >= SLOW_REPLACEMENT {
                    self.raise_once(
                        self.alert(
                            AlertKind::ReplacementFailed,
                            AlertSeverity::Warning,
                            "a proxy replacement has been pending at the provider for over an hour",
                            json!({ "requested_at": replacement.requested_at, "ticket": replacement.ticket }),
                        )
                        .about(proxy.id),
                    );
                }
            }
            ReplaceState::Done { removed, added } => {
                let done = self
                    .store
                    .proxies()
                    .modify_noting(proxy.id, |stored| {
                        if !machine::finish_replacement(stored, now) {
                            return (false, Vec::new());
                        }
                        let event = self.health_event(
                            Some(proxy.id),
                            "proxy_replaced",
                            AlertSeverity::Warning,
                            json!({
                                "reason": replacement.reason, "host": proxy.host,
                                "removed": removed, "added": added, "ticket": replacement.ticket,
                            }),
                        );
                        (true, vec![event])
                    })
                    .await?;
                if done == Some(true) {
                    tracing::warn!(proxy = %proxy.id, "proxy replaced by the provider");
                    self.publish(PoolEvent::StateChanged {
                        proxy: proxy.id,
                        from: ProxyState::Replacing,
                        to: ProxyState::Retired,
                    });
                    self.memory()
                        .standing
                        .retain(|(_, subject)| *subject != Some(proxy.id));
                    report.replaced.push(proxy.id);
                }
                self.memory().polled.remove(&proxy.id);
            }
            ReplaceState::Failed { code, message } => {
                let why = code.map_or_else(|| message.clone(), |code| format!("{code}: {message}"));
                self.give_up(proxy, &why, now).await?;
                report.failed.push(proxy.id);
            }
        }
        Ok(())
    }

    // --- Maintenance --------------------------------------------------------

    /// One maintenance pass: ends backoffs that ran out, follows
    /// replacements in flight, requests the replacements that are due (the
    /// longest-failing proxy first, one at a time), and checks the pool's
    /// capacity. When a replacement finished, the pool is reconciled so the
    /// new address is adopted at once.
    ///
    /// # Errors
    ///
    /// Fails when the store fails. Provider failures are logged and tried
    /// again on the next pass.
    pub async fn tick(&self) -> Result<TickReport, PoolError> {
        let now = self.clock.now();
        let mut report = TickReport::default();
        let mut live = self.pooled_live().await?;

        for proxy in &live {
            if proxy.state == ProxyState::Backoff
                && proxy.backoff_until.is_none_or(|until| until <= now)
                && self
                    .expire(proxy.id, false)
                    .await?
                    .is_some_and(|after| after.state == ProxyState::Degraded)
            {
                report.expired.push(proxy.id);
            }
        }
        // A proxy whose backoff just ran out is owed a probe before
        // anything else is decided about it.
        if !report.expired.is_empty() {
            live = self.pooled_live().await?;
        }

        let mut in_flight = false;
        if self.provider.is_some() {
            report
                .failed
                .extend(self.end_former_replacements(&live, now).await?);
            for proxy in live
                .iter()
                .filter(|proxy| proxy.state == ProxyState::Replacing && !self.is_former(proxy))
            {
                self.follow_replacement(proxy, now, &mut report).await?;
            }
            in_flight = live.iter().any(|proxy| {
                proxy.state == ProxyState::Replacing
                    && !report.replaced.contains(&proxy.id)
                    && !report.failed.contains(&proxy.id)
            });
        }

        // The provider takes one replacement at a time.
        if self.provider.is_some() && !in_flight {
            let due: Vec<(&Proxy, ReplaceReason)> = live
                .iter()
                .filter(|proxy| !report.failed.contains(&proxy.id))
                .filter_map(|proxy| {
                    machine::replacement_due(proxy, now, &self.rules).map(|reason| (proxy, reason))
                })
                .collect();
            // Where the provider offers no replacement, or the proxy is a
            // former provider's, nothing is asked: the proxy stays in
            // backoff, probed at the cap, until the address comes back or
            // the operator edits the list or retires it.
            let offered = self.offers(Operation::Replacement);
            let (mut due, unreplaceable): (Vec<_>, Vec<_>) = due
                .into_iter()
                .partition(|(proxy, _)| offered && !self.is_former(proxy));
            self.note_unreplaceable(&unreplaceable).await;
            self.forget_refusals(&live);
            due.retain(|(proxy, _)| self.may_ask_again(proxy.id, now));
            // Unreachable before bad reputation; the longest failing first;
            // the worst score first.
            due.sort_by_key(|(proxy, reason)| {
                (
                    *reason != ReplaceReason::Unreachable,
                    proxy.failing_since,
                    std::cmp::Reverse(
                        proxy
                            .last_health
                            .as_ref()
                            .and_then(|health| health.reputation_score),
                    ),
                )
            });
            for (proxy, reason) in due {
                match self.request_replacement(proxy.id, reason).await {
                    Ok(ReplacementOutcome::Requested { .. }) => {
                        report.requested.push(proxy.id);
                        break;
                    }
                    // Neither helps the next candidate either.
                    Ok(
                        ReplacementOutcome::BudgetExhausted { .. }
                        | ReplacementOutcome::QuotaExhausted
                        | ReplacementOutcome::Unsupported,
                    ) => break,
                    Ok(_) => {}
                    Err(PoolError::Store(error)) => return Err(error.into()),
                    Err(error) => {
                        tracing::warn!(proxy = %proxy.id, %error, "cannot request a replacement");
                        break;
                    }
                }
            }
        }

        if !report.replaced.is_empty()
            && let Err(error) = self.reconcile().await
        {
            tracing::warn!(%error, "cannot reconcile after a replacement");
        }

        self.check_capacity(&live);
        Ok(report)
    }

    /// Records once per episode that a proxy qualifies for a replacement
    /// its provider cannot make (`replacement_unsupported`, info). An
    /// episode ends when the proxy no longer qualifies.
    async fn note_unreplaceable(&self, due: &[(&Proxy, ReplaceReason)]) {
        let new: Vec<(ProxyId, ProxyProviderKind, ReplaceReason)> = {
            let mut memory = self.memory();
            memory
                .unreplaceable
                .retain(|id| due.iter().any(|(proxy, _)| proxy.id == *id));
            due.iter()
                .filter(|(proxy, _)| memory.unreplaceable.insert(proxy.id))
                .map(|(proxy, reason)| (proxy.id, proxy.provider, *reason))
                .collect()
        };
        for (proxy, provider, reason) in new {
            tracing::info!(
                %proxy, reason = reason.as_str(),
                "a proxy qualifies for replacement, which its provider does not offer or, no \
                 longer configured, is not asked for; it stays in backoff until it answers again, \
                 the list is edited or it is retired"
            );
            self.event(
                Some(proxy),
                "replacement_unsupported",
                AlertSeverity::Info,
                json!({ "reason": reason, "provider": provider }),
            )
            .await;
        }
    }

    /// Runs the pool's upkeep until `shutdown` resolves: a sync with the
    /// provider and a read of its account at the start and then every
    /// `sync_interval` (spec §7.2), and a maintenance pass every `tick`.
    /// Failures are logged and tried again at the next turn; the pool never
    /// stops by itself.
    pub async fn run(
        self: Arc<Self>,
        sync_interval: std::time::Duration,
        tick: std::time::Duration,
        shutdown: impl Future<Output = ()> + Send,
    ) {
        tokio::pin!(shutdown);
        let mut next_sync = tokio::time::Instant::now();
        let mut started = false;
        loop {
            if self.provider.is_some() && tokio::time::Instant::now() >= next_sync {
                next_sync = tokio::time::Instant::now() + sync_interval;
                match self.reconcile().await {
                    Ok(report) => tracing::debug!(
                        listed = report.listed,
                        added = report.added.len(),
                        retired = report.retired.len(),
                        missing = report.missing.len(),
                        "proxy pool synced with the provider"
                    ),
                    Err(error) => tracing::warn!(%error, "cannot sync the proxy pool"),
                }
                if self.offers(Operation::Account)
                    && let Err(error) = self.sync_account().await
                {
                    tracing::warn!(%error, "cannot read the provider account");
                }
            }
            // After the first sync, which may have carried some over.
            if !std::mem::replace(&mut started, true) {
                self.warn_of_former().await;
            }
            if let Err(error) = self.tick().await {
                tracing::error!(%error, "proxy pool maintenance failed");
            }
            tokio::select! {
                () = &mut shutdown => return,
                () = tokio::time::sleep(tick) => {}
            }
        }
    }

    /// Publishes the pool's state as metrics now, so that `kage_proxy_state`
    /// follows a change of state at once and not only at the next
    /// maintenance pass (F111).
    async fn republish_states(&self) {
        match self.pooled_live().await {
            Ok(live) => publish_states(&live),
            Err(error) => {
                tracing::debug!(%error, "cannot read the pool to publish its state");
            }
        }
    }

    /// Alerts when a quarter or more of the pool cannot be used (spec risk
    /// R4), and publishes the pool's state as metrics.
    fn check_capacity(&self, live: &[Proxy]) {
        publish_states(live);
        // A proxy that was never checked is not counted as lost: at first
        // start every proxy is new for a moment. One whose backoff ran out is
        // lost until a probe passes: the shortage is the same one (F653).
        let out = live
            .iter()
            .filter(|proxy| {
                matches!(
                    machine::reported_state(proxy),
                    ProxyState::Backoff | ProxyState::Replacing
                )
            })
            .count();
        if live.len() >= MIN_POOL_FOR_SHARES && out * 4 >= live.len() {
            self.raise_once(self.alert(
                AlertKind::PoolCapacityLow,
                AlertSeverity::Warning,
                "a quarter or more of the proxy pool is unusable",
                json!({ "unusable": out, "live": live.len() }),
            ));
        } else {
            self.settle(AlertKind::PoolCapacityLow, None);
        }
    }
}

/// Registers at zero the counters of the pool whose label values are known
/// before any event: `kage_replacements_total` by reason, so that the first
/// replacement shows as a change and not as a series born with it (F110).
/// `kage_proxy_state` is set at the first maintenance pass and at every
/// change of a proxy's state. Once per process, after the exporter is
/// installed; without a recorder it does nothing.
pub fn register_metrics() {
    for reason in ReplaceReason::ALL.iter().copied() {
        metrics::counter!("kage_replacements_total", "reason" => reason.as_str()).increment(0);
    }
}

/// Whether the outage guard of spec §7.3 holds over a pool's live
/// proxies: more than half of a pool of 4 or more fails its latest probe.
/// While it holds, a proxy whose latest probe failed carries nothing
/// ([`machine::held_by_outage`], F169). The host's own rows are never
/// counted.
pub fn outage_suspected(live: &[Proxy]) -> bool {
    Pool::outage_suspected(live, None)
}

/// The live proxies by the state each counts under in `kage_proxy_state`
/// ([`machine::reported_state_in`]): every state but `retired`, at zero
/// when none is in it. Under a suspected outage a proxy whose latest probe
/// failed counts as `backoff`, though its counters are frozen (F151).
fn states_of(live: &[Proxy]) -> BTreeMap<ProxyState, usize> {
    let mut counts: BTreeMap<ProxyState, usize> = ProxyState::ALL
        .iter()
        .copied()
        .filter(|state| *state != ProxyState::Retired)
        .map(|state| (state, 0))
        .collect();
    let outage = outage_suspected(live);
    for proxy in live {
        if let Some(count) = counts.get_mut(&machine::reported_state_in(proxy, outage)) {
            *count += 1;
        }
    }
    counts
}

/// Sets `kage_proxy_state{state}` from the live proxies.
fn publish_states(live: &[Proxy]) {
    for (state, count) in states_of(live) {
        // A pool is far smaller than 2^52 proxies.
        #[allow(clippy::cast_precision_loss)]
        metrics::gauge!("kage_proxy_state", "state" => state.as_str()).set(count as f64);
    }
}

/// The alert of a geo mismatch confirmed by two lookups in a row. For a
/// declared proxy it says what a site with a geo database sees and that
/// the persona keeps its declared identity (ADR 0013), with the ways to
/// resolve it; for a provider's statement, that personas go by the
/// observed country (decision D5).
fn geo_mismatch(proxy: &Proxy, stated: CountryCode, observed: CountryCode) -> Alert {
    let (message, details) = if proxy.provider.declares_identity() {
        (
            format!(
                "the geo lookup places the address of a proxy declared in {stated} in \
                 {observed}, twice in a row: a site with a geo database sees a browser that \
                 claims {stated} from an address in {observed}. Its persona keeps the declared \
                 identity. Correct the declaration, leave its country out to make the entry a \
                 plain exit, or switch the lookup off (proxies.health.geo_url: null)"
            ),
            json!({
                "declared": stated, "locale": proxy.locale, "observed": observed,
                "host": proxy.host,
            }),
        )
    } else {
        (
            "a proxy's exit address is in another country than the provider states; its \
             persona goes by the observed one"
                .to_owned(),
            json!({ "provider": stated, "observed": observed, "host": proxy.host }),
        )
    };
    Alert::new(
        AlertKind::ProxyGeoMismatch,
        AlertSeverity::Warning,
        message,
        details,
    )
    .about(proxy.id)
}

/// Whether an entry of the provider's log is about this proxy: the same
/// address, and not from before the pool knew it.
fn replaced_this(entry: &ReplacedProxy, proxy: &Proxy) -> bool {
    entry.old_host == proxy.host
        && entry.old_port.is_none_or(|port| port == proxy.port)
        && entry.at >= proxy.created_at
}

#[cfg(test)]
mod tests {
    use jiff::SignedDuration;
    use kage_core::domain::ProxyState;

    use super::{outage_suspected, register_metrics, states_of};
    use crate::machine::{self, ExitObservation, PoolRules, ProbeReport};
    use crate::test_support::{noon, proxy};

    fn failed(at: jiff::Timestamp) -> ProbeReport {
        ProbeReport {
            at,
            exit: Err(kage_core::domain::HealthFailure::Unreachable),
            leak: None,
            geo: None,
        }
    }

    fn passed(at: jiff::Timestamp) -> ProbeReport {
        ProbeReport {
            at,
            exit: Ok(ExitObservation {
                ip: "203.0.113.20".parse().unwrap_or([203, 0, 113, 20].into()),
                latency_ms: 80,
                connect_ms: None,
                tls_ms: None,
            }),
            leak: Some(false),
            geo: None,
        }
    }

    #[test]
    fn the_published_states_count_a_proxy_on_probation_as_backoff() {
        // F111: an outage of the whole pool reads as a flat zero of healthy
        // and degraded through every expiry of a backoff.
        let rules = PoolRules::default();
        let mut pool: Vec<_> = (1..=3).map(|n| proxy(&format!("d-{n}"))).collect();
        for member in &mut pool {
            machine::apply_probe(member, &passed(noon()), false, 0.5, &rules);
        }
        let counts = states_of(&pool);
        assert_eq!(counts[&ProxyState::Healthy], 3);
        assert_eq!(counts[&ProxyState::Backoff], 0);
        assert_eq!(
            counts.len(),
            ProxyState::ALL.len() - 1,
            "every state but retired"
        );
        assert!(!counts.contains_key(&ProxyState::Retired));

        // Every proxy fails three probes: all in backoff.
        let mut now = noon();
        for _ in 0..3 {
            now += SignedDuration::from_mins(5);
            for member in &mut pool {
                machine::apply_probe(member, &failed(now), false, 0.5, &rules);
            }
        }
        let counts = states_of(&pool);
        assert_eq!(counts[&ProxyState::Backoff], 3);
        assert_eq!(
            counts[&ProxyState::Healthy] + counts[&ProxyState::Degraded],
            0
        );

        // One backoff runs out: degraded in the store, backoff to the metric.
        let until = pool[0].backoff_until.unwrap_or(now);
        machine::expire_backoff(&mut pool[0], until, false);
        assert_eq!(pool[0].state, ProxyState::Degraded);
        let counts = states_of(&pool);
        assert_eq!(counts[&ProxyState::Backoff], 3);
        assert_eq!(counts[&ProxyState::Degraded], 0);

        // Its probe fails: nothing moves. Its probe passes: it is usable.
        machine::apply_probe(&mut pool[0], &failed(until), false, 0.5, &rules);
        assert_eq!(states_of(&pool)[&ProxyState::Backoff], 3);
        let until = pool[0].backoff_until.unwrap_or(until);
        machine::expire_backoff(&mut pool[0], until, false);
        machine::apply_probe(&mut pool[0], &passed(until), false, 0.5, &rules);
        let counts = states_of(&pool);
        assert_eq!(counts[&ProxyState::Healthy], 1);
        assert_eq!(counts[&ProxyState::Backoff], 2);

        // A retired proxy is counted nowhere.
        pool[1].state = ProxyState::Retired;
        let counts = states_of(&pool);
        assert_eq!(counts.values().sum::<usize>(), 2);
    }

    #[test]
    fn under_a_suspected_outage_a_proxy_whose_probe_failed_is_held_and_counts_as_backoff() {
        // F169 and F151: in a pool of four or more the outage guard freezes
        // the counters, so no proxy reaches backoff by state; the proxies
        // whose latest probe failed are held all the same, and the gauge
        // says so, until a probe of each passes.
        let rules = PoolRules::default();
        let mut pool: Vec<_> = (1..=5).map(|n| proxy(&format!("o-{n}"))).collect();
        for member in &mut pool {
            machine::apply_probe(member, &passed(noon()), false, 0.5, &rules);
        }
        assert!(!outage_suspected(&pool));
        let mut now = noon();
        for _ in 0..4 {
            now += SignedDuration::from_mins(5);
            for member in &mut pool {
                machine::apply_probe(member, &failed(now), true, 0.5, &rules);
            }
        }
        assert!(outage_suspected(&pool));
        // Frozen: every proxy is usable by state, none in backoff.
        assert!(pool.iter().all(|member| member.state.is_usable()));
        assert!(
            pool.iter()
                .all(|member| machine::held_by_outage(member, true))
        );
        let counts = states_of(&pool);
        assert_eq!(counts[&ProxyState::Backoff], 5);
        assert_eq!(
            counts[&ProxyState::Healthy] + counts[&ProxyState::Degraded],
            0
        );

        // Two come back: three of five still fail, the guard holds, and
        // the two that answered carry again.
        now += SignedDuration::from_mins(1);
        for member in &mut pool[..2] {
            machine::apply_probe(member, &passed(now), false, 0.5, &rules);
        }
        assert!(outage_suspected(&pool));
        assert!(!machine::held_by_outage(&pool[0], true));
        let counts = states_of(&pool);
        assert_eq!(counts[&ProxyState::Backoff], 3);
        assert_eq!(counts[&ProxyState::Healthy], 2);

        // A third: two of five fail, the guard is lifted, and the two that
        // still fail count as what they are; their counters move again.
        machine::apply_probe(&mut pool[2], &passed(now), false, 0.5, &rules);
        assert!(!outage_suspected(&pool));
        let counts = states_of(&pool);
        assert_eq!(counts[&ProxyState::Backoff], 0);
        assert_eq!(counts[&ProxyState::Healthy], 5);
    }

    #[test]
    fn below_four_proxies_there_is_no_guard_and_nothing_is_held_by_it() {
        let rules = PoolRules::default();
        let mut pool: Vec<_> = (1..=3).map(|n| proxy(&format!("s-{n}"))).collect();
        for member in &mut pool {
            machine::apply_probe(member, &passed(noon()), false, 0.5, &rules);
            machine::apply_probe(
                member,
                &failed(noon() + SignedDuration::from_mins(5)),
                false,
                0.5,
                &rules,
            );
        }
        assert!(!outage_suspected(&pool));
        // One failure each: degraded, usable, counted as degraded (F111's
        // backoff is what holds such a pool).
        let counts = states_of(&pool);
        assert_eq!(counts[&ProxyState::Degraded], 3);
        assert!(
            pool.iter()
                .all(|member| !machine::held_by_outage(member, outage_suspected(&pool)))
        );
    }

    #[test]
    fn registering_the_counters_without_a_recorder_is_harmless() {
        register_metrics();
    }
}
