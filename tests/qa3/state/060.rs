// try: a seeded storm on the jobs: workers of two servers claim, renew, end, put off, give back, lose and drop jobs while a caller cancels
// crate: kage-store
// limit: 15m
//! Two tests against the store, as the job worker uses it (spec §16.6).
//!
//! `a_seeded_storm_on_the_jobs` runs a few thousand steps one after another on
//! a clock it sets itself, and judges every step by the rows before and after
//! it. `runners_of_two_servers_at_once` lets the runners and the caller run at
//! the same time on a clock that stands still, so that no lease runs out, and
//! reads the rows all the while.
//!
//! The numbers in the output (`S1` to `S14`) are these sentences:
//! S1 a job's counters are what its items say; S2 an item ends once and no
//! request is named twice; S3 a claim writes a token of its own; S4 no claim
//! takes a job that is held; S5 a write without the lease is refused and
//! changes nothing; S6 one with it is taken, also after the lease ran out; S7
//! the count of lost workers; S9 the state a job ends in; S10 a cancel; S11 a
//! job that is over is claimed to be ended; S12 a job on its last chance; S13
//! every job ends; S14 an ended job has one end event, an open one none.
//! (S8, a job ended as `worker_lost`, is the worker's own doing: the storm
//! only goes through it.)
//!
//! `STORM_SEED` replays another storm.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::print_stdout,
    clippy::too_many_lines,
    missing_docs
)]

mod common;

use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use common::{TestDb, now};
use jiff::{SignedDuration, Timestamp};
use kage_core::domain::{
    DeliveryState, Job, JobItem, JobItemState, JobKind, JobOrigin, JobState, WebhookDelivery,
    WebhookEvent,
};
use kage_core::ids::{JobId, JobItemId, RequestId, WebhookDeliveryId};
use kage_core::outcome::Outcome;
use kage_core::secret::SealedSecret;
use kage_store::repo::Lease;
use kage_store::{Store, StoreError};
use sqlx::Row as _;
use sqlx::postgres::PgPoolOptions;
use uuid::Uuid;

const SEED: u64 = 0x0060_2026_1226;
const STEPS: u32 = 3000;
const LEASE_S: i64 = 60;
const RUNNING: usize = 4;
const LAST: i32 = 4;
const PATIENCE: Duration = Duration::from_secs(5);

/// What must hold between any two writes, read by one statement, so from one
/// moment also while others write.
const ROWS_AGREE: &str = "
    SELECT 'S1 job ' || j.id || ' keeps total/succeeded/failed/cancelled ' || j.items_total || '/'
           || j.items_succeeded || '/' || j.items_failed || '/' || j.items_cancelled
           || ', its items say ' || count(i.id) || '/'
           || count(*) FILTER (WHERE i.state = 'succeeded') || '/'
           || count(*) FILTER (WHERE i.state = 'failed') || '/'
           || count(*) FILTER (WHERE i.state = 'cancelled')
    FROM jobs j LEFT JOIN job_items i ON i.job_id = j.id
    GROUP BY j.id
    HAVING j.items_total <> count(i.id)
        OR j.items_succeeded <> count(*) FILTER (WHERE i.state = 'succeeded')
        OR j.items_failed <> count(*) FILTER (WHERE i.state = 'failed')
        OR j.items_cancelled <> count(*) FILTER (WHERE i.state = 'cancelled')
    UNION ALL
    SELECT 'S2 request ' || request_id || ' is named by ' || count(*) || ' items'
    FROM job_items WHERE request_id IS NOT NULL GROUP BY request_id HAVING count(*) > 1
    UNION ALL
    SELECT 'S13 job ' || id || ' is ' || state || ', finished_at ' || (finished_at IS NOT NULL)
           || ', token ' || (worker IS NOT NULL) || ', lease ' || (lease_until IS NOT NULL)
    FROM jobs
    WHERE (state IN ('succeeded', 'partial', 'failed', 'cancelled')) <> (finished_at IS NOT NULL)
       OR (finished_at IS NOT NULL AND (worker IS NOT NULL OR lease_until IS NOT NULL))
    UNION ALL
    SELECT 'S13 job ' || id || ' has ended with an item that is not over' FROM jobs j
    WHERE finished_at IS NOT NULL AND EXISTS
        (SELECT 1 FROM job_items i WHERE i.job_id = j.id AND i.state IN ('queued', 'running'))
    UNION ALL
    SELECT 'S9 job ' || id || ' is ' || state || ' with succeeded/failed/cancelled '
           || items_succeeded || '/' || items_failed || '/' || items_cancelled
           || ', cancel asked ' || cancel_requested
    FROM jobs
    WHERE error IS NULL AND (
          (state = 'succeeded' AND (items_failed > 0 OR items_cancelled > 0))
       OR (state = 'failed' AND (items_succeeded > 0 OR items_cancelled > 0))
       OR (state = 'partial' AND (items_succeeded = 0 OR items_failed = 0 OR items_cancelled > 0))
       OR (state = 'cancelled' AND (NOT cancel_requested OR items_cancelled = 0)))
    UNION ALL
    SELECT 'S14 job ' || j.id || ' (' || j.state || ') has ' || count(d.id) || ' end events'
    FROM jobs j LEFT JOIN webhook_deliveries d
         ON d.job_id = j.id AND d.event IN ('job.completed', 'job.failed')
    GROUP BY j.id
    HAVING count(d.id) <>
        CASE WHEN j.webhook_url IS NOT NULL AND j.finished_at IS NOT NULL THEN 1 ELSE 0 END";

/// splitmix64: the same seed, the same storm.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }

    fn pick(&mut self, n: usize) -> usize {
        usize::try_from(self.below(n as u64)).unwrap()
    }

    fn percent(&mut self, p: u64) -> bool {
        self.below(100) < p
    }

    fn seconds(&mut self, from: i64, to: i64) -> SignedDuration {
        let span = u64::try_from(to - from + 1).unwrap();
        SignedDuration::from_secs(from + i64::try_from(self.below(span)).unwrap())
    }
}

fn seed() -> u64 {
    std::env::var("STORM_SEED")
        .ok()
        .and_then(|text| text.parse().ok())
        .unwrap_or(SEED)
}

#[derive(Debug, Clone, PartialEq)]
struct JobRow {
    state: String,
    worker: Option<Uuid>,
    lease: Option<Timestamp>,
    lost: i32,
    total: i32,
    succeeded: i32,
    failed: i32,
    cancelled: i32,
    cancel: bool,
    error: Option<String>,
    deadline: Option<Timestamp>,
    until: Option<Timestamp>,
    reason: Option<String>,
    created: Option<Timestamp>,
    finished: Option<Timestamp>,
}

impl JobRow {
    fn over(&self, at: Timestamp) -> bool {
        self.cancel || self.deadline.is_some_and(|d| d <= at)
    }

    fn free(&self, at: Timestamp) -> bool {
        self.finished.is_none() && self.lease.is_none_or(|l| l <= at)
    }

    fn waits(&self, at: Timestamp) -> bool {
        self.until.is_some_and(|u| u > at)
    }

    fn lost_after_claim(&self) -> i32 {
        self.lost + i32::from(self.worker.is_some())
    }
}

#[derive(Debug, Clone, PartialEq)]
struct ItemRow {
    job: Uuid,
    state: String,
    request: Option<Uuid>,
    error: Option<String>,
    outcome: Option<String>,
    started: Option<Timestamp>,
    finished: Option<Timestamp>,
    not_before: Option<Timestamp>,
    claims: i32,
}

impl ItemRow {
    fn open(&self) -> bool {
        self.state == "queued" || self.state == "running"
    }
}

#[derive(Debug, Clone, PartialEq)]
struct Snap {
    jobs: BTreeMap<Uuid, JobRow>,
    items: BTreeMap<Uuid, ItemRow>,
}

fn at(row: &sqlx::postgres::PgRow, column: &str) -> Option<Timestamp> {
    row.get::<Option<jiff_sqlx::Timestamp>, _>(column)
        .map(jiff_sqlx::Timestamp::to_jiff)
}

async fn snap(store: &Store) -> Snap {
    let jobs = sqlx::query(
        "SELECT id, state, worker, lease_until, lost_leases, items_total, items_succeeded,
                items_failed, items_cancelled, cancel_requested, error, deadline, paused_until,
                paused_reason, created_at, finished_at
         FROM jobs",
    )
    .fetch_all(store.pool())
    .await
    .unwrap()
    .iter()
    .map(|row| {
        let job = JobRow {
            state: row.get("state"),
            worker: row.get("worker"),
            lease: at(row, "lease_until"),
            lost: row.get("lost_leases"),
            total: row.get("items_total"),
            succeeded: row.get("items_succeeded"),
            failed: row.get("items_failed"),
            cancelled: row.get("items_cancelled"),
            cancel: row.get("cancel_requested"),
            error: row.get("error"),
            deadline: at(row, "deadline"),
            until: at(row, "paused_until"),
            reason: row.get("paused_reason"),
            created: at(row, "created_at"),
            finished: at(row, "finished_at"),
        };
        (row.get::<Uuid, _>("id"), job)
    })
    .collect();
    let items = sqlx::query(
        "SELECT id, job_id, state, request_id, error, outcome, started_at, finished_at,
                not_before, claims
         FROM job_items",
    )
    .fetch_all(store.pool())
    .await
    .unwrap()
    .iter()
    .map(|row| {
        let item = ItemRow {
            job: row.get("job_id"),
            state: row.get("state"),
            request: row.get("request_id"),
            error: row.get("error"),
            outcome: row.get("outcome"),
            started: at(row, "started_at"),
            finished: at(row, "finished_at"),
            not_before: at(row, "not_before"),
            claims: row.get("claims"),
        };
        (row.get::<Uuid, _>("id"), item)
    })
    .collect();
    Snap { jobs, items }
}

async fn rows_agree(store: &Store) -> Vec<String> {
    sqlx::query_scalar::<_, String>(ROWS_AGREE)
        .fetch_all(store.pool())
        .await
        .unwrap()
}

/// The failures, one entry for each sentence and kind, with how often it came.
#[derive(Default)]
struct Fails(BTreeMap<String, (u32, String)>);

impl Fails {
    fn add(&mut self, kind: &str, detail: impl FnOnce() -> String) {
        let entry = self
            .0
            .entry(kind.to_owned())
            .or_insert_with(|| (0, detail()));
        entry.0 += 1;
    }

    /// One line for each sentence this test is to show.
    fn say(&self, sentences: &[&str]) {
        for sentence in sentences {
            let number = sentence.split(' ').next();
            let broken = self.0.keys().any(|kind| kind.split(' ').next() == number);
            println!("{} {sentence}", if broken { "FAIL" } else { "PASS" });
        }
    }

    fn report(&self) -> String {
        self.0
            .iter()
            .map(|(kind, (times, first))| format!("\n- {kind} ({times} times); first: {first}"))
            .collect()
    }
}

fn new_job(key: kage_core::ids::ApiKeyId, at: Timestamp, items: u32) -> Job {
    Job {
        id: JobId::new(),
        api_key_id: key,
        kind: JobKind::Batch,
        state: JobState::Queued,
        spec: serde_json::json!({ "type": "batch" }),
        idempotency_key: None,
        idempotency_hash: None,
        idempotency_until: None,
        origin: JobOrigin::Api,
        webhook_url: None,
        webhook_secret: None,
        items_total: items,
        items_succeeded: 0,
        items_failed: 0,
        items_cancelled: 0,
        lost_leases: 0,
        cancel_requested: false,
        error: None,
        deadline: Some(at + SignedDuration::from_hours(5)),
        paused_until: None,
        paused_reason: None,
        created_at: at,
        started_at: None,
        finished_at: None,
    }
}

fn new_item(job: JobId, seq: u64, at: Timestamp) -> JobItem {
    JobItem {
        id: JobItemId::new(),
        job_id: job,
        seq,
        state: JobItemState::Queued,
        input: serde_json::json!({ "url": format!("https://a.example/{seq}") }),
        site: Some("a.example".to_owned()),
        request_id: None,
        outcome: None,
        output: None,
        error: None,
        not_before: None,
        claims: 0,
        created_at: at,
        started_at: None,
        finished_at: None,
    }
}

/// The item as its runner writes its end: what the row has, ended.
fn ended(job: JobId, id: Uuid, row: &ItemRow, state: JobItemState, at: Timestamp) -> JobItem {
    let ok = state == JobItemState::Succeeded;
    JobItem {
        id: JobItemId::from_uuid(id),
        state,
        request_id: row.request.map(RequestId::from_uuid),
        outcome: ok.then_some(Outcome::Ok),
        error: (!ok).then(|| format!("{state} by the storm")),
        started_at: row.started,
        finished_at: Some(at),
        ..new_item(job, 0, at)
    }
}

/// The job's end and its event, in the state the worker would give it.
async fn finalize(
    store: &Store,
    lease: Lease,
    error: Option<&str>,
    at: Timestamp,
) -> Result<Job, StoreError> {
    let job = store.jobs().get(lease.job).await?.expect("the job is there");
    let error = error.or(job.error.as_deref());
    let state = match job.final_state() {
        _ if error.is_some() && job.items_succeeded == 0 => JobState::Failed,
        JobState::Succeeded if error.is_some() && job.kind == JobKind::Crawl => JobState::Partial,
        state => state,
    };
    store
        .jobs()
        .finish_and_tell(lease, state, error, at, |done| {
            done.webhook_url.as_ref()?;
            let event = if done.state == JobState::Failed {
                WebhookEvent::JobFailed
            } else {
                WebhookEvent::JobCompleted
            };
            Some(WebhookDelivery {
                id: WebhookDeliveryId::new(),
                job_id: done.id,
                event,
                origin: "https://hooks.example.org:443".to_owned(),
                body: "{}".to_owned(),
                state: DeliveryState::Pending,
                attempts: 0,
                next_attempt_at: Some(at),
                created_at: at,
                finished_at: None,
            })
        })
        .await
}

/// Ends all that is left of a held job, and the job, as its runner would.
async fn complete(store: &Store, lease: Lease, at: Timestamp) -> Result<(), StoreError> {
    let job = store.jobs().get(lease.job).await?.expect("the job is there");
    let over = job.cancel_requested || job.deadline.is_some_and(|d| d <= at);
    let (state, reason, error) = if job.cancel_requested {
        (JobItemState::Cancelled, "cancelled", None)
    } else if over {
        (JobItemState::Failed, "expired: waiting", None)
    } else if job.lost_leases >= Job::MAX_LOST_LEASES {
        (JobItemState::Failed, "worker_lost", Some("worker_lost"))
    } else {
        (JobItemState::Succeeded, "", None)
    };
    if state != JobItemState::Succeeded {
        store
            .job_items()
            .end_queued(lease, state, Some(reason), &HashMap::new(), at)
            .await?;
    }
    let ends: Vec<JobItem> = store
        .job_items()
        .open(lease.job)
        .await?
        .into_iter()
        .map(|item| {
            let ok = state == JobItemState::Succeeded;
            JobItem {
                state,
                outcome: ok.then_some(Outcome::Ok),
                error: (!ok).then(|| reason.to_owned()),
                finished_at: Some(at),
                ..item
            }
        })
        .collect();
    store.job_items().finish_all(lease, &ends, error).await?;
    finalize(store, lease, error, at).await?;
    Ok(())
}

struct Worker {
    server: usize,
    lease: Lease,
}

/// What one write of a runner is expected to do with the rows.
enum Write {
    Start(Uuid),
    Defer(Uuid),
    Finish(Vec<Uuid>, JobItemState),
    EndQueued,
    Append,
    Renew,
    SetPaused(bool),
    Release(bool),
    End,
}

struct World {
    store: Store,
    rng: Rng,
    clock: Timestamp,
    key: kage_core::ids::ApiKeyId,
    workers: Vec<Worker>,
    jobs: Vec<JobId>,
    kinds: HashMap<Uuid, JobKind>,
    /// Jobs whose items never end while their count can still grow.
    poisoned: BTreeSet<Uuid>,
    tokens: BTreeSet<Uuid>,
    ended_items: BTreeMap<Uuid, ItemRow>,
    ended_jobs: BTreeMap<Uuid, JobRow>,
    fails: Fails,
    seen: BTreeMap<&'static str, u32>,
    log: VecDeque<String>,
    step: u32,
}

impl World {
    fn count(&mut self, what: &'static str) {
        *self.seen.entry(what).or_default() += 1;
    }

    fn note(&mut self, line: String) {
        if self.log.len() == 12 {
            self.log.pop_front();
        }
        self.log.push_back(format!("step {}: {line}", self.step));
    }

    fn fail(&mut self, kind: &str, detail: String) {
        let log: Vec<&str> = self.log.iter().map(String::as_str).collect();
        let step = self.step;
        let seen = log.join("\n    ");
        self.fails.add(kind, || {
            format!("step {step}: {detail}\n  the steps before:\n    {seen}")
        });
    }

    async fn create(&mut self) {
        let items = 1 + u32::try_from(self.rng.below(5)).unwrap();
        let crawl = self.rng.percent(30);
        let mut job = new_job(
            self.key,
            self.clock,
            if crawl && self.rng.percent(30) { 0 } else { items },
        );
        if crawl {
            job.kind = JobKind::Crawl;
            job.spec = serde_json::json!({ "type": "crawl" });
        }
        if self.rng.percent(15) {
            job.deadline = Some(self.clock + self.rng.seconds(60, 600));
        }
        if self.rng.percent(50) {
            job.webhook_url = Some("https://hooks.example.org/x".to_owned());
            job.webhook_secret = Some(SealedSecret::new(vec![1, 2, 3]));
        }
        let all: Vec<JobItem> = (0..job.items_total)
            .map(|seq| new_item(job.id, u64::from(seq), self.clock))
            .collect();
        self.store
            .jobs()
            .create(&job, &all, self.clock)
            .await
            .unwrap();
        if self.rng.percent(10) {
            self.poisoned.insert(job.id.as_uuid());
        }
        self.kinds.insert(job.id.as_uuid(), job.kind);
        self.jobs.push(job.id);
        self.note(format!("job {} made with {} items", job.id, job.items_total));
    }

    async fn cancel(&mut self) {
        if self.jobs.is_empty() {
            return;
        }
        let id = self.jobs[self.rng.pick(self.jobs.len())];
        let before = snap(&self.store).await;
        let answer = self.store.jobs().request_cancel(id).await.unwrap().unwrap();
        let after = snap(&self.store).await;
        self.note(format!("the caller cancels job {id}"));
        let mut wanted = before.clone();
        let row = wanted.jobs.get_mut(&id.as_uuid()).unwrap();
        if row.finished.is_some() {
            self.count("cancel of an ended job");
        } else {
            row.cancel = true;
        }
        if after != wanted || answer.cancel_requested != wanted.jobs[&id.as_uuid()].cancel {
            self.fail(
                "S10 a cancel changed more or less than the mark",
                format!(
                    "job {id}: before {:?}, after {:?}",
                    before.jobs[&id.as_uuid()],
                    after.jobs[&id.as_uuid()]
                ),
            );
        }
    }

    fn held(&self, server: usize) -> Vec<JobId> {
        self.workers
            .iter()
            .filter(|w| w.server == server)
            .map(|w| w.lease.job)
            .collect()
    }

    /// A claim of `server`: `over` is `claim_over`, else `claim`.
    async fn claim(&mut self, server: usize, over: bool, limit: usize) {
        let held = self.held(server);
        let token = Uuid::now_v7();
        let until = self.clock + SignedDuration::from_secs(LEASE_S);
        let at = self.clock;
        let limit_u32 = u32::try_from(limit).unwrap();
        let before = snap(&self.store).await;
        let repo = self.store.jobs();
        let claimed = if over {
            repo.claim_over(token, at, until, limit_u32, &held).await
        } else {
            repo.claim(token, at, until, limit_u32, &held).await
        }
        .unwrap();
        let after = snap(&self.store).await;
        let what = if over { "claim_over" } else { "claim" };
        let taken: Vec<Uuid> = claimed.iter().map(|job| job.id.as_uuid()).collect();
        self.note(format!(
            "server {server} {what} (limit {limit}, holds {}) takes {:?}",
            held.len(),
            claimed.iter().map(|job| job.id).collect::<Vec<_>>()
        ));
        if !taken.is_empty() && !self.tokens.insert(token) {
            self.fail("S3 a token was written twice", format!("{token}"));
        }
        if taken.len() > limit {
            self.fail("S4 a claim took more than its limit", format!("{taken:?}"));
        }
        let held: BTreeSet<Uuid> = held.iter().map(JobId::as_uuid).collect();
        for id in &taken {
            let (old, new) = (&before.jobs[id], &after.jobs[id]);
            if !old.free(at) || held.contains(id) {
                self.fail(
                    "S4 a claim took a job that was held or had ended",
                    format!("job {id}: {old:?}, held by the claimer {}", held.contains(id)),
                );
            }
            let paused = old.state == "paused" && !old.over(at) && old.waits(at);
            let failed_run = old.reason.as_deref() == Some("error") && old.waits(at);
            if paused || failed_run || (over && !old.over(at)) {
                self.fail(
                    "S11 a claim took a job that was to be left",
                    format!("{what} took job {id}: {old:?}"),
                );
            }
            let mut wanted = old.clone();
            wanted.worker = Some(token);
            wanted.lease = Some(until);
            wanted.lost = old.lost_after_claim();
            if old.state == "queued" {
                "running".clone_into(&mut wanted.state);
            }
            if *new != wanted {
                self.fail(
                    "S7 a claim wrote other than token, lease and count",
                    format!("job {id}: wanted {wanted:?}, got {new:?}"),
                );
            }
            if old.worker.is_some() {
                self.count("a job taken over from a lost worker");
            }
            if wanted.lost >= LAST {
                self.count("a claim of a job on its last chance or past it");
            }
            self.workers.push(Worker {
                server,
                lease: Lease::new(JobId::from_uuid(*id), token),
            });
        }
        for (id, old) in &before.jobs {
            if !taken.contains(id) && after.jobs[id] != *old {
                self.fail(
                    "S4 a claim changed a job it did not return",
                    format!("job {id}: {old:?} became {:?}", after.jobs[id]),
                );
            }
        }
        // Nothing that could have been taken is left while there was room.
        if taken.len() < limit {
            for (id, job) in &before.jobs {
                let paused = job.state == "paused" && !job.over(at) && job.waits(at);
                let failed_run = job.reason.as_deref() == Some("error") && job.waits(at);
                let due = if over {
                    job.over(at) && !failed_run
                } else {
                    !paused && !failed_run && (job.over(at) || job.lost_after_claim() == 0)
                };
                if due && job.free(at) && !held.contains(id) && !taken.contains(id) {
                    let kind = if job.over(at) {
                        "S11 a job that is over was left, with room"
                    } else {
                        "S13 a job that was due was left, with room"
                    };
                    self.fail(kind, format!("{what} left job {id}: {job:?}"));
                }
            }
        }
        if over {
            return;
        }
        // Jobs that lost a worker, and the one on its last chance.
        let fallen: Vec<i32> = taken
            .iter()
            .filter(|id| !before.jobs[*id].over(at) && after.jobs[*id].lost > 0)
            .map(|id| after.jobs[id].lost)
            .collect();
        let beside: Vec<i32> = held
            .iter()
            .map(|id| &before.jobs[id])
            .filter(|job| job.finished.is_none() && job.lost > 0)
            .map(|job| job.lost)
            .collect();
        let due_last = before.jobs.iter().any(|(id, job)| {
            !held.contains(id)
                && job.free(at)
                && !job.waits(at)
                && !job.over(at)
                && job.lost_after_claim() >= LAST
        });
        let broken = (fallen.iter().any(|&l| l >= LAST) && (!beside.is_empty() || fallen.len() > 1))
            || (beside.iter().any(|&l| l >= LAST) && !fallen.is_empty())
            || (due_last && !fallen.is_empty() && fallen.iter().all(|&l| l < LAST))
            || (due_last && beside.is_empty() && limit > 0 && !fallen.iter().any(|&l| l >= LAST));
        if broken {
            self.fail(
                "S12 the last chance was not kept apart or not first",
                format!(
                    "counts taken {fallen:?}, counts held {beside:?}, one due {due_last}, limit {limit}"
                ),
            );
        }
    }

    /// Makes one write of runner `w` and holds the rows against it. The
    /// runner that finds its lease lost mostly ends.
    async fn write(&mut self, w: usize, write: Write) {
        let lease = self.workers[w].lease;
        let job = lease.job.as_uuid();
        let at = self.clock;
        let before = snap(&self.store).await;
        let old = before.jobs[&job].clone();
        let mine = old.worker == Some(lease.token);
        let mut wanted = before.clone();
        let row = wanted.jobs.get_mut(&job).unwrap();
        let name;
        let outcome: Result<bool, StoreError> = match &write {
            Write::Start(id) => {
                name = "start";
                let item = wanted.items.get_mut(id).unwrap();
                let request = item.request.unwrap_or_else(|| RequestId::new().as_uuid());
                let open = item.open();
                if open {
                    "running".clone_into(&mut item.state);
                    item.request = Some(request);
                    item.started = item.started.or(Some(at));
                    item.claims += 1;
                    item.not_before = None;
                }
                self.store
                    .job_items()
                    .start(
                        lease,
                        JobItemId::from_uuid(*id),
                        Some(RequestId::from_uuid(request)),
                        at,
                    )
                    .await
                    .map(|done| done == open)
            }
            Write::Defer(id) => {
                name = "defer";
                let not_before = at + self.rng.seconds(1, 300);
                let item = wanted.items.get_mut(id).unwrap();
                let open = item.open();
                if open {
                    "queued".clone_into(&mut item.state);
                    item.not_before = Some(not_before);
                }
                self.store
                    .job_items()
                    .defer(
                        lease,
                        JobItemId::from_uuid(*id),
                        Some(not_before),
                        Some("domain_paused"),
                    )
                    .await
                    .map(|done| done == open)
            }
            Write::Finish(ids, state) => {
                name = "finish";
                let mut ends = Vec::new();
                let mut ended_now = 0;
                for id in ids {
                    let item = wanted.items.get_mut(id).unwrap();
                    let end = ended(lease.job, *id, item, *state, at);
                    if item.open() {
                        ended_now += 1;
                        state.as_str().clone_into(&mut item.state);
                        item.error.clone_from(&end.error);
                        item.outcome = end.outcome.map(|o| o.as_str().to_owned());
                        item.finished = end.finished_at;
                        item.not_before = None;
                    }
                    ends.push(end);
                }
                if ended_now > 0 {
                    match state {
                        JobItemState::Succeeded => row.succeeded += ended_now,
                        JobItemState::Failed => row.failed += ended_now,
                        _ => row.cancelled += ended_now,
                    }
                    if row.lost < LAST + 1 {
                        row.lost = 0;
                    }
                } else if mine {
                    self.count("an ended item ended again");
                }
                self.store
                    .job_items()
                    .finish_all(lease, &ends, None)
                    .await
                    .map(|_| true)
            }
            Write::EndQueued => {
                name = "end_queued";
                let (state, reason) = if old.cancel {
                    (JobItemState::Cancelled, "cancelled")
                } else if old.over(at) {
                    (JobItemState::Failed, "expired: waiting")
                } else {
                    (JobItemState::Failed, "worker_lost")
                };
                let mut ended_now = 0;
                for item in wanted.items.values_mut() {
                    if item.job == job && item.state == "queued" {
                        ended_now += 1;
                        state.as_str().clone_into(&mut item.state);
                        item.error = Some(reason.to_owned());
                        item.finished = Some(at);
                        item.not_before = None;
                    }
                }
                if ended_now > 0 {
                    if state == JobItemState::Cancelled {
                        row.cancelled += ended_now;
                    } else {
                        row.failed += ended_now;
                    }
                    if row.lost < LAST + 1 {
                        row.lost = 0;
                    }
                }
                self.store
                    .job_items()
                    .end_queued(lease, state, Some(reason), &HashMap::new(), at)
                    .await
                    .map(|_| true)
            }
            Write::Append => {
                name = "append";
                let item = new_item(lease.job, 0, at);
                row.total += 1;
                wanted.items.insert(
                    item.id.as_uuid(),
                    ItemRow {
                        job,
                        state: "queued".to_owned(),
                        request: None,
                        error: None,
                        outcome: None,
                        started: None,
                        finished: None,
                        not_before: None,
                        claims: 0,
                    },
                );
                let position = u64::try_from(old.total).unwrap();
                self.store
                    .job_items()
                    .append(lease, &item)
                    .await
                    .map(|seq| seq == position)
            }
            Write::Renew => {
                name = "renew";
                let until = at + SignedDuration::from_secs(LEASE_S);
                row.lease = Some(until);
                match self.store.jobs().renew(lease, until, PATIENCE).await {
                    Ok(Some(_)) => Ok(true),
                    Ok(None) => Err(StoreError::LeaseLost { job: lease.job }),
                    Err(error) => Err(error),
                }
            }
            Write::SetPaused(paused) | Write::Release(paused) => {
                let release = matches!(write, Write::Release(_));
                name = if release { "release" } else { "set_paused" };
                let reason = if release && self.rng.percent(30) {
                    "error"
                } else {
                    "domain_paused"
                };
                let pause = paused.then(|| (at + self.rng.seconds(30, 600), reason));
                row.until = pause.map(|(until, _)| until);
                row.reason = pause.map(|(_, reason)| reason.to_owned());
                if *paused { "paused" } else { "running" }.clone_into(&mut row.state);
                if release {
                    row.worker = None;
                    row.lease = None;
                    self.store.jobs().release(lease, pause).await.map(|()| true)
                } else {
                    self.store
                        .jobs()
                        .set_paused(lease, pause)
                        .await
                        .map(|()| true)
                }
            }
            Write::End => {
                name = "finish_and_tell";
                row.worker = None;
                row.lease = None;
                row.until = None;
                row.reason = None;
                row.finished = Some(at);
                let result = finalize(&self.store, lease, None, at).await;
                if let Ok(done) = &result {
                    done.state.as_str().clone_into(&mut row.state);
                }
                result.map(|_| true)
            }
        };
        let after = snap(&self.store).await;
        self.note(format!(
            "server {} {name} on job {} (holds it: {mine}): {}",
            self.workers[w].server,
            lease.job,
            match &outcome {
                Ok(as_wanted) => format!("taken, answer as wanted: {as_wanted}"),
                Err(error) => format!("refused: {error}"),
            }
        ));
        match outcome {
            Ok(as_wanted) if mine => {
                if old.lease.is_some_and(|l| l <= at) {
                    self.count("a write after the lease ran out, unclaimed");
                }
                if !as_wanted {
                    self.fail(
                        &format!("S6 {name} answered other than the rows say"),
                        format!("job {job}: {old:?}"),
                    );
                }
                if after != wanted {
                    let items: Vec<_> = after
                        .items
                        .iter()
                        .filter(|(id, row)| wanted.items.get(*id) != Some(*row))
                        .map(|(id, row)| format!("item {id}: wanted {:?}, got {row:?}", wanted.items.get(id)))
                        .collect();
                    let sentence = if after.jobs[&job].lost == wanted.jobs[&job].lost {
                        "S6"
                    } else {
                        "S7"
                    };
                    self.fail(
                        &format!("{sentence} {name} wrote other than wanted"),
                        format!(
                            "job {job}: wanted {:?}, got {:?}; {items:?}",
                            wanted.jobs[&job], after.jobs[&job]
                        ),
                    );
                }
                if matches!(write, Write::Release(_) | Write::End) {
                    self.workers.swap_remove(w);
                }
            }
            Err(error) if !mine && error.is_lease_lost() => {
                self.count("a write refused as the lease was lost");
                if after != before {
                    self.fail(
                        &format!("S5 {name} without the lease changed rows"),
                        format!("job {job}: {old:?} became {:?}", after.jobs[&job]),
                    );
                }
                if self.rng.percent(60) {
                    self.workers.swap_remove(w);
                }
            }
            Ok(_) => {
                self.fail(
                    &format!("S5 {name} without the lease was taken"),
                    format!("job {job}: {old:?} became {:?}", after.jobs[&job]),
                );
                self.workers.swap_remove(w);
            }
            Err(error) => {
                self.fail(
                    &format!("S6 {name} with the lease failed"),
                    format!("job {job} (held: {mine}): {error:?}; {old:?}"),
                );
                self.workers.swap_remove(w);
            }
        }
    }

    /// One thing a runner does.
    async fn work(&mut self) {
        let w = self.rng.pick(self.workers.len());
        let job = self.workers[w].lease.job.as_uuid();
        let now_rows = snap(&self.store).await;
        let row = now_rows.jobs[&job].clone();
        let all: Vec<Uuid> = now_rows
            .items
            .iter()
            .filter(|(_, item)| item.job == job)
            .map(|(id, _)| *id)
            .collect();
        let open: Vec<Uuid> = all
            .iter()
            .copied()
            .filter(|id| now_rows.items[id].open())
            .collect();
        // Mostly an open item; now and then any, so an ended one too.
        let pool = if open.is_empty() || self.rng.percent(20) {
            &all
        } else {
            &open
        };
        let item = (!pool.is_empty()).then(|| pool[self.rng.pick(pool.len())]);
        let poisoned = self.poisoned.contains(&job) && row.lost <= LAST && !row.over(self.clock);
        let crawl = self.kinds[&job] == JobKind::Crawl;
        let choice = self.rng.below(100);
        // A runner vanishes with its server, and gives nothing back.
        if choice >= 97 || (poisoned && (20..46).contains(&choice)) {
            let gone = self.workers.swap_remove(w);
            self.note(format!("server {} loses its runner of job {}", gone.server, gone.lease.job));
            return;
        }
        let write = match (choice, item) {
            (0..=19, Some(id)) => Write::Start(id),
            (20..=41, Some(id)) => {
                let state = match self.rng.below(if row.cancel { 3 } else { 2 }) {
                    0 => JobItemState::Succeeded,
                    1 => JobItemState::Failed,
                    _ => JobItemState::Cancelled,
                };
                Write::Finish(vec![id], state)
            }
            (42..=45, Some(id)) if !poisoned => {
                let mut ids = vec![id];
                ids.extend(open.iter().copied().filter(|other| *other != id).take(2));
                Write::Finish(ids, JobItemState::Failed)
            }
            (46..=55, Some(id)) => Write::Defer(id),
            (56..=59, _) if crawl && all.len() < 8 => Write::Append,
            (68..=71, _) => Write::SetPaused(self.rng.percent(60)),
            (72..=77, _) => Write::Release(self.rng.percent(50)),
            (78..=96, _) => {
                let lost = row.lost > LAST;
                let queued = all.iter().any(|id| now_rows.items[id].state == "queued");
                let holds = row.worker == Some(self.workers[w].lease.token);
                if lost && holds && !row.over(self.clock) && !open.is_empty() {
                    self.count("a job given up as its workers were lost");
                }
                if open.is_empty() {
                    if crawl && all.len() < 8 && !row.over(self.clock) && self.rng.percent(50) {
                        Write::Append
                    } else {
                        Write::End
                    }
                } else if (row.over(self.clock) || lost) && queued {
                    Write::EndQueued
                } else if poisoned {
                    Write::Renew
                } else {
                    let state = if row.cancel {
                        JobItemState::Cancelled
                    } else if row.over(self.clock) || lost {
                        JobItemState::Failed
                    } else {
                        JobItemState::Succeeded
                    };
                    Write::Finish(vec![open[0]], state)
                }
            }
            _ => Write::Renew,
        };
        self.write(w, write).await;
    }

    /// What holds after every step, whatever the step was.
    async fn look(&mut self) {
        for line in rows_agree(&self.store).await {
            let kind = line.split(' ').next().unwrap_or_default().to_owned();
            self.fail(&format!("{kind} the rows do not agree"), line);
        }
        let rows = snap(&self.store).await;
        for (id, was) in &self.ended_items.clone() {
            if rows.items.get(id) != Some(was) {
                self.fail(
                    "S2 an item that had ended changed",
                    format!("item {id}: {was:?} became {:?}", rows.items.get(id)),
                );
                self.ended_items.remove(id);
            }
        }
        for (id, was) in &self.ended_jobs.clone() {
            if rows.jobs.get(id) != Some(was) {
                self.fail(
                    "S2 a job that had ended changed",
                    format!("job {id}: {was:?} became {:?}", rows.jobs.get(id)),
                );
                self.ended_jobs.remove(id);
            }
        }
        for (id, item) in rows.items {
            if !item.open() {
                self.ended_items.entry(id).or_insert(item);
            }
        }
        for (id, job) in rows.jobs {
            if job.finished.is_some() {
                self.ended_jobs.entry(id).or_insert(job);
            }
        }
    }
}

#[tokio::test]
async fn a_seeded_storm_on_the_jobs() {
    let db = TestDb::migrated().await;
    let key = common::seed_key(&db.store).await;
    let seed = seed();
    println!("seed {seed}, {STEPS} steps");
    let pool = PgPoolOptions::new()
        .max_connections(10)
        .connect(&db.url)
        .await
        .unwrap();
    let mut world = World {
        store: Store::from_pool(pool),
        rng: Rng(seed),
        clock: now(),
        key: key.id,
        workers: Vec::new(),
        jobs: Vec::new(),
        kinds: HashMap::new(),
        poisoned: BTreeSet::new(),
        tokens: BTreeSet::new(),
        ended_items: BTreeMap::new(),
        ended_jobs: BTreeMap::new(),
        fails: Fails::default(),
        seen: BTreeMap::new(),
        log: VecDeque::new(),
        step: 0,
    };
    for step in 0..STEPS {
        world.step = step;
        // The clock: a little each step, now and then past a lease, rarely far.
        world.clock += world.rng.seconds(0, 3);
        if world.rng.percent(4) {
            world.clock += world.rng.seconds(LEASE_S + 1, 150);
            world.note("more than a lease goes by".to_owned());
        } else if world.rng.below(400) == 0 {
            world.clock += world.rng.seconds(600, 1800);
            world.note("a long while goes by".to_owned());
        }
        let open = world.jobs.len() - world.ended_jobs.len();
        let choice = world.rng.below(100);
        let server = world.rng.pick(2);
        let room = RUNNING.saturating_sub(world.held(server).len());
        match choice {
            0..=6 if open < 12 => world.create().await,
            7..=18 if room > 0 => world.claim(server, false, room).await,
            19..=23 => {
                let limit = 1 + world.rng.pick(4);
                world.claim(server, true, limit).await;
            }
            24..=25 => world.cancel().await,
            _ if !world.workers.is_empty() => world.work().await,
            _ if world.jobs.len() < 3 => world.create().await,
            _ => world.claim(server, false, room).await,
        }
        world.look().await;
        if world.fails.0.len() >= 8 {
            println!("stopping the storm at step {step}: enough kinds of failure");
            break;
        }
    }

    // Every job ends: no more faults, one server claims and finishes all.
    let open_at_end = world.jobs.len() - world.ended_jobs.len();
    println!(
        "the storm made {} jobs, {} still open; now they are all worked to their end",
        world.jobs.len(),
        open_at_end
    );
    world.workers.clear();
    for round in 0..400 {
        if world.ended_jobs.len() == world.jobs.len() {
            println!("all jobs ended after {round} rounds");
            break;
        }
        world.step = STEPS + round;
        world.clock += SignedDuration::from_secs(LEASE_S + 1);
        world.claim(0, false, RUNNING).await;
        world.claim(0, true, RUNNING).await;
        for worker in std::mem::take(&mut world.workers) {
            if let Err(error) = complete(&world.store, worker.lease, world.clock).await {
                world.fail(
                    "S13 a job just claimed could not be worked to its end",
                    format!("job {}: {error:?}", worker.lease.job),
                );
            }
        }
        world.look().await;
    }
    let rows = snap(&world.store).await;
    let left: Vec<String> = rows
        .jobs
        .iter()
        .filter(|(_, job)| job.finished.is_none())
        .map(|(id, job)| format!("{id}: {job:?}"))
        .collect();
    if !left.is_empty() {
        world.fail("S13 jobs never ended", left.join("; "));
    }

    let mut states: BTreeMap<String, u32> = BTreeMap::new();
    for job in rows.jobs.values() {
        *states.entry(job.state.clone()).or_default() += 1;
    }
    println!("jobs by state at the end: {states:?}");
    println!("items: {}", rows.items.len());
    println!("what the storm met: {:?}", world.seen);
    world.fails.say(&[
        "S1 a job's counters are what its items say",
        "S2 an item ends once, and no request is named twice",
        "S3 every claim writes a token of its own",
        "S4 no claim takes a job that is held",
        "S5 a write without the lease is refused and changes nothing",
        "S6 a write with the lease is taken and writes what was asked",
        "S7 lost workers are counted, and only those",
        "S9 a job ends in the state its items call for",
        "S10 a cancel marks an open job and nothing else",
        "S11 a job that is over is claimed to be ended",
        "S12 a job on its last chance is first and apart",
        "S13 every job ends",
        "S14 an ended job has one end event, an open one none",
    ]);
    let mut failures = world.fails.report();
    for moment in [
        "a write refused as the lease was lost",
        "a job taken over from a lost worker",
        "a claim of a job on its last chance or past it",
        "a job given up as its workers were lost",
        "an ended item ended again",
        "cancel of an ended job",
        "a write after the lease ran out, unclaimed",
    ] {
        if world.seen.contains_key(moment) {
            println!("PASS the storm came to: {moment}");
        } else {
            failures.push_str(&format!("\n- not met (the storm itself): {moment}"));
        }
    }
    assert!(failures.is_empty(), "seed {seed}:{failures}");
}

/// What the runners and the servers of the second test share.
struct Shared {
    store: Store,
    start: Timestamp,
    /// Which token works each job, by the runners' own word.
    owners: Mutex<HashMap<JobId, Uuid>>,
    fails: Mutex<Fails>,
    refused: Mutex<u32>,
}

impl Shared {
    fn fail(&self, kind: &str, detail: String) {
        self.fails.lock().unwrap().add(kind, || detail);
    }

    fn give_up_ownership(&self, lease: Lease) {
        let mut owners = self.owners.lock().unwrap();
        if owners.get(&lease.job) == Some(&lease.token) {
            owners.remove(&lease.job);
        }
    }
}

async fn run(shared: Arc<Shared>, lease: Lease, mut rng: Rng) {
    let result: Result<(), StoreError> = async {
        let at = shared.start;
        let until = at + SignedDuration::from_secs(LEASE_S);
        let (jobs, items) = (shared.store.jobs(), shared.store.job_items());
        loop {
            tokio::time::sleep(Duration::from_millis(rng.below(4))).await;
            // It vanishes: nothing is given back, the lease stands.
            if rng.below(300) == 0 {
                return Ok(());
            }
            let Some(job) = jobs.renew(lease, until, PATIENCE).await? else {
                shared.fail(
                    "S4 a runner lost a lease that could not run out",
                    format!("job {}", lease.job),
                );
                return Ok(());
            };
            let open = items.open(job.id).await?;
            if open.is_empty() || job.cancel_requested || job.deadline.is_some_and(|d| d <= at) {
                shared.give_up_ownership(lease);
                return complete(&shared.store, lease, at).await;
            }
            if rng.below(40) == 0 {
                shared.give_up_ownership(lease);
                return jobs.release(lease, None).await;
            }
            let item = open[rng.pick(open.len())].clone();
            let request = item.request_id.unwrap_or_else(RequestId::new);
            items.start(lease, item.id, Some(request), at).await?;
            tokio::time::sleep(Duration::from_millis(rng.below(4))).await;
            if rng.percent(20) {
                items.defer(lease, item.id, None, None).await?;
                continue;
            }
            let state = if rng.percent(80) {
                JobItemState::Succeeded
            } else {
                JobItemState::Failed
            };
            let ok = state == JobItemState::Succeeded;
            let done = JobItem {
                state,
                request_id: Some(request),
                outcome: ok.then_some(Outcome::Ok),
                error: (!ok).then(|| "failed by the storm".to_owned()),
                finished_at: Some(at),
                ..item
            };
            items.finish(lease, &done).await?;
        }
    }
    .await;
    if let Err(error) = result {
        if error.is_lease_lost() {
            *shared.refused.lock().unwrap() += 1;
        }
        shared.fail(
            "S4 a runner's write failed though no lease could run out",
            format!("job {}: {error:?}", lease.job),
        );
    }
}

async fn server(shared: Arc<Shared>, number: u64, seed: u64) {
    let mut rng = Rng(seed ^ (number + 1).wrapping_mul(0x5851_f42d_4c95_7f2d));
    let mut runners: Vec<(JobId, tokio::task::JoinHandle<()>)> = Vec::new();
    let at = shared.start;
    let until = at + SignedDuration::from_secs(LEASE_S);
    let deadline = tokio::time::Instant::now() + Duration::from_secs(90);
    loop {
        runners.retain(|(_, handle)| !handle.is_finished());
        for over in [false, true] {
            let held: Vec<JobId> = runners.iter().map(|(job, _)| *job).collect();
            let limit = if over {
                4
            } else {
                u32::try_from(RUNNING.saturating_sub(held.len())).unwrap()
            };
            if limit == 0 {
                continue;
            }
            let token = Uuid::now_v7();
            let repo = shared.store.jobs();
            let claimed = if over {
                repo.claim_over(token, at, until, limit, &held).await
            } else {
                repo.claim(token, at, until, limit, &held).await
            };
            match claimed {
                Ok(jobs) => {
                    for job in jobs {
                        let other = shared.owners.lock().unwrap().insert(job.id, token);
                        if let Some(other) = other {
                            shared.fail(
                                "S4 a job was claimed while another runner worked it",
                                format!("job {} by {token}, worked under {other}", job.id),
                            );
                        }
                        let lease = Lease::new(job.id, token);
                        let task = run(Arc::clone(&shared), lease, Rng(rng.next()));
                        runners.push((job.id, tokio::spawn(task)));
                    }
                }
                Err(error) => shared.fail("S4 a claim failed", format!("{error:?}")),
            }
        }
        // Done once there is nothing to claim and nobody at work.
        if runners.is_empty() {
            let waiting: i64 = sqlx::query_scalar(
                "SELECT count(*) FROM jobs WHERE finished_at IS NULL AND lease_until IS NULL",
            )
            .fetch_one(shared.store.pool())
            .await
            .unwrap();
            if waiting == 0 {
                return;
            }
        }
        if tokio::time::Instant::now() > deadline {
            shared.fail(
                "S13 the runners did not come to an end in 90 s",
                format!("server {number} still has {} runners", runners.len()),
            );
            for (_, handle) in runners {
                handle.abort();
            }
            return;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn runners_of_two_servers_at_once() {
    let db = TestDb::migrated().await;
    let key = common::seed_key(&db.store).await;
    let seed = seed();
    let mut rng = Rng(seed);
    let pool = PgPoolOptions::new()
        .max_connections(16)
        .connect(&db.url)
        .await
        .unwrap();
    let shared = Arc::new(Shared {
        store: Store::from_pool(pool),
        start: now(),
        owners: Mutex::default(),
        fails: Mutex::default(),
        refused: Mutex::default(),
    });
    let mut ids = Vec::new();
    for _ in 0..80 {
        let mut job = new_job(key.id, shared.start, 3 + u32::try_from(rng.below(6)).unwrap());
        if rng.percent(8) {
            job.deadline = Some(shared.start);
        }
        if rng.percent(40) {
            job.webhook_url = Some("https://hooks.example.org/x".to_owned());
            job.webhook_secret = Some(SealedSecret::new(vec![1, 2, 3]));
        }
        let all: Vec<JobItem> = (0..job.items_total)
            .map(|seq| new_item(job.id, u64::from(seq), shared.start))
            .collect();
        shared
            .store
            .jobs()
            .create(&job, &all, shared.start)
            .await
            .unwrap();
        ids.push(job.id);
    }

    let servers: Vec<_> = (0..2)
        .map(|number| tokio::spawn(server(Arc::clone(&shared), number, seed)))
        .collect();
    let caller = {
        let shared = Arc::clone(&shared);
        let ids = ids.clone();
        let mut rng = Rng(seed ^ 0xca11);
        tokio::spawn(async move {
            for _ in 0..40 {
                tokio::time::sleep(Duration::from_millis(rng.below(40))).await;
                let id = ids[rng.pick(ids.len())];
                if let Err(error) = shared.store.jobs().request_cancel(id).await {
                    shared.fail("S10 a cancel failed", format!("job {id}: {error:?}"));
                }
            }
        })
    };
    let mut looks = 0_u32;
    while servers.iter().any(|server| !server.is_finished()) {
        for line in rows_agree(&shared.store).await {
            let kind = line.split(' ').next().unwrap_or_default().to_owned();
            shared.fail(&format!("{kind} the rows did not agree, seen while others wrote"), line);
        }
        looks += 1;
        tokio::time::sleep(Duration::from_millis(3)).await;
    }
    for server in servers {
        server.await.unwrap();
    }
    caller.await.unwrap();

    // The vanished runners' leases run out, and what is left is ended.
    let mut at = shared.start;
    let mut rounds = 0;
    loop {
        rounds += 1;
        at += SignedDuration::from_secs(LEASE_S + 1);
        let until = at + SignedDuration::from_secs(LEASE_S);
        let token = Uuid::now_v7();
        let mut claimed = shared
            .store
            .jobs()
            .claim(token, at, until, 4, &[])
            .await
            .unwrap();
        for job in &claimed {
            if let Err(error) = complete(&shared.store, Lease::new(job.id, token), at).await {
                shared.fail("S13 a job could not be ended", format!("{}: {error:?}", job.id));
            }
        }
        let token = Uuid::now_v7();
        let over = shared
            .store
            .jobs()
            .claim_over(token, at, until, 4, &[])
            .await
            .unwrap();
        for job in &over {
            if let Err(error) = complete(&shared.store, Lease::new(job.id, token), at).await {
                shared.fail("S13 a job could not be ended", format!("{}: {error:?}", job.id));
            }
        }
        claimed.extend(over);
        let open = snap(&shared.store)
            .await
            .jobs
            .values()
            .filter(|job| job.finished.is_none())
            .count();
        if open == 0 {
            break;
        }
        if rounds == 100 {
            shared.fail("S13 jobs never ended", format!("{open} open after {rounds} rounds"));
            break;
        }
    }
    for line in rows_agree(&shared.store).await {
        let kind = line.split(' ').next().unwrap_or_default().to_owned();
        shared.fail(&format!("{kind} the rows do not agree at the end"), line);
    }

    let mut states: BTreeMap<String, u32> = BTreeMap::new();
    for job in snap(&shared.store).await.jobs.values() {
        *states.entry(job.state.clone()).or_default() += 1;
    }
    println!(
        "seed {seed}: 80 jobs, the rows read {looks} times while the runners wrote, {} writes refused, \
         {rounds} rounds afterwards, jobs by state {states:?}",
        shared.refused.lock().unwrap()
    );
    let fails = shared.fails.lock().unwrap();
    fails.say(&[
        "S1 the counters are the items' while two servers' runners write",
        "S2 no request is named twice then",
        "S4 no job is worked by two runners at once",
        "S9 each job ends in the state its items call for",
        "S10 a caller's cancel is taken at any moment",
        "S13 every job ends, those of vanished runners too",
        "S14 each ended job has its one event",
    ]);
    let failures = fails.report();
    assert!(failures.is_empty(), "seed {seed}:{failures}");
}
