//! The persona manager: generation, and a persona's life as the pool's
//! events drive it (spec §6.1, §6.3).
//!
//! **Generation.** A proxy that is usable and has no persona gets one. Its
//! id is new and its seed derives from the id; everything else derives from
//! the seed and from the observed geo record of the proxy: the entry of
//! `personas.mix` (a deficit-weighted draw over the personas that already
//! exist, the country first and then the pool), the locale and the stock
//! language list of that browser in that country, the time zone, a
//! position near the lookup's coordinates and a screen class. The engine's
//! sidecar then generates the fingerprint from the seed and those
//! constraints, and the whole document is stored and never changed. One
//! generation runs at a time, so that each draw sees the personas before
//! it.
//!
//! **Life.** The manager subscribes to [`Pool::subscribe`]. A proxy that
//! becomes usable gets its persona; one in backoff or being replaced cools
//! its persona; a new geo record moves the persona's time zone and
//! position and, across a border, its locale and languages; a retired
//! proxy retires its persona, ends its sessions and deletes its http
//! cookies, and the replacement proxy gets a new persona that inherits
//! nothing. That is the same path whoever replaced the proxy: Kage within
//! its budget, or the provider by itself. Events can be lost (the channel
//! is bounded, the process restarts), so every sweep also reconciles the
//! personas with the pool from the store.

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::Duration;

use jiff::Timestamp;
use kage_browser::BrowserError;
use kage_browser::contract::{CONTRACT_VERSION, GeneratePersonaRequest, PersonaSummary};
use kage_core::alert::{Alert, AlertKind, AlertSeverity, AlertSink};
use kage_core::config::{Config, EgressMode};
use kage_core::domain::{
    ClaimedOs, CoolingReason, Engine, HealthEvent, Persona, PersonaState, Proxy, ProxyEndpoint,
    ProxyProviderKind, ProxyState, Render, SubjectKind,
};
use kage_core::ids::{HealthEventId, PersonaId, ProxyId};
use kage_core::persona::mix::{self, MixCounts, MixEntry};
use kage_core::persona::place::ZoneSource;
use kage_core::persona::screen::{self, ScreenClass};
use kage_core::persona::warmup::{self, PlannedVisit, WarmupSubject};
use kage_core::persona::{self, FirefoxGenerator};
use kage_core::seed::Seed;
use kage_http::{ClientFactory, HttpSettings};
use kage_proxy::{Clock, Pool, PoolEvent};
use kage_store::{Store, StoreError};
use serde_json::json;
use tokio::sync::broadcast;

use crate::contexts::{BrowserGate, Contexts, DirectEgress, Egress, Held, Via};
use crate::domain_state::DomainStates;
use crate::identity::{Directory, profile_for};
use crate::lifecycle::{self, GeoChange, Place, Transition};
use crate::sessions::Sessions;
use crate::sidecar::{
    Sidecars, contract_generator, contract_os, domain_engine, domain_os, domain_screen,
    exact_bounds,
};
use crate::{PersonaError, PersonaEvent};

/// Failed generations in a row for one proxy before the alert is raised,
/// when the failure is one that time may cure.
const TRANSIENT_FAILURES_BEFORE_ALERT: u32 = 3;

/// Why a persona was retired with its proxy.
pub const REASON_PROXY_RETIRED: &str = "proxy_retired";
/// Why a persona was retired by `kage persona regenerate`.
pub const REASON_REGENERATED: &str = "regenerated";
/// Why a persona was retired by `kage persona retire`.
pub const REASON_OPERATOR: &str = "operator";
/// Why a persona was retired when the identity its proxy declares changed
/// (another country, or another language): a new persona is made from the
/// corrected declaration (ADR 0013).
pub const REASON_DECLARATION_CHANGED: &str = "declaration_changed";
/// Why a persona was retired when its declared list's entry lost its
/// country: the proxy is a plain exit from then on (ADR 0013).
pub const REASON_UNDECLARED: &str = "undeclared";
/// Why a persona was retired when its proxy turned out to leave by an
/// older proxy's address: two personas would share one (decision D6).
pub const REASON_EXIT_SHARED: &str = "exit_shared";

/// What the manager is built from.
pub struct PersonaParts {
    /// The store.
    pub store: Store,
    /// The proxy pool whose events drive the personas.
    pub pool: Arc<Pool>,
    /// The two sidecars.
    pub sidecars: Sidecars,
    /// The http path's clients: a retired persona's are forgotten.
    pub http: Arc<ClientFactory>,
    /// Where alerts go.
    pub alerts: Arc<dyn AlertSink>,
    /// The configuration.
    pub config: Config,
    /// The certificate authority of the operator's own echo
    /// (`selftest.http.echo_ca_file`), as PEM.
    pub echo_trust_anchor: Option<Vec<u8>>,
}

impl std::fmt::Debug for PersonaParts {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PersonaParts")
            .field("sidecars", &self.sidecars)
            .finish_non_exhaustive()
    }
}

/// What one reconciliation with the pool did.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ReconcileReport {
    /// Personas generated for proxies that had none.
    pub generated: Vec<PersonaId>,
    /// Personas retired because their proxy is gone.
    pub retired: Vec<PersonaId>,
    /// Usable proxies that still have no persona: generation failed.
    pub failed: Vec<ProxyId>,
}

/// What one sweep did.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SweepReport {
    /// The reconciliation with the pool.
    pub reconcile: ReconcileReport,
    /// Sessions that had ended and were removed.
    pub sessions_ended: u64,
    /// Profile directories archived.
    pub archived: u32,
    /// Archives deleted.
    pub deleted: u32,
    /// Copies of profiles from before a browser upgrade deleted.
    pub upgrade_copies_deleted: u32,
    /// Warm-up visits made or skipped.
    pub warmup_visits: u32,
    /// Self-tests run.
    pub selftests: u32,
}

/// How long a sweep waits for a sidecar to say which contract it speaks.
const CONTRACT_PATIENCE: Duration = Duration::from_secs(3);

#[derive(Debug, Default)]
pub(crate) struct Memory {
    /// Alerts that were raised and whose cause still stands.
    standing: HashSet<String>,
    /// Failed generations in a row, per proxy.
    failures: HashMap<ProxyId, u32>,
    /// Whether the missing personas volume was already reported.
    volume_reported: bool,
    /// The engines whose sidecar last said that it speaks another contract
    /// than Kage, with the version it named.
    other_contracts: HashMap<Engine, String>,
    /// The engines whose sidecar last ran another browser major than the
    /// configured one, with the major it ran.
    other_majors: HashMap<Engine, u32>,
    /// Until when a persona's warm-up waits because its sidecar refused the
    /// visit as an invalid request (F310).
    pub(crate) warmup_waits: HashMap<PersonaId, Timestamp>,
}

/// The persona manager. See the module documentation.
pub struct PersonaManager {
    pub(crate) store: Store,
    pub(crate) pool: Arc<Pool>,
    pub(crate) sidecars: Sidecars,
    pub(crate) http: Arc<ClientFactory>,
    /// Clients for the self-test of the http path: without cookies, and
    /// trusting the operator's own echo.
    pub(crate) selftest_http: ClientFactory,
    pub(crate) alerts: Arc<dyn AlertSink>,
    pub(crate) clock: Arc<dyn Clock>,
    pub(crate) config: Config,
    directory: Arc<Directory>,
    events: broadcast::Sender<PersonaEvent>,
    /// One generation at a time: each draw sees the personas before it.
    generation: tokio::sync::Mutex<()>,
    /// One context of the manager's own per engine, in a process without
    /// a scheduler: a warm-up visit or a self-test, never two at once.
    browser_work: [tokio::sync::Mutex<()>; 2],
    /// The one owner of every persona's context.
    contexts: Arc<Contexts>,
    /// Where a persona's traffic leaves the process.
    pub(crate) egress: Arc<dyn Egress>,
    /// The scheduler, when one runs in this process.
    gate: OnceLock<Arc<dyn BrowserGate>>,
    memory: Mutex<Memory>,
}

impl std::fmt::Debug for PersonaManager {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PersonaManager")
            .field("sidecars", &self.sidecars)
            .field("directory", &self.directory)
            .finish_non_exhaustive()
    }
}

impl PersonaManager {
    /// A manager from its parts.
    ///
    /// # Errors
    ///
    /// Fails when `personas.mix` is one no persona can be drawn from: no
    /// entry, no weight, an entry twice, or a chromium entry for another
    /// system than Linux.
    pub fn new(parts: PersonaParts) -> Result<Self, PersonaError> {
        mix::validate(&parts.config.personas.mix)
            .map_err(|error| PersonaError::Mix(error.to_string()))?;
        let mut selftest_http =
            ClientFactory::in_memory(HttpSettings::from_config(&parts.config.http));
        if let Some(pem) = parts.echo_trust_anchor {
            selftest_http = selftest_http.with_trust_anchor(pem);
        }
        let (events, _) = broadcast::channel(256);
        let clock = Arc::clone(parts.pool.clock());
        Ok(Self {
            contexts: Arc::new(Contexts::new(
                parts.sidecars.clone(),
                parts.config.scheduler.max_contexts_per_engine,
                parts.config.sidecar.timeout.get(),
                Arc::clone(&clock),
            )),
            egress: Arc::new(DirectEgress),
            gate: OnceLock::new(),
            store: parts.store,
            clock,
            pool: parts.pool,
            sidecars: parts.sidecars,
            http: parts.http,
            selftest_http,
            alerts: parts.alerts,
            config: parts.config,
            directory: Arc::new(Directory::new()),
            events,
            generation: tokio::sync::Mutex::new(()),
            browser_work: [tokio::sync::Mutex::new(()), tokio::sync::Mutex::new(())],
            memory: Mutex::new(Memory::default()),
        })
    }

    /// The same manager with every persona's traffic leaving through
    /// `egress`: the forwarder. Without this call it goes straight to the
    /// provider's proxy.
    #[must_use]
    pub fn with_egress(mut self, egress: Arc<dyn Egress>) -> Self {
        self.contexts.tell(Arc::clone(&egress));
        self.egress = egress;
        self
    }

    /// Makes the manager's own browser work (warm-up visits, scheduled
    /// self-tests) ask `gate` before it takes a persona: the scheduler of
    /// this process. The first gate stays; `false` when there was one.
    pub fn set_gate(&self, gate: Arc<dyn BrowserGate>) -> bool {
        self.gate.set(gate).is_ok()
    }

    /// The scheduler's gate, when one was set.
    pub fn gate(&self) -> Option<&Arc<dyn BrowserGate>> {
        self.gate.get()
    }

    /// The one owner of every persona's browser context.
    pub const fn contexts(&self) -> &Arc<Contexts> {
        &self.contexts
    }

    /// The two sidecars.
    pub const fn sidecars(&self) -> &Sidecars {
        &self.sidecars
    }

    /// The clients of the http path.
    pub const fn http(&self) -> &Arc<ClientFactory> {
        &self.http
    }

    /// The proxy pool.
    pub const fn pool(&self) -> &Arc<Pool> {
        &self.pool
    }

    /// Which persona lives behind which proxy on the http path. The health
    /// checker's probe clients read it
    /// ([`crate::identity::PersonaProbeClients`]).
    pub fn directory(&self) -> Arc<Directory> {
        Arc::clone(&self.directory)
    }

    /// Persona events as they happen.
    pub fn subscribe(&self) -> broadcast::Receiver<PersonaEvent> {
        self.events.subscribe()
    }

    /// The sessions service.
    pub fn sessions(&self) -> Sessions {
        Sessions::new(
            self.store.clone(),
            Arc::clone(&self.clock),
            self.config.sessions.limits(),
            self.config.egress.mode,
        )
    }

    /// The per-domain state service.
    pub fn domains(&self) -> DomainStates {
        DomainStates::new(self.store.clone(), Arc::clone(&self.clock))
    }

    /// The store the manager reads and writes.
    pub const fn store(&self) -> &Store {
        &self.store
    }

    /// The manager's clock: the pool's.
    pub fn clock(&self) -> &Arc<dyn Clock> {
        &self.clock
    }

    pub(crate) fn now(&self) -> Timestamp {
        self.clock.now()
    }

    pub(crate) fn memory(&self) -> MutexGuard<'_, Memory> {
        self.memory.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The lock of the manager's own browser work on an engine.
    pub(crate) fn browser_work(&self, engine: Engine) -> &tokio::sync::Mutex<()> {
        match engine {
            Engine::Chromium => &self.browser_work[0],
            Engine::Firefox => &self.browser_work[1],
        }
    }

    // --- Events and alerts -------------------------------------------------

    pub(crate) fn publish(&self, event: PersonaEvent) {
        // Nobody listening is not an error.
        let _ = self.events.send(event);
    }

    /// Stores a health event about a persona. A failure to store it is
    /// logged and nothing else: the event is a record, not a step.
    pub(crate) async fn event(
        &self,
        persona: PersonaId,
        kind: &str,
        severity: AlertSeverity,
        details: serde_json::Value,
    ) {
        let event = HealthEvent {
            id: HealthEventId::new(),
            at: self.now(),
            subject_kind: SubjectKind::Persona,
            subject_id: Some(persona.as_uuid()),
            kind: kind.to_owned(),
            severity,
            details,
        };
        tracing::info!(persona = %persona, event = kind, details = %event.details, "persona event");
        if let Err(error) = self.store.health_events().insert(&event).await {
            tracing::warn!(%error, event = kind, "cannot store a persona health event");
        }
    }

    /// Raises an alert unless the same one is already standing.
    pub(crate) fn raise_once(&self, key: String, alert: Alert) {
        if self.memory().standing.insert(key) {
            self.alerts.raise(alert.at(self.now()));
        }
    }

    /// Notes that the cause of a standing alert is gone. Returns whether
    /// one was standing.
    pub(crate) fn settle(&self, key: &str) -> bool {
        self.memory().standing.remove(key)
    }

    /// Whether the missing personas volume is reported now for the first
    /// time.
    pub(crate) fn report_volume_once(&self) -> bool {
        !std::mem::replace(&mut self.memory().volume_reported, true)
    }

    fn transition(&self, persona: PersonaId, transition: Option<Transition>) {
        if let Some((from, to)) = transition {
            self.publish(PersonaEvent::StateChanged { persona, from, to });
        }
    }

    // --- Reading ----------------------------------------------------------

    /// One persona.
    ///
    /// # Errors
    ///
    /// [`PersonaError::NotFound`] when there is none; fails when the store
    /// fails.
    pub async fn get(&self, id: PersonaId) -> Result<Persona, PersonaError> {
        self.store
            .personas()
            .get(id)
            .await?
            .ok_or(PersonaError::NotFound(id))
    }

    /// Whether the persona is there still, as the store has it now. Asked
    /// right before something new starts: whoever starts it may have read the
    /// persona long before, and another process (`kage persona retire`) says
    /// nothing to this one. The forwarder still relays a persona that an
    /// operator let go, so that the page under way ends (F674). For a
    /// self-test that is all: only one ends some coolings. A page asks more
    /// ([`Self::may_read`]).
    ///
    /// # Errors
    ///
    /// [`PersonaError::Retired`] or [`PersonaError::NotFound`] when it is
    /// gone; fails when the store fails.
    pub async fn still_lives(&self, id: PersonaId) -> Result<(), PersonaError> {
        if self.get(id).await?.is_live() {
            Ok(())
        } else {
            Err(PersonaError::Retired(id))
        }
    }

    /// Whether the persona may start a page now: [`Self::still_lives`], and it
    /// does not cool. The forwarder relays one that cools until a self-test
    /// passes, for that test (F682).
    ///
    /// # Errors
    ///
    /// As [`Self::still_lives`]; [`PersonaError::Held`] with
    /// [`Held::Cooling`] while the persona cools.
    pub async fn may_read(&self, id: PersonaId) -> Result<(), PersonaError> {
        match self.get(id).await?.state {
            PersonaState::Active => Ok(()),
            PersonaState::Cooling => Err(PersonaError::Held {
                persona: id,
                held: Held::Cooling,
            }),
            PersonaState::Retired => Err(PersonaError::Retired(id)),
        }
    }

    /// A live persona's proxy with its credentials opened, for work that
    /// sends traffic as the persona.
    ///
    /// # Errors
    ///
    /// [`PersonaError::Retired`] for a retired persona,
    /// [`PersonaError::ProxyNotUsable`] while its proxy cannot carry
    /// traffic, [`PersonaError::EgressUnsafe`] while a leak is on record.
    pub async fn route(&self, persona: &Persona) -> Result<(Proxy, ProxyEndpoint), PersonaError> {
        if !persona.is_live() {
            return Err(PersonaError::Retired(persona.id));
        }
        let proxy = self
            .pool
            .get(persona.proxy_id)
            .await?
            .ok_or(PersonaError::ProxyNotFound(persona.proxy_id))?;
        // A row this installation does not leave through carries nothing:
        // the pool's under `egress.mode: direct`, the host's under
        // `proxies`.
        if !proxy.state.is_usable() || !self.serves(&proxy) {
            return Err(PersonaError::ProxyNotUsable {
                proxy: proxy.id,
                state: proxy.state,
            });
        }
        if self.egress_unsafe().await? {
            return Err(PersonaError::EgressUnsafe);
        }
        let endpoint = self.pool.endpoint(&proxy)?;
        Ok((proxy, endpoint))
    }

    /// Whether this installation keeps personas for a row and leaves
    /// through it: [`EgressMode::serves`] of `egress.mode`.
    pub fn serves(&self, proxy: &Proxy) -> bool {
        self.config.egress.mode.serves(proxy)
    }

    /// Whether a leak of the pool stops everything: not when nothing
    /// leaves through the pool.
    ///
    /// # Errors
    ///
    /// Fails when the store fails.
    pub(crate) async fn egress_unsafe(&self) -> Result<bool, PersonaError> {
        if self.config.egress.mode == EgressMode::Direct {
            return Ok(false);
        }
        Ok(self.pool.egress_unsafe().await?)
    }

    /// The place of a persona of `engine` with `seed` behind `proxy` (spec
    /// §6.1): what the operator declared, when the proxy carries a
    /// declaration (a declared list's entry, or a host row under
    /// `egress.direct.country`), which a lookup that disagrees only counts
    /// against (`geo_mismatch`); else what the proxy's geo record says.
    /// One rule for every declaration (ADR 0013).
    fn place_for(proxy: &Proxy, engine: Engine, seed: &Seed) -> Place {
        lifecycle::place_for(proxy, engine, seed)
    }

    /// Why a persona must go although its proxy lives: the proxy carries
    /// no persona any more (a declared entry without a country, which is a
    /// plain exit; or one that leaves by another proxy's address), or its
    /// declared identity changed (consult 3c of M15: another country, or
    /// another language, is another persona). `None` when it stays.
    fn must_go(persona: &Persona, proxy: &Proxy) -> Option<&'static str> {
        if proxy.exit_shared() {
            return Some(REASON_EXIT_SHARED);
        }
        if !proxy.carries_persona() {
            return Some(REASON_UNDECLARED);
        }
        let declaration = proxy.declaration()?;
        let place = lifecycle::declared_place(proxy, &declaration, persona.engine, &persona.seed);
        lifecycle::declaration_moved(persona, &place).then_some(REASON_DECLARATION_CHANGED)
    }

    /// A live persona's proxy, and the endpoint its browser or its http
    /// client is given for it: the forwarder under the persona's own
    /// credential when there is one, else the proxy itself. Waits while the
    /// browser of the persona that had the proxy before is still open, or the
    /// http path still asks something as it ([`Contexts::come_after`]),
    /// `browser.timeout` at most. For a self-test and for what sends nothing;
    /// a page asks [`Self::egress_for_page`].
    ///
    /// # Errors
    ///
    /// As [`Self::route`], [`Contexts::come_after`] and
    /// [`Self::still_lives`].
    pub async fn egress(
        &self,
        persona: &Persona,
        via: Via,
    ) -> Result<(Proxy, ProxyEndpoint), PersonaError> {
        let way = self.way_out(persona, via).await?;
        self.still_lives(persona.id).await?;
        Ok(way)
    }

    /// [`Self::egress`] for a page, which a persona that cools does not start.
    ///
    /// # Errors
    ///
    /// As [`Self::route`], [`Contexts::come_after`] and [`Self::may_read`].
    pub async fn egress_for_page(
        &self,
        persona: &Persona,
        via: Via,
    ) -> Result<(Proxy, ProxyEndpoint), PersonaError> {
        let way = self.way_out(persona, via).await?;
        self.may_read(persona.id).await?;
        Ok(way)
    }

    async fn way_out(
        &self,
        persona: &Persona,
        via: Via,
    ) -> Result<(Proxy, ProxyEndpoint), PersonaError> {
        let (proxy, upstream) = self.route(persona).await?;
        let within = self.config.browser.timeout.get();
        self.contexts.come_after(persona, within).await?;
        let endpoint = self.egress.endpoint(persona, &upstream, via);
        Ok((proxy, endpoint))
    }

    /// The warm-up plan of a persona: the same every time it is asked.
    pub fn warmup_plan(&self, persona: &Persona) -> Vec<PlannedVisit> {
        warmup::plan(
            &WarmupSubject {
                seed: &persona.seed,
                created_at: persona.created_at,
                timezone: &persona.timezone,
                country: persona.country,
                locale: &persona.locale,
            },
            &self.config.personas.warmup,
        )
    }

    // --- Generation -------------------------------------------------------

    /// Fills the directory from the stored personas. Called once at start,
    /// before the health checker probes anything.
    ///
    /// # Errors
    ///
    /// Fails when the store cannot list the personas. A persona the store
    /// cannot give its http profile is loaded as it was read, and the next
    /// start tries again.
    pub async fn load(&self) -> Result<usize, PersonaError> {
        let live = self.store.personas().list_live().await?;
        for persona in &live {
            let persona = match self.gain_http_profile(persona).await {
                Ok(persona) => persona,
                Err(error) => {
                    tracing::warn!(
                        persona = %persona.id,
                        %error,
                        "a persona could not gain the http path of its browser's major; it stays as read until the next start"
                    );
                    persona.clone()
                }
            };
            self.directory.record(&persona);
        }
        Ok(live.len())
    }

    /// A persona stored without an http profile gets the one this build
    /// has for its browser's major, if it has one now: a persona of a
    /// major that was browser-only when it was generated gains the http
    /// path at the next start of a build that verified a profile for that
    /// major (ADR 0017), with no engine upgrade and no migration. A
    /// persona that has a profile, or whose major still has none, is left
    /// as it is.
    async fn gain_http_profile(&self, persona: &Persona) -> Result<Persona, PersonaError> {
        if persona.wreq_profile.is_some() {
            return Ok(persona.clone());
        }
        let Some(profile) = profile_for(persona.engine, persona.browser_major, persona.claimed_os)
        else {
            return Ok(persona.clone());
        };
        let major = persona.browser_major;
        let stored = self
            .store
            .personas()
            .modify(persona.id, |stored| {
                // Only what was read: a persona another process moved
                // meanwhile keeps what that process gave it.
                let gained = stored.wreq_profile.is_none() && stored.browser_major == major;
                if gained {
                    stored.wreq_profile = Some(profile.clone());
                }
                (stored.clone(), gained)
            })
            .await?;
        let Some((stored, gained)) = stored else {
            return Ok(persona.clone());
        };
        if gained {
            // Recorded as generation and a move record theirs: from here
            // on its proxy is probed with this profile too.
            self.event(
                stored.id,
                "persona_http_profile_gained",
                AlertSeverity::Info,
                json!({
                    "engine": stored.engine.as_str(),
                    "browser_major": stored.browser_major,
                    "wreq_profile": profile,
                }),
            )
            .await;
        }
        Ok(stored)
    }

    /// The persona of a proxy: the one it has, brought in step with the
    /// proxy's state, or a new one when the proxy is usable, has answered a
    /// probe and has none. `None` when the proxy does not exist, is retired,
    /// or is not usable yet or never answered and has no persona.
    ///
    /// # Errors
    ///
    /// Fails when the store fails or the persona cannot be generated; a
    /// failed generation raises `persona_generation_failed`, at once or,
    /// for a failure that time may cure, on the third in a row.
    pub async fn ensure(&self, proxy: ProxyId) -> Result<Option<Persona>, PersonaError> {
        let Some(proxy) = self.pool.get(proxy).await? else {
            return Ok(None);
        };
        // A row this installation does not leave through keeps what it has
        // and gets nothing new: its personas wait for the mode they were
        // made under.
        if !proxy.state.is_live() || !self.serves(&proxy) {
            return Ok(None);
        }
        if let Some(existing) = self.store.personas().get_by_proxy(proxy.id).await? {
            match Self::must_go(&existing, &proxy) {
                None => return Ok(Some(self.follow(existing, &proxy).await?)),
                Some(reason) => {
                    tracing::info!(
                        proxy = %proxy.id, persona = %existing.id, reason,
                        "a persona goes: what its proxy declares or shares changed"
                    );
                    self.retire(existing.id, reason).await?;
                }
            }
        }
        // A proxy that never answered a probe gets none: the end of its
        // backoff makes it `degraded`, which is usable, though nothing was
        // ever seen through it.
        if !proxy.state.is_usable() || !proxy.carries_persona() || !proxy.has_answered() {
            return Ok(None);
        }
        self.release_plain_exit(&proxy).await?;
        match self.generate(&proxy).await {
            Ok(persona) => {
                self.memory().failures.remove(&proxy.id);
                self.settle(&generation_key(proxy.id));
                Ok(Some(persona))
            }
            Err(error) => {
                self.generation_failed(&proxy, &error);
                Err(error)
            }
        }
    }

    /// A proxy that is about to carry a persona stops being any site's
    /// plain exit: each of those sites chooses another (spec §25), and none
    /// that it ever served at level 0 is read by the persona, so that no
    /// site sees one address do both (F74; the other order, a persona's
    /// proxy that becomes a plain exit, is the exit's choice). The event says how many sites
    /// it was released from; the runbook says to give the list a new entry
    /// instead of a country to a plain exit, whose persona has no such
    /// sites.
    async fn release_plain_exit(&self, proxy: &Proxy) -> Result<(), PersonaError> {
        let released = self.store.site_exits().release(proxy.id).await?;
        if released > 0 {
            tracing::warn!(
                proxy = %proxy.id, sites = released,
                "a plain exit now carries a persona; its sites choose another plain exit and \
                 are never read by that persona"
            );
            let event = HealthEvent {
                id: HealthEventId::new(),
                at: self.now(),
                subject_kind: SubjectKind::Proxy,
                subject_id: Some(proxy.id.as_uuid()),
                kind: "plain_exit_released".to_owned(),
                severity: AlertSeverity::Warning,
                details: json!({ "sites": released }),
            };
            if let Err(error) = self.store.health_events().insert(&event).await {
                tracing::warn!(%error, "cannot store a proxy health event");
            }
        }
        Ok(())
    }

    fn generation_failed(&self, proxy: &Proxy, error: &PersonaError) {
        let failures = {
            let mut memory = self.memory();
            let failures = memory.failures.entry(proxy.id).or_insert(0);
            *failures += 1;
            *failures
        };
        tracing::warn!(proxy = %proxy.id, %error, failures, "cannot generate a persona");
        if error.is_transient() && failures < TRANSIENT_FAILURES_BEFORE_ALERT {
            return;
        }
        self.raise_once(
            generation_key(proxy.id),
            Alert::new(
                AlertKind::PersonaGenerationFailed,
                AlertSeverity::Critical,
                format!(
                    "no persona could be generated for proxy {}: {error}; nothing is fetched \
                     through it until one exists",
                    proxy.id
                ),
                json!({ "error": error.to_string(), "failures": failures }),
            )
            .about(proxy.id.as_uuid()),
        );
    }

    /// Generates the persona of a usable proxy that has none (spec §6.1).
    /// When the proxy got one meanwhile, that one is returned.
    ///
    /// # Errors
    ///
    /// [`PersonaError::ProxyNotUsable`] for a proxy that cannot carry
    /// traffic; a sidecar error when the fingerprint cannot be generated;
    /// [`PersonaError::Generation`] when the sidecar generated something
    /// else than it was asked for.
    pub async fn generate(&self, proxy: &Proxy) -> Result<Persona, PersonaError> {
        let _one_at_a_time = self.generation.lock().await;
        if let Some(existing) = self.store.personas().get_by_proxy(proxy.id).await? {
            return Ok(existing);
        }
        if !proxy.state.is_usable() {
            return Err(PersonaError::ProxyNotUsable {
                proxy: proxy.id,
                state: proxy.state,
            });
        }
        let drafted = self.draft(proxy, None).await?;
        self.admit(proxy, drafted).await
    }

    /// Stores a drafted persona as its proxy's and announces it. When the
    /// proxy got one meanwhile, that one is returned.
    async fn admit(
        &self,
        proxy: &Proxy,
        (mut persona, place, generator): (Persona, Place, String),
    ) -> Result<Persona, PersonaError> {
        // A persona that has nothing to warm up with is ready at once.
        let planned = self.warmup_plan(&persona).len();
        if planned == 0 {
            persona.warmed_at = Some(persona.created_at);
        }

        match self.store.personas().insert(&persona).await {
            Ok(()) => {}
            // Another process (the CLI next to the server) was faster.
            Err(StoreError::Conflict { .. }) => {
                if let Some(existing) = self.store.personas().get_by_proxy(proxy.id).await? {
                    return Ok(existing);
                }
                return Err(PersonaError::ProxyNotFound(proxy.id));
            }
            Err(error) => return Err(error.into()),
        }
        self.directory.record(&persona);
        self.announce(&persona, &place, &generator, planned).await;
        Ok(persona)
    }

    /// What draws the device of the persona a proxy is about to get (ADR
    /// 0019): what the operator set, as far as it makes the system
    /// ([`FirefoxGenerator::for_os`]), but for a persona that is made again
    /// because its declared country or locale was corrected. That one is
    /// the same household to the operator and keeps its own generator,
    /// whatever the setting says by now. One that `replaces` a live persona
    /// is a new one like any: the operator asked for it.
    async fn generator_for(
        &self,
        proxy: &Proxy,
        engine: Engine,
        os: ClaimedOs,
        replaces: Option<PersonaId>,
    ) -> Result<FirefoxGenerator, PersonaError> {
        if engine != Engine::Firefox {
            return Ok(FirefoxGenerator::default());
        }
        let set = self.config.engines.firefox.generator.for_os(os);
        if replaces.is_some() {
            return Ok(set);
        }
        let retired = self
            .store
            .personas()
            .last_retired_by_proxy(proxy.id)
            .await?;
        let own = retired
            .filter(|persona| {
                persona.engine == Engine::Firefox
                    && persona.retire_reason.as_deref() == Some(REASON_DECLARATION_CHANGED)
            })
            .map(|persona| FirefoxGenerator::of_tables(&persona.tables_version))
            // It is drawn from the mix again, so it may claim a system now
            // that its generator does not make.
            .filter(|own| {
                *own == FirefoxGenerator::CamoufoxJs
                    || !screen::classes(engine, os, *own).is_empty()
            });
        Ok(own.unwrap_or(set))
    }

    /// Draws a new persona for a proxy and has its fingerprint generated.
    /// Nothing is stored. The live persona it `replaces` counts as gone: the
    /// new one may take its place in the mix.
    async fn draft(
        &self,
        proxy: &Proxy,
        replaces: Option<PersonaId>,
    ) -> Result<(Persona, Place, String), PersonaError> {
        let now = self.now();
        let id = PersonaId::new();
        let seed = persona::seed_for(id);

        // Engine and system: the entry the pool is shortest of, the
        // country of the new persona first.
        let country = Self::place_for(proxy, Engine::Chromium, &seed).country;
        // The host's personas run the engines the operator names, if any.
        let named: Vec<MixEntry>;
        let entries: &[MixEntry] = match &self.config.egress.direct.engines {
            Some(engines) if proxy.provider == ProxyProviderKind::Host => {
                named = self
                    .config
                    .personas
                    .mix
                    .iter()
                    .filter(|entry| engines.contains(&entry.engine))
                    .copied()
                    .collect();
                if named.is_empty() {
                    return Err(PersonaError::Mix(
                        "egress.direct.engines names no engine of personas.mix".to_owned(),
                    ));
                }
                &named
            }
            _ => &self.config.personas.mix,
        };
        let live = self.store.personas().list_live().await?;
        let (counts, totals) = MixCounts::of(
            entries,
            live.iter()
                .filter(|other| Some(other.id) != replaces)
                .map(|other| (other.engine, other.claimed_os, other.country == country)),
        );
        let entry = mix::draw(entries, &counts, totals, &seed)
            .and_then(|index| entries.get(index))
            .ok_or_else(|| PersonaError::Mix("no entry has a weight".to_owned()))?;
        let (engine, os) = (entry.engine, entry.os);

        let place = Self::place_for(proxy, engine, &seed);
        let generator = self.generator_for(proxy, engine, os, replaces).await?;
        let class = screen::draw(engine, os, generator, &seed);
        let configured_major = match engine {
            Engine::Chromium => self.config.engines.chromium.browser_major,
            Engine::Firefox => self.config.engines.firefox.browser_major,
        };
        let request = GeneratePersonaRequest {
            browser_major: configured_major.map(u64::from),
            claimed_os: contract_os(os),
            generator: contract_generator(engine, generator),
            languages: place.locale.languages.clone(),
            screen: class.map(exact_bounds),
            seed: seed.to_string(),
        };
        let generated = self.sidecars.of(engine).generate_persona(&request).await?;
        let summary = generated.summary;
        let (browser_major, hardware_concurrency, screen) =
            verify(engine, os, &request, class, configured_major, &summary)?;

        let persona = Persona {
            id,
            proxy_id: proxy.id,
            engine,
            claimed_os: os,
            browser_major,
            seed,
            fingerprint: serde_json::Value::Object(generated.fingerprint),
            user_agent: summary.user_agent,
            hardware_concurrency,
            wreq_profile: profile_for(engine, browser_major, os),
            country: place.country,
            locale: place.locale.locale.clone(),
            languages: place.locale.languages.clone(),
            timezone: place.timezone.clone(),
            geolocation: place.geolocation,
            screen,
            tables_version: generator.tables_version().to_owned(),
            profile_dir: persona::profile_dir(engine, id),
            state: PersonaState::Active,
            cooling_reason: None,
            warmup_visits: 0,
            warmed_at: None,
            created_at: now,
            retired_at: None,
            retire_reason: None,
            profile_archived_at: None,
            profile_archive: None,
            profile_deleted_at: None,
        };
        Ok((persona, place, summary.generator))
    }

    /// Records a new persona: the health event, what an operator should
    /// know about it, and the events for subscribers.
    async fn announce(&self, persona: &Persona, place: &Place, generator: &str, planned: usize) {
        let (engine, browser_major) = (persona.engine, persona.browser_major);
        let country = place.country.map(|country| country.to_string());
        self.event(
            persona.id,
            "persona_generated",
            AlertSeverity::Info,
            json!({
                "proxy": persona.proxy_id,
                "engine": engine.as_str(),
                "claimed_os": persona.claimed_os.as_str(),
                "browser_major": browser_major,
                "generator": generator,
                "country": country,
                "timezone": place.timezone,
                "timezone_source": match place.zone_source {
                    ZoneSource::Observed => "observed",
                    ZoneSource::Country => "country",
                    ZoneSource::Unknown => "unknown",
                    ZoneSource::Declared => "declared",
                },
                "locale": place.locale.locale,
                "languages": place.locale.languages,
                "position": place.geolocation.is_some(),
                "screen": format!("{}x{}", persona.screen.width, persona.screen.height),
                "hardware_concurrency": persona.hardware_concurrency,
                "wreq_profile": persona.wreq_profile,
                "tables_version": persona.tables_version,
                "warmup_visits_planned": planned,
            }),
        )
        .await;
        if !place.locale.known {
            self.event(
                persona.id,
                "persona_locale_unknown",
                AlertSeverity::Warning,
                json!({
                    "country": country,
                    "locale": place.locale.locale,
                    "languages": place.locale.languages,
                }),
            )
            .await;
        }
        if persona.wreq_profile.is_none() {
            self.raise_once(
                format!("http_profile_missing:{engine}:{browser_major}"),
                Alert::new(
                    AlertKind::HttpProfileMissing,
                    AlertSeverity::Warning,
                    format!(
                        "no emulation profile presents {engine} {browser_major}: its personas \
                         are browser-only"
                    ),
                    json!({ "engine": engine.as_str(), "browser_major": browser_major }),
                ),
            );
        }
        self.publish(PersonaEvent::Generated {
            persona: persona.id,
            proxy: persona.proxy_id,
        });
        if persona.warmed_at.is_some() {
            self.publish(PersonaEvent::Warmed {
                persona: persona.id,
            });
        }
    }

    // --- Life -------------------------------------------------------------

    /// Brings a persona in step with its proxy: its state, and the place
    /// the proxy's geo record gives.
    async fn follow(&self, persona: Persona, proxy: &Proxy) -> Result<Persona, PersonaError> {
        let place = Self::place_for(proxy, persona.engine, &persona.seed);
        let proxy_state = proxy.state;
        let Some((change, moved, cooled, updated)) = self
            .store
            .personas()
            .modify(persona.id, |persona| {
                let change = lifecycle::follow_geo(persona, &place);
                let cooled = if change == GeoChange::Identity {
                    lifecycle::cool_until_selftest(persona, CoolingReason::GeoChanged)
                } else {
                    None
                };
                let moved = lifecycle::follow_proxy(persona, proxy_state);
                (change, moved, cooled, persona.clone())
            })
            .await?
        else {
            return Err(PersonaError::NotFound(persona.id));
        };
        self.directory.record(&updated);

        if change != GeoChange::None {
            let severity = match change {
                GeoChange::Identity => AlertSeverity::Warning,
                GeoChange::Place | GeoChange::None => AlertSeverity::Info,
            };
            self.event(
                updated.id,
                "persona_geo_updated",
                severity,
                json!({
                    "proxy": proxy.id,
                    "change": match change {
                        GeoChange::Identity => "identity",
                        GeoChange::Place | GeoChange::None => "place",
                    },
                    "from": {
                        "country": persona.country.map(|country| country.to_string()),
                        "timezone": persona.timezone,
                        "locale": persona.locale,
                        "languages": persona.languages,
                    },
                    "to": {
                        "country": updated.country.map(|country| country.to_string()),
                        "timezone": updated.timezone,
                        "locale": updated.locale,
                        "languages": updated.languages,
                    },
                    "cooling": updated.cooling_reason.map(CoolingReason::as_str),
                }),
            )
            .await;
            self.publish(PersonaEvent::GeoUpdated {
                persona: updated.id,
                change,
            });
        }
        for transition in [cooled, moved].into_iter().flatten() {
            self.event(
                updated.id,
                "persona_state_changed",
                AlertSeverity::Info,
                json!({
                    "from": transition.0.as_str(),
                    "to": transition.1.as_str(),
                    "reason": updated.cooling_reason.map(CoolingReason::as_str),
                    "proxy_state": proxy_state.as_str(),
                }),
            )
            .await;
            self.transition(updated.id, Some(transition));
        }
        self.close_while_it_cools(&updated).await;
        Ok(updated)
    }

    /// Closes the browser of a persona that cools until a self-test passes,
    /// unless it is in use: it reads nothing, and may still show what the
    /// persona no longer is. One in use is closed by a later sweep, which
    /// follows every persona, and so is one whose self-test another process
    /// ran (F682).
    pub(crate) async fn close_while_it_cools(&self, persona: &Persona) {
        let waits = persona.state == PersonaState::Cooling
            && persona
                .cooling_reason
                .is_some_and(CoolingReason::needs_selftest);
        if waits && self.contexts.close_unused(persona.id).await {
            tracing::debug!(persona = %persona.id, "the browser of a persona that cools was closed");
        }
    }

    /// Applies one pool event.
    ///
    /// # Errors
    ///
    /// Fails when the store or a sidecar fails; the next sweep's
    /// reconciliation does what this event could not.
    pub async fn handle(&self, event: &PoolEvent) -> Result<(), PersonaError> {
        match *event {
            PoolEvent::StateChanged {
                proxy,
                to: ProxyState::Retired,
                ..
            } => self.proxy_retired(proxy).await?,
            PoolEvent::Added { proxy }
            | PoolEvent::GeoChanged { proxy }
            | PoolEvent::DeclarationChanged { proxy }
            | PoolEvent::ExitShared { proxy }
            | PoolEvent::StateChanged { proxy, .. } => {
                self.ensure(proxy).await?;
            }
            PoolEvent::EgressUnsafe(_) => {}
        }
        Ok(())
    }

    /// A proxy was retired: its persona goes with it, and so does whatever
    /// the http path kept for the proxy itself.
    async fn proxy_retired(&self, proxy: ProxyId) -> Result<(), PersonaError> {
        if let Some(persona) = self.store.personas().get_by_proxy(proxy).await? {
            self.retire(persona.id, REASON_PROXY_RETIRED).await?;
        }
        self.http.forget(proxy).await;
        self.store.http_cookies().delete_for_proxy(proxy).await?;
        self.directory.forget(proxy);
        self.memory().failures.remove(&proxy);
        self.settle(&generation_key(proxy));
        Ok(())
    }

    /// Retires a persona (spec §6.3): its sessions end, its http cookies
    /// and what its http path remembers of a site's assets are deleted at
    /// once, and its profile directory is archived
    /// and later deleted by the sweep. Retiring a retired persona changes
    /// nothing.
    ///
    /// # Errors
    ///
    /// [`PersonaError::NotFound`] when there is no such persona; fails
    /// when the store fails.
    pub async fn retire(&self, id: PersonaId, reason: &str) -> Result<Persona, PersonaError> {
        let now = self.now();
        let Some((transition, persona)) = self
            .store
            .personas()
            .modify(id, |persona| {
                (lifecycle::retire(persona, now, reason), persona.clone())
            })
            .await?
        else {
            return Err(PersonaError::NotFound(id));
        };
        if transition.is_none() {
            return Ok(persona);
        }
        // No probe presents as a persona that is gone, from this moment.
        self.directory.record(&persona);
        // Its browser has nothing left to do. One that reads a page is
        // closed as soon as that is over (F649).
        self.contexts.let_go(id).await;
        let sessions = self.store.sessions().delete_for_persona(id).await?;
        self.http.forget_persona(id).await;
        let cookies = self.store.http_cookies().delete_for_persona(id).await?;
        let assets = self.store.http_assets().delete_for_persona(id).await?;
        for render in [Render::Http, Render::Browser] {
            self.settle(&crate::selftest::alert_key(id, render));
        }
        self.event(
            id,
            "persona_retired",
            AlertSeverity::Info,
            json!({
                "proxy": persona.proxy_id,
                "reason": reason,
                "sessions_ended": sessions,
                "http_cookies_deleted": cookies,
                "http_assets_deleted": assets,
            }),
        )
        .await;
        self.transition(id, transition);
        Ok(persona)
    }

    /// Replaces the persona behind a proxy with a new one: the old one is
    /// retired and the proxy gets a persona that inherits nothing. The old
    /// one goes only once the new one was generated (F563).
    ///
    /// # Errors
    ///
    /// [`PersonaError::NotFound`] and [`PersonaError::Retired`] for a
    /// persona that cannot be replaced, [`PersonaError::ProxyNotUsable`]
    /// while its proxy cannot carry traffic, and whatever generation fails
    /// with: the old persona stays in each of these cases. When the store
    /// fails after that, the old one may be retired already, and the sweep
    /// generates the new one.
    pub async fn regenerate(&self, id: PersonaId) -> Result<Persona, PersonaError> {
        let _one_at_a_time = self.generation.lock().await;
        let old = self.get(id).await?;
        if !old.is_live() {
            return Err(PersonaError::Retired(id));
        }
        let proxy = self
            .pool
            .get(old.proxy_id)
            .await?
            .ok_or(PersonaError::ProxyNotFound(old.proxy_id))?;
        if !proxy.state.is_usable() {
            return Err(PersonaError::ProxyNotUsable {
                proxy: proxy.id,
                state: proxy.state,
            });
        }
        let drafted = self.draft(&proxy, Some(id)).await?;
        self.retire(id, REASON_REGENERATED).await?;
        self.admit(&proxy, drafted).await
    }

    /// Brings the personas in step with the pool as the store has it: a
    /// persona whose proxy is gone is retired, every other one follows its
    /// proxy's state and place, and a usable proxy without a persona gets
    /// one. The browser of a persona that another process retired is closed.
    ///
    /// # Errors
    ///
    /// Fails when the store fails. A persona that cannot be generated is
    /// reported in [`ReconcileReport::failed`], not as an error.
    pub async fn reconcile(&self) -> Result<ReconcileReport, PersonaError> {
        let mut report = ReconcileReport::default();
        let proxies: HashMap<ProxyId, Proxy> = self
            .pool
            .live()
            .await?
            .into_iter()
            .map(|proxy| (proxy.id, proxy))
            .collect();
        let mut covered = HashSet::new();
        // Read before the personas: one that is made meanwhile is not taken
        // for one that is gone.
        let open = self.contexts.open();
        let live = self.store.personas().list_live().await?;
        let ids: HashSet<PersonaId> = live.iter().map(|persona| persona.id).collect();
        for gone in open.into_iter().filter(|id| !ids.contains(id)) {
            self.contexts.let_go(gone).await;
        }
        for persona in live {
            if let Some(proxy) = proxies.get(&persona.proxy_id) {
                covered.insert(proxy.id);
                // A persona of a row this installation does not leave
                // through waits as it is. One whose proxy's declaration or
                // exit changed is replaced as an event would have it.
                if self.serves(proxy) {
                    match Self::must_go(&persona, proxy) {
                        None => {
                            self.follow(persona, proxy).await?;
                        }
                        Some(_) => match self.ensure(proxy.id).await {
                            Ok(Some(made)) => report.generated.push(made.id),
                            Ok(None) => report.retired.push(persona.id),
                            Err(PersonaError::Store(error)) => return Err(error.into()),
                            Err(_) => report.failed.push(proxy.id),
                        },
                    }
                }
            } else {
                report.retired.push(persona.id);
                self.retire(persona.id, REASON_PROXY_RETIRED).await?;
            }
        }
        let mut missing: Vec<&Proxy> = proxies
            .values()
            .filter(|proxy| {
                proxy.state.is_usable() && self.serves(proxy) && !covered.contains(&proxy.id)
            })
            .collect();
        // Oldest first, so that a restart draws the mix in the same order.
        missing.sort_by_key(|proxy| proxy.id);
        for proxy in missing {
            match self.ensure(proxy.id).await {
                Ok(Some(persona)) => report.generated.push(persona.id),
                Ok(None) => {}
                Err(PersonaError::Store(error)) => return Err(error.into()),
                Err(_) => report.failed.push(proxy.id),
            }
        }
        Ok(report)
    }

    /// Asks an engine's sidecar which contract it speaks, and says in the
    /// log when that is not Kage's own: the first time it says so, again
    /// when it comes back with another version, and once more when it is
    /// Kage's. Nothing is asked of such a sidecar: the client refuses to
    /// (spec §10.2).
    async fn note_contract(&self, engine: Engine) {
        // Asked again at the next sweep: one that is not there is no news.
        let sidecar = self.sidecars.of(engine).clone().with_connect_retries(0);
        let speaks = match tokio::time::timeout(CONTRACT_PATIENCE, sidecar.health()).await {
            Ok(Ok(health)) => {
                self.note_browser(engine, health.browser_version.as_deref());
                None
            }
            Ok(Err(BrowserError::OtherContract { sidecar })) => Some(sidecar),
            Ok(Err(_)) | Err(_) => return,
        };
        let before = {
            let other = &mut self.memory().other_contracts;
            match &speaks {
                Some(speaks) => other.insert(engine, speaks.clone()),
                None => other.remove(&engine),
            }
        };
        match speaks {
            Some(speaks) if before.as_ref() != Some(&speaks) => tracing::error!(
                engine = engine.as_str(),
                sidecar_contract = speaks,
                kage_contract = CONTRACT_VERSION,
                "the sidecar speaks another contract than Kage: nothing is asked of it; build \
                 and start the sidecar of this release"
            ),
            None if before.is_some() => tracing::info!(
                engine = engine.as_str(),
                kage_contract = CONTRACT_VERSION,
                "the sidecar speaks Kage's contract again"
            ),
            _ => {}
        }
    }

    /// Warns when an engine's sidecar runs another browser major than the
    /// configured one: once, and again when it runs a third. Nothing is
    /// refused for it here; no persona is generated or moved to that major
    /// ([`Self::upgrade_browser`]).
    fn note_browser(&self, engine: Engine, version: Option<&str>) {
        let runs = version
            .and_then(|version| version.split('.').next())
            .and_then(|major| major.parse::<u32>().ok());
        let configured = self.config.engines.browser_major(engine);
        let (Some(runs), Some(configured)) = (runs, configured) else {
            return;
        };
        let news = {
            let majors = &mut self.memory().other_majors;
            if runs == configured {
                majors.remove(&engine);
                false
            } else {
                majors.insert(engine, runs) != Some(runs)
            }
        };
        if news {
            tracing::warn!(
                engine = engine.as_str(),
                sidecar_major = runs,
                configured_major = configured,
                "the sidecar runs another browser major than engines.<engine>.browser_major names"
            );
        }
    }

    /// One pass over everything no event announces: the contracts the
    /// sidecars speak, the reconciliation with the pool, ended sessions,
    /// profiles to archive and delete, warm-up visits and self-tests that
    /// are due. A part that fails is logged and the others still run.
    pub async fn sweep(&self) -> SweepReport {
        let mut report = SweepReport::default();
        tokio::join!(
            self.note_contract(Engine::Chromium),
            self.note_contract(Engine::Firefox)
        );
        match self.reconcile().await {
            Ok(reconcile) => report.reconcile = reconcile,
            Err(error) => tracing::warn!(%error, "cannot reconcile the personas with the pool"),
        }
        match self.sessions().sweep().await {
            Ok(ended) => report.sessions_ended = ended,
            Err(error) => tracing::warn!(%error, "cannot remove ended sessions"),
        }
        match self.archive_due().await {
            Ok((archived, deleted)) => {
                report.archived = archived;
                report.deleted = deleted;
            }
            Err(error) => tracing::warn!(%error, "cannot archive retired profiles"),
        }
        match self.sweep_upgrade_copies().await {
            Ok(deleted) => report.upgrade_copies_deleted = deleted,
            Err(error) => {
                tracing::warn!(%error, "cannot delete the profile copies from before an upgrade");
            }
        }
        match self.warm_up_due().await {
            Ok(visits) => report.warmup_visits = visits,
            Err(error) => tracing::warn!(%error, "cannot run the warm-up"),
        }
        match self.selftests_due().await {
            Ok(runs) => report.selftests = runs,
            Err(error) => tracing::warn!(%error, "cannot run the scheduled self-tests"),
        }
        report
    }

    /// Runs the manager until `shutdown` resolves: pool events as they
    /// arrive, and a sweep at the start and then every
    /// `personas.sweep_interval`. The two run side by side, so that a
    /// warm-up visit or a self-test never delays the retirement of a
    /// persona whose proxy is gone.
    pub async fn run(self: Arc<Self>, shutdown: impl Future<Output = ()> + Send) {
        let mut events = self.pool.subscribe();
        if let Err(error) = self.load().await {
            tracing::warn!(%error, "cannot read the stored personas");
        }
        let interval = self.config.personas.sweep_interval.get();
        let (stop, stopped) = tokio::sync::watch::channel(false);

        let follow = {
            let manager = Arc::clone(&self);
            let mut stopped = stopped.clone();
            async move {
                loop {
                    tokio::select! {
                        _ = stopped.changed() => return,
                        event = events.recv() => match event {
                            Ok(event) => {
                                if let Err(error) = manager.handle(&event).await {
                                    tracing::warn!(%error, ?event, "cannot apply a pool event");
                                }
                            }
                            // Events were lost: read the pool itself.
                            Err(broadcast::error::RecvError::Lagged(_)) => {
                                if let Err(error) = manager.reconcile().await {
                                    tracing::warn!(%error, "cannot reconcile the personas");
                                }
                            }
                            Err(broadcast::error::RecvError::Closed) => return,
                        },
                    }
                }
            }
        };
        let sweep = {
            let manager = Arc::clone(&self);
            let mut stopped = stopped;
            async move {
                loop {
                    tokio::select! {
                        _ = stopped.changed() => return,
                        report = manager.sweep() => {
                            tracing::debug!(?report, "persona sweep");
                        }
                    }
                    tokio::select! {
                        _ = stopped.changed() => return,
                        () = tokio::time::sleep(interval) => {}
                    }
                }
            }
        };
        let stop = async move {
            shutdown.await;
            // Both loops hold a receiver until they return.
            let _ = stop.send(true);
        };
        tokio::join!(follow, sweep, stop);
    }
}

fn generation_key(proxy: ProxyId) -> String {
    format!("persona_generation_failed:{proxy}")
}

/// Checks that the sidecar generated what it was asked for, and reads the
/// numbers Kage stores: the browser major, the processor count and the
/// screen.
fn verify(
    engine: Engine,
    os: ClaimedOs,
    request: &GeneratePersonaRequest,
    class: Option<ScreenClass>,
    configured_major: Option<u32>,
    summary: &PersonaSummary,
) -> Result<(u32, u32, kage_core::domain::Screen), PersonaError> {
    let wrong = |reason: String| PersonaError::Generation { engine, reason };
    if domain_engine(summary.engine) != engine {
        return Err(wrong(format!(
            "it is the {} sidecar",
            domain_engine(summary.engine)
        )));
    }
    if domain_os(summary.claimed_os) != os {
        return Err(wrong(format!(
            "it claims {}, not {os}",
            domain_os(summary.claimed_os)
        )));
    }
    if !summary.seed.eq_ignore_ascii_case(&request.seed) {
        return Err(wrong("it was generated from another seed".to_owned()));
    }
    let browser_major = u32::try_from(summary.browser_major)
        .map_err(|_| wrong(format!("browser major {}", summary.browser_major)))?;
    if configured_major.is_some_and(|configured| configured != browser_major) {
        return Err(wrong(format!(
            "the engine bundles major {browser_major}, the configuration names {}",
            configured_major.unwrap_or_default()
        )));
    }
    let hardware_concurrency = u32::try_from(summary.hardware_concurrency)
        .ok()
        .filter(|count| *count > 0)
        .ok_or_else(|| wrong(format!("{} processors", summary.hardware_concurrency)))?;
    let screen = domain_screen(&summary.screen)
        .ok_or_else(|| wrong("a screen that is no screen".to_owned()))?;
    if let Some(class) = class
        && (screen.width != class.width || screen.height != class.height)
    {
        return Err(wrong(format!(
            "its screen is {}x{}, not the {}x{} that was asked for",
            screen.width, screen.height, class.width, class.height
        )));
    }
    Ok((browser_major, hardware_concurrency, screen))
}

#[cfg(test)]
mod tests {
    use kage_browser::contract::{self, EngineName, GeneratePersonaRequest, PersonaSummary};
    use kage_core::domain::{ClaimedOs, Engine};
    use kage_core::persona::screen::ScreenClass;

    use super::verify;
    use crate::PersonaError;
    use crate::sidecar::exact_bounds;

    const CLASS: ScreenClass = ScreenClass {
        width: 2560,
        height: 1440,
        weight: 18,
    };

    fn request() -> GeneratePersonaRequest {
        GeneratePersonaRequest {
            browser_major: Some(152),
            claimed_os: contract::ClaimedOs::Windows,
            generator: Some(contract::PersonaGenerator::CamoufoxJs),
            languages: vec!["de".to_owned(), "en-US".to_owned(), "en".to_owned()],
            screen: Some(exact_bounds(CLASS)),
            seed: "ab".repeat(32),
        }
    }

    fn summary() -> PersonaSummary {
        PersonaSummary {
            browser_major: 152,
            browser_version: "152.0.4".to_owned(),
            claimed_os: contract::ClaimedOs::Windows,
            engine: EngineName::Firefox,
            generator: "camoufox".to_owned(),
            hardware_concurrency: 12,
            languages: vec!["de".to_owned(), "en-US".to_owned(), "en".to_owned()],
            platform: "Win32".to_owned(),
            screen: contract::Screen {
                color_depth: 24,
                dpr: 1.0,
                height: 1440,
                width: 2560,
            },
            seed: "AB".repeat(32),
            user_agent: "Mozilla/5.0".to_owned(),
        }
    }

    fn check(summary: &PersonaSummary) -> Result<(u32, u32, (u32, u32)), String> {
        verify(
            Engine::Firefox,
            ClaimedOs::Windows,
            &request(),
            Some(CLASS),
            Some(152),
            summary,
        )
        .map(|(major, processors, screen)| (major, processors, (screen.width, screen.height)))
        .map_err(|error| {
            assert!(matches!(
                error,
                PersonaError::Generation {
                    engine: Engine::Firefox,
                    ..
                }
            ));
            error.to_string()
        })
    }

    #[test]
    fn what_the_sidecar_generated_is_what_was_asked_for() {
        assert_eq!(check(&summary()), Ok((152, 12, (2560, 1440))));
        // Without a class or a configured major there is nothing to hold
        // the screen or the major against.
        let mut free = summary();
        free.browser_major = 153;
        free.screen.width = 1600;
        assert!(
            verify(
                Engine::Firefox,
                ClaimedOs::Windows,
                &request(),
                None,
                None,
                &free
            )
            .is_ok()
        );
    }

    #[test]
    fn a_persona_that_is_not_the_one_asked_for_is_refused() {
        type Change = fn(&mut PersonaSummary);
        let cases: [(&str, Change); 7] = [
            ("chromium sidecar", |s| s.engine = EngineName::Chromium),
            ("claims macos", |s| {
                s.claimed_os = contract::ClaimedOs::Macos;
            }),
            ("another seed", |s| s.seed = "cd".repeat(32)),
            ("bundles major 153", |s| s.browser_major = 153),
            ("0 processors", |s| s.hardware_concurrency = 0),
            ("is no screen", |s| s.screen.width = u64::MAX),
            ("1920x1080, not the 2560x1440", |s| {
                s.screen.width = 1920;
                s.screen.height = 1080;
            }),
        ];
        for (expected, change) in cases {
            let mut summary = summary();
            change(&mut summary);
            let error = check(&summary).unwrap_err();
            assert!(error.contains(expected), "{expected}: {error}");
        }
        let mut huge = summary();
        huge.browser_major = u64::MAX;
        assert!(check(&huge).unwrap_err().contains("browser major"));
    }
}
