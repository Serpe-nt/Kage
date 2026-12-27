//! What the scheduler reads and writes outside itself: personas, their
//! state per domain, the breakers, and the record of requests.
//!
//! The scheduler talks to a [`Backend`], not to Postgres. [`StoreBackend`]
//! is the real one, over the store and the pool; [`crate::MemoryBackend`]
//! keeps everything in memory, for tests that run days of scheduling under
//! a paused clock, where a real database would let time run ahead of its
//! answers.

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::net::IpAddr;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use async_trait::async_trait;
use jiff::{Timestamp, civil};
use kage_core::config::{EgressMode, EnginesConfig};
use kage_core::domain::{
    Attempt, CoolingReason, DomainBreaker, Exit, FetchRecord, Persona, PersonaDomainState,
    PersonaState, Proxy, ProxyProviderKind, ProxyState, RequestRecord,
};
use kage_core::ids::{ApiKeyId, AttemptId, PersonaId, ProxyId, RequestId};
use kage_core::outcome::Outcome;
use kage_core::persona::mix::MixEntry;
use kage_core::persona::place;
use kage_core::schedule::breaker::{Admission, BreakerChange, BreakerRules};
use kage_core::schedule::planner::{Coming, DomainFacts, PersonaView};
use kage_core::schedule::selection::Network;
use kage_persona::identity::{LevelOne, at_level_one, profile_for};
use kage_persona::manager::{REASON_OPERATOR, REASON_REGENERATED};
use kage_proxy::{Pool, PoolError, machine};
use kage_store::Store;
use kage_store::repo::{HeldPersona, Lease, ResponseCacheEntry};
use tokio::time::Instant;

use crate::SchedulerError;
use crate::forwarder::{PlainRoute, RouteRefusal, Routes, Upstream};

/// How long the forwarder trusts what it found out about a persona's
/// proxy before it asks again.
const ROUTE_TTL: Duration = Duration::from_secs(5);

/// A result the response cache holds, with what it takes to serve it.
#[derive(Debug, Clone, PartialEq)]
pub struct CacheHit {
    /// The entry.
    pub entry: ResponseCacheEntry,
    /// The result it points at.
    pub record: FetchRecord,
    /// The key whose request fetched the page; `None` for a request of
    /// Kage's own.
    pub filled_by: Option<ApiKeyId>,
}

/// Who may be given work: what [`Backend::roster`] reads.
#[derive(Debug, Clone, Default)]
pub struct Roster {
    /// The live personas.
    pub personas: Vec<PersonaView>,
    /// Those that live proxies have still to get.
    pub coming: Vec<Coming>,
}

/// What [`Backend::dispatched`] found when it counted a request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Dispatched {
    /// When the persona had last asked the domain before.
    pub before: Option<Timestamp>,
    /// What the domain's breaker said when the request was to be its trial,
    /// asked again in the step that takes the trial: another server's
    /// request may have taken it since the facts were read (F451). `None`
    /// for any other request.
    pub admission: Option<Admission>,
}

/// See the module documentation.
#[async_trait]
pub trait Backend: Send + Sync + fmt::Debug {
    /// Every live persona as the planner needs it.
    async fn personas(&self) -> Result<Vec<PersonaView>, SchedulerError>;

    /// The same, with the personas that are still to be made, both of one
    /// moment: one that is made meanwhile is in neither list otherwise (F659).
    async fn roster(&self) -> Result<Roster, SchedulerError> {
        Ok(Roster {
            personas: self.personas().await?,
            coming: Vec::new(),
        })
    }

    /// One persona, whole.
    async fn persona(&self, id: PersonaId) -> Result<Option<Persona>, SchedulerError>;

    /// What is stored about a domain.
    async fn facts(&self, domain: &str) -> Result<DomainFacts, SchedulerError>;

    /// Whether a proxy leaked the host's address and nothing may be
    /// fetched (spec §7.3).
    async fn egress_unsafe(&self) -> Result<bool, SchedulerError>;

    /// Counts a request of a persona to a domain that leaves at `at`, on
    /// the day of the persona's own zone, and takes the trial of a
    /// half-open breaker when the request is to be it (`trial`) and nobody
    /// has it.
    async fn dispatched(
        &self,
        persona: PersonaId,
        domain: &str,
        trial: Option<BreakerRules>,
        at: Timestamp,
    ) -> Result<Dispatched, SchedulerError>;

    /// Counts a page of `domain` that a persona was led to and has read in an
    /// attempt, given with the moment it ended: once for each attempt, whoever
    /// counts it and however late. Looked at and counted in one step, so that
    /// two workers count it once also when they do at the same moment (F386,
    /// F396). Written of an answer, so it waits longer for a locked table
    /// (F365).
    async fn led(
        &self,
        persona: PersonaId,
        domain: &str,
        attempt: (AttemptId, Timestamp),
    ) -> Result<(), SchedulerError>;

    /// Takes back the request [`Self::dispatched`] counted at `at` for an
    /// attempt that was never made (the persona's context was busy, QA
    /// round three, flows-01): it is no page of the persona's day on the
    /// domain, and the persona last asked it `before`, as
    /// [`Self::dispatched`] said.
    async fn undispatched(
        &self,
        persona: PersonaId,
        domain: &str,
        at: Timestamp,
        before: Option<Timestamp>,
    ) -> Result<(), SchedulerError>;

    /// Records how an attempt of a persona on a domain ended, with the
    /// cooldown a block gives.
    async fn record_outcome(
        &self,
        persona: PersonaId,
        domain: &str,
        outcome: Outcome,
        cooldown: Option<Duration>,
        at: Timestamp,
    ) -> Result<(), SchedulerError>;

    /// Counts a block on the domain's breaker.
    async fn breaker_block(
        &self,
        domain: &str,
        rules: &BreakerRules,
        at: Timestamp,
    ) -> Result<BreakerChange, SchedulerError>;

    /// Tells the domain's breaker that its trial succeeded.
    async fn breaker_success(
        &self,
        domain: &str,
        at: Timestamp,
    ) -> Result<BreakerChange, SchedulerError>;

    /// Gives back the trial of the domain's half-open breaker that a
    /// request took at `began`, as [`Self::dispatched`] counted it, and
    /// left without a verdict (F101): the next request is the trial at
    /// once. Another request's trial stays (F440).
    async fn breaker_release(
        &self,
        domain: &str,
        began: Timestamp,
        at: Timestamp,
    ) -> Result<(), SchedulerError>;

    /// Stores a request as it was accepted; one of a job only while the job is
    /// held under `lease`: fails with [`kage_store::StoreError::LeaseLost`],
    /// and writes nothing, when it is not (F497).
    async fn save_request(
        &self,
        request: &RequestRecord,
        lease: Option<Lease>,
    ) -> Result<(), SchedulerError>;

    /// Stores a request that belongs to a page a site has answered already:
    /// a page a flow captured. What is written of an answer waits longer for
    /// a locked table than what comes before one (F365). One of a job only
    /// while the job is held under `lease`, as [`Self::save_request`].
    async fn save_answered(
        &self,
        request: &RequestRecord,
        lease: Option<Lease>,
    ) -> Result<(), SchedulerError>;

    /// Since when the flow of a request may have acted, when it may have
    /// (F388): written by whoever let it, before it did. Of a `POST`, when it
    /// was last about to be sent ([`Self::mark_sent`]).
    async fn acted_at(&self, request: RequestId) -> Result<Option<Timestamp>, SchedulerError>;

    /// Writes down that a `POST` is about to be sent, at `at`, before any of
    /// it is (F628), while its mark is still `known`: fails with
    /// [`kage_store::StoreError::SentElsewhere`], and writes nothing, when
    /// another worker has sent or ended it meanwhile.
    async fn mark_sent(
        &self,
        request: RequestId,
        known: Option<Timestamp>,
        at: Timestamp,
    ) -> Result<(), SchedulerError>;

    /// Stores a finished attempt.
    async fn save_attempt(&self, attempt: &Attempt) -> Result<(), SchedulerError>;

    /// Stores the result of a request and marks the request finished, in one
    /// write.
    async fn finish(&self, record: &FetchRecord) -> Result<(), SchedulerError>;

    /// As [`Backend::finish`], only while the request's job is held under
    /// `lease`: fails with [`kage_store::StoreError::LeaseLost`], and
    /// writes nothing, when it is not.
    async fn finish_under(&self, record: &FetchRecord, lease: Lease) -> Result<(), SchedulerError>;

    /// The persona that asks a site for what no reader asks for, when the
    /// site has one that lives.
    async fn scout(&self, site: &str) -> Result<Option<PersonaId>, SchedulerError>;

    /// The proxy of a persona when it can carry traffic now: a site's
    /// plain exit under `egress.plain: pool` is its scout's when the pool
    /// has no plain exit of its own (spec §25). `None` when the persona is
    /// gone or its proxy is not usable, leaves by another proxy's address, or
    /// is held by a suspected outage of the pool (F193).
    async fn plain_exit(&self, persona: PersonaId) -> Result<Option<ProxyId>, SchedulerError>;

    /// The plain exit recorded for a site, and whether it can carry
    /// traffic now (not while a suspected outage of the pool holds it,
    /// F193): `None` when none is recorded or its proxy is retired, which
    /// means "choose again" (ADR 0013, spec §25).
    async fn site_exit(&self, site: &str) -> Result<Option<(ProxyId, bool)>, SchedulerError>;

    /// The pool's own plain exits, whatever state they are in, oldest first:
    /// the live proxies of declared entries without a country, which never
    /// read any site as a person. Beside each, whether it may be drawn as a
    /// site's exit now, by its state and its address; whether it can carry
    /// traffic under a suspected outage too is [`Self::site_exit`]'s.
    async fn plain_exits(&self) -> Result<Vec<(ProxyId, bool)>, SchedulerError>;

    /// Whether the site is known to have met `proxy` as a plain exit at the
    /// address it leaves by now; not after a vendor moved it (F74).
    async fn met_exit(&self, site: &str, proxy: ProxyId) -> Result<bool, SchedulerError>;

    /// Records the plain exit of a site, its own from then on, with the
    /// address it leaves by now. Nothing is
    /// recorded for a proxy that stopped being one of the pool's plain
    /// exits meanwhile: the site has none then, and chooses again.
    async fn set_site_exit(
        &self,
        site: &str,
        proxy: ProxyId,
        at: Timestamp,
    ) -> Result<(), SchedulerError>;

    /// Takes a site's plain exit back, when it still is `proxy`.
    async fn clear_site_exit(&self, site: &str, proxy: ProxyId) -> Result<(), SchedulerError>;

    /// The proxies whose address a persona ever read the site from: none of
    /// them becomes its plain exit, so that no address a person came from
    /// turns into a program's (F74, the other order). With `only`, whether
    /// that proxy is one of them.
    async fn read_by_persona(
        &self,
        site: &str,
        only: Option<ProxyId>,
    ) -> Result<Vec<ProxyId>, SchedulerError>;

    /// The personas that may read nothing of a site, for each of `sites`:
    /// the site saw their address as a plain exit before the proxy was
    /// given a country (F74). For good, and known before the persona is.
    async fn former_exits(
        &self,
        sites: &[String],
    ) -> Result<Vec<(String, PersonaId)>, SchedulerError>;

    /// Makes a persona the scout of a site.
    async fn set_scout(
        &self,
        site: &str,
        persona: PersonaId,
        at: Timestamp,
    ) -> Result<(), SchedulerError>;

    /// Takes a persona off as the scout of a site, when it still is: a
    /// redirect led it to one of the site's pages (F53).
    async fn clear_scout(&self, site: &str, persona: PersonaId) -> Result<(), SchedulerError>;

    /// The personas that asked a host of a site for a page after `since`
    /// and are not its scout.
    async fn readers(&self, site: &str, since: Timestamp)
    -> Result<Vec<PersonaId>, SchedulerError>;

    /// The personas of the sessions opened for a host of a site that are
    /// open at `now`: none of them may become its scout while anybody else
    /// can ask (spec §14). Those the fewest keys hold first, the key with
    /// the most such sessions not counted.
    async fn session_personas(
        &self,
        site: &str,
        now: Timestamp,
    ) -> Result<Vec<HeldPersona>, SchedulerError>;

    /// The entry of the response cache under a key that has not expired
    /// by `now`, with its result.
    async fn cached(
        &self,
        cache_key: &str,
        now: Timestamp,
    ) -> Result<Option<CacheHit>, SchedulerError>;

    /// Puts a result into the response cache, in place of what its key
    /// held.
    async fn cache(&self, entry: &ResponseCacheEntry) -> Result<(), SchedulerError>;
}

/// The address a persona's requests are seen from, when it is known.
fn exit_address(proxy: &Proxy) -> Option<IpAddr> {
    proxy
        .last_health
        .as_ref()
        .and_then(|health| health.exit_ip)
        .or_else(|| proxy.host.parse().ok())
}

/// Whether a persona would be ready but for its proxy: ready, or warmed up
/// and cooling only because its proxy is in backoff or being replaced.
fn waits_for_its_proxy(persona: &Persona) -> bool {
    persona.is_ready()
        || (persona.state == PersonaState::Cooling
            && persona.cooling_reason == Some(CoolingReason::ProxyBackoff)
            && persona.warmed_at.is_some())
}

/// A persona as the planner needs it, from its row and its proxy's.
/// `outage` says that the pool's outage guard holds (spec §7.3): then a
/// proxy whose latest probe failed carries nothing until a probe of it
/// passes, as one in backoff, and its persona is not ready, so that work
/// waits the outage out with `no_persona` instead of failing on dead
/// proxies (F169, F107). `engines` names the browsers that run, which
/// decide who has level 1 (ADR 0024).
pub fn view_of(
    persona: &Persona,
    proxy: Option<&Proxy>,
    outage: bool,
    engines: &EnginesConfig,
) -> PersonaView {
    let level_one = at_level_one(persona, engines);
    let usable = proxy
        .is_some_and(|proxy| proxy.state.is_usable() && !machine::held_by_outage(proxy, outage));
    let asn = proxy.and_then(|proxy| {
        proxy
            .observed_geo()
            .and_then(|geo| geo.asn.as_deref())
            .or(proxy.asn.as_deref())
    });
    PersonaView {
        id: persona.id,
        seed: persona.seed,
        engine: persona.engine,
        country: persona.country,
        timezone: persona.timezone.clone(),
        ready: persona.is_ready() && usable,
        // A persona that waits only for its proxy's backoff to end is
        // looked at again then, not every minute (F156): one that is
        // ready but for its proxy, and one the persona manager cools for
        // that backoff alone (`cooling`, `proxy_backoff`), which is how
        // such a persona is stored (QA round three, flows-02).
        ready_at: proxy
            .filter(|_| waits_for_its_proxy(persona) && !usable)
            .filter(|proxy| proxy.state == ProxyState::Backoff)
            .and_then(|proxy| proxy.backoff_until),
        http: level_one.is_on(),
        level_one: !matches!(level_one, LevelOne::Off { for_good: true, .. }),
        network: Network::of(proxy.and_then(exit_address), asn),
    }
}

/// The backend over Postgres and the proxy pool.
#[derive(Debug, Clone)]
pub struct StoreBackend {
    store: Store,
    pool: Arc<Pool>,
    /// The browsers that run: who has level 1 goes by them (ADR 0024).
    engines: EnginesConfig,
    /// The kinds of persona that are made (`Config::persona_mix`).
    mix: Vec<MixEntry>,
    /// Whose personas are scheduled ([`EgressMode::serves`]). Under `direct`
    /// a leak of the pool stops nothing.
    mode: EgressMode,
}

impl StoreBackend {
    /// The day of a persona at `at`, in its own zone: its daily cap turns at
    /// its midnight.
    async fn day_of(
        &self,
        persona: PersonaId,
        at: Timestamp,
    ) -> Result<civil::Date, SchedulerError> {
        let zone = self
            .store
            .personas()
            .get(persona)
            .await?
            .map_or_else(|| "UTC".to_owned(), |persona| persona.timezone);
        Ok(place::local_day(at, &zone))
    }

    /// A proxy of the pool, and whether the outage guard of spec §7.3
    /// holds over the pool now (never under `direct`): a level 0 exit
    /// whose latest probe failed then waits, as a persona does (F193).
    async fn with_outage(&self, id: ProxyId) -> Result<(Option<Proxy>, bool), SchedulerError> {
        let live = self.pool.live().await?;
        let outage = self.mode == EgressMode::Proxies && kage_proxy::outage_suspected(&live);
        let found = match live.into_iter().find(|proxy| proxy.id == id) {
            Some(proxy) => Some(proxy),
            // Not live: retired, whatever it was.
            None => self.pool.get(id).await?,
        };
        Ok((found, outage))
    }

    /// A backend over the store and the pool, for the configured engines.
    pub const fn new(store: Store, pool: Arc<Pool>, engines: EnginesConfig) -> Self {
        Self {
            store,
            pool,
            engines,
            mix: Vec::new(),
            mode: EgressMode::Proxies,
        }
    }

    /// The same, with the kinds of persona this installation makes: work that
    /// only a persona still to be made could take then waits for it (F659).
    #[must_use]
    pub fn with_mix(mut self, mix: Vec<MixEntry>) -> Self {
        self.mix = mix;
        self
    }

    /// The personas that live proxies have still to get: those of the mode in
    /// force that carry one and have none. Not one that is being replaced,
    /// which gets none any more.
    fn coming<'a>(
        &self,
        proxies: impl Iterator<Item = &'a Proxy>,
        stored: &[Persona],
    ) -> Vec<Coming> {
        let covered: HashSet<ProxyId> = stored.iter().map(|persona| persona.proxy_id).collect();
        proxies
            .filter(|proxy| {
                self.mode.serves(proxy)
                    && proxy.carries_persona()
                    && proxy.state != ProxyState::Replacing
                    && !covered.contains(&proxy.id)
            })
            .flat_map(|proxy| {
                self.mix.iter().map(move |entry| Coming {
                    engine: entry.engine,
                    country: proxy.effective_country(),
                    level_one: self
                        .engines
                        .browser_major(entry.engine)
                        .is_some_and(|major| profile_for(entry.engine, major, entry.os).is_some()),
                    not_before: proxy
                        .backoff_until
                        .filter(|_| proxy.state == ProxyState::Backoff),
                })
            })
            .collect()
    }

    /// The same, for a host from which nothing leaves through the pool
    /// (`egress.mode: direct`, spec §25): only the personas of the host's
    /// own rows are scheduled, and the pool's leak flag stops nothing.
    #[must_use]
    pub const fn direct(mut self) -> Self {
        self.mode = EgressMode::Direct;
        self
    }
}

#[async_trait]
impl Backend for StoreBackend {
    async fn personas(&self) -> Result<Vec<PersonaView>, SchedulerError> {
        Ok(self.roster().await?.personas)
    }

    async fn roster(&self) -> Result<Roster, SchedulerError> {
        let live = self.pool.live().await?;
        // The pool's own proxies under `proxies`; the host's rows, which are
        // never probed, are left out of the guard's count by it.
        let outage = self.mode == EgressMode::Proxies && kage_proxy::outage_suspected(&live);
        let proxies: HashMap<_, _> = live.into_iter().map(|proxy| (proxy.id, proxy)).collect();
        let stored = self.store.personas().list_live().await?;
        let coming = self.coming(proxies.values(), &stored);
        // Never both: the host's personas under `direct`, the pool's under
        // `proxies` (spec §25).
        let personas = stored
            .iter()
            .filter(|persona| {
                proxies
                    .get(&persona.proxy_id)
                    .is_none_or(|proxy| self.mode.serves(proxy))
            })
            .map(|persona| {
                view_of(
                    persona,
                    proxies.get(&persona.proxy_id),
                    outage,
                    &self.engines,
                )
            })
            .collect();
        Ok(Roster { personas, coming })
    }

    async fn persona(&self, id: PersonaId) -> Result<Option<Persona>, SchedulerError> {
        Ok(self.store.personas().get(id).await?)
    }

    async fn facts(&self, domain: &str) -> Result<DomainFacts, SchedulerError> {
        let states = self
            .store
            .persona_domain_state()
            .list_for_domain(domain)
            .await?
            .into_iter()
            .map(|state| (state.persona_id, state))
            .collect();
        let breaker = self.store.domain_breakers().get(domain).await?;
        Ok(DomainFacts { states, breaker })
    }

    async fn egress_unsafe(&self) -> Result<bool, SchedulerError> {
        if self.mode == EgressMode::Direct {
            return Ok(false);
        }
        Ok(self.pool.egress_unsafe().await?)
    }

    async fn plain_exit(&self, persona: PersonaId) -> Result<Option<ProxyId>, SchedulerError> {
        let Some(persona) = self
            .store
            .personas()
            .get(persona)
            .await?
            .filter(Persona::is_live)
        else {
            return Ok(None);
        };
        let (proxy, outage) = self.with_outage(persona.proxy_id).await?;
        // As the forwarder judges it ([`PoolRoutes`]).
        Ok(proxy
            .filter(|proxy| {
                proxy.state.is_usable()
                    && !proxy.exit_shared()
                    && !machine::held_by_outage(proxy, outage)
            })
            .map(|proxy| proxy.id))
    }

    async fn undispatched(
        &self,
        persona: PersonaId,
        domain: &str,
        at: Timestamp,
        before: Option<Timestamp>,
    ) -> Result<(), SchedulerError> {
        let Some(known) = self.store.personas().get(persona).await? else {
            // Its counts went with it.
            return Ok(());
        };
        let day = place::local_day(at, &known.timezone);
        self.store
            .persona_domain_state()
            .modify(persona, domain, |state| {
                state.take_back_request(at, day, before);
            })
            .await?;
        Ok(())
    }

    async fn led(
        &self,
        persona: PersonaId,
        domain: &str,
        (attempt, at): (AttemptId, Timestamp),
    ) -> Result<(), SchedulerError> {
        let day = self.day_of(persona, at).await?;
        self.store
            .persona_domain_state()
            .settle(persona, domain, |state| state.record_led(attempt, at, day))
            .await?;
        Ok(())
    }

    async fn dispatched(
        &self,
        persona: PersonaId,
        domain: &str,
        trial: Option<BreakerRules>,
        at: Timestamp,
    ) -> Result<Dispatched, SchedulerError> {
        let today = self.day_of(persona, at).await?;
        let states = self.store.persona_domain_state();
        let count = |state: &mut PersonaDomainState| {
            let before = state.last_request_at;
            state.record_request(at, today);
            before
        };
        let (before, admission) = match trial {
            None => (states.modify(persona, domain, count).await?, None),
            // The page and the trial are one write: a request whose trial
            // could not be asked for does not leave, and is no page (F460).
            Some(rules) => {
                let take = |breaker: &mut DomainBreaker| breaker.take_trial(at, &rules);
                let (before, admission) = states
                    .modify_with_breaker(persona, domain, at, count, take)
                    .await?;
                (before, Some(admission))
            }
        };
        Ok(Dispatched { before, admission })
    }

    async fn record_outcome(
        &self,
        persona: PersonaId,
        domain: &str,
        outcome: Outcome,
        cooldown: Option<Duration>,
        at: Timestamp,
    ) -> Result<(), SchedulerError> {
        let cooldown = cooldown.and_then(|cooldown| jiff::SignedDuration::try_from(cooldown).ok());
        self.store
            .persona_domain_state()
            .settle(persona, domain, |state| {
                state.record_outcome(outcome, at, cooldown);
            })
            .await?;
        Ok(())
    }

    async fn breaker_block(
        &self,
        domain: &str,
        rules: &BreakerRules,
        at: Timestamp,
    ) -> Result<BreakerChange, SchedulerError> {
        Ok(self
            .store
            .domain_breakers()
            .settle(domain, at, |breaker| breaker.record_block(at, rules))
            .await?)
    }

    async fn breaker_success(
        &self,
        domain: &str,
        at: Timestamp,
    ) -> Result<BreakerChange, SchedulerError> {
        // A domain that never counted a block has no breaker to tell.
        Ok(self
            .store
            .domain_breakers()
            .settle_known(domain, |breaker| breaker.record_success(at))
            .await?
            .unwrap_or(BreakerChange::Unchanged))
    }

    async fn breaker_release(
        &self,
        domain: &str,
        began: Timestamp,
        at: Timestamp,
    ) -> Result<(), SchedulerError> {
        self.store
            .domain_breakers()
            .settle_known(domain, |breaker| breaker.release_trial(began, at))
            .await?;
        Ok(())
    }

    async fn save_request(
        &self,
        request: &RequestRecord,
        lease: Option<Lease>,
    ) -> Result<(), SchedulerError> {
        let requests = self.store.requests();
        match lease {
            Some(lease) => requests.insert_under(request, lease).await?,
            None => requests.insert(request).await?,
        }
        Ok(())
    }

    async fn save_answered(
        &self,
        request: &RequestRecord,
        lease: Option<Lease>,
    ) -> Result<(), SchedulerError> {
        Ok(self
            .store
            .requests()
            .insert_answered(request, lease)
            .await?)
    }

    async fn acted_at(&self, request: RequestId) -> Result<Option<Timestamp>, SchedulerError> {
        Ok(self.store.requests().acted_at(request).await?)
    }

    async fn mark_sent(
        &self,
        request: RequestId,
        known: Option<Timestamp>,
        at: Timestamp,
    ) -> Result<(), SchedulerError> {
        Ok(self.store.requests().mark_sent(request, known, at).await?)
    }

    async fn save_attempt(&self, attempt: &Attempt) -> Result<(), SchedulerError> {
        match self.store.attempts().insert(attempt).await {
            // Another worker of the job wrote an attempt of this number
            // first: a claim that took the job over while the other's
            // attempt was under way. Each worker numbers the attempts it
            // makes on from what it read when it began, so the record keeps
            // the first writer's, and this one's visit is logged, not
            // stored: written under another number, it would take the
            // number the other writes next (review of #113). The conflict
            // is reported, so that the job's worker ends the item from the
            // request's record, or waits, instead of going on beside the
            // other worker.
            Err(error) if error.is_attempt_number_taken() => {
                tracing::info!(
                    request = %attempt.request_id,
                    n = attempt.n,
                    persona = ?attempt.persona_id,
                    outcome = attempt.outcome.as_str(),
                    "an attempt whose number another worker of the job wrote first is not stored"
                );
                Err(error.into())
            }
            written => Ok(written?),
        }
    }

    async fn finish(&self, record: &FetchRecord) -> Result<(), SchedulerError> {
        Ok(self.store.results().insert(record).await?)
    }

    async fn finish_under(&self, record: &FetchRecord, lease: Lease) -> Result<(), SchedulerError> {
        Ok(self.store.results().insert_under(record, lease).await?)
    }

    async fn scout(&self, site: &str) -> Result<Option<PersonaId>, SchedulerError> {
        Ok(self.store.site_scouts().get(site).await?)
    }

    async fn site_exit(&self, site: &str) -> Result<Option<(ProxyId, bool)>, SchedulerError> {
        let Some(id) = self.store.site_exits().get(site).await? else {
            return Ok(None);
        };
        // One that leaves by another proxy's address carries nothing, nor
        // one a suspected outage holds (F193): the site waits for it.
        let (proxy, outage) = self.with_outage(id).await?;
        let usable = proxy.is_some_and(|proxy| {
            proxy.state.is_usable()
                && !proxy.exit_shared()
                && !machine::held_by_outage(&proxy, outage)
        });
        Ok(Some((id, usable)))
    }

    async fn plain_exits(&self) -> Result<Vec<(ProxyId, bool)>, SchedulerError> {
        Ok(self
            .pool
            .live()
            .await?
            .into_iter()
            .filter(Proxy::undeclared)
            .map(|proxy| (proxy.id, proxy.is_plain_exit() && proxy.state.is_usable()))
            .collect())
    }

    async fn set_site_exit(
        &self,
        site: &str,
        proxy: ProxyId,
        at: Timestamp,
    ) -> Result<(), SchedulerError> {
        Ok(self.store.site_exits().set(site, proxy, at).await?)
    }

    async fn met_exit(&self, site: &str, proxy: ProxyId) -> Result<bool, SchedulerError> {
        Ok(self.store.site_exits().met(site, proxy).await?)
    }

    async fn clear_site_exit(&self, site: &str, proxy: ProxyId) -> Result<(), SchedulerError> {
        Ok(self.store.site_exits().clear(site, proxy).await?)
    }

    async fn read_by_persona(
        &self,
        site: &str,
        only: Option<ProxyId>,
    ) -> Result<Vec<ProxyId>, SchedulerError> {
        Ok(self.store.site_exits().read_by_persona(site, only).await?)
    }

    async fn former_exits(
        &self,
        sites: &[String],
    ) -> Result<Vec<(String, PersonaId)>, SchedulerError> {
        Ok(self.store.site_exits().former(sites).await?)
    }

    async fn set_scout(
        &self,
        site: &str,
        persona: PersonaId,
        at: Timestamp,
    ) -> Result<(), SchedulerError> {
        Ok(self.store.site_scouts().set(site, persona, at).await?)
    }

    async fn clear_scout(&self, site: &str, persona: PersonaId) -> Result<(), SchedulerError> {
        Ok(self.store.site_scouts().clear(site, persona).await?)
    }

    async fn readers(
        &self,
        site: &str,
        since: Timestamp,
    ) -> Result<Vec<PersonaId>, SchedulerError> {
        Ok(self.store.site_scouts().readers(site, since).await?)
    }

    async fn session_personas(
        &self,
        site: &str,
        now: Timestamp,
    ) -> Result<Vec<HeldPersona>, SchedulerError> {
        Ok(self.store.sessions().personas_for_site(site, now).await?)
    }

    async fn cached(
        &self,
        cache_key: &str,
        now: Timestamp,
    ) -> Result<Option<CacheHit>, SchedulerError> {
        let Some(entry) = self.store.response_cache().get(cache_key, now).await? else {
            return Ok(None);
        };
        let Some(record) = self.store.results().get(entry.result_id).await? else {
            return Ok(None);
        };
        let filled_by = self
            .store
            .requests()
            .get(record.request_id)
            .await?
            .and_then(|request| request.api_key_id);
        Ok(Some(CacheHit {
            entry,
            record,
            filled_by,
        }))
    }

    async fn cache(&self, entry: &ResponseCacheEntry) -> Result<(), SchedulerError> {
        Ok(self.store.response_cache().put(entry).await?)
    }
}

/// A route as it was last looked up, and when.
type KnownRoute = (Instant, Result<Upstream, RouteRefusal>);

/// The forwarder's routes over the store and the pool: a persona's own
/// proxy, when the persona is active, or cools until a self-test passes, or an
/// operator let it go while a page of it was under way, and the proxy can
/// carry traffic (the host's connection for a host persona); and a plain
/// client's exit, as the configuration's `egress.plain` allows it.
#[derive(Debug)]
pub struct PoolRoutes {
    store: Store,
    pool: Arc<Pool>,
    plain_exit: Exit,
    /// Whose personas are routed ([`EgressMode::serves`]).
    mode: EgressMode,
    known: Mutex<HashMap<PersonaId, KnownRoute>>,
}

impl PoolRoutes {
    /// Routes over the store and the pool, with plain clients leaving
    /// through the pool (`egress.plain: pool`, the default).
    pub fn new(store: Store, pool: Arc<Pool>) -> Self {
        Self {
            store,
            pool,
            plain_exit: Exit::Pool,
            mode: EgressMode::Proxies,
            known: Mutex::new(HashMap::new()),
        }
    }

    /// The same routes for a host that leaves from its own connection
    /// (`egress.mode: direct`): a persona of the pool is refused, as a host
    /// persona is under `proxies`. Never both (spec §25).
    #[must_use]
    pub const fn direct(mut self) -> Self {
        self.mode = EgressMode::Direct;
        self
    }

    /// The same routes with plain clients leaving through `exit`: the one
    /// `egress.plain` names. A plain credential of the other exit is
    /// refused.
    #[must_use]
    pub const fn with_plain_exit(mut self, exit: Exit) -> Self {
        self.plain_exit = exit;
        self
    }

    /// A proxy of the pool as the forwarder connects to it: the host's own
    /// connection for a host row, else the proxy with its credentials.
    fn upstream_of(&self, proxy: &Proxy, id: &dyn fmt::Display) -> Result<Upstream, RouteRefusal> {
        if proxy.provider == ProxyProviderKind::Host {
            return Ok(Upstream::Direct);
        }
        self.pool
            .endpoint(proxy)
            .map(Upstream::Proxy)
            .map_err(|error| {
                tracing::warn!(%id, %error, "the forwarder cannot open a proxy's credentials");
                RouteRefusal::Unavailable
            })
    }

    async fn look_up(&self, id: PersonaId) -> Result<Upstream, RouteRefusal> {
        let unavailable = |error: &PoolError| {
            tracing::warn!(persona = %id, %error, "the forwarder cannot look up a persona's proxy");
            not_found_out(error)
        };
        let persona = self
            .store
            .personas()
            .get(id)
            .await
            .map_err(|error| unavailable(&error.into()))?
            .ok_or(RouteRefusal::UnknownPersona)?;
        // A retired persona sends nothing, nor one that cools for its proxy;
        // one that is still warming up does: its warm-up visits. One that
        // cools until a self-test passes sends that test (F682), and starts
        // no page (`PersonaManager::may_read`). One an operator let go ends
        // the page it reads (F674): nothing new starts for it
        // (`PersonaManager::still_lives`), and the persona after it waits
        // for its browser.
        let let_go = let_go_by_an_operator(&persona);
        if persona.state != PersonaState::Active && !let_go && !waits_for_a_selftest(&persona) {
            return Err(RouteRefusal::PersonaNotActive);
        }
        let proxy = self
            .pool
            .get(persona.proxy_id)
            .await
            .map_err(|error| unavailable(&error))?
            .filter(|proxy| proxy.state.is_usable() && self.mode.serves(proxy))
            .ok_or(RouteRefusal::ProxyNotUsable)?;
        // The address is another persona's too since it went.
        if let_go && proxy.exit_shared() {
            return Err(RouteRefusal::PersonaNotActive);
        }
        self.upstream_of(&proxy, &id)
    }
}

/// Why a route could not be found out.
fn not_found_out(error: &PoolError) -> RouteRefusal {
    match error {
        PoolError::Store(store) if store.is_connection() => RouteRefusal::StoreUnavailable,
        _ => RouteRefusal::Unavailable,
    }
}

/// Whether only a passing self-test ends the persona's cooling. The test goes
/// out as the persona, through its proxy.
fn waits_for_a_selftest(persona: &Persona) -> bool {
    persona.state == PersonaState::Cooling
        && persona
            .cooling_reason
            .is_some_and(CoolingReason::needs_selftest)
}

/// Whether a persona is gone because an operator retired or replaced it: its
/// proxy is as good as before. Every other reason lies with the proxy or its
/// address.
fn let_go_by_an_operator(persona: &Persona) -> bool {
    persona.state == PersonaState::Retired
        && matches!(
            persona.retire_reason.as_deref(),
            Some(REASON_OPERATOR | REASON_REGENERATED)
        )
}

#[async_trait]
impl Routes for PoolRoutes {
    async fn plain(&self, route: PlainRoute) -> Result<Upstream, RouteRefusal> {
        if route.exit() != self.plain_exit {
            return Err(RouteRefusal::NotConfigured);
        }
        let PlainRoute::Pool(id) = route else {
            return Ok(Upstream::Direct);
        };
        let live = self.pool.live().await.map_err(|error| {
            tracing::warn!(proxy = %id, %error, "the forwarder cannot look up a plain exit");
            not_found_out(&error)
        })?;
        // Under a suspected outage of the pool an exit whose latest probe
        // failed carries nothing, as a persona's proxy does (F193).
        let outage = self.mode == EgressMode::Proxies && kage_proxy::outage_suspected(&live);
        let proxy = live
            .into_iter()
            .find(|proxy| proxy.id == id)
            // One that leaves by another proxy's address carries nothing.
            .filter(|proxy| {
                proxy.state.is_usable()
                    && proxy.provider != ProxyProviderKind::Host
                    && !proxy.exit_shared()
                    && !machine::held_by_outage(proxy, outage)
            })
            .ok_or(RouteRefusal::ProxyNotUsable)?;
        self.upstream_of(&proxy, &id)
    }

    async fn upstream(&self, persona: PersonaId) -> Result<Upstream, RouteRefusal> {
        let cached = self
            .known
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&persona)
            .filter(|(at, _)| at.elapsed() < ROUTE_TTL)
            .map(|(_, answer)| answer.clone());
        if let Some(answer) = cached {
            return answer;
        }
        let answer = self.look_up(persona).await;
        let mut known = self.known.lock().unwrap_or_else(PoisonError::into_inner);
        // What could not be found out is asked again at once.
        if !matches!(
            answer,
            Err(RouteRefusal::StoreUnavailable | RouteRefusal::Unavailable)
        ) {
            known.insert(persona, (Instant::now(), answer.clone()));
        }
        known.retain(|_, (at, _)| at.elapsed() < ROUTE_TTL);
        drop(known);
        answer
    }
}
