//! The `jobs`, `job_items` and `crawl_frontier` tables.
//!
//! A job is worked by one worker at a time. The worker claims it with
//! `SELECT ... FOR UPDATE SKIP LOCKED` under a lease that it renews while
//! it works ([`JobRepo::claim`], [`JobRepo::renew`]); a job whose lease ran
//! out is claimed again, by the same process after a restart or by another
//! one. The items of a claimed job are its worker's: it reads the open ones
//! and writes each back as it ends, together with the job's counters.
//!
//! A crawl grows as it is worked: its worker adds an item for every page it
//! asks for ([`JobItemRepo::append`]) and keeps the crawl's frontier, one
//! entry per address the crawl knows ([`FrontierRepo`]). An entry is
//! claimed for its item with `SELECT ... FOR UPDATE SKIP LOCKED`
//! ([`FrontierRepo::claim`]), so that no page is asked for twice even when
//! the job changed hands.
//!
//! # The lease is the fencing token
//!
//! A claim writes a token of its own into the job's `worker`, new for
//! every claim ([`JobRepo::claim`], [`JobRepo::create_leased`]). Every
//! write a worker makes of a job it holds names its [`Lease`], and writes
//! only while the job still carries that token: a worker whose lease ran
//! out and was claimed by another (another server, or this one again)
//! writes nothing more of the job, and is told so
//! ([`StoreError::LeaseLost`]). The check and the write are one: each
//! write locks the job's row, so that no claim moves the job between them
//! (QA round four, F249: the fence of a server that may have lost its
//! database's lock stops new statements, not one that was under way).

use std::collections::HashMap;
use std::fmt;
use std::str::FromStr;

use jiff::Timestamp;
use jiff_sqlx::ToSqlx as _;
use kage_core::domain::{
    Attempt, FetchRecord, FrontierEntry, FrontierState, Job, JobItem, JobItemState, JobKind,
    JobState, Level, SessionId, WebhookDelivery,
};
use kage_core::ids::{ApiKeyId, FrontierId, JobId, JobItemId, RequestId};
use kage_core::outcome::Outcome;
use kage_core::secret::SealedSecret;
use sqlx::PgConnection;
use uuid::Uuid;

use super::fetch::{AttemptRow, ResultRow, level_of};
use super::webhooks::WebhookRepo;
use super::{
    Write, begin_booking, begin_record, begin_renewal, begin_unbounded, begin_unbounded_record,
    page_limit, repository,
};
use crate::StoreError;
use crate::convert::{
    bits_to_i64, bits_to_u64, from_json, parse, parse_opt, text, text_opt, to_i32, to_i64, to_json,
    to_json_opt, to_u32, to_u64,
};

/// How many items one statement inserts.
const INSERT_CHUNK: usize = 500;

/// How many rows one statement of a deletion removes.
const DELETE_CHUNK: i64 = 500;

repository!(
    /// Jobs: batch, flow and crawl.
    JobRepo
);

struct JobRow {
    id: Uuid,
    api_key_id: Uuid,
    kind: String,
    state: String,
    spec: serde_json::Value,
    idempotency_key: Option<String>,
    idempotency_hash: Option<Vec<u8>>,
    idempotency_until: Option<jiff_sqlx::Timestamp>,
    origin: String,
    webhook_url: Option<String>,
    webhook_secret: Option<Vec<u8>>,
    items_total: i32,
    items_succeeded: i32,
    items_failed: i32,
    items_cancelled: i32,
    lost_leases: i32,
    cancel_requested: bool,
    error: Option<String>,
    deadline: Option<jiff_sqlx::Timestamp>,
    paused_until: Option<jiff_sqlx::Timestamp>,
    paused_reason: Option<String>,
    created_at: Timestamp,
    started_at: Option<jiff_sqlx::Timestamp>,
    finished_at: Option<jiff_sqlx::Timestamp>,
}

impl TryFrom<JobRow> for Job {
    type Error = StoreError;

    fn try_from(row: JobRow) -> Result<Self, StoreError> {
        const TABLE: &str = "jobs";
        let idempotency_hash = row
            .idempotency_hash
            .map(|hash| {
                <[u8; 32]>::try_from(hash).map_err(|_| StoreError::Corrupt {
                    table: TABLE,
                    column: "idempotency_hash",
                    reason: "not 32 bytes".to_owned(),
                })
            })
            .transpose()?;
        Ok(Self {
            id: JobId::from_uuid(row.id),
            api_key_id: ApiKeyId::from_uuid(row.api_key_id),
            kind: parse((TABLE, "kind"), &row.kind)?,
            state: parse((TABLE, "state"), &row.state)?,
            spec: row.spec,
            idempotency_key: row.idempotency_key,
            idempotency_hash,
            idempotency_until: row.idempotency_until.map(jiff_sqlx::Timestamp::to_jiff),
            origin: parse((TABLE, "origin"), &row.origin)?,
            webhook_url: row.webhook_url,
            webhook_secret: row.webhook_secret.map(SealedSecret::new),
            items_total: to_u32((TABLE, "items_total"), row.items_total)?,
            items_succeeded: to_u32((TABLE, "items_succeeded"), row.items_succeeded)?,
            items_failed: to_u32((TABLE, "items_failed"), row.items_failed)?,
            items_cancelled: to_u32((TABLE, "items_cancelled"), row.items_cancelled)?,
            lost_leases: to_u32((TABLE, "lost_leases"), row.lost_leases)?,
            cancel_requested: row.cancel_requested,
            error: row.error,
            deadline: row.deadline.map(jiff_sqlx::Timestamp::to_jiff),
            paused_until: row.paused_until.map(jiff_sqlx::Timestamp::to_jiff),
            paused_reason: row.paused_reason,
            created_at: row.created_at,
            started_at: row.started_at.map(jiff_sqlx::Timestamp::to_jiff),
            finished_at: row.finished_at.map(jiff_sqlx::Timestamp::to_jiff),
        })
    }
}

/// What storing a new job came to.
#[derive(Debug, Clone, PartialEq)]
pub enum Created {
    /// The job and its items are stored.
    New,
    /// The key already made a job under this idempotency key, and the key
    /// still names it: nothing was stored.
    Existing(Box<Job>),
}

/// A place in a list of jobs, newest first ([`JobRepo::list_of_key`]): the
/// last job of a page. The next page holds the jobs older than it, so a job
/// that is accepted meanwhile moves no other from its page, and the place
/// is still one when that job is deleted. Written and read as
/// `<created_at in microseconds>_<id>`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct JobCursor {
    created_at: Timestamp,
    id: JobId,
}

impl JobCursor {
    /// The place of `job`.
    pub const fn of(job: &Job) -> Self {
        Self {
            created_at: job.created_at,
            id: job.id,
        }
    }
}

impl fmt::Display for JobCursor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}_{}", self.created_at.as_microsecond(), self.id)
    }
}

/// The text is no [`JobCursor`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("not the next_cursor of a list of jobs")]
pub struct NoJobCursor;

impl FromStr for JobCursor {
    type Err = NoJobCursor;

    fn from_str(text: &str) -> Result<Self, NoJobCursor> {
        let (micros, id) = text.split_once('_').ok_or(NoJobCursor)?;
        // No job is older than the epoch: a moment before it could be one
        // the database has no value for.
        let created_at = micros
            .parse::<u64>()
            .ok()
            .and_then(|micros| i64::try_from(micros).ok())
            .and_then(|micros| Timestamp::from_microsecond(micros).ok())
            .ok_or(NoJobCursor)?;
        let id = id.parse().map_err(|_| NoJobCursor)?;
        Ok(Self { created_at, id })
    }
}

/// How one item's end moves its job's counters.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Tally {
    /// Items that succeeded.
    pub succeeded: u32,
    /// Items that failed.
    pub failed: u32,
    /// Items that were cancelled.
    pub cancelled: u32,
}

impl Tally {
    /// The tally of one item that ended in `state`; nothing for a state
    /// that is not an end.
    pub const fn of(state: JobItemState) -> Self {
        let (succeeded, failed, cancelled) = match state {
            JobItemState::Succeeded => (1, 0, 0),
            JobItemState::Failed => (0, 1, 0),
            JobItemState::Cancelled => (0, 0, 1),
            JobItemState::Queued | JobItemState::Running => (0, 0, 0),
        };
        Self {
            succeeded,
            failed,
            cancelled,
        }
    }
}

/// How many jobs of a kind are in a state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct JobCount {
    /// The kind.
    pub kind: JobKind,
    /// The state.
    pub state: JobState,
    /// How many.
    pub jobs: u64,
}

/// What one key has open ([`JobRepo::open_of_key`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OpenOfKey {
    /// The jobs it asked for that are queued, running or paused (a fetch
    /// carried on as a job is not one).
    pub jobs: u64,
    /// The items of those jobs that wait; for a crawl, the pages it may
    /// still ask for: its `max_pages` less the items it has begun, and
    /// never fewer than its items that wait.
    pub queued_items: u64,
}

/// An open crawl of a key ([`JobRepo::open_crawls_of_key`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenCrawl {
    /// The seeds it was asked with.
    pub seeds: Vec<String>,
    /// How many pages it may still ask for beyond its items.
    pub left: u64,
}

/// The lease a worker holds a job under: the job, and the token its claim
/// wrote into the job's `worker` (QA round four, F249). A write that names
/// a lease the job no longer carries (another claim took the job, it was
/// given back or ended, or it is gone) writes nothing and fails with
/// [`StoreError::LeaseLost`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Lease {
    /// The job.
    pub job: JobId,
    /// The token of the claim that holds it.
    pub token: Uuid,
}

impl Lease {
    /// The lease of `job` under the claim token `token`.
    pub const fn new(job: JobId, token: Uuid) -> Self {
        Self { job, token }
    }

    /// The error of a write under this lease that found the job not held
    /// under it.
    pub(super) const fn lost(self) -> StoreError {
        StoreError::LeaseLost { job: self.job }
    }
}

/// Locks the row of a job held under `lease` for the rest of the
/// transaction, against a claim (which skips a locked row) and the job's
/// other writes; fails with [`StoreError::LeaseLost`] when the job does not
/// carry the lease's token. The first statement of every transaction that
/// writes a held job: the job's row is always locked before its items' or
/// its frontier's, so that two writes of one job never wait for each other
/// in a circle.
pub(super) async fn hold(connection: &mut PgConnection, lease: Lease) -> Result<(), StoreError> {
    let held = sqlx::query_scalar!(
        "SELECT id FROM jobs WHERE id = $1 AND worker = $2 FOR NO KEY UPDATE",
        lease.job.as_uuid(),
        lease.token,
    )
    .fetch_optional(&mut *connection)
    .await?;
    if held.is_none() {
        return Err(lease.lost());
    }
    Ok(())
}

/// Inserts the items of a new job, a chunk per statement.
async fn insert_items(
    connection: &mut PgConnection,
    job_id: JobId,
    items: &[JobItem],
) -> Result<(), StoreError> {
    for chunk in items.chunks(INSERT_CHUNK) {
        let mut ids = Vec::with_capacity(chunk.len());
        let mut seqs = Vec::with_capacity(chunk.len());
        let mut states = Vec::with_capacity(chunk.len());
        let mut inputs = Vec::with_capacity(chunk.len());
        let mut sites = Vec::with_capacity(chunk.len());
        let mut requests = Vec::with_capacity(chunk.len());
        let mut created = Vec::with_capacity(chunk.len());
        let mut started = Vec::with_capacity(chunk.len());
        for item in chunk {
            ids.push(item.id.as_uuid());
            seqs.push(to_i64(("job_items", "seq"), item.seq)?);
            states.push(item.state.as_str().to_owned());
            inputs.push(item.input.clone());
            sites.push(item.site.clone());
            requests.push(item.request_id.map(|id| id.as_uuid()));
            created.push(item.created_at.to_sqlx());
            started.push(item.started_at.map(Timestamp::to_sqlx));
        }
        sqlx::query!(
            "INSERT INTO job_items (id, job_id, seq, state, input, site, request_id,
                                    created_at, started_at)
             SELECT item.id, $1, item.seq, item.state, item.input, item.site,
                    item.request_id, item.created_at, item.started_at
             FROM UNNEST($2::uuid[], $3::bigint[], $4::text[], $5::jsonb[], $6::text[],
                         $7::uuid[], $8::timestamptz[], $9::timestamptz[])
                  AS item (id, seq, state, input, site, request_id, created_at, started_at)",
            job_id.as_uuid(),
            &ids,
            &seqs,
            &states,
            &inputs,
            &sites as _,
            &requests as _,
            &created as _,
            &started as _,
        )
        .execute(&mut *connection)
        .await?;
    }
    Ok(())
}

impl JobRepo<'_> {
    /// Stores a new job without items.
    ///
    /// # Errors
    ///
    /// [`StoreError::Conflict`] when the key already has a job with this
    /// idempotency key.
    pub async fn insert(&self, job: &Job) -> Result<(), StoreError> {
        match self.create(job, &[], job.created_at).await? {
            Created::New => Ok(()),
            Created::Existing(_) => Err(StoreError::Conflict {
                constraint: "jobs_api_key_id_idempotency_key_key".to_owned(),
            }),
        }
    }

    /// Stores a new job with its items, all or nothing. An idempotency key
    /// that still names an earlier job of the same key stores nothing and
    /// returns that job; one whose time is over is let go first.
    ///
    /// # Errors
    ///
    /// Fails when a statement fails or a counter is out of range.
    pub async fn create(
        &self,
        job: &Job,
        items: &[JobItem],
        now: Timestamp,
    ) -> Result<Created, StoreError> {
        self.create_with(job, items, now, None, None).await
    }

    /// As [`Self::create`], for a crawl, with what it shows until its worker
    /// begins (`crawl`, its `max_pages` among it): no crawl is ever stored
    /// without, and so none counts for more pages than it may read.
    ///
    /// # Errors
    ///
    /// As [`Self::create`].
    pub async fn create_crawl(
        &self,
        job: &Job,
        items: &[JobItem],
        now: Timestamp,
        crawl: &serde_json::Value,
    ) -> Result<Created, StoreError> {
        self.create_with(job, items, now, None, Some(crawl)).await
    }

    /// Stores a new job that a worker holds from its first moment, under a
    /// lease until `lease_until`: a fetch that is under way in that worker
    /// and is carried on as a job. No other worker claims it while the
    /// lease is renewed. `token` is the lease's, new for this job
    /// ([`Lease`]). The requests its items name, accepted by themselves
    /// under the job's key, are made the job's in the same transaction; one that is not written
    /// yet is made the job's when its end is written under the lease
    /// ([`super::ResultRepo::insert_under`]; review of #113).
    ///
    /// # Errors
    ///
    /// As [`Self::create`].
    pub async fn create_leased(
        &self,
        job: &Job,
        items: &[JobItem],
        now: Timestamp,
        token: Uuid,
        lease_until: Timestamp,
    ) -> Result<Created, StoreError> {
        self.create_with(job, items, now, Some((token, lease_until)), None)
            .await
    }

    async fn create_with(
        &self,
        job: &Job,
        items: &[JobItem],
        now: Timestamp,
        lease: Option<(Uuid, Timestamp)>,
        crawl: Option<&serde_json::Value>,
    ) -> Result<Created, StoreError> {
        const TABLE: &str = "jobs";
        // A job under a lease is a fetch under way: its site may have been
        // asked, and its caller waits for the job. Nothing has begun of any
        // other.
        let mut transaction = match lease {
            Some(_) => begin_booking(self.places).await?,
            None => Write::placeless(self.pool.begin().await?),
        };
        if let Some(key) = &job.idempotency_key {
            // A key whose time is over names nothing any more.
            sqlx::query!(
                "UPDATE jobs SET idempotency_key = NULL
                 WHERE api_key_id = $1 AND idempotency_key = $2
                   AND idempotency_until IS NOT NULL AND idempotency_until <= $3",
                job.api_key_id.as_uuid(),
                key,
                now.to_sqlx(),
            )
            .execute(&mut *transaction)
            .await?;
        }
        let inserted = sqlx::query!(
            "INSERT INTO jobs (id, api_key_id, kind, state, spec, idempotency_key,
                               idempotency_hash, idempotency_until, origin, webhook_url,
                               webhook_secret, items_total, items_succeeded, items_failed,
                               items_cancelled, cancel_requested, error, deadline, paused_until,
                               paused_reason, created_at, started_at, finished_at, worker,
                               lease_until)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17,
                     $18, $19, $20, $21, $22, $23, $24, $25)
             ON CONFLICT (api_key_id, idempotency_key) DO NOTHING",
            job.id.as_uuid(),
            job.api_key_id.as_uuid(),
            job.kind.as_str(),
            job.state.as_str(),
            job.spec,
            job.idempotency_key,
            job.idempotency_hash.as_ref().map(<[u8; 32]>::as_slice),
            job.idempotency_until.map(Timestamp::to_sqlx),
            job.origin.as_str(),
            job.webhook_url,
            job.webhook_secret.as_ref().map(SealedSecret::as_bytes),
            to_i32((TABLE, "items_total"), job.items_total)?,
            to_i32((TABLE, "items_succeeded"), job.items_succeeded)?,
            to_i32((TABLE, "items_failed"), job.items_failed)?,
            to_i32((TABLE, "items_cancelled"), job.items_cancelled)?,
            job.cancel_requested,
            job.error,
            job.deadline.map(Timestamp::to_sqlx),
            job.paused_until.map(Timestamp::to_sqlx),
            job.paused_reason,
            job.created_at.to_sqlx(),
            job.started_at.map(Timestamp::to_sqlx),
            job.finished_at.map(Timestamp::to_sqlx),
            lease.map(|(worker, _)| worker),
            lease.map(|(_, until)| until.to_sqlx()),
        )
        .execute(&mut *transaction)
        .await?;
        if inserted.rows_affected() == 0 {
            transaction.rollback().await?;
            let key = job.idempotency_key.as_deref().unwrap_or_default();
            return match self.find_by_idempotency_key(job.api_key_id, key).await? {
                Some(existing) => Ok(Created::Existing(Box::new(existing))),
                // It was there a moment ago and is gone: the caller asks again.
                None => Err(StoreError::Conflict {
                    constraint: "jobs_api_key_id_idempotency_key_key".to_owned(),
                }),
            };
        }
        if let Some(crawl) = crawl {
            sqlx::query!(
                "UPDATE jobs SET crawl = $2
             WHERE id = $1 AND worker IS NULL AND finished_at IS NULL",
                job.id.as_uuid(),
                crawl
            )
            .execute(&mut *transaction)
            .await?;
        }
        insert_items(&mut transaction, job.id, items).await?;
        if lease.is_some() {
            let requests: Vec<Uuid> = items
                .iter()
                .filter_map(|item| item.request_id.map(|id| id.as_uuid()))
                .collect();
            sqlx::query!(
                "UPDATE requests SET job_id = $1
                 WHERE id = ANY($2) AND job_id IS NULL AND api_key_id = $3",
                job.id.as_uuid(),
                &requests,
                job.api_key_id.as_uuid(),
            )
            .execute(&mut *transaction)
            .await?;
        }
        transaction.commit().await?;
        Ok(Created::New)
    }

    /// The job with this id.
    ///
    /// # Errors
    ///
    /// Fails when the query fails or the row does not parse.
    pub async fn get(&self, id: JobId) -> Result<Option<Job>, StoreError> {
        sqlx::query_as!(
            JobRow,
            "SELECT id, api_key_id, kind, state, spec, idempotency_key, idempotency_hash,
                    idempotency_until, origin, webhook_url, webhook_secret, items_total,
                    items_succeeded, items_failed, items_cancelled, cancel_requested, error,
                    deadline, paused_until, paused_reason, created_at, started_at, finished_at,
                    lost_leases
             FROM jobs WHERE id = $1",
            id.as_uuid(),
        )
        .fetch_optional(self.pool)
        .await?
        .map(Job::try_from)
        .transpose()
    }

    /// A page of the jobs of one key, newest first; another key's job is
    /// never among them. Pass the place of the last job of the page before
    /// as `before` to continue.
    ///
    /// # Errors
    ///
    /// Fails when the query fails or a row does not parse.
    pub async fn list_of_key(
        &self,
        api_key_id: ApiKeyId,
        before: Option<JobCursor>,
        limit: u32,
    ) -> Result<Vec<Job>, StoreError> {
        // `jobs_key_created_idx` serves the key, the bound and the order.
        sqlx::query_as!(
            JobRow,
            "SELECT id, api_key_id, kind, state, spec, idempotency_key, idempotency_hash,
                    idempotency_until, origin, webhook_url, webhook_secret, items_total,
                    items_succeeded, items_failed, items_cancelled, cancel_requested, error,
                    deadline, paused_until, paused_reason, created_at, started_at, finished_at,
                    lost_leases
             FROM jobs
             WHERE api_key_id = $1
               AND (created_at, id) < (COALESCE($2::timestamptz, 'infinity'), $3::uuid)
             ORDER BY created_at DESC, id DESC
             LIMIT $4",
            api_key_id.as_uuid(),
            before.map(|before| before.created_at.to_sqlx()),
            before.map_or(Uuid::max(), |before| before.id.as_uuid()),
            page_limit(limit),
        )
        .fetch_all(self.pool)
        .await?
        .into_iter()
        .map(Job::try_from)
        .collect()
    }

    /// A page of the jobs of every key, newest first: for the operator at
    /// the command line, never for a key ([`Self::list_of_key`]). No index
    /// has this order: the table is read whole, which holds the jobs of
    /// `jobs.retention_days` and is asked for by hand.
    ///
    /// # Errors
    ///
    /// Fails when the query fails or a row does not parse.
    pub async fn list_of_all_keys(
        &self,
        before: Option<JobCursor>,
        limit: u32,
    ) -> Result<Vec<Job>, StoreError> {
        sqlx::query_as!(
            JobRow,
            "SELECT id, api_key_id, kind, state, spec, idempotency_key, idempotency_hash,
                    idempotency_until, origin, webhook_url, webhook_secret, items_total,
                    items_succeeded, items_failed, items_cancelled, cancel_requested, error,
                    deadline, paused_until, paused_reason, created_at, started_at, finished_at,
                    lost_leases
             FROM jobs
             WHERE (created_at, id) < (COALESCE($1::timestamptz, 'infinity'), $2::uuid)
             ORDER BY created_at DESC, id DESC
             LIMIT $3",
            before.map(|before| before.created_at.to_sqlx()),
            before.map_or(Uuid::max(), |before| before.id.as_uuid()),
            page_limit(limit),
        )
        .fetch_all(self.pool)
        .await?
        .into_iter()
        .map(Job::try_from)
        .collect()
    }

    /// The job a key created with this idempotency key, if any.
    ///
    /// # Errors
    ///
    /// Fails when the query fails or the row does not parse.
    pub async fn find_by_idempotency_key(
        &self,
        api_key_id: ApiKeyId,
        idempotency_key: &str,
    ) -> Result<Option<Job>, StoreError> {
        sqlx::query_as!(
            JobRow,
            "SELECT id, api_key_id, kind, state, spec, idempotency_key, idempotency_hash,
                    idempotency_until, origin, webhook_url, webhook_secret, items_total,
                    items_succeeded, items_failed, items_cancelled, cancel_requested, error,
                    deadline, paused_until, paused_reason, created_at, started_at, finished_at,
                    lost_leases
             FROM jobs WHERE api_key_id = $1 AND idempotency_key = $2",
            api_key_id.as_uuid(),
            idempotency_key,
        )
        .fetch_optional(self.pool)
        .await?
        .map(Job::try_from)
        .transpose()
    }

    /// Writes back everything about a job that changes during its life:
    /// state, counters, the cancel flag, the error, the pause and the
    /// timestamps. Returns whether the job exists.
    ///
    /// # Errors
    ///
    /// Fails when the query fails or a counter is out of range.
    pub async fn update(&self, job: &Job) -> Result<bool, StoreError> {
        const TABLE: &str = "jobs";
        let done = sqlx::query!(
            "UPDATE jobs
             SET state = $2, items_total = $3, items_succeeded = $4, items_failed = $5,
                 items_cancelled = $6, cancel_requested = $7, error = $8, started_at = $9,
                 finished_at = $10, paused_until = $11, paused_reason = $12
             WHERE id = $1",
            job.id.as_uuid(),
            job.state.as_str(),
            to_i32((TABLE, "items_total"), job.items_total)?,
            to_i32((TABLE, "items_succeeded"), job.items_succeeded)?,
            to_i32((TABLE, "items_failed"), job.items_failed)?,
            to_i32((TABLE, "items_cancelled"), job.items_cancelled)?,
            job.cancel_requested,
            job.error,
            job.started_at.map(Timestamp::to_sqlx),
            job.finished_at.map(Timestamp::to_sqlx),
            job.paused_until.map(Timestamp::to_sqlx),
            job.paused_reason,
        )
        .execute(self.pool)
        .await?;
        Ok(done.rows_affected() == 1)
    }

    /// Claims up to `limit` jobs that nobody works: queued ones, and
    /// running or paused ones whose worker's lease ran out, oldest first,
    /// each under a lease until `lease_until`. A paused job is left alone
    /// until what it waits for is over, unless it was cancelled or its
    /// deadline came meanwhile; one whose last run failed inside (`release`
    /// with `error`) is left until its time all the same, so that a run that
    /// fails each time is not repeated without a pause (F362).
    /// Rows another worker is claiming or writing at this moment are
    /// skipped, not waited for. A queued job becomes `running`. `worker` is
    /// the token of this claim, which every job it takes carries from now
    /// on: a new one for every claim, so that a worker that held a job
    /// before writes nothing more of it ([`Lease`]).
    ///
    /// A job that still carries a claim was not given back: its worker was
    /// lost, and the claim counts it ([`Job::lost_leases`]).
    ///
    /// A job on its last chance ([`Job::LAST_CHANCE`]) is claimed before any
    /// other, and only while the caller works none that lost a worker and has
    /// ended no item since: one of those may be what takes the server down,
    /// and would end this job with it (F449). While it is worked, or waits for
    /// that, no other job that lost a worker is claimed. One that lost more
    /// waits its turn as well, after those: it is only to be ended, but that may
    /// be what takes the server down. One that is over (cancelled, past its
    /// deadline, or of a key that is disabled, F519) is
    /// claimed all the same: nothing more of it is asked for. One of `held` that
    /// is over counts until it has ended, since its page under way is finished.
    ///
    /// None of `held` is claimed, the jobs the caller works itself: behind a
    /// lock on `jobs` their leases run out while their renewals wait, and a
    /// claim that waited there too may be let through first (F407).
    ///
    /// A job whose row does not parse is left out, and the log names it. It is
    /// left alone until `lease_until`, and its count of lost workers begins
    /// anew (F466).
    ///
    /// # Errors
    ///
    /// Fails when the query fails.
    pub async fn claim(
        &self,
        worker: Uuid,
        now: Timestamp,
        lease_until: Timestamp,
        limit: u32,
        held: &[JobId],
    ) -> Result<Vec<Job>, StoreError> {
        let held: Vec<Uuid> = held.iter().map(JobId::as_uuid).collect();
        loop {
            let rows = sqlx::query_as!(
                JobRow,
                "WITH fallen AS (
                 SELECT id, created_at, lost_leases + (worker IS NOT NULL)::integer AS lost
                 FROM jobs
                 WHERE state IN ('queued', 'running', 'paused')
                   AND (lease_until IS NULL OR lease_until <= $2)
                   AND (paused_until IS NULL OR paused_until <= $2)
                   AND NOT cancel_requested AND (deadline IS NULL OR deadline > $2)
                   AND NOT api_key_id IN (SELECT id FROM api_keys WHERE disabled_at IS NOT NULL)
                   AND lost_leases + (worker IS NOT NULL)::integer > 0
                   AND id <> ALL($5)
             ), turn AS (
                 SELECT (SELECT id FROM fallen WHERE lost >= $6
                         ORDER BY lost, created_at, id LIMIT 1) AS next,
                        (SELECT COALESCE(max(lost_leases), 0) FROM jobs
                         WHERE id = ANY($5) AND finished_at IS NULL) AS beside
             )
             UPDATE jobs
             SET lease_until = $3, worker = $1,
                 started_at = CASE
                     WHEN cancel_requested OR deadline <= $2
                          OR api_key_id IN (SELECT id FROM api_keys WHERE disabled_at IS NOT NULL)
                     THEN started_at ELSE COALESCE(started_at, $2) END,
                 lost_leases = lost_leases + (worker IS NOT NULL)::integer,
                 state = CASE WHEN state = 'queued' THEN 'running' ELSE state END
             WHERE id IN (
                 SELECT jobs.id FROM jobs, turn
                 WHERE state IN ('queued', 'running', 'paused')
                   AND (lease_until IS NULL OR lease_until <= $2)
                   AND (state <> 'paused' OR cancel_requested OR paused_until IS NULL
                        OR paused_until <= $2 OR deadline <= $2
                        OR api_key_id IN (SELECT id FROM api_keys WHERE disabled_at IS NOT NULL))
                   AND (paused_reason IS DISTINCT FROM 'error' OR paused_until IS NULL
                        OR paused_until <= $2)
                   AND jobs.id <> ALL($5)
                   AND (cancel_requested OR deadline <= $2
                        OR api_key_id IN (SELECT id FROM api_keys WHERE disabled_at IS NOT NULL)
                        OR lost_leases + (worker IS NOT NULL)::integer = 0
                        OR CASE WHEN next IS NULL THEN beside < $6
                                ELSE beside = 0 AND jobs.id = next END)
                 ORDER BY jobs.id IS NOT DISTINCT FROM next DESC, created_at, jobs.id
                 LIMIT $4
                 FOR UPDATE OF jobs SKIP LOCKED)
             RETURNING id, api_key_id, kind, state, spec, idempotency_key, idempotency_hash,
                       idempotency_until, origin, webhook_url, webhook_secret, items_total,
                       items_succeeded, items_failed, items_cancelled, cancel_requested, error,
                       deadline, paused_until, paused_reason, created_at, started_at, finished_at,
                       lost_leases",
                worker,
                now.to_sqlx(),
                lease_until.to_sqlx(),
                page_limit(limit),
                &held,
                to_i32(("jobs", "lost_leases"), Job::LAST_CHANCE)?,
            )
            .fetch_all(self.pool)
            .await?;
            let met = rows.len();
            let jobs = self.claimed(worker, rows).await;
            // None but such as cannot be read: they are out of the way under
            // the new lease, and are not to stand before the others at each
            // claim (F466).
            if met == 0 || !jobs.is_empty() || lease_until <= now {
                return Ok(jobs);
            }
        }
    }

    /// The jobs the claim `worker` took, oldest first. One whose row does not
    /// parse is nobody's to work, and does not fail the claim: the others are
    /// claimed already, and would stand still for a lease and count a lost
    /// worker each (F466). It loses the token and keeps the lease, so that it
    /// is claimed again only once that ran out, and counts nothing then. What it
    /// counted goes too: an earlier version counted such claims, and it would
    /// have the others wait for it as a job on its last chance.
    async fn claimed(&self, worker: Uuid, rows: Vec<JobRow>) -> Vec<Job> {
        let mut jobs = Vec::with_capacity(rows.len());
        let mut unread = Vec::new();
        for row in rows {
            let id = JobId::from_uuid(row.id);
            match Job::try_from(row) {
                Ok(job) => jobs.push(job),
                Err(error) => {
                    tracing::error!(job = %id, %error, "a job cannot be read; it is left alone until its lease is over");
                    unread.push(id.as_uuid());
                }
            }
        }
        if !unread.is_empty() {
            let given_back = sqlx::query!(
                "UPDATE jobs SET worker = NULL, lost_leases = 0 WHERE id = ANY($1) AND worker = $2",
                &unread,
                worker,
            )
            .execute(self.pool)
            .await;
            if let Err(error) = given_back {
                tracing::warn!(%error, "jobs that cannot be read will count a lost worker");
            }
        }
        jobs.sort_by_key(|job| (job.created_at, job.id));
        jobs
    }

    /// The job on its last chance for whose sake [`Self::claim`] leaves jobs
    /// alone at `now`, and how many others they are. That job is one of `held`,
    /// or it waits itself, for those of `held` that lost a worker, and may be
    /// the only one (0). `None` when no job waits so.
    ///
    /// # Errors
    ///
    /// Fails when the query fails or a count is out of range.
    pub async fn held_back(
        &self,
        now: Timestamp,
        held: &[JobId],
    ) -> Result<Option<(JobId, u64)>, StoreError> {
        let held: Vec<Uuid> = held.iter().map(JobId::as_uuid).collect();
        let row = sqlx::query!(
            r#"WITH fallen AS (
                   SELECT id, created_at, lost_leases + (worker IS NOT NULL)::integer AS lost
                   FROM jobs
                   WHERE state IN ('queued', 'running', 'paused')
                     AND (lease_until IS NULL OR lease_until <= $1)
                     AND (paused_until IS NULL OR paused_until <= $1)
                     AND NOT cancel_requested AND (deadline IS NULL OR deadline > $1)
                     AND NOT api_key_id IN (SELECT id FROM api_keys WHERE disabled_at IS NOT NULL)
                     AND lost_leases + (worker IS NOT NULL)::integer > 0
                     AND id <> ALL($2)
               ), first AS (
                   SELECT COALESCE(
                       (SELECT id FROM jobs
                        WHERE id = ANY($2) AND finished_at IS NULL AND lost_leases >= $3
                        ORDER BY lost_leases, created_at, id LIMIT 1),
                       (SELECT id FROM fallen WHERE lost >= $3
                        ORDER BY lost, created_at, id LIMIT 1)) AS id
               )
               SELECT first.id AS "id!",
                      count(*) FILTER (WHERE fallen.id <> first.id) AS "others!"
               FROM first JOIN fallen ON first.id IS NOT NULL
               GROUP BY first.id"#,
            now.to_sqlx(),
            &held,
            to_i32(("jobs", "lost_leases"), Job::LAST_CHANCE)?,
        )
        .fetch_optional(self.pool)
        .await?;
        row.map(|row| {
            let others = to_u64(("jobs", "count"), row.others)?;
            Ok((JobId::from_uuid(row.id), others))
        })
        .transpose()
    }

    /// Claims up to `limit` jobs that are over and that nobody works:
    /// cancelled, past their deadline, or of a key that is disabled (F519);
    /// queued ones (behind
    /// `jobs.max_running`), paused ones, and running ones whose worker's
    /// lease ran out, oldest first, each under a lease until `lease_until`.
    /// A worker claims them whatever its limit says: nothing of them is
    /// fetched any more, and they end at once (F109, F321). One whose last
    /// run failed inside (`release` with `error`) is left until its time: no
    /// limit would hold back a run that fails each time. A queued job becomes
    /// `running`, and one that never ran keeps no `started_at` (F706). None of `held` is claimed, and one whose row does not parse is
    /// left out, as by [`Self::claim`].
    ///
    /// # Errors
    ///
    /// Fails when the query fails.
    pub async fn claim_over(
        &self,
        worker: Uuid,
        now: Timestamp,
        lease_until: Timestamp,
        limit: u32,
        held: &[JobId],
    ) -> Result<Vec<Job>, StoreError> {
        let held: Vec<Uuid> = held.iter().map(JobId::as_uuid).collect();
        loop {
            let rows = sqlx::query_as!(
                JobRow,
                "UPDATE jobs
             SET lease_until = $3, worker = $1,
                 started_at = CASE
                     WHEN cancel_requested OR deadline <= $2
                          OR api_key_id IN (SELECT id FROM api_keys WHERE disabled_at IS NOT NULL)
                     THEN started_at ELSE COALESCE(started_at, $2) END,
                 lost_leases = lost_leases + (worker IS NOT NULL)::integer,
                 state = CASE WHEN state = 'queued' THEN 'running' ELSE state END
             WHERE id IN (
                 SELECT id FROM jobs
                 WHERE (cancel_requested OR deadline <= $2
                        OR api_key_id IN (SELECT id FROM api_keys WHERE disabled_at IS NOT NULL))
                   AND state IN ('queued', 'running', 'paused')
                   AND (paused_reason IS DISTINCT FROM 'error' OR paused_until IS NULL
                        OR paused_until <= $2)
                   AND (lease_until IS NULL OR lease_until <= $2)
                   AND id <> ALL($5)
                 ORDER BY created_at, id
                 LIMIT $4
                 FOR UPDATE SKIP LOCKED)
             RETURNING id, api_key_id, kind, state, spec, idempotency_key, idempotency_hash,
                       idempotency_until, origin, webhook_url, webhook_secret, items_total,
                       items_succeeded, items_failed, items_cancelled, cancel_requested, error,
                       deadline, paused_until, paused_reason, created_at, started_at, finished_at,
                       lost_leases",
                worker,
                now.to_sqlx(),
                lease_until.to_sqlx(),
                page_limit(limit),
                &held,
            )
            .fetch_all(self.pool)
            .await?;
            let met = rows.len();
            let jobs = self.claimed(worker, rows).await;
            // None but such as cannot be read: they are out of the way under
            // the new lease, and are not to stand before the others at each
            // claim (F466).
            if met == 0 || !jobs.is_empty() || lease_until <= now {
                return Ok(jobs);
            }
        }
    }

    /// The flows that have not ended, oldest first.
    ///
    /// # Errors
    ///
    /// Fails when the query fails or a row does not parse.
    pub async fn open_flows(&self) -> Result<Vec<Job>, StoreError> {
        sqlx::query_as!(
            JobRow,
            "SELECT id, api_key_id, kind, state, spec, idempotency_key, idempotency_hash,
                    idempotency_until, origin, webhook_url, webhook_secret, items_total,
                    items_succeeded, items_failed, items_cancelled, cancel_requested, error,
                    deadline, paused_until, paused_reason, created_at, started_at, finished_at,
                    lost_leases
             FROM jobs
             WHERE kind = 'flow' AND finished_at IS NULL
             ORDER BY created_at, id",
        )
        .fetch_all(self.pool)
        .await?
        .into_iter()
        .map(Job::try_from)
        .collect()
    }

    /// Puts an open job under `lease`, whoever holds it: for a command that
    /// has made sure that no server runs, never for a worker, which claims
    /// ([`Self::claim`]). It takes the job to end it: `started_at` stays as it
    /// is (F706).
    ///
    /// # Errors
    ///
    /// [`StoreError::LeaseLost`] when the job has ended or is gone; fails
    /// when the query fails.
    pub async fn take(&self, lease: Lease, lease_until: Timestamp) -> Result<(), StoreError> {
        let taken = sqlx::query!(
            "UPDATE jobs SET worker = $2, lease_until = $3, state = 'running',
                    paused_until = NULL, paused_reason = NULL
             WHERE id = $1 AND finished_at IS NULL",
            lease.job.as_uuid(),
            lease.token,
            lease_until.to_sqlx(),
        )
        .execute(self.pool)
        .await?;
        if taken.rows_affected() == 0 {
            return Err(lease.lost());
        }
        Ok(())
    }

    /// Renews a worker's lease on a job. `None` when the job is no longer
    /// held under `lease` (its lease ran out and another claim took it, it
    /// was given back or ended, or it is gone); otherwise the job as it
    /// stands, so that the worker sees a cancel that was asked for
    /// meanwhile. A lease that ran out and that nobody claimed is renewed:
    /// it is still the only one the job carries. One renewal goes at a time,
    /// and waits for a lock no longer than `patience` (F408): the caller makes
    /// it again.
    ///
    /// # Errors
    ///
    /// Fails when the query fails or the row does not parse.
    pub async fn renew(
        &self,
        lease: Lease,
        lease_until: Timestamp,
        patience: std::time::Duration,
    ) -> Result<Option<Job>, StoreError> {
        let (id, worker) = (lease.job, lease.token);
        let mut transaction = begin_renewal(self.places, patience).await?;
        let job = sqlx::query_as!(
            JobRow,
            "UPDATE jobs SET lease_until = $3
             WHERE id = $1 AND worker = $2 AND finished_at IS NULL
             RETURNING id, api_key_id, kind, state, spec, idempotency_key, idempotency_hash,
                       idempotency_until, origin, webhook_url, webhook_secret, items_total,
                       items_succeeded, items_failed, items_cancelled, cancel_requested, error,
                       deadline, paused_until, paused_reason, created_at, started_at, finished_at,
                       lost_leases",
            id.as_uuid(),
            worker,
            lease_until.to_sqlx(),
        )
        .fetch_optional(&mut *transaction)
        .await?
        .map(Job::try_from)
        .transpose()?;
        transaction.commit().await?;
        Ok(job)
    }

    /// Gives a job back before it is done: its worker stops, or everything
    /// that is left of it waits. With `paused` the job is `paused` until
    /// that moment for that reason; without, it is `running` and free to be
    /// claimed at once.
    ///
    /// # Errors
    ///
    /// [`StoreError::LeaseLost`] when the job is not held under `lease`;
    /// fails when the query fails.
    pub async fn release(
        &self,
        lease: Lease,
        paused: Option<(Timestamp, &str)>,
    ) -> Result<(), StoreError> {
        let (until, reason) = match paused {
            Some((until, reason)) => (Some(until), Some(reason)),
            None => (None, None),
        };
        let mut transaction = begin_record(self.places).await?;
        let done = sqlx::query!(
            "UPDATE jobs
             SET lease_until = NULL, worker = NULL, paused_until = $3, paused_reason = $4,
                 state = CASE WHEN $3::timestamptz IS NULL THEN 'running' ELSE 'paused' END
             WHERE id = $1 AND worker = $2 AND finished_at IS NULL",
            lease.job.as_uuid(),
            lease.token,
            until.map(Timestamp::to_sqlx),
            reason,
        )
        .execute(&mut *transaction)
        .await?;
        if done.rows_affected() == 0 {
            return Err(lease.lost());
        }
        transaction.commit().await?;
        Ok(())
    }

    /// Marks a job that is being worked as `running` again after a pause,
    /// or as `paused` while its worker keeps it.
    ///
    /// # Errors
    ///
    /// [`StoreError::LeaseLost`] when the job is not held under `lease`;
    /// fails when the query fails.
    pub async fn set_paused(
        &self,
        lease: Lease,
        paused: Option<(Timestamp, &str)>,
    ) -> Result<(), StoreError> {
        let (until, reason) = match paused {
            Some((until, reason)) => (Some(until), Some(reason)),
            None => (None, None),
        };
        let mut transaction = begin_record(self.places).await?;
        let done = sqlx::query!(
            "UPDATE jobs
             SET paused_until = $3, paused_reason = $4,
                 state = CASE WHEN $3::timestamptz IS NULL THEN 'running' ELSE 'paused' END
             WHERE id = $1 AND worker = $2 AND finished_at IS NULL",
            lease.job.as_uuid(),
            lease.token,
            until.map(Timestamp::to_sqlx),
            reason,
        )
        .execute(&mut *transaction)
        .await?;
        if done.rows_affected() == 0 {
            return Err(lease.lost());
        }
        transaction.commit().await?;
        Ok(())
    }

    /// Asks a job to stop (spec §16.3, cooperative cancel). Returns the job
    /// as it stands afterwards, or `None` when there is no such job. A job
    /// that has ended is returned unchanged. One that waits because its last run
    /// failed inside is free to be claimed at once, and once only: where the
    /// cancel fails as well, it waits its time like any other (F520).
    ///
    /// # Errors
    ///
    /// Fails when the query fails or the row does not parse.
    pub async fn request_cancel(&self, id: JobId) -> Result<Option<Job>, StoreError> {
        sqlx::query!(
            "UPDATE jobs
             SET paused_until = CASE WHEN paused_reason = 'error' AND NOT cancel_requested
                                     THEN NULL ELSE paused_until END,
                 cancel_requested = true
             WHERE id = $1 AND finished_at IS NULL",
            id.as_uuid(),
        )
        .execute(self.pool)
        .await?;
        self.get(id).await
    }

    /// Ends a job held under `lease`: its state, why it failed when it
    /// did, and when. Returns the job as it stands; the lease ends with it.
    ///
    /// # Errors
    ///
    /// [`StoreError::LeaseLost`] when the job is not held under `lease`
    /// (an ended job is held by nobody); fails when the query fails or the
    /// row does not parse.
    pub async fn finish(
        &self,
        lease: Lease,
        state: JobState,
        error: Option<&str>,
        at: Timestamp,
    ) -> Result<Job, StoreError> {
        self.finish_and_tell(lease, state, error, at, |_| None)
            .await
    }

    /// Ends a job as [`Self::finish`] does and stores the event that
    /// reports it, which `event` makes of the ended job, in one
    /// transaction: both are there or neither is, and a job whose end was
    /// not written is still its worker's, or the next claim's, to end and
    /// to report (F364).
    ///
    /// # Errors
    ///
    /// As [`Self::finish`], and when the event cannot be stored.
    pub async fn finish_and_tell(
        &self,
        lease: Lease,
        state: JobState,
        error: Option<&str>,
        at: Timestamp,
        event: impl FnOnce(&Job) -> Option<WebhookDelivery> + Send,
    ) -> Result<Job, StoreError> {
        let mut transaction = begin_record(self.places).await?;
        let ended = sqlx::query_as!(
            JobRow,
            "UPDATE jobs
             SET state = $3, error = $4, finished_at = $5, lease_until = NULL, worker = NULL,
                 paused_until = NULL, paused_reason = NULL
             WHERE id = $1 AND worker = $2 AND finished_at IS NULL
             RETURNING id, api_key_id, kind, state, spec, idempotency_key, idempotency_hash,
                       idempotency_until, origin, webhook_url, webhook_secret, items_total,
                       items_succeeded, items_failed, items_cancelled, cancel_requested, error,
                       deadline, paused_until, paused_reason, created_at, started_at, finished_at,
                       lost_leases",
            lease.job.as_uuid(),
            lease.token,
            state.as_str(),
            error,
            at.to_sqlx(),
        )
        .fetch_optional(&mut *transaction)
        .await?
        .map(Job::try_from)
        .transpose()?
        .ok_or_else(|| lease.lost())?;
        if let Some(event) = event(&ended) {
            WebhookRepo::queue(&mut transaction, &event).await?;
        }
        transaction.commit().await?;
        Ok(ended)
    }

    /// The personas that visit each site for a job, as the worker keeps
    /// them: an object from site to a list of persona ids.
    ///
    /// # Errors
    ///
    /// Fails when the query fails.
    pub async fn visitors(&self, id: JobId) -> Result<serde_json::Value, StoreError> {
        Ok(
            sqlx::query_scalar!("SELECT visitors FROM jobs WHERE id = $1", id.as_uuid())
                .fetch_optional(self.pool)
                .await?
                .unwrap_or_else(|| serde_json::json!({})),
        )
    }

    /// Writes back the personas that visit each site for a job held under
    /// `lease`.
    ///
    /// # Errors
    ///
    /// [`StoreError::LeaseLost`] when the job is not held under `lease`;
    /// fails when the query fails.
    pub async fn set_visitors(
        &self,
        lease: Lease,
        visitors: &serde_json::Value,
    ) -> Result<(), StoreError> {
        let mut transaction = begin_record(self.places).await?;
        let done = sqlx::query!(
            "UPDATE jobs SET visitors = $3 WHERE id = $1 AND worker = $2",
            lease.job.as_uuid(),
            lease.token,
            visitors,
        )
        .execute(&mut *transaction)
        .await?;
        if done.rows_affected() == 0 {
            return Err(lease.lost());
        }
        transaction.commit().await?;
        Ok(())
    }

    /// What a crawl keeps about itself besides its frontier (its counters,
    /// its sitemaps, the tab of each visitor): whatever its worker wrote
    /// last, `null` for a job that keeps nothing.
    ///
    /// # Errors
    ///
    /// Fails when the query fails.
    pub async fn crawl(&self, id: JobId) -> Result<serde_json::Value, StoreError> {
        Ok(
            sqlx::query_scalar!("SELECT crawl FROM jobs WHERE id = $1", id.as_uuid())
                .fetch_optional(self.pool)
                .await?
                .flatten()
                .unwrap_or(serde_json::Value::Null),
        )
    }

    /// What [`Self::crawl`] returns for each of `ids` that keeps
    /// something, in one query.
    ///
    /// # Errors
    ///
    /// Fails when the query fails.
    pub async fn crawls(
        &self,
        ids: &[JobId],
    ) -> Result<HashMap<JobId, serde_json::Value>, StoreError> {
        let ids: Vec<Uuid> = ids.iter().map(JobId::as_uuid).collect();
        let rows = sqlx::query!(
            r#"SELECT id, crawl AS "crawl!" FROM jobs WHERE id = ANY($1) AND crawl IS NOT NULL"#,
            &ids,
        )
        .fetch_all(self.pool)
        .await?;
        Ok(rows
            .into_iter()
            .map(|row| (JobId::from_uuid(row.id), row.crawl))
            .collect())
    }

    /// Writes back what a crawl held under `lease` keeps about itself.
    ///
    /// # Errors
    ///
    /// [`StoreError::LeaseLost`] when the job is not held under `lease`;
    /// fails when the query fails.
    pub async fn set_crawl(
        &self,
        lease: Lease,
        crawl: &serde_json::Value,
    ) -> Result<(), StoreError> {
        let mut transaction = begin_record(self.places).await?;
        let done = sqlx::query!(
            "UPDATE jobs SET crawl = $3 WHERE id = $1 AND worker = $2",
            lease.job.as_uuid(),
            lease.token,
            crawl
        )
        .execute(&mut *transaction)
        .await?;
        if done.rows_affected() == 0 {
            return Err(lease.lost());
        }
        transaction.commit().await?;
        Ok(())
    }

    /// What one key has open (the security review's L2): the jobs it asked
    /// for (`origin` `api`) that are queued, running or paused, and the
    /// items of those jobs that wait. A crawl counts what it may still grow
    /// to (its `max_pages`, kept with it, less the items it has begun), so
    /// that its pages are bounded from its acceptance; one whose `max_pages`
    /// is not kept counts `most_pages`. A fetch carried on as a job
    /// (`sync_overflow`) is the fetch's, not a job the key made: this bound
    /// never refuses it, so it does not count toward it either (QA round
    /// four, api-05); such fetches have a bound of their own
    /// ([`JobRepo::open_carried_of_key`], `jobs.max_open_carried_per_key`).
    ///
    /// # Errors
    ///
    /// Fails when the query fails.
    pub async fn open_of_key(
        &self,
        api_key_id: ApiKeyId,
        most_pages: u32,
    ) -> Result<OpenOfKey, StoreError> {
        let row = sqlx::query!(
            r#"SELECT count(*) AS "jobs!",
                      coalesce(sum(CASE WHEN j.kind = 'crawl'
                                   THEN greatest(coalesce((j.crawl #>> '{progress,max_pages}')::bigint,
                                                          $2) - items.begun,
                                                 items.waiting)
                                   ELSE items.waiting END), 0)::bigint AS "items!"
               FROM jobs j
               CROSS JOIN LATERAL (
                   SELECT count(*) FILTER (WHERE i.state = 'queued') AS waiting,
                          count(*) FILTER (WHERE i.state <> 'queued') AS begun
                   FROM job_items i WHERE i.job_id = j.id
               ) AS items
               WHERE j.api_key_id = $1 AND j.origin = 'api'
                 AND j.state IN ('queued', 'running', 'paused')"#,
            api_key_id.as_uuid(),
            i64::from(most_pages),
        )
        .fetch_one(self.pool)
        .await?;
        Ok(OpenOfKey {
            jobs: to_u64(("jobs", "count"), row.jobs)?,
            queued_items: to_u64(("job_items", "count"), row.items)?,
        })
    }

    /// The pages one key's open jobs have yet to read on each of `sites`
    /// (hosts): the items that have not ended, a flow once however many of
    /// its steps are left; in the session `session` only, when it is named.
    /// A crawl's pages that are not items yet are [`Self::open_crawls_of_key`]'s.
    ///
    /// It is asked for every fetch above level 0 (§16.7), and reads the items
    /// of these sites alone (`job_items_open_site_idx`), counted job by job
    /// and never sorted (F316).
    ///
    /// # Errors
    ///
    /// Fails when the query fails.
    pub async fn waiting_on_sites(
        &self,
        api_key_id: ApiKeyId,
        sites: &[String],
        session: Option<&str>,
    ) -> Result<Vec<(String, u64)>, StoreError> {
        let rows = sqlx::query!(
            r#"SELECT waits.site AS "site!",
                      sum(CASE WHEN j.kind = 'flow' THEN 1 ELSE waits.items END)::bigint
                          AS "pages!"
               FROM jobs j
               CROSS JOIN LATERAL (
                   SELECT i.site, count(*) AS items
                   FROM job_items i
                   WHERE i.job_id = j.id
                     AND i.state IN ('queued', 'running')
                     AND i.site = ANY($2)
                   GROUP BY i.site
               ) AS waits
               WHERE j.api_key_id = $1
                 AND j.state IN ('queued', 'running', 'paused')
                 AND ($3::text IS NULL OR j.spec ->> 'session_id' = $3)
               GROUP BY waits.site"#,
            api_key_id.as_uuid(),
            sites,
            session,
        )
        .fetch_all(self.pool)
        .await?;
        rows.into_iter()
            .map(|row| Ok((row.site, to_u64(("job_items", "count"), row.pages)?)))
            .collect()
    }

    /// One key's open crawls, in the session `session` only when it is
    /// named: the seeds each was asked with, and how many pages it may still
    /// ask for beyond its items: its `max_pages` (`most_pages` when it has
    /// none stored) less its items, as the job counts them: every item is
    /// added in the statement that counts it, so the items are not read
    /// (F363).
    ///
    /// # Errors
    ///
    /// Fails when the query fails.
    pub async fn open_crawls_of_key(
        &self,
        api_key_id: ApiKeyId,
        session: Option<&str>,
        most_pages: u32,
    ) -> Result<Vec<OpenCrawl>, StoreError> {
        let rows = sqlx::query!(
            r#"SELECT coalesce(j.spec -> 'seeds', '[]'::jsonb) AS "seeds!",
                      greatest(coalesce((j.crawl #>> '{progress,max_pages}')::bigint,
                                        (j.spec ->> 'max_pages')::bigint, $3)
                               - j.items_total, 0)::bigint AS "left!"
               FROM jobs j
               WHERE j.api_key_id = $1 AND j.kind = 'crawl'
                 AND j.state IN ('queued', 'running', 'paused')
                 AND ($2::text IS NULL OR j.spec ->> 'session_id' = $2)"#,
            api_key_id.as_uuid(),
            session,
            i64::from(most_pages),
        )
        .fetch_all(self.pool)
        .await?;
        rows.into_iter()
            .map(|row| {
                Ok(OpenCrawl {
                    seeds: row
                        .seeds
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(|seed| seed.as_str().map(str::to_owned))
                        .collect(),
                    left: to_u64(("jobs", "max_pages"), row.left)?,
                })
            })
            .collect()
    }

    /// How many fetches carried on as jobs (`origin` `sync_overflow`) one key
    /// has open: queued, running or paused (`jobs.max_open_carried_per_key`,
    /// the owner's decision on QA round four's api-05).
    ///
    /// # Errors
    ///
    /// Fails when the query fails.
    pub async fn open_carried_of_key(&self, api_key_id: ApiKeyId) -> Result<u64, StoreError> {
        let count = sqlx::query_scalar!(
            r#"SELECT count(*) AS "carried!" FROM jobs
               WHERE api_key_id = $1 AND origin = 'sync_overflow'
                 AND state IN ('queued', 'running', 'paused')"#,
            api_key_id.as_uuid(),
        )
        .fetch_one(self.pool)
        .await?;
        to_u64(("jobs", "count"), count)
    }

    /// How many jobs of each kind are in each state.
    ///
    /// # Errors
    ///
    /// Fails when the query fails or a row does not parse.
    pub async fn counts(&self) -> Result<Vec<JobCount>, StoreError> {
        const TABLE: &str = "jobs";
        sqlx::query!(
            r#"SELECT kind, state, count(*) AS "jobs!" FROM jobs GROUP BY kind, state
               ORDER BY kind, state"#,
        )
        .fetch_all(self.pool)
        .await?
        .into_iter()
        .map(|row| {
            Ok(JobCount {
                kind: parse((TABLE, "kind"), &row.kind)?,
                state: parse((TABLE, "state"), &row.state)?,
                jobs: to_u64((TABLE, "count"), row.jobs)?,
            })
        })
        .collect()
    }

    /// Deletes the jobs that ended before `before`, of one key or of all,
    /// with their items, the requests of their items and what those kept:
    /// results, attempts, artifact rows and deliveries. The artifact files
    /// go with the artifact store's next sweep of orphans. Returns how many
    /// jobs, requests and artifact rows were deleted.
    ///
    /// # Errors
    ///
    /// Fails when a statement fails.
    pub async fn delete_finished(
        &self,
        before: Timestamp,
        api_key_id: Option<ApiKeyId>,
    ) -> Result<Deleted, StoreError> {
        let key = api_key_id.map(|id| id.as_uuid());
        let mut deleted = Deleted::default();
        loop {
            let mut transaction = begin_unbounded(self.pool).await?;
            let ids: Vec<Uuid> = sqlx::query_scalar!(
                "SELECT id FROM jobs
                 WHERE finished_at IS NOT NULL AND finished_at < $1
                   AND ($2::uuid IS NULL OR api_key_id = $2)
                 ORDER BY finished_at
                 LIMIT $3
                 FOR UPDATE SKIP LOCKED",
                before.to_sqlx(),
                key,
                DELETE_CHUNK,
            )
            .fetch_all(&mut *transaction)
            .await?;
            if ids.is_empty() {
                transaction.rollback().await?;
                return Ok(deleted);
            }
            // The artifact rows point at requests with SET NULL: they are
            // removed by name, or nobody could read or purge them later.
            deleted.artifacts += sqlx::query!(
                "DELETE FROM artifacts WHERE request_id IN (
                     SELECT id FROM requests WHERE job_id = ANY($1))",
                &ids,
            )
            .execute(&mut *transaction)
            .await?
            .rows_affected();
            // The requests go with their job; they are deleted by name so
            // that they are counted.
            deleted.requests += sqlx::query!("DELETE FROM requests WHERE job_id = ANY($1)", &ids)
                .execute(&mut *transaction)
                .await?
                .rows_affected();
            deleted.jobs += sqlx::query!("DELETE FROM jobs WHERE id = ANY($1)", &ids)
                .execute(&mut *transaction)
                .await?
                .rows_affected();
            transaction.commit().await?;
        }
    }
}

/// What a deletion removed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Deleted {
    /// Jobs, with their items and deliveries.
    pub jobs: u64,
    /// Requests, with their attempts and results.
    pub requests: u64,
    /// Rows of artifacts; their files go with the next sweep of orphans.
    pub artifacts: u64,
}

repository!(
    /// Job items: the units a job consists of.
    JobItemRepo
);

struct JobItemRow {
    id: Uuid,
    job_id: Uuid,
    seq: i64,
    state: String,
    input: serde_json::Value,
    site: Option<String>,
    request_id: Option<Uuid>,
    outcome: Option<String>,
    output: Option<serde_json::Value>,
    error: Option<String>,
    not_before: Option<jiff_sqlx::Timestamp>,
    claims: i32,
    created_at: Timestamp,
    started_at: Option<jiff_sqlx::Timestamp>,
    finished_at: Option<jiff_sqlx::Timestamp>,
}

impl TryFrom<JobItemRow> for JobItem {
    type Error = StoreError;

    fn try_from(row: JobItemRow) -> Result<Self, StoreError> {
        const TABLE: &str = "job_items";
        Ok(Self {
            id: JobItemId::from_uuid(row.id),
            job_id: JobId::from_uuid(row.job_id),
            seq: to_u64((TABLE, "seq"), row.seq)?,
            state: parse((TABLE, "state"), &row.state)?,
            input: row.input,
            site: row.site,
            request_id: row.request_id.map(RequestId::from_uuid),
            outcome: parse_opt::<Outcome>((TABLE, "outcome"), row.outcome.as_deref())?,
            output: row.output,
            error: row.error,
            not_before: row.not_before.map(jiff_sqlx::Timestamp::to_jiff),
            claims: to_u32((TABLE, "claims"), row.claims)?,
            created_at: row.created_at,
            started_at: row.started_at.map(jiff_sqlx::Timestamp::to_jiff),
            finished_at: row.finished_at.map(jiff_sqlx::Timestamp::to_jiff),
        })
    }
}

/// An item with what its request came to ([`JobItemRepo::list_read`]).
#[derive(Debug, Clone, PartialEq)]
pub struct ReadItem {
    /// The item.
    pub item: JobItem,
    /// The stored result of its request, once there is one.
    pub result: Option<FetchRecord>,
    /// The attempts of its request, in order.
    pub attempts: Vec<Attempt>,
    /// The level its request was made at; `None` without a stored request.
    pub level: Option<Level>,
    /// The session its request was made in.
    pub session_id: Option<SessionId>,
}

/// The item alone: nothing of its request was read.
impl From<JobItem> for ReadItem {
    fn from(item: JobItem) -> Self {
        Self {
            item,
            result: None,
            attempts: Vec::new(),
            level: None,
            session_id: None,
        }
    }
}

impl JobItemRepo<'_> {
    /// Stores a new item.
    ///
    /// # Errors
    ///
    /// [`StoreError::Conflict`] when the job already has an item at this
    /// position.
    pub async fn insert(&self, item: &JobItem) -> Result<(), StoreError> {
        const TABLE: &str = "job_items";
        sqlx::query!(
            "INSERT INTO job_items (id, job_id, seq, state, input, site, request_id, outcome,
                                    output, error, not_before, claims, created_at, started_at,
                                    finished_at)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15)",
            item.id.as_uuid(),
            item.job_id.as_uuid(),
            to_i64((TABLE, "seq"), item.seq)?,
            item.state.as_str(),
            item.input,
            item.site,
            item.request_id.map(|id| id.as_uuid()),
            item.outcome.map(Outcome::as_str),
            item.output,
            item.error,
            item.not_before.map(Timestamp::to_sqlx),
            to_i32((TABLE, "claims"), item.claims)?,
            item.created_at.to_sqlx(),
            item.started_at.map(Timestamp::to_sqlx),
            item.finished_at.map(Timestamp::to_sqlx),
        )
        .execute(self.pool)
        .await?;
        Ok(())
    }

    /// Adds an item at the end of a job held under `lease` that grows as it
    /// is worked (a crawl: one item for every page it asks for) and counts
    /// it. The position is given here, whatever the item says, and so is
    /// the job: the lease's. Returns the position.
    ///
    /// # Errors
    ///
    /// [`StoreError::LeaseLost`] when the job is not held under `lease`;
    /// fails when the statement fails or a number is out of range.
    pub async fn append(&self, lease: Lease, item: &JobItem) -> Result<u64, StoreError> {
        const TABLE: &str = "job_items";
        let mut transaction = begin_record(self.places).await?;
        let seq = sqlx::query_scalar!(
            "WITH grown AS (
                 UPDATE jobs SET items_total = items_total + 1 WHERE id = $2 AND worker = $15
                 RETURNING items_total
             )
             INSERT INTO job_items (id, job_id, seq, state, input, site, request_id, outcome,
                                    output, error, not_before, claims, created_at, started_at,
                                    finished_at)
             SELECT $1, $2, grown.items_total - 1, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13,
                    $14
             FROM grown
             RETURNING seq",
            item.id.as_uuid(),
            lease.job.as_uuid(),
            item.state.as_str(),
            item.input,
            item.site,
            item.request_id.map(|id| id.as_uuid()),
            item.outcome.map(Outcome::as_str),
            item.output,
            item.error,
            item.not_before.map(Timestamp::to_sqlx),
            to_i32((TABLE, "claims"), item.claims)?,
            item.created_at.to_sqlx(),
            item.started_at.map(Timestamp::to_sqlx),
            item.finished_at.map(Timestamp::to_sqlx),
            lease.token,
        )
        .fetch_optional(&mut *transaction)
        .await?
        .ok_or_else(|| lease.lost())?;
        transaction.commit().await?;
        to_u64((TABLE, "seq"), seq)
    }

    /// A page of a job's items in position order. Pass the `seq` of the last
    /// item of the previous page as `after` to continue.
    ///
    /// # Errors
    ///
    /// Fails when the query fails or a row does not parse.
    pub async fn list(
        &self,
        job_id: JobId,
        after: Option<u64>,
        limit: u32,
    ) -> Result<Vec<JobItem>, StoreError> {
        let after = after
            .map(|seq| to_i64(("job_items", "seq"), seq))
            .transpose()?;
        sqlx::query_as!(
            JobItemRow,
            "SELECT id, job_id, seq, state, input, site, request_id, outcome, output, error,
                    not_before, claims, created_at, started_at, finished_at
             FROM job_items
             WHERE job_id = $1 AND ($2::bigint IS NULL OR seq > $2)
             ORDER BY seq
             LIMIT $3",
            job_id.as_uuid(),
            after,
            page_limit(limit),
        )
        .fetch_all(self.pool)
        .await?
        .into_iter()
        .map(JobItem::try_from)
        .collect()
    }

    /// The page [`Self::list`] returns, each item with the result, the
    /// attempts, the level and the session of its request, in one query
    /// however long the page is (F40).
    ///
    /// # Errors
    ///
    /// Fails when the query fails or a row does not parse.
    pub async fn list_read(
        &self,
        job_id: JobId,
        after: Option<u64>,
        limit: u32,
    ) -> Result<Vec<ReadItem>, StoreError> {
        const TABLE: &str = "job_items";
        let after = after.map(|seq| to_i64((TABLE, "seq"), seq)).transpose()?;
        // The page is cut before anything is joined to it. A result's
        // `reading` is a crawl's own and can be large: it stays behind. Its
        // `extract` comes as text, to be read back whole (F686).
        let rows = sqlx::query!(
            r#"SELECT i.id, i.job_id, i.seq, i.state, i.input, i.site, i.request_id, i.outcome,
                      i.output, i.error, i.not_before, i.claims, i.created_at, i.started_at,
                      i.finished_at,
                      q.level AS "level?", q.session_id AS "session_id?",
                      to_jsonb(r) - 'reading' - 'extract' AS "result?",
                      r.extract::text AS "extract?",
                      COALESCE((SELECT jsonb_agg(to_jsonb(a) ORDER BY a.n) FROM attempts a
                                WHERE a.request_id = i.request_id), '[]'::jsonb) AS "attempts!"
               FROM (SELECT * FROM job_items
                     WHERE job_id = $1 AND ($2::bigint IS NULL OR seq > $2)
                     ORDER BY seq
                     LIMIT $3) AS i
               LEFT JOIN requests q ON q.id = i.request_id
               LEFT JOIN results r ON r.request_id = i.request_id
               ORDER BY i.seq"#,
            job_id.as_uuid(),
            after,
            page_limit(limit),
        )
        .fetch_all(self.pool)
        .await?;
        rows.into_iter()
            .map(|row| {
                let mut result = row
                    .result
                    .map(|result| from_json::<ResultRow>(("results", "row"), result))
                    .transpose()?;
                if let Some(result) = &mut result {
                    result.extract = row.extract;
                }
                let attempts: Vec<AttemptRow> = from_json(("attempts", "row"), row.attempts)?;
                Ok(ReadItem {
                    level: row.level.map(level_of).transpose()?,
                    session_id: parse_opt(("requests", "session_id"), row.session_id.as_deref())?,
                    result: result.map(FetchRecord::try_from).transpose()?,
                    attempts: attempts
                        .into_iter()
                        .map(Attempt::try_from)
                        .collect::<Result<_, _>>()?,
                    item: JobItem::try_from(JobItemRow {
                        id: row.id,
                        job_id: row.job_id,
                        seq: row.seq,
                        state: row.state,
                        input: row.input,
                        site: row.site,
                        request_id: row.request_id,
                        outcome: row.outcome,
                        output: row.output,
                        error: row.error,
                        not_before: row.not_before,
                        claims: row.claims,
                        created_at: row.created_at.to_jiff(),
                        started_at: row.started_at,
                        finished_at: row.finished_at,
                    })?,
                })
            })
            .collect()
    }

    /// Every item of a job that is not over, in position order: what its
    /// worker still has to do. An item that is `running` was being worked
    /// when its job changed hands.
    ///
    /// # Errors
    ///
    /// Fails when the query fails or a row does not parse.
    pub async fn open(&self, job_id: JobId) -> Result<Vec<JobItem>, StoreError> {
        sqlx::query_as!(
            JobItemRow,
            "SELECT id, job_id, seq, state, input, site, request_id, outcome, output, error,
                    not_before, claims, created_at, started_at, finished_at
             FROM job_items
             WHERE job_id = $1 AND state IN ('queued', 'running')
             ORDER BY seq",
            job_id.as_uuid(),
        )
        .fetch_all(self.pool)
        .await?
        .into_iter()
        .map(JobItem::try_from)
        .collect()
    }

    /// The item a request carried out, if it is one of a job's.
    ///
    /// # Errors
    ///
    /// Fails when the query fails or the row does not parse.
    pub async fn find_by_request(
        &self,
        request_id: RequestId,
    ) -> Result<Option<JobItem>, StoreError> {
        sqlx::query_as!(
            JobItemRow,
            "SELECT id, job_id, seq, state, input, site, request_id, outcome, output, error,
                    not_before, claims, created_at, started_at, finished_at
             FROM job_items WHERE request_id = $1
             ORDER BY seq LIMIT 1",
            request_id.as_uuid(),
        )
        .fetch_optional(self.pool)
        .await?
        .map(JobItem::try_from)
        .transpose()
    }

    /// Marks an item of a job held under `lease` as being worked under the
    /// request that carries it out, and counts the claim. Returns whether
    /// the item was open. The job's row is locked for the statement, so
    /// that no claim moves the job between the check and the write.
    ///
    /// # Errors
    ///
    /// [`StoreError::LeaseLost`] when the job is not held under `lease`;
    /// fails when the query fails.
    pub async fn start(
        &self,
        lease: Lease,
        id: JobItemId,
        request_id: Option<RequestId>,
        at: Timestamp,
    ) -> Result<bool, StoreError> {
        let mut transaction = begin_record(self.places).await?;
        let row = sqlx::query!(
            r#"WITH held AS (
                   SELECT id FROM jobs WHERE id = $4 AND worker = $5 FOR SHARE
               ), started AS (
                   UPDATE job_items
                   SET state = 'running', request_id = COALESCE($2, request_id),
                       started_at = COALESCE(started_at, $3), claims = claims + 1,
                       not_before = NULL, waits_for = NULL
                   WHERE id = $1 AND job_id IN (SELECT id FROM held)
                     AND state IN ('queued', 'running')
                   RETURNING id
               )
               SELECT EXISTS (SELECT 1 FROM held) AS "held!",
                      EXISTS (SELECT 1 FROM started) AS "done!""#,
            id.as_uuid(),
            request_id.map(|id| id.as_uuid()),
            at.to_sqlx(),
            lease.job.as_uuid(),
            lease.token,
        )
        .fetch_one(&mut *transaction)
        .await?;
        if !row.held {
            return Err(lease.lost());
        }
        transaction.commit().await?;
        Ok(row.done)
    }

    /// Puts an item of a job held under `lease` that could not be
    /// attempted back in the queue, not to be taken up before
    /// `not_before`, and writes down what it waits for
    /// ([`Self::waits`]). Returns whether the item was open.
    ///
    /// # Errors
    ///
    /// [`StoreError::LeaseLost`] when the job is not held under `lease`;
    /// fails when the query fails.
    pub async fn defer(
        &self,
        lease: Lease,
        id: JobItemId,
        not_before: Option<Timestamp>,
        waits_for: Option<&str>,
    ) -> Result<bool, StoreError> {
        let mut transaction = begin_record(self.places).await?;
        let row = sqlx::query!(
            r#"WITH held AS (
                   SELECT id FROM jobs WHERE id = $3 AND worker = $4 FOR SHARE
               ), deferred AS (
                   UPDATE job_items SET state = 'queued', not_before = $2, waits_for = $5
                   WHERE id = $1 AND job_id IN (SELECT id FROM held)
                     AND state IN ('queued', 'running')
                   RETURNING id
               )
               SELECT EXISTS (SELECT 1 FROM held) AS "held!",
                      EXISTS (SELECT 1 FROM deferred) AS "done!""#,
            id.as_uuid(),
            not_before.map(Timestamp::to_sqlx),
            lease.job.as_uuid(),
            lease.token,
            waits_for,
        )
        .fetch_one(&mut *transaction)
        .await?;
        if !row.held {
            return Err(lease.lost());
        }
        transaction.commit().await?;
        Ok(row.done)
    }

    /// What the items of a job that were put off wait for, as
    /// [`Self::defer`] wrote it down.
    ///
    /// # Errors
    ///
    /// Fails when the query fails.
    pub async fn waits(&self, job_id: JobId) -> Result<HashMap<JobItemId, String>, StoreError> {
        let rows = sqlx::query!(
            r#"SELECT id, waits_for AS "waits_for!" FROM job_items
             WHERE job_id = $1 AND state IN ('queued', 'running') AND waits_for IS NOT NULL"#,
            job_id.as_uuid(),
        )
        .fetch_all(self.pool)
        .await?;
        Ok(rows
            .into_iter()
            .map(|row| (JobItemId::from_uuid(row.id), row.waits_for))
            .collect())
    }

    /// Writes back an item's state, request, outcome, output, error and
    /// timestamps. Returns whether the item exists.
    ///
    /// # Errors
    ///
    /// Fails when the query fails.
    pub async fn update(&self, item: &JobItem) -> Result<bool, StoreError> {
        let done = sqlx::query!(
            "UPDATE job_items
             SET state = $2, request_id = $3, error = $4, started_at = $5, finished_at = $6,
                 outcome = $7, output = $8, not_before = $9
             WHERE id = $1",
            item.id.as_uuid(),
            item.state.as_str(),
            item.request_id.map(|id| id.as_uuid()),
            item.error,
            item.started_at.map(Timestamp::to_sqlx),
            item.finished_at.map(Timestamp::to_sqlx),
            item.outcome.map(Outcome::as_str),
            item.output,
            item.not_before.map(Timestamp::to_sqlx),
        )
        .execute(self.pool)
        .await?;
        Ok(done.rows_affected() == 1)
    }

    /// Ends an item of a job held under `lease` and moves the job's
    /// counters by it, in one transaction, so that the counters are always
    /// the items'. An item that had ended already changes nothing. Returns
    /// the job as it stands afterwards.
    ///
    /// # Errors
    ///
    /// [`StoreError::LeaseLost`] when the job is not held under `lease`;
    /// fails when a statement fails or a row does not parse.
    pub async fn finish(&self, lease: Lease, item: &JobItem) -> Result<Job, StoreError> {
        self.finish_all(lease, std::slice::from_ref(item), None)
            .await
    }

    /// [`Self::finish`] of several items at once: all of them end, or none
    /// does. The steps of a flow end so, since what is open of a flow is
    /// what decides whether it is run (F374). `error` is why the job failed
    /// as a whole, when it did: it is kept with the job, whose end is
    /// another write and may be another claim's (F364). With an item that ends
    /// the count of the job's lost workers begins again, unless it has come to
    /// what ends the job: whoever claims it next still ends it (F434). An item
    /// that does not say when it was begun keeps what the store has (F591).
    ///
    /// # Errors
    ///
    /// As [`Self::finish`]; nothing is written then.
    pub async fn finish_all(
        &self,
        lease: Lease,
        items: &[JobItem],
        error: Option<&str>,
    ) -> Result<Job, StoreError> {
        let mut tally = Tally::default();
        let mut transaction = begin_record(self.places).await?;
        hold(&mut transaction, lease).await?;
        for item in items {
            let ended = sqlx::query!(
                "UPDATE job_items
             SET state = $2, request_id = $3, error = $4,
                 started_at = COALESCE($5, started_at), finished_at = $6,
                 outcome = $7, output = $8, not_before = NULL,
                 waits_for = NULL
             WHERE id = $1 AND job_id = $9 AND state IN ('queued', 'running')",
                item.id.as_uuid(),
                item.state.as_str(),
                item.request_id.map(|id| id.as_uuid()),
                text_opt(item.error.as_deref()),
                item.started_at.map(Timestamp::to_sqlx),
                item.finished_at.map(Timestamp::to_sqlx),
                item.outcome.map(Outcome::as_str),
                to_json_opt(("job_items", "output"), item.output.as_ref())?,
                lease.job.as_uuid(),
            )
            .execute(&mut *transaction)
            .await?
            .rows_affected()
                == 1;
            if ended {
                let one = Tally::of(item.state);
                tally.succeeded = tally.succeeded.saturating_add(one.succeeded);
                tally.failed = tally.failed.saturating_add(one.failed);
                tally.cancelled = tally.cancelled.saturating_add(one.cancelled);
            }
        }
        if let Some(error) = error {
            sqlx::query!(
                "UPDATE jobs SET error = $2 WHERE id = $1",
                lease.job.as_uuid(),
                text(error),
            )
            .execute(&mut *transaction)
            .await?;
        }
        let succeeded = to_i32(("jobs", "items_succeeded"), tally.succeeded)?;
        let failed = to_i32(("jobs", "items_failed"), tally.failed)?;
        let cancelled = to_i32(("jobs", "items_cancelled"), tally.cancelled)?;
        let job = sqlx::query_as!(
            JobRow,
            "UPDATE jobs
             SET items_succeeded = items_succeeded + $2, items_failed = items_failed + $3,
                 items_cancelled = items_cancelled + $4,
                 lost_leases = CASE WHEN $2 + $3 + $4 > 0 AND lost_leases < $5 THEN 0
                                    ELSE lost_leases END
             WHERE id = $1
             RETURNING id, api_key_id, kind, state, spec, idempotency_key, idempotency_hash,
                       idempotency_until, origin, webhook_url, webhook_secret, items_total,
                       items_succeeded, items_failed, items_cancelled, cancel_requested, error,
                       deadline, paused_until, paused_reason, created_at, started_at, finished_at,
                       lost_leases",
            lease.job.as_uuid(),
            succeeded,
            failed,
            cancelled,
            to_i32(("jobs", "lost_leases"), Job::MAX_LOST_LEASES)?,
        )
        .fetch_optional(&mut *transaction)
        .await?
        .map(Job::try_from)
        .transpose()?
        .ok_or_else(|| lease.lost())?;
        transaction.commit().await?;
        Ok(job)
    }

    /// Ends every item of a job held under `lease` that waits in the queue
    /// as `state` with `error` (a cancel, or the job's deadline), or with
    /// what `own` says of the item instead, and moves the job's counters by
    /// them, its count of lost workers as in [`Self::finish_all`]. Items that
    /// are being worked are left to their worker. Returns the job as it stands
    /// afterwards.
    ///
    /// # Errors
    ///
    /// [`StoreError::LeaseLost`] when the job is not held under `lease`;
    /// fails when a statement fails or a row does not parse.
    pub async fn end_queued(
        &self,
        lease: Lease,
        state: JobItemState,
        error: Option<&str>,
        own: &HashMap<JobItemId, String>,
        at: Timestamp,
    ) -> Result<Job, StoreError> {
        let job_id = lease.job;
        let (ids, errors): (Vec<Uuid>, Vec<String>) = own
            .iter()
            .map(|(id, error)| (id.as_uuid(), error.clone()))
            .unzip();
        let mut transaction = begin_unbounded_record(self.places).await?;
        hold(&mut transaction, lease).await?;
        let ended = sqlx::query!(
            "UPDATE job_items AS item
             SET state = $2, error = COALESCE(own.error, $3), finished_at = $4,
                 not_before = NULL, waits_for = NULL
             FROM job_items AS left_over
                  LEFT JOIN unnest($5::uuid[], $6::text[]) AS own (id, error)
                         ON own.id = left_over.id
             WHERE left_over.job_id = $1 AND left_over.state = 'queued'
               AND item.id = left_over.id AND item.state = 'queued'",
            job_id.as_uuid(),
            state.as_str(),
            error,
            at.to_sqlx(),
            &ids,
            &errors,
        )
        .execute(&mut *transaction)
        .await?
        .rows_affected();
        let ended = i32::try_from(ended).map_err(|_| StoreError::OutOfRange {
            table: "jobs",
            column: "items_total",
        })?;
        let tally = Tally::of(state);
        let job = sqlx::query_as!(
            JobRow,
            "UPDATE jobs
             SET items_succeeded = items_succeeded + $2, items_failed = items_failed + $3,
                 items_cancelled = items_cancelled + $4,
                 lost_leases = CASE WHEN $2 + $3 + $4 > 0 AND lost_leases < $5 THEN 0
                                    ELSE lost_leases END
             WHERE id = $1
             RETURNING id, api_key_id, kind, state, spec, idempotency_key, idempotency_hash,
                       idempotency_until, origin, webhook_url, webhook_secret, items_total,
                       items_succeeded, items_failed, items_cancelled, cancel_requested, error,
                       deadline, paused_until, paused_reason, created_at, started_at, finished_at,
                       lost_leases",
            job_id.as_uuid(),
            if tally.succeeded == 1 { ended } else { 0 },
            if tally.failed == 1 { ended } else { 0 },
            if tally.cancelled == 1 { ended } else { 0 },
            to_i32(("jobs", "lost_leases"), Job::MAX_LOST_LEASES)?,
        )
        .fetch_optional(&mut *transaction)
        .await?
        .map(Job::try_from)
        .transpose()?
        .ok_or_else(|| lease.lost())?;
        transaction.commit().await?;
        Ok(job)
    }

    /// How many items of all jobs wait and how many are being worked.
    ///
    /// # Errors
    ///
    /// Fails when the query fails.
    pub async fn backlog(&self) -> Result<(u64, u64), StoreError> {
        let row = sqlx::query!(
            r#"SELECT count(*) FILTER (WHERE state = 'queued') AS "queued!",
                      count(*) FILTER (WHERE state = 'running') AS "running!"
               FROM job_items WHERE state IN ('queued', 'running')"#,
        )
        .fetch_one(self.pool)
        .await?;
        Ok((
            to_u64(("job_items", "count"), row.queued)?,
            to_u64(("job_items", "count"), row.running)?,
        ))
    }
}

repository!(
    /// The crawl frontier: one entry per normalized URL per crawl.
    FrontierRepo
);

struct FrontierRow {
    id: Uuid,
    job_id: Uuid,
    seq: i64,
    url: String,
    url_key: String,
    site: String,
    depth: i32,
    state: String,
    skip_reason: Option<String>,
    source: String,
    found_on: Option<i64>,
    discovered_from: Option<String>,
    furniture: bool,
    links: serde_json::Value,
    text_links: i32,
    spellings: serde_json::Value,
    final_url: Option<String>,
    left_site: bool,
    content_hash: Option<String>,
    simhash: Option<i64>,
    duplicate_of: Option<i64>,
    near_duplicate_of: Option<i64>,
    near_duplicate_bits: Option<i32>,
    lastmod: Option<jiff_sqlx::Timestamp>,
    item_id: Option<Uuid>,
    created_at: Timestamp,
    fetched_at: Option<jiff_sqlx::Timestamp>,
}

impl TryFrom<FrontierRow> for FrontierEntry {
    type Error = StoreError;

    fn try_from(row: FrontierRow) -> Result<Self, StoreError> {
        const TABLE: &str = "crawl_frontier";
        let near = match (row.near_duplicate_of, row.near_duplicate_bits) {
            (Some(of), Some(bits)) => Some((
                to_u64((TABLE, "near_duplicate_of"), of)?,
                to_u32((TABLE, "near_duplicate_bits"), bits)?,
            )),
            _ => None,
        };
        Ok(Self {
            id: FrontierId::from_uuid(row.id),
            job_id: JobId::from_uuid(row.job_id),
            seq: to_u64((TABLE, "seq"), row.seq)?,
            url: row.url,
            url_key: row.url_key,
            site: row.site,
            depth: to_u32((TABLE, "depth"), row.depth)?,
            state: parse((TABLE, "state"), &row.state)?,
            skip_reason: row.skip_reason,
            source: parse((TABLE, "source"), &row.source)?,
            found_on: row
                .found_on
                .map(|seq| to_u64((TABLE, "found_on"), seq))
                .transpose()?,
            discovered_from: row.discovered_from,
            furniture: row.furniture,
            links: from_json((TABLE, "links"), row.links)?,
            text_links: to_u32((TABLE, "text_links"), row.text_links)?,
            spellings: from_json((TABLE, "spellings"), row.spellings)?,
            final_url: row.final_url,
            left_site: row.left_site,
            content_hash: row.content_hash,
            simhash: row.simhash.map(bits_to_u64),
            duplicate_of: row
                .duplicate_of
                .map(|seq| to_u64((TABLE, "duplicate_of"), seq))
                .transpose()?,
            near_duplicate_of: near,
            lastmod: row.lastmod.map(jiff_sqlx::Timestamp::to_jiff),
            item_id: row.item_id.map(JobItemId::from_uuid),
            created_at: row.created_at,
            fetched_at: row.fetched_at.map(jiff_sqlx::Timestamp::to_jiff),
        })
    }
}

impl FrontierRepo<'_> {
    /// Writes entries of a crawl held under `lease`, all or nothing: one
    /// the crawl does not have at its position yet is added, one it has is
    /// brought up to date (its address and its key never change). The item
    /// of an entry is kept when the entry written names none. The entries
    /// are the lease's job's: what an entry says of its job is not read.
    ///
    /// # Errors
    ///
    /// [`StoreError::LeaseLost`] when the job is not held under `lease`
    /// (nothing to write asks nothing);
    /// [`StoreError::Conflict`] when an entry's key is another position's
    /// in the same crawl; fails when a statement fails or a number is out
    /// of range.
    pub async fn save(&self, lease: Lease, entries: &[FrontierEntry]) -> Result<(), StoreError> {
        const TABLE: &str = "crawl_frontier";
        if entries.is_empty() {
            return Ok(());
        }
        let mut transaction = begin_record(self.places).await?;
        hold(&mut transaction, lease).await?;
        for entry in entries {
            let near = entry.near_duplicate_of;
            sqlx::query!(
                "INSERT INTO crawl_frontier (id, job_id, seq, url, url_key, site, depth, state,
                                             skip_reason, source, found_on, discovered_from,
                                             furniture, links, final_url, left_site, content_hash,
                                             simhash, duplicate_of, near_duplicate_of,
                                             near_duplicate_bits, lastmod, item_id, created_at,
                                             fetched_at, spellings, text_links)
                 VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16,
                         $17, $18, $19, $20, $21, $22, $23, $24, $25, $26, $27)
                 ON CONFLICT (job_id, seq) DO UPDATE
                 SET depth = EXCLUDED.depth, state = EXCLUDED.state,
                     skip_reason = EXCLUDED.skip_reason, found_on = EXCLUDED.found_on,
                     discovered_from = EXCLUDED.discovered_from, furniture = EXCLUDED.furniture,
                     links = EXCLUDED.links, text_links = EXCLUDED.text_links,
                     spellings = EXCLUDED.spellings,
                     final_url = EXCLUDED.final_url,
                     left_site = EXCLUDED.left_site, content_hash = EXCLUDED.content_hash,
                     simhash = EXCLUDED.simhash, duplicate_of = EXCLUDED.duplicate_of,
                     near_duplicate_of = EXCLUDED.near_duplicate_of,
                     near_duplicate_bits = EXCLUDED.near_duplicate_bits,
                     lastmod = EXCLUDED.lastmod,
                     item_id = COALESCE(EXCLUDED.item_id, crawl_frontier.item_id),
                     fetched_at = EXCLUDED.fetched_at",
                entry.id.as_uuid(),
                lease.job.as_uuid(),
                to_i64((TABLE, "seq"), entry.seq)?,
                entry.url,
                entry.url_key,
                entry.site,
                to_i32((TABLE, "depth"), entry.depth)?,
                entry.state.as_str(),
                entry.skip_reason,
                entry.source.as_str(),
                entry
                    .found_on
                    .map(|seq| to_i64((TABLE, "found_on"), seq))
                    .transpose()?,
                entry.discovered_from,
                entry.furniture,
                to_json((TABLE, "links"), &entry.links)?,
                entry.final_url,
                entry.left_site,
                entry.content_hash,
                entry.simhash.map(bits_to_i64),
                entry
                    .duplicate_of
                    .map(|seq| to_i64((TABLE, "duplicate_of"), seq))
                    .transpose()?,
                near.map(|(seq, _)| to_i64((TABLE, "near_duplicate_of"), seq))
                    .transpose()?,
                near.map(|(_, bits)| to_i32((TABLE, "near_duplicate_bits"), bits))
                    .transpose()?,
                entry.lastmod.map(Timestamp::to_sqlx),
                entry.item_id.map(|id| id.as_uuid()),
                entry.created_at.to_sqlx(),
                entry.fetched_at.map(Timestamp::to_sqlx),
                to_json((TABLE, "spellings"), &entry.spellings)?,
                to_i32((TABLE, "text_links"), entry.text_links)?,
            )
            .execute(&mut *transaction)
            .await?;
        }
        transaction.commit().await?;
        Ok(())
    }

    /// Every entry of a crawl, in the order the crawl came to know them.
    ///
    /// # Errors
    ///
    /// Fails when the query fails or a row does not parse.
    pub async fn all(&self, job_id: JobId) -> Result<Vec<FrontierEntry>, StoreError> {
        // As many as `crawl.max_frontier` says, which has no largest value.
        let mut transaction = begin_unbounded(self.pool).await?;
        let rows = sqlx::query_as!(
            FrontierRow,
            "SELECT id, job_id, seq, url, url_key, site, depth, state, skip_reason, source,
                    found_on, discovered_from, furniture, links, text_links, spellings, final_url,
                    left_site,
                    content_hash, simhash, duplicate_of, near_duplicate_of, near_duplicate_bits,
                    lastmod, item_id, created_at, fetched_at
             FROM crawl_frontier
             WHERE job_id = $1
             ORDER BY seq",
            job_id.as_uuid(),
        )
        .fetch_all(&mut *transaction)
        .await?;
        transaction.commit().await?;
        rows.into_iter().map(FrontierEntry::try_from).collect()
    }

    /// The entries of a crawl at these positions, in position order: what
    /// an item of a crawl says about the pages it names.
    ///
    /// # Errors
    ///
    /// Fails when the query fails, a row does not parse or a position is
    /// out of range.
    pub async fn at(&self, job_id: JobId, seqs: &[u64]) -> Result<Vec<FrontierEntry>, StoreError> {
        let seqs = seqs
            .iter()
            .map(|seq| to_i64(("crawl_frontier", "seq"), *seq))
            .collect::<Result<Vec<i64>, StoreError>>()?;
        sqlx::query_as!(
            FrontierRow,
            "SELECT id, job_id, seq, url, url_key, site, depth, state, skip_reason, source,
                    found_on, discovered_from, furniture, links, text_links, spellings, final_url,
                    left_site,
                    content_hash, simhash, duplicate_of, near_duplicate_of, near_duplicate_bits,
                    lastmod, item_id, created_at, fetched_at
             FROM crawl_frontier
             WHERE job_id = $1 AND seq = ANY($2)
             ORDER BY seq",
            job_id.as_uuid(),
            &seqs,
        )
        .fetch_all(self.pool)
        .await?
        .into_iter()
        .map(FrontierEntry::try_from)
        .collect()
    }

    /// Claims a queued entry for the item that reads its page: the entry
    /// is `fetching` and the item's from here on. Returns whether it is
    /// the caller's: `false` for an entry that is not queued, and for one
    /// another worker holds at this moment (`SELECT ... FOR UPDATE SKIP
    /// LOCKED`), so that no page of a crawl is asked for twice even when a
    /// job changed hands. The crawl is the one held under `lease`.
    ///
    /// # Errors
    ///
    /// [`StoreError::LeaseLost`] when the job is not held under `lease`;
    /// fails when the query fails or the position is out of range.
    pub async fn claim(
        &self,
        lease: Lease,
        seq: u64,
        item_id: JobItemId,
    ) -> Result<bool, StoreError> {
        let mut transaction = begin_record(self.places).await?;
        let row = sqlx::query!(
            r#"WITH held AS (
                   SELECT id FROM jobs WHERE id = $1 AND worker = $4 FOR SHARE
               ), claimed AS (
                   UPDATE crawl_frontier
                   SET state = 'fetching', item_id = $3
                   WHERE id = (
                       SELECT id FROM crawl_frontier
                       WHERE job_id IN (SELECT id FROM held) AND seq = $2 AND state = 'queued'
                       FOR UPDATE SKIP LOCKED
                   )
                   RETURNING id
               )
               SELECT EXISTS (SELECT 1 FROM held) AS "held!",
                      EXISTS (SELECT 1 FROM claimed) AS "done!""#,
            lease.job.as_uuid(),
            to_i64(("crawl_frontier", "seq"), seq)?,
            item_id.as_uuid(),
            lease.token,
        )
        .fetch_one(&mut *transaction)
        .await?;
        if !row.held {
            return Err(lease.lost());
        }
        transaction.commit().await?;
        Ok(row.done)
    }

    /// How many of a crawl's entries are in `state`.
    ///
    /// # Errors
    ///
    /// Fails when the query fails.
    pub async fn count(&self, job_id: JobId, state: FrontierState) -> Result<u64, StoreError> {
        let row = sqlx::query!(
            r#"SELECT count(*) AS "count!" FROM crawl_frontier WHERE job_id = $1 AND state = $2"#,
            job_id.as_uuid(),
            state.as_str(),
        )
        .fetch_one(self.pool)
        .await?;
        to_u64(("crawl_frontier", "count"), row.count)
    }
}
