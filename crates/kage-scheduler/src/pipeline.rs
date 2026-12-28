//! One fetch from the request to its result (spec §3.2, §8).
//!
//! 1. The SSRF guard looks at the URL; the domain's policy is resolved.
//!    The request's level (spec §25) decides its path once: the http path
//!    at 0 and 1, the browser at 2 and 3. Nothing moves it later.
//! 2. The scheduler grants a persona and its slot; the request waits for
//!    it, or is answered at once when the domain is paused, egress is
//!    unsafe, the bandwidth budget is used up or no persona can serve.
//! 3. The executor makes the attempt and the classifier labels it.
//! 4. What the attempt means is settled (cooldown, breaker), and the
//!    rules of [`kage_core::schedule::retry`] say what follows: done, or
//!    another persona after a pause.
//! 5. What the request asked to keep of its page is stored
//!    ([`crate::archive`]), then the request, its attempts and its result.
//!    The result's headers show the names of the cookies a site set and
//!    not their values, unless the configuration says otherwise.
//!
//! Two things stand around those steps since M11. Before the scheduler
//! is asked, a fetch that named a cache lifetime is answered from the
//! response cache when the cache has its page (`cache`, spec §15). After the
//! last attempt, the document the visit captured is read once for what the
//! request asked to have extracted and for what a crawl takes from it
//! (`read`, spec §13, §14).
//!
//! # Level 0
//!
//! A plain client has no persona: the scheduler only holds it to the
//! site's own gates ([`Scheduler::acquire_plain`]), and it leaves through
//! its exit: the host's connection under `egress.plain: host`, or under
//! `pool` the site's one plain exit, the proxy of the site's scout (chosen
//! as a scout is, and the site's scout from then on), never another
//! address. A block is its answer at once; a failure that was not the
//! site's is tried again from the same exit after a pause. Nothing is
//! settled on a persona or on the site's breaker.
//!
//! A synchronous fetch that takes longer than its wall time is not
//! cancelled: [`Pipeline::fetch_sync`] hands back a [`Running`] fetch,
//! which the API carries on as a job (spec §8.4). The job's cancel reaches
//! it through its [`Canceller`]: what waits for a persona is taken out of
//! the queue, as for any job's fetch (F109).
//!
//! # Work for a job
//!
//! [`Pipeline::fetch_for_job`] is the same fetch with three differences
//! (spec §16.6). A request that cannot be attempted now (its domain is
//! paused, the bandwidth budget is used up, egress is unsafe, its persona
//! is away for longer than the job cares to hold the page in the
//! scheduler) is not answered with an error: it is [`JobFetch::Deferred`],
//! nothing is concluded, and the job asks again later under the same
//! request. A stop signal takes a request that waits for a persona out of
//! the queue ([`JobFetch::Stopped`]); an attempt in flight is never cut
//! by it. And a request can be taken up again after the process that began
//! it stopped: its earlier attempts stay in the record and count toward
//! the retry budget.
//!
//! A flow that acted (clicked, typed, pressed a key or selected) is never made
//! again, by this process or another, whatever ended it (D63, ADR 0026): what
//! says so is written before its first such input ([`Backend::acted_at`]).
//!
//! # A `POST` is sent once
//!
//! Unless its caller gives a number of retries, a `POST` has none, whatever
//! the site's policy says (F628). An attempt is stored once it is over, so
//! each of a `POST` is written down before any of it is sent as well
//! ([`Backend::mark_sent`]): one that a process took with it counts when the
//! request is taken up again, and of two workers with the same request one
//! sends it.
//!
//! # A server that stops
//!
//! [`Pipeline::wind_down`] waits for the attempts that are under way,
//! whoever they are for, and cuts what outlasts the wait: such an attempt
//! is written down with the reason [`INTERRUPTED`], so that the record
//! says the site was asked (follow-up F39).

mod cache;
mod flights;
mod landing;
mod led;
mod read;
mod scout;
mod visit;
mod wind_down;

use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use jiff::Timestamp;
use kage_browser::contract::{CaptureOptions, FlowAction, PageResult, Wait};
use kage_core::classifier::Classification;
use kage_core::config::{Config, MAX_ATTEMPT_TIMEOUT};
use kage_core::domain::{
    ArtifactRef, Attempt, CountryCode, Engine, Exit, FetchRecord, Header, Level, Persona,
    PersonaSummary, Render, RequestRecord, SessionId, Timing, Visit, redact_set_cookie,
};
use kage_core::ids::{ApiKeyId, AttemptId, JobId, PersonaId, ProxyId, RequestId, ResultId};
use kage_core::outcome::{Block, Outcome};
use kage_core::pacing::Lognormal;
use kage_core::policy::{EffectivePolicy, PacingDecision, PacingRequest};
use kage_core::schedule::breaker::BreakerRules;
use kage_core::schedule::planner::{
    Completion, Dispatch, Leg, PersonaView, Refusal, RetryPause, Visitors, Work,
};
use kage_core::schedule::politeness::Courtesy;
use kage_core::schedule::queue::Priority;
use kage_core::schedule::retry::retry_pause;
use kage_core::schedule::retry::{
    AttemptVerdict, MAX_UNMADE, RequestProgress, Ruling, Step, Unmade,
};
use kage_core::schedule::selection::Network;
use kage_core::seed::Seed;
use kage_core::ssrf::{SsrfPolicy, check_url};
use kage_crawl::html::Page;
use kage_crawl::scope::DenyRules;
use kage_extract::Options as ExtractOptions;
use kage_http::RequestKind;
use kage_store::repo::Lease;
use tracing::Instrument;
use url::Url;

pub use self::cache::CachePlan;
use self::flights::{Boarded, Flight, Flights};
use self::read::Reading;
pub use self::read::{CrawlReading, ReadLink};
pub use self::scout::NewScout;
use self::wind_down::UnderWay;
pub use self::wind_down::{INTERRUPTED, WoundDown};

use crate::SchedulerError;
use crate::archive::{Archive, Archived, Keep};
use crate::backend::Backend;
use crate::executor::{
    Arrival, AttemptExecutor, AttemptJob, AttemptOutput, BehaviorWish, CONTEXT_BUSY,
    CONTEXT_CONFLICT, CONTEXT_LIMIT, FLOW_NOT_PERMITTED, FlowPlan, PlainJob, REDIRECT_SCOUT,
    STORE_UNAVAILABLE, SiteExits, default_capture, default_wait, found_no_answer, same_page,
};
use crate::forwarder::PlainRoute;
use crate::metrics;
use crate::scheduler::{Grant, PlainGrant, Scheduler};
use crate::scout::{Desk, ScoutSettings};
use crate::verdicts::Verdicts;

/// Why a flow is not run again that would have been: it had clicked, typed,
/// pressed a key or selected, and nothing of that is sent twice by itself
/// (D63). A result's reason only; its attempt says what stopped it.
pub const FLOW_ACTED: &str = "flow_acted";

/// Why a `POST` is not sent again that would have been, were it a `GET`: its
/// caller gave no number of retries, and may have acted by it (F628). A
/// result's reason only; its attempt says what stopped it.
pub const POST_NOT_REPEATED: &str = "post_not_repeated";

/// One fetch as a caller asks for it.
#[derive(Debug, Clone)]
pub struct FetchOrder {
    /// The page.
    pub url: Url,
    /// `GET`, `HEAD` or `POST` (http path).
    pub method: http::Method,
    /// The caller's headers (http path).
    pub headers: Vec<(String, String)>,
    /// The request body (http path).
    pub body: Option<Bytes>,
    /// What the request is on the http path: a navigation, a `fetch()` or
    /// an `XMLHttpRequest`.
    pub kind: RequestKind,
    /// The camouflage level (spec §25): the path of every attempt, and how
    /// much of a person each is.
    pub level: Level,
    /// Whose work it is.
    pub priority: Priority,
    /// The persona of the caller's session, when there is one.
    pub pin: Option<PersonaId>,
    /// Engines the caller accepts; empty for any the policy allows.
    pub engines: Vec<Engine>,
    /// Countries the caller would rather have.
    pub prefer_countries: Vec<CountryCode>,
    /// Pacing the caller asks for.
    pub pacing: Option<PacingRequest>,
    /// Longest one attempt may take; the path's default when `None`.
    pub timeout: Option<Duration>,
    /// Retries after the first attempt; when `None` the policy's, and none for
    /// a `POST` (F628).
    pub max_retries: Option<u32>,
    /// What a browser attempt captures.
    pub capture: CaptureOptions,
    /// What a browser attempt waits for.
    pub wait: Wait,
    /// What the request asks of the behavior on a browser page; `None`
    /// leaves all of it to the domain policy.
    pub behavior: Option<BehaviorWish>,
    /// Which parts of the page are stored with the result.
    pub keep: Keep,
    /// The largest body kept.
    pub max_body_bytes: Option<u64>,
    /// The key that asked; `None` for Kage's own.
    pub api_key: Option<ApiKeyId>,
    /// The job the fetch belongs to.
    pub job: Option<JobId>,
    /// The lease that job is held under: its request begins only while it is
    /// (F497), and a flow of it acts only then (F388).
    pub lease: Option<Lease>,
    /// The caller's session.
    pub session: Option<SessionId>,
    /// The personas that read the domain for the job the fetch belongs to,
    /// and how many it may have there: the fetch goes to one of them while
    /// they can go on.
    pub visitors: Option<Visitors>,
    /// How long the fetch waits for a persona before it would rather be
    /// told when to come back; `None` waits as long as it takes.
    pub patience: Option<Duration>,
    /// A flow to run in a browser in place of loading `url`, which is
    /// then the page the flow starts on.
    pub flow: Option<FlowPlan>,
    /// How the persona arrives, when the caller knows what it has been
    /// reading (a crawl's next page): by a link of a page it holds, or by
    /// a typed address. `None` leaves it to the path.
    pub arrival: Option<Arrival>,
    /// The tab a browser attempt runs in (F96): the pages of one crawl name
    /// their job and share one tab, so that the next page is reached by a
    /// click on the page before, which the tab still holds. `None`, as for
    /// every other request, and the attempt starts in a fresh tab that
    /// holds nothing of what came before it.
    pub tab: Option<String>,
    /// Personas that may not take the fetch, whoever else may: the one
    /// that read a crawl's sitemaps is not the one that reads its pages.
    /// A pinned fetch has its persona whatever this says.
    pub exclude: Vec<PersonaId>,
    /// The `deny` patterns of the crawl the fetch is a page or a sitemap
    /// of: a redirect to an address they name is not followed, or its page
    /// not kept (F53).
    /// The address asked for is the crawl's to judge.
    pub deny: Option<Arc<DenyRules>>,
    /// The fetch is the site's scout's: it asks for what no reader asks
    /// for (a sitemap). `pin` names the scout, and the policy's engines and
    /// countries do not bind it (a scout may be a persona the policy keeps
    /// from reading the site).
    pub scout: bool,
    /// What is extracted from the page's document (spec §14); `None` for
    /// nothing.
    pub extract: Option<ExtractOptions>,
    /// Whether the report carries what a crawl reads from the page (its
    /// links, its text), from the same tree as the extraction.
    pub read_page: bool,
    /// What the fetch may do with the response cache (spec §15); `None`
    /// for one that neither reads nor fills it.
    pub cache: Option<CachePlan>,
    /// The request as it was accepted, for the record.
    pub spec: serde_json::Value,
}

impl FetchOrder {
    /// A plain `GET` of a page with every default: level 3, the policy's
    /// pacing and retries, the document captured.
    pub fn get(url: Url, priority: Priority) -> Self {
        Self {
            spec: serde_json::json!({ "url": url.as_str() }),
            url,
            method: http::Method::GET,
            headers: Vec::new(),
            body: None,
            kind: RequestKind::Document,
            level: Level::Human,
            priority,
            pin: None,
            engines: Vec::new(),
            prefer_countries: Vec::new(),
            pacing: None,
            timeout: None,
            max_retries: None,
            capture: default_capture(),
            wait: default_wait(),
            behavior: None,
            keep: Keep::default(),
            max_body_bytes: None,
            api_key: None,
            job: None,
            lease: None,
            session: None,
            visitors: None,
            patience: None,
            flow: None,
            arrival: None,
            tab: None,
            exclude: Vec::new(),
            deny: None,
            scout: false,
            extract: None,
            read_page: false,
            cache: None,
        }
    }
}

/// The pacing that applied to a fetch (spec §16.5).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PacingReport {
    /// The profile's name; `custom` for one sent with the request.
    pub applied: String,
    /// Whether the request asked for pacing the policy's lock overrode.
    pub request_ignored: bool,
    /// How long the fetch waited for personas and their slots, in all.
    pub waited: Duration,
}

/// What a fetch came to.
#[derive(Debug, Clone)]
pub struct FetchReport {
    /// The request.
    pub request: RequestId,
    /// The stored result.
    pub result: ResultId,
    /// The final outcome.
    pub outcome: Outcome,
    /// Why the fetch ended without the site's verdict, when it did.
    pub reason: Option<String>,
    /// When it would be worth asking again, when the scheduler knows.
    pub retry_at: Option<Timestamp>,
    /// Every attempt, in order.
    pub attempts: Vec<Attempt>,
    /// What the last attempt came to; `None` when there was none.
    pub last: Option<AttemptOutput>,
    /// The headers of the last response as the stored result has them:
    /// with the values of the cookies the site set left out, unless the
    /// configuration exposes them.
    pub headers: Vec<Header>,
    /// The bodies and files that were stored with the result.
    pub artifacts: Vec<ArtifactRef>,
    /// The captured XHR and `fetch()` responses that were stored with it.
    pub xhr: Option<serde_json::Value>,
    /// When the result was stored.
    pub finished_at: Timestamp,
    /// The persona of the last attempt.
    pub persona: Option<PersonaSummary>,
    /// The block report, when the outcome is a block.
    pub block: Option<Block>,
    /// The pacing that applied.
    pub pacing: PacingReport,
    /// What was extracted from the page's document, when the request
    /// asked for it and the fetch got an HTML document.
    pub extract: Option<serde_json::Value>,
    /// What a crawl reads from the page, when the order asked for it.
    pub page: Option<Page>,
    /// What a crawl takes from the page, when the order asked for what a
    /// crawl reads and the fetch got its page: stored with the result.
    pub reading: Option<CrawlReading>,
    /// The stored result, when the fetch was answered from the response
    /// cache: nothing was asked of the site, and there are no attempts.
    pub cached: Option<Box<FetchRecord>>,
    /// What the result keeps of the visit besides the page, as it was
    /// stored: the pacing, what the persona did on the page, the
    /// browser's log, what a capture fired.
    pub visit: Visit,
}

/// A synchronous fetch that outlasted its wall time. It keeps running;
/// its request is stored and its result will be. From here on it is a
/// job's fetch: what only says "not now" (a paused domain, a server that
/// is stopping) defers it instead of ending it, so that whoever carries it
/// on as a job can take it up again under its request.
#[derive(Debug)]
pub struct Running {
    /// The request, by which the result will be found.
    pub request: RequestId,
    task: tokio::task::JoinHandle<Result<Ran, SchedulerError>>,
    stop: Arc<tokio::sync::watch::Sender<bool>>,
    /// Says `true` from the moment the fetch outlasted its wall time; kept
    /// while the fetch runs, so that its word stands.
    _overflow: tokio::sync::watch::Sender<bool>,
}

/// Stops a fetch that is carried on as a job from waiting any longer (its
/// job was cancelled, or its deadline came): what waits for a persona is taken out of the
/// scheduler's queue, and an attempt that is under way is finished.
#[derive(Debug, Clone)]
pub struct Canceller(Arc<tokio::sync::watch::Sender<bool>>);

impl Canceller {
    /// Tells the fetch to stop waiting; [`Running::wait`] then says
    /// [`JobFetch::Stopped`], unless an attempt was under way.
    pub fn cancel(&self) {
        self.0.send_replace(true);
    }
}

/// Ends a task when it is dropped.
struct CutOnDrop(tokio::task::AbortHandle);

impl Drop for CutOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

impl Running {
    /// What cancels the fetch while it is waited for.
    pub fn canceller(&self) -> Canceller {
        Canceller(Arc::clone(&self.stop))
    }

    /// Waits for the fetch to end, or to be deferred. A wait that is given up
    /// ends the fetch where it is: nobody is left who writes what it comes
    /// to, and its job is taken up again by another runner (F427).
    ///
    /// # Errors
    ///
    /// What the fetch failed with; [`SchedulerError::ShuttingDown`] when
    /// its task was stopped.
    pub async fn wait(self) -> Result<JobFetch, SchedulerError> {
        // Does nothing to a task that is over.
        let _cut = CutOnDrop(self.task.abort_handle());
        Ok(
            match self
                .task
                .await
                .unwrap_or_else(|error| Err(SchedulerError::of_join(&error)))?
            {
                Ran::Finished(report) => JobFetch::Finished(report),
                Ran::Deferred(deferred) => JobFetch::Deferred(deferred),
                Ran::Stopped => JobFetch::Stopped,
            },
        )
    }
}

/// How a synchronous fetch ended within its wall time.
#[derive(Debug)]
pub enum Synchronous {
    /// It finished.
    Finished(Box<FetchReport>),
    /// It did not: it runs on, to be picked up as a job.
    Overflowed(Running),
}

/// Why a fetch made for a job was not attempted now, and when to ask
/// again. Nothing was concluded: the request is still open.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Deferred {
    /// What stands in the way.
    pub reason: Refusal,
    /// When it would be worth asking again, when the scheduler knows.
    pub retry_at: Option<Timestamp>,
    /// Whether what stands in the way may be this request's own: a retry
    /// that found no persona (`no_persona`) may not have the personas that
    /// tried it (§8.3), nor the one that stopped at a redirect to a site
    /// whose scout it is (`redirect_scout`, F289), and under
    /// `domain_concurrency: 1` one of them is the site's one visitor, whose
    /// visit it waits to end. The site's
    /// other pages may have that visitor, so a job does not hold them for
    /// it (QA round four, sched-03, F240). `false` for whatever holds every
    /// page of the site alike.
    pub alone: bool,
}

/// How a fetch made for a job ended.
#[derive(Debug)]
pub enum JobFetch {
    /// It finished; its result is stored.
    Finished(Box<FetchReport>),
    /// It could not be attempted now. Its request stays open and is taken
    /// up again with [`Pipeline::fetch_for_job`].
    Deferred(Deferred),
    /// The stop signal came while it waited for a persona. Its request
    /// stays open: take it up again, or end it with [`Pipeline::abandon`].
    Stopped,
}

/// One capture point of a flow (an `extract`, `screenshot` or `pdf`
/// step), to be stored as a result of its own with what it kept.
#[derive(Debug, Clone)]
pub struct Capture<'a> {
    /// The page as the step captured it.
    pub page: &'a PageResult,
    /// Which parts of it are kept.
    pub keep: Keep,
    /// The key the flow belongs to.
    pub api_key: Option<ApiKeyId>,
    /// The job the flow belongs to.
    pub job: Option<JobId>,
    /// The lease the job is held under: the capture is stored only while it
    /// is. `None` for a flow of no job.
    pub lease: Option<Lease>,
    /// The caller's session.
    pub session: Option<SessionId>,
    /// The persona that ran the flow.
    pub persona: Option<PersonaSummary>,
    /// What is extracted from the captured document (spec §14).
    pub extract: Option<ExtractOptions>,
    /// What is recorded as the request: which step of which flow.
    pub spec: serde_json::Value,
    /// The level of the flow: 2 or 3.
    pub level: Level,
}

/// A stored capture point.
#[derive(Debug, Clone, PartialEq)]
pub struct Kept {
    /// The request the capture is stored under.
    pub request: RequestId,
    /// What the classifier makes of the captured page.
    pub outcome: Outcome,
    /// The status of the page's main response.
    pub status: Option<u16>,
    /// The bodies and files that were stored.
    pub artifacts: Vec<ArtifactRef>,
    /// What was extracted from the captured document.
    pub extract: Option<serde_json::Value>,
}

/// How long a plain client's request waits when the site has no plain
/// exit that can carry traffic: a job comes back after it, a caller is
/// told when.
const PLAIN_EXIT_WAIT: Duration = Duration::from_mins(5);

/// How long a job's page waits for browsers a server before this one left
/// open, for each attempt that met one so far. A sidecar closes a browser that
/// nobody uses after its `SIDECAR_CONTEXT_IDLE_MS`.
const LEFT_OPEN_WAIT: Duration = Duration::from_mins(1);

/// For how many of those attempts it grows.
const LEFT_OPEN_WAITS: u32 = 10;

/// How often the write of a flow's attempt is tried again while the
/// database cannot be reached, and how long after each time. Each try may
/// wait `database.connect_timeout` for a connection besides.
const RUN_SAVES: u32 = 3;
const RUN_SAVE_PAUSE: Duration = Duration::from_secs(2);

/// How long what a flow's attempt says of its persona and its sites is tried
/// again, whatever became of the attempt's own write (F432): longer than that
/// one's tries take while the database is away, each at most 10 s by default
/// (`database.connect_timeout`). A time and no number of tries: one behind a
/// locked table takes 10 minutes, and the persona waits for it.
const BOOKED_FOR: Duration = Duration::from_secs(40);

/// Tells work for a job to stop waiting: `true` once it should. An attempt
/// that is under way is not cut by it, but for a flow's (F175).
pub type Stop = tokio::sync::watch::Receiver<bool>;

/// Tells a synchronous fetch that it outlasted its wall time: `true` from
/// then on, when it is a job's and waits where a job waits (spec §8.4).
pub(crate) type Overflow = tokio::sync::watch::Receiver<bool>;

/// How long a job's page waits in the scheduler for its persona before it
/// would rather be told when to come back (spec §16.6): longer than a gap
/// or a break between bursts, shorter than a visitor's long break or its
/// night. A synchronous fetch that outlasted its wall time waits as long
/// (F130).
pub const JOB_PATIENCE: Duration = Duration::from_mins(5);

/// The reason a request ends with when nobody waits for it any more: its
/// job was cancelled, or the caller of a synchronous fetch hung up before
/// its page was asked for (F128).
pub const CANCELLED: &str = "cancelled";

/// The reason a session's request ends with when the session's persona is
/// the scout of a site it reaches, which reads none of the
/// site's pages (spec §14): chosen after the request was accepted, so that
/// the API could not refuse it (`409 session_persona_conflict`,
/// `site.scout`), or a redirect of its level 1 attempt pointed at such
/// a site (F53). Nothing was asked of the site, unless a redirect led
/// there: then the request's own address was asked, a `POST` sent, and
/// the persona stopped at the redirect.
pub const SESSION_PERSONA_CONFLICT: &str = "session_persona_conflict";

/// What goes on beside a synchronous fetch, by the fetch and not by whoever
/// waits for it: the client may hang up, and the fetch may be carried on as a
/// job. The use of a session is recorded so (F713).
pub struct Beside {
    /// Polled for as long as the fetch runs, and dropped with its end. It may
    /// be over before.
    pub during: Pin<Box<dyn Future<Output = ()> + Send>>,
    /// Waited for at the fetch's end, before its caller is answered, for at
    /// most [`BESIDE_ENDS`]; it goes on without the caller then.
    pub at_end: Pin<Box<dyn Future<Output = ()> + Send>>,
}

impl std::fmt::Debug for Beside {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Beside").finish_non_exhaustive()
    }
}

impl Beside {
    /// Runs `fetch` to its end with what goes on beside it.
    async fn around<T>(beside: Option<Self>, fetch: impl Future<Output = T>) -> T {
        let Some(Self { during, at_end }) = beside else {
            return fetch.await;
        };
        tokio::pin!(fetch);
        let fetched = tokio::select! {
            biased;
            fetched = &mut fetch => fetched,
            () = during => fetch.await,
        };
        // A panic of it is none of the fetch's, whose end stands.
        let _ = tokio::time::timeout(BESIDE_ENDS, tokio::spawn(at_end)).await;
        fetched
    }
}

/// The longest a fetch that is over waits for what goes on beside it
/// ([`Beside::at_end`]).
const BESIDE_ENDS: Duration = Duration::from_secs(1);

/// The reason a request in a session ends with when the session ended
/// while the request waited for its turn, because its persona was retired
/// (F711). Nothing was asked of the site.
pub const SESSION_ENDED: &str = "session_not_found";

/// Takes a synchronous fetch out of the queue when its caller stops
/// waiting within the wall time: the future that waits for it is dropped,
/// and the fetch is told to stop (F128). What waits for a persona or its
/// site leaves the scheduler's queue and the request ends `cancelled`; an
/// attempt that is under way is finished.
struct HangUp {
    stop: Arc<tokio::sync::watch::Sender<bool>>,
    armed: bool,
}

impl Drop for HangUp {
    fn drop(&mut self) {
        if self.armed {
            self.stop.send_replace(true);
        }
    }
}

/// The span of one request through the pipeline (spec §20): its id, its
/// domain and its level, never its address.
fn fetch_span(id: RequestId, order: &FetchOrder) -> tracing::Span {
    tracing::info_span!(
        "pipeline.fetch",
        request = %id,
        domain = order.url.host_str().unwrap_or_default(),
        level = order.level.label(),
        render = order.level.render().as_str(),
        outcome = tracing::field::Empty,
    )
}

/// Writes down on the current span how a run of the pipeline ended.
fn note_ending(ran: &Result<Ran, SchedulerError>) {
    let ending = match ran {
        Ok(Ran::Finished(report)) => report.outcome.as_str(),
        Ok(Ran::Deferred(_)) => "deferred",
        Ok(Ran::Stopped) => "stopped",
        Err(_) => "error",
    };
    tracing::Span::current().record("outcome", ending);
}

/// Resolves when the signal says stop; never when its sender is gone.
async fn stopped(stop: &mut Stop) {
    if stop.wait_for(|stop| *stop).await.is_err() {
        std::future::pending::<()>().await;
    }
}

/// How a wait in the scheduler's queue ended.
enum Waited<T> {
    /// The scheduler answered.
    Answered(T),
    /// The stop signal came first: the work left the queue.
    Stopped,
    /// The synchronous fetch outlasted its wall time first: the work left
    /// the queue, to wait again as a job's (F130).
    Overflowed,
}

/// Waits for the scheduler's answer, unless the stop signal or the end of
/// a synchronous fetch's wall time comes first: the wait is then dropped,
/// which takes the work out of the queue.
async fn waited<T>(
    asking: impl Future<Output = T>,
    stop: Option<&mut Stop>,
    overflow: Option<Overflow>,
) -> Waited<T> {
    let stopping = async {
        match stop {
            Some(stop) => stopped(stop).await,
            None => std::future::pending().await,
        }
    };
    let overflowing = async {
        match overflow {
            Some(mut overflow) => {
                if overflow.wait_for(|over| *over).await.is_err() {
                    std::future::pending::<()>().await;
                }
            }
            None => std::future::pending().await,
        }
    };
    tokio::select! {
        answer = asking => Waited::Answered(answer),
        () = stopping => Waited::Stopped,
        () = overflowing => Waited::Overflowed,
    }
}

/// How an attempt arrives. A browser's first one clicks the link its request
/// names. Any later one has its address typed: the attempt before it may
/// have left the page that holds the link, and to go back to it asks the
/// site for the address a script of it wrote last, which nobody looked at
/// (F53). The http path has no tab to go back in, and leaves a browser's
/// where it was.
fn arrival_of(course: &Course, render: Render) -> Option<Arrival> {
    let moved = render == Render::Browser
        && course
            .attempts
            .iter()
            .any(|attempt| attempt.render == Render::Browser);
    match &course.order.arrival {
        Some(Arrival::Link { .. }) if moved => Some(Arrival::Typed),
        arrival => arrival.clone(),
    }
}

/// The addresses an attempt went through before its `final_url`, as it is
/// stored: what a request taken up again judges before it asks anything
/// (F53). Empty when no response came, or none but to the address asked
/// for.
fn way_to(output: &AttemptOutput, start: &Url) -> Vec<String> {
    let chain = output.chain(start);
    let Some(final_url) = output.final_url.as_deref() else {
        return Vec::new();
    };
    match chain.split_last() {
        // Where it ended is stored as its final address.
        Some((last, before)) if Url::parse(final_url).is_ok_and(|url| same_page(&url, last)) => {
            before.iter().map(Url::to_string).collect()
        }
        // A script wrote another address into the bar than the last
        // document's (`history.pushState`): that document is a hop too.
        Some(_) if chain.len() > 1 => chain.iter().map(Url::to_string).collect(),
        _ => Vec::new(),
    }
}

/// Whether an attempt that ended with `reason` failed at the persona's
/// proxy, before the site had a say: the sidecar's or the forwarder's
/// `proxy_failed`, or a proxy the persona manager would not use. Every
/// visit of the persona is over with it (F108).
pub fn at_the_proxy(reason: Option<&str>) -> bool {
    matches!(reason, Some("proxy_failed" | "proxy_not_usable"))
}

/// Why an attempt that ended with `reason` was never made, when it was
/// not: the persona's context would not take it (QA round three, flows-01,
/// lock-01), or a redirect pointed at a site whose scout the persona is
/// (F53).
fn unmade_by(reason: Option<&str>) -> Option<Unmade> {
    match reason {
        Some(CONTEXT_BUSY) => Some(Unmade::Busy),
        Some(CONTEXT_CONFLICT) => Some(Unmade::Conflict),
        Some(STORE_UNAVAILABLE) => Some(Unmade::Store),
        Some(REDIRECT_SCOUT) => Some(Unmade::Scout),
        _ => None,
    }
}

/// Whether Kage itself ended the attempt that ended with `reason`: a stop cut
/// it, or its flow was not let act in time. It spends a retry, and its persona
/// may make the next: neither the persona nor the site had a part in it (F631).
fn ended_by_kage(reason: Option<&str>) -> bool {
    matches!(reason, Some(INTERRUPTED | FLOW_NOT_PERMITTED))
}

/// Whether nothing is known of the attempt of a `POST` that was about to be
/// sent at `sent` but that: whoever made it was gone, or cut off from the
/// database, before it could store it among `attempts` (F628).
fn is_unwritten(sent: Option<Timestamp>, attempts: &[Attempt]) -> bool {
    sent.is_some_and(|sent| attempts.iter().all(|attempt| attempt.started_at != sent))
}

/// Whether an attempt that ended with `reason` met a browser that a server
/// before this one left open: the persona's own, or those that take the last
/// places of the sidecar (F523).
fn met_left_open(reason: Option<&str>) -> bool {
    matches!(reason, Some(CONTEXT_CONFLICT | CONTEXT_LIMIT))
}

/// What [`RequestProgress::resumed_marked`] is told of an attempt before the
/// request was taken up again that ended with `reason`.
fn unmade_before(reason: Option<&str>) -> Option<Unmade> {
    if met_left_open(reason) {
        Some(Unmade::Conflict)
    } else {
        unmade_by(reason)
    }
}

/// Whether a refusal is one a job waits out instead of failing its item:
/// it says nothing about the request, only about now. `no_persona` with a
/// moment to ask again is such a one: nobody that may serve the request is
/// ready now (a pool in an outage, F107), is still to be made (F659), or the
/// one it waits for comes later than it waits.
const fn waits(refused: &crate::scheduler::Refused) -> bool {
    match refused.reason {
        Refusal::DomainPaused
        | Refusal::EgressUnsafe
        | Refusal::BandwidthExhausted
        | Refusal::PlainExitUnavailable
        | Refusal::ServerErrors
        | Refusal::Store
        | Refusal::ShuttingDown => true,
        // Nobody can serve it at all, unless the scheduler named the
        // moment somebody can.
        Refusal::NoPersona => refused.retry_at.is_some(),
        // Only browser-only personas may serve it at level 1, or only ones
        // whose address the site knows as a plain exit: waiting changes
        // nothing.
        Refusal::LevelUnavailable | Refusal::KnownAsPlainExit => false,
    }
}

/// The largest body the sidecar's contract lets a browser attempt keep
/// (`max_body_bytes` of a navigation or a flow).
const SIDECAR_MAX_BODY_BYTES: u64 = 100_000_000;

/// What the pipeline works with besides the scheduler.
#[derive(Debug, Clone)]
pub struct PipelineSettings {
    /// Longest one http attempt takes by default.
    pub http_timeout: Duration,
    /// Longest one browser attempt takes by default.
    pub browser_timeout: Duration,
    /// Total time a synchronous fetch may take before it is handed over.
    pub sync_wall_time: Duration,
    /// The pause before a retry on another persona.
    pub retry_pause: Lognormal,
    /// The SSRF guard's settings.
    pub security: SsrfPolicy,
    /// Whether a result shows the values of the cookies a site set.
    pub expose_set_cookie: bool,
    /// Where level 0 leaves from (`egress.plain`).
    pub plain_exit: Exit,
    /// The largest body kept (`http.max_body_bytes`), at every level: a
    /// request may ask for less, never for more.
    pub max_body_bytes: u64,
}

impl PipelineSettings {
    /// The settings of the configuration.
    pub fn from_config(config: &Config) -> Self {
        Self {
            http_timeout: config.http.timeout.get(),
            browser_timeout: config.browser.timeout.get(),
            sync_wall_time: config.scheduler.sync_wall_time.get(),
            retry_pause: config.scheduler.retry_pause.distribution(),
            security: config.ssrf(),
            expose_set_cookie: config.security.expose_set_cookie,
            plain_exit: config.egress.plain_exit(),
            max_body_bytes: config.http.max_body_bytes,
        }
    }
}

/// See the module documentation.
#[derive(Debug, Clone)]
pub struct Pipeline {
    scheduler: Arc<Scheduler>,
    executor: Arc<dyn AttemptExecutor>,
    verdicts: Arc<Verdicts>,
    settings: PipelineSettings,
    archive: Option<Arc<dyn Archive>>,
    scouts: ScoutSettings,
    desk: Arc<Desk>,
    /// The attempts that are under way, for a server that stops.
    under_way: Arc<UnderWay>,
    /// The fetches under way that put their page into the cache, which an
    /// identical one waits for.
    flights: Arc<Flights>,
}

/// Who blocked an attempt, as its result says (`block.vendor`): the
/// `vendor` of the metrics and of the span. Empty for an attempt that was
/// no block: a vendor whose markers a good page carries did not block it,
/// nor does a vendor fronting a site block an origin's own 403 (F143).
fn blocked_by(classification: &Classification) -> &str {
    classification
        .block
        .as_ref()
        .filter(|_| classification.outcome.is_block())
        .map_or("", |block| block.vendor.as_str())
}

/// Counts an attempt and writes its line in the log. `page_of_visit` is
/// `None` for a plain client's attempt, which belongs to no visit.
///
/// The line is also an event of the attempt's span and leaves with the
/// trace: it holds no seed (spec §20, F182). The attempt's seed is kept
/// with the attempt (`attempts.seed`), where a replay reads it.
fn note(
    attempt: &Attempt,
    level: Level,
    domain: &str,
    page_of_visit: Option<u32>,
    output: &AttemptOutput,
) {
    let vendor = blocked_by(&output.classification);
    metrics::attempt(
        domain,
        level,
        attempt.outcome,
        vendor,
        kage_core::duration::between(attempt.started_at, attempt.finished_at),
    );
    tracing::info!(
        request = %attempt.request_id,
        persona = attempt.persona_id.as_ref().map(tracing::field::display),
        exit = attempt.exit.map(Exit::as_str),
        domain,
        level = level.label(),
        render = attempt.render.as_str(),
        outcome = attempt.outcome.as_str(),
        vendor,
        n = attempt.n,
        status = attempt.status,
        total_ms = attempt.timing.total_ms,
        page_of_visit,
        "attempt"
    );
}

/// The times of an attempt that ran from `started_at` until `finished_at`.
/// One that ended without an answer measured nothing itself: the whole of it
/// is the time it took until it failed (F552).
fn attempt_timing(output: &AttemptOutput, started_at: Timestamp, finished_at: Timestamp) -> Timing {
    let mut timing = output.timing;
    if timing.total_ms == 0 {
        let took = kage_core::duration::between(started_at, finished_at);
        timing.total_ms = u64::try_from(took.as_millis()).unwrap_or(u64::MAX);
    }
    timing
}

/// The seed of one attempt: the persona, the request and the attempt's
/// number, so that the attempt can be replayed from what is stored.
pub fn attempt_seed(persona: &Seed, request: RequestId, n: u32) -> Seed {
    Seed::derive(
        "attempt",
        &[
            persona.as_bytes(),
            request.as_uuid().as_bytes(),
            &n.to_le_bytes(),
        ],
    )
}

/// The site that showed what an attempt came to, when it is not the
/// request's own domain: the host of the page the attempt ended on, once a
/// page arrived there: a flow's later site (F101), or the site a fetch was
/// redirected to (F187). A wall met there is that site's, and so is the
/// page the persona read. A flow whose `goto` to a later site found no
/// server answering there in time (a timeout, a server that did not
/// answer) ended there as well: what that says of a site's health is the
/// later site's (F162). So is a timeout or a server error of an address
/// the tab was sent to (a click, a key, a script) that never answered
/// while it still showed the page before it: the browser names it
/// (`unanswered_url`), and what came of it is that site's, not the shown
/// page's (QA round three, flows-04). Behind a redirect it names the last
/// hop, the address that never answered, and never the site that only
/// redirected, whether a `goto` or a click went there (QA round four,
/// sched-01). Only a navigation that found no answer is that address's:
/// a shown page that answered with a server error itself is its own
/// site's, wherever it sent the tab after (F236), but for a `goto` of the
/// flow that failed: the caller sent the tab there, not the page. `None`
/// for an attempt that ended on its own domain, and for one that brought
/// no site's page back otherwise (a refused hop, a failed connection, the
/// proxy). The host is in its normal form (F104), as the request's domain
/// and the flow's later sites are.
fn shown_by(course: &Course, output: &AttemptOutput) -> Option<String> {
    if output.outcome() == Outcome::SsrfDenied {
        return None;
    }
    // A shown page that is itself a server error is its own site's, though
    // it sent the tab on to an address that never answered (#89's review,
    // F236).
    let page_failed = output.status.is_some_and(|status| status >= 500)
        && failed_goto(&course.order, output).is_none();
    let unanswered = (output.courtesy == Courtesy::ServerError
        && !page_failed
        && found_no_answer(output.outcome(), output.reason.as_deref()))
    .then(|| unanswered_at(output))
    .flatten();
    let ended = if let Some(unanswered) = unanswered {
        unanswered
    } else if output.status.is_some() {
        Url::parse(output.final_url.as_deref()?).ok()?
    } else if output.courtesy == Courtesy::ServerError {
        failed_goto(&course.order, output)?
    } else {
        return None;
    };
    let host = kage_core::urlnorm::normal_url(&ended)
        .unwrap_or(ended)
        .host_str()?
        .to_ascii_lowercase();
    (host != course.domain).then_some(host)
}

/// The address the tab of a browser attempt was sent to and that had not
/// answered when its page was captured: a web address only. One with no
/// host (a redirect to `file:`, `data:`, `javascript:`) names no site, and
/// the page's own address decides (review of #95). One the SSRF guard
/// refuses never gets here: the executor made an attempt that found no
/// answer, or whose proxy failed, `ssrf_denied`.
fn unanswered_at(output: &AttemptOutput) -> Option<Url> {
    let page = output.page.as_ref()?;
    Url::parse(page.unanswered_url.as_deref()?)
        .ok()
        .filter(|url| matches!(url.scheme(), "http" | "https") && url.host_str().is_some())
}

/// The address of the `goto` step a flow's attempt ended at, when that
/// step failed.
fn failed_goto(order: &FetchOrder, output: &AttemptOutput) -> Option<Url> {
    let step = output.flow.as_ref()?.failed()?;
    let actions = &order.flow.as_ref()?.actions;
    match actions.get(usize::try_from(step.index).ok()?)? {
        FlowAction::Goto { url, .. } => Url::parse(url).ok(),
        _ => None,
    }
}

/// The countries a request's persona may be of: those every site it
/// reaches allows (F101); `None` for any.
fn countries_of(course: &Course) -> Option<Vec<CountryCode>> {
    course
        .legs
        .iter()
        .fold(course.policy.countries.clone(), |countries, leg| {
            match (countries, &leg.policy.countries) {
                (None, theirs) => theirs.clone(),
                (ours, None) => ours,
                (Some(ours), Some(theirs)) => Some(
                    ours.into_iter()
                        .filter(|country| theirs.contains(country))
                        .collect(),
                ),
            }
        })
}

/// Every address a flow's `goto` steps go to, in their order, each with
/// its host in its normal form (F104: `pay.example.` is the site
/// `pay.example`, as for the order's own address); none for a fetch. The
/// first is the address the flow starts at, the order's own.
pub(crate) fn flow_gotos(order: &FetchOrder) -> Vec<Url> {
    order
        .flow
        .iter()
        .flat_map(|plan| plan.actions.iter())
        .filter_map(|action| match action {
            FlowAction::Goto { url, .. } => Url::parse(url).ok(),
            _ => None,
        })
        .map(|url| kage_core::urlnorm::normal_url(&url).unwrap_or(url))
        .collect()
}

/// A later site of a flow (spec §10.5, F101): another host one of its
/// `goto` steps goes to. The flow meets its policy as a fetch of that
/// address would: its breaker, its pacing and its hours, its engines and
/// countries, and its scout reads none of it. A
/// wall the flow meets there is booked to it.
#[derive(Debug, Clone)]
struct FlowLeg {
    /// The host.
    domain: String,
    /// Its policy.
    policy: EffectivePolicy,
    /// Its pacing.
    pacing: PacingDecision,
    /// Its registrable domain.
    site: String,
    /// The site's scout when the flow began.
    scout: Option<PersonaId>,
}

/// What [`Pipeline::kept_from`] looked up.
struct KeptFrom {
    /// The scout of the request's own site.
    site_scout: Option<PersonaId>,
    /// The later sites of its flow.
    legs: Vec<FlowLeg>,
    /// The personas one of the sites knows as a plain exit, with the site.
    former_exits: Vec<(String, PersonaId)>,
}

/// How a request that is still under way stands.
struct Course {
    order: FetchOrder,
    request: RequestRecord,
    domain: String,
    policy: EffectivePolicy,
    /// The later sites of a flow; empty for a fetch.
    legs: Vec<FlowLeg>,
    pacing: PacingDecision,
    progress: RequestProgress,
    attempts: Vec<Attempt>,
    last: Option<AttemptOutput>,
    last_persona: Option<Persona>,
    waited: Duration,
    /// Networks of the personas that were blocked.
    avoid: Vec<Network>,
    /// The pause before the next attempt, when it is another persona's.
    retry: Option<RetryPause>,
    give_up_at: Option<Timestamp>,
    /// Whether the fetch was made for a job: what only says "not now"
    /// defers it, and the stop signal gives it back.
    job: bool,
    /// Says once a synchronous fetch outlasted its wall time: it is carried
    /// on as a job and waits where a job waits.
    overflowed: Option<Overflow>,
    /// When a synchronous fetch outlasts its wall time.
    wall_ends: Option<Timestamp>,
    /// The site the page belongs to: its registrable domain.
    site: String,
    /// The site's scout, which reads none of its pages.
    site_scout: Option<PersonaId>,
    /// The personas whose address a site the request reaches knows as a
    /// plain exit, and the site: they read none of its pages either (F74).
    former_exits: Vec<(String, PersonaId)>,
    /// The sites a redirect of an attempt led to, or pointed at: the scout
    /// of none of them makes a later attempt, which may be led there too.
    hops: Vec<landing::HopSite>,
    /// The request's hold on its cache key while it is fetched: an
    /// identical one waits until the course ends.
    flight: Option<Flight>,
    /// A flow's cancel (F175): once it says stop, the flow under way is
    /// cut, and the sidecar stops it before its next step.
    cancel: Option<Stop>,
    /// The lease of the job the result is written under, when only its
    /// holder may write it: a request ended without an answer of the
    /// site's ([`Pipeline::abandon`]; QA round four F249, review of #113).
    fence: Option<Lease>,
    /// Since when the request's flow may have acted (F388).
    acted: Option<Timestamp>,
    /// Whether the request is a `POST` that only its method keeps from being
    /// tried again: its caller gave no number, and the policy has one (F628).
    once: bool,
    /// When a `POST` was last about to be sent, as it is written down.
    sent: Option<Timestamp>,
    /// How many attempts of this run met a browser that a server before this
    /// one left open, as a job's (F523).
    left_open: u32,
    /// Whether the request was taken up again: a job's item after a wait,
    /// a pause or a restart. A refusal it meets was counted, if at all,
    /// when it first met one.
    resumed: bool,
}

impl Course {
    /// Counts a refusal of the caller's request in
    /// `kage_scheduler_refusals_total` (F67, the review of #123): once for
    /// a request that is answered or put off without an attempt, in the run
    /// that first meets it. A request with an attempt, one taken up again,
    /// and a scout's own request (for a site's sitemap, asked for the
    /// caller) are not counted.
    fn count_refusal(&self, reason: &'static str) {
        if self.attempts.is_empty() && !self.resumed && !self.order.scout {
            metrics::refused(reason);
        }
    }

    /// Whether the request has personas that may not make its next attempt
    /// and may read its site's other pages all the same: those that tried
    /// it, and the one that stopped at a redirect to a site whose scout it
    /// is, which spends no try and is none of those (F289).
    fn keeps_personas_out(&self) -> bool {
        !self.progress.used().is_empty()
            || self
                .attempts
                .iter()
                .any(|attempt| attempt.reason.as_deref() == Some(REDIRECT_SCOUT))
    }

    /// Whether the fetch is a job's by now: made for one, or a
    /// synchronous fetch that outlasted its wall time.
    fn waits_like_a_job(&self) -> bool {
        self.job || self.overflowed.as_ref().is_some_and(|flag| *flag.borrow())
    }

    /// Whether the job waits now for the browsers a server before this one left
    /// open, which its last attempt met, rather than have one more persona ask:
    /// a session has no other, and [`MAX_UNMADE`] of them met one (F523).
    fn waits_for_left_open(&self) -> bool {
        let last = self.last.as_ref();
        self.waits_like_a_job()
            && last.is_some_and(|last| met_left_open(last.reason.as_deref()))
            && (self.order.pin.is_some() || self.left_open >= MAX_UNMADE)
    }

    /// What tells a synchronous fetch that waits for its turn as one that
    /// it outlasted its wall time: then the work it waits with is a job's
    /// (F130). `None` for work that waits as a job's already, or for a
    /// fetch that cannot outlast anything.
    fn overflow_watch(&self) -> Option<Overflow> {
        self.overflowed.clone().filter(|_| !self.waits_like_a_job())
    }

    /// Whether no attempt follows the one that was just ruled on. A session's
    /// persona that was turned away cannot be replaced: the request ends with
    /// what it got.
    fn ends_by(&self, ruling: &Ruling) -> bool {
        ruling.step == Step::Finish || (self.order.pin.is_some() && ruling.penalty.is_some())
    }

    /// Whether the last attempt was a flow cut by its job's cancel (F175).
    fn was_cancelled(&self) -> bool {
        self.cancel.is_some()
            && self
                .last
                .as_ref()
                .is_some_and(|last| last.reason.as_deref() == Some(CANCELLED))
    }

    /// Whether the last attempt was cut because the server stopped.
    fn was_cut(&self) -> bool {
        self.last
            .as_ref()
            .is_some_and(|last| last.reason.as_deref() == Some(INTERRUPTED))
    }

    /// What the request ends with after the attempt that `ruling` is of;
    /// `None` when another follows. After a flow that acted none does,
    /// whatever ended it (D63): where only that forbids another, it is the
    /// reason, beside the outcome that stopped the flow.
    fn end_after(&self, ruling: &Ruling) -> Option<(Outcome, Option<String>)> {
        if self.ends_by(ruling) {
            return Some(self.ending());
        }
        let (outcome, _) = self.standing();
        self.acted.map(|_| (outcome, Some(FLOW_ACTED.to_owned())))
    }

    /// Whether only its method keeps the request from another attempt after
    /// the one that came to `output` (F628). A block is a plain client's
    /// answer, and a session's persona is not replaced, whatever the method.
    fn sent_once(&self, output: &AttemptOutput) -> bool {
        let answered = output.outcome().is_block()
            && (self.order.level == Level::Plain || self.order.pin.is_some());
        self.once && output.classification.retryable && !answered
    }

    /// What the request ends with after its last attempt: what that came to,
    /// and for a `POST` that a `GET` would follow, that it is not repeated.
    fn ending(&self) -> (Outcome, Option<String>) {
        let (outcome, reason) = self.standing();
        if self.last.as_ref().is_some_and(|last| self.sent_once(last)) {
            return (outcome, Some(POST_NOT_REPEATED.to_owned()));
        }
        (outcome, reason)
    }

    /// What a request taken up again with nothing left of its budget ends
    /// with: what its last attempt reached, `interrupted` where that is not
    /// known, and as [`Self::ending`] says it for a `POST` (F628).
    fn spent(&self) -> (Outcome, Option<String>) {
        let unwritten = is_unwritten(self.sent, &self.attempts);
        let (outcome, reason) = if unwritten {
            (Outcome::ProviderError, Some(INTERRUPTED.to_owned()))
        } else {
            self.standing()
        };
        let last = self.attempts.last();
        let for_good = last.is_some_and(|last| last.is_final && !last.outcome.is_success());
        if self.once && (unwritten || !for_good) {
            return (outcome, Some(POST_NOT_REPEATED.to_owned()));
        }
        (outcome, reason)
    }

    /// What a request taken up again ends with though it has retries left:
    /// its last attempt failed and was not to be made again (F455). A page
    /// that was read, or a flow that only read, is asked for again: nobody has
    /// what was read. `None` once this run made an attempt.
    fn ended_before(&self) -> Option<(Outcome, Option<String>)> {
        let last = self.attempts.last().filter(|_| self.last.is_none())?;
        (last.is_final && !last.outcome.is_success()).then(|| self.standing())
    }

    /// What a flow taken up again ends with that had acted: as
    /// [`Self::ended_before`], else with `flow_acted`, beside the outcome of
    /// the attempt it acted in where that is stored and failed.
    fn acted_before(&self) -> Option<(Outcome, Option<String>)> {
        let acted = self.acted?;
        let stopped = self
            .attempts
            .last()
            .filter(|last| last.finished_at >= acted && !last.outcome.is_success())
            .map_or(Outcome::ProviderError, |last| last.outcome);
        let why = || (stopped, Some(FLOW_ACTED.to_owned()));
        Some(self.ended_before().unwrap_or_else(why))
    }

    /// Whether the crawl's `deny` patterns name `url`.
    fn lists(&self, url: &Url) -> bool {
        let deny = self.order.deny.as_ref();
        deny.is_some_and(|deny| deny.names(url))
    }

    /// What the request came to by its last attempt. A request taken up
    /// again whose last stored attempt read the page has no page to show
    /// for it: the process went away between the attempt and its result,
    /// and the body went with it. It is no success (`ok` with no body,
    /// nothing extracted): `provider_error`, `interrupted` (review of
    /// #113).
    fn standing(&self) -> (Outcome, Option<String>) {
        match (&self.last, self.attempts.last()) {
            (Some(last), _) => (last.outcome(), last.reason.clone()),
            (None, Some(attempt)) if attempt.outcome.is_success() => {
                (Outcome::ProviderError, Some(INTERRUPTED.to_owned()))
            }
            (None, Some(attempt)) => (attempt.outcome, attempt.reason.clone()),
            (None, None) => (Outcome::ProviderError, None),
        }
    }
}

/// The writes that book one attempt. One that was made is not made again when
/// the whole is tried again: a block is not counted twice because the write
/// after it failed. One whose answer was lost is made again, and may count
/// twice.
#[derive(Debug, Default)]
struct Steps {
    /// How many were made.
    made: usize,
    /// How many this pass came by.
    passed: usize,
}

impl Steps {
    /// A pass over the same writes, in the same order, begins.
    const fn begin(&mut self) {
        self.passed = 0;
    }

    /// The next write, unless an earlier pass made it.
    async fn once<T>(
        &mut self,
        write: impl Future<Output = Result<T, SchedulerError>>,
    ) -> Result<(), SchedulerError> {
        self.passed += 1;
        if self.passed > self.made {
            write.await?;
            self.made = self.passed;
        }
        Ok(())
    }
}

/// How a run of the pipeline ended.
#[derive(Debug)]
enum Ran {
    Finished(Box<FetchReport>),
    Deferred(Deferred),
    Stopped,
}

impl Pipeline {
    /// A pipeline over a scheduler and an executor.
    pub fn new(
        scheduler: Arc<Scheduler>,
        executor: Arc<dyn AttemptExecutor>,
        verdicts: Arc<Verdicts>,
        settings: PipelineSettings,
    ) -> Self {
        Self {
            scheduler,
            executor,
            verdicts,
            settings,
            archive: None,
            scouts: ScoutSettings::default(),
            desk: Arc::new(Desk::default()),
            under_way: Arc::new(UnderWay::default()),
            flights: Arc::new(Flights::default()),
        }
    }

    /// The same pipeline, keeping the sites' scouts as `settings` say in
    /// place of the defaults.
    #[must_use]
    pub const fn with_scouts(mut self, settings: ScoutSettings) -> Self {
        self.scouts = settings;
        self
    }

    /// The same pipeline, keeping what a request asks to keep of its page
    /// in `archive`. Without one nothing is kept and a stored result has
    /// no bodies.
    #[must_use]
    pub fn with_archive(mut self, archive: Arc<dyn Archive>) -> Self {
        self.archive = Some(archive);
        self
    }

    /// The settings the pipeline works with.
    pub const fn settings(&self) -> &PipelineSettings {
        &self.settings
    }

    /// Whether a site's reader asks for its sitemaps itself
    /// ([`ScoutSettings::own_scout`]): then nobody is kept from reading a
    /// site for being its scout.
    pub fn own_scout(&self) -> bool {
        self.scouts.own_scout
    }

    fn backend(&self) -> &Arc<dyn Backend> {
        self.scheduler.backend()
    }

    /// The personas as the scheduler sees them now: for a caller that has
    /// to know whether there is somebody else to send (a crawl keeps the
    /// persona that reads a site's sitemaps apart from its visitor).
    ///
    /// # Errors
    ///
    /// Fails when the backend fails.
    pub async fn personas(&self) -> Result<Vec<PersonaView>, SchedulerError> {
        self.backend().personas().await
    }

    fn now(&self) -> Timestamp {
        self.scheduler.clock().now()
    }

    /// Runs a fetch to its end, however long that takes.
    ///
    /// # Errors
    ///
    /// Fails when the request cannot be accepted (a URL without a host,
    /// pacing that does not exist) or the backend fails. A fetch that
    /// could not get its page is not an error: its report says why.
    pub async fn fetch(&self, order: FetchOrder) -> Result<FetchReport, SchedulerError> {
        self.fetch_as(RequestId::new(), order, None).await
    }

    /// Runs a synchronous fetch for at most its wall time. One that takes
    /// longer runs on and is handed back to be picked up as a job (spec
    /// §8.4).
    ///
    /// # Errors
    ///
    /// As [`Self::fetch`].
    pub async fn fetch_sync(&self, order: FetchOrder) -> Result<Synchronous, SchedulerError> {
        self.fetch_sync_as(RequestId::new(), order, None).await
    }

    /// [`Self::fetch_sync`] under an id the caller minted: the API answers
    /// with it before the fetch has one of its own (`X-Request-Id`). `beside`
    /// goes on for as long as the fetch does.
    ///
    /// # Errors
    ///
    /// As [`Self::fetch`].
    pub async fn fetch_sync_as(
        &self,
        request: RequestId,
        order: FetchOrder,
        beside: Option<Beside>,
    ) -> Result<Synchronous, SchedulerError> {
        let wall = self.settings.sync_wall_time;
        let wall_ends = self.later_by(wall);
        let pipeline = self.clone();
        let (overflow, overflowed) = tokio::sync::watch::channel(false);
        // Said once the fetch is carried on as a job and the job is
        // cancelled (F109), or within the wall time when its caller hangs
        // up (F128).
        let (stop, stopping) = tokio::sync::watch::channel(false);
        let stop = Arc::new(stop);
        let mut hang_up = HangUp {
            stop: Arc::clone(&stop),
            armed: true,
        };
        let span = fetch_span(request, &order);
        let fetch = async move {
            let mut course = pipeline.begin(request, order, None, None).await?;
            course.overflowed = Some(overflowed);
            course.wall_ends = wall_ends;
            let ran = Box::pin(pipeline.run(course, Some(stopping))).await;
            note_ending(&ran);
            ran
        };
        let mut task = tokio::spawn(Beside::around(beside, fetch).instrument(span));
        let waited = tokio::time::timeout(wall, &mut task).await;
        // Its caller waited to the end: the fetch is not stopped for it.
        hang_up.armed = false;
        let Ok(finished) = waited else {
            // From here on the fetch is a job's, and the work it waits with
            // is a job's (F130).
            overflow.send_replace(true);
            return Ok(Synchronous::Overflowed(Running {
                request,
                task,
                stop,
                _overflow: overflow,
            }));
        };
        match finished.unwrap_or_else(|error| Err(SchedulerError::of_join(&error)))? {
            Ran::Finished(report) => Ok(Synchronous::Finished(report)),
            // Nothing is deferred or stopped inside the wall time.
            Ran::Deferred(_) | Ran::Stopped => Err(SchedulerError::ShuttingDown),
        }
    }

    /// Runs a fetch that is refused instead of waiting for a persona past
    /// `patience`: for a caller that would rather hear "not now".
    ///
    /// # Errors
    ///
    /// As [`Self::fetch`].
    pub async fn fetch_within(
        &self,
        order: FetchOrder,
        patience: Duration,
    ) -> Result<FetchReport, SchedulerError> {
        let give_up_at = self.now().checked_add(patience).ok();
        self.fetch_as(RequestId::new(), order, give_up_at).await
    }

    /// Every later site a flow's `goto` steps reach besides `domain`, in
    /// the order of their first step, each under its own policy (F101).
    async fn flow_legs(
        &self,
        order: &FetchOrder,
        domain: &str,
    ) -> Result<Vec<FlowLeg>, SchedulerError> {
        let policies = self.verdicts.policies().current();
        let mut legs: Vec<FlowLeg> = Vec::new();
        for url in flow_gotos(order) {
            let Some(host) = url.host_str().map(str::to_ascii_lowercase) else {
                continue;
            };
            if host == domain || legs.iter().any(|leg| leg.domain == host) {
                continue;
            }
            let policy = policies.domains.resolve(&host);
            let pacing = policy.pacing_for(order.pacing.as_ref(), &policies.pacing)?;
            let site = kage_crawl::site::of_host(&host);
            let scout = if self.scouts.own_scout {
                None
            } else {
                self.site_scout(&site).await?
            };
            legs.push(FlowLeg {
                domain: host,
                policy,
                pacing,
                site,
                scout,
            });
        }
        Ok(legs)
    }

    /// Who may not read what a request asks for: the scout of its site, the
    /// later sites of its flow with theirs, and the personas whose address
    /// one of them knows as a plain exit.
    async fn kept_from(
        &self,
        order: &FetchOrder,
        domain: &str,
        site: &str,
    ) -> Result<KeptFrom, SchedulerError> {
        // The site's scout reads none of its pages, unless the reader is
        // its own scout; not in a session either (QA round four's
        // pool0-04: a session's persona was the session's, whatever else
        // it was).
        let site_scout = if order.scout || self.scouts.own_scout {
            None
        } else {
            self.site_scout(site).await?
        };
        let legs = self.flow_legs(order, domain).await?;
        let former_exits = if order.scout {
            Vec::new()
        } else {
            let sites = std::iter::once(site).chain(legs.iter().map(|leg| leg.site.as_str()));
            self.former_exits(sites.map(str::to_owned).collect())
                .await?
        };
        Ok(KeptFrom {
            site_scout,
            legs,
            former_exits,
        })
    }

    /// Resolves what a request is under the policies in force, and stores
    /// it.
    #[allow(clippy::too_many_lines)] // One request, every field of its course.
    async fn begin(
        &self,
        id: RequestId,
        mut order: FetchOrder,
        give_up_at: Option<Timestamp>,
        earlier: Option<Vec<Attempt>>,
    ) -> Result<Course, SchedulerError> {
        // One normal form of a host (F104): `example.org.` is the site
        // `example.org` to the breaker, the cooldowns, the pace, the plain
        // exit and the cache, and is asked for as `example.org`. A host with
        // an empty label keeps it, and the guard refuses it before anything
        // is sent.
        if let Ok(normal) = kage_core::urlnorm::normal_url(&order.url) {
            order.url = normal;
        }
        let domain = order
            .url
            .host_str()
            .map(str::to_ascii_lowercase)
            .ok_or_else(|| SchedulerError::NoHost(order.url.to_string()))?;
        let policies = self.verdicts.policies().current();
        let policy = policies.domains.resolve(&domain);
        let pacing = policy.pacing_for(order.pacing.as_ref(), &policies.pacing)?;
        let site = kage_crawl::site::of_host(&domain);
        // A request that is taken up again was stored when it was accepted.
        let resumed = earlier.is_some();
        // Before the request is stored: one that is new and whose lookup the
        // database did not answer leaves nothing behind (F683).
        let kept = self.kept_from(&order, &domain, &site).await;
        let KeptFrom {
            site_scout,
            legs,
            former_exits,
        } = kept.map_err(|error| {
            if resumed {
                error
            } else {
                error.before_asking()
            }
        })?;
        let request = RequestRecord {
            id,
            api_key_id: order.api_key,
            job_id: order.job,
            session_id: order.session.clone(),
            url: order.url.to_string(),
            method: order.method.to_string(),
            domain: domain.clone(),
            level: order.level,
            spec: order.spec.clone(),
            created_at: self.now(),
            finished_at: None,
            outcome: None,
        };
        if !resumed {
            self.backend().save_request(&request, order.lease).await?;
        }
        let earlier = earlier.unwrap_or_default();

        // What a `POST` does at its site is done again by the next: its caller
        // says whether there is one, not the policy (F628).
        let is_post = order.method == http::Method::POST;
        let retries = order
            .max_retries
            .unwrap_or(if is_post { 0 } else { policy.retries });
        let once = is_post && order.max_retries.is_none() && policy.retries > 0;
        let sent = if resumed && is_post {
            self.backend().acted_at(id).await?
        } else {
            None
        };
        // Those that were never stored left a gap in the numbers, but for the
        // last.
        let gaps = if is_post {
            let last = earlier.iter().map(|attempt| attempt.n).max().unwrap_or(0);
            let known = u32::try_from(earlier.len()).unwrap_or(u32::MAX);
            last.saturating_sub(known) + u32::from(is_unwritten(sent, &earlier))
        } else {
            0
        };
        let lost = (0..gaps).map(|_| (None, Outcome::ProviderError, None));
        // Attempts a busy context refused before the request changed hands
        // spent no retry, and still do not (QA round three, lock-01).
        let made = earlier.iter().map(|attempt| {
            let reason = attempt.reason.as_deref();
            let tried = attempt.persona_id.filter(|_| !ended_by_kage(reason));
            (tried, attempt.outcome, unmade_before(reason))
        });
        let progress = RequestProgress::new(order.level, retries).resumed_marked(made.chain(lost));
        // The networks of the personas that were blocked before the
        // request changed hands are avoided as if it had not.
        let avoid = if progress.blocked().is_empty() {
            Vec::new()
        } else {
            self.backend()
                .personas()
                .await?
                .into_iter()
                .filter(|view| progress.blocked().contains(&view.id))
                .map(|view| view.network)
                .collect()
        };
        let acted = if resumed && order.flow.is_some() {
            self.backend().acted_at(id).await?
        } else {
            None
        };
        let course = Course {
            former_exits,
            progress,
            order,
            request,
            domain,
            policy,
            legs,
            pacing,
            attempts: earlier,
            last: None,
            last_persona: None,
            waited: Duration::ZERO,
            avoid,
            retry: None,
            give_up_at,
            job: false,
            overflowed: None,
            wall_ends: None,
            site,
            site_scout,
            hops: Vec::new(),
            flight: None,
            cancel: None,
            fence: None,
            acted,
            once,
            sent,
            left_open: 0,
            resumed,
        };
        // What the attempts before this claim were led to may not have been
        // written down (F317).
        self.read_before(&course).await?;
        Ok(course)
    }

    async fn fetch_as(
        &self,
        id: RequestId,
        order: FetchOrder,
        give_up_at: Option<Timestamp>,
    ) -> Result<FetchReport, SchedulerError> {
        let span = fetch_span(id, &order);
        let ran = async {
            let course = self.begin(id, order, give_up_at, None).await?;
            let ran = Box::pin(self.run(course, None)).await;
            note_ending(&ran);
            ran
        }
        .instrument(span)
        .await;
        match ran? {
            Ran::Finished(report) => Ok(*report),
            // Without a stop signal nothing is deferred and nothing stops.
            Ran::Deferred(_) | Ran::Stopped => Err(SchedulerError::ShuttingDown),
        }
    }

    /// Runs a fetch for a job (see the module documentation). `earlier` is
    /// `None` for a request that is new, and the attempts made so far for
    /// one that is taken up again under its id: by the process that began
    /// it or by another after it stopped.
    ///
    /// # Errors
    ///
    /// As [`Self::fetch`].
    pub async fn fetch_for_job(
        &self,
        id: RequestId,
        order: FetchOrder,
        earlier: Option<Vec<Attempt>>,
        stop: Stop,
    ) -> Result<JobFetch, SchedulerError> {
        self.job_fetch(id, order, earlier, stop, None).await
    }

    /// [`Self::fetch_for_job`] of a flow's job, with its cancel (F175):
    /// `stop` takes what waits out of the queue as for any job; `cancel`
    /// also cuts the flow that is under way. The sidecar finishes the step
    /// it is at and begins no other, and the fetch is stopped with the cut
    /// attempt (`provider_error`, reason `cancelled`) in its record. A
    /// server that stops says `stop` only: a flow under way is waited for.
    ///
    /// # Errors
    ///
    /// As [`Self::fetch`].
    pub async fn fetch_flow_for_job(
        &self,
        id: RequestId,
        order: FetchOrder,
        earlier: Option<Vec<Attempt>>,
        stop: Stop,
        cancel: Stop,
    ) -> Result<JobFetch, SchedulerError> {
        self.job_fetch(id, order, earlier, stop, Some(cancel)).await
    }

    async fn job_fetch(
        &self,
        id: RequestId,
        order: FetchOrder,
        earlier: Option<Vec<Attempt>>,
        stop: Stop,
        cancel: Option<Stop>,
    ) -> Result<JobFetch, SchedulerError> {
        let span = fetch_span(id, &order);
        let ran = async {
            let mut course = self.begin(id, order, None, earlier).await?;
            course.job = true;
            course.cancel = cancel;
            let ran = Box::pin(self.run(course, Some(stop))).await;
            note_ending(&ran);
            ran
        }
        .instrument(span)
        .await;
        Ok(match ran? {
            Ran::Finished(report) => JobFetch::Finished(report),
            Ran::Deferred(deferred) => JobFetch::Deferred(deferred),
            Ran::Stopped => JobFetch::Stopped,
        })
    }

    /// Ends a request that will not be attempted any more (its job was
    /// cancelled, or waited as long as it may) with `provider_error` and
    /// the reason, so that whoever asks for its result is told why there is
    /// none. `earlier` are the attempts it had. The result says nothing the
    /// site said, so it is written only while the job is held under
    /// `lease`: a worker that lost its job ends none of the job's requests
    /// (QA round four F249, review of #113).
    ///
    /// # Errors
    ///
    /// Fails when the backend fails; [`SchedulerError::is_lease_lost`], and
    /// nothing is written, when the job is not held under `lease`.
    pub async fn abandon(
        &self,
        id: RequestId,
        order: FetchOrder,
        earlier: Vec<Attempt>,
        reason: &str,
        lease: Lease,
    ) -> Result<FetchReport, SchedulerError> {
        self.abandon_until(id, order, earlier, (reason, None), lease)
            .await
    }

    /// The same, and the result says from when asking again is worth it, where
    /// that is known (F536).
    ///
    /// # Errors
    ///
    /// As [`Self::abandon`].
    pub async fn abandon_until(
        &self,
        id: RequestId,
        order: FetchOrder,
        earlier: Vec<Attempt>,
        (reason, retry_at): (&str, Option<Timestamp>),
        lease: Lease,
    ) -> Result<FetchReport, SchedulerError> {
        let mut course = self.begin(id, order, None, Some(earlier)).await?;
        course.fence = Some(lease);
        self.conclude(
            course,
            Outcome::ProviderError,
            Some(reason.to_owned()),
            retry_at,
        )
        .await
    }

    /// The same for the request of a flow that acted at `acted` and is not run
    /// again (D63): with the outcome of the attempt it acted in, where that is
    /// stored and failed, and with `flow_acted`, or why the attempt says that
    /// it was the last.
    ///
    /// # Errors
    ///
    /// As [`Self::abandon`].
    pub async fn abandon_acted(
        &self,
        id: RequestId,
        order: FetchOrder,
        earlier: Vec<Attempt>,
        acted: Timestamp,
        lease: Lease,
    ) -> Result<FetchReport, SchedulerError> {
        let mut course = self.begin(id, order, None, Some(earlier)).await?;
        course.fence = Some(lease);
        // An order whose steps cannot be read any more says nothing of it.
        course.acted = Some(acted);
        let (outcome, reason) = course
            .acted_before()
            .unwrap_or_else(|| (Outcome::ProviderError, Some(FLOW_ACTED.to_owned())));
        self.conclude(course, outcome, reason, None).await
    }

    /// Stores one capture point of a flow as a request and a result of its
    /// own, so that it is read, kept and deleted like any other result.
    /// The flow's attempts stay with the flow's own request. The request is
    /// stored as one that has ended, before what it keeps, which names it: a
    /// server that is killed in between leaves none open (F501).
    ///
    /// # Errors
    ///
    /// Fails when the backend fails; [`SchedulerError::is_lease_lost`], and
    /// nothing more is written, when the job is not held under its lease.
    pub async fn keep_capture(&self, capture: Capture<'_>) -> Result<Kept, SchedulerError> {
        let page = capture.page;
        let id = RequestId::new();
        let now = self.now();
        let domain = Url::parse(&page.final_url)
            .ok()
            .and_then(|url| url.host_str().map(str::to_ascii_lowercase))
            .unwrap_or_else(|| "(none)".to_owned());
        let classification = self.verdicts.judge_page(page);
        let outcome = classification.outcome;
        let request = RequestRecord {
            id,
            api_key_id: capture.api_key,
            job_id: capture.job,
            session_id: capture.session,
            url: page.final_url.clone(),
            method: http::Method::GET.to_string(),
            domain,
            level: capture.level,
            spec: capture.spec,
            created_at: now,
            finished_at: Some(now),
            outcome: Some(outcome),
        };
        self.backend()
            .save_answered(&request, capture.lease)
            .await?;

        let block = classification.block.clone().filter(|_| outcome.is_block());
        let output = AttemptOutput::of_page(Box::new(page.clone()), classification);
        let headers = if self.settings.expose_set_cookie {
            output.headers.clone()
        } else {
            redact_set_cookie(&output.headers)
        };
        let archived = match &self.archive {
            Some(archive) => archive.keep(id, capture.keep, &output, now).await,
            None => Archived::default(),
        };
        let options = capture
            .extract
            .filter(|_| outcome.is_success() && read::is_document(&output));
        let reading = match (
            read::document_of(&output),
            options,
            Url::parse(&page.final_url),
        ) {
            (Some(document), Some(options), Ok(loaded_from)) => {
                let seen = read::seen_links(&output).filter(|_| options.links);
                read::read_document(document, loaded_from, false, Some(options), seen).await
            }
            _ => Reading {
                missing: options.and_then(|_| read::unread(&output)),
                ..Reading::default()
            },
        };
        let extract = reading.extract;
        // What the sidecar did not have, what could not be stored (F673), and
        // what could not be read.
        let mut missing = visit::missing(page);
        missing.extend(archived.missing);
        missing.extend(reading.missing);
        let record = FetchRecord {
            id: ResultId::new(),
            request_id: id,
            outcome,
            status: output.status,
            headers,
            final_url: output.final_url.clone(),
            redirects: output.redirects.clone(),
            truncated: output.body_cut(),
            extract: extract.clone(),
            xhr: archived.xhr,
            artifacts: archived.artifacts.clone(),
            persona: capture.persona,
            block,
            cached: false,
            cached_at: None,
            reason: output.reason.clone(),
            // A capture point of a flow is no visit of its own: the flow's
            // last result says what applied. The page's log where the step
            // asked for it (F610), what its screenshot and PDF fired in the
            // page (F583), what came of them, and what it lacks, is its own.
            visit: Visit {
                console: visit::asked_console(page),
                side_effects: visit::side_effects(page),
                missing,
                capture_notes: visit::capture_notes(page),
                ..Visit::default()
            },
            reading: None,
            created_at: now,
        };
        match capture.lease {
            Some(lease) => self.backend().finish_under(&record, lease).await?,
            None => self.backend().finish(&record).await?,
        }
        Ok(Kept {
            request: id,
            outcome,
            status: record.status,
            artifacts: archived.artifacts,
            extract,
        })
    }

    /// The attempts of a request until it is done, deferred or stopped.
    async fn run(&self, course: Course, mut stop: Option<Stop>) -> Result<Ran, SchedulerError> {
        let id = course.request.id;
        let finished = |report| Ok(Ran::Finished(Box::new(report)));
        // The guard looks at the URL before anything is sent anywhere.
        if let Err(denial) = check_url(&course.order.url, &self.settings.security) {
            tracing::info!(request = %id, %denial, "the URL is refused");
            return finished(
                self.conclude(
                    course,
                    Outcome::SsrfDenied,
                    Some("ssrf_denied".to_owned()),
                    None,
                )
                .await?,
            );
        }
        // A flow that acted is not run again (D63), and a request that was
        // taken up again with nothing left of its budget ends with what its
        // last attempt reached.
        let spent = || (!course.progress.attempts_left()).then(|| course.spent());
        if let Some((outcome, reason)) = course.acted_before().or_else(spent) {
            return finished(self.conclude(course, outcome, reason, None).await?);
        }
        let mut course = match Box::pin(self.before(course, stop.as_ref())).await? {
            Ok(course) => course,
            Err(ran) => return Ok(ran),
        };
        // Once it is known that it was led nowhere it may not go.
        if let Some((outcome, reason)) = course.ended_before() {
            return finished(self.conclude(course, outcome, reason, None).await?);
        }
        if course.order.level == Level::Plain {
            return Box::pin(self.run_plain(course, stop)).await;
        }

        loop {
            // A session's persona that is the scout of a site the request
            // reaches reads none of its pages, and a session never moves:
            // nobody may serve it (QA round four's pool0-04).
            if self.pinned_to_scout(&course) {
                let (outcome, reason) = if course.attempts.is_empty() {
                    course.count_refusal(SESSION_PERSONA_CONFLICT);
                    let reason = SESSION_PERSONA_CONFLICT.to_owned();
                    (Outcome::ProviderError, Some(reason))
                } else {
                    course.standing()
                };
                return finished(self.conclude(course, outcome, reason, None).await?);
            }
            // Waiting for a persona and its turn (spec §20).
            let work = self.work(&course);
            let overflow = course.overflow_watch();
            let acquiring = self.scheduler.acquire(work).instrument(tracing::info_span!(
                "scheduler.wait",
                kind = ?course.order.priority,
                n = course.progress.attempts() + 1,
            ));
            let granted = match waited(acquiring, stop.as_mut(), overflow).await {
                Waited::Answered(granted) => granted,
                Waited::Stopped => return Box::pin(self.stopped_run(course)).await,
                // Taken out of the queue, and put in again as a job's.
                Waited::Overflowed => continue,
            };
            let grant = match granted {
                Ok(grant) => grant,
                Err(mut refused) => {
                    // Its last persona may have been given such an address
                    // while the request waited.
                    if refused.reason == Refusal::NoPersona && self.kept_off(&course).await? {
                        refused = crate::scheduler::Refused {
                            reason: Refusal::KnownAsPlainExit,
                            retry_at: None,
                        };
                    }
                    return Box::pin(self.refused(course, &refused)).await;
                }
            };
            // Its persona may have become a scout while the request waited:
            // the turn is given back, no attempt is spent, and another
            // persona makes it, or the session is told above.
            let Some(grant) = self.still_reads(&mut course, grant).await? else {
                continue;
            };
            let ruling = self.attempt(&mut course, grant).await?;
            // The server stopped waiting for the page: this process asks
            // for nothing more. A job's fetch is given back with the cut
            // attempt in its record; any other ends with it.
            if course.was_cut() {
                return Box::pin(self.after_cut(course)).await;
            }
            // A flow its job's cancel cut asks for nothing more (F175).
            if course.was_cancelled() {
                return Box::pin(self.stopped_run(course)).await;
            }
            // Where its redirects led is judged before its page is handed on
            // or asked for again (F53).
            course = match Box::pin(self.landing(course)).await? {
                Ok(course) => course,
                Err(ran) => return Ok(ran),
            };
            if let Some((outcome, reason)) = course.end_after(&ruling) {
                return finished(self.conclude(course, outcome, reason, None).await?);
            }
            if course.waits_for_left_open() {
                return Ok(Ran::Deferred(self.until_closed(&course, None)));
            }
            course.retry = Some(self.retry_pause(&course));
        }
    }

    /// How long a job's page waits for the browsers a server before this one
    /// left open: until a sidecar closes what nobody uses, or until `sooner`,
    /// when another persona is back before that. The site waits with it, whose
    /// other pages would meet the same (F523).
    fn until_closed(&self, course: &Course, sooner: Option<Timestamp>) -> Deferred {
        let met = course.progress.left_open().clamp(1, LEFT_OPEN_WAITS);
        let closed = self.later_by(LEFT_OPEN_WAIT * met);
        let retry_at = [closed, sooner].into_iter().flatten().min();
        tracing::info!(
            request = %course.request.id,
            retry_at = retry_at.map(tracing::field::display),
            "browsers that the server before left open are in the way: the page waits until they are closed"
        );
        Deferred {
            reason: Refusal::NoPersona,
            retry_at,
            alone: false,
        }
    }

    /// Whether the fetch is in a session whose persona was retired, which ended
    /// the session: whoever comes later is told so before it waits, and the one
    /// that waited for its turn is told the same.
    async fn session_ended(&self, course: &Course) -> Result<bool, SchedulerError> {
        let order = &course.order;
        let Some(pin) = order
            .pin
            .filter(|_| order.session.is_some() && !order.scout)
        else {
            return Ok(false);
        };
        let persona = self.backend().persona(pin).await?;
        Ok(persona.is_none_or(|persona| !persona.is_live()))
    }

    /// How a run ends whose next attempt the scheduler refused: a job waits
    /// out what only says "not now"; otherwise what was reached before
    /// stands, and a request that never got an attempt is answered with
    /// the reason.
    async fn refused(
        &self,
        course: Course,
        refused: &crate::scheduler::Refused,
    ) -> Result<Ran, SchedulerError> {
        course.count_refusal(refused.reason.as_str());
        if course.left_open > 0 && refused.reason == Refusal::NoPersona {
            return Ok(Ran::Deferred(self.until_closed(&course, refused.retry_at)));
        }
        if course.waits_like_a_job() && waits(refused) {
            return Ok(Ran::Deferred(Deferred {
                reason: refused.reason,
                retry_at: refused.retry_at,
                // A session's persona is every page's: it excludes nobody.
                alone: refused.reason == Refusal::NoPersona
                    && course.order.pin.is_none()
                    && course.keeps_personas_out(),
            }));
        }
        let (outcome, reason) = if !course.attempts.is_empty() {
            course.standing()
        } else if refused.reason == Refusal::NoPersona && self.session_ended(&course).await? {
            (Outcome::ProviderError, Some(SESSION_ENDED.to_owned()))
        } else {
            (
                Outcome::ProviderError,
                Some(refused.reason.as_str().to_owned()),
            )
        };
        let report = self
            .conclude(course, outcome, reason, refused.retry_at)
            .await?;
        Ok(Ran::Finished(Box::new(report)))
    }

    /// The attempts of a plain client (level 0) until it is done, deferred
    /// or stopped: each through the site's gates and from its exit.
    async fn run_plain(
        &self,
        mut course: Course,
        mut stop: Option<Stop>,
    ) -> Result<Ran, SchedulerError> {
        loop {
            let Some(route) = self.plain_route(&course).await? else {
                let refused = crate::scheduler::Refused {
                    reason: Refusal::PlainExitUnavailable,
                    retry_at: self.later_by(PLAIN_EXIT_WAIT),
                };
                return Box::pin(self.refused(course, &refused)).await;
            };
            let mut work = self.work(&course);
            // A retry waits its pause, drawn as for a persona at the
            // persona's middle pace.
            if let Some(retry) = course.retry {
                let pause = retry_pause(&retry.pause, 1.0, &retry.seed);
                work.not_before = self.now().checked_add(pause).ok();
            }
            let overflow = course.overflow_watch();
            let acquiring = self
                .scheduler
                .acquire_plain(work)
                .instrument(tracing::info_span!(
                    "scheduler.wait",
                    kind = ?course.order.priority,
                    n = course.progress.attempts() + 1,
                ));
            let granted = match waited(acquiring, stop.as_mut(), overflow).await {
                Waited::Answered(granted) => granted,
                Waited::Stopped => return Box::pin(self.stopped_run(course)).await,
                Waited::Overflowed => continue,
            };
            let grant = match granted {
                Ok(grant) => grant,
                Err(refused) => {
                    return Box::pin(self.refused(course, &refused)).await;
                }
            };
            // The turn may have come minutes later: the exit may carry a
            // persona by now, or leave by an address a persona read the
            // site from (F74). Then the turn is given back, with nothing
            // asked of the site, and the request goes the way there is now.
            if self.plain_route(&course).await? != Some(route) {
                course.waited += kage_core::duration::unsigned(grant.dispatch().waited);
                grant.complete(Courtesy::NotTheSite);
                continue;
            }
            let ruling = self.attempt_plain(&mut course, grant, route).await?;
            if course.was_cut() {
                return Box::pin(self.after_cut(course)).await;
            }
            course = match Box::pin(self.landing(course)).await? {
                Ok(course) => course,
                Err(ran) => return Ok(ran),
            };
            match ruling.step {
                Step::Retry => course.retry = Some(self.retry_pause(&course)),
                Step::Finish => {
                    let (outcome, reason) = course.ending();
                    let report = self.conclude(course, outcome, reason, None).await?;
                    return Ok(Ran::Finished(Box::new(report)));
                }
            }
        }
    }

    /// The moment `wait` from now.
    fn later_by(&self, wait: Duration) -> Option<Timestamp> {
        self.now().checked_add(wait).ok()
    }

    /// Where a plain client's attempt leaves from: the host's connection;
    /// under the pool the site's own plain exit (one of the pool's proxies
    /// that carry no persona, chosen once by a draw seeded by the site and
    /// recorded, ADR 0013), else, when the pool has none, the proxy of the
    /// site's scout (chosen now when the site has none, and its scout from
    /// then on). `None` when that address cannot carry traffic now: the
    /// request waits or is refused, never sent from another address.
    async fn plain_route(&self, course: &Course) -> Result<Option<PlainRoute>, SchedulerError> {
        self.plain_route_of(&course.site, &course.order.url).await
    }

    /// [`Self::plain_route`] of the site `site`, whose page `url` is: what a
    /// redirect hop of a plain client to another site leaves from (F166).
    pub(crate) async fn plain_route_of(
        &self,
        site: &str,
        url: &Url,
    ) -> Result<Option<PlainRoute>, SchedulerError> {
        if self.settings.plain_exit == Exit::Host {
            return Ok(Some(PlainRoute::Host));
        }
        if let Some(exit) = self.own_plain_exit(site).await? {
            return Ok(exit.map(PlainRoute::Pool));
        }
        let scout = match self.site_scout(site).await? {
            Some(scout) => Some(scout),
            None => self.scout_for(url, &[], 1, Level::Plain).await?,
        };
        let Some(scout) = scout else {
            return Ok(None);
        };
        Ok(self
            .backend()
            .plain_exit(scout)
            .await?
            .map(PlainRoute::Pool))
    }

    /// The site's plain exit among the pool's own (ADR 0013): `Some(Some)`
    /// with the recorded one when it can carry traffic, `Some(None)` when
    /// it cannot now (wait, never another address), and `None` when the
    /// pool has no plain exit of its own for the site, so that the scout's
    /// proxy serves. A site without one gets one of the usable ones now,
    /// by a draw seeded by the site, and keeps it until its proxy retires;
    /// never one whose address a persona read the site from (F74), unless
    /// the reader is its own scout, where one address does both by design.
    /// Where the pool has such exits and none is usable now, the site waits
    /// for one: the scout's address first and an exit's later would be two.
    pub(crate) async fn own_plain_exit(
        &self,
        site: &str,
    ) -> Result<Option<Option<ProxyId>>, SchedulerError> {
        let backend = self.backend();
        let own_scout = self.scouts.own_scout;
        if let Some((proxy, usable)) = backend.site_exit(site).await? {
            if !usable {
                return Ok(Some(None));
            }
            // Weighed each time, as when it was chosen: a vendor may have
            // moved it.
            if own_scout || backend.read_by_persona(site, Some(proxy)).await?.is_empty() {
                // The site is about to meet the address it has now.
                if !backend.met_exit(site, proxy).await? {
                    backend.set_site_exit(site, proxy, self.now()).await?;
                }
                return Ok(Some(Some(proxy)));
            }
            backend.clear_site_exit(site, proxy).await?;
        }
        let mut exits = backend.plain_exits().await?;
        if !own_scout && !exits.is_empty() {
            // For good: the site does not wait for these.
            let read = backend.read_by_persona(site, None).await?;
            exits.retain(|(exit, _)| !read.contains(exit));
        }
        if exits.is_empty() {
            return Ok(None);
        }
        let usable = exits.iter().filter(|(_, usable)| *usable);
        let usable: Vec<ProxyId> = usable.map(|(exit, _)| *exit).collect();
        let Some(proxy) = pick_plain_exit(site, &usable) else {
            return Ok(Some(None));
        };
        backend.set_site_exit(site, proxy, self.now()).await?;
        // A persona that is on its last request while its proxy loses its
        // country is written down as the site's reader before it looks at
        // the exits ([`Self::still_reads`]): with this look after the
        // choice, one of the two sees the other.
        if !own_scout && !backend.read_by_persona(site, Some(proxy)).await?.is_empty() {
            backend.clear_site_exit(site, proxy).await?;
            return Ok(Some(None));
        }
        tracing::info!(site, %proxy, "a site has a plain exit of its own");
        // Drawn by its state; whether it carries traffic now is the
        // recorded exit's own answer (a suspected outage holds it, F193).
        let usable = backend
            .site_exit(site)
            .await?
            .is_some_and(|(_, usable)| usable);
        Ok(Some(usable.then_some(proxy)))
    }

    /// How a run ends that its stop signal stopped while it waited: a
    /// job's fetch, or one carried on as a job's, is given back with its
    /// request open, for whoever carries it on to take up again or end. A
    /// synchronous fetch whose caller hung up within the wall time has
    /// nobody to give it back to: it ends here, `cancelled` when nothing
    /// was asked of the site, else with what its attempts reached (F128).
    async fn stopped_run(&self, course: Course) -> Result<Ran, SchedulerError> {
        if course.waits_like_a_job() {
            return Ok(Ran::Stopped);
        }
        tracing::info!(
            request = %course.request.id,
            "the caller hung up: the fetch leaves the queue"
        );
        let (outcome, reason) = if course.attempts.is_empty() {
            (Outcome::ProviderError, Some(CANCELLED.to_owned()))
        } else {
            course.standing()
        };
        let report = self.conclude(course, outcome, reason, None).await?;
        Ok(Ran::Finished(Box::new(report)))
    }

    /// How a run ends whose last attempt was cut: a fetch for a job
    /// is stopped and one that outlasted its wall time is given
    /// back, both with the request open; any other ends with what was cut.
    async fn after_cut(&self, course: Course) -> Result<Ran, SchedulerError> {
        if course.job {
            return Ok(Ran::Stopped);
        }
        if course.waits_like_a_job() {
            return Ok(Ran::Deferred(Deferred {
                reason: Refusal::ShuttingDown,
                retry_at: None,
                alone: false,
            }));
        }
        let (outcome, reason) = course.standing();
        let report = self.conclude(course, outcome, reason, None).await?;
        Ok(Ran::Finished(Box::new(report)))
    }

    /// What stands before the attempts of a request: the response cache,
    /// which may hold its page, and where its attempts before this claim
    /// led. `Err` with how the run ended when it ends here.
    async fn before(
        &self,
        mut course: Course,
        stop: Option<&Stop>,
    ) -> Result<Result<Course, Ran>, SchedulerError> {
        // A page the cache holds is no visit: nothing is asked of anybody;
        // nor is a page an identical fetch under way is about to keep.
        if course.attempts.is_empty() {
            match self.board(&mut course, stop).await? {
                Boarded::Served(report) => return Ok(Err(Ran::Finished(report))),
                Boarded::Stopped => return Ok(Err(Box::pin(self.stopped_run(course)).await?)),
                Boarded::Go => {}
            }
        }
        // Nobody will ever read it.
        if course.attempts.is_empty() && self.kept_off(&course).await? {
            let refused = crate::scheduler::Refused {
                reason: Refusal::KnownAsPlainExit,
                retry_at: None,
            };
            return Ok(Err(Box::pin(self.refused(course, &refused)).await?));
        }
        match self.known_landing(&mut course).await? {
            Some(reason) => Ok(Err(self.ended(course, &reason).await?)),
            None => Ok(Ok(course)),
        }
    }

    /// The pause before the next attempt of a request, when another
    /// persona makes it.
    fn retry_pause(&self, course: &Course) -> RetryPause {
        RetryPause {
            pause: self.settings.retry_pause,
            seed: Seed::derive(
                "retry-pause",
                &[
                    course.request.id.as_uuid().as_bytes(),
                    &course.progress.attempts().to_le_bytes(),
                ],
            ),
        }
    }

    /// The largest body a browser attempt keeps: the request's limit, else
    /// the operator's `http.max_body_bytes`, and never more than the
    /// operator's, as at levels 0 and 1 (QA round three, extract-07); at
    /// most what the sidecar's contract takes.
    fn body_limit(&self, asked: Option<u64>) -> u64 {
        let operator = self.settings.max_body_bytes;
        asked
            .map_or(operator, |asked| asked.min(operator))
            .min(SIDECAR_MAX_BODY_BYTES)
    }

    /// The scouts of every site a request reaches, which read none of its
    /// pages: the one known when the request began, or one chosen since;
    /// those of the sites its redirects led to as well (F53). With them
    /// whoever has the address of a former plain exit of such a site, which
    /// is kept from its pages by the same rule (F74).
    fn scouts_of(&self, course: &Course) -> Vec<PersonaId> {
        std::iter::once((&course.site, course.site_scout))
            .chain(course.legs.iter().map(|leg| (&leg.site, leg.scout)))
            .chain(course.hops.iter().map(|hop| (&hop.site, hop.scout)))
            .filter_map(|(site, known)| {
                self.desk
                    .scout(site)
                    .and_then(|scouted| scouted.0)
                    .or(known)
            })
            .chain(course.former_exits.iter().map(|(_, persona)| *persona))
            .collect()
    }

    /// Whether nobody may ever make the request because a site it reaches
    /// knows the address of a persona that could as a plain exit (F74):
    /// everyone else of the engines and countries it asks for is a site's
    /// scout, set aside by the caller, or, at level 1, of a browser without
    /// an http profile. Said as what it is, not as a pool without personas.
    /// Not while one that may take it is still to be made (F659).
    async fn kept_off(&self, course: &Course) -> Result<bool, SchedulerError> {
        if course.former_exits.is_empty()
            || course.order.scout
            || course.order.pin.is_some()
            || course.order.level == Level::Plain
        {
            return Ok(false);
        }
        let work = self.work(course);
        let kept = self.scouts_of(course);
        let roster = self.backend().roster().await?;
        if roster.coming.iter().any(|one| one.fits(&work)) {
            return Ok(false);
        }
        let fitting: Vec<PersonaId> = roster
            .personas
            .iter()
            .filter(|view| {
                work.engines.contains(&view.engine)
                    && !course.order.exclude.contains(&view.id)
                    && (course.order.level != Level::Emulated || view.level_one)
                    && work.countries.as_ref().is_none_or(|countries| {
                        view.country
                            .is_some_and(|country| countries.contains(&country))
                    })
            })
            .map(|view| view.id)
            .collect();
        Ok(fitting.iter().all(|persona| kept.contains(persona))
            && course
                .former_exits
                .iter()
                .any(|(_, persona)| fitting.contains(persona)))
    }

    /// Whether a session's request names the scout of a site it reaches.
    fn pinned_to_scout(&self, course: &Course) -> bool {
        let order = &course.order;
        !order.scout
            && !self.scouts.own_scout
            && order
                .pin
                .is_some_and(|pin| self.scouts_of(course).contains(&pin))
    }

    /// The turn of a request, unless its persona is by now the scout of a
    /// site the request reaches, or was made since on the address of its
    /// former plain exit (F74): a scout may have been chosen while the
    /// request waited, when nobody knew who would read (F264). Such a turn
    /// is given back, with nothing asked of any site, and the course knows
    /// the scout.
    ///
    /// The choice of a scout and this look cannot miss each other. The
    /// scheduler writes the persona down as a reader of each of the sites
    /// before it hands out the turn, and both the choice and this look hold
    /// the choice of the site. A choice made after this look therefore
    /// finds the persona among the readers and leaves it alone; one made
    /// before it has stored its scout, which this look reads from the
    /// store.
    async fn still_reads(
        &self,
        course: &mut Course,
        mut grant: Grant,
    ) -> Result<Option<Grant>, SchedulerError> {
        if course.order.scout || self.scouts.own_scout {
            return Ok(Some(grant));
        }
        let persona = grant.dispatch().persona;
        course.site_scout = self.settled_scout(&course.site).await?;
        let mut became = course.site_scout == Some(persona);
        for leg in &mut course.legs {
            leg.scout = self.settled_scout(&leg.site).await?;
            became |= leg.scout == Some(persona);
        }
        for hop in &mut course.hops {
            hop.scout = self.settled_scout(&hop.site).await?;
            became |= hop.scout == Some(persona);
        }
        // As the scouts above: an exit chosen after this look finds the
        // persona among the site's readers.
        let sites = std::iter::once(&course.site)
            .chain(course.legs.iter().map(|leg| &leg.site))
            .chain(course.hops.iter().map(|hop| &hop.site));
        course.former_exits = self.former_exits(sites.cloned().collect()).await?;
        became |= course.former_exits.iter().any(|(_, id)| *id == persona);
        if !became {
            return Ok(Some(grant));
        }
        tracing::info!(
            request = %course.request.id,
            %persona,
            "the persona is by now one that reads nothing of the site: its scout, or one with \
             the address of its former plain exit"
        );
        let dispatch = grant.dispatch().clone();
        course.waited += kage_core::duration::unsigned(dispatch.waited);
        grant.take_back().await?;
        // Its visit is over on each site it reads nothing more of, and on
        // each where this turn was to begin it: the seat there is free for
        // whoever makes the attempt.
        let barred = |site: &str, scout: Option<PersonaId>| {
            scout == Some(persona)
                || course
                    .former_exits
                    .iter()
                    .any(|(of, id)| of == site && *id == persona)
        };
        for (leg, booked) in course.legs.iter().zip(&dispatch.legs) {
            if booked.starts_visit || barred(&leg.site, leg.scout) {
                grant.leaves(&leg.domain);
            }
        }
        grant.complete(Completion {
            courtesy: Courtesy::NotTheSite,
            blocked: dispatch.starts_visit || barred(&course.site, course.site_scout),
            proxy_failed: false,
        });
        Ok(None)
    }

    /// The next attempt of a request, as work for the scheduler. A flow's
    /// persona is one every site of the flow admits (F101): an engine and
    /// a country each site's policy allows, and the scout of none of them.
    fn work(&self, course: &Course) -> Work {
        let order = &course.order;
        // A scout may be a persona the policy keeps from reading the site.
        let allowed: &[Engine] = if order.scout {
            Engine::ALL
        } else {
            &course.policy.engines
        };
        let engines: Vec<Engine> = allowed
            .iter()
            .copied()
            .filter(|engine| order.engines.is_empty() || order.engines.contains(engine))
            .filter(|engine| {
                course
                    .legs
                    .iter()
                    .all(|leg| leg.policy.engines.contains(engine))
            })
            .collect();
        let countries = if order.scout {
            None
        } else {
            countries_of(course)
        };
        let rules = self.verdicts.breaker_rules(&course.domain);
        let legs = course
            .legs
            .iter()
            .map(|leg| {
                let rules = self.verdicts.breaker_rules(&leg.domain);
                Leg {
                    domain: leg.domain.clone(),
                    pacing: leg.pacing.profile,
                    active_hours: leg.policy.active_hours,
                    breaker_threshold: rules.threshold,
                    breaker_pause: rules.pause,
                }
            })
            .collect();
        // A synchronous fetch that outlasted its wall time is a job's: it
        // keeps no synchronous request's place before the jobs (F130).
        let carried = order.priority == Priority::Sync && course.waits_like_a_job();
        Work {
            domain: course.domain.clone(),
            priority: if carried {
                Priority::Job
            } else {
                order.priority
            },
            render: course.progress.render(),
            // A session's persona.
            pin: order.pin,
            exclude: if order.pin.is_some() {
                // A session whose persona is a scout got no turn at all
                // (`pinned_to_scout`).
                Vec::new()
            } else {
                // Those that tried already, those the caller keeps out,
                // and the site's scout, which reads none of its pages: the
                // one known when the request began, or one chosen since;
                // and the scout of every later site of a flow and of every
                // site a redirect is known to lead to.
                let scouts: Vec<PersonaId> = if order.scout || self.scouts.own_scout {
                    Vec::new()
                } else {
                    self.scouts_of(course)
                };
                let mut exclude = course.progress.used().to_vec();
                for persona in order.exclude.iter().chain(&scouts) {
                    if !exclude.contains(persona) {
                        exclude.push(*persona);
                    }
                }
                exclude
            },
            avoid: course.avoid.clone(),
            engines,
            countries,
            prefer_countries: order.prefer_countries.clone(),
            // A session's persona is not a matter of visitors.
            visitors: if order.pin.is_some() {
                None
            } else {
                order.visitors.clone()
            },
            pacing: course.pacing.profile,
            active_hours: course.policy.active_hours,
            breaker_threshold: rules.threshold,
            breaker_pause: rules.pause,
            retry_pause: course.retry,
            not_before: None,
            // A fetch carried on as a job waits as long as a job's page,
            // and is then told when to come back (F130).
            give_up_at: course.give_up_at.or_else(|| {
                let patience = order.patience.or_else(|| carried.then_some(JOB_PATIENCE))?;
                self.now().checked_add(patience).ok()
            }),
            // Refused at once is a fetch that asked nothing of the site; one
            // that tried waits for its retry as it did.
            wall_ends: course.wall_ends.filter(|_| course.attempts.is_empty()),
            plain: order.level == Level::Plain,
            scout: order.scout,
            legs,
        }
    }

    /// Books what an attempt meant to the persona and the breakers: to the
    /// request's own domain, or, when a flow ended on another site, to the
    /// site that showed it, and the domain gets the page it served (F101).
    async fn settle_sites(
        &self,
        steps: &mut Steps,
        course: &Course,
        dispatch: &Dispatch,
        persona: &Persona,
        (outcome, ruling): (Outcome, &Ruling),
        shown_by: Option<&str>,
    ) -> Result<(), SchedulerError> {
        // Every trial a flow took of a later site's breaker ends with the
        // attempt: on the site that showed what it came to, by its verdict;
        // on every other one here.
        for leg in &dispatch.legs {
            if leg.trial && shown_by != Some(leg.domain.as_str()) {
                let answered = outcome.is_success();
                steps
                    .once(self.verdicts.end_trial(&leg.domain, dispatch.at, answered))
                    .await?;
            }
        }
        let penalty = ruling.penalty.as_ref();
        let own = (dispatch.trial, &dispatch.breaker);
        let Some(other) = shown_by else {
            return self
                .settle_site(steps, persona, &course.domain, (outcome, penalty), own)
                .await;
        };
        let leg = dispatch.legs.iter().find(|leg| leg.domain == other);
        let (trial, rules) = leg.map_or_else(
            || (false, self.verdicts.breaker_rules(other)),
            |leg| (leg.trial, leg.breaker),
        );
        metrics::breaker_threshold(other, rules.threshold);
        self.settle_site(steps, persona, other, (outcome, penalty), (trial, &rules))
            .await?;
        // A flow that failed there without being turned away says nothing of
        // the site's health either: the trial goes back (F596).
        if trial && penalty.is_none() && !outcome.is_success() {
            steps
                .once(self.verdicts.end_trial(other, dispatch.at, false))
                .await?;
        }
        self.settle_site(steps, persona, &course.domain, (Outcome::Ok, None), own)
            .await
    }

    /// [`Verdicts::settle`] of one site, its two writes a step each.
    async fn settle_site(
        &self,
        steps: &mut Steps,
        persona: &Persona,
        site: &str,
        (outcome, penalty): (Outcome, Option<&AttemptVerdict>),
        (trial, rules): (bool, &BreakerRules),
    ) -> Result<(), SchedulerError> {
        let who = (persona.id, &persona.seed);
        steps
            .once(self.verdicts.settle_persona(who, site, outcome, penalty))
            .await?;
        steps
            .once(
                self.verdicts
                    .settle_breaker(site, outcome, penalty.is_some(), trial, rules),
            )
            .await
    }

    /// Makes the attempt a grant allows, settles what it means, stores it,
    /// and says what follows.
    #[allow(clippy::too_many_lines)] // One attempt from its grant to its record.
    async fn attempt(
        &self,
        course: &mut Course,
        mut grant: Grant,
    ) -> Result<Ruling, SchedulerError> {
        let dispatch = grant.dispatch().clone();
        course.waited += kage_core::duration::unsigned(dispatch.waited);
        let n = course.progress.attempts() + 1;
        let Some(persona) = self.backend().persona(dispatch.persona).await? else {
            // Retired between the plan and now: another persona's turn,
            // and no site was asked anything, so the trials go back.
            grant.take_back().await?;
            grant.complete(Completion {
                courtesy: Courtesy::NotTheSite,
                blocked: false,
                proxy_failed: false,
            });
            let verdict = AttemptVerdict::plain(Outcome::ProviderError);
            return Ok(course.progress.record(Some(dispatch.persona), verdict));
        };
        let seed = attempt_seed(&persona.seed, course.request.id, n);
        let job = self.job(course, &dispatch, &persona, n, seed);

        // Under way from here until it is written down: a server that
        // stops waits for it, and cuts it only when the wait is over.
        let _under_way = self.under_way.begin();
        // The attempt (spec §20): the persona by its id, which is no
        // secret; never its seed, its address or its fingerprint.
        let span = tracing::info_span!(
            "attempt",
            n,
            level = course.order.level.label(),
            render = course.progress.render().as_str(),
            persona = %persona.id,
            outcome = tracing::field::Empty,
            vendor = tracing::field::Empty,
        );
        let started_at = self.now();
        self.about_to_send(course, started_at).await?;
        grant.begins();
        let running = self
            .under_way
            .until_cut(self.executor.run(&job).instrument(span.clone()));
        // A flow's job that is cancelled cuts the flow (F175): the sidecar
        // sees its caller hang up, finishes the step it is at, and begins
        // no other.
        let (output, cut) = match course
            .cancel
            .clone()
            .filter(|_| course.order.flow.is_some())
        {
            Some(mut cancel) => tokio::select! {
                output = running => (output, false),
                () = stopped(&mut cancel) => {
                    tracing::info!(
                        request = %course.request.id,
                        "a flow's job was cancelled: the flow stops at the step under way"
                    );
                    (
                        AttemptOutput::failed(
                            Outcome::ProviderError,
                            CANCELLED,
                            Courtesy::NotTheSite,
                        ),
                        true,
                    )
                }
            },
            None => (running.await, false),
        };
        let finished_at = self.now();
        let outcome = output.outcome();
        span.record("outcome", outcome.as_str());
        let vendor = blocked_by(&output.classification);
        if !vendor.is_empty() {
            span.record("vendor", vendor);
        }
        metrics::breaker_threshold(&course.domain, dispatch.breaker.threshold);
        // The persona's context ran another operation for as long as the
        // attempt waited for it: nothing was asked of the site. That is a
        // wait, not a failure: it spends no retry, it is no page of the
        // persona's day on the site, and the breakers' trials go back
        // (QA round three, flows-01, lock-01).
        let unmade = unmade_by(output.reason.as_deref());
        // A context that stayed busy through the waits of `MAX_UNMADE`
        // attempts runs something that may not end soon (the sidecar puts
        // no bound on a state export, an import or a self-test), and the
        // sidecar refuses to close a busy context: its persona is held as a
        // cut flow's is, below, and this request goes on without it.
        let stuck = unmade == Some(Unmade::Busy) && course.progress.unmade() >= MAX_UNMADE;
        let left_open = course.waits_like_a_job() && met_left_open(output.reason.as_deref());
        let ruling = if left_open {
            course.left_open = course.left_open.saturating_add(1);
            course.progress.record_left_open(persona.id)
        } else if let Some(why) = unmade {
            course.progress.record_unmade(Some(persona.id), why)
        } else {
            let verdict = AttemptVerdict::of(&output.classification);
            let ended_by_kage = ended_by_kage(output.reason.as_deref());
            let tried = (!ended_by_kage).then_some(persona.id);
            course.progress.record(tried, verdict)
        };
        if output.acted {
            course.acted = Some(started_at);
        }

        // What the persona answers for, on the site that showed it: a flow
        // that ended on another site than its first met that site's wall,
        // or read that site's page (F101). The first site served what the
        // flow asked of it there.
        let shown_by = shown_by(course, &output);
        let attempt = Attempt {
            id: AttemptId::new(),
            request_id: course.request.id,
            n,
            persona_id: Some(persona.id),
            engine: Some(persona.engine),
            exit: None,
            render: dispatch.render,
            started_at,
            finished_at,
            status: output.status,
            final_url: output.final_url.clone(),
            redirects: way_to(&output, &course.order.url),
            truncated: output.body_cut(),
            outcome,
            block: output.classification.block.clone(),
            timing: attempt_timing(&output, started_at, finished_at),
            seed: Some(seed),
            reason: output.reason.clone(),
            patience_ms: output
                .behavior
                .as_ref()
                .and_then(|behavior| behavior.patience)
                .and_then(|patience| u64::try_from(patience.as_millis()).ok()),
            is_final: course.ends_by(&ruling) && !course.sent_once(&output),
        };
        // Counted before it is written down: it was made whether its record
        // is taken or not, as that of a worker whose job another claim took
        // meanwhile is not (F268).
        note(
            &attempt,
            course.order.level,
            &course.domain,
            Some(dispatch.page_of_visit),
            &output,
        );
        // A flow's is written down before anything else that may fail: what
        // is not known to have run is run again (F374).
        let saved = match course.order.flow {
            Some(_) => self.backend().save_attempt(&attempt).await,
            None => Ok(()),
        };
        // A browser that did not open, a client that was not made, or one
        // kept out by its proxy, failed and spends a retry; its sites were
        // asked nothing all the same (F422, F439, F450, F459). Another persona
        // makes the next attempt, so the visits this turn was to begin are
        // none and their seats are free; a session's persona makes it itself,
        // and keeps its seats, unless its proxy failed (F108).
        // So does one whose browser a server before left open (F523).
        let gives_way =
            ((output.unopened && unmade.is_none()) || left_open) && course.order.pin.is_none();
        if gives_way {
            for leg in dispatch.legs.iter().filter(|leg| leg.starts_visit) {
                grant.leaves(&leg.domain);
            }
        }
        // What another site answered says nothing of the domain's health,
        // and the persona's visit of the domain was not turned away: it
        // says what it says of the site that showed it (F162).
        let completion = Completion {
            courtesy: output.courtesy,
            // Its visit is over when it was turned away for good, and never
            // began when its browser did not open.
            blocked: ruling.penalty.is_some() || (gives_way && dispatch.starts_visit),
            // Or when its proxy failed: the site had no say (F108).
            proxy_failed: at_the_proxy(output.reason.as_deref()),
        };
        // A write that did not reach the database is tried again beside what
        // follows, not before it: each try may wait long for a locked table,
        // and the persona is not kept that long (F398).
        let over = course.end_after(&ruling).is_some();
        let again = over && matches!(&saved, Err(error) if error.is_store_away());
        let write = async {
            match saved {
                Err(error) if again => self.save_run(&attempt, error).await,
                saved => saved,
            }
        };
        // Whatever paces the persona's next visits is booked while the grant
        // keeps it from them. A database that is away for the one is away for
        // the other: this is tried again for [`BOOKED_FOR`], and once more
        // after that. What fails then (a wall's cooldown) is not made up for:
        // the persona's next visit goes by what was stored before.
        let hand_back = async {
            let mut steps = Steps::default();
            let began = tokio::time::Instant::now();
            // Any other page is asked for again when this fails. A flow that
            // was cut turned nobody away, and its context, or the server that
            // stops, waits until this is over.
            let stopped = output.reason.as_deref() == Some(INTERRUPTED);
            let bound = match course.order.flow {
                Some(_) if !cut && !stopped && !stuck => BOOKED_FOR,
                _ => Duration::ZERO,
            };
            let end = (&output, unmade, &ruling);
            let (settled, led) = loop {
                let last = began.elapsed() >= bound;
                steps.begin();
                let settled = self
                    .settle_attempt(
                        &mut steps,
                        course,
                        &mut grant,
                        &persona,
                        end,
                        shown_by.as_deref(),
                    )
                    .await;
                let led = match (&settled, &course.order.flow) {
                    (Ok(_), Some(_)) => {
                        self.read_in_a_flow(&mut steps, course, &attempt, &output)
                            .await
                    }
                    _ => Ok(()),
                };
                match settled.as_ref().err().or(led.as_ref().err()) {
                    Some(error) if !last && error.is_store_away() => {
                        tracing::warn!(request = %attempt.request_id, %error, "what a flow's attempt says of its persona could not be stored; it is tried again");
                        tokio::time::sleep(RUN_SAVE_PAUSE).await;
                    }
                    _ => break (settled, led),
                }
            };
            if settled.is_err() {
                // What it was counted as and is not taken back yet goes back
                // with it.
                drop(grant);
            } else if cut || stuck {
                // The sidecar still finishes the cut step on the persona's
                // context (spec §16.6): the grant, which keeps the persona from
                // any other work, goes back once that context runs nothing, at
                // most when the flow's own time is up; the job does not wait
                // for it (QA round three, flows-01). A context that stayed busy
                // is waited for the same way, so that the persona's next
                // requests do not each spend their waits on it (#78's review).
                let executor = Arc::clone(&self.executor);
                let settling = job.clone();
                tokio::spawn(async move {
                    executor.settle(&settling).await;
                    grant.complete_on(completion, shown_by.as_deref());
                });
            } else {
                grant.complete_on(completion, shown_by.as_deref());
            }
            (settled, led)
        };
        let (stored, (settled, led)) = tokio::join!(write, hand_back);
        stored?;
        // What a flow came to that nobody makes again is stored now, and a
        // request that ended here would lose its pages (F435). Any other
        // attempt is followed by one that goes by what could not be booked.
        let unbooked = settled.as_ref().err().or(led.as_ref().err());
        if let Some(error) = unbooked
            && course.order.flow.is_some()
            && over
        {
            tracing::error!(request = %attempt.request_id, persona = %persona.id, %error, "what a flow's attempt says of its persona is lost: it could not be stored");
        } else {
            course.avoid.extend(settled?);
            led?;
        }
        if course.order.flow.is_none() {
            self.backend().save_attempt(&attempt).await?;
        }
        course.attempts.push(attempt);
        course.last = Some(output);
        course.last_persona = Some(persona);
        Ok(ruling)
    }

    /// Books what an attempt that is over meant, before its grant goes back:
    /// to the persona and the breakers, or, where it asked nothing of any
    /// site, that it was not made. What `steps` says was booked before is left
    /// as it is. Returns the network a persona was turned away from, for the
    /// request's next attempt.
    async fn settle_attempt(
        &self,
        steps: &mut Steps,
        course: &Course,
        grant: &mut Grant,
        persona: &Persona,
        (output, unmade, ruling): (&AttemptOutput, Option<Unmade>, &Ruling),
        shown_by: Option<&str>,
    ) -> Result<Option<Network>, SchedulerError> {
        let unopened = output.unopened && unmade.is_none();
        // An attempt stopped at a redirect asked the site all the same.
        if unopened || (unmade.is_some() && !output.asked_before_it_stopped()) {
            // Counted as a page when it was dispatched: taken back.
            steps.once(grant.take_back()).await?;
            // That it failed counts when the next visitor is chosen: one
            // whose browser never starts is not the site's favourite (F422).
            if unopened {
                let who = (persona.id, &persona.seed);
                let (site, outcome) = (&course.domain, output.outcome());
                steps
                    .once(self.verdicts.settle_persona(who, site, outcome, None))
                    .await?;
            }
        } else {
            let dispatch = grant.dispatch();
            let end = (output.outcome(), ruling);
            self.settle_sites(steps, course, dispatch, persona, end, shown_by)
                .await?;
            // Nor is it the trial of the site's half-open breaker, whose
            // answer told nothing of the site's health: the trial goes back,
            // and whatever asks the site next is it (F53).
            if unmade.is_some() && output.asked_before_it_stopped() && dispatch.trial {
                steps
                    .once(self.verdicts.end_trial(&course.domain, dispatch.at, false))
                    .await?;
            }
        }
        if ruling.penalty.is_none() {
            return Ok(None);
        }
        let views = self.backend().personas().await?;
        let view = views.into_iter().find(|view| view.id == persona.id);
        Ok(view.map(|view| view.network))
    }

    /// Tries the write of a flow's attempt again after which none follows and
    /// whose first write failed with `error`, as the database could not be
    /// reached: a flow that is not known to have run is run again, or ends
    /// without what stopped it where it acted (F374, F388). Any other attempt
    /// is made again anyway. The
    /// persona does not wait for this: each try may wait as long for a locked
    /// table as the first (F398).
    async fn save_run(
        &self,
        attempt: &Attempt,
        mut error: SchedulerError,
    ) -> Result<(), SchedulerError> {
        for _ in 0..RUN_SAVES {
            tracing::warn!(request = %attempt.request_id, %error, "a flow's attempt could not be stored; it is tried again");
            tokio::time::sleep(RUN_SAVE_PAUSE).await;
            error = match self.backend().save_attempt(attempt).await {
                // The write whose answer was lost had arrived.
                Err(SchedulerError::Store(error)) if error.is_attempt_written() => return Ok(()),
                Err(error) if error.is_store_away() => error,
                saved => return saved,
            };
        }
        Err(error)
    }

    /// Writes down that an attempt of a `POST` begins at `at`, before any of it
    /// is sent (F628). Where that cannot be written, or another worker has sent
    /// it meanwhile, it is not sent.
    async fn about_to_send(
        &self,
        course: &mut Course,
        at: Timestamp,
    ) -> Result<(), SchedulerError> {
        if course.order.method != http::Method::POST {
            return Ok(());
        }
        let request = course.request.id;
        self.backend().mark_sent(request, course.sent, at).await?;
        course.sent = Some(at);
        Ok(())
    }

    /// Makes a plain client's attempt (level 0), stores it, and says what
    /// follows. Nobody answers for it: no persona cools and the site's
    /// breaker counts nothing; only what it says about the site's health
    /// (server errors) goes back to the scheduler.
    async fn attempt_plain(
        &self,
        course: &mut Course,
        grant: PlainGrant,
        route: PlainRoute,
    ) -> Result<Ruling, SchedulerError> {
        course.waited += kage_core::duration::unsigned(grant.dispatch().waited);
        let n = course.progress.attempts() + 1;
        let job = PlainJob {
            request: course.request.id,
            n,
            route,
            // A redirect hop to another site leaves from that site's own
            // exit (F166).
            sites: Some(Arc::new(PipelineExits(self.clone()))),
            url: course.order.url.clone(),
            method: course.order.method.clone(),
            headers: course.order.headers.clone(),
            body: course.order.body.clone(),
            domain: course.domain.clone(),
            timeout: course
                .order
                .timeout
                .unwrap_or(self.settings.http_timeout)
                .min(MAX_ATTEMPT_TIMEOUT),
            max_body_bytes: course.order.max_body_bytes,
            hop_rules: Some(self.hop_rules(course, None)),
        };
        let _under_way = self.under_way.begin();
        let span = tracing::info_span!(
            "attempt",
            n,
            level = Level::Plain.label(),
            render = Render::Http.as_str(),
            exit = route.exit().as_str(),
            outcome = tracing::field::Empty,
            vendor = tracing::field::Empty,
        );
        let started_at = self.now();
        self.about_to_send(course, started_at).await?;
        let output = self
            .under_way
            .until_cut(self.executor.plain(&job).instrument(span.clone()))
            .await;
        let finished_at = self.now();
        let outcome = output.outcome();
        span.record("outcome", outcome.as_str());
        let vendor = blocked_by(&output.classification);
        if !vendor.is_empty() {
            span.record("vendor", vendor);
        }
        let ruling = match unmade_by(output.reason.as_deref()) {
            Some(why) => course.progress.record_unmade(None, why),
            None => course
                .progress
                .record(None, AttemptVerdict::of(&output.classification)),
        };
        grant.complete(output.courtesy);
        let attempt = Attempt {
            id: AttemptId::new(),
            request_id: course.request.id,
            n,
            persona_id: None,
            engine: None,
            exit: Some(route.exit()),
            render: Render::Http,
            started_at,
            finished_at,
            status: output.status,
            final_url: output.final_url.clone(),
            redirects: way_to(&output, &course.order.url),
            truncated: output.body_cut(),
            outcome,
            block: output.classification.block.clone(),
            timing: attempt_timing(&output, started_at, finished_at),
            seed: None,
            reason: output.reason.clone(),
            patience_ms: None,
            is_final: course.ends_by(&ruling) && !course.sent_once(&output),
        };
        // Counted whether its record is taken or not (F268).
        note(&attempt, Level::Plain, &course.domain, None, &output);
        self.backend().save_attempt(&attempt).await?;
        course.attempts.push(attempt);
        course.last = Some(output);
        course.last_persona = None;
        Ok(ruling)
    }

    /// The attempt a grant allows, as the executor is asked for it.
    fn job(
        &self,
        course: &Course,
        dispatch: &Dispatch,
        persona: &Persona,
        n: u32,
        seed: Seed,
    ) -> AttemptJob {
        let timeout = course
            .order
            .timeout
            .unwrap_or(match dispatch.render {
                Render::Http => self.settings.http_timeout,
                Render::Browser => self.settings.browser_timeout,
            })
            .min(MAX_ATTEMPT_TIMEOUT);
        AttemptJob {
            request: course.request.id,
            n,
            persona: persona.clone(),
            level: course.order.level,
            render: dispatch.render,
            url: course.order.url.clone(),
            method: course.order.method.clone(),
            kind: course.order.kind,
            behavior: course.order.behavior,
            headers: course.order.headers.clone(),
            body: course.order.body.clone(),
            domain: course.domain.clone(),
            seed,
            timeout,
            policy: course.policy.clone(),
            starts_visit: dispatch.starts_visit,
            keeps_visiting: !dispatch.ends_visit,
            capture: course.order.capture.clone(),
            wait: course.order.wait.clone(),
            max_body_bytes: Some(self.body_limit(course.order.max_body_bytes)),
            judged_bytes: Some(self.body_limit(None)),
            hop_rules: Some(self.hop_rules(course, Some(persona.id))),
            flow: course.order.flow.clone(),
            lease: course.order.lease,
            arrival: arrival_of(course, dispatch.render),
            tab: course.order.tab.clone(),
            // What is in force now: a reload reaches the next attempt (F89).
            consent: self.verdicts.consent(),
        }
    }

    /// The headers of the last response as a result shows them: the
    /// values of the cookies a site set left out unless the configuration
    /// exposes them.
    fn shown_headers(&self, last: Option<&AttemptOutput>) -> Vec<Header> {
        last.map_or_else(Vec::new, |last| {
            if self.settings.expose_set_cookie {
                last.headers.clone()
            } else {
                redact_set_cookie(&last.headers)
            }
        })
    }

    /// Keeps what a request asked to keep of its last attempt.
    async fn keep(&self, request: RequestId, keep: Keep, last: Option<&AttemptOutput>) -> Archived {
        match (&self.archive, last) {
            (Some(archive), Some(last)) => archive.keep(request, keep, last, self.now()).await,
            _ => Archived::default(),
        }
    }

    /// Stores the result and reports.
    async fn conclude(
        &self,
        course: Course,
        outcome: Outcome,
        reason: Option<String>,
        retry_at: Option<Timestamp>,
    ) -> Result<FetchReport, SchedulerError> {
        let last = course.last;
        let persona = course.last_persona.as_ref().map(|persona| PersonaSummary {
            id: persona.id,
            engine: persona.engine,
            claimed_os: persona.claimed_os,
            country: persona.country,
        });
        // The last attempt as the record has it, when this process made
        // none: the request was taken up again and went no further.
        let recorded = course.attempts.last().filter(|_| last.is_none());
        // A page read whose body went with the process is no status of what
        // the request came to (review of #113).
        let shown =
            recorded.filter(|attempt| outcome.is_success() || !attempt.outcome.is_success());
        let block = last
            .as_ref()
            .and_then(|last| last.classification.block.clone())
            .or_else(|| recorded.and_then(|attempt| attempt.block.clone()))
            .filter(|_| outcome.is_block());
        let headers = self.shown_headers(last.as_ref());
        let archived = self
            .keep(course.request.id, course.order.keep, last.as_ref())
            .await;
        let mut reading = self.read(&course.order, outcome, last.as_ref()).await;
        // What the answer says of the visit besides the page is stored
        // with the result, so that the result read later says the same.
        let pacing = PacingReport {
            applied: course.pacing.applied,
            request_ignored: course.pacing.request_ignored,
            waited: course.waited,
        };
        let asked = course.order.capture.console;
        let mut kept = Visit {
            retry_at,
            ..visit::of(visit::pacing(&pacing), outcome, last.as_ref(), asked)
        };
        kept.missing.extend(archived.missing);
        kept.missing.extend(reading.missing.take());
        let record = FetchRecord {
            id: ResultId::new(),
            request_id: course.request.id,
            outcome,
            status: last
                .as_ref()
                .and_then(|last| last.status)
                .or_else(|| shown.and_then(|attempt| attempt.status)),
            headers: headers.clone(),
            final_url: last
                .as_ref()
                .and_then(|last| last.final_url.clone())
                .or_else(|| recorded.and_then(|attempt| attempt.final_url.clone())),
            redirects: last
                .as_ref()
                .map_or_else(Vec::new, |last| last.redirects.clone()),
            truncated: last.as_ref().is_some_and(AttemptOutput::body_cut),
            extract: reading.extract.clone(),
            reading: reading.stored_crawl(),
            xhr: archived.xhr.clone(),
            artifacts: archived.artifacts.clone(),
            persona: persona.clone(),
            block: block.clone(),
            cached: false,
            cached_at: None,
            reason: reason.clone(),
            visit: kept.clone(),
            created_at: self.now(),
        };
        match course.fence {
            Some(lease) => self.backend().finish_under(&record, lease).await?,
            None => self.backend().finish(&record).await?,
        }
        // A page read in part is no page to serve again (F122, F147).
        self.fill_cache(&course.order, &record, reading.thin || reading.cut)
            .await;
        let vendor = last
            .as_ref()
            .map_or("", |last| blocked_by(&last.classification));
        metrics::request(&course.domain, course.order.level, outcome, vendor);
        Ok(FetchReport {
            request: course.request.id,
            result: record.id,
            outcome,
            reason,
            retry_at,
            attempts: course.attempts,
            last,
            headers,
            artifacts: archived.artifacts,
            xhr: archived.xhr,
            finished_at: record.created_at,
            persona,
            block,
            pacing,
            extract: reading.extract,
            page: reading.page,
            reading: reading.crawl,
            cached: None,
            visit: kept,
        })
    }
}

/// Where each site's plain traffic leaves from, as the pipeline knows it:
/// the exits of a plain client's redirect hops to another site (F166).
#[derive(Debug)]
struct PipelineExits(Pipeline);

#[async_trait::async_trait]
impl SiteExits for PipelineExits {
    async fn route_of(&self, site: &str, url: &Url) -> Result<Option<PlainRoute>, String> {
        self.0
            .plain_route_of(site, url)
            .await
            .map_err(|error| error.to_string())
    }
}

/// One of the pool's plain exits for a site: a draw seeded by the site's
/// name, so that the sites spread over the exits and a site gets the same
/// exit for the same set, whichever process asks first.
fn pick_plain_exit(site: &str, exits: &[ProxyId]) -> Option<ProxyId> {
    let mut sorted = exits.to_vec();
    sorted.sort_unstable();
    let last = u64::try_from(sorted.len().checked_sub(1)?).ok()?;
    let index = Seed::derive("plain-exit", &[site.as_bytes()])
        .rng()
        .int_inclusive(0, last);
    sorted.get(usize::try_from(index).ok()?).copied()
}

#[cfg(test)]
mod tests {
    use kage_core::schedule::retry::Unmade;

    use super::{
        CONTEXT_BUSY, CONTEXT_CONFLICT, CONTEXT_LIMIT, REDIRECT_SCOUT, STORE_UNAVAILABLE,
        unmade_before, unmade_by,
    };

    /// An attempt never made says why, and counts against nothing: a busy
    /// context, one open with other parameters, a cookie jar the database
    /// could not give (review of #98). Every other reason is an attempt.
    #[test]
    fn an_attempt_never_made_says_why() {
        assert_eq!(unmade_by(Some(CONTEXT_BUSY)), Some(Unmade::Busy));
        assert_eq!(unmade_by(Some(CONTEXT_CONFLICT)), Some(Unmade::Conflict));
        assert_eq!(unmade_by(Some(STORE_UNAVAILABLE)), Some(Unmade::Store));
        assert_eq!(unmade_by(Some(REDIRECT_SCOUT)), Some(Unmade::Scout));
        assert_eq!(unmade_by(Some("http_client")), None);
        assert_eq!(unmade_by(None), None);
        // A full sidecar is a failure, but no reason not to ask again later.
        assert_eq!(unmade_by(Some(CONTEXT_LIMIT)), None);
        for left_open in [CONTEXT_CONFLICT, CONTEXT_LIMIT] {
            assert_eq!(unmade_before(Some(left_open)), Some(Unmade::Conflict));
        }
        assert_eq!(unmade_before(Some(CONTEXT_BUSY)), Some(Unmade::Busy));
    }
}
