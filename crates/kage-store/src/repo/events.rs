//! The `health_events`, `selftest_runs` and `domain_breakers` tables.

use jiff::Timestamp;
use jiff_sqlx::ToSqlx as _;
use kage_core::alert::Alert;
use kage_core::domain::{DomainBreaker, HealthEvent, Render, SelftestRun, SubjectKind};
use kage_core::ids::{HealthEventId, PersonaId, SelftestRunId};
use uuid::Uuid;

use super::{begin_booking, page_limit, repository};
use crate::StoreError;
use crate::convert::{parse, to_i32, to_u32};
use sqlx::PgConnection;

repository!(
    /// Health events, including stored operator alerts.
    HealthEventRepo
);

struct HealthEventRow {
    id: Uuid,
    at: Timestamp,
    subject_kind: String,
    subject_id: Option<Uuid>,
    kind: String,
    severity: String,
    details: serde_json::Value,
}

impl TryFrom<HealthEventRow> for HealthEvent {
    type Error = StoreError;

    fn try_from(row: HealthEventRow) -> Result<Self, StoreError> {
        const TABLE: &str = "health_events";
        Ok(Self {
            id: HealthEventId::from_uuid(row.id),
            at: row.at,
            subject_kind: parse((TABLE, "subject_kind"), &row.subject_kind)?,
            subject_id: row.subject_id,
            kind: row.kind,
            severity: parse_severity(&row.severity)?,
            details: row.details,
        })
    }
}

/// Appends an event on a connection, inside whatever transaction it holds.
pub(crate) async fn insert_event(
    connection: &mut PgConnection,
    event: &HealthEvent,
) -> Result<(), StoreError> {
    sqlx::query!(
        "INSERT INTO health_events (id, at, subject_kind, subject_id, kind, severity, details)
             VALUES ($1, $2, $3, $4, $5, $6, $7)",
        event.id.as_uuid(),
        event.at.to_sqlx(),
        event.subject_kind.as_str(),
        event.subject_id,
        event.kind,
        event.severity.as_str(),
        event.details,
    )
    .execute(connection)
    .await?;
    Ok(())
}

fn parse_severity(text: &str) -> Result<kage_core::alert::AlertSeverity, StoreError> {
    use kage_core::alert::AlertSeverity;

    [
        AlertSeverity::Info,
        AlertSeverity::Warning,
        AlertSeverity::Critical,
    ]
    .into_iter()
    .find(|severity| severity.as_str() == text)
    .ok_or_else(|| StoreError::Corrupt {
        table: "health_events",
        column: "severity",
        reason: format!("unknown severity {text:?}"),
    })
}

impl HealthEventRepo<'_> {
    /// Appends an event.
    ///
    /// # Errors
    ///
    /// Fails when the query fails.
    pub async fn insert(&self, event: &HealthEvent) -> Result<(), StoreError> {
        let mut connection = self.pool.acquire().await?;
        insert_event(&mut connection, event).await
    }

    /// Stores an operator alert as a health event about `subject_kind`, and
    /// about the one subject the alert names, if it names one. The alert's
    /// message is kept inside the details.
    ///
    /// # Errors
    ///
    /// Fails when the query fails.
    pub async fn record_alert(
        &self,
        subject_kind: SubjectKind,
        alert: &Alert,
    ) -> Result<HealthEvent, StoreError> {
        let event = HealthEvent {
            id: HealthEventId::new(),
            at: alert.at,
            subject_kind,
            subject_id: alert.subject,
            kind: alert.kind.as_str().to_owned(),
            severity: alert.severity,
            details: serde_json::json!({
                "message": alert.message,
                "details": alert.details,
            }),
        };
        self.insert(&event).await?;
        Ok(event)
    }

    /// Deletes every event older than `before` (F595), in batches of at most
    /// `batch` rows, each a statement of its own. Returns how many went.
    ///
    /// # Errors
    ///
    /// Fails when a query fails; what earlier batches deleted stays deleted.
    pub async fn delete_before(&self, before: Timestamp, batch: u32) -> Result<u64, StoreError> {
        let batch = i64::from(batch.max(1));
        let mut deleted = 0;
        loop {
            let done = sqlx::query!(
                "DELETE FROM health_events WHERE id IN (
                     SELECT id FROM health_events WHERE at < $1 LIMIT $2
                 )",
                before.to_sqlx(),
                batch,
            )
            .execute(self.pool)
            .await?;
            deleted += done.rows_affected();
            if done.rows_affected() < batch.unsigned_abs() {
                return Ok(deleted);
            }
        }
    }

    /// Whether an event of this kind was recorded at or after `since`: for
    /// what is raised once per period, across restarts.
    ///
    /// # Errors
    ///
    /// Fails when the query fails.
    pub async fn exists_since(&self, kind: &str, since: Timestamp) -> Result<bool, StoreError> {
        let found = sqlx::query_scalar!(
            r#"SELECT EXISTS (SELECT 1 FROM health_events WHERE kind = $1 AND at >= $2) AS "found!""#,
            kind,
            since.to_sqlx(),
        )
        .fetch_one(self.pool)
        .await?;
        Ok(found)
    }

    /// The most recent events, newest first, optionally about one kind of
    /// subject.
    ///
    /// # Errors
    ///
    /// Fails when the query fails or a row does not parse.
    pub async fn recent(
        &self,
        subject_kind: Option<SubjectKind>,
        limit: u32,
    ) -> Result<Vec<HealthEvent>, StoreError> {
        sqlx::query_as!(
            HealthEventRow,
            "SELECT id, at, subject_kind, subject_id, kind, severity, details
             FROM health_events
             WHERE $1::text IS NULL OR subject_kind = $1
             ORDER BY id DESC
             LIMIT $2",
            subject_kind.map(SubjectKind::as_str),
            page_limit(limit),
        )
        .fetch_all(self.pool)
        .await?
        .into_iter()
        .map(HealthEvent::try_from)
        .collect()
    }
}

repository!(
    /// Fingerprint self-test runs.
    SelftestRepo
);

struct SelftestRow {
    id: Uuid,
    persona_id: Uuid,
    engine: String,
    render: String,
    started_at: Timestamp,
    finished_at: Timestamp,
    passed: bool,
    score: Option<f32>,
    findings: serde_json::Value,
}

impl TryFrom<SelftestRow> for SelftestRun {
    type Error = StoreError;

    fn try_from(row: SelftestRow) -> Result<Self, StoreError> {
        const TABLE: &str = "selftest_runs";
        Ok(Self {
            id: SelftestRunId::from_uuid(row.id),
            persona_id: PersonaId::from_uuid(row.persona_id),
            engine: parse((TABLE, "engine"), &row.engine)?,
            render: parse((TABLE, "render"), &row.render)?,
            started_at: row.started_at,
            finished_at: row.finished_at,
            passed: row.passed,
            score: row.score,
            findings: row.findings,
        })
    }
}

impl SelftestRepo<'_> {
    /// Stores a finished run.
    ///
    /// # Errors
    ///
    /// Fails when the query fails.
    pub async fn insert(&self, run: &SelftestRun) -> Result<(), StoreError> {
        sqlx::query!(
            "INSERT INTO selftest_runs (id, persona_id, engine, render, started_at, finished_at,
                                        passed, score, findings)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)",
            run.id.as_uuid(),
            run.persona_id.as_uuid(),
            run.engine.as_str(),
            run.render.as_str(),
            run.started_at.to_sqlx(),
            run.finished_at.to_sqlx(),
            run.passed,
            run.score,
            run.findings,
        )
        .execute(self.pool)
        .await?;
        Ok(())
    }

    /// A persona's most recent run on one path.
    ///
    /// # Errors
    ///
    /// Fails when the query fails or the row does not parse.
    pub async fn latest(
        &self,
        persona_id: PersonaId,
        render: Render,
    ) -> Result<Option<SelftestRun>, StoreError> {
        sqlx::query_as!(
            SelftestRow,
            "SELECT id, persona_id, engine, render, started_at, finished_at, passed, score, findings
             FROM selftest_runs
             WHERE persona_id = $1 AND render = $2
             ORDER BY started_at DESC, id DESC
             LIMIT 1",
            persona_id.as_uuid(),
            render.as_str(),
        )
        .fetch_optional(self.pool)
        .await?
        .map(SelftestRun::try_from)
        .transpose()
    }

    /// A persona's most recent runs on both paths, newest first.
    ///
    /// # Errors
    ///
    /// Fails when the query fails or a row does not parse.
    pub async fn recent(
        &self,
        persona_id: PersonaId,
        limit: u32,
    ) -> Result<Vec<SelftestRun>, StoreError> {
        sqlx::query_as!(
            SelftestRow,
            "SELECT id, persona_id, engine, render, started_at, finished_at, passed, score, findings
             FROM selftest_runs
             WHERE persona_id = $1
             ORDER BY started_at DESC, id DESC
             LIMIT $2",
            persona_id.as_uuid(),
            page_limit(limit),
        )
        .fetch_all(self.pool)
        .await?
        .into_iter()
        .map(SelftestRun::try_from)
        .collect()
    }

    /// How many runs a persona has on one path: the number of its next
    /// scheduled run, which decides that run's jitter.
    ///
    /// # Errors
    ///
    /// Fails when the query fails.
    pub async fn count(&self, persona_id: PersonaId, render: Render) -> Result<u64, StoreError> {
        let count = sqlx::query_scalar!(
            r#"SELECT count(*) AS "count!" FROM selftest_runs WHERE persona_id = $1 AND render = $2"#,
            persona_id.as_uuid(),
            render.as_str(),
        )
        .fetch_one(self.pool)
        .await?;
        Ok(u64::try_from(count).unwrap_or(0))
    }
}

repository!(
    /// Per-domain circuit breakers.
    BreakerRepo
);

struct BreakerRow {
    domain: String,
    state: String,
    block_count_1h: i32,
    window_started_at: Option<jiff_sqlx::Timestamp>,
    paused_until: Option<jiff_sqlx::Timestamp>,
    trips: i32,
    trial_started_at: Option<jiff_sqlx::Timestamp>,
    updated_at: Timestamp,
}

impl TryFrom<BreakerRow> for DomainBreaker {
    type Error = StoreError;

    fn try_from(row: BreakerRow) -> Result<Self, StoreError> {
        const TABLE: &str = "domain_breakers";
        Ok(Self {
            domain: row.domain,
            state: parse((TABLE, "state"), &row.state)?,
            block_count_1h: to_u32((TABLE, "block_count_1h"), row.block_count_1h)?,
            window_started_at: row.window_started_at.map(jiff_sqlx::Timestamp::to_jiff),
            paused_until: row.paused_until.map(jiff_sqlx::Timestamp::to_jiff),
            trips: to_u32((TABLE, "trips"), row.trips)?,
            trial_started_at: row.trial_started_at.map(jiff_sqlx::Timestamp::to_jiff),
            updated_at: row.updated_at,
        })
    }
}

impl BreakerRepo<'_> {
    /// The breaker for a domain; `None` when the domain has never had a
    /// block counted.
    ///
    /// # Errors
    ///
    /// Fails when the query fails or the row does not parse.
    pub async fn get(&self, domain: &str) -> Result<Option<DomainBreaker>, StoreError> {
        sqlx::query_as!(
            BreakerRow,
            "SELECT domain, state, block_count_1h, window_started_at, paused_until, trips,
                    trial_started_at, updated_at
             FROM domain_breakers WHERE domain = $1",
            domain,
        )
        .fetch_optional(self.pool)
        .await?
        .map(DomainBreaker::try_from)
        .transpose()
    }

    /// Stores a breaker, replacing the one for the same domain.
    ///
    /// Two writers that both read, change and `upsert` can overwrite each
    /// other; use [`BreakerRepo::modify`] for a change that depends on what
    /// is stored, such as counting a block.
    ///
    /// # Errors
    ///
    /// Fails when the query fails or a counter is out of range.
    pub async fn upsert(&self, breaker: &DomainBreaker) -> Result<(), StoreError> {
        let mut connection = self.pool.acquire().await?;
        write_breaker(&mut connection, breaker).await
    }

    /// Reads the breaker of a domain (a closed one as of `now` when the
    /// domain has none), lets `change` alter it, and writes it back, in one
    /// transaction that holds the row lock: two blocks counted at the same
    /// moment are both counted, and only one request becomes the trial.
    ///
    /// # Errors
    ///
    /// Fails when a query fails, the row does not parse or a counter is out
    /// of range; nothing is written in that case.
    pub async fn modify<T>(
        &self,
        domain: &str,
        now: Timestamp,
        change: impl FnOnce(&mut DomainBreaker) -> T,
    ) -> Result<T, StoreError> {
        let mut transaction = self.pool.begin().await?;
        let changed = modify_breaker(&mut transaction, domain, now, change).await?;
        transaction.commit().await?;
        Ok(changed)
    }

    /// As [`Self::modify`], for what an attempt said of the domain: the
    /// write waits as those of an answer do.
    ///
    /// # Errors
    ///
    /// As [`Self::modify`].
    pub async fn settle<T>(
        &self,
        domain: &str,
        now: Timestamp,
        change: impl FnOnce(&mut DomainBreaker) -> T,
    ) -> Result<T, StoreError> {
        let mut write = begin_booking(self.places).await?;
        let changed = modify_breaker(&mut write, domain, now, change).await?;
        write.commit().await?;
        Ok(changed)
    }

    /// As [`Self::settle`], for a domain that has a breaker; `None`, and
    /// nothing written, for one that never counted a block.
    ///
    /// # Errors
    ///
    /// As [`Self::modify`].
    pub async fn settle_known<T>(
        &self,
        domain: &str,
        change: impl FnOnce(&mut DomainBreaker) -> T,
    ) -> Result<Option<T>, StoreError> {
        let mut transaction = begin_booking(self.places).await?;
        let Some(mut breaker) = lock_breaker(&mut transaction, domain).await? else {
            return Ok(None);
        };
        let result = change(&mut breaker);
        write_breaker(&mut transaction, &breaker).await?;
        transaction.commit().await?;
        Ok(Some(result))
    }

    /// Every breaker stored as open, by domain. Use
    /// [`DomainBreaker::is_open`] to tell whether its pause still runs.
    ///
    /// # Errors
    ///
    /// Fails when the query fails or a row does not parse.
    pub async fn list_open(&self) -> Result<Vec<DomainBreaker>, StoreError> {
        sqlx::query_as!(
            BreakerRow,
            "SELECT domain, state, block_count_1h, window_started_at, paused_until, trips,
                    trial_started_at, updated_at
             FROM domain_breakers WHERE state = 'open' ORDER BY domain",
        )
        .fetch_all(self.pool)
        .await?
        .into_iter()
        .map(DomainBreaker::try_from)
        .collect()
    }
}

pub(super) async fn modify_breaker<T>(
    connection: &mut PgConnection,
    domain: &str,
    now: Timestamp,
    change: impl FnOnce(&mut DomainBreaker) -> T,
) -> Result<T, StoreError> {
    // The row must exist before it can be locked.
    sqlx::query!(
        "INSERT INTO domain_breakers (domain, updated_at) VALUES ($1, $2)
             ON CONFLICT (domain) DO NOTHING",
        domain,
        now.to_sqlx(),
    )
    .execute(&mut *connection)
    .await?;
    let mut breaker = lock_breaker(connection, domain)
        .await?
        .ok_or(sqlx::Error::RowNotFound)?;
    let result = change(&mut breaker);
    write_breaker(connection, &breaker).await?;
    Ok(result)
}

/// The breaker of a domain, held against other writers until the
/// transaction ends.
async fn lock_breaker(
    connection: &mut PgConnection,
    domain: &str,
) -> Result<Option<DomainBreaker>, StoreError> {
    sqlx::query_as!(
        BreakerRow,
        "SELECT domain, state, block_count_1h, window_started_at, paused_until, trips,
                    trial_started_at, updated_at
             FROM domain_breakers WHERE domain = $1 FOR UPDATE",
        domain,
    )
    .fetch_optional(connection)
    .await?
    .map(DomainBreaker::try_from)
    .transpose()
}

async fn write_breaker(
    connection: &mut PgConnection,
    breaker: &DomainBreaker,
) -> Result<(), StoreError> {
    const TABLE: &str = "domain_breakers";
    sqlx::query!(
        "INSERT INTO domain_breakers (domain, state, block_count_1h, window_started_at,
                                      paused_until, trips, trial_started_at, updated_at)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8)
         ON CONFLICT (domain) DO UPDATE
         SET state = EXCLUDED.state, block_count_1h = EXCLUDED.block_count_1h,
             window_started_at = EXCLUDED.window_started_at,
             paused_until = EXCLUDED.paused_until, trips = EXCLUDED.trips,
             trial_started_at = EXCLUDED.trial_started_at, updated_at = EXCLUDED.updated_at",
        breaker.domain,
        breaker.state.as_str(),
        to_i32((TABLE, "block_count_1h"), breaker.block_count_1h)?,
        breaker.window_started_at.map(Timestamp::to_sqlx),
        breaker.paused_until.map(Timestamp::to_sqlx),
        to_i32((TABLE, "trips"), breaker.trips)?,
        breaker.trial_started_at.map(Timestamp::to_sqlx),
        breaker.updated_at.to_sqlx(),
    )
    .execute(connection)
    .await?;
    Ok(())
}
