//! A [`Backend`] that keeps everything in memory.
//!
//! It is what the scheduler's own tests run on: under a paused clock a
//! real database would let time run ahead of its answers, and a day of
//! scheduling would take a day. It applies the same rules as the store
//! (the domain types' own), so what a test sees here is what Postgres
//! would hold.

use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use async_trait::async_trait;
use jiff::Timestamp;
use kage_core::config::EnginesConfig;
use kage_core::domain::{
    Attempt, DomainBreaker, FetchRecord, Persona, PersonaDomainState, RequestRecord,
};
use kage_core::ids::{ApiKeyId, AttemptId, PersonaId, ProxyId, RequestId};
use kage_core::outcome::Outcome;
use kage_core::persona::place;
use kage_core::schedule::breaker::{Admission, BreakerChange, BreakerRules};
use kage_core::schedule::planner::{Coming, DomainFacts, PersonaView};
use kage_core::schedule::selection::Network;
use kage_persona::identity::{LevelOne, at_level_one};
use kage_store::StoreError;
use kage_store::repo::{HeldPersona, Lease, ResponseCacheEntry};
use tokio::sync::Notify;

use crate::SchedulerError;
use crate::backend::{Backend, CacheHit, Dispatched, Roster};

#[derive(Debug, Default)]
struct State {
    personas: BTreeMap<PersonaId, (Persona, bool, Network)>,
    /// Those that are still to be made.
    coming: Vec<Coming>,
    facts: HashMap<String, DomainFacts>,
    egress_unsafe: bool,
    requests: Vec<RequestRecord>,
    attempts: Vec<Attempt>,
    records: Vec<FetchRecord>,
    scouts: HashMap<String, PersonaId>,
    /// The scouts that lost their role: see
    /// [`MemoryBackend::scouts_taken_off`].
    taken_off: Vec<(String, PersonaId, bool)>,
    /// The pool's own plain exits, and whether each can carry traffic.
    plain_exits: Vec<(ProxyId, bool)>,
    site_exits: HashMap<String, ProxyId>,
    /// While set, a request is counted only once this says so.
    counting: Option<Arc<Notify>>,
    /// While set, a site's facts are read only once this says so.
    looking: Option<Arc<Notify>>,
    /// While set, a request is taken back only once this says so.
    giving_back: Option<Arc<Notify>>,
    /// How many counts of a request fail from now on.
    failing_counts: u32,
    /// How many releases of a breaker's trial fail from now on.
    failing_releases: u32,
    /// How many writes of an attempt fail from now on.
    cut_saves: u32,
    /// What those writes that fail say, if not that nothing answered.
    cut_with: Option<fn() -> StoreError>,
    /// Which of the next bookings of an attempt fail.
    cut_bookings: VecDeque<bool>,
    /// How long each of them takes.
    slow_bookings: Duration,
    /// Whether the answer to the next scout taken off is lost.
    lose_cleared_scout: bool,
    /// While set, an attempt that is not cut is stored only once this says so.
    saving: Option<Arc<Notify>>,
    /// Every exit a site ever had, released or not.
    exits_seen: Vec<(String, ProxyId)>,
    /// The plain exits a vendor moved, each to the address of another proxy.
    moved: HashMap<ProxyId, ProxyId>,
    /// A move that comes with the next choice of an exit.
    moves_when_chosen: Option<(ProxyId, ProxyId)>,
    /// The proxy of every persona there ever was.
    carried: HashMap<PersonaId, ProxyId>,
    cache: HashMap<String, ResponseCacheEntry>,
    /// Sessions opened for a host: the key, the host, the persona and when the
    /// session ends.
    sessions: Vec<(ApiKeyId, String, PersonaId, Timestamp)>,
    /// Leases another claim took: a write under one of them is lost.
    lost: Vec<Lease>,
    /// When each `POST` was last about to be sent.
    sent: HashMap<RequestId, Timestamp>,
}

impl State {
    /// What a write that is to fail says.
    fn cut(&self) -> StoreError {
        self.cut_with
            .map_or(StoreError::Unreachable(Duration::from_secs(30)), |error| {
                error()
            })
    }
}

/// See the module documentation.
#[derive(Debug, Default)]
pub struct MemoryBackend {
    engines: EnginesConfig,
    state: Mutex<State>,
}

impl MemoryBackend {
    /// An empty backend for the configured engines.
    pub fn new(engines: EnginesConfig) -> Self {
        Self {
            engines,
            ..Self::default()
        }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Adds a persona, or replaces it. `usable` says whether its proxy can
    /// carry traffic; `network` where its address sits.
    pub fn put_persona(&self, persona: Persona, usable: bool, network: Network) {
        let mut state = self.state();
        state.carried.insert(persona.id, persona.proxy_id);
        state
            .personas
            .insert(persona.id, (persona, usable, network));
    }

    /// Says which personas are still to be made.
    pub fn set_coming(&self, coming: Vec<Coming>) {
        self.state().coming = coming;
    }

    /// Takes a persona away.
    pub fn remove_persona(&self, id: PersonaId) {
        self.state().personas.remove(&id);
    }

    /// Adds a plain exit of the pool (a proxy that carries no persona), or
    /// says again whether it can carry traffic.
    pub fn put_plain_exit(&self, proxy: ProxyId, usable: bool) {
        let mut state = self.state();
        state.plain_exits.retain(|(known, _)| *known != proxy);
        state.plain_exits.push((proxy, usable));
    }

    /// Holds every request about to be counted ([`Backend::dispatched`],
    /// [`Backend::led`]) until `until` is notified, once for each; `None` holds none.
    pub fn hold_counting(&self, until: Option<Arc<Notify>>) {
        self.state().counting = until;
    }

    /// Holds every look at a site's facts ([`Backend::facts`]) until `until`
    /// is notified, once for each; what is read is of the moment before.
    pub fn hold_looking(&self, until: Option<Arc<Notify>>) {
        self.state().looking = until;
    }

    /// Holds every request about to be taken back
    /// ([`Backend::undispatched`]) until `until` is notified, once for each.
    pub fn hold_giving_back(&self, until: Option<Arc<Notify>>) {
        self.state().giving_back = until;
    }

    /// The next `count` requests are not counted ([`Backend::dispatched`]), as
    /// when the database cannot be reached.
    pub fn fail_counting(&self, count: u32) {
        self.state().failing_counts = count;
    }

    /// The next `count` releases of a breaker's trial fail.
    pub fn fail_releases(&self, count: u32) {
        self.state().failing_releases = count;
    }

    /// Holds every write of an attempt that is not cut
    /// ([`MemoryBackend::cut_saves`]) until `until` is notified, once for each.
    pub fn hold_saving(&self, until: Option<Arc<Notify>>) {
        self.state().saving = until;
    }

    /// Of the next writes of what an attempt says of its persona and its sites
    /// ([`Backend::record_outcome`], [`Backend::breaker_block`],
    /// [`Backend::led`]), those that are `true` fail as when the database
    /// cannot be reached.
    pub fn cut_bookings(&self, next: &[bool]) {
        self.state().cut_bookings = next.iter().copied().collect();
    }

    /// What the writes say that are to fail as when the database cannot be
    /// reached.
    pub fn cut_with(&self, error: fn() -> StoreError) {
        self.state().cut_with = Some(error);
    }

    /// Those of [`Self::cut_bookings`] take this long before they fail, as
    /// behind a locked table.
    pub fn slow_bookings(&self, wait: Duration) {
        self.state().slow_bookings = wait;
    }

    /// The next scout that is taken off a site is, and the answer is lost.
    pub fn lose_cleared_scout(&self) {
        self.state().lose_cleared_scout = true;
    }

    async fn booking(&self) -> Result<(), SchedulerError> {
        let (cut, wait) = {
            let mut state = self.state();
            (state.cut_bookings.pop_front(), state.slow_bookings)
        };
        if cut == Some(true) {
            tokio::time::sleep(wait).await;
            return Err(self.state().cut().into());
        }
        Ok(())
    }

    /// The next `count` writes of an attempt fail as when the database cannot
    /// be reached.
    pub fn cut_saves(&self, count: u32) {
        self.state().cut_saves = count;
    }

    /// A plain exit leaves by the address of proxy `to` from now on, as
    /// when a vendor moves it.
    pub fn move_plain_exit(&self, exit: ProxyId, to: ProxyId) {
        self.state().moved.insert(exit, to);
    }

    /// As [`MemoryBackend::move_plain_exit`], at the moment the exit is next
    /// chosen for a site.
    pub fn move_plain_exit_when_chosen(&self, exit: ProxyId, to: ProxyId) {
        self.state().moves_when_chosen = Some((exit, to));
    }

    /// Takes a plain exit away, as when its entry is given a country: its
    /// sites choose again. A persona added with this proxy carries on with
    /// the address.
    pub fn release_plain_exit(&self, proxy: ProxyId) {
        let mut state = self.state();
        state.plain_exits.retain(|(known, _)| *known != proxy);
        state.site_exits.retain(|_, exit| *exit != proxy);
    }

    /// The plain exit recorded for a site.
    pub fn site_exit_of(&self, site: &str) -> Option<ProxyId> {
        self.state().site_exits.get(site).copied()
    }

    /// Sets or clears the leak flag.
    pub fn set_egress_unsafe(&self, unsafe_now: bool) {
        self.state().egress_unsafe = unsafe_now;
    }

    /// What one persona has done on one domain.
    pub fn domain_state(&self, persona: PersonaId, domain: &str) -> Option<PersonaDomainState> {
        self.state()
            .facts
            .get(domain)
            .and_then(|facts| facts.states.get(&persona))
            .cloned()
    }

    /// Changes what one persona has done on one domain.
    pub fn with_domain_state<T>(
        &self,
        persona: PersonaId,
        domain: &str,
        change: impl FnOnce(&mut PersonaDomainState) -> T,
    ) -> T {
        let mut state = self.state();
        let entry = state
            .facts
            .entry(domain.to_owned())
            .or_default()
            .states
            .entry(persona)
            .or_insert_with(|| PersonaDomainState::new(persona, domain));
        change(entry)
    }

    /// The breaker of a domain, when it ever counted a block.
    pub fn breaker(&self, domain: &str) -> Option<DomainBreaker> {
        self.state()
            .facts
            .get(domain)
            .and_then(|facts| facts.breaker.clone())
    }

    /// Puts a breaker in place.
    pub fn put_breaker(&self, breaker: DomainBreaker) {
        let domain = breaker.domain.clone();
        self.state().facts.entry(domain).or_default().breaker = Some(breaker);
    }

    /// Every request that was stored, in order.
    pub fn requests(&self) -> Vec<RequestRecord> {
        self.state().requests.clone()
    }

    /// Every attempt that was stored, in order.
    pub fn attempts(&self) -> Vec<Attempt> {
        self.state().attempts.clone()
    }

    /// Every result that was stored, in order.
    pub fn records(&self) -> Vec<FetchRecord> {
        self.state().records.clone()
    }

    /// The scout of a site, when it has one.
    pub fn scout_of(&self, site: &str) -> Option<PersonaId> {
        self.state().scouts.get(site).copied()
    }

    /// Every scout that lost its role, in order: the site, the persona, and
    /// whether the persona was written down as a reader of the site by then.
    /// One that was not could be chosen again at once.
    pub fn scouts_taken_off(&self) -> Vec<(String, PersonaId, bool)> {
        self.state().taken_off.clone()
    }

    /// Marks a lease as taken by another claim: a write under it from now
    /// on writes nothing (QA round four F249). Every other lease is held.
    pub fn lose_lease(&self, lease: Lease) {
        self.state().lost.push(lease);
    }

    /// Opens a session of `persona` for `host` that ends at `expires_at`:
    /// one of the one key that opens them all here.
    pub fn put_session(&self, host: &str, persona: PersonaId, expires_at: Timestamp) {
        let key = ApiKeyId::from_uuid(uuid::Uuid::nil());
        self.put_session_of(key, host, persona, expires_at);
    }

    /// The same, of the key `key`.
    pub fn put_session_of(
        &self,
        key: ApiKeyId,
        host: &str,
        persona: PersonaId,
        expires_at: Timestamp,
    ) {
        self.state()
            .sessions
            .push((key, host.to_owned(), persona, expires_at));
    }

    /// The entry of the response cache under a key, expired or not.
    pub fn cache_entry(&self, cache_key: &str) -> Option<ResponseCacheEntry> {
        self.state().cache.get(cache_key).cloned()
    }
}

/// Whether `host`, as a request's domain is stored, belongs to `site`: an
/// IPv6 address is stored in its brackets, and a site is named without them.
fn is_of(host: &str, site: &str) -> bool {
    host.trim_start_matches('[').trim_end_matches(']') == site
        || host
            .strip_suffix(site)
            .is_some_and(|below| below.ends_with('.'))
}

#[async_trait]
impl Backend for MemoryBackend {
    async fn roster(&self) -> Result<Roster, SchedulerError> {
        let coming = self.state().coming.clone();
        let personas = self.personas().await?;
        Ok(Roster { personas, coming })
    }

    async fn personas(&self) -> Result<Vec<PersonaView>, SchedulerError> {
        Ok(self
            .state()
            .personas
            .values()
            .map(|(persona, usable, network)| {
                let level_one = at_level_one(persona, &self.engines);
                PersonaView {
                    id: persona.id,
                    seed: persona.seed,
                    engine: persona.engine,
                    country: persona.country,
                    timezone: persona.timezone.clone(),
                    ready: persona.is_ready() && *usable,
                    ready_at: None,
                    http: level_one.is_on(),
                    level_one: !matches!(level_one, LevelOne::Off { for_good: true, .. }),
                    network: network.clone(),
                }
            })
            .collect())
    }

    async fn persona(&self, id: PersonaId) -> Result<Option<Persona>, SchedulerError> {
        Ok(self
            .state()
            .personas
            .get(&id)
            .map(|(persona, ..)| persona.clone()))
    }

    async fn facts(&self, domain: &str) -> Result<DomainFacts, SchedulerError> {
        let (known, held) = {
            let state = self.state();
            let known = state.facts.get(domain).cloned().unwrap_or_default();
            (known, state.looking.clone())
        };
        if let Some(held) = held {
            held.notified().await;
        }
        Ok(known)
    }

    async fn egress_unsafe(&self) -> Result<bool, SchedulerError> {
        Ok(self.state().egress_unsafe)
    }

    async fn undispatched(
        &self,
        persona: PersonaId,
        domain: &str,
        at: Timestamp,
        before: Option<Timestamp>,
    ) -> Result<(), SchedulerError> {
        let held = self.state().giving_back.clone();
        if let Some(held) = held {
            held.notified().await;
        }
        let mut state = self.state();
        let zone = state.personas.get(&persona).map_or_else(
            || "UTC".to_owned(),
            |(persona, ..)| persona.timezone.clone(),
        );
        let today = place::local_day(at, &zone);
        if let Some(counted) = state
            .facts
            .get_mut(domain)
            .and_then(|facts| facts.states.get_mut(&persona))
        {
            counted.take_back_request(at, today, before);
        }
        Ok(())
    }

    async fn led(
        &self,
        persona: PersonaId,
        domain: &str,
        (attempt, at): (AttemptId, Timestamp),
    ) -> Result<(), SchedulerError> {
        self.booking().await?;
        let held = self.state().counting.clone();
        if let Some(held) = held {
            held.notified().await;
        }
        let mut state = self.state();
        let zone = state.personas.get(&persona).map_or_else(
            || "UTC".to_owned(),
            |(persona, ..)| persona.timezone.clone(),
        );
        let day = place::local_day(at, &zone);
        let facts = state.facts.entry(domain.to_owned()).or_default();
        facts
            .states
            .entry(persona)
            .or_insert_with(|| PersonaDomainState::new(persona, domain))
            .record_led(attempt, at, day);
        Ok(())
    }

    async fn dispatched(
        &self,
        persona: PersonaId,
        domain: &str,
        trial: Option<BreakerRules>,
        at: Timestamp,
    ) -> Result<Dispatched, SchedulerError> {
        let held = self.state().counting.clone();
        if let Some(held) = held {
            held.notified().await;
        }
        let mut state = self.state();
        if state.failing_counts > 0 {
            state.failing_counts -= 1;
            return Err(StoreError::Unreachable(Duration::from_secs(30)).into());
        }
        let zone = state.personas.get(&persona).map_or_else(
            || "UTC".to_owned(),
            |(persona, ..)| persona.timezone.clone(),
        );
        let today = place::local_day(at, &zone);
        let facts = state.facts.entry(domain.to_owned()).or_default();
        let counted = facts
            .states
            .entry(persona)
            .or_insert_with(|| PersonaDomainState::new(persona, domain));
        let before = counted.last_request_at;
        counted.record_request(at, today);
        let breaker = &mut facts.breaker;
        let admission = trial.map(|rules| {
            breaker
                .as_mut()
                .map_or(Admission::Flow, |breaker| breaker.take_trial(at, &rules))
        });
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
        self.booking().await?;
        let cooldown = cooldown.and_then(|cooldown| jiff::SignedDuration::try_from(cooldown).ok());
        self.with_domain_state(persona, domain, |state| {
            state.record_outcome(outcome, at, cooldown);
        });
        Ok(())
    }

    async fn breaker_block(
        &self,
        domain: &str,
        rules: &BreakerRules,
        at: Timestamp,
    ) -> Result<BreakerChange, SchedulerError> {
        self.booking().await?;
        Ok(self
            .state()
            .facts
            .entry(domain.to_owned())
            .or_default()
            .breaker
            .get_or_insert_with(|| DomainBreaker::closed(domain, at))
            .record_block(at, rules))
    }

    async fn breaker_success(
        &self,
        domain: &str,
        at: Timestamp,
    ) -> Result<BreakerChange, SchedulerError> {
        Ok(self
            .state()
            .facts
            .get_mut(domain)
            .and_then(|facts| facts.breaker.as_mut())
            .map_or(BreakerChange::Unchanged, |breaker| {
                breaker.record_success(at)
            }))
    }

    async fn breaker_release(
        &self,
        domain: &str,
        began: Timestamp,
        at: Timestamp,
    ) -> Result<(), SchedulerError> {
        {
            let mut state = self.state();
            if state.failing_releases > 0 {
                state.failing_releases -= 1;
                return Err(SchedulerError::ShuttingDown);
            }
        }
        if let Some(breaker) = self
            .state()
            .facts
            .get_mut(domain)
            .and_then(|facts| facts.breaker.as_mut())
        {
            breaker.release_trial(began, at);
        }
        Ok(())
    }

    async fn save_request(
        &self,
        request: &RequestRecord,
        lease: Option<Lease>,
    ) -> Result<(), SchedulerError> {
        let mut state = self.state();
        if let Some(lease) = lease.filter(|lease| state.lost.contains(lease)) {
            return Err(StoreError::LeaseLost { job: lease.job }.into());
        }
        state.requests.push(request.clone());
        Ok(())
    }

    async fn save_answered(
        &self,
        request: &RequestRecord,
        lease: Option<Lease>,
    ) -> Result<(), SchedulerError> {
        self.save_request(request, lease).await
    }

    /// Of a `POST` only: what lets a flow act writes it into the store itself.
    async fn acted_at(&self, request: RequestId) -> Result<Option<Timestamp>, SchedulerError> {
        Ok(self.state().sent.get(&request).copied())
    }

    async fn mark_sent(
        &self,
        request: RequestId,
        known: Option<Timestamp>,
        at: Timestamp,
    ) -> Result<(), SchedulerError> {
        let mut state = self.state();
        if state.sent.get(&request).copied() != known {
            return Err(StoreError::SentElsewhere { request }.into());
        }
        state.sent.insert(request, at);
        Ok(())
    }

    async fn save_attempt(&self, attempt: &Attempt) -> Result<(), SchedulerError> {
        let held = {
            let mut state = self.state();
            if state.cut_saves > 0 {
                state.cut_saves -= 1;
                return Err(state.cut().into());
            }
            state.saving.clone()
        };
        if let Some(held) = held {
            held.notified().await;
        }
        self.state().attempts.push(attempt.clone());
        Ok(())
    }

    async fn finish(&self, record: &FetchRecord) -> Result<(), SchedulerError> {
        let mut state = self.state();
        if let Some(request) = state
            .requests
            .iter_mut()
            .find(|request| request.id == record.request_id)
        {
            request.outcome = Some(record.outcome);
            request.finished_at = Some(record.created_at);
        }
        state.records.push(record.clone());
        Ok(())
    }

    async fn finish_under(&self, record: &FetchRecord, lease: Lease) -> Result<(), SchedulerError> {
        if self.state().lost.contains(&lease) {
            return Err(StoreError::LeaseLost { job: lease.job }.into());
        }
        self.finish(record).await
    }

    async fn plain_exit(&self, persona: PersonaId) -> Result<Option<ProxyId>, SchedulerError> {
        // A persona's proxy is usable when the persona was put as usable.
        Ok(self
            .state()
            .personas
            .get(&persona)
            .filter(|(persona, usable, _)| *usable && persona.is_live())
            .map(|(persona, _, _)| persona.proxy_id))
    }

    async fn site_exit(&self, site: &str) -> Result<Option<(ProxyId, bool)>, SchedulerError> {
        let state = self.state();
        Ok(state.site_exits.get(site).and_then(|proxy| {
            state
                .plain_exits
                .iter()
                .find(|(known, _)| known == proxy)
                .copied()
        }))
    }

    async fn plain_exits(&self) -> Result<Vec<ProxyId>, SchedulerError> {
        Ok(self
            .state()
            .plain_exits
            .iter()
            .filter(|(_, usable)| *usable)
            .map(|(proxy, _)| *proxy)
            .collect())
    }

    async fn set_site_exit(
        &self,
        site: &str,
        proxy: ProxyId,
        _at: Timestamp,
    ) -> Result<(), SchedulerError> {
        let mut state = self.state();
        state.site_exits.insert(site.to_owned(), proxy);
        let address = state.moved.get(&proxy).copied().unwrap_or(proxy);
        for seen in [proxy, address] {
            let seen = (site.to_owned(), seen);
            if !state.exits_seen.contains(&seen) {
                state.exits_seen.push(seen);
            }
        }
        if let Some((exit, to)) = state.moves_when_chosen.take() {
            state.moved.insert(exit, to);
        }
        Ok(())
    }

    async fn met_exit(&self, site: &str, proxy: ProxyId) -> Result<bool, SchedulerError> {
        let state = self.state();
        let address = state.moved.get(&proxy).copied().unwrap_or(proxy);
        Ok(state
            .exits_seen
            .iter()
            .any(|(seen, exit)| seen == site && *exit == address))
    }

    async fn clear_site_exit(&self, site: &str, proxy: ProxyId) -> Result<(), SchedulerError> {
        let mut state = self.state();
        if state.site_exits.get(site) == Some(&proxy) {
            state.site_exits.remove(site);
        }
        Ok(())
    }

    async fn read_by_persona(
        &self,
        site: &str,
        only: Option<ProxyId>,
    ) -> Result<Vec<ProxyId>, SchedulerError> {
        let state = self.state();
        let carried: Vec<ProxyId> = state
            .facts
            .iter()
            .filter(|(domain, _)| is_of(domain, site))
            .flat_map(|(_, facts)| facts.states.values())
            .filter(|domain| domain.last_request_at.is_some())
            .filter_map(|domain| state.carried.get(&domain.persona_id).copied())
            .collect();
        let moved = state.moved.iter();
        let there = moved.filter(|(_, to)| carried.contains(to));
        Ok(there
            .map(|(exit, _)| *exit)
            .chain(carried.iter().copied())
            .filter(|proxy| only.is_none_or(|only| only == *proxy))
            .collect())
    }

    async fn former_exits(
        &self,
        sites: &[String],
    ) -> Result<Vec<(String, PersonaId)>, SchedulerError> {
        let state = self.state();
        Ok(state
            .exits_seen
            .iter()
            .filter(|(site, _)| sites.contains(site))
            .flat_map(|(site, proxy)| {
                state
                    .personas
                    .values()
                    .filter(move |(persona, _, _)| persona.proxy_id == *proxy)
                    .map(move |(persona, _, _)| (site.clone(), persona.id))
            })
            .collect())
    }

    async fn scout(&self, site: &str) -> Result<Option<PersonaId>, SchedulerError> {
        let state = self.state();
        Ok(state
            .scouts
            .get(site)
            .copied()
            .filter(|scout| state.personas.contains_key(scout)))
    }

    async fn set_scout(
        &self,
        site: &str,
        persona: PersonaId,
        _at: Timestamp,
    ) -> Result<(), SchedulerError> {
        self.state().scouts.insert(site.to_owned(), persona);
        Ok(())
    }

    async fn clear_scout(&self, site: &str, persona: PersonaId) -> Result<(), SchedulerError> {
        let mut state = self.state();
        if state.scouts.get(site) == Some(&persona) {
            state.scouts.remove(site);
            let read = state.facts.iter().any(|(domain, facts)| {
                is_of(domain, site)
                    && facts
                        .states
                        .get(&persona)
                        .is_some_and(|state| state.last_request_at.is_some())
            });
            state.taken_off.push((site.to_owned(), persona, read));
            if std::mem::take(&mut state.lose_cleared_scout) {
                return Err(state.cut().into());
            }
        }
        Ok(())
    }

    async fn readers(
        &self,
        site: &str,
        since: Timestamp,
    ) -> Result<Vec<PersonaId>, SchedulerError> {
        let state = self.state();
        let scout = state.scouts.get(site);
        let mut readers: Vec<PersonaId> = state
            .facts
            .iter()
            .filter(|(domain, _)| is_of(domain, site))
            .flat_map(|(_, facts)| facts.states.values())
            .filter(|domain| {
                domain.last_request_at.is_some_and(|at| at > since)
                    && Some(&domain.persona_id) != scout
            })
            .map(|domain| domain.persona_id)
            .collect();
        readers.sort_unstable();
        readers.dedup();
        Ok(readers)
    }

    async fn session_personas(
        &self,
        site: &str,
        now: Timestamp,
    ) -> Result<Vec<HeldPersona>, SchedulerError> {
        let open: Vec<(ApiKeyId, PersonaId)> = self
            .state()
            .sessions
            .iter()
            .filter(|(_, host, _, ends)| is_of(host, site) && *ends > now)
            .map(|(key, _, persona, _)| (*key, *persona))
            .collect();
        let of_key = |key: &ApiKeyId| open.iter().filter(|(of, _)| of == key).count();
        let most = open.iter().map(|(key, _)| of_key(key)).max();
        let mut others: BTreeMap<PersonaId, BTreeSet<ApiKeyId>> = BTreeMap::new();
        for (key, persona) in &open {
            let keys = others.entry(*persona).or_default();
            if Some(of_key(key)) < most {
                keys.insert(*key);
            }
        }
        let mut personas: Vec<HeldPersona> = others
            .into_iter()
            .map(|(persona, keys)| HeldPersona {
                persona,
                others: u64::try_from(keys.len()).unwrap_or(u64::MAX),
            })
            .collect();
        personas.sort_by_key(|held| (held.others, held.persona));
        Ok(personas)
    }

    async fn cached(
        &self,
        cache_key: &str,
        now: Timestamp,
    ) -> Result<Option<CacheHit>, SchedulerError> {
        let state = self.state();
        let Some(entry) = state
            .cache
            .get(cache_key)
            .filter(|entry| entry.expires_at > now)
        else {
            return Ok(None);
        };
        let Some(record) = state
            .records
            .iter()
            .find(|record| record.id == entry.result_id)
        else {
            return Ok(None);
        };
        let filled_by = state
            .requests
            .iter()
            .find(|request| request.id == record.request_id)
            .and_then(|request| request.api_key_id);
        Ok(Some(CacheHit {
            entry: entry.clone(),
            record: record.clone(),
            filled_by,
        }))
    }

    async fn cache(&self, entry: &ResponseCacheEntry) -> Result<(), SchedulerError> {
        self.state()
            .cache
            .insert(entry.cache_key.clone(), entry.clone());
        Ok(())
    }
}
