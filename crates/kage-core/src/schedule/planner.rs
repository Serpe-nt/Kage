//! The planner: which waiting request leaves now, on which persona, and
//! when to look again (spec §3.2, §8.2, §11).
//!
//! The planner holds what only lives while the process does: the queue,
//! what is in flight, and how every persona is pacing itself on every
//! domain. What is stored (personas, their state per domain, the breakers)
//! it is shown whenever it plans, so the store stays the one truth. It
//! reads no clock: every call is told the time.
//!
//! # Visits
//!
//! A person does not fetch one page from a site every two minutes all day;
//! a person visits. So the work of a domain is not dealt out request by
//! request. A persona that fetched a page from a domain is *visiting* it:
//! it keeps taking that domain's requests, each after its own gap from the
//! start of the page before (a floor: on the browser path the time on a
//! page is the behavior engine's) and never before its rest after the end of
//! that page is over (the profile's `rest_ms`: a reader who is done with a
//! page still takes a moment before the next), burst after burst with a
//! break between
//! them, until its visit ends: after the number of bursts its profile
//! drew, after a block, or when no work came for a while. Then it is away
//! from the domain for the long break.
//!
//! A new visitor is chosen, by the score of spec §8.2, only when work
//! waits and fewer personas than the profile's `domain_concurrency` are
//! visiting (D37). A synchronous request does not wait for a visitor's
//! break: when every visitor that could take it is on a break that does
//! not end within `visitor_wait`, another persona starts a visit of its
//! own, past `domain_concurrency`. A visitor in a gap, or in the middle of
//! a page, is waited for however many synchronous requests wait for it:
//! the site sees one address reading at its gap, not every persona of the
//! pool taking turns (F106).
//!
//! The later sites of a flow keep to their seats too (F188): a persona that
//! is not visiting such a site waits, while as many others visit it as its
//! `domain_concurrency` allows, until one of their visits is over; a
//! visitor of the site can take the flow at once.
//!
//! # After a block
//!
//! The retry of a blocked request goes to another persona after a pause at
//! that persona's own pace. Who takes it is ranked over every persona that
//! could, those still in their pause included: the blocked persona's /24
//! is the last resort and its autonomous system costs points, as spec §8.2
//! says, whoever's pause happens to end first (F168). A tie among the best
//! is drawn from the retry's own seed, and the retry waits for the pause of
//! the one drawn, never longer; nobody making an attempt, cooling, asleep
//! or on a break is waited for.
//!
//! # Nobody ready, and a proxy that failed
//!
//! Work that no persona could take because none that may take it is ready
//! now (their proxies are in backoff or being replaced, they cool down
//! for their proxy, they are not warmed up yet) is refused as
//! `no_persona` with a moment to ask again: an outage of the pool says
//! something about now, not about the request, and a job waits it out
//! (F107). So is work that a persona still to be made may take: a live proxy
//! has none yet (F659). Work that no persona could ever take is refused
//! without one.
//!
//! An attempt that failed at the persona's proxy (the site had no say)
//! ends the persona's visit, and for [`PROXY_SUSPICION`] the persona is
//! set aside for another that could start before that time ends, until an
//! attempt of it is answered again (F108). One cooling for hours is no
//! such other: the persona is taken. Work that waits for another looks
//! again when the time ends.
//!
//! # Never in lockstep
//!
//! Every persona's waits come from a sampler seeded from its own seed, the
//! domain and the moment its pacing there began, at its own pace. Nothing
//! here runs on a shared timer: a persona's next page is timed from its
//! own previous page. And a start that is not timed by the persona's own
//! slot (the first page of a visit, or a page whose slot stood open when
//! the request or a free session arrived) is kept apart from the last such
//! start of another persona by a drawn pause, so that requests that arrive
//! in the same instant do not leave in the same instant.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::time::Duration as StdDuration;

use jiff::{SignedDuration, Timestamp};

use super::breaker::{Admission, BreakerRules};
use super::day::{self, DayBook, DayRules};
use super::politeness::{Courtesy, ServerErrorRules, ServerErrors};
use super::queue::{Priority, Ticket, WorkQueue};
use super::retry::retry_pause;
use super::selection::{self, Candidate, Network};
use crate::domain::{CountryCode, DomainBreaker, Engine, PersonaDomainState, Render};
use crate::duration::{after, signed};
use crate::ids::PersonaId;
use crate::macros::string_enum;
use crate::pacing::{Lognormal, PacingProfile, PacingSampler};
use crate::persona::{pacing_factor, place};
use crate::policy::ActiveHoursMode;
use crate::seed::{Seed, SeededRng};

/// How far back a persona's dispatches count as its load.
const LOAD_WINDOW: SignedDuration = SignedDuration::from_mins(10);

/// The window of a domain's requests per minute.
const RPM_WINDOW: SignedDuration = SignedDuration::from_mins(1);

/// How long a site that a domain's fetch was redirected to is remembered
/// as one the domain's next fetch may end on (F219): a persona that cools
/// on that site is held from the domain while it does, and no longer than
/// this after the last such fetch.
const REDIRECT_MEMORY: SignedDuration = SignedDuration::from_hours(24);

/// The most sites remembered per domain as ones its fetches ended on
/// ([`REDIRECT_MEMORY`]); the one seen longest ago goes first.
const MAX_REDIRECTS: usize = 8;

/// How far back a visit to a domain counts for the score (spec §8.2).
const FRESH_WINDOW: SignedDuration = SignedDuration::from_hours(1);

/// A page that starts within this long of its persona's slot opening is
/// timed by that slot, not by whatever arrived.
const PACED_TOLERANCE: SignedDuration = SignedDuration::from_millis(250);

/// When work that nobody ready could take is worth asking about again:
/// the first backoff of a proxy (spec §7.3).
pub const UNREADY_RECHECK: SignedDuration = SignedDuration::from_mins(1);

/// How long a persona whose attempt failed at its proxy is set aside for
/// another persona that could start before then: the interval of the pool's
/// health probes (spec §7.4), by which time a probe has said whether the
/// proxy answers.
pub const PROXY_SUSPICION: SignedDuration = SignedDuration::from_mins(5);

string_enum! {
    /// Why a request is answered without an attempt. The names are the
    /// `reason` of the `provider_error` the caller gets.
    pub enum Refusal {
        /// A proxy leaked the host's address: nothing may be fetched.
        EgressUnsafe => "egress_unsafe",
        /// The bandwidth budget is used up and the hard stop is on.
        BandwidthExhausted => "bandwidth_exhausted",
        /// The domain's circuit breaker is open.
        DomainPaused => "domain_paused",
        /// No persona can serve the request, now or before it gives up.
        /// With a moment to ask again when one may then: nobody that may
        /// serve it is ready now, or the one it waits for comes too late.
        NoPersona => "no_persona",
        /// The scheduler is shutting down.
        ShuttingDown => "shutting_down",
        /// A plain client of level 0 leaves through the site's one plain exit
        /// of the pool (its scout's proxy, spec §25), and that exit cannot
        /// carry traffic now or the site has none. Never the planner's own
        /// answer: the pipeline gives it, and never sends another address.
        PlainExitUnavailable => "plain_exit_unavailable",
        /// The site paused itself with server errors (§8.3: its own 5xx and
        /// timeouts in a row, at any level) and the pause ends after the
        /// request would give up; with the moment it ends. Nothing of
        /// Kage's is wrong: no persona, no proxy (QA round three,
        /// level0-02).
        ServerErrors => "server_errors",
        /// Work on the http path (level 1) that only personas without one
        /// may serve: the persona it is pinned to, or every persona of the
        /// engines and countries it allows, is browser-only (ADR 0017).
        /// Never with a moment to ask again: waiting changes nothing.
        LevelUnavailable => "level_unavailable",
        /// Everyone who could serve the request has an address the site
        /// knows as a plain exit (level 0, before its entry was given a
        /// country), and never reads the site (spec §25). Never with a
        /// moment to ask again: it takes a proxy with an address the site
        /// has not met. Never the planner's own answer: the pipeline gives
        /// it.
        KnownAsPlainExit => "known_as_plain_exit",
        /// The database could not be written when the attempt was to leave:
        /// what is not counted does not leave. With the moment to ask again.
        /// Never the planner's own answer: the scheduler gives it (F522).
        Store => "store",
    }
}

/// The limits and pauses the planner works with.
#[derive(Debug, Clone, PartialEq)]
pub struct PlannerRules {
    /// Browser attempts in flight at once.
    pub max_browser_sessions: u32,
    /// Attempts on the http path in flight at once.
    pub max_http_inflight: u32,
    /// Browser attempts of one engine in flight at once.
    pub max_per_engine: u32,
    /// How long a synchronous request waits for a visitor before another
    /// persona starts a visit.
    pub visitor_wait: StdDuration,
    /// A visit in which no page was asked for this long is over.
    pub visit_idle: StdDuration,
    /// The pause between two starts of different personas that their own
    /// pacing did not time.
    pub visit_start_spacing: Lognormal,
    /// When personas are awake.
    pub day: DayRules,
    /// What server errors in a row do to a domain.
    pub server_errors: ServerErrorRules,
    /// The longest pause of a breaker.
    pub breaker_max_pause: StdDuration,
    /// How long a trial request holds a breaker without reporting back.
    pub breaker_trial_timeout: StdDuration,
}

/// A persona as the planner needs it: what is stored about it, and whether
/// it can work at all.
#[derive(Debug, Clone, PartialEq)]
pub struct PersonaView {
    /// The persona.
    pub id: PersonaId,
    /// Its seed.
    pub seed: Seed,
    /// Its engine.
    pub engine: Engine,
    /// The country of its address.
    pub country: Option<CountryCode>,
    /// Its time zone.
    pub timezone: String,
    /// Whether it is active, warmed up, and its proxy can carry traffic.
    pub ready: bool,
    /// When one that is not ready may be again, when that is known: the
    /// end of its proxy's backoff (F156). `None` when it is ready, or when
    /// nobody knows (a warm-up, a proxy held by a suspected outage).
    pub ready_at: Option<Timestamp>,
    /// Whether it has an http path, now or once it is moved to the browser
    /// its engine runs, which happens before its first request there (ADR
    /// 0024).
    pub http: bool,
    /// Whether it can have one at all: the major its engine runs has a
    /// verified http profile in this build, and the persona is of no newer
    /// one. One that can may lack it for a while (a profile it could not
    /// gain at the last start, a `User-Agent` of another major), and work it
    /// may serve waits for it like for any persona that is not ready (ADR
    /// 0017).
    pub level_one: bool,
    /// Where its address sits.
    pub network: Network,
}

/// A persona that is still to be made, as a live proxy that has none may get
/// it: one of these for each kind that the proxy's may be (F659).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Coming {
    /// Its engine.
    pub engine: Engine,
    /// The country of the proxy's address; `None` while nobody knows it,
    /// when it may be any.
    pub country: Option<CountryCode>,
    /// Whether it will have an http path.
    pub level_one: bool,
    /// The end of its proxy's backoff: it is not made before.
    pub not_before: Option<Timestamp>,
}

impl Coming {
    /// Whether it may take the work once it is made. Never pinned work, which
    /// has its persona or none.
    pub fn fits(&self, work: &Work) -> bool {
        work.pin.is_none()
            && work.engines.contains(&self.engine)
            && (work.render == Render::Browser || self.level_one)
            && work.countries.as_ref().is_none_or(|countries| {
                self.country
                    .is_none_or(|country| countries.contains(&country))
            })
    }
}

/// What is stored about one domain, as of the moment of planning.
#[derive(Debug, Clone, Default)]
pub struct DomainFacts {
    /// What each persona has done on the domain.
    pub states: HashMap<PersonaId, PersonaDomainState>,
    /// The domain's breaker, when it ever counted a block.
    pub breaker: Option<DomainBreaker>,
}

/// The pause before a retry on another persona: drawn from `pause` at the
/// pace of whichever persona takes the retry, counted from the moment the
/// retry was asked for.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RetryPause {
    /// The distribution of the pause, in milliseconds.
    pub pause: Lognormal,
    /// The seed of the draw.
    pub seed: Seed,
}

/// The personas that read a domain for one job, and how many it may have
/// there (spec §16.6): a batch looks like one visitor per site unless its
/// caller asked for more.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Visitors {
    /// The personas that have been reading the domain for the job.
    pub known: Vec<PersonaId>,
    /// How many personas may read the domain for the job; at least one.
    pub max: u32,
}

/// One attempt that waits for a persona.
#[derive(Debug, Clone, PartialEq)]
pub struct Work {
    /// The host the attempt goes to: the key of pacing and policy.
    pub domain: String,
    /// Whose work it is.
    pub priority: Priority,
    /// The path the attempt takes.
    pub render: Render,
    /// The only persona that may make it: a session's.
    pub pin: Option<PersonaId>,
    /// Personas that may not: they already tried.
    pub exclude: Vec<PersonaId>,
    /// Networks of the personas this request was blocked on.
    pub avoid: Vec<Network>,
    /// Engines that may serve: the policy's, narrowed by the request.
    pub engines: Vec<Engine>,
    /// Countries that may serve; `None` for any.
    pub countries: Option<Vec<CountryCode>>,
    /// Countries the request would rather have.
    pub prefer_countries: Vec<CountryCode>,
    /// The visitors of the job the work belongs to. While the job has as
    /// many as it may have and they can go on, only they take its work,
    /// and the work waits for them: through their gaps, their breaks and
    /// their nights. A persona that is cooling for the domain, at its
    /// daily cap or no longer ready does not count, and another takes its
    /// place.
    pub visitors: Option<Visitors>,
    /// The pacing profile in force, before a persona's own pace.
    pub pacing: PacingProfile,
    /// What the personas' days mean for the domain.
    pub active_hours: ActiveHoursMode,
    /// The domain's breaker threshold and first pause, from its policy.
    pub breaker_threshold: u32,
    /// See `breaker_threshold`.
    pub breaker_pause: StdDuration,
    /// The pause before this attempt when it is a retry on another
    /// persona.
    pub retry_pause: Option<RetryPause>,
    /// Not before this moment, whoever takes it.
    pub not_before: Option<Timestamp>,
    /// Refuse instead of waiting past this moment.
    pub give_up_at: Option<Timestamp>,
    /// When the caller of a synchronous fetch stops waiting for its page
    /// (the end of its wall time). While every persona that may take the
    /// work is kept from a site of it (it cools there, or has reached its
    /// daily cap) until after this, the work is refused at once with the
    /// moment the first of them may read (F285). Nothing else is refused
    /// for it: not a night, a break, a gap or a full site.
    pub wall_ends: Option<Timestamp>,
    /// A plain client's attempt (level 0, spec §25): no persona makes it,
    /// so nothing of a persona's applies (no gap, no visit, no night, no
    /// daily cap). The site's own gates hold it as they hold everybody: a
    /// paused domain, the pause after server errors, the pacing's
    /// `domain_concurrency` and `domain_rpm`, the global limit of the
    /// http path. It is never a half-open breaker's trial: a site that
    /// answers a plain client says nothing about the personas.
    pub plain: bool,
    /// The fetch of the site's scout, for what no reader asks for (a
    /// sitemap): a persona that cools on a site the domain's fetches were
    /// redirected to is not held from it for that (F219), since the scout
    /// reads none of the domain's pages.
    pub scout: bool,
    /// The other sites the attempt reaches: the later sites of a flow
    /// (spec §10.5, F101). Each holds the attempt as a request of its own
    /// would be held, for the same persona: its breaker, its pause after
    /// server errors, its `domain_concurrency` and `domain_rpm`, and the
    /// persona's cooldown, daily cap, nights and gap there. Empty for
    /// every attempt that reads one site.
    pub legs: Vec<Leg>,
}

/// A later site an attempt reaches besides its own domain: one of a flow's
/// (spec §10.5, F101). Its gates are its own policy's.
#[derive(Debug, Clone, PartialEq)]
pub struct Leg {
    /// The site's host: the key of its pacing and its breaker.
    pub domain: String,
    /// The pacing in force there, before a persona's own pace.
    pub pacing: PacingProfile,
    /// What the personas' days mean there.
    pub active_hours: ActiveHoursMode,
    /// Its breaker threshold, from its policy.
    pub breaker_threshold: u32,
    /// Its breaker's first pause, from its policy.
    pub breaker_pause: StdDuration,
}

/// What the planner booked on a later site of an attempt ([`Leg`]).
#[derive(Debug, Clone, PartialEq)]
pub struct LegDispatch {
    /// The site.
    pub domain: String,
    /// Whether the attempt is the one trial of the site's half-open
    /// breaker.
    pub trial: bool,
    /// The rules of the site's breaker, for whoever reports the attempt's
    /// end to it.
    pub breaker: BreakerRules,
    /// Whether the attempt starts a visit of the persona to the site.
    pub starts_visit: bool,
}

/// One attempt that may leave now.
// Each flag is a fact of its own about the attempt; none excludes another.
#[allow(clippy::struct_excessive_bools)]
#[derive(Debug, Clone, PartialEq)]
pub struct Dispatch {
    /// The work.
    pub work: Ticket,
    /// Names the attempt until it is reported back.
    pub grant: GrantId,
    /// When it leaves: what it is counted at, and when the trials it takes
    /// of half-open breakers begin (F440).
    pub at: Timestamp,
    /// The persona that makes it.
    pub persona: PersonaId,
    /// The domain.
    pub domain: String,
    /// The path.
    pub render: Render,
    /// How long the work waited in the queue.
    pub waited: SignedDuration,
    /// Whether this page starts a visit of the persona to the domain.
    pub starts_visit: bool,
    /// Which page of the visit this is, from 1.
    pub page_of_visit: u32,
    /// Whether the burst is over with this page: the wait that follows
    /// includes a break.
    pub ends_burst: bool,
    /// Whether the visit is over with this page: the persona is away from
    /// the domain afterwards.
    pub ends_visit: bool,
    /// When the persona's next page on the domain may start.
    pub next_slot: Timestamp,
    /// Whether this is the one trial request of a half-open breaker.
    pub trial: bool,
    /// Whether the persona was asleep and woken for this one page.
    pub woken: bool,
    /// The seed of the persona's pacing on the domain.
    pub pacing_seed: Seed,
    /// The rules of the domain's breaker, for whoever reports the
    /// attempt's end to it.
    pub breaker: BreakerRules,
    /// What was booked on each of the work's [`Leg`]s, in their order.
    pub legs: Vec<LegDispatch>,
}

/// A plain client's attempt (level 0) that may leave now: no persona, no
/// visit, no slot.
#[derive(Debug, Clone, PartialEq)]
pub struct PlainDispatch {
    /// The work.
    pub work: Ticket,
    /// Names the attempt until it is reported back.
    pub grant: GrantId,
    /// The domain.
    pub domain: String,
    /// How long the work waited in the queue.
    pub waited: SignedDuration,
}

/// What the planner decided about one waiting request.
#[derive(Debug, Clone, PartialEq)]
pub enum Decision {
    /// It leaves now.
    Dispatch(Dispatch),
    /// A plain client's attempt leaves now.
    Plain(PlainDispatch),
    /// It is answered without an attempt.
    Refuse {
        /// The work.
        work: Ticket,
        /// Why.
        reason: Refusal,
        /// When it would be worth asking again, when that is known.
        retry_at: Option<Timestamp>,
    },
}

/// Names one attempt in flight.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct GrantId(u64);

/// How an attempt ended, as far as the planner needs it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Completion {
    /// What the end says about the site's health.
    pub courtesy: Courtesy,
    /// Whether the persona was blocked, or may read no more of the domain
    /// for another reason: its visit is over.
    pub blocked: bool,
    /// Whether the attempt failed at the persona's proxy, before the site
    /// had a say: its visit is over, and for [`PROXY_SUSPICION`] it is set
    /// aside for another persona that could start before then (F108).
    pub proxy_failed: bool,
}

impl Completion {
    /// An attempt that ended as `courtesy` says, nobody blocked, no proxy
    /// at fault.
    pub const fn of(courtesy: Courtesy) -> Self {
        Self {
            courtesy,
            blocked: false,
            proxy_failed: false,
        }
    }
}

/// Why the manager's own work cannot have a persona now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Held {
    /// Nothing may be fetched.
    Stopped(Refusal),
    /// The persona is not known, or not live.
    UnknownPersona,
    /// The persona is making an attempt.
    PersonaBusy,
    /// Every browser session is taken, or the last one is wanted by work
    /// that waits.
    NoSlot,
}

#[derive(Debug, Default)]
struct PersonaRun {
    busy: Option<GrantId>,
    /// Dispatch times within [`LOAD_WINDOW`].
    recent: VecDeque<Timestamp>,
    /// When an attempt of the persona last failed at its proxy, until an
    /// attempt of it is answered again.
    proxy_failed_at: Option<Timestamp>,
}

/// How one persona paces itself on one domain.
#[derive(Debug)]
struct Cadence {
    sampler: PacingSampler,
    seed: Seed,
    /// The profile the sampler was made for, before the persona's pace.
    profile: PacingProfile,
    /// When the next page may start.
    next_at: Timestamp,
    /// Whether the wait that runs is a break.
    on_break: bool,
    /// Whether the persona is visiting.
    visiting: bool,
    last_start: Timestamp,
    pages: u32,
}

#[derive(Debug, Default)]
struct DomainRun {
    in_flight: u32,
    /// Dispatch times within [`RPM_WINDOW`].
    starts: VecDeque<Timestamp>,
    errors: ServerErrors,
    /// The other sites a fetch of the domain ended on (a redirect, F187),
    /// with when it last did ([`REDIRECT_MEMORY`], F219).
    redirects: Vec<(String, Timestamp)>,
}

impl DomainRun {
    /// Notes that a fetch of the domain ended on `site` at `now`.
    fn redirected_to(&mut self, site: &str, now: Timestamp) {
        self.redirects.retain(|(known, _)| known != site);
        self.redirects.push((site.to_owned(), now));
        if self.redirects.len() > MAX_REDIRECTS {
            self.redirects.remove(0);
        }
    }
}

#[derive(Debug)]
struct Grant {
    /// `None` for a plain client's attempt.
    persona: Option<PersonaId>,
    engine: Engine,
    render: Render,
    domain: Option<String>,
    /// The other sites the attempt counts on ([`Leg`]).
    legs: Vec<String>,
}

#[derive(Debug)]
struct Queued {
    work: Work,
    since: Timestamp,
}

/// What looking at one waiting request came to.
enum Looked {
    Go {
        persona: PersonaId,
        trial: bool,
        woken: bool,
        /// Whether the persona's own slot timed the start.
        paced: bool,
        /// Which of the work's legs the attempt is the breaker's trial of.
        leg_trials: Vec<bool>,
    },
    /// A plain client's attempt leaves.
    GoPlain,
    /// Wait; until the moment given, or for something in flight to end.
    Wait(Option<Timestamp>),
    Refuse(Refusal, Option<Timestamp>),
}

/// What is known about an attempt at the moment it leaves.
#[derive(Clone)]
struct Flags {
    trial: bool,
    woken: bool,
    paced: bool,
    leg_trials: Vec<bool>,
}

/// What holds a site's work by the site's own limits.
enum SiteHold {
    /// The pause after server errors in a row, until then.
    ErrorPause(Timestamp),
    /// As many attempts in flight as `domain_concurrency` allows.
    Full,
    /// As many starts in the last minute as `domain_rpm` allows: until the
    /// oldest of them is a minute old.
    Rpm(Option<Timestamp>),
}

/// What booking a page on a site's pacing came to.
struct Booked {
    starts_visit: bool,
    page_of_visit: u32,
    next_slot: Timestamp,
    pacing_seed: Seed,
    ends_burst: bool,
    ends_visit: bool,
}

/// A persona that could serve a request, and when.
#[allow(clippy::struct_excessive_bools)] // Six independent facts.
#[derive(Clone, Copy)]
struct Possible<'a> {
    view: &'a PersonaView,
    /// When it could start; `None` while that hangs on something in flight.
    at: Option<Timestamp>,
    /// When it could start once what is in flight lets it: `at` when
    /// nothing does. For one in the middle of a page that is the end of
    /// the page and the rest after it, which nobody knows before the page
    /// ends, and never earlier than this.
    after: Timestamp,
    awake: bool,
    /// Whether it sleeps and this work would wake it: it could start now, and
    /// not of its own.
    woken: bool,
    /// Whether it is visiting the domain and nothing but its own pacing
    /// stands between it and its next page.
    visiting: bool,
    on_break: bool,
    /// Whether its slot on the domain opens just now: a start now is timed
    /// by its own pacing.
    paced: bool,
    /// Until when it is kept from the domain, when it is for now: it cools
    /// after a block, or reached its daily cap. A job's visitor that is
    /// barred is no longer one the job waits for.
    barred: Option<Timestamp>,
    /// While an attempt of it failed at its proxy a moment ago, when that
    /// suspicion ends: until then it is set aside for another persona that
    /// could start before (`set_suspects_aside`).
    suspect_until: Option<Timestamp>,
    /// Whether the pause before a retry, at its own pace, is all that keeps
    /// it from starting: after a block it competes with those whose pause
    /// is over (F168).
    pausing: bool,
}

/// Whether a later site of an attempt has a seat for a persona (F188).
enum Seat {
    /// It is visiting the site, or fewer than `domain_concurrency` are.
    Open,
    /// Not before this moment, when enough of the other visits are over.
    At(Timestamp),
    /// Not before a visitor of the site ends the attempt it is making.
    Unknown,
}

/// See the module documentation.
#[derive(Debug)]
pub struct Planner {
    rules: PlannerRules,
    seed: Seed,
    rng: SeededRng,
    queue: WorkQueue<Queued>,
    personas: BTreeMap<PersonaId, PersonaView>,
    coming: Vec<Coming>,
    runs: HashMap<PersonaId, PersonaRun>,
    cadences: HashMap<(PersonaId, String), Cadence>,
    domains: HashMap<String, DomainRun>,
    grants: HashMap<GrantId, Grant>,
    browser_in_flight: u32,
    http_in_flight: u32,
    per_engine: HashMap<Engine, u32>,
    /// No start of another persona that its own pacing did not time
    /// leaves before this.
    next_free_start: Option<Timestamp>,
    last_spaced: Option<PersonaId>,
    stop: Option<Refusal>,
    wake: Option<Timestamp>,
    next_grant: u64,
    /// Until when who is awake at the moment being planned stays up, and when
    /// the others get up; filled once per plan, and only when some waiting
    /// work asks.
    awake: HashMap<PersonaId, (Option<Timestamp>, Timestamp)>,
    /// Per domain, the personas that cool on a site a fetch of the domain
    /// was redirected to, and until when (F219); filled once per plan.
    redirect_cools: HashMap<String, Vec<(PersonaId, Timestamp)>>,
    days: DayBook,
}

fn earlier(a: Option<Timestamp>, b: Option<Timestamp>) -> Option<Timestamp> {
    match (a, b) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (a, b) => a.or(b),
    }
}

/// Sets aside every persona whose proxy failed a moment ago (F108) when
/// another could start before the first suspicion ends: one cooling after
/// a block or waiting for its hours is no such other, and the suspect stays.
/// Nor is one that only this request would wake (F539), while a suspect that
/// is awake could start by then: where that one sleeps too, a healthy sleeper
/// goes before it (F619). Returns who remains, and when the work should look
/// again: the end of the suspicion of the ones set aside.
fn set_suspects_aside(possible: Vec<Possible<'_>>) -> (Vec<Possible<'_>>, Option<Timestamp>) {
    let Some(cleared) = possible.iter().filter_map(|one| one.suspect_until).min() else {
        return (possible, None);
    };
    let mut in_time = possible.iter().filter(|one| one.after <= cleared);
    let suspect_up = in_time
        .clone()
        .any(|one| one.suspect_until.is_some() && !one.woken);
    let other_first = in_time.any(|one| one.suspect_until.is_none() && !(one.woken && suspect_up));
    if !other_first {
        return (possible, None);
    }
    let rest = possible
        .into_iter()
        .filter(|one| one.suspect_until.is_none())
        .collect();
    (rest, Some(cleared))
}

/// After a block, the personas in the /24 of one the request was blocked on
/// are out while another could take it (spec §8.2, F168): one that is
/// ready, one whose pause before the retry is all that holds it, or a
/// visitor of the domain. One cooling, at its cap, asleep or on its break
/// is no such other, and the neighbour stays the last resort.
fn keep_off_blocked_subnets<'a>(
    work: &Work,
    possible: Vec<Possible<'a>>,
    now: Timestamp,
) -> Vec<Possible<'a>> {
    if work.avoid.is_empty() {
        return possible;
    }
    let neighbour = |one: &Possible<'_>| {
        work.avoid
            .iter()
            .any(|network| network.shares_subnet(&one.view.network))
    };
    let other = possible.iter().any(|one| {
        !neighbour(one)
            && one.barred.is_none()
            && (one.at.is_some_and(|at| at <= now) || one.pausing || one.visiting)
    });
    if !other {
        return possible;
    }
    possible.into_iter().filter(|one| !neighbour(one)).collect()
}

/// What is stored about every later site of `work`, in the order of its
/// legs (F101). `None` while one of them has its own work held, which holds
/// this work too, or nothing of it is known yet: it waits for the next
/// plan.
fn leg_facts<'f>(
    work: &Work,
    facts: &'f HashMap<String, DomainFacts>,
    held: &HashSet<String>,
) -> Option<Vec<&'f DomainFacts>> {
    work.legs
        .iter()
        .map(|leg| {
            (!held.contains(&leg.domain))
                .then(|| facts.get(&leg.domain))
                .flatten()
        })
        .collect()
}

/// Whether a job has as many visitors on the domain as it may have, among those
/// who could go on there.
fn has_its_visitors(work: &Work, possible: &[Possible<'_>]) -> bool {
    work.visitors.as_ref().is_some_and(|visitors| {
        let staying = possible
            .iter()
            .filter(|one| visitors.known.contains(&one.view.id) && one.barred.is_none())
            .count();
        staying >= usize::try_from(visitors.max.max(1)).unwrap_or(1)
    })
}

/// When a persona that is not ready may be again: the end of its proxy's
/// backoff, else, where that is over or nobody knows, [`UNREADY_RECHECK`] from
/// now.
fn back_at(ready_at: Option<Timestamp>, now: Timestamp) -> Timestamp {
    ready_at
        .filter(|at| *at > now)
        .unwrap_or(now + UNREADY_RECHECK)
}

/// Whether a persona may take the work at all, ready now or not.
fn fits(work: &Work, view: &PersonaView) -> bool {
    work.pin.is_none_or(|pin| pin == view.id)
        && !work.exclude.contains(&view.id)
        && work.engines.contains(&view.engine)
        && (work.render == Render::Browser || view.http)
        && work.countries.as_ref().is_none_or(|countries| {
            view.country
                .is_some_and(|country| countries.contains(&country))
        })
}

/// Whether the hour of a persona's day matters on a site of the work.
fn hours_matter(work: &Work) -> bool {
    work.active_hours != ActiveHoursMode::Ignore
        || work
            .legs
            .iter()
            .any(|leg| leg.active_hours != ActiveHoursMode::Ignore)
}

/// Until when a persona is kept from a site, when it is: it cools there after
/// a block, or has reached its daily cap there.
fn kept_from(
    now: Timestamp,
    view: &PersonaView,
    known: &DomainFacts,
    pacing: &PacingProfile,
) -> Option<Timestamp> {
    let state = known.states.get(&view.id)?;
    let cools = state.cooldown_until.filter(|until| *until > now);
    let today = place::local_day(now, &view.timezone);
    let full = state.cap_reached(today, pacing.daily_cap_per_persona_per_domain);
    cools.max(full.then(|| place::next_local_midnight(now, &view.timezone)))
}

/// Whether a persona that is asleep on a site of the work leaves it until the
/// morning. A job never wakes a sleeper; a synchronous request may, except
/// where the hour is enforced.
fn kept_by_night(work: &Work) -> bool {
    let legs = work.legs.iter().map(|leg| leg.active_hours);
    legs.chain([work.active_hours]).any(|mode| match mode {
        ActiveHoursMode::Ignore => false,
        ActiveHoursMode::Enforce => true,
        ActiveHoursMode::Prefer => work.priority != Priority::Sync,
    })
}

fn prune(times: &mut VecDeque<Timestamp>, now: Timestamp, window: SignedDuration) {
    while times
        .front()
        .is_some_and(|at| now.duration_since(*at) >= window)
    {
        times.pop_front();
    }
}

impl Planner {
    /// A planner with nothing waiting. `seed` draws its ties and the pauses
    /// between visit starts; it is worth logging.
    pub fn new(rules: PlannerRules, seed: Seed) -> Self {
        Self {
            days: DayBook::new(rules.day),
            rules,
            rng: seed.rng(),
            seed,
            queue: WorkQueue::new(),
            personas: BTreeMap::new(),
            coming: Vec::new(),
            runs: HashMap::new(),
            cadences: HashMap::new(),
            domains: HashMap::new(),
            grants: HashMap::new(),
            browser_in_flight: 0,
            http_in_flight: 0,
            per_engine: HashMap::new(),
            next_free_start: None,
            last_spaced: None,
            stop: None,
            wake: None,
            next_grant: 0,
            awake: HashMap::new(),
            redirect_cools: HashMap::new(),
        }
    }

    /// The seed of the planner's own draws.
    pub const fn seed(&self) -> &Seed {
        &self.seed
    }

    /// The rules in force.
    pub const fn rules(&self) -> &PlannerRules {
        &self.rules
    }

    /// Shows the planner the personas as they are stored now. A persona
    /// that is no longer among them is forgotten, with its pacing.
    pub fn set_personas(&mut self, personas: impl IntoIterator<Item = PersonaView>) {
        self.personas = personas
            .into_iter()
            .map(|persona| (persona.id, persona))
            .collect();
        let known = &self.personas;
        self.cadences
            .retain(|(persona, _), _| known.contains_key(persona));
        self.runs
            .retain(|persona, run| known.contains_key(persona) || run.busy.is_some());
    }

    /// Shows the planner which personas are still to be made. Nobody waits for
    /// one of them in the queue: work that only such a one could take is
    /// refused with a moment to ask again (F659).
    pub fn set_coming(&mut self, coming: Vec<Coming>) {
        self.coming = coming;
    }

    /// Stops every dispatch for a reason (a leak, the bandwidth cap), or
    /// lets them go again with `None`.
    pub fn set_stop(&mut self, stop: Option<Refusal>) {
        self.stop = stop;
    }

    /// Why nothing may be fetched, when that is so.
    pub const fn stop(&self) -> Option<Refusal> {
        self.stop
    }

    /// Queues one attempt at `now`.
    pub fn submit(&mut self, work: Work, now: Timestamp) -> Ticket {
        let priority = work.priority;
        self.queue.push(priority, Queued { work, since: now })
    }

    /// Takes waiting work out of the queue: its caller gave up. `false`
    /// when it already left.
    pub fn cancel(&mut self, ticket: Ticket) -> bool {
        self.queue.remove(ticket).is_some()
    }

    /// The domains that have work waiting, with the later sites of that
    /// work and the sites its domains' fetches were redirected to (F219),
    /// whose facts the plan reads.
    pub fn domains_waiting(&self) -> Vec<String> {
        let mut domains: Vec<String> = self
            .queue
            .iter()
            .flat_map(|(_, queued)| self.domains_of(&queued.work))
            .collect();
        domains.sort_unstable();
        domains.dedup();
        domains
    }

    /// [`Self::domains_waiting`] of one work, waiting or not.
    pub fn domains_of(&self, work: &Work) -> Vec<String> {
        let redirects = self
            .domains
            .get(&work.domain)
            .into_iter()
            .flat_map(|run| run.redirects.iter().map(|(site, _)| site));
        std::iter::once(&work.domain)
            .chain(work.legs.iter().map(|leg| &leg.domain))
            .chain(redirects)
            .cloned()
            .collect()
    }

    /// How many attempts of a priority wait.
    pub fn depth(&self, priority: Priority) -> usize {
        self.queue.len_of(priority)
    }

    /// Attempts in flight on a path.
    pub const fn in_flight(&self, render: Render) -> u32 {
        match render {
            Render::Browser => self.browser_in_flight,
            Render::Http => self.http_in_flight,
        }
    }

    /// How many personas are visiting a domain at `now`.
    pub fn visitors(&self, domain: &str, now: Timestamp) -> usize {
        self.cadences
            .iter()
            .filter(|((persona, on), cadence)| {
                on == domain && self.is_visiting(*persona, cadence, now)
            })
            .count()
    }

    /// When to plan again if nothing else happens; `None` when only an
    /// attempt's end or new work can change anything.
    pub const fn wake_at(&self) -> Option<Timestamp> {
        self.wake
    }

    fn busy(&self, persona: PersonaId) -> bool {
        self.runs
            .get(&persona)
            .is_some_and(|run| run.busy.is_some())
    }

    /// Whether the persona is making an attempt that reads the site: its own
    /// domain, or a later site of a flow.
    fn busy_on(&self, persona: PersonaId, site: &str) -> bool {
        let grant = self.runs.get(&persona).and_then(|run| run.busy);
        grant
            .and_then(|grant| self.grants.get(&grant))
            .is_some_and(|grant| {
                grant.domain.as_deref() == Some(site) || grant.legs.iter().any(|leg| leg == site)
            })
    }

    fn engine_load(&self, engine: Engine) -> u32 {
        self.per_engine.get(&engine).copied().unwrap_or(0)
    }

    /// A visit lasts while its persona is making a page of it, for
    /// `visit_idle` after its last page started, and through its own wait
    /// however long that is: a break that outlasts the idle limit is still
    /// the visit's break, and the persona is its visitor when it returns.
    fn is_visiting(&self, persona: PersonaId, cadence: &Cadence, now: Timestamp) -> bool {
        cadence.visiting
            && (self.busy(persona)
                || now.duration_since(cadence.last_start) < signed(self.rules.visit_idle)
                || now <= cadence.next_at + signed(self.rules.visitor_wait))
    }

    fn breaker_rules(&self, work: &Work) -> BreakerRules {
        BreakerRules {
            threshold: work.breaker_threshold,
            pause: work.breaker_pause,
            max_pause: self.rules.breaker_max_pause,
            trial_timeout: self.rules.breaker_trial_timeout,
        }
    }

    /// What a request is told whose site's trial was chosen in this very
    /// pass, at `now`: the same as one that asks a moment later, when the
    /// trial is under way ([`DomainBreaker::admission`], F561).
    fn beside_the_trial(&self, now: Timestamp) -> Looked {
        let ends = after(now, self.rules.breaker_trial_timeout);
        Looked::Refuse(Refusal::DomainPaused, Some(ends))
    }

    fn leg_breaker_rules(&self, leg: &Leg) -> BreakerRules {
        BreakerRules {
            threshold: leg.breaker_threshold,
            pause: leg.breaker_pause,
            max_pause: self.rules.breaker_max_pause,
            trial_timeout: self.rules.breaker_trial_timeout,
        }
    }

    /// What holds work of a site by the site's own limits now: the pause
    /// after server errors, its concurrency and its requests per minute.
    fn site_hold(&self, now: Timestamp, domain: &str, pacing: &PacingProfile) -> Option<SiteHold> {
        let run = self.domains.get(domain);
        if let Some(until) = run.and_then(|run| run.errors.paused_until(now)) {
            return Some(SiteHold::ErrorPause(until));
        }
        if run.is_some_and(|run| run.in_flight >= pacing.domain_concurrency) {
            return Some(SiteHold::Full);
        }
        let recent: Vec<Timestamp> = run.map_or_else(Vec::new, |run| {
            run.starts
                .iter()
                .filter(|at| now.duration_since(**at) < RPM_WINDOW)
                .copied()
                .collect()
        });
        if recent.len() >= usize::try_from(pacing.domain_rpm).unwrap_or(usize::MAX) {
            return Some(SiteHold::Rpm(recent.first().map(|at| *at + RPM_WINDOW)));
        }
        None
    }

    /// Looks at everything that waits, in order, and says what leaves and
    /// what is refused. `facts` holds what is stored about every domain
    /// with waiting work; work of a domain that is missing waits for the
    /// next call. Dispatched and refused work is out of the queue.
    pub fn plan(&mut self, now: Timestamp, facts: &HashMap<String, DomainFacts>) -> Vec<Decision> {
        let mut decisions = Vec::new();
        let mut wake: Option<Timestamp> = None;
        // Domains whose own limits hold their work: later work of the same
        // domain does not overtake.
        let mut held: HashSet<String> = HashSet::new();
        // Visitors that work earlier in the queue is waiting for.
        let mut claimed: HashSet<PersonaId> = HashSet::new();
        // Domains whose half-open breaker let its trial go in this pass.
        let mut trials: HashSet<String> = HashSet::new();
        let hours = self
            .queue
            .iter()
            .any(|(_, queued)| hours_matter(&queued.work));
        self.note_days(now, hours);
        self.note_redirect_cools(now, facts);
        self.end_barred_visits(now, facts);

        for ticket in self.queue.tickets() {
            let Some(queued) = self.queue.get(ticket) else {
                continue;
            };
            let domain = queued.work.domain.clone();
            if held.contains(&domain) {
                continue;
            }
            let Some(known) = facts.get(&domain) else {
                continue;
            };
            let Some(legs) = leg_facts(&queued.work, facts, &held) else {
                continue;
            };
            let looked = self.look(
                now,
                queued,
                (known, &legs),
                &mut claimed,
                &mut held,
                &trials,
            );
            match looked {
                Looked::Go {
                    persona,
                    trial,
                    woken,
                    paced,
                    leg_trials,
                } => {
                    let Some(queued) = self.queue.remove(ticket) else {
                        continue;
                    };
                    if trial {
                        trials.insert(domain);
                    }
                    for (leg, tried) in queued.work.legs.iter().zip(&leg_trials) {
                        if *tried {
                            trials.insert(leg.domain.clone());
                        }
                    }
                    decisions.push(Decision::Dispatch(self.dispatch(
                        now,
                        ticket,
                        &queued,
                        persona,
                        Flags {
                            trial,
                            woken,
                            paced,
                            leg_trials,
                        },
                    )));
                }
                Looked::GoPlain => {
                    let Some(queued) = self.queue.remove(ticket) else {
                        continue;
                    };
                    decisions.push(Decision::Plain(self.dispatch_plain(now, ticket, &queued)));
                }
                Looked::Wait(until) => wake = earlier(wake, until),
                Looked::Refuse(reason, retry_at) => {
                    self.queue.remove(ticket);
                    decisions.push(Decision::Refuse {
                        work: ticket,
                        reason,
                        retry_at,
                    });
                }
            }
        }
        self.wake = wake;
        decisions
    }

    /// Whether each persona is awake, and when it is up next, where a site
    /// looks at the hour.
    fn note_days(&mut self, now: Timestamp, matter: bool) {
        self.awake.clear();
        if !matter {
            return;
        }
        for view in self.personas.values() {
            let to_bed = self.days.to_bed(&view.seed, now, &view.timezone);
            let up = self.days.next_up(&view.seed, now, &view.timezone);
            self.awake.insert(view.id, (to_bed, up));
        }
    }

    /// The moment the first persona may take the work, when its caller
    /// stops waiting before any of them is let back to its sites
    /// ([`Work::wall_ends`]). `None` when one is before that, or is kept
    /// from it by nothing but its pacing, its hours or what is in flight;
    /// one that is not ready may be back at any time, unless it is known
    /// when its proxy is. `None` too when nobody is ready (F107).
    fn barred_past_wall(
        &self,
        now: Timestamp,
        queued: &Queued,
        (facts, legs): (&DomainFacts, &[&DomainFacts]),
    ) -> Option<Timestamp> {
        let work = &queued.work;
        // Once it is over nobody waits: the fetch is about to be a job's.
        let wall = work.wall_ends.filter(|wall| !work.plain && *wall > now)?;
        let mut first = None;
        for one in self.possible(now, queued, (facts, legs)) {
            if one.barred? <= wall {
                return None;
            }
            first = earlier(first, Some(self.reads_from(one.view, work, one.after)));
        }
        first?;
        let away = self.personas.values().filter(|view| !view.ready);
        for view in away.filter(|view| fits(work, view)) {
            let barred = self.barred_until(now, view, work, (facts, legs));
            let free = barred.max(view.ready_at)?;
            if free <= wall {
                return None;
            }
            first = earlier(first, Some(self.reads_from(view, work, free)));
        }
        first
    }

    /// When a persona that is let back to the work's sites at `free` reads:
    /// it is woken for a synchronous fetch, except where the hour is enforced,
    /// and never for a job.
    fn reads_from(&self, view: &PersonaView, work: &Work, free: Timestamp) -> Timestamp {
        if kept_by_night(work) {
            day::next_up(&view.seed, free, &view.timezone, self.days.rules())
        } else {
            free
        }
    }

    /// Decides one waiting request.
    #[allow(clippy::too_many_lines)] // One request against every rule, in order.
    fn look(
        &self,
        now: Timestamp,
        queued: &Queued,
        (facts, legs): (&DomainFacts, &[&DomainFacts]),
        claimed: &mut HashSet<PersonaId>,
        held: &mut HashSet<String>,
        trials: &HashSet<String>,
    ) -> Looked {
        let work = &queued.work;
        if let Some(reason) = self.stop {
            return Looked::Refuse(reason, None);
        }
        // Every later site of the attempt admits it as it would admit a
        // request of its own (F101): a paused site refuses it, and a
        // half-open one lets it go as its one trial.
        let mut leg_trials = Vec::with_capacity(work.legs.len());
        for (leg, known) in work.legs.iter().zip(legs) {
            let mut tried = false;
            if let Some(breaker) = &known.breaker {
                match breaker.admission(now, &self.leg_breaker_rules(leg)) {
                    Admission::Flow => {}
                    Admission::Trial if !trials.contains(&leg.domain) => tried = true,
                    Admission::Trial => return self.beside_the_trial(now),
                    Admission::Paused { until } => {
                        return Looked::Refuse(Refusal::DomainPaused, until);
                    }
                }
            }
            leg_trials.push(tried);
        }
        let mut trial = false;
        if let Some(breaker) = &facts.breaker
            && work.plain
        {
            // A plain client waits only for the pause itself (F126): it is
            // never a breaker's trial and never counts on one, so once the
            // pause has run out it goes on while the breaker waits for a
            // persona's trial.
            if breaker.is_open(now) {
                return Looked::Refuse(Refusal::DomainPaused, breaker.paused_until);
            }
        } else if let Some(breaker) = &facts.breaker {
            match breaker.admission(now, &self.breaker_rules(work)) {
                Admission::Flow => {}
                Admission::Trial if !trials.contains(&work.domain) => trial = true,
                Admission::Trial => return self.beside_the_trial(now),
                Admission::Paused { until } => {
                    return Looked::Refuse(Refusal::DomainPaused, until);
                }
            }
        }
        // Its caller would wait in vain, whatever else holds the domain.
        if let Some(first) = self.barred_past_wall(now, queued, (facts, legs)) {
            return Looked::Refuse(Refusal::NoPersona, Some(first));
        }
        if let Some(at) = work.not_before.filter(|at| *at > now) {
            return Looked::Wait(Some(at));
        }

        // The domain's own limits.
        let run = self.domains.get(&work.domain);
        if let Some(until) = run.and_then(|run| run.errors.paused_until(now)) {
            held.insert(work.domain.clone());
            return self.wait_or_give_up(work, Some(until), Refusal::ServerErrors);
        }
        if run.is_some_and(|run| run.in_flight >= work.pacing.domain_concurrency) {
            held.insert(work.domain.clone());
            return Looked::Wait(None);
        }
        let in_minute = run.map_or(0, |run| {
            run.starts
                .iter()
                .filter(|at| now.duration_since(**at) < RPM_WINDOW)
                .count()
        });
        if in_minute >= usize::try_from(work.pacing.domain_rpm).unwrap_or(usize::MAX) {
            held.insert(work.domain.clone());
            let oldest = run.and_then(|run| {
                run.starts
                    .iter()
                    .find(|at| now.duration_since(**at) < RPM_WINDOW)
            });
            return Looked::Wait(oldest.map(|at| *at + RPM_WINDOW));
        }
        // The later sites' own limits hold the attempt too; they hold no
        // other work of this domain.
        for leg in &work.legs {
            match self.site_hold(now, &leg.domain, &leg.pacing) {
                None => {}
                Some(SiteHold::ErrorPause(until)) => {
                    return self.wait_or_give_up(work, Some(until), Refusal::ServerErrors);
                }
                Some(SiteHold::Full) => return Looked::Wait(None),
                Some(SiteHold::Rpm(until)) => return Looked::Wait(until),
            }
        }

        // The global limits.
        let full = match work.render {
            Render::Browser => self.browser_in_flight >= self.rules.max_browser_sessions,
            Render::Http => self.http_in_flight >= self.rules.max_http_inflight,
        };
        if full {
            return Looked::Wait(None);
        }
        // A plain client needs nothing more: no persona makes its attempt.
        if work.plain {
            return Looked::GoPlain;
        }

        let possible = self.possible(now, queued, (facts, legs));
        if possible.is_empty() {
            if self.only_browser_only(work) && self.made_later(work, now).is_none() {
                return Looked::Refuse(Refusal::LevelUnavailable, None);
            }
            // Nobody ready now: an outage of the pool says nothing about
            // the request, and it is worth asking again (F107): when the
            // first backoff of a proxy that keeps one ends, or a minute on
            // when nobody knows (F156). Nobody at all: it never will be.
            let again = self.ready_again(work, now);
            return Looked::Refuse(Refusal::NoPersona, again);
        }
        let ready = |one: &Possible<'_>| one.at.is_some_and(|at| at <= now);

        // A pinned request has one persona and waits for it.
        if work.pin.is_some() {
            let Some(only) = possible.first() else {
                return Looked::Refuse(Refusal::NoPersona, None);
            };
            if ready(only) {
                if let Some(at) = self.spaced(now, only) {
                    return Looked::Wait(Some(at));
                }
                return self.go(now, only, (trial, &leg_trials), work);
            }
            return self.wait_or_give_up(work, only.at, Refusal::NoPersona);
        }

        // A persona whose proxy failed a moment ago is set aside for one
        // that could start before the suspicion ends (F108); the work looks
        // again when it ends, when the one set aside may be the first.
        let (possible, recheck) = set_suspects_aside(possible);
        let looked = self.choose(now, work, &possible, claimed, facts, (trial, &leg_trials));
        let looked = match (looked, recheck) {
            (Looked::Wait(at), Some(recheck)) => Looked::Wait(earlier(at, Some(recheck))),
            (Looked::Refuse(Refusal::NoPersona, Some(at)), Some(recheck)) if at > recheck => {
                self.wait_or_give_up(work, Some(recheck), Refusal::NoPersona)
            }
            (looked, _) => looked,
        };
        match looked {
            // One that is not ready now, and is known to be back sooner, is
            // waited for as one that is ready would be (F537).
            Looked::Refuse(Refusal::NoPersona, Some(at)) => {
                match self.first_back(now, work, &possible, (facts, legs)) {
                    Some(back) if back < at => {
                        self.wait_or_give_up(work, Some(back), Refusal::NoPersona)
                    }
                    _ => looked,
                }
            }
            looked => looked,
        }
    }

    /// When the first persona that may take the work, is not ready now and is
    /// known to be back, may start: it is back then ([`back_at`]), it cools on
    /// none of the work's sites and is up. One of whom nobody knows when it is
    /// back does not count: a job that waited for it would say neither why nor
    /// until when (F130). `None` while the domain has no room for another
    /// visitor, or the job has the visitors it may have.
    fn first_back(
        &self,
        now: Timestamp,
        work: &Work,
        possible: &[Possible<'_>],
        (facts, legs): (&DomainFacts, &[&DomainFacts]),
    ) -> Option<Timestamp> {
        let seats = usize::try_from(work.pacing.domain_concurrency).unwrap_or(usize::MAX);
        if self.visitors(&work.domain, now) >= seats || has_its_visitors(work, possible) {
            return None;
        }
        self.personas
            .values()
            .filter(|view| !view.ready && view.ready_at.is_some() && fits(work, view))
            .map(|view| {
                let back = back_at(view.ready_at, now);
                let barred = self.barred_until(now, view, work, (facts, legs));
                let free = barred.map_or(back, |until| until.max(back));
                self.reads_from(view, work, free)
            })
            .min()
    }

    /// Decides one waiting request among the personas that may take it:
    /// a visitor, a new visitor when there is room, or the first who can.
    /// `trials` says whether the attempt is the half-open trial of its
    /// domain and of each later site of a flow (F101).
    #[allow(clippy::too_many_lines)] // Every way a persona may take it, in order.
    fn choose(
        &self,
        now: Timestamp,
        work: &Work,
        possible: &[Possible<'_>],
        claimed: &mut HashSet<PersonaId>,
        facts: &DomainFacts,
        trials: (bool, &[bool]),
    ) -> Looked {
        let ready = |one: &Possible<'_>| one.at.is_some_and(|at| at <= now);

        // A job that has the visitors it may have on the domain stays with
        // them; another persona comes only for one that cannot go on.
        let possible = match &work.visitors {
            Some(visitors) => {
                let staying: Vec<Possible<'_>> = possible
                    .iter()
                    .filter(|one| visitors.known.contains(&one.view.id) && one.barred.is_none())
                    .copied()
                    .collect();
                let full = staying.len() >= usize::try_from(visitors.max.max(1)).unwrap_or(1);
                if full { staying } else { possible.to_vec() }
            }
            _ => possible.to_vec(),
        };
        let possible = keep_off_blocked_subnets(work, possible, now);

        // Nobody it may have could start within its patience (a cooling,
        // the daily cap, the night, a long break): it is told when the
        // first of them can, instead of waiting in the queue for that
        // (spec §16.6, F130). A visit that ends first leaves room for
        // nobody who could start sooner. Only a wait that is known is too
        // long: one who could start now but is making an attempt is waited
        // for, as below (follow-up F54).
        if let Some(limit) = work.give_up_at
            && let Some(soonest) = possible.iter().map(|one| one.after).min()
            && soonest > now
            && soonest > limit
        {
            return Looked::Refuse(Refusal::NoPersona, Some(soonest));
        }

        // A persona that is visiting takes the work when its slot is open.
        let visitor = possible
            .iter()
            .filter(|one| one.visiting && ready(one) && !claimed.contains(&one.view.id))
            .min_by_key(|one| (one.at, one.view.id));
        if let Some(visitor) = visitor {
            if let Some(at) = self.spaced(now, visitor) {
                return Looked::Wait(Some(at));
            }
            return self.go(now, visitor, trials, work);
        }
        // One whose slot opens soon is waited for: the work is its.
        let patience = signed(self.rules.visitor_wait);
        let soon = possible
            .iter()
            .filter(|one| one.visiting && !claimed.contains(&one.view.id))
            .filter_map(|one| one.at.map(|at| (at, one)))
            .filter(|(at, one)| match work.priority {
                Priority::Sync => *at <= now + patience,
                // A job waits out a gap of any length, and a break that is
                // nearly over.
                Priority::Job => !one.on_break || *at <= now + patience,
            })
            .min_by_key(|(at, one)| (*at, one.view.id));
        if let Some((at, one)) = soon {
            claimed.insert(one.view.id);
            return self.wait_or_give_up(work, Some(at), Refusal::NoPersona);
        }

        // Otherwise a new visitor, when there is room for one (D37). A
        // synchronous request goes past the room for a visitor's break
        // only: when every visitor that could take it is on a break that
        // does not end within `visitor_wait`. A visitor in a gap or in
        // the middle of a page is waited for, however many synchronous
        // requests wait for it (F106). One that no visitor could take (it
        // excludes them, or asks for an engine or a country they lack) has
        // nobody to wait for, and starts a visit as for a break.
        let visiting = self.visitors(&work.domain, now);
        let room = visiting < usize::try_from(work.pacing.domain_concurrency).unwrap_or(usize::MAX);
        let past_room = !room
            && work.priority == Priority::Sync
            && possible.iter().filter(|one| one.visiting).all(|one| {
                // The break after a burst is booked as its last page
                // begins: until that has ended, it is on a page (F538). One
                // that reads another site meanwhile is on its break (F618).
                one.on_break
                    && !self.busy_on(one.view.id, &work.domain)
                    && one.after > now + patience
            });
        if room || past_room {
            // After a block, one whose own pause before the retry has not
            // ended yet competes as well: who takes the retry is decided by
            // where the addresses are, not by whose pause is the shortest
            // (F168).
            let after_block = !work.avoid.is_empty();
            let fresh: Vec<&Possible<'_>> = possible
                .iter()
                .filter(|one| !one.visiting && (ready(one) || (after_block && one.pausing)))
                .collect();
            if !fresh.is_empty() {
                let candidates: Vec<Candidate> = fresh
                    .iter()
                    .map(|one| self.candidate(now, one, work, facts))
                    .collect();
                let prefer_awake = work.active_hours != ActiveHoursMode::Ignore;
                let best = selection::best(&candidates, prefer_awake);
                // The draw of a tie is the planner's, but looking must not
                // move it: a request that then waits would change what the
                // next one draws. A retry draws from its own seed among the
                // best, ready or in their pause, so that every look draws
                // the same one and the tie is not settled by pace.
                let retry_seed = work
                    .retry_pause
                    .filter(|_| after_block)
                    .map(|retry| retry.seed);
                let (among, mut rng) = match retry_seed {
                    Some(seed) => (best, seed.child("tie").rng()),
                    None => (
                        best.into_iter()
                            .filter(|index| fresh.get(*index).is_some_and(|one| ready(one)))
                            .collect(),
                        self.seed
                            .child("tie")
                            .child(&format!("{}:{}", work.domain, now.as_millisecond()))
                            .rng(),
                    ),
                };
                if let Some(index) = selection::draw(&among, &mut rng)
                    && let Some(chosen) = fresh.get(index)
                {
                    if !ready(chosen) {
                        // In its pause: the retry waits for it, never
                        // longer than that pause.
                        return self.wait_or_give_up(work, chosen.at, Refusal::NoPersona);
                    }
                    if let Some(at) = self.spaced(now, chosen) {
                        return Looked::Wait(Some(at));
                    }
                    return self.go(now, chosen, trials, work);
                }
            }
        }

        // Nobody can start now: wait for the first who can. Work is given
        // up only for a wait that is known to be too long: one who is
        // making an attempt counts from what it waits for besides, and one
        // whose slot is open waits for nothing but the end of its page,
        // which nobody knows before it comes; one that earlier work waits
        // for counts from its slot, after which the work behind may have
        // it. A job used to give up on its visitors for the long break of
        // one of them while the others were reading, and its site stood
        // still for that break (follow-up F54).
        let waiting_for = possible
            .iter()
            .filter(|one| room || one.visiting || past_room);
        // Nobody it may have is visiting and there is no room for a new
        // visitor: the domain's visitors are ones it may not have (a job's
        // retry leaves out the persona that failed, which may be the
        // domain's one visitor). Then the work waits for a visit to end,
        // and is looked at again when the first one does; before, nothing
        // planned it again, and a crawl's page waited for good (QA round
        // three, lock-01).
        let room_at = waiting_for
            .clone()
            .next()
            .is_none()
            .then(|| self.first_visit_end(&work.domain, now))
            .flatten();
        let first = waiting_for
            .clone()
            .filter(|one| !claimed.contains(&one.view.id))
            .filter_map(|one| one.at)
            .min();
        let back = waiting_for.map(|one| one.after).min();
        match back {
            Some(back) if back > now => {
                match self.wait_or_give_up(work, Some(back), Refusal::NoPersona) {
                    // The end of an attempt plans again by itself.
                    Looked::Wait(_) => Looked::Wait(first),
                    refused => refused,
                }
            }
            // Nobody to wait for but the end of a visit: then, or refused
            // with that moment past the work's patience.
            _ if room_at.is_some() => self.wait_or_give_up(work, room_at, Refusal::NoPersona),
            // Everyone who could is making an attempt, or is spoken for.
            _ => Looked::Wait(first),
        }
    }

    /// When the first visit of the domain ends by itself ([`Self::visit_end`]).
    /// `None` when none does: a visitor that is making an attempt plans
    /// again when the attempt ends.
    fn first_visit_end(&self, domain: &str, now: Timestamp) -> Option<Timestamp> {
        self.cadences
            .iter()
            .filter(|((persona, on), cadence)| {
                on == domain && self.is_visiting(*persona, cadence, now)
            })
            .filter_map(|((persona, _), cadence)| self.visit_end(*persona, cadence))
            .filter(|end| *end > now)
            .min()
    }

    /// When a persona has to wait because another persona's start left a
    /// moment ago; `None` when it may start: its own slot times it, or the
    /// last such start was its own.
    fn spaced(&self, now: Timestamp, one: &Possible<'_>) -> Option<Timestamp> {
        if one.paced || self.last_spaced == Some(one.view.id) {
            return None;
        }
        self.next_free_start.filter(|at| *at > now)
    }

    /// When the work is worth looking at again, when a persona that may
    /// take it exists though none is ready now: what keeps it is a state of
    /// the moment (its proxy in backoff, a cooling, a warm-up), not the
    /// request. The earliest moment one of them is known to be ready
    /// again, the end of its proxy's backoff, else [`UNREADY_RECHECK`] from
    /// now (F156: a backoff may last an hour, and the work was looked at
    /// every minute of it). One that is still to be made counts too
    /// ([`Self::made_later`]). `None` when nobody could ever take it.
    fn ready_again(&self, work: &Work, now: Timestamp) -> Option<Timestamp> {
        self.personas
            .values()
            .filter(|view| !view.ready && fits(work, view))
            .map(|view| back_at(view.ready_at, now))
            .chain(self.made_later(work, now))
            .min()
    }

    /// When a persona that is still to be made may take the work, when one
    /// may: as for one whose proxy keeps it, the end of that proxy's backoff,
    /// else [`UNREADY_RECHECK`] from now (F659: such work failed for good,
    /// moments before the persona was there).
    fn made_later(&self, work: &Work, now: Timestamp) -> Option<Timestamp> {
        self.coming
            .iter()
            .filter(|one| one.fits(work))
            .map(|one| back_at(one.not_before, now))
            .min()
    }

    /// Whether work on the http path has personas that may serve it, ready
    /// or not, and none of their browsers' majors has an http profile
    /// ([`PersonaView::level_one`]). Personas set aside for the work count:
    /// one with an http path that is set aside leaves the work to wait for
    /// another, as any work does.
    fn only_browser_only(&self, work: &Work) -> bool {
        if work.render != Render::Http {
            return false;
        }
        let mut fitting = self
            .personas
            .values()
            .filter(|view| {
                work.pin.is_none_or(|pin| pin == view.id)
                    && work.engines.contains(&view.engine)
                    && work.countries.as_ref().is_none_or(|countries| {
                        view.country
                            .is_some_and(|country| countries.contains(&country))
                    })
            })
            .peekable();
        fitting.peek().is_some() && fitting.all(|view| !view.level_one)
    }

    /// Waits until `until`, unless the request would rather be refused
    /// than wait that long: then with `reason`, what holds it (a persona
    /// it waits for, the site's own pause).
    #[allow(clippy::unused_self)]
    fn wait_or_give_up(&self, work: &Work, until: Option<Timestamp>, reason: Refusal) -> Looked {
        match (until, work.give_up_at) {
            (Some(until), Some(limit)) if until > limit => Looked::Refuse(reason, Some(until)),
            _ => Looked::Wait(until),
        }
    }

    #[allow(clippy::unused_self)]
    fn go(
        &self,
        _now: Timestamp,
        one: &Possible<'_>,
        (trial, leg_trials): (bool, &[bool]),
        work: &Work,
    ) -> Looked {
        Looked::Go {
            persona: one.view.id,
            trial,
            // Asleep, and the hour matters: it reads the one page.
            woken: !one.awake && work.active_hours != ActiveHoursMode::Ignore,
            paced: one.paced,
            leg_trials: leg_trials.to_vec(),
        }
    }

    /// Until when a persona is kept from the work's sites, when it is: it
    /// cools on one of them after a block, or has reached its daily cap
    /// there.
    fn barred_until(
        &self,
        now: Timestamp,
        view: &PersonaView,
        work: &Work,
        (facts, legs): (&DomainFacts, &[&DomainFacts]),
    ) -> Option<Timestamp> {
        let own = (facts, &work.pacing);
        let later = legs.iter().zip(&work.legs);
        let sites = std::iter::once(own).chain(later.map(|(known, leg)| (*known, &leg.pacing)));
        let mut barred = None;
        for (known, pacing) in sites {
            barred = barred.max(kept_from(now, view, known, pacing));
        }
        // A site a fetch of the domain was redirected to holds a persona
        // that cools there, as a later site does (F219); not the site's
        // scout, which asks for no page of it.
        let cools = self.redirect_cools.get(&work.domain).into_iter().flatten();
        for (persona, until) in cools {
            if *persona == view.id && !work.scout {
                barred = barred.max(Some(*until));
            }
        }
        barred
    }

    /// Every persona that could serve the work, and when. A persona that
    /// may not read one of the work's later sites now (it cools there, has
    /// reached its daily cap there, sleeps by that site's hours, or its gap
    /// there has not run out) is held as it would be on the domain itself.
    #[allow(clippy::too_many_lines)] // One persona against every rule of every site.
    fn possible<'a>(
        &'a self,
        now: Timestamp,
        queued: &Queued,
        (facts, legs): (&DomainFacts, &[&DomainFacts]),
    ) -> Vec<Possible<'a>> {
        let work = &queued.work;
        let mut possible = Vec::new();
        for view in self.personas.values() {
            if !view.ready || !fits(work, view) {
                continue;
            }
            let barred = self.barred_until(now, view, work, (facts, legs));
            let mut at = barred.unwrap_or(now);
            // Where the hour is not looked at, everyone counts as awake.
            let always_up = (Some(Timestamp::MAX), now);
            let (to_bed, up) = if hours_matter(work) {
                self.awake.get(&view.id).copied().unwrap_or(always_up)
            } else {
                always_up
            };
            let awake = to_bed.is_some();
            let sleeps_through = !awake && kept_by_night(work);
            if sleeps_through {
                at = at.max(up);
            }
            // Its gap on a later site is no gap of its own on the domain.
            let mut seat_unknown = false;
            for leg in &work.legs {
                if let Some(cadence) = self.cadences.get(&(view.id, leg.domain.clone())) {
                    at = at.max(cadence.next_at);
                }
                // And a later site keeps to its own `domain_concurrency` as
                // the domain does: while as many others visit it as it
                // allows, the persona waits for a visit to end (F188).
                match self.leg_seat(now, view.id, leg, work.priority) {
                    Seat::Open => {}
                    Seat::At(when) => at = at.max(when),
                    Seat::Unknown => seat_unknown = true,
                }
            }
            let mut pause_until = None;
            if let Some(retry) = &work.retry_pause {
                // A retry leaves a pause after the block, at the pace of
                // the persona that makes it.
                let pause = retry_pause(&retry.pause, pacing_factor(&view.seed), &retry.seed);
                let until = after(queued.since, pause);
                pause_until = Some(until);
                at = at.max(until);
            }
            // Whether anything but the persona's own pacing delays it.
            let held_back = at > now;
            let cadence = self.cadences.get(&(view.id, work.domain.clone()));
            if let Some(cadence) = cadence {
                at = at.max(cadence.next_at);
            }
            // By then it may have gone to bed, and reads in the morning (F589).
            let in_bed = kept_by_night(work) && at > up && to_bed.is_none_or(|to_bed| at >= to_bed);
            if in_bed {
                at = day::next_up(&view.seed, at, &view.timezone, self.days.rules());
            }
            let in_use = self.busy(view.id)
                || seat_unknown
                || (work.render == Render::Browser
                    && self.engine_load(view.engine) >= self.rules.max_per_engine);
            possible.push(Possible {
                view,
                at: (!in_use).then_some(at),
                after: at,
                awake,
                woken: !awake && !sleeps_through,
                visiting: !held_back
                    && !in_bed
                    && cadence.is_some_and(|cadence| self.is_visiting(view.id, cadence, now)),
                on_break: cadence.is_some_and(|cadence| cadence.on_break),
                paced: cadence.is_some_and(|cadence| {
                    let open_for = now.duration_since(cadence.next_at);
                    open_for >= SignedDuration::ZERO && open_for < PACED_TOLERANCE
                }),
                barred,
                suspect_until: self
                    .runs
                    .get(&view.id)
                    .and_then(|run| run.proxy_failed_at)
                    .map(|at| at + PROXY_SUSPICION)
                    .filter(|until| *until > now),
                // Its own pause ends last: nothing else holds it longer.
                pausing: !in_use
                    && barred.is_none()
                    && pause_until.is_some_and(|until| until > now && until >= at),
            });
        }
        possible
    }

    /// Whether `persona` has a seat on a later site of an attempt (F188): a
    /// flow's `goto` reads the site as a request of its own would, so while
    /// as many other personas visit it as its `domain_concurrency` allows,
    /// the persona waits for one of their visits to end, and a visitor of
    /// the site is the one that can take the flow now. A synchronous
    /// request goes past the seats for a break only, as on its own domain.
    fn leg_seat(&self, now: Timestamp, persona: PersonaId, leg: &Leg, priority: Priority) -> Seat {
        let own = self
            .cadences
            .get(&(persona, leg.domain.clone()))
            .is_some_and(|cadence| self.is_visiting(persona, cadence, now));
        if own {
            return Seat::Open;
        }
        let others: Vec<(PersonaId, &Cadence)> = self
            .cadences
            .iter()
            .filter(|((visitor, on), cadence)| {
                *visitor != persona && *on == leg.domain && self.is_visiting(*visitor, cadence, now)
            })
            .map(|((visitor, _), cadence)| (*visitor, cadence))
            .collect();
        let seats = usize::try_from(leg.pacing.domain_concurrency).unwrap_or(usize::MAX);
        if others.len() < seats {
            return Seat::Open;
        }
        let patience = signed(self.rules.visitor_wait);
        if priority == Priority::Sync
            && others.iter().all(|(visitor, cadence)| {
                !self.busy_on(*visitor, &leg.domain)
                    && cadence.on_break
                    && cadence.next_at > now + patience
            })
        {
            return Seat::Open;
        }
        // Enough visits have to end to leave one seat: the one that ends
        // that many visits after the first. One whose visitor is making an
        // attempt ends with that attempt at the earliest, which nobody
        // knows before it comes.
        let mut ends: Vec<Option<Timestamp>> = others
            .iter()
            .map(|(visitor, cadence)| self.visit_end(*visitor, cadence))
            .collect();
        ends.sort_by_key(|end| (end.is_none(), *end));
        match ends.get(others.len() - seats) {
            Some(Some(end)) => Seat::At(*end),
            _ => Seat::Unknown,
        }
    }

    /// When a visit is over if its persona takes no other page of it, as
    /// [`Self::is_visiting`] counts it; `None` while the persona is making
    /// an attempt.
    fn visit_end(&self, persona: PersonaId, cadence: &Cadence) -> Option<Timestamp> {
        if self.busy(persona) {
            return None;
        }
        let idle = cadence.last_start + signed(self.rules.visit_idle);
        let wait =
            cadence.next_at + signed(self.rules.visitor_wait) + SignedDuration::from_millis(1);
        Some(idle.max(wait))
    }

    fn candidate(
        &self,
        now: Timestamp,
        one: &Possible<'_>,
        work: &Work,
        facts: &DomainFacts,
    ) -> Candidate {
        let state = facts.states.get(&one.view.id);
        let recent_load = self.runs.get(&one.view.id).map_or(0, |run| {
            run.recent
                .iter()
                .filter(|at| now.duration_since(**at) < LOAD_WINDOW)
                .count()
        });
        Candidate {
            persona: one.view.id,
            country_preferred: one
                .view
                .country
                .is_some_and(|country| work.prefer_countries.contains(&country)),
            visited_last_hour: state
                .and_then(|state| state.last_request_at)
                .is_some_and(|at| now.duration_since(at) < FRESH_WINDOW),
            recent_load: u32::try_from(recent_load).unwrap_or(u32::MAX),
            previous_ok: state
                .and_then(|state| state.last_outcome)
                .is_some_and(crate::outcome::Outcome::is_success),
            awake: one.awake,
            same_subnet_as_blocked: work
                .avoid
                .iter()
                .any(|network| network.shares_subnet(&one.view.network)),
            same_asn_as_blocked: work
                .avoid
                .iter()
                .any(|network| network.shares_asn(&one.view.network)),
        }
    }

    /// Books an attempt that leaves now.
    #[allow(clippy::too_many_lines)] // Every counter an attempt moves, in one place.
    fn dispatch(
        &mut self,
        now: Timestamp,
        ticket: Ticket,
        queued: &Queued,
        persona: PersonaId,
        flags: Flags,
    ) -> Dispatch {
        let Flags {
            trial,
            woken,
            paced,
            leg_trials,
        } = flags;
        let work = &queued.work;
        let (engine, persona_seed) = self
            .personas
            .get(&persona)
            .map_or((Engine::Chromium, self.seed), |view| {
                (view.engine, view.seed)
            });
        let factor = pacing_factor(&persona_seed);

        let Booked {
            starts_visit,
            page_of_visit,
            next_slot,
            pacing_seed,
            ends_burst,
            ends_visit,
        } = self.book(
            now,
            (persona, &persona_seed, factor),
            (&work.domain, work.pacing),
            woken,
        );
        // The later sites are visited by the same persona in the same
        // attempt: each is a page of its own on that site's pacing, and
        // counts toward that site's limits until the attempt ends.
        let mut legs = Vec::with_capacity(work.legs.len());
        for (leg, tried) in work
            .legs
            .iter()
            .zip(leg_trials.iter().copied().chain(std::iter::repeat(false)))
        {
            let booked = self.book(
                now,
                (persona, &persona_seed, factor),
                (&leg.domain, leg.pacing),
                woken,
            );
            let site = self.domains.entry(leg.domain.clone()).or_default();
            prune(&mut site.starts, now, RPM_WINDOW);
            site.starts.push_back(now);
            site.in_flight += 1;
            legs.push(LegDispatch {
                domain: leg.domain.clone(),
                trial: tried,
                breaker: self.leg_breaker_rules(leg),
                starts_visit: booked.starts_visit,
            });
        }

        if !paced {
            let spacing = self
                .rules
                .visit_start_spacing
                .scaled(factor)
                .sample(&mut self.rng);
            // Whole milliseconds, like every other wait.
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let spacing = StdDuration::from_millis(spacing.max(0.0).round() as u64);
            self.next_free_start = Some(after(now, spacing));
            self.last_spaced = Some(persona);
        }

        let run = self.runs.entry(persona).or_default();
        prune(&mut run.recent, now, LOAD_WINDOW);
        run.recent.push_back(now);
        let grant = GrantId(self.next_grant);
        self.next_grant += 1;
        run.busy = Some(grant);
        match work.render {
            Render::Browser => {
                self.browser_in_flight += 1;
                *self.per_engine.entry(engine).or_insert(0) += 1;
            }
            Render::Http => self.http_in_flight += 1,
        }
        let domain = self.domains.entry(work.domain.clone()).or_default();
        prune(&mut domain.starts, now, RPM_WINDOW);
        domain.starts.push_back(now);
        domain.in_flight += 1;
        self.grants.insert(
            grant,
            Grant {
                persona: Some(persona),
                engine,
                render: work.render,
                domain: Some(work.domain.clone()),
                legs: work.legs.iter().map(|leg| leg.domain.clone()).collect(),
            },
        );

        Dispatch {
            work: ticket,
            grant,
            at: now,
            persona,
            domain: work.domain.clone(),
            render: work.render,
            waited: now.duration_since(queued.since),
            starts_visit,
            page_of_visit,
            ends_burst,
            ends_visit,
            next_slot,
            trial,
            woken,
            pacing_seed,
            breaker: self.breaker_rules(work),
            legs,
        }
    }

    /// Books a page of a persona on a site's pacing: the gap to its next
    /// page there is drawn, and whether the page starts, or ends, its visit.
    fn book(
        &mut self,
        now: Timestamp,
        (persona, persona_seed, factor): (PersonaId, &Seed, f64),
        (domain, pacing): (&str, PacingProfile),
        woken: bool,
    ) -> Booked {
        let key = (persona, domain.to_owned());
        let fresh = || {
            let seed = Seed::derive(
                "cadence",
                &[
                    persona_seed.as_bytes(),
                    domain.as_bytes(),
                    &now.as_millisecond().to_le_bytes(),
                ],
            );
            Cadence {
                sampler: PacingSampler::new(pacing.for_persona(factor), seed),
                seed,
                profile: pacing,
                next_at: now,
                on_break: false,
                visiting: false,
                last_start: now,
                pages: 0,
            }
        };
        let visiting = self
            .cadences
            .get(&key)
            .is_some_and(|cadence| self.is_visiting(persona, cadence, now));
        let cadence = self.cadences.entry(key).or_insert_with(fresh);
        if cadence.profile != pacing {
            // The pacing in force changed: the persona paces anew.
            *cadence = fresh();
        }
        let starts_visit = !visiting;
        if starts_visit {
            cadence.pages = 0;
        }
        let gap = cadence.sampler.next_gap();
        cadence.next_at = now + signed(gap.wait);
        cadence.on_break = gap.after_burst;
        cadence.visiting = !(gap.after_visit || woken);
        cadence.pages = cadence.pages.saturating_add(1);
        cadence.last_start = now;
        Booked {
            starts_visit,
            page_of_visit: cadence.pages,
            next_slot: cadence.next_at,
            pacing_seed: cadence.seed,
            ends_burst: cadence.on_break,
            ends_visit: !cadence.visiting,
        }
    }

    /// Books a plain client's attempt that leaves now: the domain's counts
    /// and the http path's, nothing of a persona's.
    fn dispatch_plain(&mut self, now: Timestamp, ticket: Ticket, queued: &Queued) -> PlainDispatch {
        let work = &queued.work;
        let grant = GrantId(self.next_grant);
        self.next_grant += 1;
        self.http_in_flight += 1;
        let domain = self.domains.entry(work.domain.clone()).or_default();
        prune(&mut domain.starts, now, RPM_WINDOW);
        domain.starts.push_back(now);
        domain.in_flight += 1;
        self.grants.insert(
            grant,
            Grant {
                persona: None,
                // No browser is held; the engine is never read for it.
                engine: Engine::Chromium,
                render: Render::Http,
                domain: Some(work.domain.clone()),
                legs: Vec::new(),
            },
        );
        PlainDispatch {
            work: ticket,
            grant,
            domain: work.domain.clone(),
            waited: now.duration_since(queued.since),
        }
    }

    /// Takes a persona and a browser session for the manager's own work: a
    /// warm-up visit or a scheduled self-test. It never waits and comes
    /// last, after synchronous requests and jobs: it is refused when the
    /// persona is in use, when no session is free, and when it would take
    /// the last free session while work waits for one.
    ///
    /// # Errors
    ///
    /// [`Held`] says why not.
    pub fn reserve(&mut self, persona: PersonaId, honour_stop: bool) -> Result<GrantId, Held> {
        self.take(persona, honour_stop, true)
    }

    /// Takes a persona and a browser session for a self-test an operator
    /// asked for. It counts as a synchronous request: it leaves no session
    /// to work that waits, and no stop holds it. It never waits either.
    ///
    /// # Errors
    ///
    /// [`Held`] when the persona is in use, unknown, or no session is free.
    pub fn reserve_for_operator(&mut self, persona: PersonaId) -> Result<GrantId, Held> {
        self.take(persona, false, false)
    }

    /// A reservation outside the queue. With `yields` the last free session
    /// is left to work that waits for one.
    fn take(
        &mut self,
        persona: PersonaId,
        honour_stop: bool,
        yields: bool,
    ) -> Result<GrantId, Held> {
        if honour_stop && let Some(reason) = self.stop {
            return Err(Held::Stopped(reason));
        }
        let Some(view) = self.personas.get(&persona) else {
            return Err(Held::UnknownPersona);
        };
        let engine = view.engine;
        if self.busy(persona) {
            return Err(Held::PersonaBusy);
        }
        let waiting = yields
            && self
                .queue
                .iter()
                .any(|(_, queued)| queued.work.render == Render::Browser);
        let reserve = u32::from(waiting);
        if self.browser_in_flight + reserve >= self.rules.max_browser_sessions
            || self.engine_load(engine) + reserve >= self.rules.max_per_engine
        {
            return Err(Held::NoSlot);
        }
        let grant = GrantId(self.next_grant);
        self.next_grant += 1;
        self.runs.entry(persona).or_default().busy = Some(grant);
        self.browser_in_flight += 1;
        *self.per_engine.entry(engine).or_insert(0) += 1;
        self.grants.insert(
            grant,
            Grant {
                persona: Some(persona),
                engine,
                render: Render::Browser,
                domain: None,
                legs: Vec::new(),
            },
        );
        Ok(grant)
    }

    /// Who cools on a site that a fetch of a domain with waiting work was
    /// redirected to, by domain, and until when that holds them from the
    /// domain: the end of the cooldown, or [`REDIRECT_MEMORY`] after the
    /// last fetch that ended there, whichever comes first (F219).
    fn note_redirect_cools(&mut self, now: Timestamp, facts: &HashMap<String, DomainFacts>) {
        self.redirect_cools.clear();
        for (name, run) in &mut self.domains {
            run.redirects
                .retain(|(_, at)| now.duration_since(*at) < REDIRECT_MEMORY);
            let mut cools = Vec::new();
            for (site, at) in &run.redirects {
                let Some(known) = facts.get(site) else {
                    continue;
                };
                let forgotten = at.checked_add(REDIRECT_MEMORY).unwrap_or(Timestamp::MAX);
                cools.extend(known.states.iter().filter_map(|(persona, state)| {
                    state
                        .cooldown_until
                        .filter(|until| *until > now)
                        .map(|until| (*persona, until.min(forgotten)))
                }));
            }
            if !cools.is_empty() {
                self.redirect_cools.insert(name.clone(), cools);
            }
        }
    }

    /// Ends the visits of personas that are kept from a site with waiting
    /// work: one that cools there, or on a site its fetches were redirected
    /// to, or has read its day's pages reads no more of it, and its seat is
    /// free for another at once instead of after `visit_idle` (F587).
    fn end_barred_visits(&mut self, now: Timestamp, facts: &HashMap<String, DomainFacts>) {
        let mut pacings: HashMap<&str, &PacingProfile> = HashMap::new();
        for (_, queued) in self.queue.iter() {
            let work = &queued.work;
            let legs = work.legs.iter().map(|leg| (&leg.domain, &leg.pacing));
            for (domain, pacing) in legs.chain([(&work.domain, &work.pacing)]) {
                pacings.insert(domain, pacing);
            }
        }
        let barred = |persona: PersonaId, domain: &str| {
            let mut cools = self.redirect_cools.get(domain).into_iter().flatten();
            cools.any(|(who, _)| *who == persona)
                || self.personas.get(&persona).is_some_and(|view| {
                    let site = facts.get(domain).zip(pacings.get(domain));
                    site.is_some_and(|(known, pacing)| {
                        kept_from(now, view, known, pacing).is_some()
                    })
                })
        };
        let over: Vec<_> = self
            .cadences
            .iter()
            .filter(|((persona, domain), cadence)| {
                cadence.visiting && !self.busy(*persona) && barred(*persona, domain)
            })
            .map(|(key, _)| key.clone())
            .collect();
        for (persona, domain) in over {
            self.end_visit(persona, &domain);
        }
    }

    /// Ends the visit of a persona to a domain: it reads no more of it, and
    /// its seat there is free. An attempt's own domain says so with
    /// [`Completion::blocked`]; this is for its later sites.
    pub fn end_visit(&mut self, persona: PersonaId, domain: &str) {
        if let Some(cadence) = self.cadences.get_mut(&(persona, domain.to_owned())) {
            cadence.visiting = false;
        }
    }

    /// Reports that an attempt ended at `now`. `false` for a grant the
    /// planner does not hold: it is reported once.
    pub fn complete(&mut self, grant: GrantId, now: Timestamp, completion: Completion) -> bool {
        self.complete_on(grant, now, completion, None)
    }

    /// [`Self::complete`] of an attempt whose end another site than its
    /// domain showed (`shown_by`, F101): a flow that ended on a later site,
    /// a fetch redirected to another site (F187). What the end says about
    /// a site's health (`completion.courtesy`: its server errors, or that
    /// it did not answer in time) is that site's, so that its own pause
    /// after server errors sees them (F162); the domain served what was
    /// asked of it there and is told nothing. The persona's visit of the
    /// domain was not turned away there.
    pub fn complete_on(
        &mut self,
        grant: GrantId,
        now: Timestamp,
        completion: Completion,
        shown_by: Option<&str>,
    ) -> bool {
        if !self.grants.contains_key(&grant) {
            return false;
        }
        let completion = match shown_by {
            Some(site) => {
                self.domains
                    .entry(site.to_owned())
                    .or_default()
                    .errors
                    .record(completion.courtesy, now, &self.rules.server_errors);
                Completion {
                    courtesy: Courtesy::NotTheSite,
                    blocked: false,
                    proxy_failed: completion.proxy_failed,
                }
            }
            None => completion,
        };
        let Some(grant) = self.grants.remove(&grant) else {
            return false;
        };
        // A fetch that ended on another site was redirected there: its
        // domain's next fetch may end there too, so a persona that cools
        // there is held from the domain while it does (F219). A flow's
        // later sites are its legs already.
        if let (Some(site), Some(name), true) = (shown_by, &grant.domain, grant.legs.is_empty()) {
            self.domains
                .entry(name.clone())
                .or_default()
                .redirected_to(site, now);
        }
        if let Some(run) = grant
            .persona
            .and_then(|persona| self.runs.get_mut(&persona))
        {
            run.busy = None;
            if completion.proxy_failed {
                run.proxy_failed_at = Some(now);
            } else if completion.courtesy == Courtesy::Answered {
                // Its proxy carried an answer: it is trusted again.
                run.proxy_failed_at = None;
            }
        }
        match grant.render {
            Render::Browser => {
                self.browser_in_flight = self.browser_in_flight.saturating_sub(1);
                if let Some(load) = self.per_engine.get_mut(&grant.engine) {
                    *load = load.saturating_sub(1);
                }
            }
            Render::Http => self.http_in_flight = self.http_in_flight.saturating_sub(1),
        }
        // The later sites of the attempt are free of it again. What the
        // attempt said about a site's health and whether it was turned away
        // there is the domain's: a block on a later site is stored as that
        // site's cooldown of the persona, which holds the persona there.
        for leg in &grant.legs {
            if let Some(site) = self.domains.get_mut(leg) {
                site.in_flight = site.in_flight.saturating_sub(1);
            }
            if let Some(cadence) = grant
                .persona
                .and_then(|persona| self.cadences.get_mut(&(persona, leg.clone())))
            {
                let rest = cadence.sampler.next_rest();
                cadence.next_at = cadence.next_at.max(now + signed(rest));
            }
        }
        let Some(name) = grant.domain else {
            return true;
        };
        if let Some(domain) = self.domains.get_mut(&name) {
            domain.in_flight = domain.in_flight.saturating_sub(1);
            domain
                .errors
                .record(completion.courtesy, now, &self.rules.server_errors);
        }
        let Some(persona) = grant.persona else {
            return true;
        };
        if completion.proxy_failed {
            // A proxy that failed reaches no site: every visit of the
            // persona is over, so that it holds no seat anywhere (F108).
            for ((visitor, _), cadence) in &mut self.cadences {
                if *visitor == persona {
                    cadence.visiting = false;
                }
            }
        }
        if let Some(cadence) = self.cadences.get_mut(&(persona, name)) {
            if completion.blocked || completion.proxy_failed {
                // It leaves: no more pages of this visit. One whose proxy
                // failed cannot reach the site.
                cadence.visiting = false;
            } else {
                // The page is over; the next one is not asked for in the
                // same instant. The gap counted from the page's start and
                // may be long past: the rest counts from its end.
                let rest = cadence.sampler.next_rest();
                cadence.next_at = cadence.next_at.max(now + signed(rest));
            }
        }
        true
    }

    /// When a domain may be asked again after server errors in a row;
    /// `None` when it may be now.
    pub fn server_error_pause(&self, domain: &str, now: Timestamp) -> Option<Timestamp> {
        self.domains
            .get(domain)
            .and_then(|run| run.errors.paused_until(now))
    }
}

#[cfg(test)]
mod tests;
