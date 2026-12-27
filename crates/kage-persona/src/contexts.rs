//! The one owner of every persona's browser context (follow-up F27).
//!
//! A persona has one context in its engine's sidecar, and three things
//! want it: real work, warm-up visits and self-tests. They all take it
//! here, as a [`Lease`]: while a lease is held nobody else touches the
//! persona's context, and nobody closes it under its holder.
//!
//! Kage owns closing (spec §10.6). A context stays open when its lease is
//! given back, so that a persona's next page finds its session cookies and
//! its connections; it is closed
//!
//! - by its holder, when the persona has no reason to keep its browser
//!   open (after a block, after a warm-up visit or a self-test);
//! - when its persona is retired ([`Contexts::let_go`]): at once, or as
//!   soon as the page it is reading is over;
//! - when it was not used for the idle limit ([`Contexts::close_idle`]), or
//!   at once when its persona begins to cool until a self-test passes
//!   ([`Contexts::close_unused`]);
//! - when another persona needs the engine's slot and none is free: the
//!   least recently used context that is not held goes, one whose persona
//!   is not in the middle of a visit before one whose persona is;
//! - all that nobody holds, at the hard stop and as a command ends
//!   ([`Contexts::close_all`]);
//! - all at once, one that still reads a page too, when the server stops
//!   ([`Contexts::end_all`]).
//!
//! The sidecar's own idle limit is the backstop, not the rule: a context it
//! closed by itself is simply opened again by the next lease.
//!
//! # The gate above it
//!
//! Who may take a persona *now* is decided one level up: the scheduler
//! knows what is in flight, what waits and whether anything may be fetched
//! at all. The manager's own work asks it through [`BrowserGate`] before
//! it takes a lease; in a process without a scheduler (a CLI command) there
//! is no gate and the lease is all there is.

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::Duration;

use async_trait::async_trait;
use jiff::Timestamp;
use kage_browser::contract::{
    ConsentOptions, ExportStateRequest, OpenContextRequest, OpenContextResponse,
};
use kage_browser::{BrowserError, Navigation, SidecarClient};
use kage_core::domain::{Engine, Persona, ProxyEndpoint};
use kage_core::ids::{PersonaId, ProxyId};
use kage_core::outcome::Outcome;
use kage_proxy::Clock;
use tokio::runtime::Handle;
use tokio::sync::{Notify, OwnedMutexGuard};
use tokio::task::JoinSet;
use tokio::time::Instant;
use tracing::Instrument;
use uuid::Uuid;

use crate::PersonaError;
use crate::sidecar::{Sidecars, open_request};

/// Who is given a persona's proxy: the two reach the forwarder from
/// different places.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Via {
    /// The persona's browser, in a sidecar container.
    Browser,
    /// The persona's http client, in this process.
    Http,
}

/// Where a persona's traffic leaves the process: the proxy its browser and
/// its http client are given. With the forwarder that is the forwarder,
/// under a credential that names the persona; without one it is the
/// provider's proxy itself.
pub trait Egress: Send + Sync + fmt::Debug {
    /// The endpoint to hand out for `persona`, whose own proxy is
    /// `upstream`.
    fn endpoint(&self, persona: &Persona, upstream: &ProxyEndpoint, via: Via) -> ProxyEndpoint;

    /// This process owns `persona`'s browser context now: it opened it, or
    /// took it up and found it running no operation. Before that the
    /// browser's traffic may be another process's (a server killed while
    /// its browser read a page), and a forwarder relays none of it (QA
    /// round four's lock-05, F241). An egress without a forwarder has
    /// nothing to hold back and does nothing here.
    fn own_browser(&self, persona: PersonaId);

    /// `persona` is gone, and its browser was closed or given up: whatever
    /// that browser still sends is nobody's, and a forwarder relays it no
    /// more. Its address may be the next persona's from here on (F674).
    fn disown_browser(&self, persona: PersonaId);

    /// Whether this process owns `persona`'s browser context
    /// ([`Self::own_browser`]). An egress without a forwarder holds nothing
    /// back and answers `true`; one that answers `true` for a persona it
    /// was never told to own relays another process's browser.
    fn owns_browser(&self, persona: PersonaId) -> bool;
}

/// The origin a probe of a context asks the cookies of: one no page can be
/// on, so that the probe reads nothing of any site.
pub const PROBE_ORIGIN: &str = "https://context-probe.invalid";

/// How long one probe of a context ([`probe_context`]) may take at most:
/// a sidecar whose event loop a busy browser starves answers no sooner
/// than the sidecar client's own timeout (330 s by default), and an
/// unreachable one only after its connection retries.
pub const PROBE_TIMEOUT: Duration = Duration::from_secs(5);

/// How often the browser of a retired persona is asked to close again while
/// its sidecar calls it busy: an attempt that was cut off leaves its page
/// running there.
const CLOSE_AGAIN: Duration = Duration::from_secs(1);

/// What a persona's context runs, as a probe of it found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ContextRuns {
    /// No operation: the sidecar answered the probe, or no longer knows
    /// the context. A context it forgot may still be closing, its browser
    /// not yet gone: the sidecar forgets a context before its close ends
    /// (a close that stalls included), so whatever that browser still
    /// sends is relayed as the persona's until it is gone (review of
    /// #114).
    Nothing,
    /// An operation: the sidecar refused the probe `context_busy`.
    Operation,
    /// The sidecar did not say: it failed, did not answer within the
    /// probe's bound, or could not be reached. Nothing is known of the
    /// context; the reason says why, and names no secret.
    Unknown(String),
}

/// Asks the sidecar what `context` runs: `state/export` of
/// [`PROBE_ORIGIN`] without storage, which reads the browser's cookie list
/// and touches no page. A second operation on a context is refused
/// `context_busy` before it does anything (spec §10.1). The probe counts
/// as a use of the context (it defers the sidecar's idle sweep), and a
/// cookie read that fails other than as an engine error makes the sidecar
/// close the context.
///
/// The probe takes at most `within`, and never more than
/// [`PROBE_TIMEOUT`]; one that takes longer is `Unknown`. Dropping it is
/// harmless: it reads cookies, and an overlap with the caller's next
/// operation is refused `context_busy`, which the caller waits for.
pub async fn probe_context(
    sidecar: &SidecarClient,
    context: Uuid,
    within: Duration,
) -> ContextRuns {
    let probe = ExportStateRequest {
        include_storage: Some(false),
        origin: PROBE_ORIGIN.to_owned(),
    };
    let bound = within.min(PROBE_TIMEOUT);
    match tokio::time::timeout(bound, sidecar.export_state(context, &probe)).await {
        Ok(Ok(_)) => ContextRuns::Nothing,
        Ok(Err(error)) if error.is_context_gone() => ContextRuns::Nothing,
        Ok(Err(error)) if error.is_context_busy() => ContextRuns::Operation,
        Ok(Err(error)) => ContextRuns::Unknown(error.to_string()),
        Err(_) => ContextRuns::Unknown(format!("no answer within {} ms", bound.as_millis())),
    }
}

/// Straight to the provider's proxy: for a process without a forwarder.
#[derive(Debug, Clone, Copy, Default)]
pub struct DirectEgress;

impl Egress for DirectEgress {
    fn endpoint(&self, _persona: &Persona, upstream: &ProxyEndpoint, _via: Via) -> ProxyEndpoint {
        upstream.clone()
    }

    /// Nothing to hold back: the browser goes to the provider's proxy.
    fn own_browser(&self, _persona: PersonaId) {}

    fn disown_browser(&self, _persona: PersonaId) {}

    /// Always: the browser goes to the provider's proxy.
    fn owns_browser(&self, _persona: PersonaId) -> bool {
        true
    }
}

/// What the manager wants a persona's browser for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Purpose<'a> {
    /// A warm-up visit to a site.
    Warmup {
        /// The host that is visited.
        domain: &'a str,
    },
    /// A self-test.
    Selftest {
        /// Whether an operator asked for it; a scheduled one waits where
        /// an operator's goes ahead (the hard stop).
        operator: bool,
    },
}

/// Why the manager's own work cannot have a persona's browser now. It
/// waits and asks again; nothing here is an error.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Held {
    /// The persona is making an attempt, or the one before it on its proxy
    /// still is.
    PersonaBusy,
    /// The persona is cooling: it reads no page until that ends.
    Cooling,
    /// No browser session is free, or the last one is wanted by real work.
    NoSession,
    /// Nothing may be fetched: a leak is on record, or the bandwidth
    /// budget is used up.
    Stopped(&'static str),
    /// The site's circuit breaker is open.
    DomainPaused {
        /// When to ask again, when that is known.
        until: Option<Timestamp>,
    },
}

impl fmt::Display for Held {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::PersonaBusy => f.write_str("the persona is making an attempt"),
            Self::Cooling => f.write_str("the persona is cooling"),
            Self::NoSession => f.write_str("no browser session is free"),
            Self::Stopped(reason) => write!(f, "nothing may be fetched ({reason})"),
            Self::DomainPaused { until: Some(until) } => {
                write!(f, "the site is paused until {until}")
            }
            Self::DomainPaused { until: None } => f.write_str("the site is paused"),
        }
    }
}

/// A persona and a browser session, held for the manager's own work.
/// Dropping it gives both back.
pub trait Permit: Send + fmt::Debug {}

/// What a warm-up visit found, after everything that follows from it was
/// applied to the persona's state on the site.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Judged {
    /// The outcome.
    pub outcome: Outcome,
    /// The status the site answered with, when it answered.
    pub status: Option<u16>,
}

/// The scheduler, as the manager's own browser work sees it.
#[async_trait]
pub trait BrowserGate: Send + Sync + fmt::Debug {
    /// Asks for a persona and a browser session. Never waits: what cannot
    /// be had now is [`Held`].
    async fn reserve(
        &self,
        persona: &Persona,
        purpose: Purpose<'_>,
    ) -> Result<Box<dyn Permit>, Held>;

    /// Judges what a warm-up visit found with the block signatures in
    /// force, and applies what follows as for any attempt: the outcome on
    /// the persona's state, a cooldown from the site's policy scaled by
    /// the signature's confidence, a count on the site's breaker.
    ///
    /// # Errors
    ///
    /// Fails when the store fails.
    async fn judge(
        &self,
        persona: &Persona,
        domain: &str,
        navigation: Result<&Navigation, &BrowserError>,
    ) -> Result<Judged, PersonaError>;

    /// What a warm-up visit asks of the persona about a consent dialog: the
    /// recognisers in force and the answers the policies name, site by site
    /// (F89, F313; owner, 2026-12-21: warm-up visits answer as human visits
    /// do). `None`: look for none.
    fn consent(&self) -> Option<ConsentOptions> {
        None
    }

    /// Counts what came of the consent dialog of a warm-up visit that
    /// asked `asked`, as for a human visit of a request.
    fn note_consent(
        &self,
        _persona: &Persona,
        _asked: Option<&ConsentOptions>,
        _navigation: Result<&Navigation, &BrowserError>,
    ) {
    }
}

#[derive(Debug)]
struct Open {
    context: Uuid,
    engine: Engine,
    last_used: Timestamp,
    /// Whether the persona is in the middle of a visit.
    visiting: bool,
    held: bool,
}

#[derive(Debug, Default)]
struct State {
    open: HashMap<PersonaId, Open>,
    /// The personas whose browser is being opened: the sidecar counts it
    /// from the moment it is asked, long before it answers (F525).
    starting: HashMap<PersonaId, Engine>,
    locks: HashMap<PersonaId, Arc<tokio::sync::Mutex<()>>>,
    /// The persona that used each proxy last, with when it was made.
    tenants: HashMap<ProxyId, (PersonaId, Timestamp)>,
    /// The personas that are gone for good: their browsers are closed as
    /// they are free, and none is opened again (F649).
    retired: HashSet<PersonaId>,
    /// How many requests of the http path each persona has under way
    /// ([`Contexts::sends`]).
    sending: HashMap<PersonaId, usize>,
    /// Whether the server stops: no context is opened any more
    /// ([`Contexts::end_all`]).
    ending: bool,
}

impl State {
    /// The context of a persona when it is open and nobody holds it. It is
    /// held from then on, for whoever closes it.
    fn take_free(&mut self, persona: PersonaId) -> Option<(Engine, Uuid)> {
        let open = self.open.get_mut(&persona).filter(|open| !open.held)?;
        open.held = true;
        Some((open.engine, open.context))
    }

    /// Whether a persona's browser is open or being opened, or the http path
    /// asks something as it: a site may see it at its address now.
    fn at_its_address(&self, persona: PersonaId) -> bool {
        self.open.contains_key(&persona)
            || self.starting.contains_key(&persona)
            || self.sending.contains_key(&persona)
    }

    /// How many places of an engine are taken: by the open contexts and by
    /// those that are being opened.
    fn taken(&self, engine: Engine) -> usize {
        let open = self.open.values().filter(|open| open.engine == engine);
        let starting = self
            .starting
            .iter()
            .filter(|(persona, of)| **of == engine && !self.open.contains_key(persona));
        open.count() + starting.count()
    }
}

/// Runs `work` to its end in a task of its own: a caller that is cut off
/// where it waits, as a cancelled job's attempt is, takes nothing of it
/// along. A panic of `work` is the caller's.
///
/// The sidecar opens and closes a browser whether or not anybody still
/// waits for its answer, and Kage has to know how it ended (F524).
pub async fn to_its_end<T: Send + 'static>(work: impl Future<Output = T> + Send + 'static) -> T {
    match tokio::spawn(work.in_current_span()).await {
        Ok(done) => done,
        Err(error) => match error.try_into_panic() {
            Ok(panic) => std::panic::resume_unwind(panic),
            // Never aborted: the runtime is shutting down, and drops the
            // caller where it waits.
            Err(_) => std::future::pending().await,
        },
    }
}

/// A persona's place on its engine while its browser is being opened.
/// Dropping it gives the place back; by then the context is booked as open,
/// or there is none.
#[derive(Debug)]
struct Place {
    contexts: Arc<Contexts>,
    persona: PersonaId,
}

impl Drop for Place {
    fn drop(&mut self) {
        self.contexts.state().starting.remove(&self.persona);
        self.contexts.freed.notify_waiters();
    }
}

/// A request of the http path that is under way as a persona
/// ([`Contexts::sends`]). Dropping it says that it is over.
#[derive(Debug)]
pub struct Sending {
    contexts: Arc<Contexts>,
    persona: PersonaId,
}

impl Drop for Sending {
    fn drop(&mut self) {
        let mut state = self.contexts.state();
        if let Some(count) = state.sending.get_mut(&self.persona) {
            *count = count.saturating_sub(1);
            if *count == 0 {
                state.sending.remove(&self.persona);
            }
        }
        drop(state);
        self.contexts.freed.notify_waiters();
    }
}

/// See the module documentation.
#[derive(Debug)]
pub struct Contexts {
    sidecars: Sidecars,
    /// Contexts one engine's sidecar holds at once.
    capacity: usize,
    /// How long a busy sidecar is asked to close the browser of a persona
    /// that is gone. One that is busy still is forgotten: its address goes
    /// on, and the browser is left to the sidecar's idle limit.
    close_within: Duration,
    clock: Arc<dyn Clock>,
    /// Who is told of the browsers of personas that are gone.
    egress: OnceLock<Arc<dyn Egress>>,
    state: Mutex<State>,
    /// Signalled whenever a lease is given back or a context is closed.
    freed: Notify,
}

/// A persona's open context, held by one piece of work.
///
/// Give it back with [`Lease::keep`] or [`Lease::close`]. A lease that is
/// only dropped keeps the context open, as an attempt that was cancelled
/// would leave a window open.
#[derive(Debug)]
pub struct Lease {
    contexts: Arc<Contexts>,
    persona: PersonaId,
    engine: Engine,
    context: Uuid,
    reused: bool,
    owned: bool,
    returned: bool,
    _alone: OwnedMutexGuard<()>,
}

impl Lease {
    /// The context in the sidecar.
    pub const fn context(&self) -> Uuid {
        self.context
    }

    /// The engine whose sidecar holds it.
    pub const fn engine(&self) -> Engine {
        self.engine
    }

    /// Whether the context was open already: the persona's session is the
    /// one it had.
    pub const fn reused(&self) -> bool {
        self.reused
    }

    /// Whether this process owns the context: it opened it, or took it up
    /// running no operation ([`Egress::own_browser`], F241). A context
    /// another process left running an operation is not owned until that
    /// operation ends; its browser's traffic is not relayed meanwhile.
    pub const fn owned(&self) -> bool {
        self.owned
    }

    pub(crate) const fn set_owned(&mut self, owned: bool) {
        self.owned = owned;
    }

    /// Gives the context back and leaves it open. `visiting` says whether
    /// the persona is in the middle of a visit: such a context is the last
    /// to be closed for another persona's sake. The context of a persona that
    /// was retired meanwhile is closed.
    pub fn keep(mut self, visiting: bool) {
        self.returned = true;
        self.contexts.give_back(self.persona, visiting);
    }

    /// Closes the context: the browser exits and its profile is flushed.
    /// A context that cannot be closed is logged and forgotten; the
    /// sidecar's own idle limit takes it. A caller that is cut off
    /// meanwhile leaves it closing, and nobody has the persona until then.
    pub async fn close(mut self) {
        to_its_end(async move {
            self.returned = true;
            self.contexts
                .shut(self.persona, self.engine, self.context)
                .await;
        })
        .await;
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        if !self.returned {
            self.contexts.give_back(self.persona, false);
        }
    }
}

impl Contexts {
    /// The contexts of the two sidecars, at most `capacity` open per
    /// engine. `call` is how long a call of a sidecar may take: whatever a
    /// context runs is over by then.
    pub fn new(sidecars: Sidecars, capacity: u32, call: Duration, clock: Arc<dyn Clock>) -> Self {
        Self {
            sidecars,
            capacity: usize::try_from(capacity.max(1)).unwrap_or(usize::MAX),
            close_within: call,
            clock,
            egress: OnceLock::new(),
            state: Mutex::new(State::default()),
            freed: Notify::new(),
        }
    }

    /// Tells `egress` when the browser of a persona that is gone was closed
    /// or given up ([`Egress::disown_browser`]). The first one stays.
    pub(crate) fn tell(&self, egress: Arc<dyn Egress>) {
        let _ = self.egress.set(egress);
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The personas whose context is open, as far as Kage knows.
    pub fn open(&self) -> Vec<PersonaId> {
        let mut open: Vec<PersonaId> = self.state().open.keys().copied().collect();
        open.sort_unstable();
        open
    }

    /// How many contexts of an engine are open.
    pub fn open_on(&self, engine: Engine) -> usize {
        self.state()
            .open
            .values()
            .filter(|open| open.engine == engine)
            .count()
    }

    fn give_back(self: &Arc<Self>, persona: PersonaId, visiting: bool) {
        let now = self.clock.now();
        let gone = {
            let mut state = self.state();
            if let Some(open) = state.open.get_mut(&persona) {
                open.held = false;
                open.visiting = visiting;
                open.last_used = now;
            }
            let retired = state.retired.contains(&persona);
            retired.then(|| state.take_free(persona)).flatten()
        };
        self.freed.notify_waiters();
        // Without a runtime the process is ending.
        if let (Some((engine, context)), Ok(runtime)) = (gone, Handle::try_current()) {
            let contexts = Arc::clone(self);
            let closing = async move { contexts.shut(persona, engine, context).await };
            runtime.spawn(closing.in_current_span());
        }
    }

    /// Closes a context. That of a persona that is gone may still run what a
    /// cut attempt left there: it is closed later then, and nobody waits.
    async fn shut(self: &Arc<Self>, persona: PersonaId, engine: Engine, context: Uuid) {
        let tried = self.sidecars.of(engine).close_context(context).await;
        let busy = tried.as_ref().is_err_and(BrowserError::is_context_busy);
        if busy && self.state().retired.contains(&persona) {
            let contexts = Arc::clone(self);
            let closing = async move { contexts.shut_later(persona, engine, context).await };
            tokio::spawn(closing.in_current_span());
        } else {
            self.forget(persona, context, tried.err());
        }
    }

    /// Asks a busy sidecar to close the context of a persona that is gone
    /// until it does. Forgotten while its page runs on, the browser would
    /// stay beside its successor's.
    async fn shut_later(&self, persona: PersonaId, engine: Engine, context: Uuid) {
        let until = Instant::now() + self.close_within;
        let failed = loop {
            tokio::time::sleep(CLOSE_AGAIN).await;
            match self.sidecars.of(engine).close_context(context).await {
                Ok(_) => break None,
                Err(error) if error.is_context_busy() && Instant::now() < until => {}
                Err(error) => break Some(error),
            }
        };
        self.forget(persona, context, failed);
    }

    fn forget(&self, persona: PersonaId, context: Uuid, failed: Option<BrowserError>) {
        if let Some(error) = failed {
            tracing::warn!(%persona, %context, %error, "a context could not be closed");
        }
        let mut state = self.state();
        if state
            .open
            .get(&persona)
            .is_some_and(|open| open.context == context)
        {
            state.open.remove(&persona);
        }
        // Before anybody hears that the address is free.
        self.disown_unless_open(&state, persona);
        drop(state);
        self.freed.notify_waiters();
    }

    /// Tells the egress that the browser of a persona that is gone is
    /// nobody's any more, once Kage has none open of it. One that was
    /// forgotten while its persona lived may run on in its sidecar: it was
    /// busy as it was to be closed (F674).
    fn disown_unless_open(&self, state: &State, persona: PersonaId) {
        let open = state.open.contains_key(&persona) || state.starting.contains_key(&persona);
        if let Some(egress) = self.egress.get()
            && state.retired.contains(&persona)
            && !open
        {
            egress.disown_browser(persona);
        }
    }

    /// The context to close for `engine` to have room: the least recently
    /// used one nobody holds or is about to, one whose persona is not
    /// visiting first.
    fn victim(state: &State, engine: Engine) -> Option<(PersonaId, Uuid)> {
        state
            .open
            .iter()
            .filter(|(persona, open)| {
                open.engine == engine && !open.held && !state.starting.contains_key(persona)
            })
            .min_by_key(|(persona, open)| (open.visiting, open.last_used, **persona))
            .map(|(persona, open)| (*persona, open.context))
    }

    /// Takes the persona's context for one piece of work, opening it when
    /// it is not open, through `endpoint`. Waits while another lease holds
    /// the persona, and while every context of the engine is held or being
    /// opened.
    ///
    /// A caller that is cut off while the browser starts leaves it
    /// starting: it is open then as one whose lease was dropped, and the
    /// persona's next lease waits for it.
    ///
    /// # Errors
    ///
    /// A sidecar error when the context cannot be opened:
    /// `context_conflict` when it is open with other parameters than these
    /// (another process opened it), `context_limit` when the sidecar is
    /// full of contexts Kage does not know. [`PersonaError::Retired`] for a
    /// persona that is gone, [`PersonaError::Held`] with [`Held::Stopped`]
    /// once the server stops ([`Self::end_all`]).
    pub async fn acquire(
        self: &Arc<Self>,
        persona: &Persona,
        endpoint: &ProxyEndpoint,
    ) -> Result<Lease, PersonaError> {
        let request = open_request(persona, endpoint)?;
        let lock = Arc::clone(self.state().locks.entry(persona.id).or_default());
        let alone = lock.lock_owned().await;

        let place = loop {
            // Wait for room before asking the sidecar, which would refuse.
            // The place is taken as it is found: of two that ask at once,
            // the second makes room of its own.
            let freed = self.freed.notified();
            let evict = {
                let mut state = self.state();
                if state.ending {
                    return Err(PersonaError::Held {
                        persona: persona.id,
                        held: Held::Stopped("shutting_down"),
                    });
                }
                if state.retired.contains(&persona.id) {
                    return Err(PersonaError::Retired(persona.id));
                }
                let known = state.open.contains_key(&persona.id);
                if known || state.taken(persona.engine) < self.capacity {
                    state.starting.insert(persona.id, persona.engine);
                    None
                } else {
                    Some(Self::victim(&state, persona.engine))
                }
            };
            match evict {
                None => {
                    break Place {
                        contexts: Arc::clone(self),
                        persona: persona.id,
                    };
                }
                Some(Some((other, context))) => {
                    tracing::debug!(persona = %other, %context, "closing a context to make room");
                    self.shut(other, persona.engine, context).await;
                }
                // Every context of the engine is held or being opened: wait
                // for one.
                Some(None) => freed.await,
            }
        };

        let contexts = Arc::clone(self);
        let (persona, engine) = (persona.id, persona.engine);
        to_its_end(async move {
            let opened = contexts.open_and_book(persona, engine, &request).await;
            drop(place);
            let opened = opened?;
            Ok(Lease {
                contexts,
                persona,
                engine,
                context: opened.context_id,
                reused: opened.reused,
                owned: false,
                returned: false,
                _alone: alone,
            })
        })
        .await
    }

    /// Opens a persona's context and books it as held.
    ///
    /// Opening is idempotent: an open context with these parameters is
    /// returned as it is, one the sidecar closed by itself is opened again.
    async fn open_and_book(
        self: &Arc<Self>,
        persona: PersonaId,
        engine: Engine,
        request: &OpenContextRequest,
    ) -> Result<OpenContextResponse, PersonaError> {
        let sidecar = self.sidecars.of(engine);
        let opened = match sidecar.open_context(request).await {
            Ok(opened) => opened,
            Err(error) => {
                // What Kage believed about this persona's context is void.
                let stale = self.state().open.remove(&persona);
                let Some(stale) = stale.filter(|_| error.is_context_conflict()) else {
                    return Err(error.into());
                };
                // Open with the parameters of an earlier lease (the
                // persona's place or proxy changed since): close that one
                // and open with these.
                self.shut(persona, engine, stale.context).await;
                sidecar.open_context(request).await?
            }
        };
        let now = self.clock.now();
        self.state().open.insert(
            persona,
            Open {
                context: opened.context_id,
                engine,
                last_used: now,
                visiting: false,
                held: true,
            },
        );
        Ok(opened)
    }

    /// Takes the persona's context as it is open, without asking the
    /// sidecar: for waiting until what a cut attempt left running on it is
    /// over (QA round three, flows-01). While the lease is held the context
    /// is nobody's victim and no idle or retired persona's close takes it:
    /// the sidecar would refuse to close it, busy, and Kage would forget a
    /// context that still fills the sidecar. `None` when Kage knows no
    /// open context of the persona, or closes it because the persona is
    /// gone. Waits while another lease holds it.
    pub async fn hold(self: &Arc<Self>, persona: PersonaId) -> Option<Lease> {
        let lock = Arc::clone(self.state().locks.entry(persona).or_default());
        let alone = lock.lock_owned().await;
        let (context, engine) = {
            let mut state = self.state();
            if state.retired.contains(&persona) {
                return None;
            }
            let open = state.open.get_mut(&persona)?;
            open.held = true;
            (open.context, open.engine)
        };
        Some(Lease {
            contexts: Arc::clone(self),
            persona,
            engine,
            context,
            reused: true,
            // Not asked here: the egress knows whether this process owns
            // it ([`Egress::owns_browser`]).
            owned: false,
            returned: false,
            _alone: alone,
        })
    }

    /// Lets a persona go that was retired: none of its work gets a browser
    /// any more, and the one that is open is closed, now or, when somebody
    /// holds it, as soon as it is given back (F649).
    pub async fn let_go(self: &Arc<Self>, persona: PersonaId) {
        let free = {
            let mut state = self.state();
            state.retired.insert(persona);
            self.disown_unless_open(&state, persona);
            state.take_free(persona)
        };
        if let Some((engine, context)) = free {
            let contexts = Arc::clone(self);
            to_its_end(async move { contexts.shut(persona, engine, context).await }).await;
        }
    }

    /// Says that the http path is about to ask something as `persona`, until
    /// the answer is dropped: the persona after it on its proxy waits for that
    /// as it does for a browser ([`Self::come_after`], F674).
    ///
    /// # Errors
    ///
    /// [`PersonaError::Retired`] for a persona that is gone.
    pub fn sends(self: &Arc<Self>, persona: PersonaId) -> Result<Sending, PersonaError> {
        let mut state = self.state();
        if state.retired.contains(&persona) {
            return Err(PersonaError::Retired(persona));
        }
        *state.sending.entry(persona).or_default() += 1;
        Ok(Sending {
            contexts: Arc::clone(self),
            persona,
        })
    }

    /// Waits until the browser of the persona that had `persona`'s proxy
    /// before is closed and what the http path asks as it is over, `within`
    /// at most, and has the browser closed as soon as it is free: no site
    /// sees two visitors at one address at once. A proxy has one persona at a
    /// time, so the earlier one is gone, whoever retired it (`kage persona
    /// retire` does so in a process of its own; F649).
    ///
    /// # Errors
    ///
    /// [`PersonaError::Retired`] when `persona` is the earlier one;
    /// [`PersonaError::Held`] with [`Held::PersonaBusy`] when it is not done
    /// after `within`.
    pub async fn come_after(
        self: &Arc<Self>,
        persona: &Persona,
        within: Duration,
    ) -> Result<(), PersonaError> {
        match tokio::time::timeout(within, self.one_before_gone(persona)).await {
            Ok(gone) => gone,
            Err(_) => Err(PersonaError::Held {
                persona: persona.id,
                held: Held::PersonaBusy,
            }),
        }
    }

    async fn one_before_gone(self: &Arc<Self>, persona: &Persona) -> Result<(), PersonaError> {
        let me = (persona.created_at, persona.id);
        loop {
            let freed = self.freed.notified();
            let before = {
                let mut state = self.state();
                if state.retired.contains(&persona.id) {
                    return Err(PersonaError::Retired(persona.id));
                }
                let tenant = state.tenants.get(&persona.proxy_id).copied();
                let other = tenant.filter(|(id, _)| *id != persona.id);
                if other.is_some_and(|(id, made)| (made, id) > me) {
                    return Err(PersonaError::Retired(persona.id));
                }
                // From here on it opens none, so none is missed below.
                if let Some((other, _)) = other {
                    state.retired.insert(other);
                    self.disown_unless_open(&state, other);
                }
                let there = other
                    .map(|(id, _)| id)
                    .filter(|id| state.at_its_address(*id));
                if there.is_none() {
                    let tenant = (persona.id, persona.created_at);
                    state.tenants.insert(persona.proxy_id, tenant);
                }
                there
            };
            let Some(before) = before else {
                return Ok(());
            };
            tracing::debug!(persona = %persona.id, %before, "waiting for what the persona before still does");
            self.let_go(before).await;
            freed.await;
        }
    }

    /// Closes the persona's context, unless somebody holds it, is about to,
    /// or used it since `before`. Returns whether it was closed.
    async fn shut_unused(self: &Arc<Self>, persona: PersonaId, before: Timestamp) -> bool {
        // Whoever has the persona's lock has its context, or is just taking
        // it. Kept until the context is closed, so that nobody takes it
        // meanwhile (F623).
        let lock = Arc::clone(self.state().locks.entry(persona).or_default());
        let Ok(alone) = lock.try_lock_owned() else {
            return false;
        };
        let unused = {
            let mut state = self.state();
            let open = state.open.get(&persona);
            open.is_some_and(|open| open.last_used <= before)
                .then(|| state.take_free(persona))
                .flatten()
        };
        let Some((engine, context)) = unused else {
            return false;
        };
        let contexts = Arc::clone(self);
        to_its_end(async move {
            contexts.shut(persona, engine, context).await;
            drop(alone);
        })
        .await;
        true
    }

    /// Closes the persona's context, unless somebody holds it or is about to.
    /// Returns whether it was closed.
    pub async fn close_unused(self: &Arc<Self>, persona: PersonaId) -> bool {
        self.shut_unused(persona, Timestamp::MAX).await
    }

    /// Closes every context nobody holds that was not used since `before`,
    /// one after the other: one that is taken before its turn stays open.
    /// Returns how many were closed.
    pub async fn close_idle(self: &Arc<Self>, before: Timestamp) -> usize {
        let idle: Vec<PersonaId> = self
            .state()
            .open
            .iter()
            .filter(|(_, open)| !open.held && open.last_used <= before)
            .map(|(persona, _)| *persona)
            .collect();
        let mut closed = 0;
        for persona in idle {
            closed += usize::from(self.shut_unused(persona, before).await);
        }
        closed
    }

    /// Closes every context nobody holds: at the hard stop and as a command
    /// ends. Returns how many.
    pub async fn close_all(self: &Arc<Self>) -> usize {
        self.close_idle(Timestamp::MAX).await
    }

    /// Closes every context, all at once, for a server that stops: a page
    /// that was cut runs on in its browser, for minutes under `human`, and
    /// ends with it. No context is opened from here on: whoever asks for one,
    /// or waits for room, is refused, and whoever waits for a persona that
    /// is held is refused once it is given back, which this does not wait
    /// for. A browser that is still starting is waited for. All of it takes
    /// `within` at most, however a sidecar answers. Returns how many were
    /// closed by then.
    ///
    /// Not for a server that lost its lock: another one may read in these
    /// browsers by now.
    pub async fn end_all(self: &Arc<Self>, within: Duration) -> usize {
        let until = Instant::now() + within;
        self.state().ending = true;
        self.freed.notify_waiters();
        let mut closed = 0;
        while Instant::now() < until {
            let freed = self.freed.notified();
            let (open, starting) = {
                let state = self.state();
                let open: Vec<_> = state
                    .open
                    .iter()
                    .map(|(persona, open)| (*persona, open.engine, open.context))
                    .collect();
                (open, state.starting.len())
            };
            if open.is_empty() {
                if starting == 0 {
                    return closed;
                }
                let _ = tokio::time::timeout_at(until, freed).await;
                continue;
            }
            let mut ending = JoinSet::new();
            for (persona, engine, context) in open {
                let contexts = Arc::clone(self);
                ending.spawn(
                    async move {
                        let ended = contexts.sidecars.of(engine).end_context(context).await;
                        contexts.forget(persona, context, ended.err());
                    }
                    .in_current_span(),
                );
            }
            while let Ok(Some(ended)) = tokio::time::timeout_at(until, ending.join_next()).await {
                closed += usize::from(ended.is_ok());
            }
        }
        tracing::warn!(
            within_s = within.as_secs(),
            "not every browser had closed in time: what is left is the sidecar's"
        );
        closed
    }
}
