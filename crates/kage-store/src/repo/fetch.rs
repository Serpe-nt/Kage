//! The `requests`, `attempts` and `results` tables.

use jiff::Timestamp;
use jiff_sqlx::ToSqlx as _;
use kage_core::domain::{Attempt, Engine, Exit, FetchRecord, Level, RequestRecord, SessionId};
use kage_core::ids::{ApiKeyId, AttemptId, JobId, PersonaId, RequestId, ResultId};
use kage_core::outcome::Outcome;
use serde::Deserialize;
use sqlx::PgConnection;
use uuid::Uuid;

use super::{Lease, begin_record, begin_unbounded, repository};
use crate::StoreError;
use crate::convert::{
    from_json, from_json_opt, from_json_text, parse, parse_opt, to_i32, to_i64, to_json,
    to_json_opt, to_u16_opt, to_u32, to_u64,
};

repository!(
    /// Fetch requests as they were accepted.
    RequestRepo
);

struct RequestRow {
    id: Uuid,
    api_key_id: Option<Uuid>,
    job_id: Option<Uuid>,
    session_id: Option<String>,
    url: String,
    method: String,
    domain: String,
    level: i16,
    spec: serde_json::Value,
    created_at: Timestamp,
    finished_at: Option<jiff_sqlx::Timestamp>,
    outcome: Option<String>,
}

/// A request's level as the table keeps it.
pub(super) fn level_of(level: i16) -> Result<Level, StoreError> {
    u64::try_from(level)
        .ok()
        .and_then(Level::from_number)
        .ok_or_else(|| StoreError::Corrupt {
            table: "requests",
            column: "level",
            reason: format!("{level} is not a level"),
        })
}

impl TryFrom<RequestRow> for RequestRecord {
    type Error = StoreError;

    fn try_from(row: RequestRow) -> Result<Self, StoreError> {
        const TABLE: &str = "requests";
        Ok(Self {
            id: RequestId::from_uuid(row.id),
            api_key_id: row.api_key_id.map(ApiKeyId::from_uuid),
            job_id: row.job_id.map(JobId::from_uuid),
            session_id: parse_opt::<SessionId>((TABLE, "session_id"), row.session_id.as_deref())?,
            url: row.url,
            method: row.method,
            domain: row.domain,
            level: level_of(row.level)?,
            spec: row.spec,
            created_at: row.created_at,
            finished_at: row.finished_at.map(jiff_sqlx::Timestamp::to_jiff),
            outcome: parse_opt::<Outcome>((TABLE, "outcome"), row.outcome.as_deref())?,
        })
    }
}

impl RequestRepo<'_> {
    /// Stores a new request.
    ///
    /// # Errors
    ///
    /// Fails when the query fails.
    pub async fn insert(&self, request: &RequestRecord) -> Result<(), StoreError> {
        insert_request(self.pool, request).await
    }

    /// As [`Self::insert`], for a request of a job, only while the job is held
    /// under `lease`: a worker that stalled and lost the job begins none that
    /// the next one, which has ended the open ones, knows nothing of (F497).
    /// The job's row is locked first, as every write under a lease locks it.
    ///
    /// # Errors
    ///
    /// [`StoreError::LeaseLost`], and nothing is written, when the job is not
    /// held under `lease`; fails when a query fails.
    pub async fn insert_under(
        &self,
        request: &RequestRecord,
        lease: Lease,
    ) -> Result<(), StoreError> {
        let mut transaction = self.pool.begin().await?;
        super::jobs::hold(&mut transaction, lease).await?;
        insert_request(&mut *transaction, request).await?;
        transaction.commit().await?;
        Ok(())
    }

    /// As [`Self::insert`], for a request whose page a site has answered
    /// already (a page a flow captured): the write waits as those of an
    /// answer do. With a `lease`, only while the job is held under it, as
    /// [`Self::insert_under`].
    ///
    /// # Errors
    ///
    /// [`StoreError::LeaseLost`], and nothing is written, when the job is not
    /// held under `lease`; fails when a query fails.
    pub async fn insert_answered(
        &self,
        request: &RequestRecord,
        lease: Option<Lease>,
    ) -> Result<(), StoreError> {
        let mut transaction = begin_record(self.places).await?;
        if let Some(lease) = lease {
            super::jobs::hold(&mut transaction, lease).await?;
        }
        insert_request(&mut *transaction, request).await?;
        transaction.commit().await?;
        Ok(())
    }

    /// The request with this id.
    ///
    /// # Errors
    ///
    /// Fails when the query fails or the row does not parse.
    pub async fn get(&self, id: RequestId) -> Result<Option<RequestRecord>, StoreError> {
        sqlx::query_as!(
            RequestRow,
            "SELECT id, api_key_id, job_id, session_id, url, method, domain, level, spec,
                    created_at, finished_at, outcome
             FROM requests WHERE id = $1",
            id.as_uuid(),
        )
        .fetch_optional(self.pool)
        .await?
        .map(RequestRecord::try_from)
        .transpose()
    }

    /// How many requests a key has made since `since` that were not served
    /// from the cache: what its daily page budget is counted against. A
    /// page that was not fetched is not a page of the budget (spec §15), and
    /// neither is what a flow captured, which is stored as a request of its
    /// own (its spec names the `flow` and the `step`): the flow is the page
    /// (F518).
    ///
    /// # Errors
    ///
    /// Fails when the query fails.
    pub async fn count_for_key_since(
        &self,
        api_key_id: ApiKeyId,
        since: Timestamp,
    ) -> Result<u64, StoreError> {
        let count = sqlx::query_scalar!(
            r#"SELECT count(*) AS "count!" FROM requests
               WHERE api_key_id = $1 AND created_at >= $2
                 AND NOT (spec ? 'flow' AND spec ? 'step')
                 AND NOT EXISTS (SELECT 1 FROM results
                                 WHERE results.request_id = requests.id AND results.cached)"#,
            api_key_id.as_uuid(),
            since.to_sqlx(),
        )
        .fetch_one(self.pool)
        .await?;
        Ok(u64::try_from(count).unwrap_or(0))
    }

    /// Writes down that the flow of a request acts from `at` on, before it
    /// does (F388): `true` once that is written, and only then may the flow
    /// act. `false`, and nothing is written, when the request has ended, was
    /// marked before or does not exist. The job's row is locked for the
    /// statement, as every write under a lease locks it; `lease` is `None`
    /// for the request of no job, which nobody takes up again.
    ///
    /// # Errors
    ///
    /// [`StoreError::LeaseLost`] when the job is not held under `lease`;
    /// fails when the query fails.
    pub async fn mark_acted(
        &self,
        id: RequestId,
        lease: Option<Lease>,
        at: Timestamp,
    ) -> Result<bool, StoreError> {
        let row = sqlx::query!(
            r#"WITH held AS (
                   SELECT id FROM jobs WHERE id = $3 AND worker = $4 FOR SHARE
               ), marked AS (
                   UPDATE requests SET acted_at = $2
                   WHERE id = $1 AND acted_at IS NULL AND finished_at IS NULL
                     AND job_id IS NOT DISTINCT FROM $3
                     AND ($3::uuid IS NULL OR EXISTS (SELECT 1 FROM held))
                   RETURNING id
               )
               SELECT EXISTS (SELECT 1 FROM held) AS "held!",
                      EXISTS (SELECT 1 FROM marked) AS "done!""#,
            id.as_uuid(),
            at.to_sqlx(),
            lease.map(|lease| lease.job.as_uuid()),
            lease.map(|lease| lease.token),
        )
        .fetch_one(self.pool)
        .await?;
        match lease {
            Some(lease) if !row.held => Err(lease.lost()),
            _ => Ok(row.done),
        }
    }

    /// Takes back what [`Self::mark_acted`] wrote with the same `at` for a
    /// flow that is known not to have acted after all: it had given up
    /// waiting. Only while its job is held under the same `lease`, and never
    /// the mark of another run.
    ///
    /// # Errors
    ///
    /// As [`Self::mark_acted`]; the mark then stays.
    pub async fn unmark_acted(
        &self,
        id: RequestId,
        lease: Option<Lease>,
        at: Timestamp,
    ) -> Result<(), StoreError> {
        let row = sqlx::query!(
            r#"WITH held AS (
                   SELECT id FROM jobs WHERE id = $2 AND worker = $3 FOR SHARE
               ), unmarked AS (
                   UPDATE requests SET acted_at = NULL
                   WHERE id = $1 AND acted_at = $4 AND job_id IS NOT DISTINCT FROM $2
                     AND ($2::uuid IS NULL OR EXISTS (SELECT 1 FROM held))
               )
               SELECT EXISTS (SELECT 1 FROM held) AS "held!""#,
            id.as_uuid(),
            lease.map(|lease| lease.job.as_uuid()),
            lease.map(|lease| lease.token),
            at.to_sqlx(),
        )
        .fetch_one(self.pool)
        .await?;
        match lease {
            Some(lease) if !row.held => Err(lease.lost()),
            _ => Ok(()),
        }
    }

    /// Writes down that a `POST` is about to be sent, at `at`, before any of
    /// it is (F628). `known` is the mark its caller knows of, `None` for none:
    /// of two workers that have the same request only one marks it, whichever
    /// holds its job, and only that one may send it.
    ///
    /// # Errors
    ///
    /// [`StoreError::SentElsewhere`], and nothing is written, when the request
    /// has another mark by now, has ended or does not exist; fails when the
    /// query fails.
    pub async fn mark_sent(
        &self,
        id: RequestId,
        known: Option<Timestamp>,
        at: Timestamp,
    ) -> Result<(), StoreError> {
        let marked = sqlx::query!(
            "UPDATE requests SET acted_at = $2
             WHERE id = $1 AND acted_at IS NOT DISTINCT FROM $3 AND finished_at IS NULL",
            id.as_uuid(),
            at.to_sqlx(),
            known.map(Timestamp::to_sqlx),
        )
        .execute(self.pool)
        .await?;
        if marked.rows_affected() == 0 {
            return Err(StoreError::SentElsewhere { request: id });
        }
        Ok(())
    }

    /// Since when the flow of a request may have acted
    /// ([`Self::mark_acted`]), or when a `POST` was last about to be sent
    /// ([`Self::mark_sent`]); `None` for one that has not and was not.
    ///
    /// # Errors
    ///
    /// Fails when the query fails.
    pub async fn acted_at(&self, id: RequestId) -> Result<Option<Timestamp>, StoreError> {
        let acted =
            sqlx::query_scalar!("SELECT acted_at FROM requests WHERE id = $1", id.as_uuid(),)
                .fetch_optional(self.pool)
                .await?;
        Ok(acted.flatten().map(jiff_sqlx::Timestamp::to_jiff))
    }

    /// Makes a request that was accepted by itself part of a job: a
    /// synchronous fetch that outlasted its wall time and is carried on as
    /// one (spec §8.4). Only a request of no job, or of this one, and of
    /// the job's key is made the job's (review of #113). Returns whether it
    /// is the job's now.
    ///
    /// # Errors
    ///
    /// Fails when the query fails.
    pub async fn adopt(&self, id: RequestId, job_id: JobId) -> Result<bool, StoreError> {
        let done = sqlx::query!(
            "UPDATE requests SET job_id = $2
             WHERE id = $1 AND (job_id IS NULL OR job_id = $2)
               AND api_key_id IS NOT DISTINCT FROM (SELECT api_key_id FROM jobs WHERE id = $2)",
            id.as_uuid(),
            job_id.as_uuid(),
        )
        .execute(self.pool)
        .await?;
        Ok(done.rows_affected() == 1)
    }

    /// Deletes the requests that were accepted before `before`, of one key
    /// or of all, with their attempts, their results and the rows of what
    /// they kept: those that are no job's. A job's go with their job
    /// ([`JobRepo::delete_finished`](super::JobRepo::delete_finished)) and
    /// with nothing else: taken here as well, one that has not ended would
    /// lose its results, and two purges at once would wait for each other
    /// (F605). A request that has not ended is left unless it is a day older
    /// than `before`, and the request an open item of a job waits on (a
    /// fetch that is not its job's yet) is always left: both are still
    /// somebody's work. The artifact files go with the artifact store's next
    /// sweep of orphans. Returns how many requests and how many artifact
    /// rows were deleted.
    ///
    /// # Errors
    ///
    /// Fails when a statement fails.
    pub async fn delete_before(
        &self,
        before: Timestamp,
        api_key_id: Option<ApiKeyId>,
    ) -> Result<(u64, u64), StoreError> {
        let key = api_key_id.map(|id| id.as_uuid());
        let (mut requests, mut artifacts) = (0, 0);
        loop {
            let mut transaction = begin_unbounded(self.pool).await?;
            let ids: Vec<Uuid> = sqlx::query_scalar!(
                "SELECT id FROM requests
                 WHERE created_at < $1
                   AND ($2::uuid IS NULL OR api_key_id = $2)
                   AND job_id IS NULL
                   AND (finished_at IS NOT NULL OR created_at < $1 - interval '1 day')
                   AND NOT EXISTS (
                       SELECT 1 FROM job_items
                       WHERE job_items.request_id = requests.id
                         AND job_items.state IN ('queued', 'running'))
                 ORDER BY created_at
                 LIMIT 500
                 FOR UPDATE SKIP LOCKED",
                before.to_sqlx(),
                key,
            )
            .fetch_all(&mut *transaction)
            .await?;
            if ids.is_empty() {
                transaction.rollback().await?;
                return Ok((requests, artifacts));
            }
            // Artifact rows point at their request with SET NULL: they are
            // removed by name, or nobody could read or purge them later.
            artifacts += sqlx::query!("DELETE FROM artifacts WHERE request_id = ANY($1)", &ids)
                .execute(&mut *transaction)
                .await?
                .rows_affected();
            requests += sqlx::query!("DELETE FROM requests WHERE id = ANY($1)", &ids)
                .execute(&mut *transaction)
                .await?
                .rows_affected();
            transaction.commit().await?;
        }
    }
}

/// Inserts a request through the pool or a transaction.
async fn insert_request<'e>(
    executor: impl sqlx::PgExecutor<'e>,
    request: &RequestRecord,
) -> Result<(), StoreError> {
    sqlx::query!(
        "INSERT INTO requests (id, api_key_id, job_id, session_id, url, method, domain, level,
                                   spec, created_at, finished_at, outcome)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12)",
        request.id.as_uuid(),
        request.api_key_id.map(|id| id.as_uuid()),
        request.job_id.map(|id| id.as_uuid()),
        request.session_id.as_ref().map(SessionId::as_str),
        request.url,
        request.method,
        request.domain,
        i16::from(request.level.number()),
        request.spec,
        request.created_at.to_sqlx(),
        request.finished_at.map(Timestamp::to_sqlx),
        request.outcome.map(Outcome::as_str),
    )
    .execute(executor)
    .await?;
    Ok(())
}

repository!(
    /// Attempts: each try at a request with one persona.
    AttemptRepo
);

/// A row of `attempts`, as a query's columns or as `to_jsonb` writes it.
#[derive(Deserialize)]
pub(super) struct AttemptRow {
    id: Uuid,
    request_id: Uuid,
    n: i32,
    persona_id: Option<Uuid>,
    engine: Option<String>,
    exit: Option<String>,
    render: String,
    started_at: Timestamp,
    finished_at: Timestamp,
    status: Option<i32>,
    final_url: Option<String>,
    redirects: Vec<String>,
    truncated: bool,
    outcome: String,
    block: Option<serde_json::Value>,
    timing: serde_json::Value,
    seed: Option<String>,
    reason: Option<String>,
    patience_ms: Option<i64>,
    is_final: bool,
}

impl TryFrom<AttemptRow> for Attempt {
    type Error = StoreError;

    fn try_from(row: AttemptRow) -> Result<Self, StoreError> {
        const TABLE: &str = "attempts";
        Ok(Self {
            id: AttemptId::from_uuid(row.id),
            request_id: RequestId::from_uuid(row.request_id),
            n: to_u32((TABLE, "n"), row.n)?,
            persona_id: row.persona_id.map(PersonaId::from_uuid),
            engine: parse_opt((TABLE, "engine"), row.engine.as_deref())?,
            exit: parse_opt((TABLE, "exit"), row.exit.as_deref())?,
            render: parse((TABLE, "render"), &row.render)?,
            started_at: row.started_at,
            finished_at: row.finished_at,
            status: to_u16_opt((TABLE, "status"), row.status)?,
            final_url: row.final_url,
            redirects: row.redirects,
            truncated: row.truncated,
            outcome: parse((TABLE, "outcome"), &row.outcome)?,
            block: from_json_opt((TABLE, "block"), row.block)?,
            timing: from_json((TABLE, "timing"), row.timing)?,
            seed: parse_opt((TABLE, "seed"), row.seed.as_deref())?,
            reason: row.reason,
            patience_ms: row
                .patience_ms
                .map(|millis| to_u64((TABLE, "patience_ms"), millis))
                .transpose()?,
            is_final: row.is_final,
        })
    }
}

impl AttemptRepo<'_> {
    /// Stores a finished attempt.
    ///
    /// # Errors
    ///
    /// [`StoreError::Conflict`] when the request already has an attempt with
    /// this number.
    pub async fn insert(&self, attempt: &Attempt) -> Result<(), StoreError> {
        const TABLE: &str = "attempts";
        let mut transaction = begin_record(self.places).await?;
        sqlx::query!(
            "INSERT INTO attempts (id, request_id, n, persona_id, engine, exit, render, started_at,
                                   finished_at, status, final_url, outcome, block, timing, seed,
                                   reason, patience_ms, truncated, redirects, is_final)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17,
                     $18, $19, $20)",
            attempt.id.as_uuid(),
            attempt.request_id.as_uuid(),
            to_i32((TABLE, "n"), attempt.n)?,
            attempt.persona_id.map(|id| id.as_uuid()),
            attempt.engine.map(Engine::as_str),
            attempt.exit.map(Exit::as_str),
            attempt.render.as_str(),
            attempt.started_at.to_sqlx(),
            attempt.finished_at.to_sqlx(),
            attempt.status.map(i32::from),
            attempt.final_url,
            attempt.outcome.as_str(),
            to_json_opt((TABLE, "block"), attempt.block.as_ref())?,
            to_json((TABLE, "timing"), &attempt.timing)?,
            attempt.seed.map(|seed| seed.to_string()),
            attempt.reason,
            attempt
                .patience_ms
                .map(|millis| to_i64((TABLE, "patience_ms"), millis))
                .transpose()?,
            attempt.truncated,
            &attempt.redirects,
            attempt.is_final,
        )
        .execute(&mut *transaction)
        .await?;
        transaction.commit().await?;
        Ok(())
    }

    /// Every attempt of a request, in order.
    ///
    /// # Errors
    ///
    /// Fails when the query fails or a row does not parse.
    pub async fn list_for_request(
        &self,
        request_id: RequestId,
    ) -> Result<Vec<Attempt>, StoreError> {
        sqlx::query_as!(
            AttemptRow,
            "SELECT id, request_id, n, persona_id, engine, exit, render, started_at, finished_at,
                    status, final_url, redirects, truncated, outcome, block, timing, seed,
                    reason, patience_ms, is_final
             FROM attempts WHERE request_id = $1 ORDER BY n",
            request_id.as_uuid(),
        )
        .fetch_all(self.pool)
        .await?
        .into_iter()
        .map(Attempt::try_from)
        .collect()
    }
}

repository!(
    /// Stored results, one per request.
    ResultRepo
);

/// The wrapper sqlx reads a moment into has no serde of its own.
fn cached_at_of_json<'de, D: serde::Deserializer<'de>>(
    from: D,
) -> Result<Option<jiff_sqlx::Timestamp>, D::Error> {
    let at = Option::<Timestamp>::deserialize(from)?;
    Ok(at.map(Timestamp::to_sqlx))
}

/// A row of `results`, as a query's columns or as `to_jsonb` writes it.
#[derive(Deserialize)]
pub(super) struct ResultRow {
    id: Uuid,
    request_id: Uuid,
    outcome: String,
    status: Option<i32>,
    headers: serde_json::Value,
    final_url: Option<String>,
    redirects: Vec<String>,
    truncated: bool,
    /// The document's text, for [`from_json_text`]; no part of the row's
    /// JSON, whose reader has to put it here.
    #[serde(skip)]
    pub(super) extract: Option<String>,
    reading: Option<serde_json::Value>,
    xhr: Option<serde_json::Value>,
    artifacts: serde_json::Value,
    persona: Option<serde_json::Value>,
    block: Option<serde_json::Value>,
    cached: bool,
    #[serde(deserialize_with = "cached_at_of_json")]
    cached_at: Option<jiff_sqlx::Timestamp>,
    reason: Option<String>,
    visit: Option<serde_json::Value>,
    created_at: Timestamp,
}

impl TryFrom<ResultRow> for FetchRecord {
    type Error = StoreError;

    fn try_from(row: ResultRow) -> Result<Self, StoreError> {
        const TABLE: &str = "results";
        Ok(Self {
            id: ResultId::from_uuid(row.id),
            request_id: RequestId::from_uuid(row.request_id),
            outcome: parse((TABLE, "outcome"), &row.outcome)?,
            status: to_u16_opt((TABLE, "status"), row.status)?,
            headers: from_json((TABLE, "headers"), row.headers)?,
            final_url: row.final_url,
            redirects: row.redirects,
            truncated: row.truncated,
            extract: row
                .extract
                .map(|extract| from_json_text((TABLE, "extract"), &extract))
                .transpose()?,
            reading: row.reading,
            xhr: row.xhr,
            artifacts: from_json((TABLE, "artifacts"), row.artifacts)?,
            persona: from_json_opt((TABLE, "persona"), row.persona)?,
            block: from_json_opt((TABLE, "block"), row.block)?,
            cached: row.cached,
            cached_at: row.cached_at.map(jiff_sqlx::Timestamp::to_jiff),
            reason: row.reason,
            // A row stored before the column, or one that keeps nothing.
            visit: from_json_opt((TABLE, "visit"), row.visit)?.unwrap_or_default(),
            created_at: row.created_at,
        })
    }
}

impl ResultRepo<'_> {
    /// Stores the result of a request and ends the request, both or neither:
    /// one that has its result is never open (F498).
    ///
    /// # Errors
    ///
    /// [`StoreError::Conflict`] when the request already has a result.
    pub async fn insert(&self, record: &FetchRecord) -> Result<(), StoreError> {
        let mut transaction = begin_record(self.places).await?;
        insert_result(&mut transaction, record).await?;
        sqlx::query!(
            "UPDATE requests SET outcome = $2, finished_at = $3 WHERE id = $1",
            record.request_id.as_uuid(),
            record.outcome.as_str(),
            record.created_at.to_sqlx(),
        )
        .execute(&mut *transaction)
        .await?;
        transaction.commit().await?;
        Ok(())
    }

    /// Stores the result of a request of a job and ends the request, both
    /// only while the job is held under `lease`: a result that says what
    /// ended a request the site never answered (an item that ended before
    /// its attempt, F109) is the holder's to write, never a worker's that
    /// lost the job (QA round four F249, review of #113). The job's row is
    /// locked first, as every write under a lease locks it.
    ///
    /// # Errors
    ///
    /// [`StoreError::LeaseLost`] when the job is not held under `lease`;
    /// [`StoreError::OtherJob`] when the request is another job's; in both
    /// nothing is written. [`StoreError::Conflict`] when the request
    /// already has a result. A request of no job and of the job's key is
    /// made the lease's job's: a fetch carried on as a job whose request
    /// was written after the job; one of another key is
    /// [`StoreError::OtherJob`] too (review of #113).
    pub async fn insert_under(&self, record: &FetchRecord, lease: Lease) -> Result<(), StoreError> {
        let mut transaction = begin_record(self.places).await?;
        super::jobs::hold(&mut transaction, lease).await?;
        insert_result(&mut transaction, record).await?;
        let ended = sqlx::query!(
            "UPDATE requests SET outcome = $2, finished_at = $3, job_id = $4
             WHERE id = $1 AND (job_id = $4 OR job_id IS NULL)
               AND api_key_id IS NOT DISTINCT FROM (SELECT api_key_id FROM jobs WHERE id = $4)",
            record.request_id.as_uuid(),
            record.outcome.as_str(),
            record.created_at.to_sqlx(),
            lease.job.as_uuid(),
        )
        .execute(&mut *transaction)
        .await?;
        // A request of another job is not this lease's to end: nothing is
        // written (the transaction is dropped).
        if ended.rows_affected() != 1 {
            return Err(StoreError::OtherJob {
                request: record.request_id,
                job: lease.job,
            });
        }
        transaction.commit().await?;
        Ok(())
    }
}

/// Inserts a result in a transaction.
async fn insert_result(
    connection: &mut PgConnection,
    record: &FetchRecord,
) -> Result<(), StoreError> {
    const TABLE: &str = "results";
    sqlx::query!(
        "INSERT INTO results (id, request_id, outcome, status, headers, final_url, redirects,
                                  extract, xhr, artifacts, persona, block, cached,
                                  cached_at, reason, visit, reading, created_at, truncated)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16,
                     $17, $18, $19)",
        record.id.as_uuid(),
        record.request_id.as_uuid(),
        record.outcome.as_str(),
        record.status.map(i32::from),
        to_json((TABLE, "headers"), &record.headers)?,
        record.final_url,
        &record.redirects,
        to_json_opt((TABLE, "extract"), record.extract.as_ref())?,
        to_json_opt((TABLE, "xhr"), record.xhr.as_ref())?,
        to_json((TABLE, "artifacts"), &record.artifacts)?,
        to_json_opt((TABLE, "persona"), record.persona.as_ref())?,
        to_json_opt((TABLE, "block"), record.block.as_ref())?,
        record.cached,
        record.cached_at.map(Timestamp::to_sqlx),
        record.reason,
        to_json_opt(
            (TABLE, "visit"),
            Some(&record.visit).filter(|visit| !visit.is_empty()),
        )?,
        to_json_opt((TABLE, "reading"), record.reading.as_ref())?,
        record.created_at.to_sqlx(),
        record.truncated,
    )
    .execute(connection)
    .await?;
    Ok(())
}

impl ResultRepo<'_> {
    /// The result with this id.
    ///
    /// # Errors
    ///
    /// Fails when the query fails or the row does not parse.
    pub async fn get(&self, id: ResultId) -> Result<Option<FetchRecord>, StoreError> {
        sqlx::query_as!(
            ResultRow,
            "SELECT id, request_id, outcome, status, headers, final_url, redirects, truncated,
                    extract::text AS extract, xhr, artifacts, persona, block, cached,
                    cached_at, reason, visit, reading, created_at
             FROM results WHERE id = $1",
            id.as_uuid(),
        )
        .fetch_optional(self.pool)
        .await?
        .map(FetchRecord::try_from)
        .transpose()
    }

    /// Forgets what a crawl took from the page of a request's result, once
    /// the crawl has recorded the page. Returns whether there was
    /// something to forget.
    ///
    /// # Errors
    ///
    /// Fails when the query fails.
    pub async fn forget_reading(&self, request_id: RequestId) -> Result<bool, StoreError> {
        let done = sqlx::query!(
            "UPDATE results SET reading = NULL WHERE request_id = $1 AND reading IS NOT NULL",
            request_id.as_uuid(),
        )
        .execute(self.pool)
        .await?;
        Ok(done.rows_affected() > 0)
    }

    /// The result of this request.
    ///
    /// # Errors
    ///
    /// Fails when the query fails or the row does not parse.
    pub async fn get_by_request(
        &self,
        request_id: RequestId,
    ) -> Result<Option<FetchRecord>, StoreError> {
        sqlx::query_as!(
            ResultRow,
            "SELECT id, request_id, outcome, status, headers, final_url, redirects, truncated,
                    extract::text AS extract, xhr, artifacts, persona, block, cached,
                    cached_at, reason, visit, reading, created_at
             FROM results WHERE request_id = $1",
            request_id.as_uuid(),
        )
        .fetch_optional(self.pool)
        .await?
        .map(FetchRecord::try_from)
        .transpose()
    }
}
