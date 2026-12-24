//! The scheduler: the planner with a clock, a store and waiting callers
//! (spec §11).
//!
//! Whoever wants to make an attempt asks for a [`Grant`] with
//! [`Scheduler::acquire`] and waits; it never busy-waits. One loop
//! ([`Scheduler::run`]) plans: when work arrives, when an attempt ends,
//! and at the moment the planner asked to be woken. Each pass shows the
//! planner what is stored about the personas and about the domains that
//! have work waiting, lets it decide, and answers the callers whose work
//! leaves or is refused.
//!
//! Before every dispatch the leak flag of the pool is read: while egress
//! is unsafe every waiting request is refused (spec §7.3), and so it is
//! while the bandwidth budget is used up.

use std::collections::HashMap;
use std::fmt;
use std::future::Future;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use async_trait::async_trait;
use chrono::{DateTime, SecondsFormat, Utc};
use kage_browser::{BrowserError, Navigation};
use kage_core::domain::{Persona, Render};
use kage_core::ids::PersonaId;
use kage_core::schedule::breaker::{Admission, BreakerRules};
use kage_core::schedule::planner::{
    Completion, Decision, Dispatch, GrantId, Held as PlannerHeld, PlainDispatch, Planner,
    PlannerRules, Refusal, Work,
};
use kage_core::schedule::politeness::Courtesy;
use kage_core::schedule::queue::{Priority, Ticket};
use kage_core::seed::Seed;
use kage_persona::{BrowserGate, Held, Judged, Permit, PersonaError, Purpose};
use kage_proxy::Clock;
use tokio::sync::{Notify, oneshot};
use tokio::time::Instant;

use crate::SchedulerError;
use crate::backend::Backend;
use crate::forwarder::{Label, Meter};
use crate::metrics;
use crate::verdicts::Verdicts;

/// How often the personas are read again when nothing else happens.
const REFRESH: Duration = Duration::from_secs(5);

/// How long the loop waits after a pass that failed.
const RETRY_AFTER_FAILURE: Duration = Duration::from_secs(1);

/// Why a request is answered without an attempt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Refused {
    /// Why.
    pub reason: Refusal,
    /// When it would be worth asking again, when that is known.
    pub retry_at: Option<DateTime<Utc>>,
}

enum Answer {
    Go(Grant),
    GoPlain(PlainGrant),
    Refused(Refused),
}

struct Inner {
    planner: Planner,
    waiting: HashMap<Ticket, oneshot::Sender<Answer>>,
    refreshed: Option<Instant>,
    /// What turns that nobody used were counted as: taken back before the
    /// next pass plans.
    unused: Vec<Booked>,
    /// How many turns were given back, or put on that list, so far. What
    /// was read of the store before the latest may still count it.
    returned: u64,
}

/// What an attempt was counted as on one of its sites when it left.
#[derive(Debug)]
struct Booked {
    persona: PersonaId,
    domain: String,
    /// When it was counted.
    at: DateTime<Utc>,
    /// When the persona had last asked the site before that.
    before: Option<DateTime<Utc>>,
    /// Whether it is the trial of the site's half-open breaker.
    trial: bool,
}

/// See the module documentation.
pub struct Scheduler {
    inner: Mutex<Inner>,
    poke: Notify,
    backend: Arc<dyn Backend>,
    clock: Arc<dyn Clock>,
    /// The bandwidth budget is used up and the hard stop is on.
    bandwidth_stop: AtomicBool,
    shutting_down: AtomicBool,
}

impl fmt::Debug for Scheduler {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Scheduler")
            .field("backend", &self.backend)
            .finish_non_exhaustive()
    }
}

/// One attempt that may be made now. Say when it is about to be made with
/// [`Grant::begins`], and report its end with [`Grant::complete`]; a grant
/// that is only dropped (its attempt was cancelled) gives the persona and
/// its slots back and says nothing about the site. One dropped before its
/// attempt began asked nothing of any site: the pages it was counted as and
/// the breakers' trials go back too, before the next pass plans, and a
/// visit it was to begin is none (F283).
pub struct Grant {
    dispatch: Dispatch,
    scheduler: Arc<Scheduler>,
    booked: Vec<Booked>,
    begun: bool,
    reported: bool,
}

impl fmt::Debug for Grant {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Grant")
            .field("dispatch", &self.dispatch)
            .finish_non_exhaustive()
    }
}

impl Grant {
    /// What the planner decided: the persona, the path, the page of the
    /// visit.
    pub const fn dispatch(&self) -> &Dispatch {
        &self.dispatch
    }

    /// The attempt is made from here on: what it was counted as stays
    /// counted, however it ends, unless it is taken back.
    pub const fn begins(&mut self) {
        self.begun = true;
    }

    /// Takes back what the attempt was counted as when it left, for one
    /// that asked nothing of any site: the page of the persona's day on
    /// each of its sites, when it last asked there, and the breakers'
    /// trials. What fails here, or is cut short, goes back before the next
    /// pass plans, once the grant is dropped.
    ///
    /// # Errors
    ///
    /// Fails when the backend fails.
    pub async fn take_back(&mut self) -> Result<(), SchedulerError> {
        self.begun = false;
        // Kept here until it is done, for a caller that goes meanwhile.
        while let Some(booked) = self.booked.last_mut() {
            self.scheduler.unbook(booked).await?;
            self.booked.pop();
        }
        self.scheduler.inner().returned += 1;
        Ok(())
    }

    /// The persona reads no more of `domain`, a later site of the attempt:
    /// its visit there is over.
    pub fn leaves(&self, domain: &str) {
        let persona = self.dispatch.persona;
        self.scheduler.inner().planner.end_visit(persona, domain);
    }

    /// Reports how the attempt ended.
    pub fn complete(self, completion: Completion) {
        self.complete_on(completion, None);
    }

    /// Reports how the attempt ended, when another site than its domain
    /// showed the end (`shown_by`): what the end says about a site's
    /// health is that site's (F162).
    pub fn complete_on(mut self, completion: Completion, shown_by: Option<&str>) {
        self.reported = true;
        self.scheduler
            .complete_on(self.dispatch.grant, completion, shown_by);
    }
}

impl Drop for Grant {
    fn drop(&mut self) {
        if !self.reported {
            if !self.begun {
                let unused = std::mem::take(&mut self.booked);
                {
                    let mut inner = self.scheduler.inner();
                    inner.unused.extend(unused);
                    inner.returned += 1;
                }
                for leg in self.dispatch.legs.iter().filter(|leg| leg.starts_visit) {
                    self.leaves(&leg.domain);
                }
            }
            self.scheduler.complete(
                self.dispatch.grant,
                Completion {
                    courtesy: Courtesy::NotTheSite,
                    // Ends the visit.
                    blocked: !self.begun && self.dispatch.starts_visit,
                    proxy_failed: false,
                },
            );
        }
    }
}

/// A plain client's attempt (level 0) that may be made now: no persona.
/// Report its end with [`PlainGrant::complete`]; a grant that is only
/// dropped gives its slots back and says nothing about the site.
pub struct PlainGrant {
    dispatch: PlainDispatch,
    scheduler: Arc<Scheduler>,
    reported: bool,
}

impl fmt::Debug for PlainGrant {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PlainGrant")
            .field("dispatch", &self.dispatch)
            .finish_non_exhaustive()
    }
}

impl PlainGrant {
    /// What the planner decided: the domain, and how long the work waited.
    pub const fn dispatch(&self) -> &PlainDispatch {
        &self.dispatch
    }

    /// Reports how the attempt ended: only what it says about the site's
    /// health counts (the pause after server errors).
    pub fn complete(mut self, courtesy: Courtesy) {
        self.reported = true;
        self.scheduler.complete(
            self.dispatch.grant,
            Completion {
                courtesy,
                blocked: false,
                proxy_failed: false,
            },
        );
    }
}

impl Drop for PlainGrant {
    fn drop(&mut self) {
        if !self.reported {
            self.scheduler.complete(
                self.dispatch.grant,
                Completion {
                    courtesy: Courtesy::NotTheSite,
                    blocked: false,
                    proxy_failed: false,
                },
            );
        }
    }
}

/// Takes waiting work out of the queue when its caller stops waiting.
struct Waiting<'a> {
    scheduler: &'a Scheduler,
    ticket: Ticket,
    answered: bool,
}

impl Drop for Waiting<'_> {
    fn drop(&mut self) {
        if !self.answered {
            let mut inner = self.scheduler.inner();
            inner.planner.cancel(self.ticket);
            inner.waiting.remove(&self.ticket);
        }
    }
}

impl Scheduler {
    /// A scheduler with nothing waiting. `seed` draws the planner's ties
    /// and pauses.
    pub fn new(
        rules: PlannerRules,
        seed: Seed,
        backend: Arc<dyn Backend>,
        clock: Arc<dyn Clock>,
    ) -> Arc<Self> {
        tracing::info!(%seed, "scheduler starting");
        Arc::new(Self {
            inner: Mutex::new(Inner {
                planner: Planner::new(rules, seed),
                waiting: HashMap::new(),
                refreshed: None,
                unused: Vec::new(),
                returned: 0,
            }),
            poke: Notify::new(),
            backend,
            clock,
            bandwidth_stop: AtomicBool::new(false),
            shutting_down: AtomicBool::new(false),
        })
    }

    fn inner(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The scheduler's clock.
    pub fn clock(&self) -> &Arc<dyn Clock> {
        &self.clock
    }

    /// What the scheduler reads and writes outside itself.
    pub fn backend(&self) -> &Arc<dyn Backend> {
        &self.backend
    }

    /// Stops every dispatch because the bandwidth budget is used up, or
    /// lets them go again.
    pub fn set_bandwidth_stop(&self, stop: bool) {
        if self.bandwidth_stop.swap(stop, Ordering::Relaxed) != stop {
            self.poke.notify_one();
        }
    }

    /// How many attempts of a priority wait.
    pub fn depth(&self, priority: Priority) -> usize {
        self.inner().planner.depth(priority)
    }

    /// Attempts in flight on a path.
    pub fn in_flight(&self, render: Render) -> u32 {
        self.inner().planner.in_flight(render)
    }

    /// Until when a domain is paused after server errors in a row; `None`
    /// when it may be asked now.
    #[doc(hidden)] // For tests: the planner's pause, read where the scheduler runs it.
    pub fn server_error_pause(&self, domain: &str, now: DateTime<Utc>) -> Option<DateTime<Utc>> {
        self.inner().planner.server_error_pause(domain, now)
    }

    /// When the first persona may make the attempt, when its caller stops
    /// waiting ([`Work::wall_ends`]) before any of them is let back to its
    /// sites: what [`Self::acquire`] would refuse it with, for whoever has
    /// something to ask of the site first.
    ///
    /// # Errors
    ///
    /// Fails when the backend fails.
    pub async fn out_past_wall(
        &self,
        work: &Work,
    ) -> Result<Option<DateTime<Utc>>, SchedulerError> {
        if work.plain || work.wall_ends.is_none() {
            return Ok(None);
        }
        let (domains, returned) = {
            let inner = self.inner();
            (inner.planner.domains_of(work), inner.returned)
        };
        let mut facts = HashMap::new();
        for domain in domains {
            let known = self.backend.facts(&domain).await?;
            facts.insert(domain, known);
        }
        let personas = self.backend.personas().await?;
        let now = self.clock.now();
        let mut inner = self.inner();
        // What was read may count a turn that came back: the plan decides.
        if inner.returned != returned || !inner.unused.is_empty() {
            return Ok(None);
        }
        inner.planner.set_personas(personas);
        Ok(inner.planner.out_past_wall(now, work, &facts))
    }

    /// Waits for a persona and its slot for one attempt.
    ///
    /// Dropping the future takes the work out of the queue.
    ///
    /// # Errors
    ///
    /// [`Refused`] when the request is answered without an attempt.
    pub async fn acquire(self: &Arc<Self>, work: Work) -> Result<Grant, Refused> {
        match self.wait_for(work).await? {
            Answer::Go(grant) => Ok(grant),
            Answer::GoPlain(_) => Err(Refused {
                // Persona work is never dispatched as a plain client's.
                reason: Refusal::NoPersona,
                retry_at: None,
            }),
            Answer::Refused(refused) => Err(refused),
        }
    }

    /// Waits for the site's gates for one attempt of a plain client (level
    /// 0, spec §25): `work.plain` is set.
    ///
    /// Dropping the future takes the work out of the queue.
    ///
    /// # Errors
    ///
    /// [`Refused`] when the request is answered without an attempt.
    pub async fn acquire_plain(self: &Arc<Self>, work: Work) -> Result<PlainGrant, Refused> {
        let work = Work {
            plain: true,
            ..work
        };
        match self.wait_for(work).await? {
            Answer::GoPlain(grant) => Ok(grant),
            Answer::Go(_) => Err(Refused {
                reason: Refusal::NoPersona,
                retry_at: None,
            }),
            Answer::Refused(refused) => Err(refused),
        }
    }

    async fn wait_for(self: &Arc<Self>, work: Work) -> Result<Answer, Refused> {
        if self.shutting_down.load(Ordering::Relaxed) {
            return Err(Refused {
                reason: Refusal::ShuttingDown,
                retry_at: None,
            });
        }
        let priority = work.priority;
        let asked = Instant::now();
        let (sender, receiver) = oneshot::channel();
        let ticket = {
            let now = self.clock.now();
            let mut inner = self.inner();
            let ticket = inner.planner.submit(work, now);
            inner.waiting.insert(ticket, sender);
            ticket
        };
        self.poke.notify_one();
        let mut waiting = Waiting {
            scheduler: self,
            ticket,
            answered: false,
        };
        let answer = receiver.await;
        waiting.answered = true;
        metrics::waited(priority, asked.elapsed());
        answer.map_err(|_| Refused {
            reason: Refusal::ShuttingDown,
            retry_at: None,
        })
    }

    fn complete(&self, grant: GrantId, completion: Completion) {
        self.complete_on(grant, completion, None);
    }

    fn complete_on(&self, grant: GrantId, completion: Completion, shown_by: Option<&str>) {
        let now = self.clock.now();
        self.inner()
            .planner
            .complete_on(grant, now, completion, shown_by);
        self.poke.notify_one();
    }

    /// Takes back what one site counted for an attempt that was not made:
    /// each part once, however often this is tried.
    async fn unbook(&self, booked: &mut Booked) -> Result<(), SchedulerError> {
        if booked.trial {
            self.backend
                .breaker_release(&booked.domain, booked.at, self.clock.now())
                .await?;
            booked.trial = false;
        }
        self.backend
            .undispatched(booked.persona, &booked.domain, booked.at, booked.before)
            .await
    }

    /// Takes back what turns that nobody used were counted as. What fails
    /// is tried again at the next pass and stays counted until then: it
    /// holds up nobody's work. Says how many turns had come back by then.
    async fn settle_unused(&self) -> u64 {
        let (unused, returned) = {
            let mut inner = self.inner();
            (std::mem::take(&mut inner.unused), inner.returned)
        };
        for mut booked in unused {
            if let Err(error) = self.unbook(&mut booked).await {
                tracing::warn!(%error, "a turn that nobody used could not be taken back yet");
                self.inner().unused.push(booked);
            }
        }
        returned
    }

    /// One pass: shows the planner what is stored, lets it decide, and
    /// answers the callers whose work leaves or is refused.
    ///
    /// # Errors
    ///
    /// Fails when the backend fails; nothing was decided then.
    pub async fn pass(self: &Arc<Self>) -> Result<(), SchedulerError> {
        let returned = self.settle_unused().await;
        let stale = self
            .inner()
            .refreshed
            .is_none_or(|at| at.elapsed() >= REFRESH);
        let waiting_domains = self.inner().planner.domains_waiting();
        if stale || !waiting_domains.is_empty() {
            let personas = self.backend.personas().await?;
            let mut inner = self.inner();
            inner.planner.set_personas(personas);
            inner.refreshed = Some(Instant::now());
        }
        // Before every dispatch: is egress safe, is there budget left?
        let stop = if self.shutting_down.load(Ordering::Relaxed) {
            Some(Refusal::ShuttingDown)
        } else if !waiting_domains.is_empty() && self.backend.egress_unsafe().await? {
            Some(Refusal::EgressUnsafe)
        } else if self.bandwidth_stop.load(Ordering::Relaxed) {
            Some(Refusal::BandwidthExhausted)
        } else {
            None
        };
        let mut facts = HashMap::new();
        for domain in waiting_domains {
            let known = self.backend.facts(&domain).await?;
            facts.insert(domain, known);
        }

        let now = self.clock.now();
        let decisions = {
            let mut inner = self.inner();
            if inner.returned != returned {
                // A turn came back while the facts were read, which may
                // still count it: the next pass, at once, reads them again.
                self.poke.notify_one();
                return Ok(());
            }
            inner.planner.set_stop(stop);
            inner.planner.plan(now, &facts)
        };
        for decision in decisions {
            match decision {
                Decision::Dispatch(dispatch) => self.leave(dispatch, now).await,
                Decision::Plain(dispatch) => {
                    // Nothing of a persona's is counted for it.
                    let ticket = dispatch.work;
                    let grant = PlainGrant {
                        dispatch,
                        scheduler: Arc::clone(self),
                        reported: false,
                    };
                    let sender = self.inner().waiting.remove(&ticket);
                    if let Some(sender) = sender {
                        // A caller that stopped waiting drops the grant.
                        let _ = sender.send(Answer::GoPlain(grant));
                    }
                }
                Decision::Refuse {
                    work,
                    reason,
                    retry_at,
                } => {
                    if let Some(sender) = self.inner().waiting.remove(&work) {
                        // A caller that stopped waiting needs no answer.
                        let _ = sender.send(Answer::Refused(Refused { reason, retry_at }));
                    }
                }
            }
        }
        let inner = self.inner();
        metrics::queue(
            inner.planner.depth(Priority::Sync),
            inner.planner.depth(Priority::Job),
        );
        metrics::in_flight(
            inner.planner.in_flight(Render::Browser),
            inner.planner.in_flight(Render::Http),
        );
        drop(inner);
        Ok(())
    }

    /// Books an attempt that leaves and hands it to its caller.
    async fn leave(self: &Arc<Self>, dispatch: Dispatch, now: DateTime<Utc>) {
        let ticket = dispatch.work;
        let mut grant = Grant {
            dispatch,
            scheduler: Arc::clone(self),
            booked: Vec::new(),
            begun: false,
            reported: false,
        };
        // Counted before the next pass plans: the daily cap and the trial
        // of a half-open breaker hold for whatever is decided next. One
        // whose trial another server's request took first does not leave,
        // and what it was counted as goes back (F451).
        let counted = self.book(&mut grant, now).await;
        let sender = self.inner().waiting.remove(&ticket);
        match (counted, sender) {
            (Ok(()), Some(sender)) => {
                // The moment the caps are kept by: an attempt's `started_at`
                // is later by what counting it above and reading its persona
                // took. The load test measures by this line (F84).
                let dispatch = grant.dispatch();
                tracing::debug!(
                    at = %now.to_rfc3339_opts(SecondsFormat::Micros, true),
                    persona = %dispatch.persona,
                    domain = dispatch.domain,
                    "an attempt was granted"
                );
                // A caller that stopped waiting drops the grant, which
                // gives the persona back and what was counted.
                let _ = sender.send(Answer::Go(grant));
            }
            (Err(refused), sender) => {
                drop(grant);
                if let Some(sender) = sender {
                    let _ = sender.send(Answer::Refused(refused));
                }
            }
            (Ok(()), None) => drop(grant),
        }
    }

    /// Counts an attempt that leaves at `now` on its site and, for a flow,
    /// on every later one as a request of its own (F101), and keeps on the
    /// grant what to take back. An attempt that was to be the trial of a
    /// site's breaker, and finds it paused when it takes the trial, is
    /// refused as the planner would refuse it now (F451). The sites are
    /// taken by name, so that of two flows that cross each other's sites one
    /// gets every trial.
    async fn book(&self, grant: &mut Grant, now: DateTime<Utc>) -> Result<(), Refused> {
        let dispatch = &grant.dispatch;
        let own = (&dispatch.domain, dispatch.trial, dispatch.breaker);
        let legs = dispatch.legs.iter();
        let mut sites: Vec<_> = std::iter::once(own)
            .chain(legs.map(|leg| (&leg.domain, leg.trial, leg.breaker)))
            .collect();
        sites.sort_unstable_by_key(|(domain, ..)| *domain);
        for (domain, trial, breaker) in sites {
            let counted = self
                .backend
                .dispatched(dispatch.persona, domain, trial.then_some(breaker), now)
                .await
                .map_err(|error| {
                    tracing::warn!(%error, "an attempt could not be counted and does not leave");
                    Refused {
                        reason: Refusal::NoPersona,
                        retry_at: None,
                    }
                })?;
            grant.booked.push(Booked {
                persona: dispatch.persona,
                domain: domain.clone(),
                at: now,
                before: counted.before,
                trial: counted.admission == Some(Admission::Trial),
            });
            if let Some(Admission::Paused { until }) = counted.admission {
                tracing::debug!(%domain, "another server's request is the site's trial");
                return Err(Refused {
                    reason: Refusal::DomainPaused,
                    retry_at: until,
                });
            }
        }
        Ok(())
    }

    /// Runs the scheduler until `shutdown` resolves: a pass whenever work
    /// arrives or an attempt ends, and at the moment the planner asked to
    /// be woken. Whatever still waits then is refused.
    pub async fn run(self: Arc<Self>, shutdown: impl Future<Output = ()> + Send) {
        tokio::pin!(shutdown);
        loop {
            let pause = match self.pass().await {
                Ok(()) => {
                    let wake = self.inner().planner.wake_at();
                    wake.map_or(REFRESH, |at| {
                        (at - self.clock.now()).to_std().unwrap_or(Duration::ZERO)
                    })
                    .min(REFRESH)
                }
                Err(error) => {
                    tracing::warn!(%error, "a scheduler pass failed");
                    RETRY_AFTER_FAILURE
                }
            };
            tokio::select! {
                biased;
                () = &mut shutdown => break,
                () = self.poke.notified() => {}
                () = tokio::time::sleep(pause) => {}
            }
        }
        self.shutting_down.store(true, Ordering::Relaxed);
        let waiting: Vec<_> = self.inner().waiting.drain().collect();
        for (ticket, sender) in waiting {
            self.inner().planner.cancel(ticket);
            let _ = sender.send(Answer::Refused(Refused {
                reason: Refusal::ShuttingDown,
                retry_at: None,
            }));
        }
        // No pass comes after this. A turn dropped later than now keeps its
        // page, and its breaker's trial until that one's timeout.
        self.settle_unused().await;
    }
}

/// A persona and a browser session held for the manager's own work.
struct Reserved {
    scheduler: Arc<Scheduler>,
    grant: GrantId,
    /// What the persona's bytes count toward meanwhile.
    _label: Option<Label>,
}

impl fmt::Debug for Reserved {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Reserved")
            .field("grant", &self.grant)
            .finish_non_exhaustive()
    }
}

impl Permit for Reserved {}

impl Drop for Reserved {
    fn drop(&mut self) {
        self.scheduler.complete(
            self.grant,
            Completion {
                courtesy: Courtesy::NotTheSite,
                blocked: false,
                proxy_failed: false,
            },
        );
    }
}

/// The scheduler as the persona manager's own browser work sees it
/// (follow-up F27): warm-up visits and self-tests ask here before they
/// take a persona's browser.
#[derive(Debug)]
pub struct SchedulerGate {
    scheduler: Arc<Scheduler>,
    verdicts: Arc<Verdicts>,
    meter: Option<Arc<Meter>>,
}

impl SchedulerGate {
    /// The gate of a scheduler. With a `meter` a warm-up visit's bytes
    /// count toward the site it visits.
    pub const fn new(
        scheduler: Arc<Scheduler>,
        verdicts: Arc<Verdicts>,
        meter: Option<Arc<Meter>>,
    ) -> Self {
        Self {
            scheduler,
            verdicts,
            meter,
        }
    }

    /// The breaker rules of a site a warm-up visit goes to.
    fn breaker_rules(&self, domain: &str) -> BreakerRules {
        self.verdicts.breaker_rules(domain)
    }
}

#[async_trait]
impl BrowserGate for SchedulerGate {
    async fn reserve(
        &self,
        persona: &Persona,
        purpose: Purpose<'_>,
    ) -> Result<Box<dyn Permit>, Held> {
        let scheduler = &self.scheduler;
        let (honour_stop, domain) = match purpose {
            Purpose::Warmup { domain } => (true, Some(domain)),
            Purpose::Selftest { operator } => (!operator, None),
        };
        if honour_stop {
            // The manager's work reads the leak flag like every dispatch.
            let unsafe_now = scheduler.backend.egress_unsafe().await.unwrap_or(true);
            if unsafe_now {
                return Err(Held::Stopped(Refusal::EgressUnsafe.as_str()));
            }
            if scheduler.bandwidth_stop.load(Ordering::Relaxed) {
                return Err(Held::Stopped(Refusal::BandwidthExhausted.as_str()));
            }
        }
        if let Some(domain) = domain {
            // A warm-up visit waits while the site is paused, and is never
            // the trial that decides whether it stays paused.
            let breaker = scheduler
                .backend
                .facts(domain)
                .await
                .ok()
                .and_then(|facts| facts.breaker);
            let now = scheduler.clock.now();
            match breaker.map(|breaker| breaker.admission(now, &self.breaker_rules(domain))) {
                None | Some(Admission::Flow) => {}
                Some(Admission::Trial) => return Err(Held::DomainPaused { until: None }),
                Some(Admission::Paused { until }) => return Err(Held::DomainPaused { until }),
            }
        }
        // An operator's self-test counts as a synchronous request; the
        // manager's own work comes after everything that waits.
        let asked_by_operator = matches!(purpose, Purpose::Selftest { operator: true });
        let reserved = {
            let mut inner = scheduler.inner();
            let known = if asked_by_operator {
                inner.planner.reserve_for_operator(persona.id)
            } else {
                inner.planner.reserve(persona.id, false)
            };
            if known == Err(PlannerHeld::UnknownPersona) {
                // A persona the planner has not been shown yet: at the
                // next pass it is.
                inner.refreshed = None;
            }
            known
        };
        match reserved {
            Ok(grant) => Ok(Box::new(Reserved {
                scheduler: Arc::clone(scheduler),
                grant,
                _label: self
                    .meter
                    .as_ref()
                    .zip(domain)
                    .map(|(meter, domain)| meter.label(persona.id, domain)),
            })),
            Err(PlannerHeld::PersonaBusy) => Err(Held::PersonaBusy),
            Err(PlannerHeld::Stopped(reason)) => Err(Held::Stopped(reason.as_str())),
            Err(PlannerHeld::NoSlot | PlannerHeld::UnknownPersona) => {
                scheduler.poke.notify_one();
                Err(Held::NoSession)
            }
        }
    }

    fn consent(&self, domain: &str) -> Option<kage_browser::contract::ConsentOptions> {
        self.verdicts.consent(domain)
    }

    fn note_consent(
        &self,
        persona: &Persona,
        asked: Option<&kage_browser::contract::ConsentOptions>,
        navigation: Result<&Navigation, &BrowserError>,
    ) {
        // What came of a consent dialog the visit asked about is counted as
        // for a human visit of a request (F89).
        if let Ok(Navigation::Page(page)) = navigation {
            crate::executor::note_consent_asked(persona.engine.as_str(), asked, page);
        }
    }

    async fn judge(
        &self,
        persona: &Persona,
        domain: &str,
        navigation: Result<&Navigation, &BrowserError>,
    ) -> Result<Judged, PersonaError> {
        self.verdicts
            .judge_warmup(persona, domain, navigation)
            .await
            .map_err(|error| match error {
                SchedulerError::Store(error) => PersonaError::Store(error),
                SchedulerError::Pool(error) => PersonaError::Pool(error),
                SchedulerError::Persona(error) => error,
                other => PersonaError::Gate(other.to_string()),
            })
    }
}
