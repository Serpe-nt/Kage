//! The job worker (spec §16.6): what claims jobs and works them.
//!
//! One loop claims jobs nobody works (`SELECT ... FOR UPDATE SKIP LOCKED`
//! under a lease) and gives each to a runner of its own. A runner renews
//! its lease while it works and reads, with every renewal, whether a
//! cancel was asked for. A job whose worker stopped is claimed again when
//! its lease ran out, by this server after a restart or by another one,
//! and goes on where its items stand.
//!
//! # A batch
//!
//! The items of a batch are worked site by site. Per site at most as many
//! are in the scheduler as the batch has visitors there (one, unless its
//! caller asked for more), in the order given, and each names the personas
//! that read the site for the batch so far: the scheduler then keeps the
//! batch with them through their gaps, their breaks and their nights. An
//! item that cannot be attempted now is not failed: it goes back into the
//! queue with the time to come back, its site is left alone until then,
//! and a job whose every remaining item waits is given back as `paused`
//! until the earliest of those times, so that it holds no place among the
//! running jobs meanwhile.
//!
//! # A flow
//!
//! A flow is one unit: one browser attempt that runs its steps. Its items
//! are the steps and one last item for the page it ended on; they are
//! written when the flow is over, each capture stored as a result of its
//! own.
//!
//! # A crawl
//!
//! A crawl has no items when it begins: its runner keeps the crawl's
//! frontier and adds an item for every page it asks a site for, one page
//! per visitor at a time, each through the scheduler like an item of a
//! batch. Which page comes next and how it is reached is the frontier's
//! (`kage-crawl`); the loop is in [`crawl`].
//!
//! # A cancel, a stop, a deadline
//!
//! A cancel ends what waits at once, takes an item that waits for its
//! persona out of the scheduler's queue, and lets an attempt that is under
//! way finish: a page is never cut in the middle. A server that stops does
//! the same and gives its jobs back; nothing is lost, an item that was
//! being fetched is taken up again under its request. A job that waited as
//! long as it may (`jobs.max_age`) ends with what it has; the items left
//! fail with what they were waiting for. Its deadline wakes it, whatever
//! else it waits for ([`Runner::or_deadline`]), and one that nobody works
//! then is claimed to be ended, as a cancelled one is, past
//! `jobs.max_running` (F321).

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError, Weak};
use std::time::Duration;

use jiff::Timestamp;
use kage_core::domain::{
    ApiKey, FetchRecord, Job, JobItem, JobItemState, JobKind, JobOrigin, JobState, Level,
    SessionId, WebhookEvent,
};
use kage_core::ids::{ApiKeyId, JobId, JobItemId, PersonaId, RequestId};
use kage_core::outcome::Outcome;
use kage_core::persona::place;
use kage_core::schedule::planner::{Refusal, Visitors};
use kage_core::schedule::queue::Priority;
use kage_crawl::scope::DenyRules;
use kage_persona::sessions::Pinned;
use kage_proxy::CredentialCipher;
use kage_scheduler::{
    Arrival, CANCELLED, Capture, Deferred, FetchOrder, FetchReport, INTERRUPTED, JobFetch, Running,
    SESSION_ENDED, SchedulerError, Stop, at_the_proxy, caught,
};
use kage_store::StoreError;
use kage_store::repo::{Lease, Tally};
use serde_json::{Value, json};
use tokio::sync::{Notify, OwnedMutexGuard, OwnedSemaphorePermit, Semaphore, watch};
use tokio::task::JoinSet;
use tracing::Instrument;
use uuid::Uuid;

use super::request::{
    Checks, FlowJob, JobRequest, StepKeep, flow_as_stored, plan_flow, stored_progress,
    stored_request,
};
use super::webhook::{self, WebhookSender};
use crate::advisory::site_of;
use crate::error::{ApiError, ErrorCode};
use crate::fetch::request::{FetchRequest, Planned, lost_credential, plan};
use crate::fetch::terms::{CacheUse, settle};
use crate::fetch::{conflict_of, gotos_of, scout_conflict};
use crate::state::{ApiState, EngineParts};

mod crawl;

/// How long a page waits in the scheduler for its persona before the job
/// would rather be told when to come back: the pipeline's, which a fetch
/// carried on as a job waits as long as (F130).
const PATIENCE: Duration = kage_scheduler::JOB_PATIENCE;

/// A wait shorter than this is waited out with the job in hand; for a
/// longer one the job is given back as `paused`.
const HOLD: Duration = Duration::from_secs(30);

/// How long a page of a job that lost a worker waits in the scheduler while
/// another such job waits for it: none is to wait for one that waits itself
/// (F449).
const SHORT_PATIENCE: Duration = Duration::from_secs(30);

/// How long the worker looks whether such a job waits, before those it just
/// took up begin.
const LOOK: Duration = Duration::from_secs(2);

/// How often a runner that could not start an item because every place in
/// the scheduler is taken looks again.
const STARVED: Duration = Duration::from_millis(250);

/// How long the worker waits, once no page is being read any more, for
/// its runners and the fetches it carries on to write back what they came
/// to and give their jobs back when the server stops.
const WRITE_BACK: Duration = Duration::from_secs(20);

/// How long a job waits that was given back because something failed inside.
const FAILED_INSIDE: Duration = Duration::from_secs(30);

/// How long a write of a job is tried again after, the first time that the
/// database could not be reached for it, and the longest it comes to: each
/// pause is twice the last ([`pause_after`]).
const AGAIN: (Duration, Duration) = (Duration::from_millis(250), Duration::from_secs(5));

/// How many jobs that are over (cancelled, or past their deadline) and that
/// nobody works one turn of the worker takes up to end, past
/// `jobs.max_running`.
const OVER_AT_ONCE: u32 = 16;

/// What a runner is told from outside. A later variant outranks an
/// earlier one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Signal {
    /// Go on.
    Run,
    /// Another job that lost a worker waits for this one: it is given back
    /// once its pages under way are finished (F449).
    Yield,
    /// A cancel was asked for, or the job's key was disabled.
    Cancel,
    /// The server is stopping.
    Shutdown,
    /// The lease is another worker's: the job is not this runner's any
    /// more.
    Lost,
}

/// What the job endpoints, the worker and the webhook sender share.
pub(crate) struct JobsHub {
    /// This server's name among workers, for its logs. A job is held
    /// under the token of its claim, new for every claim (F249), not
    /// under this.
    pub(crate) worker: Uuid,
    /// Seals and opens webhook secrets.
    pub(crate) cipher: CredentialCipher,
    /// Signs idempotent requests' fingerprints.
    pub(crate) idempotency_key: [u8; 32],
    work: Notify,
    in_flight: Arc<Semaphore>,
    /// Whether a job that lost a worker waits for another one (F449).
    kept_waiting: watch::Sender<bool>,
    nudges: Mutex<HashMap<JobId, Arc<Notify>>>,
    sender: Mutex<Option<Arc<WebhookSender>>>,
    /// The fetches that are carried on as jobs by this server and have
    /// not been written back yet (follow-up F39): a server that stops
    /// waits for them as it waits for its runners.
    carried: std::sync::atomic::AtomicUsize,
    carried_changed: Notify,
    /// Per key with a job being accepted: the lock of [`Self::accepting`],
    /// kept by those who hold it or wait for it.
    accepting: Mutex<HashMap<ApiKeyId, Weak<tokio::sync::Mutex<()>>>>,
}

/// One fetch that is carried on, counted until it is written back.
struct Carried(ApiState);

impl Drop for Carried {
    fn drop(&mut self) {
        let hub = self.0.jobs();
        hub.carried
            .fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
        hub.carried_changed.notify_waiters();
    }
}

impl std::fmt::Debug for JobsHub {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("JobsHub")
            .field("worker", &self.worker)
            .finish_non_exhaustive()
    }
}

impl JobsHub {
    pub(crate) fn new(cipher: CredentialCipher, master_key: &[u8; 32], in_flight: u32) -> Self {
        use hmac::{Hmac, KeyInit, Mac};
        let mut idempotency_key = [0_u8; 32];
        // A key of its own, so that the master key itself signs nothing.
        if let Ok(mut mac) = Hmac::<sha2::Sha256>::new_from_slice(master_key) {
            mac.update(b"kage-idempotency-key-v1");
            idempotency_key.copy_from_slice(&mac.finalize().into_bytes());
        }
        Self {
            worker: Uuid::now_v7(),
            cipher,
            idempotency_key,
            work: Notify::new(),
            kept_waiting: watch::Sender::new(false),
            in_flight: Arc::new(Semaphore::new(
                usize::try_from(in_flight.max(1)).unwrap_or(1),
            )),
            nudges: Mutex::new(HashMap::new()),
            sender: Mutex::new(None),
            carried: std::sync::atomic::AtomicUsize::new(0),
            carried_changed: Notify::new(),
            accepting: Mutex::new(HashMap::new()),
        }
    }

    /// Waits until no other job of `key` is being accepted. Held from the
    /// check of the key's open jobs to the job's insert (L2), so that jobs
    /// asked for at once cannot pass the key's limits together. A lock per
    /// key: one key's insert holds up no other key (F230).
    pub(crate) async fn accepting(&self, key: ApiKeyId) -> OwnedMutexGuard<()> {
        let lock = {
            let mut locks = self
                .accepting
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            // A lock that nobody holds and nobody waits for is gone.
            locks.retain(|_, lock| lock.strong_count() > 0);
            let known = locks.get(&key).and_then(Weak::upgrade);
            known.unwrap_or_else(|| {
                let lock = Arc::new(tokio::sync::Mutex::new(()));
                locks.insert(key, Arc::downgrade(&lock));
                lock
            })
        };
        lock.lock_owned().await
    }

    /// Resolves when no fetch is carried on by this server any more.
    async fn carried_back(&self) {
        loop {
            let changed = self.carried_changed.notified();
            tokio::pin!(changed);
            // Registered before the count is read: a fetch that is written
            // back between the two is not missed.
            changed.as_mut().enable();
            if self.carried.load(std::sync::atomic::Ordering::SeqCst) == 0 {
                return;
            }
            changed.await;
        }
    }

    /// Tells the worker that there is something to look at: a new job, or
    /// a cancel.
    pub(crate) fn wake(&self) {
        self.work.notify_one();
    }

    /// Tells the runner of a job, when this server has one, to read the
    /// job's row now: a cancel is then seen at once.
    pub(crate) fn nudge(&self, job: JobId) {
        let nudge = self
            .nudges
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&job)
            .cloned();
        if let Some(nudge) = nudge {
            nudge.notify_one();
        }
        self.wake();
    }

    /// The jobs this server works. No claim of its own takes one of them,
    /// whatever its lease says (F407).
    fn worked(&self) -> Vec<JobId> {
        let nudges = self.nudges.lock().unwrap_or_else(PoisonError::into_inner);
        nudges.keys().copied().collect()
    }

    /// Whether a job that lost a worker waits for another one from now on.
    fn keeps_waiting(&self, waits: bool) {
        self.kept_waiting
            .send_if_modified(|before| std::mem::replace(before, waits) != waits);
    }

    /// The nudge of the runner of `job` that begins now: its own, in
    /// place of one an earlier claim of the job on this server left.
    fn watch(&self, job: JobId) -> Arc<Notify> {
        let nudge = Arc::new(Notify::new());
        self.nudges
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(job, Arc::clone(&nudge));
        nudge
    }

    /// Forgets a runner's nudge, unless another claim of the job has one
    /// in its place by now: a runner that lost its job takes nothing from
    /// the one that holds it (review of #113).
    fn unwatch(&self, job: JobId, nudge: &Arc<Notify>) {
        let mut nudges = self.nudges.lock().unwrap_or_else(PoisonError::into_inner);
        if nudges.get(&job).is_some_and(|own| Arc::ptr_eq(own, nudge)) {
            nudges.remove(&job);
        }
    }

    /// The sender whose events the worker queues, once the server runs
    /// one.
    pub(crate) fn set_sender(&self, sender: Arc<WebhookSender>) {
        *self.sender.lock().unwrap_or_else(PoisonError::into_inner) = Some(sender);
    }

    /// Tells the webhook sender that an event was queued.
    pub(crate) fn wake_sender(&self) {
        let sender = self
            .sender
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        if let Some(sender) = sender {
            sender.wake();
        }
    }
}

/// A job this server works, until its runner is done with it.
struct Worked {
    state: ApiState,
    job: JobId,
    nudge: Arc<Notify>,
}

impl Worked {
    fn new(state: &ApiState, job: JobId) -> Self {
        Self {
            state: state.clone(),
            job,
            nudge: state.jobs().watch(job),
        }
    }
}

impl Drop for Worked {
    fn drop(&mut self) {
        self.state.jobs().unwatch(self.job, &self.nudge);
    }
}

/// Why a job could not be worked just now.
#[derive(Debug, thiserror::Error)]
enum WorkError {
    #[error(transparent)]
    Store(#[from] StoreError),
    #[error(transparent)]
    Scheduler(#[from] SchedulerError),
    #[error("a task of the job did not come back (panicked: {})", .0.is_panic())]
    Task(#[from] tokio::task::JoinError),
}

impl WorkError {
    /// Whether a write of the job was refused because its lease is not
    /// this runner's any more (F249), by the store or through the
    /// pipeline (a flow's request ended under the lease; review of #113).
    fn is_lease_lost(&self) -> bool {
        match self {
            Self::Store(error) => error.is_lease_lost(),
            Self::Scheduler(error) => error.is_lease_lost(),
            Self::Task(_) => false,
        }
    }

    /// Whether the same write may succeed in a moment: the database could not
    /// be reached, and the store is not closed for good.
    fn is_store_away(&self) -> bool {
        match self {
            Self::Store(error) => error.is_away(),
            Self::Scheduler(error) => error.is_store_away(),
            Self::Task(_) => false,
        }
    }
}

/// What the next claim of a job does with a request this one leaves open.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Next {
    /// It ends it, before it asks any site: the job is cancelled or past its
    /// deadline, its key is disabled, its crawl cannot be begun, the page is
    /// one the crawl has recorded as failed, or the request is a sitemap's
    /// that was cut or that nobody asks for.
    Ends,
    /// It may ask the request's site again.
    Asks,
}

impl Next {
    /// For a page that failed while its job ends: a job that is over asks no
    /// site any more (F662).
    const fn after(ending: Ending) -> Self {
        match ending {
            Ending::Cancelled | Ending::Expired => Self::Ends,
            Ending::Shutdown | Ending::Lost => Self::Asks,
        }
    }
}

/// How one unit of a job ended.
#[derive(Debug)]
enum ItemEnd {
    /// It was fetched now.
    Finished(Box<FetchReport>),
    /// Its result was stored already: the job changed hands between the
    /// result and the item. `reading` is what a crawl took from the page,
    /// when the result keeps it (follow-up F49).
    Stored {
        outcome: Outcome,
        status: Option<u16>,
        reason: Option<String>,
        reading: Option<Value>,
    },
    /// It cannot be attempted now.
    Deferred {
        reason: String,
        until: Option<Timestamp>,
        /// It may wait by itself: the site's other pages are not held for
        /// it ([`kage_scheduler::pipeline::Deferred::alone`], F240).
        alone: bool,
    },
    /// The stop signal took it out of the scheduler's queue.
    Stopped,
    /// It cannot be run at all.
    Failed {
        error: String,
        outcome: Option<Outcome>,
    },
}

/// Why every open item of a job ends whose key was disabled.
const KEY_DISABLED: &str = "key_disabled";

/// Why the items of a job fail that lost [`Job::MAX_LOST_LEASES`] workers in a
/// row (F434).
const WORKER_LOST: &str = "worker_lost";

/// What an item nobody will attempt any more comes to when its request has a
/// result already: what that says, though the item could not be written with it
/// (F393). `None` for a result that says the request was ended with its job, or
/// for `said` as the item is now
/// ([`kage_scheduler::pipeline::Pipeline::abandon`]): the item says that itself.
fn came_to(result: FetchRecord, said: &str) -> Option<ItemEnd> {
    if result.outcome == Outcome::ProviderError
        && result
            .reason
            .as_deref()
            .is_some_and(|reason| reason == said || is_its_jobs(reason))
    {
        return None;
    }
    Some(ItemEnd::Stored {
        outcome: result.outcome,
        status: result.status,
        reason: result.reason,
        reading: result.reading,
    })
}

/// Whether the reason of a `provider_error` says that a request was ended with
/// its job.
fn is_its_jobs(reason: &str) -> bool {
    [CANCELLED, KEY_DISABLED, WORKER_LOST].contains(&reason) || reason.starts_with("expired: ")
}

/// What became of the request of a flow that is not run any more.
enum FlowRequest {
    /// It was never written.
    Unwritten,
    /// Kage ended it, whatever its runs came to, or could not end it.
    Over(RequestId),
    /// The flow ran, or its page was refused, and its result was stored.
    Ran(RequestId, Outcome, Option<String>),
}

/// An item that came back from the scheduler.
struct Ended {
    item: JobItem,
    site: String,
    end: ItemEnd,
    /// The number of its request's last attempt when it was sent, 0 for
    /// none: the attempts after it are this send's.
    since: u32,
}

/// Why a job stops being worked before its items are done.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Ending {
    Cancelled,
    Expired,
    Shutdown,
    Lost,
}

/// How long an item that was refused without a time waits.
fn default_wait(reason: &str) -> Duration {
    match reason {
        "bandwidth_exhausted" => Duration::from_mins(10),
        _ => Duration::from_mins(1),
    }
}

/// Why an item waits whose request another worker of its job had under
/// way at the same time ([`Work::taken_up_elsewhere`]).
const UNDER_WAY: &str = "request_under_way";

/// How many times one claim lets an item wait for its request under way
/// elsewhere (a minute each): a worker that lost the job ends its attempt
/// well within it (review of #113).
const UNDER_WAY_WAITS: u32 = 10;

/// An item that waits because the database could not be read or written.
fn store_failed() -> ItemEnd {
    ItemEnd::Deferred {
        reason: "store".to_owned(),
        until: None,
        alone: false,
    }
}

/// What an item comes to when the store failed under it: it waits
/// (`store`) when the database could not be reached, and fails
/// (`internal`) when the database refused the statement for what it is,
/// which would fail the same way every minute (review of #98). An item of
/// a job whose lease another claim took is stopped: its runner writes
/// nothing more of the job, and whoever holds it takes the item up (F249).
fn store_end(error: &StoreError) -> ItemEnd {
    if error.is_lease_lost() {
        ItemEnd::Stopped
    } else if error.is_connection() {
        store_failed()
    } else {
        internal()
    }
}

/// What an item comes to when its session's persona could not be checked
/// against the sites' scouts: it waits for a database out of reach, it is
/// stopped with a server that stops, and it fails on anything else (review
/// of #98).
fn scout_unknown(error: &SchedulerError) -> ItemEnd {
    if error.is_store_unreachable() {
        store_failed()
    } else if matches!(error, SchedulerError::ShuttingDown) {
        ItemEnd::Stopped
    } else {
        internal()
    }
}

/// An item that cannot be run: something inside Kage failed.
fn internal() -> ItemEnd {
    ItemEnd::Failed {
        error: "internal".to_owned(),
        outcome: None,
    }
}

/// How long to wait after `tries` writes that could not reach the database, and
/// the one more that is counted.
fn pause_after(tries: &mut u32) -> Duration {
    let (first, most) = AGAIN;
    let pause = first.saturating_mul(1 << (*tries).min(8)).min(most);
    *tries = tries.saturating_add(1);
    pause
}

/// Gives a job back that something inside kept from being worked, for `wait`. A
/// database out of reach is waited for: left to its lease, the job would count
/// one more lost worker (F434).
async fn give_back(state: &ApiState, lease: Lease, wait: Duration) {
    let jobs = state.store().jobs();
    let mut tries = 0;
    loop {
        let again = later(state.clock().now(), wait);
        match jobs.release(lease, Some((again, "error"))).await {
            Err(error) if error.is_away() && !state.store().fenced() => {
                tokio::time::sleep(pause_after(&mut tries)).await;
            }
            Err(error) if !error.is_lease_lost() => {
                tracing::warn!(job = %lease.job, %error, "a job could not be given back; its lease runs out");
                return;
            }
            _ => return,
        }
    }
}

fn later(now: Timestamp, wait: Duration) -> Timestamp {
    now.checked_add(wait).unwrap_or(now)
}

/// A page of `site` ended: a hold on the site that waits for a persona is
/// lifted, and its item asks again. What the item was told was true before
/// the page ended, and the page's end can change it: the one who read it
/// may be the visitor the site waits for, or one that was turned away
/// makes room for another. The site stood still for the long break of one
/// visitor while the others read on (follow-up F54). A hold for anything
/// else keeps its time: the budget, the bandwidth and the breaker
/// have clocks of their own.
fn page_ended_on(held: &mut HashMap<String, Hold>, site: &str) {
    if held
        .get(site)
        .is_some_and(|(_, reason)| reason == Refusal::NoPersona.as_str())
    {
        held.remove(site);
    }
}

/// What an item that waits by itself waits for, and the personas that
/// tried its request: its retry may not have them (§8.3). What else its
/// order keeps out (a crawl's scouts and other places' visitors) is not
/// kept here: it is worked out again each time the page is sent, and a
/// crawl's page is asked again only by a page of its own place (review of
/// #109).
#[derive(Debug, Clone, PartialEq, Eq)]
struct AloneWait {
    /// The refusal it was told, as the job says it when it waits.
    reason: String,
    /// The personas its request was attempted by.
    tried: Vec<PersonaId>,
    /// Whether a page of the site that ends may lift it before its time
    /// ([`page_lifts_alone`]). A request under way elsewhere waits for the
    /// other worker's attempt, which no page here ends (review of #113).
    liftable: bool,
}

impl AloneWait {
    /// The wait of an item told `reason` whose request had `attempts`:
    /// who made them, and nobody else (review of #117). `None` when no
    /// persona made one: nobody is known to be its own, and it waits with
    /// its site. A wait for a request under way elsewhere is not lifted
    /// by a page's end (review of #113).
    fn of(reason: String, attempts: &[kage_core::domain::Attempt]) -> Option<Self> {
        let tried = tried_of(attempts);
        let liftable = reason != UNDER_WAY;
        (!tried.is_empty()).then_some(Self {
            reason,
            tried,
            liftable,
        })
    }
}

/// The items of a job that wait by themselves: a retry that may not have
/// the site's visitor waits for that visit to end, and the site's other
/// items go on to the visitor meanwhile (QA round four, sched-03, F240).
/// Each keeps its `not_before`.
type Alone = HashMap<JobItemId, AloneWait>;

/// Whether `item` waits by itself at `now`.
fn waits_alone(alone: &Alone, item: &JobItem, now: Timestamp) -> bool {
    alone.contains_key(&item.id) && item.not_before.is_some_and(|until| until > now)
}

/// When the first of `items` may go, and what it waits for, when every
/// one of them waits by itself; `None` when one may go now, or none
/// waits by itself.
fn alone_until<'a>(
    alone: &'a Alone,
    items: impl Iterator<Item = &'a JobItem> + Clone,
    now: Timestamp,
) -> Option<(Timestamp, &'a str)> {
    if !items.clone().all(|item| waits_alone(alone, item, now)) {
        return None;
    }
    items
        .filter_map(|item| Some((item.not_before?, alone.get(&item.id)?.reason.as_str())))
        .min_by_key(|(until, _)| *until)
}

/// A site that is left alone: until when, and what for.
type Hold = (Timestamp, String);

/// Leaves `site` alone for an item of it that is taken up again and waits
/// with it: until the item's time, unless that is over. What an earlier
/// item said of the site stands: a wait that is as good as over is not to
/// take the place of a day that is spent.
fn holds_again(
    held: &mut HashMap<String, Hold>,
    site: &str,
    (until, reason): Hold,
    now: Timestamp,
) {
    if until > now {
        held.entry(site.to_owned()).or_insert((until, reason));
    }
}

/// Whether a site is left alone because its key's pages of the day are
/// spent. That stands in the way of a page that is not counted yet, not of
/// one whose request began: its retry goes on ([`is_counted`], F268).
fn is_spent((_, reason): &Hold) -> bool {
    reason == ErrorCode::BudgetExhausted.as_str()
}

/// Whether the page of `item` was counted against its key's day when its
/// request began, and it may go at `now`. An item that was itself told that
/// the day is spent (its request was never written) has a time to come back
/// that is not over.
fn is_counted(item: &JobItem, now: Timestamp) -> bool {
    item.request_id.is_some() && item.not_before.is_none_or(|until| until <= now)
}

/// What the items that were put off were told they wait for, until each
/// comes back from being sent again: as the store keeps it (F268), but for
/// one that is in the scheduler, which still waits.
type Told = HashMap<JobItemId, String>;

/// When the first of those of `items` that were counted, and are put off,
/// may go, and what it was told: what a site whose key's day is spent has
/// before the day turns.
fn first_counted<'a>(
    told: &'a Told,
    items: impl Iterator<Item = &'a JobItem>,
    now: Timestamp,
) -> Option<(Timestamp, &'a str)> {
    items
        .filter(|item| item.request_id.is_some())
        .filter_map(|item| {
            let until = item.not_before.filter(|until| *until > now)?;
            Some((until, told.get(&item.id).map_or("waiting", String::as_str)))
        })
        .min_by_key(|(until, _)| *until)
}

/// What `item`, which waits to be sent, was told it waits for. One whose
/// wait was lifted ([`page_lifts_alone`]) waits for that no more.
fn told_to<'a>(told: &'a Told, item: &JobItem) -> Option<&'a String> {
    told.get(&item.id).filter(|_| item.not_before.is_some())
}

/// What an item that is left at its job's deadline says it waited for: what
/// it was told itself, else what its site is left alone for, else nothing
/// but its turn (F268: every item said what one wait of the job was for).
fn expired(told: Option<&String>, held: Option<&Hold>) -> String {
    let waited_for = told
        .or(held.map(|(_, reason)| reason))
        .map_or("waiting", String::as_str);
    format!("expired: {waited_for}")
}

/// The same of an item that came back from the scheduler after the
/// deadline: what the scheduler told it, else what it was told before it
/// was sent there again.
fn expired_in_flight(end: &ItemEnd, told: Option<&String>) -> String {
    match end {
        ItemEnd::Deferred { reason, .. } => format!("expired: {reason}"),
        _ => expired(told, None),
    }
}

/// A page of a site ended: an item of the site that waits by itself for
/// the visit of a persona that tried it asks again when the page says that
/// visit may be over before its time: a persona that did not try it read
/// the page successfully (the site's pages went to another visitor), or
/// one that tried it left the site on it: it was turned away (a block ends
/// that persona's visit and cools it), or its proxy failed, which ends its
/// visits as well (F268). Only the attempts made since the page was sent
/// count ([`PageEnd::of`]). A page that one that tried it read, or that
/// failed for anything else, asks nothing (review of #109). A crawl passes
/// the pages of the page's own place only; the job's other pages hear of a
/// failed proxy alone ([`PageEnd::elsewhere`]). The lift clears the item's
/// `not_before` in memory only: a worker that takes the job up again finds
/// the stored time.
fn page_lifts_alone<'a>(
    alone: &mut Alone,
    items: impl Iterator<Item = &'a mut JobItem>,
    page: &PageEnd,
) {
    for item in items {
        let lifted = alone.get(&item.id).is_some_and(|wait| {
            wait.liftable
                && (page
                    .reader
                    .is_some_and(|reader| !wait.tried.contains(&reader))
                    || page.gone.iter().any(|persona| wait.tried.contains(persona)))
        });
        if lifted {
            alone.remove(&item.id);
            item.not_before = None;
        }
    }
}

/// Who read a page that ended, and who left the site on it, in the
/// attempts made since it was sent.
#[derive(Debug, Clone, PartialEq, Eq)]
struct PageEnd {
    /// The persona whose attempt read it, when the last one did.
    reader: Option<PersonaId>,
    /// The personas whose visit ended with their attempt of it: it was
    /// blocked, or failed at their proxy.
    gone: Vec<PersonaId>,
    /// Those of them that failed at their proxy: that ends their visits of
    /// every site, not of this page's alone.
    at_proxy: Vec<PersonaId>,
}

/// The personas that made `attempts`, each once, in their order.
fn tried_of(attempts: &[kage_core::domain::Attempt]) -> Vec<PersonaId> {
    let mut tried: Vec<PersonaId> = Vec::new();
    for persona in attempts.iter().filter_map(|attempt| attempt.persona_id) {
        if !tried.contains(&persona) {
            tried.push(persona);
        }
    }
    tried
}

impl PageEnd {
    /// What `report` says of its page, sent when its request's last
    /// attempt was number `since` (0 for none).
    fn of(report: &FetchReport, since: u32) -> Self {
        Self::of_attempts(&report.attempts, since)
    }

    /// What a page's attempts after number `since` say of it, in their
    /// order. A report carries the request's earlier attempts too: a block
    /// of one, long before, says nothing of a visit now (review of #117).
    /// A last attempt that failed read nothing, whoever made it.
    fn of_attempts(attempts: &[kage_core::domain::Attempt], since: u32) -> Self {
        let sent: Vec<&kage_core::domain::Attempt> = attempts
            .iter()
            .filter(|attempt| attempt.n > since)
            .collect();
        let of = |ended: &dyn Fn(&kage_core::domain::Attempt) -> bool| -> Vec<PersonaId> {
            sent.iter()
                .filter(|attempt| ended(attempt))
                .filter_map(|attempt| attempt.persona_id)
                .collect()
        };
        let proxy = |attempt: &kage_core::domain::Attempt| at_the_proxy(attempt.reason.as_deref());
        Self {
            reader: sent
                .last()
                .filter(|attempt| attempt.outcome.is_success())
                .and_then(|attempt| attempt.persona_id),
            gone: of(&|attempt| attempt.outcome.is_block() || proxy(attempt)),
            at_proxy: of(&proxy),
        }
    }

    /// What the page says of the job's other sites, and of a crawl's other
    /// places: that the visits of a persona whose proxy failed are over.
    fn elsewhere(&self) -> Self {
        Self {
            reader: None,
            gone: self.at_proxy.clone(),
            at_proxy: self.at_proxy.clone(),
        }
    }
}

/// Where what comes back goes in its site's queue: at its place in the
/// job's order (`seq`), which is ahead of everything not begun yet and
/// behind anything that waits by itself from before it. The queue is in
/// that order.
fn put_back<T>(queue: &mut VecDeque<T>, value: T, seq: impl Fn(&T) -> u64) {
    let at = queue
        .iter()
        .position(|other| seq(other) > seq(&value))
        .unwrap_or(queue.len());
    queue.insert(at, value);
}

/// What an item that failed says: the reason the scheduler gave, else the
/// outcome's name.
fn error_of(outcome: Outcome, reason: Option<&str>) -> Option<String> {
    (!outcome.is_success()).then(|| reason.unwrap_or(outcome.as_str()).to_owned())
}

/// Whether a request ended because its session had, before anything was asked
/// (F711): its item ends as those that are not begun any more, with no outcome
/// of its own.
fn session_ended(report: &FetchReport) -> bool {
    report.outcome == Outcome::ProviderError && report.reason.as_deref() == Some(SESSION_ENDED)
}

/// What a page of a crawl asks of its order beyond what an item of a
/// batch asks.
#[derive(Debug, Clone, Default)]
struct Tune {
    /// How the persona arrives at the page.
    arrival: Option<Arrival>,
    /// Personas that may not read the page.
    exclude: Vec<PersonaId>,
    /// The crawl's `deny` patterns, which a redirect may not lead to
    /// (F53).
    deny: Option<Arc<DenyRules>>,
    /// Whether the links of the page are brought back.
    links: bool,
    /// Whether the page is a crawl's: it is a visit every time (it fills
    /// the response cache and is never answered from it), and what a
    /// crawl reads of it comes back with its report, read from its
    /// document once.
    page: bool,
}

/// What working one job needs.
#[derive(Clone)]
struct Work {
    state: ApiState,
    engine: EngineParts,
    job: JobId,
    /// The token of the claim the job is held under: every write of the
    /// job names it (F249).
    token: Uuid,
    key: Arc<ApiKey>,
    session: Option<SessionId>,
    /// When the job was made.
    made: Timestamp,
    /// How many times each request was found under way elsewhere by this
    /// claim ([`Work::taken_up_elsewhere`]).
    under_way: Arc<Mutex<HashMap<RequestId, u32>>>,
    /// Whether the job lost a worker and has ended no item since: another such
    /// job may wait for it (F449).
    fallen: Arc<AtomicBool>,
    /// Whether the job's key was disabled while it was worked: it stops as by
    /// a cancel (F519).
    key_off: Arc<AtomicBool>,
}

impl Work {
    fn now(&self) -> Timestamp {
        self.state.clock().now()
    }

    /// The lease the job is held under.
    const fn lease(&self) -> Lease {
        Lease::new(self.job, self.token)
    }

    /// Whether another job may be waiting for this one to get on (F449).
    fn is_waited_for(&self) -> bool {
        self.fallen.load(Ordering::SeqCst) && *self.state.jobs().kept_waiting.borrow()
    }

    /// Whether the job's key is disabled, as the store says now. Once it is
    /// known the store is not asked again; what cannot be read is asked for at
    /// the next beat.
    async fn is_key_off(&self) -> bool {
        if self.key_off.load(Ordering::SeqCst) {
            return true;
        }
        let off = match self.state.store().api_keys().get(self.key.id).await {
            Ok(key) => key.is_some_and(|key| !key.is_active()),
            Err(error) => {
                tracing::debug!(job = %self.job, %error, "a job's key could not be read");
                false
            }
        };
        if off {
            tracing::info!(job = %self.job, key = %self.key.id, "the key of a job was disabled: the job is stopped");
            self.key_off.store(true, Ordering::SeqCst);
        }
        off
    }

    /// The session the job was made in, with a use recorded; `None` when it
    /// has ended. One that was opened under the same id since is another: the
    /// job neither reads in it nor keeps it in use (F607).
    async fn own_session(&self) -> Result<Option<Pinned>, StoreError> {
        let Some(id) = &self.session else {
            return Ok(None);
        };
        let open = self.state.store().sessions().get(self.key.id, id).await?;
        if open.is_none_or(|session| session.created_at > self.made) {
            return Ok(None);
        }
        let sessions = self.engine.personas.sessions();
        let found = sessions.resolve(self.key.id, id).await?;
        Ok(found.filter(|found| found.session.created_at <= self.made))
    }

    /// How long a page of the job waits in the scheduler for its persona.
    fn patience(&self) -> Duration {
        if self.is_waited_for() {
            SHORT_PATIENCE
        } else {
            PATIENCE
        }
    }

    /// The longest wait the job is not given back for when all of it waits.
    fn hold(&self) -> Duration {
        if self.is_waited_for() {
            Duration::ZERO
        } else {
            HOLD
        }
    }

    /// The request of an item as the pipeline takes it, checked again
    /// under the policies in force now. A fetch carried on after its wall
    /// time that held the caller's own credential (level 0) is not made
    /// again after a restart: the credential was never kept, and the
    /// request without it is not the one that was asked for.
    fn planned(&self, input: &Value, cache: CacheUse) -> Result<Planned, String> {
        let request: FetchRequest = serde_json::from_value(input.clone())
            .map_err(|_| ErrorCode::ValidationFailed.as_str().to_owned())?;
        if lost_credential(&request) {
            return Err(INTERRUPTED.to_owned());
        }
        self.plan_request(&request, cache)
    }

    /// A request as the pipeline takes it, under the policies in force
    /// now, whatever it lost on the way.
    fn plan_request(&self, request: &FetchRequest, cache: CacheUse) -> Result<Planned, String> {
        let policies = self.state.policies().current();
        let code = |error: ApiError| error.code().as_str().to_owned();
        let mut planned = plan(request, &policies.pacing).map_err(code)?;
        settle(
            &mut planned,
            request,
            self.state.config(),
            &policies,
            self.key.id,
            cache,
        )
        .map_err(code)?;
        Ok(planned)
    }

    /// Pins an order to the job's session, when it has one. A session
    /// that cannot be read now is the database's failure, not the item's:
    /// the item waits (QA round four lock-01).
    async fn pin(&self, planned: &mut Planned) -> Result<(), ItemEnd> {
        if self.session.is_none() {
            return Ok(());
        }
        let failed = |code: ErrorCode| ItemEnd::Failed {
            error: code.as_str().to_owned(),
            outcome: None,
        };
        let found = self.own_session().await.map_err(|error| {
            if error.is_connection() {
                store_failed()
            } else {
                internal()
            }
        })?;
        let Some(found) = found else {
            return Err(failed(ErrorCode::SessionNotFound));
        };
        let host = planned.order.url.host_str().unwrap_or_default();
        let policy = self.state.policies().current().domains.resolve(host);
        // The site's scout among them, chosen since the job was accepted
        // (QA round four's pool0-04).
        let engines = &self.state.config().engines;
        let conflict = match conflict_of(&found.persona, planned, &policy, engines) {
            Some(constraint) => Some(constraint),
            // A site's scout that cannot be looked up because the
            // database cannot be reached is the database's failure, and a
            // server that stops ends the item as it ends any.
            None => scout_conflict(&self.engine, &found.persona, planned)
                .await
                .map_err(|error| scout_unknown(&error))?,
        };
        if conflict.is_some() {
            return Err(failed(ErrorCode::SessionPersonaConflict));
        }
        planned.order.pin = Some(found.persona.id);
        Ok(())
    }

    /// What is stored about the request an item was given, when it was
    /// begun before: `Err` with the end of the item when its result exists
    /// already.
    async fn earlier(
        &self,
        request: Option<RequestId>,
    ) -> Result<Result<Option<Vec<kage_core::domain::Attempt>>, ItemEnd>, StoreError> {
        let Some(id) = request else {
            return Ok(Ok(None));
        };
        let store = self.state.store();
        if let Some(record) = store.results().get_by_request(id).await? {
            return Ok(Err(ItemEnd::Stored {
                outcome: record.outcome,
                status: record.status,
                reason: record.reason,
                reading: record.reading,
            }));
        }
        let Some(written) = store.requests().get(id).await? else {
            // Its id was written down and the process went away before the
            // request was: it begins now.
            return Ok(Ok(None));
        };
        if written.job_id.is_none() {
            // A carried fetch's request whose server went away before it
            // was made the job's is the job's that takes it up (review of
            // #113).
            store.requests().adopt(id, self.job).await?;
        }
        Ok(Ok(Some(store.attempts().list_for_request(id).await?)))
    }

    /// The request a sitemap is asked for with, and what is stored of it as
    /// [`Self::earlier`] has it. It counts against the key's day once: `put_off`,
    /// the request it was put off with, goes on. When an attempt of that one is
    /// stored already (it was cut, or its result was not taken), the site is asked
    /// anew, by a request that counts as well: a sitemap's has one attempt
    /// (F468): `new`, which its crawl has written down (F494). The old one,
    /// which asked as `spec` says, ends first (F492). `Err` with why it waits.
    async fn sitemap_request(
        &self,
        put_off: Option<RequestId>,
        new: RequestId,
        spec: &Value,
    ) -> Result<(RequestId, Option<Vec<kage_core::domain::Attempt>>), ItemEnd> {
        if let Some(request) = put_off {
            match self.earlier(put_off).await {
                Ok(Ok(earlier)) if earlier.as_ref().is_none_or(Vec::is_empty) => {
                    return Ok((request, earlier));
                }
                Ok(Ok(_)) => {
                    // Nobody knows of it once the new one is written down: while
                    // the database is away for it, the site is not asked.
                    let ended = self.abandon_request(request, spec, INTERRUPTED, Next::Ends);
                    if let Err(error) = ended.await {
                        tracing::warn!(job = %self.job, %request, %error, "the request of a sitemap that was cut could not be ended; the sitemap waits");
                        return Err(if error.is_store_unreachable() {
                            store_failed()
                        } else {
                            ItemEnd::Stopped
                        });
                    }
                }
                Ok(Err(_)) => {}
                Err(error) => {
                    tracing::warn!(job = %self.job, %request, %error, "a sitemap's request could not be read");
                    return Err(store_end(&error));
                }
            }
        }
        self.spend_page().await?;
        Ok((new, None))
    }

    /// What an item comes to whose request was found under way elsewhere:
    /// another worker of the job wrote the request, an attempt or the
    /// result while this one ran it (a claim that took the job over while
    /// the other's attempt was under way). The item ends from the stored
    /// result once there is one; until then it waits
    /// (`request_under_way`) and is taken up again, from the attempts the
    /// other worker wrote. That worker ends the request within its own
    /// attempts, so the wait ends (QA round four F249, review of #113).
    ///
    /// Only the item waits: the site's other pages go on, unless nobody is
    /// known to have tried it (review of #113). A request found under way
    /// elsewhere more than [`UNDER_WAY_WAITS`] times is no other worker's
    /// any more: the item fails (`internal`) and says so at `warn`.
    async fn taken_up_elsewhere(&self, request: RequestId) -> ItemEnd {
        match self.earlier(Some(request)).await {
            Ok(Err(stored)) => {
                self.under_way(request, false);
                tracing::info!(job = %self.job, %request, "an item's request was ended elsewhere meanwhile; the item ends from what was stored");
                stored
            }
            Ok(Ok(_)) => {
                let waits = self.under_way(request, true);
                if waits > UNDER_WAY_WAITS {
                    self.under_way(request, false);
                    tracing::warn!(job = %self.job, %request, waits, "an item's request was found written by another worker too many times; the item fails");
                    return ItemEnd::Failed {
                        error: "internal".to_owned(),
                        outcome: None,
                    };
                }
                tracing::info!(job = %self.job, %request, waits, "an item's request is under way elsewhere as well; the item waits");
                ItemEnd::Deferred {
                    reason: UNDER_WAY.to_owned(),
                    until: None,
                    alone: true,
                }
            }
            Err(error) => store_end(&error),
        }
    }

    /// Counts one more time `request` was found under way elsewhere, or
    /// forgets it; returns the count.
    fn under_way(&self, request: RequestId, once_more: bool) -> u32 {
        let mut counts = self
            .under_way
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if once_more {
            let count = counts.entry(request).or_default();
            *count += 1;
            *count
        } else {
            counts.remove(&request);
            0
        }
    }

    /// The attempts of an item's request so far, none when it has none:
    /// the personas that made them its retry may not have, and it may wait
    /// for what is its own (F240).
    async fn attempts_of(
        &self,
        request: Option<RequestId>,
    ) -> Result<Vec<kage_core::domain::Attempt>, StoreError> {
        let Some(id) = request else {
            return Ok(Vec::new());
        };
        self.state.store().attempts().list_for_request(id).await
    }

    /// Counts a page against the key's daily budget; `Err` with the time
    /// to come back when it is used up.
    async fn spend_page(&self) -> Result<(), ItemEnd> {
        let store = self.state.store().clone();
        let key = self.key.id;
        let cut = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let lost = Arc::clone(&cut);
        let spent = self
            .state
            .limits()
            .spend_page(&self.key, self.now(), async move |since| {
                store
                    .requests()
                    .count_for_key_since(key, since)
                    .await
                    .map_err(|error| {
                        lost.store(error.is_connection(), std::sync::atomic::Ordering::Relaxed);
                        crate::error::ApiError::internal(&error)
                    })
            })
            .await;
        match spent {
            Ok(()) => Ok(()),
            Err(error) if error.code() == ErrorCode::BudgetExhausted => {
                let tomorrow = place::utc_day(self.now())
                    .tomorrow()
                    .ok()
                    .map(place::utc_midnight);
                Err(ItemEnd::Deferred {
                    reason: ErrorCode::BudgetExhausted.as_str().to_owned(),
                    until: tomorrow,
                    alone: false,
                })
            }
            // The key's pages of the day could not be counted because the
            // database could not be reached: not the item's failure.
            Err(_) if cut.load(std::sync::atomic::Ordering::Relaxed) => Err(store_failed()),
            Err(_) => Err(internal()),
        }
    }

    /// Gives the page back that was counted for a request once an equal one
    /// that was under way answered it: that was no visit (F660). It was
    /// counted as the request began.
    async fn give_page_back(&self, request: RequestId) {
        match self.state.store().requests().get(request).await {
            Ok(Some(record)) => {
                let limits = self.state.limits();
                limits.give_page_back(self.key.id, record.created_at);
            }
            Ok(None) => {}
            Err(error) => {
                tracing::warn!(job = %self.job, %request, %error, "a page the cache answered stays counted against its key's day until the server starts again");
            }
        }
    }

    /// Runs an order for the job under a request id, new or taken up
    /// again. `taken_up` says the request id was stored before this run
    /// began (an item or a flow taken up again): only then may another
    /// worker of the job have written the request's record meanwhile, and
    /// only then is a conflict on it ended from that record (review of
    /// #113). A conflict on a request this run minted fails `internal`.
    async fn fetch(
        &self,
        (request, taken_up): (RequestId, bool),
        mut order: FetchOrder,
        earlier: Option<Vec<kage_core::domain::Attempt>>,
        (stop, cancel): (Stop, Option<Stop>),
        counts_on: &[String],
    ) -> ItemEnd {
        // A job's page is a trace of its own (spec §20).
        let span = tracing::info_span!(
            "job.item",
            otel.kind = "consumer",
            job = %self.job,
            request = %request,
        );
        let pipeline = &self.engine.pipeline;
        order.lease = Some(self.lease());
        // A flow's cancel cuts the flow under way (F175).
        // A panic is this page's failure and no more: taken for the job's, it
        // would have the job given back and the site asked again, without an
        // end (F456).
        let fetched = if let Some(cancel) = cancel {
            let flow = pipeline.fetch_flow_for_job(request, order, earlier, stop, cancel);
            caught(flow.instrument(span)).await
        } else {
            let page = pipeline.fetch_for_job(request, order, earlier, stop);
            caught(page.instrument(span)).await
        }
        .and_then(|fetched| fetched);
        match fetched {
            Ok(JobFetch::Finished(report)) if session_ended(&report) => ItemEnd::Failed {
                error: SESSION_ENDED.to_owned(),
                outcome: None,
            },
            Ok(JobFetch::Finished(report)) => {
                // Its attempts are requests of the key's to the sites'
                // daily caps: what the next advisory on them goes by.
                self.state
                    .limits()
                    .tally()
                    .attempts(self.key.id, counts_on, &report.attempts);
                ItemEnd::Finished(report)
            }
            Ok(JobFetch::Deferred(deferred)) => ItemEnd::Deferred {
                reason: deferred.reason.as_str().to_owned(),
                until: deferred.retry_at,
                alone: deferred.alone,
            },
            Ok(JobFetch::Stopped) | Err(SchedulerError::ShuttingDown) => ItemEnd::Stopped,
            Err(SchedulerError::Pacing(_)) => ItemEnd::Failed {
                error: ErrorCode::InvalidPacing.as_str().to_owned(),
                outcome: None,
            },
            Err(SchedulerError::NoHost(_)) => ItemEnd::Failed {
                error: ErrorCode::InvalidUrl.as_str().to_owned(),
                outcome: None,
            },
            // What the attempt came to could not be read or written: the
            // database's failure (a cut, a fenced store), never the page's.
            // The item stays this worker's, to be taken up again, or goes
            // with the job's lease to whoever claims it next (QA round four
            // lock-01).
            Err(error) if error.is_store_unreachable() => {
                tracing::warn!(job = %self.job, %request, %error, "an item of a job could not be written; it waits");
                store_failed()
            }
            // Another claim holds the job: the item is its to end, and
            // nothing more of it is written here (review of #113).
            Err(error) if error.is_lease_lost() => ItemEnd::Stopped,
            // The request, an attempt or the result was written meanwhile
            // by another worker of the job: a claim that lost the job and
            // still had the request under way. What it wrote is the
            // request's true record; the item ends from it (F249, review of
            // #113).
            Err(error) if taken_up && error.is_record_conflict() => {
                self.taken_up_elsewhere(request).await
            }
            // A request this run minted met a record: a runner that lost
            // the job, whose page the holder ran meanwhile, or a bug. The
            // item fails; its end is fenced, so a lost runner writes none
            // of it (review of #113).
            Err(error) if error.is_record_conflict() => {
                tracing::warn!(job = %self.job, %request, %error, "an item's own new request was written by another worker; the item fails");
                ItemEnd::Failed {
                    error: "internal".to_owned(),
                    outcome: None,
                }
            }
            Err(error) => {
                tracing::error!(job = %self.job, %request, %error, "an item of a job failed inside");
                ItemEnd::Failed {
                    error: "internal".to_owned(),
                    outcome: None,
                }
            }
        }
    }

    /// One item of a batch, from its stored request to its end.
    async fn item(
        self,
        mut item: JobItem,
        site: String,
        visitors: Option<Visitors>,
        stop: Stop,
        _place: OwnedSemaphorePermit,
        tune: Tune,
    ) -> Ended {
        let mut since = 0;
        let run = self.run_item(&mut item, visitors, stop, tune, &mut since);
        let end = caught(run).await.unwrap_or_else(|error| {
            tracing::error!(job = %self.job, %error, "an item of a job failed inside");
            internal()
        });
        Ended {
            item,
            site,
            end,
            since,
        }
    }

    async fn run_item(
        &self,
        item: &mut JobItem,
        visitors: Option<Visitors>,
        stop: Stop,
        tune: Tune,
        since: &mut u32,
    ) -> ItemEnd {
        let failed = |error: String| ItemEnd::Failed {
            error,
            outcome: None,
        };
        let taken_up = item.request_id.is_some();
        let cache = if tune.page {
            CacheUse::Fill
        } else {
            CacheUse::ReadAndFill
        };
        let mut planned = match self.planned(&item.input, cache) {
            Ok(planned) => planned,
            Err(error) => return failed(error),
        };
        let earlier = match self.earlier(item.request_id).await {
            Ok(Ok(earlier)) => earlier,
            Ok(Err(end)) => return end,
            Err(error) => {
                tracing::warn!(job = %self.job, %error, "an item's request could not be read");
                return store_end(&error);
            }
        };
        *since = earlier
            .iter()
            .flatten()
            .map(|attempt| attempt.n)
            .max()
            .unwrap_or(0);
        if let Err(end) = self.pin(&mut planned).await {
            return end;
        }
        // A page counts against the key's day when its request begins,
        // unless the response cache holds it: that is no visit.
        let mut held = false;
        if earlier.is_none() {
            held = self
                .engine
                .pipeline
                .has_cached(&planned.order)
                .await
                .unwrap_or(false);
            if !held && let Err(end) = self.spend_page().await {
                return end;
            }
        }
        let request = item.request_id.unwrap_or_default();
        let now = self.now();
        if let Err(error) = self
            .state
            .store()
            .job_items()
            .start(self.lease(), item.id, Some(request), now)
            .await
        {
            tracing::warn!(job = %self.job, %error, "an item could not be marked as running");
            return store_end(&error);
        }
        item.request_id = Some(request);
        item.started_at.get_or_insert(crate::stored(now));
        item.state = JobItemState::Running;
        let mut order = FetchOrder {
            priority: Priority::Job,
            api_key: Some(self.key.id),
            job: Some(self.job),
            spec: item.input.clone(),
            visitors,
            patience: Some(self.patience()),
            arrival: tune.arrival,
            // A crawl's pages run in the crawl's own tab (F96); an item of a
            // batch starts in a fresh one.
            tab: tune.page.then(|| self.job.to_string()),
            exclude: tune.exclude,
            deny: tune.deny,
            read_page: tune.page,
            ..planned.order
        };
        if tune.links {
            order.capture.links = Some(true);
        }
        // A plain client's requests are nobody's day.
        let counts_on = Vec::from_iter(site_of(&order.url).filter(|_| order.level != Level::Plain));
        let end = self
            .fetch(
                (request, taken_up),
                order,
                earlier,
                (stop, None),
                &counts_on,
            )
            .await;
        if !held && matches!(&end, ItemEnd::Finished(report) if report.cached.is_some()) {
            self.give_page_back(request).await;
        }
        end
    }

    /// Ends the request of an item nobody will attempt any more, so that
    /// whoever asks for its result is told why there is none: a request
    /// that is answered `202` while nothing runs for it is never over for
    /// its caller (F109). A request that cannot be planned any more (a
    /// credential that was never kept, a policy that refuses it now) is
    /// ended under its address and level, which is all an ending needs.
    ///
    /// Returns what the item comes to when its page was read after all and
    /// only the item could not be written ([`came_to`]): it ends as
    /// that says, whatever ends its job (F393).
    ///
    /// # Errors
    ///
    /// As [`Self::not_ended`]: the item is not ended then, since nobody would
    /// end the request after it (F391).
    async fn abandon(
        &self,
        item: &JobItem,
        reason: &str,
        next: Next,
    ) -> Result<Option<ItemEnd>, SchedulerError> {
        let Some(request) = item.request_id else {
            return Ok(None);
        };
        self.abandon_request(request, &item.input, reason, next)
            .await
    }

    /// The same for a request that is no item's (a sitemap's), asked for as
    /// `input` says.
    async fn abandon_request(
        &self,
        request: RequestId,
        input: &Value,
        reason: &str,
        next: Next,
    ) -> Result<Option<ItemEnd>, SchedulerError> {
        self.abandon_until(request, input, (reason, None), next)
            .await
    }

    /// The same, with the moment from when asking again is worth it, where
    /// that is known (F536).
    async fn abandon_until(
        &self,
        request: RequestId,
        input: &Value,
        why: (&str, Option<Timestamp>),
        next: Next,
    ) -> Result<Option<ItemEnd>, SchedulerError> {
        let mut over = self.request_ends(input, request, why).await;
        if matches!(&over, Err(error) if error.is_record_conflict()) {
            // A worker that lost the job wrote the result meanwhile: what it
            // says is the item's too.
            over = self.request_ends(input, request, why).await;
        }
        match over {
            Ok(came_to) => Ok(came_to),
            Err(error) => self.not_ended(request, error, next).map(|()| None),
        }
    }

    /// Does what [`Self::abandon`] says.
    async fn request_ends(
        &self,
        input: &Value,
        request: RequestId,
        (reason, retry_at): (&str, Option<Timestamp>),
    ) -> Result<Option<ItemEnd>, SchedulerError> {
        let store = self.state.store();
        let Some(record) = store.requests().get(request).await? else {
            return Ok(None);
        };
        if let Some(result) = store.results().get_by_request(request).await? {
            return Ok(came_to(result, reason));
        }
        let planned = serde_json::from_value::<FetchRequest>(input.clone())
            .ok()
            .and_then(|input| self.plan_request(&input, CacheUse::Nothing).ok())
            .map(|planned| planned.order);
        let order = if let Some(order) = planned {
            order
        } else {
            let Ok(url) = url::Url::parse(&record.url) else {
                return Ok(None);
            };
            FetchOrder {
                level: record.level,
                ..FetchOrder::get(url, Priority::Job)
            }
        };
        let earlier = store.attempts().list_for_request(request).await?;
        let order = FetchOrder {
            priority: Priority::Job,
            api_key: Some(self.key.id),
            job: Some(self.job),
            spec: input.clone(),
            // Whoever asked for a sitemap scouted, and read no page (F492).
            scout: input.get("sitemap").and_then(Value::as_bool) == Some(true),
            ..order
        };
        let why = (reason, retry_at);
        let pipeline = &self.engine.pipeline;
        caught(pipeline.abandon_until(request, order, earlier, why, self.lease())).await??;
        Ok(None)
    }

    /// What it comes to that a request nobody will attempt any more could
    /// not be ended. An error that may be gone at the next claim leaves the
    /// request to it, when that claim ends it before all else (F383). For any
    /// other the job goes on without: a statement the database refuses for
    /// what it is would be refused every time, and a request whose run failed
    /// may have been seen by its site, which is not asked again for this.
    /// Whoever asks for its result is told what its item says.
    ///
    /// # Errors
    ///
    /// The error itself, when the job is to be given back, or is another
    /// claim's.
    fn not_ended(
        &self,
        request: RequestId,
        error: SchedulerError,
        next: Next,
    ) -> Result<(), SchedulerError> {
        // Another claim holds the job: the request is its to end, and
        // nothing more of the job is this runner's to write (QA round four
        // F249, review of #113).
        if error.is_lease_lost() {
            tracing::info!(job = %self.job, %request, "a request of a job that another claim holds is left to it");
            return Err(error);
        }
        // Its result was written meanwhile, by a worker that lost the job.
        if error.is_record_conflict() {
            tracing::info!(job = %self.job, %request, "a request was ended by another worker of its job");
            return Ok(());
        }
        let passes = error.is_store_unreachable() || matches!(error, SchedulerError::ShuttingDown);
        if passes && next == Next::Ends {
            return Err(error);
        }
        tracing::error!(job = %self.job, %request, %error, "a request could not be ended; its job goes on without");
        Ok(())
    }
}

/// Raises a runner's signal; a signal never goes down.
fn raise(signal: &watch::Sender<Signal>, to: Signal) {
    signal.send_if_modified(|current| {
        if to > *current {
            *current = to;
            true
        } else {
            false
        }
    });
}

/// [`keep_lease`] until what this returns is dropped: with the runner, also
/// when it panics. A lease that outlived its runner kept the job from every
/// claim until the server restarted (F427).
fn hold_lease(
    work: &Work,
    signal: watch::Sender<Signal>,
    worked: &Worked,
    stopping: watch::Receiver<bool>,
) -> JoinSet<()> {
    let mut held = JoinSet::new();
    let nudge = Arc::clone(&worked.nudge);
    // One that waits already is known to the job's first page.
    let waited_for = work.state.jobs().kept_waiting.subscribe();
    let seen = (stopping, waited_for);
    held.spawn(keep_lease(work.clone(), signal, nudge, seen));
    held
}

/// Keeps a job's lease while it is worked, and reads what the job's row
/// says: a cancel, or that the job is another worker's by now. A key that was
/// disabled stops the job as a cancel does (F519). Also keeps the job's
/// session in use.
async fn keep_lease(
    work: Work,
    signal: watch::Sender<Signal>,
    nudge: Arc<Notify>,
    (mut stopping, mut waited_for): (watch::Receiver<bool>, watch::Receiver<bool>),
) {
    let lease = work.state.config().jobs.lease.get();
    let mut beat = tokio::time::interval(lease / 3);
    // The renewals of all jobs go one after the other (F408): twenty that
    // each wait this long for a lock fit between two of a job, but for a
    // lease of less than 6 s. A short write of the job's own cuts none.
    let patience = (lease / 60).clamp(Duration::from_millis(100), Duration::from_secs(2));
    beat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut told = false;
    let mut failing = false;
    loop {
        tokio::select! {
            _ = beat.tick() => {}
            () = nudge.notified() => {}
            Ok(()) = waited_for.changed() => {
                if work.is_waited_for() {
                    raise(&signal, Signal::Yield);
                }
                continue;
            }
            changed = stopping.changed(), if !told => {
                if changed.is_err() || *stopping.borrow() {
                    told = true;
                    raise(&signal, Signal::Shutdown);
                }
            }
        }
        if work.state.store().fenced() {
            // No lease of a server that may have lost its lock is renewed:
            // the job is claimed again once it ran out (QA round four
            // lock-01).
            raise(&signal, Signal::Lost);
            return;
        }
        let now = work.now();
        let renewed = work
            .state
            .store()
            .jobs()
            .renew(work.lease(), later(now, lease), patience)
            .await;
        let failed_before = std::mem::replace(&mut failing, renewed.is_err());
        match renewed {
            Ok(Some(job)) if job.cancel_requested => raise(&signal, Signal::Cancel),
            Ok(Some(_)) => {
                // Behind a lock it is asked again at the next beat, so that the
                // lease is renewed in time.
                let off = tokio::time::timeout(patience, work.is_key_off()).await;
                if off.unwrap_or(false) {
                    raise(&signal, Signal::Cancel);
                }
            }
            Ok(None) => {
                raise(&signal, Signal::Lost);
                return;
            }
            // Behind a lock each renewal fails: said once, not at each beat.
            Err(error) if failed_before => {
                tracing::debug!(job = %work.job, %error, "a job's lease could not be renewed again");
            }
            Err(error) => {
                tracing::warn!(job = %work.job, %error, "a job's lease could not be renewed");
            }
        }
        // The job counts as use of its session while it is worked.
        let _ = work.own_session().await;
    }
}

/// One job being worked.
struct Runner {
    work: Work,
    job: Job,
    signal: watch::Receiver<Signal>,
    /// Whether the server is stopping. `signal` says so as well, but only once
    /// a renewal of the lease that is under way has ended (F504). Never said
    /// for a fetch that is carried on.
    stopping: watch::Receiver<bool>,
    stop: watch::Sender<bool>,
    /// A write of the job was refused: its lease is another claim's (F249).
    lost: std::sync::atomic::AtomicBool,
    /// The items [`Runner::end_queued`] ended and counted. One of them may
    /// have been begun at that moment: it comes back, and is not counted a
    /// second time (F591).
    counted: Mutex<HashSet<JobItemId>>,
}

impl Runner {
    fn new(
        work: Work,
        job: Job,
        (signal, stopping): (watch::Receiver<Signal>, watch::Receiver<bool>),
    ) -> Self {
        let (stop, _) = watch::channel(false);
        Self {
            work,
            job,
            signal,
            stopping,
            stop,
            lost: std::sync::atomic::AtomicBool::new(false),
            counted: Mutex::new(HashSet::new()),
        }
    }

    fn store(&self) -> &kage_store::Store {
        self.work.state.store()
    }

    /// The lease the job is held under.
    const fn lease(&self) -> Lease {
        self.work.lease()
    }

    /// Whether a write of the job found its lease taken over.
    fn is_lost(&self) -> bool {
        self.lost.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// What a write of the job came to, with a lease that was taken over
    /// noted rather than failed: the job is another worker's, and
    /// [`Self::ending`] says `Lost` from now on, so that the runner waits
    /// for what it has in the scheduler and writes nothing more of the
    /// job (F249). `None` for that; every other failure is the caller's.
    fn kept<T>(&self, written: Result<T, WorkError>) -> Result<Option<T>, WorkError> {
        match written {
            Ok(value) => Ok(Some(value)),
            Err(error) if error.is_lease_lost() => {
                if !self.lost.swap(true, std::sync::atomic::Ordering::SeqCst) {
                    tracing::info!(
                        job = %self.job.id,
                        "the job's lease was taken over by another claim: this runner writes \
                         nothing more of it"
                    );
                }
                Ok(None)
            }
            Err(error) => Err(error),
        }
    }

    fn now(&self) -> Timestamp {
        self.work.now()
    }

    fn hub(&self) -> &JobsHub {
        self.work.state.jobs()
    }

    /// Waits until the job may be over: [`Self::ending`] says whether it is.
    async fn told(&mut self) {
        tokio::select! {
            Ok(()) = self.signal.changed() => {}
            Ok(()) = self.stopping.changed() => {}
            // Nobody is left to say anything.
            else => std::future::pending().await,
        }
    }

    /// Whether the job goes on, and if not, why.
    fn ending(&self) -> Option<Ending> {
        if self.store().fenced() || self.is_lost() {
            // The server may no longer hold its database's lock: nothing
            // of the job is written from here on, and whoever claims it
            // once its lease ran out takes it up as it stands (QA round
            // four lock-01). The same for a job whose lease another claim
            // took (F249).
            return Some(Ending::Lost);
        }
        match *self.signal.borrow() {
            Signal::Lost => Some(Ending::Lost),
            // Set before the pages under way are cut: the runner of one that
            // was cut never takes it for a page to ask for again (F504).
            _ if *self.stopping.borrow() => Some(Ending::Shutdown),
            Signal::Shutdown | Signal::Yield => Some(Ending::Shutdown),
            Signal::Cancel => Some(Ending::Cancelled),
            Signal::Run => self
                .job
                .deadline
                .is_some_and(|deadline| deadline <= self.now())
                .then_some(Ending::Expired),
        }
    }

    /// How many more items are over, and the event that reports it when
    /// the job asked for one. The last item of a batch or a flow reports
    /// no progress: the job's end follows it. A crawl's list grows as it
    /// reads, so that none of its items is open says nothing about its
    /// end: every page counts, and the event of its end overtakes a
    /// progress that still waits. A database out of reach is waited for while
    /// the job goes on, which could do nothing without it either.
    async fn progressed(&self, job: &Job) -> Result<(), WorkError> {
        let goes_on = job.kind == JobKind::Crawl || job.items_pending() > 0;
        let told = stored_progress(&job.spec).is_some_and(|every| {
            goes_on && job.items_finished() > 0 && job.items_finished().is_multiple_of(every)
        });
        if !told {
            return Ok(());
        }
        let now = self.now();
        let mut tries = 0;
        let crawl = loop {
            match webhook::crawl_of(self.store(), job).await {
                Ok(crawl) => break crawl,
                Err(error) => self.once_it_is_back(error.into(), &mut tries).await?,
            }
        };
        let Some(event) = webhook::delivery(job, crawl, WebhookEvent::JobProgress, now) else {
            return Ok(());
        };
        loop {
            match self.store().webhooks().enqueue(&event).await {
                // One whose answer was lost had arrived.
                Ok(()) | Err(StoreError::Conflict { .. }) => break,
                Err(error) => self.once_it_is_back(error.into(), &mut tries).await?,
            }
        }
        self.hub().wake_sender();
        Ok(())
    }

    /// Writes an item's end and moves the job's counters by it.
    async fn finish_item(
        &self,
        item: JobItem,
        state: JobItemState,
        outcome: Option<Outcome>,
        error: Option<String>,
    ) -> Result<(), StoreError> {
        self.finish_items(&[self.over(item, state, outcome, error)], None)
            .await
    }

    /// Ends an item by the result its request has.
    async fn finish_stored(
        &self,
        item: JobItem,
        outcome: Outcome,
        reason: Option<&str>,
    ) -> Result<(), StoreError> {
        let state = if outcome.is_success() {
            JobItemState::Succeeded
        } else {
            JobItemState::Failed
        };
        let error = error_of(outcome, reason);
        self.finish_item(item, state, Some(outcome), error).await
    }

    /// Ends an item nobody will attempt any more, its request first
    /// ([`Work::abandon`]): as it is told, with `said` for its error, or by
    /// the result of its page when it was read after all (F393).
    async fn give_up(
        &self,
        item: JobItem,
        (state, outcome): (JobItemState, Option<Outcome>),
        said: String,
        next: Next,
    ) -> Result<(), WorkError> {
        match self.work.abandon(&item, &said, next).await? {
            Some(ItemEnd::Stored {
                outcome, reason, ..
            }) => {
                self.finish_stored(item, outcome, reason.as_deref()).await?;
            }
            _ => self.finish_item(item, state, outcome, Some(said)).await?,
        }
        Ok(())
    }

    /// An item with its end, to be written.
    fn over(
        &self,
        mut item: JobItem,
        state: JobItemState,
        outcome: Option<Outcome>,
        error: Option<String>,
    ) -> JobItem {
        item.state = state;
        item.outcome = outcome;
        item.error = error;
        item.not_before = None;
        item.finished_at = Some(crate::stored(self.now()));
        item
    }

    /// Writes the ends of items ([`Self::over`]) in one write: all of them
    /// or none (F374), with why the job failed as a whole, when it did.
    async fn finish_items(&self, items: &[JobItem], why: Option<&str>) -> Result<(), StoreError> {
        let job = self
            .store()
            .job_items()
            .finish_all(self.lease(), items, why)
            .await?;
        if job.lost_leases == 0 && self.work.fallen.swap(false, Ordering::SeqCst) {
            // Those that waited for it may go now (F449).
            self.hub().wake();
        }
        // Counted once it is written: an end the lease refused is the new
        // holder's to count (review of #113).
        for item in items {
            let counted = self.counted.lock();
            let counted = counted.unwrap_or_else(PoisonError::into_inner);
            if !counted.contains(&item.id) {
                self.count(item, item.state);
            }
        }
        if stored_progress(&job.spec).is_none() {
            return Ok(());
        }
        // The job's progress is told as if they had ended one by one; what
        // it failed for is its end's to say.
        for done in 1..=items.len() {
            let mut then = job.clone();
            then.error = None;
            for later in items.iter().skip(done) {
                let tally = Tally::of(later.state);
                then.items_succeeded = then.items_succeeded.saturating_sub(tally.succeeded);
                then.items_failed = then.items_failed.saturating_sub(tally.failed);
                then.items_cancelled = then.items_cancelled.saturating_sub(tally.cancelled);
            }
            if let Err(error) = self.progressed(&then).await {
                // The ends are written, and the job goes on: the next event
                // says as much as this one.
                tracing::warn!(job = %job.id, %error, "the progress of a job could not be told");
                break;
            }
        }
        Ok(())
    }

    /// Counts an item that ended as `state`.
    fn count(&self, item: &JobItem, state: JobItemState) {
        metrics::counter!(
            "kage_job_items_total",
            "job_type" => self.job.kind.as_str(),
            "state" => state.as_str(),
            "level" => super::item_level(&self.job, &item.input),
        )
        .increment(1);
    }

    /// Ends the job as its items ended, and reports it.
    async fn finalize(&self, error: Option<&str>) -> Result<(), StoreError> {
        self.finalize_as(None, error).await
    }

    /// Ends the job and reports it: in `forced` when its items do not say
    /// how it ended (a crawl that was cancelled between two pages has no
    /// item that was), else as its items ended. A crawl that ends with an
    /// `error` did not succeed, whatever its items say: it has none for the
    /// pages it never asked for (F360).
    async fn finalize_as(
        &self,
        forced: Option<JobState>,
        error: Option<&str>,
    ) -> Result<(), StoreError> {
        let Some(job) = self.store().jobs().get(self.job.id).await? else {
            return Ok(());
        };
        // Written with the items of a flow that failed as a whole, by a
        // claim that could not end the job (F364).
        let error = error.or(job.error.as_deref());
        let state = match (forced, job.final_state()) {
            (Some(forced), _) => forced,
            _ if error.is_some() && job.items_succeeded == 0 => JobState::Failed,
            (None, JobState::Succeeded) if error.is_some() && job.kind == JobKind::Crawl => {
                JobState::Partial
            }
            (None, state) => state,
        };
        // Stopped as by a cancel, it says what stopped it (F519). A flow that
        // is stopped at a step failed there; of any other job something was
        // cancelled, or nothing was left to stop. What succeeded was ended by
        // nothing (F608).
        let key_off = self.work.key_off.load(Ordering::SeqCst);
        let stopped = state == JobState::Cancelled || job.kind == JobKind::Flow;
        let error = error
            .or((key_off && stopped).then_some(KEY_DISABLED))
            .filter(|_| state != JobState::Succeeded);
        let now = self.now();
        let crawl = webhook::crawl_of(self.store(), &job).await?;
        let ended = self
            .store()
            .jobs()
            .finish_and_tell(self.lease(), state, error, crate::stored(now), |ended| {
                webhook::delivery(ended, crawl, webhook::end_event(ended), now)
            })
            .await?;
        metrics::counter!(
            "kage_jobs_finished_total",
            "job_type" => ended.kind.as_str(),
            "state" => ended.state.as_str()
        )
        .increment(1);
        tracing::info!(
            job = %ended.id,
            kind = ended.kind.as_str(),
            state = ended.state.as_str(),
            succeeded = ended.items_succeeded,
            failed = ended.items_failed,
            cancelled = ended.items_cancelled,
            "a job has ended"
        );
        if ended.webhook_url.is_some() {
            self.hub().wake_sender();
        }
        Ok(())
    }

    /// Waits before a write of the job is tried again that failed with `error`
    /// as the database could not be reached: `tries` is how often it did.
    ///
    /// # Errors
    ///
    /// The error itself, when trying again is no use: the database refused the
    /// write for what it is, or the job is over or no longer this runner's.
    async fn once_it_is_back(&self, error: WorkError, tries: &mut u32) -> Result<(), WorkError> {
        if !error.is_store_away() || self.ending().is_some() {
            return Err(error);
        }
        if *tries == 0 {
            tracing::warn!(job = %self.job.id, %error, "a write of a job could not reach the database; it is tried again until it can");
        }
        tokio::time::sleep(pause_after(tries)).await;
        Ok(())
    }

    /// Gives the job back without ending it.
    async fn release(&self, paused: Option<(Timestamp, &str)>) -> Result<(), StoreError> {
        self.store().jobs().release(self.lease(), paused).await
    }

    /// Puts an item back in the queue: until the moment given with what it
    /// was told it waits for, or for its turn alone.
    async fn defer(
        &self,
        item: JobItemId,
        wait: Option<(Timestamp, &str)>,
    ) -> Result<(), StoreError> {
        let (until, reason) = wait.unzip();
        self.store()
            .job_items()
            .defer(self.lease(), item, until, reason)
            .await?;
        Ok(())
    }

    /// How an item is put back that nobody asked again before the server
    /// stopped: for its turn at once, with what it had been told it waits for
    /// (F549). Its deadline may come before it is asked again.
    fn its_turn<'t>(&self, told: Option<&'t String>) -> Option<(Timestamp, &'t str)> {
        told.map(|reason| (self.now(), reason.as_str()))
    }

    /// The moment that says which waits hold a site when the job is taken up:
    /// now, or the job's deadline once that is over. What stood in the way
    /// then is what the items left say they waited for, however long after it
    /// the job is claimed (F397).
    fn waits_at(&self) -> Timestamp {
        let now = self.now();
        self.job.deadline.map_or(now, |deadline| deadline.min(now))
    }

    /// Writes down what an item waited for that is to end as `said` and could
    /// not be written, so that the next claim says the same (F397). It keeps
    /// no site waiting: its time is the deadline that is over. When this fails
    /// too, the item says `expired: waiting`; returns whether it did not.
    async fn still_waits(&self, item: JobItemId, said: &str) -> bool {
        let Some(deadline) = self.job.deadline else {
            return true;
        };
        let Some(waited_for) = said
            .strip_prefix("expired: ")
            .filter(|for_| *for_ != "waiting")
        else {
            return true;
        };
        let kept = self.defer(item, Some((deadline, waited_for))).await;
        if let Err(error) = &kept {
            tracing::warn!(job = %self.job.id, %item, %error, "what an item waited for could not be kept");
        }
        kept.is_ok()
    }

    /// How long to sleep when there is nothing to do for `wait`: until the
    /// job's deadline, when that comes first (F320).
    fn or_deadline(&self, wait: Duration) -> Duration {
        let left = self.job.deadline.map(|deadline| {
            let left = deadline - self.now();
            kage_core::duration::unsigned(left)
        });
        left.map_or(wait, |left| left.min(wait))
    }

    /// Waits until `until`, unless something is said meanwhile or the job's
    /// deadline comes.
    async fn wait_until(&mut self, until: Timestamp) {
        let wait = kage_core::duration::between(self.now(), until);
        let wait = self.or_deadline(wait);
        tokio::select! {
            () = tokio::time::sleep(wait) => {}
            () = self.told() => {}
        }
    }

    async fn run(mut self) {
        // Whether the job was given back because something failed inside.
        let mut failed_before = false;
        if self.job.state == JobState::Paused {
            // It is being worked again.
            let resumed = self.store().jobs().set_paused(self.lease(), None).await;
            if self
                .kept(resumed.map_err(WorkError::from))
                .is_ok_and(|kept| kept.is_none())
            {
                return;
            }
            // What failed inside is over; what the job waits for is what
            // its items say. Given back for longer as `error`, neither a
            // cancel nor its deadline would end it (F362).
            failed_before = self
                .job
                .paused_reason
                .take_if(|reason| reason == "error")
                .is_some();
        }
        let worked = match self.job.kind {
            JobKind::Batch => self.batch().await,
            JobKind::Flow => Box::pin(self.flow()).await,
            JobKind::Crawl => Box::pin(self.crawl()).await,
        };
        let worked = match (worked, self.ending()) {
            // What a crawl found cannot be saved, now as before: that must not
            // keep it from its end (F520).
            (Err(error), Some(ending @ (Ending::Cancelled | Ending::Expired)))
                if failed_before && self.job.kind == JobKind::Crawl && !error.is_lease_lost() =>
            {
                tracing::warn!(job = %self.job.id, %error, "a crawl that is over ends without what could not be saved of it");
                self.end_unsaved_crawl(ending).await
            }
            (worked, _) => worked,
        };
        match self.kept(worked) {
            // Done, given back, or another claim's now: nothing more of it
            // is this runner's to write (F249).
            Ok(_) => {}
            Err(error) => {
                tracing::error!(job = %self.job.id, %error, "a job could not be worked; it is tried again later");
                give_back(&self.work.state, self.lease(), FAILED_INSIDE).await;
            }
        }
    }

    /// Ends every item that waits in the queue, its request first: an item
    /// that waited for a persona or its site was given a request, and that
    /// request ends with it, so that its result says what ended it instead
    /// of `202 running` for ever (F109).
    ///
    /// `own` holds what an item says instead of `reason`.
    async fn end_queued(
        &self,
        state: JobItemState,
        reason: &str,
        own: &HashMap<JobItemId, String>,
    ) -> Result<(), WorkError> {
        let mut waiting = Vec::new();
        for item in self.store().job_items().open(self.job.id).await? {
            if item.state != JobItemState::Queued {
                continue;
            }
            if item.request_id.is_some() {
                let reason = own.get(&item.id).map_or(reason, String::as_str);
                // One that was read after all is not ended with the others
                // (F393).
                if let Some(ItemEnd::Stored {
                    outcome, reason, ..
                }) = self.work.abandon(&item, reason, Next::Ends).await?
                {
                    self.finish_stored(item, outcome, reason.as_deref()).await?;
                    continue;
                }
            }
            waiting.push(item);
        }
        let items = self.store().job_items();
        items
            .end_queued(self.lease(), state, Some(reason), own, self.now())
            .await?;
        // One that was begun meanwhile is still open, and counted as it ends.
        // The others are ended whether or not that can be read.
        let open = items.open(self.job.id).await.unwrap_or_else(|error| {
            tracing::warn!(job = %self.job.id, %error, "the items that ended are counted as if none was begun meanwhile");
            Vec::new()
        });
        let open: HashSet<JobItemId> = open.iter().map(|item| item.id).collect();
        for item in waiting.iter().filter(|item| !open.contains(&item.id)) {
            self.count(item, state);
            let mut counted = self.counted.lock().unwrap_or_else(PoisonError::into_inner);
            counted.insert(item.id);
        }
        Ok(())
    }

    /// Ends a crawl that was cancelled or whose deadline came, and whose
    /// frontier cannot be saved: its pages as they stand in the store, and
    /// nothing of what it found since (F520).
    async fn end_unsaved_crawl(&mut self, ending: Ending) -> Result<(), WorkError> {
        let cancelled = ending == Ending::Cancelled;
        let (state, reason) = if cancelled {
            (JobItemState::Cancelled, CANCELLED)
        } else {
            (JobItemState::Failed, "expired: waiting")
        };
        self.end_stored_crawl(reason).await?;
        let mut own = HashMap::new();
        if !cancelled {
            let waits = self.store().job_items().waits(self.job.id).await?;
            own.extend(
                waits
                    .into_iter()
                    .map(|(item, waited_for)| (item, expired(Some(&waited_for), None))),
            );
        }
        self.end_queued(state, reason, &own).await?;
        for item in self.store().job_items().open(self.job.id).await? {
            // Begun by a worker that is gone, or it could not be put back.
            self.give_up(item, (state, None), reason.to_owned(), Next::Ends)
                .await?;
        }
        let forced = cancelled.then_some(JobState::Cancelled);
        let error = (!cancelled).then_some(reason);
        self.finalize_as(forced, error).await?;
        Ok(())
    }

    /// Fails everything that is left of a job for one reason.
    async fn fail_all(&mut self, reason: &str) -> Result<(), WorkError> {
        if self.job.kind == JobKind::Flow {
            // Its items are steps, and tell nothing of the request (F323):
            // none of them is ended as if it were one (F384).
            let open = self.store().job_items().open(self.job.id).await?;
            let request = open.iter().find_map(|item| item.request_id);
            let request = self.end_flow_request(request, reason, Next::Ends).await?;
            let end = (JobItemState::Failed, None);
            let ends = self.flow_over(open, request, end, reason);
            self.finish_items(&ends, Some(reason)).await?;
            self.finalize(Some(reason)).await?;
            return Ok(());
        }
        if self.job.kind == JobKind::Crawl {
            self.end_stored_crawl(reason).await?;
        }
        self.end_queued(JobItemState::Failed, reason, &HashMap::new())
            .await?;
        for item in self.store().job_items().open(self.job.id).await? {
            // Begun by a worker that is gone: its request ends with it.
            let end = (JobItemState::Failed, None);
            self.give_up(item, end, reason.to_owned(), Next::Ends)
                .await?;
        }
        self.finalize(Some(reason)).await?;
        Ok(())
    }

    // --- a batch ---------------------------------------------------------

    /// The personas of an item's report that are the site's visitors from
    /// now on.
    fn learn(known: &mut Vec<PersonaId>, report: &FetchReport, most: u32) -> bool {
        let before = known.clone();
        // Whoever was turned away is not waited for.
        for attempt in &report.attempts {
            if attempt.outcome.is_block() {
                known.retain(|persona| Some(*persona) != attempt.persona_id);
            }
        }
        if report.outcome.is_success()
            && let Some(persona) = &report.persona
        {
            known.retain(|known| *known != persona.id);
            known.push(persona.id);
        }
        let keep = usize::try_from(most.max(1)).unwrap_or(1);
        if known.len() > keep {
            known.drain(..known.len() - keep);
        }
        *known != before
    }

    #[allow(clippy::too_many_lines)] // One loop: start what may start, wait, take what came back.
    async fn batch(&mut self) -> Result<(), WorkError> {
        let job = self.job.id;
        let most = if self.work.session.is_some() || self.job.origin != JobOrigin::Api {
            1
        } else {
            self.job
                .spec
                .get("visitors")
                .and_then(Value::as_u64)
                .and_then(|visitors| u32::try_from(visitors).ok())
                .unwrap_or(1)
                .max(1)
        };
        let named = self.work.session.is_none() && self.job.origin == JobOrigin::Api;
        let mut visitors: HashMap<String, Vec<PersonaId>> =
            serde_json::from_value(self.store().jobs().visitors(job).await?).unwrap_or_default();
        let mut queues: BTreeMap<String, VecDeque<JobItem>> = BTreeMap::new();
        for mut item in self.store().job_items().open(job).await? {
            if item.state == JobItemState::Running {
                // Begun by a worker that is gone (this runner has just
                // claimed the job): it waits again under its request, and
                // a cancel or a deadline ends it with the others (F109).
                self.store()
                    .job_items()
                    .defer(self.lease(), item.id, item.not_before, None)
                    .await?;
                item.state = JobItemState::Queued;
            }
            queues
                .entry(item.site.clone().unwrap_or_default())
                .or_default()
                .push_back(item);
        }
        let waited_for = self
            .job
            .paused_reason
            .clone()
            .unwrap_or_else(|| "waiting".to_owned());
        // A site whose next item is not to be taken up yet is left alone.
        // Items that wait by themselves, and what for: the site's other
        // items go on meanwhile (F240). Whether an item waited by itself is
        // not kept, so one that a persona tried before may have waited for
        // what is its own: it waits by itself again, and the site's next
        // item is asked, and told so when the site waits too. What it waited
        // for is what it was told (F268); the job's own reason stands in for
        // one that was put off before that was written down.
        let mut told = self.store().job_items().waits(job).await?;
        let mut held: HashMap<String, Hold> = HashMap::new();
        let mut alone: Alone = HashMap::new();
        let now = self.waits_at();
        for (site, queue) in &queues {
            for item in queue {
                let Some(until) = item.not_before.filter(|until| *until > now) else {
                    continue;
                };
                let reason = told.get(&item.id).unwrap_or(&waited_for).clone();
                let attempts = self.work.attempts_of(item.request_id).await?;
                if let Some(wait) = AloneWait::of(reason.clone(), &attempts) {
                    alone.insert(item.id, wait);
                } else {
                    holds_again(&mut held, site, (until, reason), now);
                }
            }
        }
        let mut running: HashMap<String, u32> = HashMap::new();
        let mut set: JoinSet<Ended> = JoinSet::new();
        let stop = self.stop.subscribe();

        loop {
            if let Some(ending) = self.ending() {
                let mut own = HashMap::new();
                if ending == Ending::Expired {
                    for (site, item) in queues
                        .iter()
                        .flat_map(|(site, queue)| queue.iter().map(move |item| (site, item)))
                    {
                        let said = expired(told_to(&told, item), held.get(site));
                        own.insert(item.id, said);
                    }
                }
                let own = (&own, &told);
                let ending = (ending, None);
                return self.end_batch(ending, set, &mut visitors, most, own).await;
            }
            let now = self.now();
            let mut starved = false;
            'sites: for (site, queue) in &mut queues {
                loop {
                    let in_flight = running.get(site).copied().unwrap_or(0);
                    if in_flight >= most || queue.is_empty() {
                        break;
                    }
                    let waits = held.get(site).filter(|(until, _)| *until > now);
                    if waits.is_some_and(|wait| !is_spent(wait)) {
                        break;
                    }
                    // The first item in order that does not wait by itself;
                    // while the key's day is spent, of those it was counted
                    // on (F268).
                    let spent = waits.is_some();
                    let Some(next) = queue.iter().position(|item| {
                        !waits_alone(&alone, item, now) && (!spent || is_counted(item, now))
                    }) else {
                        break;
                    };
                    let Ok(place) = Arc::clone(&self.hub().in_flight).try_acquire_owned() else {
                        starved = true;
                        break 'sites;
                    };
                    let Some(item) = queue.remove(next) else {
                        break;
                    };
                    alone.remove(&item.id);
                    if !spent {
                        held.remove(site);
                    }
                    *running.entry(site.clone()).or_default() += 1;
                    let known = named.then(|| Visitors {
                        known: visitors.get(site).cloned().unwrap_or_default(),
                        max: most,
                    });
                    set.spawn(self.work.clone().item(
                        item,
                        site.clone(),
                        known,
                        stop.clone(),
                        place,
                        Tune::default(),
                    ));
                }
            }
            queues.retain(|_, queue| !queue.is_empty());

            // When to look again if nothing comes back first: when a held
            // site's time is up, or the first item of a site whose every
            // item waits by itself may go.
            // What it is told with it is what that first wait is for: a
            // held site's own, not that of an item of it that waits by
            // itself for longer or shorter (review of #109), but where the
            // key's day is spent: one that was counted goes before the day
            // turns (F268).
            let next = queues
                .iter()
                .filter(|(site, _)| running.get(*site).copied().unwrap_or(0) < most)
                .filter_map(|(site, queue)| match held.get(site) {
                    Some(wait) => {
                        let own = first_counted(&told, queue.iter(), now)
                            .filter(|(until, _)| is_spent(wait) && *until < wait.0);
                        Some(own.unwrap_or((wait.0, wait.1.as_str())))
                    }
                    None => alone_until(&alone, queue.iter(), now),
                })
                .min_by_key(|(until, _)| *until)
                .map(|(until, reason)| (until, reason.to_owned()));
            // A site left unseen for want of a place in flight may have
            // items to go now: the job is not given back for the others.
            if set.is_empty() && !starved {
                if queues.is_empty() {
                    self.finalize(None).await?;
                    return Ok(());
                }
                if let Some((until, reason)) = next
                    .as_ref()
                    .filter(|(until, _)| *until > later(now, self.work.hold()))
                {
                    // Everything left waits: the job is given back, with
                    // what the first of it waits for.
                    self.release(Some((*until, reason))).await?;
                    return Ok(());
                }
            }
            let wake = if starved {
                STARVED
            } else {
                next.map_or(Duration::from_hours(1), |(until, _)| {
                    kage_core::duration::between(now, until)
                })
            };
            let wake = self.or_deadline(wake);
            tokio::select! {
                Some(joined) = set.join_next(), if !set.is_empty() => {
                    let back = match joined {
                        Ok(ended) => {
                            if let Some(count) = running.get_mut(&ended.site) {
                                *count = count.saturating_sub(1);
                            }
                            let waits = (&mut held, &mut alone, &mut told);
                            self.item_back(ended, &mut queues, waits, &mut visitors, most).await
                        }
                        Err(error) => Err(error.into()),
                    };
                    // A lease taken over ends the batch at the top of the
                    // loop, with what is in the scheduler waited for (F249).
                    if let Err(error) = self.kept(back) {
                        // The job is given back, as when the server stops:
                        // the pages under way are finished first (F416).
                        let ending = (Ending::Shutdown, self.first_of(None, error));
                        let own = (&HashMap::new(), &told);
                        return self.end_batch(ending, set, &mut visitors, most, own).await;
                    }
                }
                () = self.told() => {}
                () = tokio::time::sleep(wake) => {}
            }
        }
    }

    /// Takes an item that came back while the job goes on.
    async fn item_back(
        &self,
        ended: Ended,
        queues: &mut BTreeMap<String, VecDeque<JobItem>>,
        (held, alone, told): (&mut HashMap<String, Hold>, &mut Alone, &mut Told),
        visitors: &mut HashMap<String, Vec<PersonaId>>,
        most: u32,
    ) -> Result<(), WorkError> {
        let Ended {
            mut item,
            site,
            end,
            since,
        } = ended;
        told.remove(&item.id);
        match end {
            ItemEnd::Finished(report) => {
                page_ended_on(held, &site);
                let page = PageEnd::of(&report, since);
                if let Some(queue) = queues.get_mut(&site) {
                    page_lifts_alone(alone, queue.iter_mut(), &page);
                }
                let others = queues.values_mut().flatten();
                page_lifts_alone(alone, others, &page.elsewhere());
                let known = visitors.entry(site).or_default();
                if Self::learn(known, &report, most) {
                    self.store()
                        .jobs()
                        .set_visitors(self.lease(), &json!(visitors))
                        .await?;
                }
                let state = if report.outcome.is_success() {
                    JobItemState::Succeeded
                } else {
                    JobItemState::Failed
                };
                let error = error_of(report.outcome, report.reason.as_deref());
                self.finish_item(item, state, Some(report.outcome), error)
                    .await?;
            }
            ItemEnd::Stored {
                outcome, reason, ..
            } => self.finish_stored(item, outcome, reason.as_deref()).await?,
            ItemEnd::Failed { error, outcome } => {
                // Its request, when it has one, ends with it (F109).
                let end = (JobItemState::Failed, outcome);
                self.give_up(item, end, error, Next::Asks).await?;
            }
            ItemEnd::Deferred {
                reason,
                until,
                alone: own,
            } => {
                let until = until.unwrap_or_else(|| later(self.now(), default_wait(&reason)));
                self.defer(item.id, Some((until, &reason))).await?;
                item.state = JobItemState::Queued;
                item.not_before = Some(until);
                told.insert(item.id, reason.clone());
                // Its retry waits for a persona the site's other items need
                // not wait for (the end of the visit of the one that tried
                // it): they go on, it keeps its place and goes once its
                // time comes (F240). With nobody known to have tried it,
                // it waits with its site, as when the job is taken up.
                let attempts = if own {
                    self.work.attempts_of(item.request_id).await?
                } else {
                    Vec::new()
                };
                match AloneWait::of(reason.clone(), &attempts) {
                    Some(wait) => {
                        alone.insert(item.id, wait);
                    }
                    None => {
                        held.insert(site.clone(), (until, reason));
                    }
                }
                put_back(queues.entry(site).or_default(), item, |item| item.seq);
            }
            ItemEnd::Stopped => {
                // Nobody asked it to stop yet: it waits its turn again.
                self.defer(item.id, None).await?;
                item.state = JobItemState::Queued;
                put_back(queues.entry(site).or_default(), item, |item| item.seq);
            }
        }
        Ok(())
    }

    /// What the job is given back for once its pages under way are finished:
    /// the first of what failed. Each is logged as it comes (F416).
    fn first_of(&self, failed: Option<WorkError>, error: WorkError) -> Option<WorkError> {
        tracing::warn!(job = %self.job.id, %error, "a job is given back once its pages under way are finished");
        failed.or(Some(error))
    }

    /// Stops working a batch: what waits is ended or left as the reason
    /// says, what is in the scheduler comes back, and the job is ended or
    /// given back. With an error in `failed` it is given back for that.
    #[allow(clippy::too_many_lines)] // One match: how each item that comes back ends.
    async fn end_batch(
        &mut self,
        (mut ending, mut failed): (Ending, Option<WorkError>),
        mut set: JoinSet<Ended>,
        visitors: &mut HashMap<String, Vec<PersonaId>>,
        most: u32,
        (own, told): (&HashMap<JobItemId, String>, &Told),
    ) -> Result<(), WorkError> {
        let _ = self.stop.send(true);
        let lease = self.lease();
        let (state, reason) = match ending {
            Ending::Cancelled => (JobItemState::Cancelled, "cancelled"),
            // What each waited for is in `own`.
            Ending::Expired => (JobItemState::Failed, "expired: waiting"),
            Ending::Shutdown | Ending::Lost => (JobItemState::Queued, ""),
        };
        // A lease taken over while the batch ends turns the end into a
        // lost one: what is left is waited for and nothing more is written
        // (F249).
        // What could not be written gives the job back once every page under
        // way is back: it is finished and kept, never cut (F391).
        if matches!(ending, Ending::Cancelled | Ending::Expired) {
            match self.kept(self.end_queued(state, reason, own).await) {
                Ok(Some(())) => {}
                Ok(None) => ending = Ending::Lost,
                Err(error) => failed = self.first_of(failed, error),
            }
        }
        while let Some(joined) = set.join_next().await {
            let Ended {
                item, site, end, ..
            } = match joined {
                Ok(ended) => ended,
                Err(error) => {
                    failed = self.first_of(failed, error.into());
                    continue;
                }
            };
            let written: Result<(), WorkError> = async {
                match (ending, end) {
                    // Not this runner's job any more: whoever has it finds the
                    // item as it stands and takes it up.
                    (Ending::Lost, _) => {}
                    (_, ItemEnd::Finished(report)) => {
                        if Self::learn(visitors.entry(site).or_default(), &report, most) {
                            self.store()
                                .jobs()
                                .set_visitors(lease, &json!(visitors))
                                .await?;
                        }
                        let done = if report.outcome.is_success() {
                            JobItemState::Succeeded
                        } else {
                            JobItemState::Failed
                        };
                        let error = error_of(report.outcome, report.reason.as_deref());
                        self.finish_item(item, done, Some(report.outcome), error)
                            .await?;
                    }
                    // It was only just begun, and its request was ended with
                    // what waited, above (F393).
                    (
                        Ending::Cancelled | Ending::Expired,
                        ItemEnd::Stored {
                            outcome: Outcome::ProviderError,
                            reason: Some(said),
                            ..
                        },
                    ) if is_its_jobs(&said) => {
                        self.finish_item(item, state, None, Some(said)).await?;
                    }
                    (
                        _,
                        ItemEnd::Stored {
                            outcome, reason, ..
                        },
                    ) => self.finish_stored(item, outcome, reason.as_deref()).await?,
                    (_, ItemEnd::Failed { error, outcome }) => {
                        let end = (JobItemState::Failed, outcome);
                        self.give_up(item, end, error, Next::after(ending)).await?;
                    }
                    (Ending::Shutdown, ItemEnd::Deferred { until, reason, .. }) => {
                        // Told no time, it goes again at once: it waits for
                        // nothing.
                        let wait = until.map(|until| (until, reason.as_str()));
                        self.defer(item.id, wait).await?;
                    }
                    (Ending::Shutdown, ItemEnd::Stopped) => {
                        let wait = self.its_turn(told.get(&item.id));
                        self.defer(item.id, wait).await?;
                    }
                    (Ending::Expired, end @ (ItemEnd::Deferred { .. } | ItemEnd::Stopped)) => {
                        let said = expired_in_flight(&end, told.get(&item.id));
                        let id = item.id;
                        let end = (state, None);
                        let ended = self.give_up(item, end, said.clone(), Next::Ends).await;
                        if matches!(&ended, Err(error) if !error.is_lease_lost()) {
                            self.still_waits(id, &said).await;
                        }
                        ended?;
                    }
                    (Ending::Cancelled, ItemEnd::Deferred { .. } | ItemEnd::Stopped) => {
                        let said = reason.to_owned();
                        self.give_up(item, (state, None), said, Next::Ends).await?;
                    }
                }
                Ok(())
            }
            .await;
            match self.kept(written) {
                Ok(Some(())) => {}
                Ok(None) => ending = Ending::Lost,
                Err(error) => failed = self.first_of(failed, error),
            }
        }
        if let Some(error) = failed.filter(|_| ending != Ending::Lost) {
            return Err(error);
        }
        let done = match ending {
            Ending::Cancelled | Ending::Expired => self.finalize(None).await,
            Ending::Shutdown => self.release(None).await,
            Ending::Lost => Ok(()),
        };
        self.kept(done.map_err(WorkError::from))?;
        Ok(())
    }

    // --- a flow ----------------------------------------------------------

    /// Runs the flow of a job once: every check again under the policies
    /// in force, then one browser attempt (and its retries).
    async fn flow_unit(
        work: Work,
        spec: Value,
        request: Option<RequestId>,
        first: JobItemId,
        (stop, cancel): (Stop, Stop),
    ) -> (RequestId, Vec<Option<StepKeep>>, ItemEnd) {
        let failed = |error: &str| ItemEnd::Failed {
            error: error.to_owned(),
            outcome: None,
        };
        let id = request.unwrap_or_default();
        let Ok(JobRequest::Flow(flow)) = stored_request(&spec) else {
            return (id, Vec::new(), failed(ErrorCode::ValidationFailed.as_str()));
        };
        let flow: FlowJob = *flow;
        let policies = work.state.policies().current();
        let checks = Checks {
            config: work.state.config(),
            policies: &policies,
            resolver: work.state.resolver(),
            key: work.key.id,
        };
        let mut planned = match plan_flow(&flow, checks).await {
            Ok(planned) => planned,
            Err(error) => return (id, Vec::new(), failed(error.code().as_str())),
        };
        let keeps = planned.keeps.clone();
        let earlier = match work.earlier(request).await {
            Ok(Ok(earlier)) => earlier,
            Ok(Err(end)) => return (id, keeps, end),
            Err(error) => return (id, keeps, store_end(&error)),
        };
        if let Err(end) = work.pin(&mut planned.planned).await {
            return (id, keeps, end);
        }
        if earlier.is_none()
            && let Err(end) = work.spend_page().await
        {
            return (id, keeps, end);
        }
        // A flow is one request of each of its sites to their daily caps.
        let counts_on: BTreeSet<String> = gotos_of(&planned.planned)
            .filter_map(|page| site_of(&page))
            .collect();
        // The flow's request is written on its first open item, so that it
        // is found again when the job changes hands.
        if let Err(error) = work
            .state
            .store()
            .job_items()
            .start(work.lease(), first, Some(id), work.now())
            .await
        {
            return (id, keeps, store_end(&error));
        }
        let order = FetchOrder {
            priority: Priority::Job,
            api_key: Some(work.key.id),
            job: Some(work.job),
            spec,
            patience: Some(work.patience()),
            ..planned.planned.order
        };
        let end = work
            .fetch(
                (id, request.is_some()),
                order,
                earlier,
                (stop, Some(cancel)),
                &Vec::from_iter(counts_on),
            )
            .await;
        (id, keeps, end)
    }

    #[allow(clippy::too_many_lines)] // One flow from its stored steps to its written items.
    async fn flow(&mut self) -> Result<(), WorkError> {
        let job = self.job.id;
        // A worker that went away in the middle of a wait gave the job back
        // with no reason: its items have it (F268).
        if self.job.paused_reason.is_none() {
            let told = self.store().job_items().waits(job).await?;
            self.job.paused_reason = told.into_values().next();
        }
        loop {
            let open = self.store().job_items().open(job).await?;
            let Some(first) = open.first() else {
                self.finalize(None).await?;
                return Ok(());
            };
            if let Some(ending) = self.ending() {
                // Begun by a worker that is gone: its request ends with it.
                let request = open.iter().find_map(|item| item.request_id);
                return self.end_flow(ending, open, request).await;
            }
            // Not before what it was told to wait for is over.
            let now = self.now();
            if let Some(until) = first.not_before.filter(|until| *until > now) {
                if until > later(now, self.work.hold()) {
                    let reason = self.job.paused_reason.clone();
                    self.release(Some((until, reason.as_deref().unwrap_or("waiting"))))
                        .await?;
                    return Ok(());
                }
                self.wait_until(until).await;
                continue;
            }
            let request = open.iter().find_map(|item| item.request_id);
            // A cancel stops the flow at the step under way (F175); a
            // server that stops, or a deadline, lets a flow under way end.
            let (cancel, cancelled) = watch::channel(false);
            let unit = Self::flow_unit(
                self.work.clone(),
                self.job.spec.clone(),
                request,
                first.id,
                (self.stop.subscribe(), cancelled),
            );
            tokio::pin!(unit);
            let deadline = tokio::time::sleep(self.or_deadline(Duration::MAX));
            tokio::pin!(deadline);
            let mut over = false;
            let (request, keeps, end) = loop {
                tokio::select! {
                    done = &mut unit => break done,
                    () = &mut deadline, if !over => {
                        // As when the server stops: a flow that waits for a
                        // persona comes back, one under way ends.
                        over = true;
                        let _ = self.stop.send(true);
                    }
                    () = self.told() => {
                        if let Some(ending) = self.ending() {
                            // What waits for a persona comes back.
                            let _ = self.stop.send(true);
                            if ending == Ending::Cancelled {
                                cancel.send_replace(true);
                            }
                        }
                    }
                }
            };
            match end {
                ItemEnd::Finished(report) => {
                    // A runner that lost the job while the flow ran stores
                    // nothing of what it captured (F518).
                    if self.is_taken_over().await {
                        return Ok(());
                    }
                    self.write_flow(open, &report, &keeps).await?;
                    self.finalize(None).await?;
                    return Ok(());
                }
                ItemEnd::Stored {
                    outcome, reason, ..
                } => {
                    let ends = self.flow_ran(open, request, outcome, reason.as_deref());
                    self.finish_items(&ends, None).await?;
                    self.finalize(None).await?;
                    return Ok(());
                }
                ItemEnd::Failed { error, outcome } => {
                    // Its request, when it was written, ends with it (F361).
                    let request = self
                        .end_flow_request(Some(request), &error, Next::Asks)
                        .await?;
                    // One that ran did not fail for what it cannot be run
                    // again for (F393).
                    let why = match &request {
                        FlowRequest::Ran(..) => None,
                        _ => Some(error.as_str()),
                    };
                    let end = (JobItemState::Failed, outcome);
                    let ends = self.flow_over(open, request, end, &error);
                    self.finish_items(&ends, why).await?;
                    self.finalize(why).await?;
                    return Ok(());
                }
                // A flow is one unit: it waits whole, however it waits.
                ItemEnd::Deferred { reason, until, .. } => {
                    let until = until.unwrap_or_else(|| later(self.now(), default_wait(&reason)));
                    for item in &open {
                        self.defer(item.id, Some((until, &reason))).await?;
                    }
                    if until > later(self.now(), self.work.hold()) {
                        self.release(Some((until, &reason))).await?;
                        return Ok(());
                    }
                    self.job.paused_reason = Some(reason);
                }
                ItemEnd::Stopped => {
                    let ending = self.ending().unwrap_or(Ending::Shutdown);
                    return self.end_flow(ending, open, Some(request)).await;
                }
            }
        }
    }

    /// Whether another claim holds the job by now, as the store says when it is
    /// asked to renew the lease. Where that cannot be asked, the next write
    /// under the lease says it.
    async fn is_taken_over(&self) -> bool {
        let until = later(self.now(), self.work.state.config().jobs.lease.get());
        let renewed = self.store().jobs().renew(self.lease(), until, LOOK).await;
        matches!(renewed, Ok(None))
    }

    /// Stops working a flow before it ran, or after it was taken out of
    /// the scheduler's queue.
    async fn end_flow(
        &mut self,
        ending: Ending,
        open: Vec<JobItem>,
        request: Option<RequestId>,
    ) -> Result<(), WorkError> {
        let waited_for = self.job.paused_reason.as_deref().unwrap_or("waiting");
        let expired = format!("expired: {waited_for}");
        let (state, reason) = match ending {
            Ending::Lost => return Ok(()),
            Ending::Shutdown => {
                let wait = self.its_turn(self.job.paused_reason.as_ref());
                for item in &open {
                    self.defer(item.id, wait).await?;
                }
                return Ok(self.release(None).await?);
            }
            Ending::Cancelled => (JobItemState::Cancelled, "cancelled"),
            Ending::Expired => (JobItemState::Failed, expired.as_str()),
        };
        let request = self.end_flow_request(request, reason, Next::Ends).await?;
        let ends = self.flow_over(open, request, (state, None), reason);
        self.finish_items(&ends, None).await?;
        self.finalize(None).await?;
        Ok(())
    }

    /// The items of a flow that is over without having ended by itself, each
    /// with the same end. The last one is the flow's own request, as in a
    /// flow that ran, when `request` says that it was written (F385). A flow
    /// that ran after all ends as it ran (F393).
    fn flow_over(
        &self,
        open: Vec<JobItem>,
        request: FlowRequest,
        (state, outcome): (JobItemState, Option<Outcome>),
        why: &str,
    ) -> Vec<JobItem> {
        let request = match request {
            FlowRequest::Unwritten => None,
            FlowRequest::Over(request) => Some(request),
            FlowRequest::Ran(request, outcome, reason) => {
                return self.flow_ran(open, request, outcome, reason.as_deref());
            }
        };
        let last = open.len().saturating_sub(1);
        let ends = open.into_iter().enumerate().map(|(index, mut item)| {
            item.request_id = request.filter(|_| index == last);
            self.over(item, state, outcome, Some(why.to_owned()))
        });
        ends.collect()
    }

    /// The items of a flow whose own result was stored and whose steps were
    /// not written: what they did is not known any more.
    fn flow_ran(
        &self,
        open: Vec<JobItem>,
        request: RequestId,
        outcome: Outcome,
        reason: Option<&str>,
    ) -> Vec<JobItem> {
        let last = open.len().saturating_sub(1);
        let ends = open.into_iter().enumerate().map(|(index, mut item)| {
            if index == last {
                item.request_id = Some(request);
                let state = if outcome.is_success() {
                    JobItemState::Succeeded
                } else {
                    JobItemState::Failed
                };
                self.over(item, state, Some(outcome), error_of(outcome, reason))
            } else {
                item.request_id = None;
                let why = INTERRUPTED.to_owned();
                self.over(item, JobItemState::Failed, None, Some(why))
            }
        });
        ends.collect()
    }

    /// Ends the request of a flow that is not run any more, when it was
    /// written and has no result: with the plan of the flow's steps, or what
    /// is stored of them when it cannot be planned any more (F361), so that
    /// the sites they name, counted when its attempts began, are told from
    /// those it was led to (F317, F323). Returns what became of it.
    ///
    /// # Errors
    ///
    /// As [`Work::not_ended`]: the job is not ended then, since nobody would
    /// end the request after it, and its next claim tries again (F383).
    async fn end_flow_request(
        &self,
        request: Option<RequestId>,
        reason: &str,
        next: Next,
    ) -> Result<FlowRequest, WorkError> {
        let Some(request) = request else {
            return Ok(FlowRequest::Unwritten);
        };
        let mut over = self.flow_request_ends(request, reason).await;
        if matches!(&over, Err(error) if error.is_record_conflict()) {
            // As in [`Work::abandon`].
            over = self.flow_request_ends(request, reason).await;
        }
        match over {
            Ok(over) => Ok(over),
            Err(error) => {
                self.work.not_ended(request, error, next)?;
                Ok(FlowRequest::Over(request))
            }
        }
    }

    /// Does what [`Self::end_flow_request`] says.
    async fn flow_request_ends(
        &self,
        request: RequestId,
        reason: &str,
    ) -> Result<FlowRequest, SchedulerError> {
        let Some(record) = self.store().requests().get(request).await? else {
            return Ok(FlowRequest::Unwritten);
        };
        let acted = self.store().requests().acted_at(request).await?;
        if let Some(result) = self.store().results().get_by_request(request).await? {
            // One that Kage could not run has a result as well.
            let ran = result.outcome != Outcome::ProviderError
                || acted.is_some()
                || !self.work.attempts_of(Some(request)).await?.is_empty();
            return Ok(match came_to(result, reason).filter(|_| ran) {
                Some(ItemEnd::Stored {
                    outcome, reason, ..
                }) => FlowRequest::Ran(request, outcome, reason),
                _ => FlowRequest::Over(request),
            });
        }
        let policies = self.work.state.policies().current();
        let checks = Checks {
            config: self.work.state.config(),
            policies: &policies,
            resolver: self.work.state.resolver(),
            key: self.work.key.id,
        };
        let order = match stored_request(&self.job.spec) {
            Ok(JobRequest::Flow(flow)) => match plan_flow(&flow, checks).await {
                Ok(planned) => Some(planned.planned.order),
                Err(_) => flow_as_stored(&flow, &record, &policies.pacing),
            },
            // Its steps cannot be read any more: under its address alone. A
            // site they name is then taken for one it was led to.
            _ => url::Url::parse(&record.url).ok().map(|url| FetchOrder {
                level: record.level,
                ..FetchOrder::get(url, Priority::Job)
            }),
        };
        let Some(order) = order else {
            return Ok(FlowRequest::Over(request));
        };
        let earlier = self.store().attempts().list_for_request(request).await?;
        let order = FetchOrder {
            priority: Priority::Job,
            api_key: Some(self.work.key.id),
            job: Some(self.job.id),
            spec: self.job.spec.clone(),
            ..order
        };
        let pipeline = &self.work.engine.pipeline;
        // That it clicked or typed matters more to its caller than what kept
        // Kage from going on, and so does what stopped the attempt it did it
        // in: only who ended the job knows (D63).
        if let Some(acted) = acted.filter(|_| ![CANCELLED, KEY_DISABLED].contains(&reason)) {
            let report =
                caught(pipeline.abandon_acted(request, order, earlier, acted, self.lease()))
                    .await??;
            return Ok(FlowRequest::Ran(request, report.outcome, report.reason));
        }
        caught(pipeline.abandon(request, order, earlier, reason, self.lease())).await??;
        Ok(FlowRequest::Over(request))
    }

    /// Writes the items of a flow that is over: its steps as they ran,
    /// each capture as a result of its own, and the page it ended on. The
    /// captures are kept first and the items end in one write: until then
    /// the first names the flow's request, by whose result a claim that
    /// finds them open knows that the flow ran (F374).
    async fn write_flow(
        &self,
        open: Vec<JobItem>,
        report: &FetchReport,
        keeps: &[Option<StepKeep>],
    ) -> Result<(), WorkError> {
        let run = report.last.as_ref().and_then(|last| last.flow.as_ref());
        // The level the flow ran at, as its stored request names it.
        let level = match stored_request(&self.job.spec) {
            Ok(JobRequest::Flow(flow)) => flow.level.and_then(Level::from_number),
            _ => None,
        }
        .unwrap_or(Level::Human);
        let mut ends = Vec::with_capacity(open.len());
        for mut item in open {
            let is_last = item.input.get("final").and_then(Value::as_bool) == Some(true);
            if is_last {
                item.request_id = Some(report.request);
                let state = if report.outcome.is_success() {
                    JobItemState::Succeeded
                } else {
                    JobItemState::Failed
                };
                let error = error_of(report.outcome, report.reason.as_deref());
                ends.push(self.over(item, state, Some(report.outcome), error));
                continue;
            }
            // The flow's own request, which its first open item carried
            // while the flow ran, is the last item's: a step names a
            // request only when it captured the page.
            item.request_id = None;
            let index = usize::try_from(item.seq).unwrap_or(usize::MAX);
            let step = run.and_then(|run| {
                run.steps
                    .iter()
                    .find(|step| usize::try_from(step.index).ok() == Some(index))
            });
            let Some(step) = step else {
                // The flow ended before this step, or never ran.
                let why = if run.is_some() {
                    "not_run".to_owned()
                } else {
                    report
                        .reason
                        .clone()
                        .unwrap_or_else(|| report.outcome.as_str().to_owned())
                };
                ends.push(self.over(item, JobItemState::Failed, None, Some(why)));
                continue;
            };
            item.output = Some(json!({
                "ok": step.ok,
                "duration_ms": step.duration_ms,
                "paced_ms": step.paced_ms,
                "error": step.error,
                "opened_tabs": step.opened_tabs,
            }));
            let mut outcome = None;
            if let Some(page) = step.capture.as_deref() {
                let kept = keeps.get(index).copied().flatten().unwrap_or_default();
                let kept = self
                    .work
                    .engine
                    .pipeline
                    .keep_capture(Capture {
                        page,
                        keep: kept.keep,
                        extract: kept.extract,
                        api_key: Some(self.work.key.id),
                        job: Some(self.job.id),
                        lease: Some(self.lease()),
                        session: self.work.session.clone(),
                        persona: report.persona.clone(),
                        level,
                        spec: json!({
                            "flow": report.request,
                            "step": index,
                            "action": step.action,
                            "include": item.input.get("include"),
                        }),
                    })
                    .await?;
                item.request_id = Some(kept.request);
                outcome = Some(kept.outcome);
            }
            let state = if step.ok {
                JobItemState::Succeeded
            } else {
                JobItemState::Failed
            };
            let error = step.error.clone().filter(|_| !step.ok);
            ends.push(self.over(item, state, outcome, error));
        }
        Ok(self.finish_items(&ends, None).await?)
    }
}

/// The run of a job that was just claimed. The job is this server's from this
/// call on, before the run begins: no later claim takes it (F407).
fn take_up(
    (state, engine): (&ApiState, &EngineParts),
    (job, token): (Job, Uuid),
    stopping: &watch::Receiver<bool>,
) -> impl Future<Output = ()> + Send + use<> {
    let worked = Worked::new(state, job.id);
    run_job(
        state.clone(),
        engine.clone(),
        (job, token, worked),
        stopping.clone(),
    )
}

/// The session `spec` names, a job's or a fetch's.
fn session_of(spec: &Value) -> Option<SessionId> {
    let session = spec.get("session_id")?.as_str()?;
    SessionId::new(session).ok()
}

/// Works one claimed job to its end, or until it is given back. `token`
/// is the claim's: the job is held under it (F249).
async fn run_job(
    state: ApiState,
    engine: EngineParts,
    (job, token, worked): (Job, Uuid, Worked),
    stopping: watch::Receiver<bool>,
) {
    let id = job.id;
    let Ok(Some(key)) = state.store().api_keys().get(job.api_key_id).await else {
        // Without its key nothing of the job can be fetched; it is looked
        // at again later.
        give_back(&state, Lease::new(id, token), Duration::from_mins(1)).await;
        return;
    };
    let key = Arc::new(key);
    let session = session_of(&job.spec);
    let work = Work {
        state: state.clone(),
        engine,
        job: id,
        token,
        key: Arc::clone(&key),
        session,
        made: job.created_at,
        under_way: Arc::default(),
        fallen: Arc::new(AtomicBool::new(job.lost_leases > 0)),
        key_off: Arc::default(),
    };
    // What the row said when it was claimed holds from the first moment:
    // a paused job is claimed for its cancel, and must not be given back
    // as paused before the first renewal of its lease has read it.
    let (signal_tx, signal) = watch::channel(if job.cancel_requested {
        Signal::Cancel
    } else {
        Signal::Run
    });
    let lost = job.lost_leases;
    // Nothing of a job that is cancelled or past its deadline is fetched any
    // more: it ends as that, unless that takes as many workers down again.
    let now = state.clock().now();
    let ends = job.cancel_requested || job.deadline.is_some_and(|deadline| deadline <= now);
    let most = Job::MAX_LOST_LEASES * if ends { 2 } else { 1 };
    let over = if !key.is_active() {
        Some(KEY_DISABLED)
    } else if lost >= most {
        tracing::error!(job = %id, lost, "a job lost its worker again and again, and none of its items ended in between: it is ended");
        Some(WORKER_LOST)
    } else {
        if lost > 0 {
            tracing::warn!(job = %id, lost, "a job is taken up that lost its worker and has ended no item since");
        }
        None
    };
    let lease = hold_lease(&work, signal_tx, &worked, stopping.clone());
    let mut runner = Runner::new(work, job, (signal, stopping));
    if let Some(reason) = over {
        let ended = runner.fail_all(reason).await;
        if let Err(error) = runner.kept(ended) {
            tracing::warn!(job = %id, reason, %error, "a job that is worked no more could not be ended; it is tried again later");
            // Nothing but the database kept it from its end.
            let wait = if error.is_store_away() {
                AGAIN.1
            } else {
                FAILED_INSIDE
            };
            give_back(&state, runner.lease(), wait).await;
        }
    } else {
        Box::pin(runner.run()).await;
    }
    drop(lease);
}

/// What the worker knows of the jobs that lost a worker (F449).
#[derive(Default)]
struct Fallen {
    /// Those it took up and still works.
    worked: Vec<JobId>,
    /// Those the log named as waited for, until none of `worked` is left.
    said: HashSet<JobId>,
}

impl Fallen {
    /// Tells the runners whether a job that lost a worker is kept waiting by
    /// those that are worked, and the log for which: until an item of that one
    /// has ended the others stand still, whatever their state says. Only a
    /// server that works one of them keeps any waiting.
    async fn look(&mut self, state: &ApiState) {
        let hub = state.jobs();
        let worked = hub.worked();
        self.worked.retain(|job| worked.contains(job));
        if self.worked.is_empty() || state.store().fenced() {
            self.said.clear();
            hub.keeps_waiting(false);
            return;
        }
        let now = crate::stored(state.clock().now());
        match state.store().jobs().held_back(now, &worked).await {
            Ok(Some((job, others))) => {
                hub.keeps_waiting(true);
                if others > 0 && self.said.insert(job) {
                    tracing::warn!(%job, waiting = others, "jobs that lost their worker wait for one that the next lost worker ends: it is worked without them until an item of it has ended");
                }
            }
            Ok(None) => hub.keeps_waiting(false),
            Err(error) => {
                tracing::debug!(%error, "whether jobs wait for another could not be read");
            }
        }
    }
}

/// Claims jobs nobody works, and gives each to one of `runners`, until
/// `stopping` says so.
async fn claim_jobs(
    state: &ApiState,
    engine: &EngineParts,
    stopping: &watch::Receiver<bool>,
    runners: &mut JoinSet<()>,
) {
    let config = state.config().jobs;
    let most = usize::try_from(config.max_running).unwrap_or(usize::MAX);
    let mut fallen = Fallen::default();
    let mut told = stopping.clone();
    while !*stopping.borrow() {
        while runners.try_join_next().is_some() {}
        // A server that may no longer hold its database's lock claims
        // nothing (QA round four lock-01).
        let fenced = state.store().fenced();
        let free = most.saturating_sub(runners.len());
        let mut taken_up = Vec::new();
        if free > 0 && !fenced {
            let now = state.clock().now();
            // Every claim is a lease of its own: its token is new, so that
            // a runner whose lease another claim took (this server's too)
            // writes nothing more of the job (F249).
            let token = Uuid::now_v7();
            let claimed = state
                .store()
                .jobs()
                .claim(
                    token,
                    crate::stored(now),
                    later(now, config.lease.get()),
                    u32::try_from(free).unwrap_or(u32::MAX),
                    &state.jobs().worked(),
                )
                .await;
            match claimed {
                Ok(jobs) => {
                    for job in jobs {
                        tracing::debug!(job = %job.id, kind = job.kind.as_str(), "a job is taken up");
                        if job.lost_leases > 0 {
                            fallen.worked.push(job.id);
                        }
                        taken_up.push(take_up((state, engine), (job, token), stopping));
                    }
                }
                Err(error) => tracing::warn!(%error, "jobs could not be claimed"),
            }
        }
        // Said before the first of them asks for a page, but none waits long
        // for that: `jobs` may be locked.
        let _ = tokio::time::timeout(LOOK, fallen.look(state)).await;
        for run in taken_up {
            runners.spawn(run);
        }
        // A job that was cancelled, whose key was disabled (F519), or whose
        // deadline came, while nobody
        // worked it (queued behind the limit, or paused) is ended now,
        // whatever the limit says: it fetches nothing more, and its end is
        // not to wait for a slot that a job of hours holds (F109, F321).
        let now = state.clock().now();
        let token = Uuid::now_v7();
        let over = if fenced || *stopping.borrow() {
            Ok(Vec::new())
        } else {
            state
                .store()
                .jobs()
                .claim_over(
                    token,
                    crate::stored(now),
                    later(now, config.lease.get()),
                    OVER_AT_ONCE,
                    &state.jobs().worked(),
                )
                .await
        };
        match over {
            Ok(jobs) => {
                for job in jobs {
                    tracing::debug!(job = %job.id, kind = job.kind.as_str(), "a job that is over is taken up to end it");
                    runners.spawn(take_up((state, engine), (job, token), stopping));
                }
            }
            Err(error) => tracing::warn!(%error, "jobs that are over could not be claimed"),
        }
        tokio::select! {
            Ok(()) = told.changed() => {}
            () = state.jobs().work.notified() => {}
            () = tokio::time::sleep(config.poll_interval.get()) => {}
            Some(_) = runners.join_next(), if !runners.is_empty() => {}
        }
    }
}

/// Runs the job worker until `shutdown` resolves: claims jobs nobody
/// works and gives each to a runner. Without a fetch engine (no proxy
/// pool) nothing is claimed.
pub async fn run_worker(state: ApiState, shutdown: impl Future<Output = ()> + Send) {
    let Some(engine) = state.engine().cloned() else {
        shutdown.await;
        return;
    };
    let (stopping_tx, stopping) = watch::channel(false);
    let mut runners: JoinSet<()> = JoinSet::new();
    tracing::info!(worker = %state.jobs().worker, "the job worker is running");
    tokio::join!(
        biased;
        // The runners are told as the signal comes, not once a claim that
        // waits for the database has come back (F504).
        async {
            shutdown.await;
            let _ = stopping_tx.send(true);
        },
        claim_jobs(&state, &engine, &stopping, &mut runners),
    );
    // The runners take what waits out of the scheduler. The pages that
    // are being read are finished first, whoever they are for (an item, a
    // page of a crawl, a fetch that is carried on, a caller that still
    // waits): a page that is cut is asked for again after the restart, and
    // the site sees it twice. What outlasts `jobs.wind_down` is cut, and
    // written down as cut (follow-up F39).
    // A server that may have lost its database's lock cuts them at once
    // (lock-02).
    let bound = if state.stops_at_once() {
        Duration::ZERO
    } else {
        state.config().jobs.wind_down.get()
    };
    engine.pipeline.wind_down(bound).await;
    // Then the runners and the carried fetches write back what they came
    // to and give their jobs back.
    let written_back = tokio::time::timeout(WRITE_BACK, async {
        while runners.join_next().await.is_some() {}
        state.jobs().carried_back().await;
    })
    .await;
    if written_back.is_err() {
        tracing::warn!(
            "some jobs were still being worked when the server stopped; their leases run out"
        );
    }
}

/// Carries a synchronous fetch that outlasted its wall time on as a job
/// (spec §8.4): a batch of one item under the fetch's own request, held
/// by this server while the fetch runs. Returns the job's id. When the
/// server stops meanwhile, the job is taken up again under the same
/// request after the restart. The job is in the fetch's session, so that
/// whoever takes it up sends the session's persona (F514). `site` is the
/// page's, and `counts_on` the sites whose day its attempts are of the key's.
///
/// # Errors
///
/// Fails when the job cannot be stored.
pub(crate) async fn carry_on(
    state: &ApiState,
    key: &Arc<ApiKey>,
    running: Running,
    spec: Value,
    (site, counts_on): (String, Vec<String>),
) -> Result<JobId, StoreError> {
    let now = crate::stored(state.clock().now());
    let config = state.config().jobs;
    let request = running.request;
    let mut said = json!({ "type": "batch", "item_count": 1 });
    if let Some(session) = session_of(&spec) {
        said["session_id"] = json!(session.as_str());
    }
    let job = Job {
        id: JobId::new(),
        api_key_id: key.id,
        kind: JobKind::Batch,
        state: JobState::Running,
        spec: said,
        idempotency_key: None,
        idempotency_hash: None,
        idempotency_until: None,
        origin: JobOrigin::SyncOverflow,
        webhook_url: None,
        webhook_secret: None,
        items_total: 1,
        items_succeeded: 0,
        items_failed: 0,
        items_cancelled: 0,
        lost_leases: 0,
        cancel_requested: false,
        error: None,
        deadline: Some(later(now, config.max_age.get())),
        paused_until: None,
        paused_reason: None,
        created_at: now,
        started_at: Some(now),
        finished_at: None,
    };
    let item = JobItem {
        id: JobItemId::new(),
        job_id: job.id,
        seq: 0,
        state: JobItemState::Running,
        input: spec,
        site: Some(site.clone()),
        request_id: Some(request),
        outcome: None,
        output: None,
        error: None,
        not_before: None,
        claims: 1,
        created_at: now,
        started_at: Some(now),
        finished_at: None,
    };
    // Before it is written: a claim that waits for the same table is then
    // told of it as well (F407).
    let worked = Worked::new(state, job.id);
    // The carried job's lease is new, as every claim's is (F249). The
    // request is made the job's with it, in one transaction (review of
    // #113).
    let token = Uuid::now_v7();
    state
        .store()
        .jobs()
        .create_leased(
            &job,
            std::slice::from_ref(&item),
            now,
            token,
            later(now, config.lease.get()),
        )
        .await?;

    let id = job.id;
    // Counted before the task begins: a server that stops in between
    // waits for it all the same.
    state
        .jobs()
        .carried
        .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    let counted = Carried(state.clone());
    let held = (job, token, worked);
    let carrying = carried(
        state.clone(),
        Arc::clone(key),
        held,
        item,
        running,
        counts_on,
    );
    tokio::spawn(async move {
        carrying.await;
        drop(counted);
    });
    Ok(id)
}

/// Waits for a fetch that is carried on as a job, and takes it out of the
/// scheduler's queue when the job's signal says it was cancelled (F109) and
/// when the job's deadline comes, in `left` (F322), also when nobody is left
/// to signal it. An attempt that is under way is finished.
async fn wait_or_cancel<T>(
    waiting: impl Future<Output = T>,
    cancel: impl Fn(),
    mut told: watch::Receiver<Signal>,
    left: Duration,
) -> T {
    tokio::pin!(waiting);
    let deadline = tokio::time::sleep(left);
    tokio::pin!(deadline);
    let (mut over, mut untold) = (false, false);
    loop {
        tokio::select! {
            fetched = &mut waiting => return fetched,
            () = &mut deadline, if !over => {
                over = true;
                cancel();
            }
            changed = told.changed(), if !untold => {
                untold = changed.is_err();
                if !untold && *told.borrow() == Signal::Cancel {
                    cancel();
                }
            }
        }
    }
}

/// Makes a carried fetch's request its job's once the fetch is back: one
/// written after the job (its begin outlasted the wall time) is no job's
/// until then (review of #113).
async fn adopt_carried(state: &ApiState, job: JobId, item: &JobItem) {
    if let Some(request) = item.request_id
        && let Err(error) = state.store().requests().adopt(request, job).await
    {
        tracing::warn!(%job, %request, %error, "a carried request could not be made its job's");
    }
}

/// Waits for a fetch that is carried on as a job and writes what it came
/// to into the job: its end, or that the job worker is to take it up
/// again. A cancel of the job reaches the fetch at once: what waits for a
/// persona is taken out of the scheduler's queue and the request ends
/// `cancelled`; an attempt that is under way is finished (F109). At the
/// job's deadline it is taken out as well, and the job worker that takes the
/// job up ends it as expired (F322).
async fn carried(
    state: ApiState,
    key: Arc<ApiKey>,
    (job, token, worked): (Job, Uuid, Worked),
    item: JobItem,
    running: Running,
    counts_on: Vec<String>,
) {
    let id = job.id;
    let Some(engine) = state.engine().cloned() else {
        return;
    };
    let work = Work {
        state: state.clone(),
        engine,
        job: id,
        token,
        key,
        session: session_of(&job.spec),
        made: job.created_at,
        under_way: Arc::default(),
        fallen: Arc::default(),
        key_off: Arc::default(),
    };
    let (signal_tx, signal) = watch::channel(Signal::Run);
    let (_never, stopping) = watch::channel(false);
    let lease = hold_lease(&work, signal_tx, &worked, stopping.clone());
    let told = signal.clone();
    let runner = Runner::new(work, job, (signal, stopping));
    let left = runner.or_deadline(Duration::MAX);
    let canceller = running.canceller();
    let fetched = wait_or_cancel(running.wait(), || canceller.cancel(), told, left).await;
    adopt_carried(&state, id, &item).await;
    let cancel = *runner.signal.borrow() == Signal::Cancel;
    let written: Result<(), WorkError> = match fetched {
        Ok(JobFetch::Finished(report)) => {
            // One the cache held already was answered at once.
            if report.cached.is_some() {
                runner.work.give_page_back(report.request).await;
            } else {
                // As in [`Work::fetch`]: before its job is over, and no page
                // of the key's waits any more.
                let tally = state.limits().tally();
                tally.attempts(runner.work.key.id, &counts_on, &report.attempts);
            }
            let state = if report.outcome.is_success() {
                JobItemState::Succeeded
            } else {
                JobItemState::Failed
            };
            let error = error_of(report.outcome, report.reason.as_deref());
            let outcome = (!session_ended(&report)).then_some(report.outcome);
            match runner.finish_item(item, state, outcome, error).await {
                Ok(()) => runner.finalize(None).await.map_err(WorkError::from),
                Err(error) => Err(error.into()),
            }
        }
        // It waited when the job was cancelled: it ends so.
        Ok(JobFetch::Deferred(_) | JobFetch::Stopped) if cancel => {
            runner
                .unread(&item, JobItemState::Cancelled, "cancelled")
                .await
        }
        // Its caller's credential is kept nowhere (level 0): nobody could make
        // the request again, so it ends with what it would wait for (F536).
        Ok(JobFetch::Deferred(deferred))
            if deferred.reason != Refusal::ShuttingDown
                && serde_json::from_value::<FetchRequest>(item.input.clone())
                    .is_ok_and(|request| lost_credential(&request)) =>
        {
            runner.not_waited_for(item, &deferred).await
        }
        // It waits, its job's deadline came, or the server stops: the job
        // worker takes it up again under its request.
        Ok(JobFetch::Deferred(deferred)) => {
            let until = deferred
                .retry_at
                .filter(|_| deferred.reason != Refusal::ShuttingDown);
            let wait = until.map(|until| (until, deferred.reason.as_str()));
            match runner.defer(item.id, wait).await {
                Ok(()) => runner.release(wait).await.map_err(WorkError::from),
                Err(error) => Err(error.into()),
            }
        }
        // So it does when the database was out of reach.
        Ok(JobFetch::Stopped) | Err(SchedulerError::ShuttingDown) => {
            runner.asked_again(item.id).await
        }
        Err(error) if error.is_store_unreachable() => {
            tracing::warn!(job = %id, %error, "a fetch that is carried on as a job could not be written; it is taken up again");
            runner.asked_again(item.id).await
        }
        // Any other failure inside is its end, as it is of a job's page: the
        // site may have answered, and asked again Kage would panic or fail
        // again (F456).
        Err(error) => {
            tracing::error!(job = %id, %error, "a fetch that is carried on as a job failed inside");
            runner.unread(&item, JobItemState::Failed, "internal").await
        }
    };
    match written {
        Ok(()) => {}
        // Another claim holds the job: whoever it is takes the item up as
        // it stands (F249).
        Err(error) if error.is_lease_lost() => {
            tracing::info!(job = %id, "a fetch that is carried on as a job was taken over by another claim; nothing more of it is written here");
        }
        Err(error) => {
            tracing::warn!(job = %id, %error, "a fetch that is carried on as a job could not be written back; its lease runs out");
        }
    }
    drop(lease);
    drop(worked);
    state.jobs().wake();
}

impl Runner {
    /// Gives the job of a fetch that was carried on back, for the job worker to
    /// ask for its page at its turn.
    async fn asked_again(&self, item: JobItemId) -> Result<(), WorkError> {
        self.defer(item, None).await?;
        Ok(self.release(None).await?)
    }

    /// Ends the job of a fetch that was carried on and came back without a page:
    /// as told, or by its result when that was stored after all. A database out
    /// of reach is waited for as long as the job is this server's: the next
    /// claim would find a fetch without an end, and ask its site again.
    async fn unread(
        &self,
        item: &JobItem,
        state: JobItemState,
        reason: &str,
    ) -> Result<(), WorkError> {
        let mut tries = 0;
        while let Err(error) = self
            .give_up(item.clone(), (state, None), reason.to_owned(), Next::Ends)
            .await
        {
            self.once_it_is_back(error, &mut tries).await?;
        }
        while let Err(error) = self.finalize(None).await {
            self.once_it_is_back(error.into(), &mut tries).await?;
        }
        Ok(())
    }

    /// The same for one that would have to wait and cannot: with what it would
    /// wait for, and until when, in its result (F536).
    async fn not_waited_for(&self, item: JobItem, deferred: &Deferred) -> Result<(), WorkError> {
        let reason = deferred.reason.as_str();
        let why = (reason, deferred.retry_at);
        let stored = match item.request_id {
            Some(request) => {
                self.work
                    .abandon_until(request, &item.input, why, Next::Ends)
                    .await?
            }
            None => None,
        };
        if let Some(ItemEnd::Stored {
            outcome, reason, ..
        }) = stored
        {
            self.finish_stored(item, outcome, reason.as_deref()).await?;
        } else {
            self.finish_item(item, JobItemState::Failed, None, Some(reason.to_owned()))
                .await?;
        }
        Ok(self.finalize(None).await?)
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use jiff::Timestamp;
    use kage_core::outcome::Outcome;
    use tokio::sync::watch;

    use std::collections::HashMap;

    use super::{
        Alone, AloneWait, Hold, ItemEnd, JobsHub, PageEnd, Signal, Told, alone_until, default_wait,
        error_of, expired, expired_in_flight, first_counted, holds_again, is_counted, is_spent,
        later, page_ended_on, page_lifts_alone, put_back, raise, scout_unknown, told_to,
        wait_or_cancel, waits_alone,
    };
    use kage_core::domain::{JobItem, JobItemState};
    use kage_core::ids::{JobId, JobItemId, PersonaId};
    use std::collections::VecDeque;

    /// Review of #113: a lease lost is told whether the store said so or
    /// the pipeline passed it on (a flow's request ended under the lease).
    #[test]
    fn a_lost_lease_is_told_through_the_pipeline_too() {
        let lost = || kage_store::StoreError::LeaseLost { job: JobId::new() };
        assert!(super::WorkError::Store(lost()).is_lease_lost());
        assert!(
            super::WorkError::Scheduler(kage_scheduler::SchedulerError::Store(lost()))
                .is_lease_lost()
        );
        assert!(
            !super::WorkError::Scheduler(kage_scheduler::SchedulerError::Store(
                kage_store::StoreError::Unnamed
            ))
            .is_lease_lost()
        );
    }

    /// Review of #113: a runner that lost its job on this server, and
    /// stops after another claim of the job began here, leaves the new
    /// runner's nudge in place: a cancel still reaches the job's holder.
    #[tokio::test]
    async fn a_runner_that_lost_its_job_leaves_the_holders_nudge() {
        let hub = JobsHub::new(kage_proxy::CredentialCipher::new(&[7; 32]), &[9; 32], 1);
        let job = JobId::new();
        let lost = hub.watch(job);
        let holder = hub.watch(job);
        hub.unwatch(job, &lost);
        hub.nudge(job);
        tokio::time::timeout(Duration::from_secs(1), holder.notified())
            .await
            .unwrap();
        // Its own goes when it stops.
        hub.unwatch(job, &holder);
        hub.nudge(job);
        assert!(
            tokio::time::timeout(Duration::from_millis(50), holder.notified())
                .await
                .is_err()
        );
    }

    /// Review of #98: a session's persona that could not be checked
    /// against the scouts waits for a database out of reach, stops with a
    /// server that stops, and fails on Kage's own fault.
    #[test]
    fn a_scout_that_cannot_be_looked_up_waits_stops_or_fails_by_why() {
        use kage_scheduler::SchedulerError;
        let cut =
            SchedulerError::Store(kage_store::StoreError::Unreachable(Duration::from_secs(3)));
        assert!(matches!(
            scout_unknown(&cut),
            ItemEnd::Deferred { ref reason, until: None, alone: false } if reason == "store"
        ));
        assert!(matches!(
            scout_unknown(&SchedulerError::ShuttingDown),
            ItemEnd::Stopped
        ));
        assert!(matches!(
            scout_unknown(&SchedulerError::Store(kage_store::StoreError::Unnamed)),
            ItemEnd::Failed { ref error, outcome: None } if error == "internal"
        ));
    }

    #[test]
    fn a_signal_only_ever_rises() {
        let (signal, seen) = watch::channel(Signal::Run);

        raise(&signal, Signal::Cancel);
        assert_eq!(*seen.borrow(), Signal::Cancel);
        // A stop outranks a cancel; a cancel does not undo a stop.
        raise(&signal, Signal::Shutdown);
        raise(&signal, Signal::Cancel);
        assert_eq!(*seen.borrow(), Signal::Shutdown);
        raise(&signal, Signal::Lost);
        raise(&signal, Signal::Run);
        assert_eq!(*seen.borrow(), Signal::Lost);
    }

    /// F322: nobody tells a carried fetch anything any more once its lease
    /// is lost. Its job's deadline still ends its wait.
    #[tokio::test(start_paused = true)]
    async fn a_carried_fetch_whose_lease_is_lost_still_ends_at_the_deadline() {
        let (signal, told) = watch::channel(Signal::Run);
        raise(&signal, Signal::Lost);
        drop(signal);
        let stopped = tokio::sync::Notify::new();
        let begun = tokio::time::Instant::now();
        let waiting = async {
            tokio::select! {
                () = stopped.notified() => "stopped",
                () = tokio::time::sleep(Duration::from_secs(300)) => "read",
            }
        };
        let left = Duration::from_secs(10);
        let fetched = wait_or_cancel(waiting, || stopped.notify_one(), told, left).await;
        assert_eq!((fetched, begun.elapsed()), ("stopped", left));
    }

    #[test]
    fn an_item_says_why_it_failed_and_nothing_when_it_did_not() {
        assert_eq!(error_of(Outcome::Ok, None), None);
        assert_eq!(error_of(Outcome::ChallengePassed, Some("x")), None);
        assert_eq!(
            error_of(Outcome::Forbidden, None).as_deref(),
            Some("forbidden")
        );
        assert_eq!(
            error_of(Outcome::ProviderError, Some("no_persona")).as_deref(),
            Some("no_persona")
        );
    }

    /// Follow-up F54.
    #[test]
    fn a_page_that_ends_lifts_its_sites_wait_for_a_persona_and_nothing_else() {
        let noon = "2026-10-11T12:00:00Z".parse::<Timestamp>().unwrap();
        let waits_for = |reason: &str| {
            (
                noon + jiff::SignedDuration::from_hours(1),
                reason.to_owned(),
            )
        };
        let mut sites = HashMap::from([
            ("a.example".to_owned(), waits_for("no_persona")),
            ("b.example".to_owned(), waits_for("no_persona")),
            ("c.example".to_owned(), waits_for("budget_exhausted")),
            ("d.example".to_owned(), waits_for("domain_paused")),
            ("e.example".to_owned(), waits_for("server_errors")),
        ]);

        page_ended_on(&mut sites, "a.example");
        for site in ["c.example", "d.example", "e.example", "f.example"] {
            page_ended_on(&mut sites, site);
        }

        let mut left: Vec<&str> = sites.keys().map(String::as_str).collect();
        left.sort_unstable();
        assert_eq!(left, ["b.example", "c.example", "d.example", "e.example"]);
        assert_eq!(sites["b.example"], waits_for("no_persona"));
    }

    fn item(seq: u64, not_before: Option<Timestamp>) -> JobItem {
        let at = "2026-10-11T11:00:00Z".parse::<Timestamp>().unwrap();
        JobItem {
            id: JobItemId::new(),
            job_id: JobId::new(),
            seq,
            state: JobItemState::Queued,
            input: serde_json::Value::Null,
            site: Some("a.example".to_owned()),
            request_id: None,
            outcome: None,
            output: None,
            error: None,
            not_before,
            claims: 0,
            created_at: at,
            started_at: None,
            finished_at: None,
        }
    }

    fn wait(reason: &str, tried: &[PersonaId]) -> AloneWait {
        AloneWait {
            reason: reason.to_owned(),
            tried: tried.to_vec(),
            liftable: reason != super::UNDER_WAY,
        }
    }

    /// F240: an item waits by itself while its time is ahead, and a site
    /// whose every item waits so is looked at again when the first may
    /// go, with what that one waits for.
    #[test]
    fn a_site_whose_items_all_wait_by_themselves_goes_when_the_first_may() {
        let noon = "2026-10-11T12:00:00Z".parse::<Timestamp>().unwrap();
        let minutes = |count: i64| noon + jiff::SignedDuration::from_mins(count);
        let early = item(1, Some(minutes(20)));
        let late = item(2, Some(minutes(10)));
        let fresh = item(3, None);
        let mut alone: Alone = HashMap::new();
        alone.insert(early.id, wait("no_persona", &[]));
        alone.insert(late.id, wait("budget_exhausted", &[]));

        assert!(waits_alone(&alone, &early, noon));
        // Its time came: it does not wait any more.
        assert!(!waits_alone(&alone, &early, minutes(20)));
        // One that waits for its site, not by itself.
        assert!(!waits_alone(&alone, &fresh, noon));
        let mut stranger = early.clone();
        stranger.id = JobItemId::new();
        assert!(!waits_alone(&alone, &stranger, noon));

        let all = [early.clone(), late.clone()];
        assert_eq!(
            alone_until(&alone, all.iter(), noon),
            Some((minutes(10), "budget_exhausted"))
        );
        // One that may go now: the site is not waited on.
        let some = [early.clone(), fresh];
        assert_eq!(alone_until(&alone, some.iter(), noon), None);
        assert_eq!(alone_until(&alone, all.iter(), minutes(15)), None);
        assert_eq!(alone_until(&alone, [].iter(), noon), None);
    }

    /// Review of #109: a page that one that tried the retry read, or that
    /// failed for anything but a block of one that tried it, asks nothing
    /// of the retry; one that another persona read, or on which one that
    /// tried it was turned away, has it asked again.
    #[test]
    fn a_page_that_may_end_the_visit_has_a_retry_that_waits_by_itself_asked_again() {
        let noon = "2026-10-11T12:00:00Z".parse::<Timestamp>().unwrap();
        let until = Some(noon + jiff::SignedDuration::from_mins(10));
        let (visitor, earlier, other) = (PersonaId::new(), PersonaId::new(), PersonaId::new());
        let fresh = || {
            let retry = item(1, until);
            let mut alone: Alone = HashMap::new();
            alone.insert(retry.id, wait("no_persona", &[earlier, visitor]));
            (vec![retry, item(2, until)], alone)
        };
        let page = |reader: Option<PersonaId>, gone: &[PersonaId]| PageEnd {
            reader,
            gone: gone.to_vec(),
            at_proxy: Vec::new(),
        };

        let (mut items, mut alone) = fresh();
        for (reader, gone) in [
            // The visitor read the page: its visit goes on.
            (Some(visitor), &[][..]),
            // Another one that tried it read it.
            (Some(earlier), &[][..]),
            // Nobody known read it (the cache): nothing is known of the visit.
            (None, &[][..]),
            // One that never tried it was turned away.
            (Some(visitor), &[other][..]),
        ] {
            page_lifts_alone(&mut alone, items.iter_mut(), &page(reader, gone));
            assert_eq!(alone.len(), 1, "{reader:?} {gone:?}");
            assert_eq!(items[0].not_before, until);
        }

        for (reader, gone) in [
            (Some(other), &[][..]),
            (Some(visitor), &[visitor][..]),
            (Some(other), &[earlier][..]),
        ] {
            let (mut items, mut alone) = fresh();
            page_lifts_alone(&mut alone, items.iter_mut(), &page(reader, gone));
            assert!(alone.is_empty(), "{reader:?} {gone:?}");
            assert_eq!(items[0].not_before, None);
            // An item that waits with its site keeps its time.
            assert_eq!(items[1].not_before, until);
        }

        // Review of #113: a request under way elsewhere waits for the other
        // worker's attempt, which no page here ends: nothing lifts it.
        for (reader, gone) in [(Some(other), &[][..]), (None, &[visitor][..])] {
            let retry = item(1, until);
            let mut alone: Alone = HashMap::new();
            alone.insert(retry.id, wait(super::UNDER_WAY, &[visitor]));
            let mut items = [retry];
            page_lifts_alone(&mut alone, items.iter_mut(), &page(reader, gone));
            assert_eq!(alone.len(), 1, "{reader:?} {gone:?}");
            assert_eq!(items[0].not_before, until);
        }
    }

    /// F268: while a key's day is spent, only an item whose page was counted
    /// may go, each at its own time, and an item left at the deadline says
    /// what it was told itself, else what its site is left alone for.
    #[test]
    fn a_spent_day_holds_only_what_was_not_counted() {
        let now = "2026-10-11T12:00:00Z".parse::<Timestamp>().unwrap();
        let at = |minutes| Some(now + jiff::SignedDuration::from_mins(minutes));
        let counted = |seq, until| JobItem {
            request_id: Some(kage_core::ids::RequestId::new()),
            ..item(seq, until)
        };
        let (fresh, due, soon, late) = (
            item(1, None),
            counted(2, at(-1)),
            counted(3, at(10)),
            counted(4, at(20)),
        );
        assert!(!is_counted(&fresh, now));
        assert!(is_counted(&due, now));
        assert!(!is_counted(&soon, now));

        let told: Told = HashMap::from([
            (soon.id, "no_persona".to_owned()),
            (late.id, "domain_paused".to_owned()),
        ]);
        let items = [fresh, due, late, soon];
        assert_eq!(
            first_counted(&told, items.iter(), now),
            Some((at(10).unwrap(), "no_persona"))
        );
        assert_eq!(first_counted(&told, items[..2].iter(), now), None);

        let spent = (now, "budget_exhausted".to_owned());
        assert!(is_spent(&spent));
        assert!(!is_spent(&(now, "no_persona".to_owned())));
        let own = told.get(&items[3].id);
        assert_eq!(expired(own, Some(&spent)), "expired: no_persona");
        assert_eq!(expired(None, Some(&spent)), "expired: budget_exhausted");
        assert_eq!(expired(None, None), "expired: waiting");

        // A wait that was lifted is over; the time of one that is not may
        // have passed.
        let mut late = items[2].clone();
        assert_eq!(told_to(&told, &late), told.get(&late.id));
        assert!(told_to(&told, &late).is_some());
        late.not_before = None;
        assert_eq!(told_to(&told, &late), None);

        // One that was in the scheduler at the deadline: what that said,
        // else what it was told before it was sent there.
        let own = told.get(&items[3].id);
        let end = ItemEnd::Deferred {
            reason: "domain_paused".to_owned(),
            until: None,
            alone: false,
        };
        assert_eq!(expired_in_flight(&end, own), "expired: domain_paused");
        let end = ItemEnd::Stopped;
        assert_eq!(expired_in_flight(&end, own), "expired: no_persona");
        assert_eq!(expired_in_flight(&end, None), "expired: waiting");
    }

    /// F268: a job taken up again whose key's day is spent keeps to that,
    /// whatever the site's other items were told: a crawl comes back for a
    /// retry whose time is just over, and forgot the day for it.
    #[test]
    fn a_wait_that_is_over_does_not_take_the_place_of_a_spent_day() {
        let now = "2026-10-11T12:00:00Z".parse::<Timestamp>().unwrap();
        let at = |minutes| now + jiff::SignedDuration::from_mins(minutes);
        let spent = (at(600), "budget_exhausted".to_owned());
        let mut held: HashMap<String, Hold> = HashMap::new();
        for over in [at(-1), now] {
            holds_again(&mut held, "a.test", (over, "no_persona".to_owned()), now);
            assert!(held.is_empty(), "{held:?}");
        }
        holds_again(&mut held, "a.test", spent.clone(), now);
        for wait in [at(-1), at(10)] {
            holds_again(&mut held, "a.test", (wait, "no_persona".to_owned()), now);
        }
        assert_eq!(held, HashMap::from([("a.test".to_owned(), spent)]));
    }

    /// An attempt of a test request: its number, persona and outcome.
    fn attempt(n: u32, persona: Option<PersonaId>, outcome: Outcome) -> kage_core::domain::Attempt {
        use kage_core::domain::{Attempt, Render, Timing};
        use kage_core::ids::{AttemptId, RequestId};
        let at = "2026-10-11T12:00:00Z".parse::<Timestamp>().unwrap();
        Attempt {
            id: AttemptId::new(),
            request_id: RequestId::new(),
            n,
            persona_id: persona,
            engine: None,
            exit: None,
            render: Render::Http,
            started_at: at,
            finished_at: at,
            status: None,
            final_url: None,
            redirects: Vec::new(),
            truncated: false,
            outcome,
            block: None,
            timing: Timing::default(),
            seed: None,
            reason: None,
            patience_ms: None,
            is_final: false,
        }
    }

    /// Reviews of #109 and #117: what a page's attempts since it was sent
    /// say: its reader is the persona of its last attempt when that one
    /// read it, and a block counts whoever it was, while a failure that is
    /// no block (a timeout, a server error) counts nobody. The attempts of
    /// earlier sends say nothing: a block long before, or a reader of
    /// before when this send made no attempt.
    #[test]
    fn a_page_says_who_read_it_last_and_who_was_turned_away() {
        let (first, second, third) = (PersonaId::new(), PersonaId::new(), PersonaId::new());
        let nobody = PageEnd {
            reader: None,
            gone: Vec::new(),
            at_proxy: Vec::new(),
        };

        let read = [
            attempt(1, Some(first), Outcome::Forbidden),
            attempt(2, Some(second), Outcome::Timeout),
            attempt(3, Some(third), Outcome::Ok),
        ];
        let page = PageEnd::of_attempts(&read, 0);
        assert_eq!(page.reader, Some(third));
        assert_eq!(page.gone, [first]);
        // Neither says anything of another site.
        assert_eq!(page.elsewhere(), nobody);

        // A last attempt that failed read nothing, a block or not.
        let page = PageEnd::of_attempts(
            &[
                attempt(1, Some(first), Outcome::ProviderError),
                attempt(2, Some(second), Outcome::Captcha),
            ],
            0,
        );
        assert_eq!(page.reader, None);
        assert_eq!(page.gone, [second]);
        let page = PageEnd::of_attempts(&[attempt(1, Some(first), Outcome::Timeout)], 0);
        assert_eq!(page, nobody);

        // A failure at its proxy ends a persona's visit as a block does,
        // one at the site does not (F268).
        let failed = |persona, reason: &str| kage_core::domain::Attempt {
            reason: Some(reason.to_owned()),
            ..attempt(1, Some(persona), Outcome::ProviderError)
        };
        for reason in ["proxy_failed", "proxy_not_usable"] {
            let page = PageEnd::of_attempts(&[failed(first, reason)], 0);
            assert_eq!(page.reader, None);
            assert_eq!(page.gone, [first], "{reason}");
            // Its visits of every site are over.
            assert_eq!(page.elsewhere(), page, "{reason}");
        }
        assert_eq!(
            PageEnd::of_attempts(&[failed(first, "store_unavailable")], 0),
            nobody
        );

        // Sent again after two attempts: the block of the first send is
        // of before (review of #117).
        let page = PageEnd::of_attempts(&read, 2);
        assert_eq!(page.reader, Some(third));
        assert_eq!(page.gone, Vec::<PersonaId>::new());
        // Sent again after all three, and refused before any attempt.
        assert_eq!(PageEnd::of_attempts(&read, 3), nobody);

        assert_eq!(
            PageEnd::of_attempts(&[attempt(1, None, Outcome::Ok)], 0),
            nobody
        );
        assert_eq!(PageEnd::of_attempts(&[], 0), nobody);
    }

    /// Review of #117: an item that waits by itself keeps who made its
    /// request's attempts, each once in the order of its first, and
    /// nobody else; with nobody, it waits with its site.
    #[test]
    fn a_retry_that_waits_by_itself_keeps_who_tried_it_and_nobody_else() {
        let (first, second) = (PersonaId::new(), PersonaId::new());
        let wait = AloneWait::of(
            "no_persona".to_owned(),
            &[
                attempt(1, Some(second), Outcome::Timeout),
                attempt(2, Some(first), Outcome::Forbidden),
                attempt(3, Some(second), Outcome::ProviderError),
            ],
        );
        assert_eq!(
            wait,
            Some(AloneWait {
                reason: "no_persona".to_owned(),
                tried: vec![second, first],
                liftable: true,
            })
        );
        assert_eq!(
            AloneWait::of(
                "no_persona".to_owned(),
                &[attempt(1, None, Outcome::ProviderError)]
            ),
            None
        );
        assert_eq!(AloneWait::of("no_persona".to_owned(), &[]), None);
    }

    /// Review of #109: an item that comes back goes to its place in the
    /// job's order, behind one before it that waits by itself.
    #[test]
    fn an_item_that_comes_back_goes_to_its_place_in_the_jobs_order() {
        let mut queue: VecDeque<JobItem> = VecDeque::from([item(1, None), item(4, None)]);
        let seq = |item: &JobItem| item.seq;
        put_back(&mut queue, item(2, None), seq);
        put_back(&mut queue, item(0, None), seq);
        put_back(&mut queue, item(9, None), seq);
        let order: Vec<u64> = queue.iter().map(|item| item.seq).collect();
        assert_eq!(order, [0, 1, 2, 4, 9]);
        // A crawl's pages to send again, with their entries.
        let mut again: VecDeque<(JobItem, usize)> = VecDeque::from([(item(3, None), 0)]);
        put_back(&mut again, (item(5, None), 1), |(item, _)| item.seq);
        put_back(&mut again, (item(1, None), 2), |(item, _)| item.seq);
        let entries: Vec<usize> = again.iter().map(|(_, entry)| *entry).collect();
        assert_eq!(entries, [2, 0, 1]);
    }

    #[test]
    fn what_was_refused_without_a_time_is_asked_again_soon() {
        assert_eq!(default_wait("egress_unsafe"), Duration::from_mins(1));
        assert_eq!(default_wait("bandwidth_exhausted"), Duration::from_mins(10));
        let noon = "2026-10-11T12:00:00Z".parse::<Timestamp>().unwrap();
        assert_eq!(
            later(noon, Duration::from_mins(10)),
            "2026-10-11T12:10:00Z".parse::<Timestamp>().unwrap()
        );
        // A wait nobody can add to a date changes nothing.
        assert_eq!(later(noon, Duration::MAX), noon);
    }
}
