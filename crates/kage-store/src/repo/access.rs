//! The `api_keys`, `sessions` and `audit_events` tables.

use std::collections::BTreeSet;

use jiff::Timestamp;
use jiff_sqlx::ToSqlx as _;
use kage_core::domain::{
    ApiKey, AuditActor, AuditEvent, AuditOutcome, KeyLimits, Scope, Session, SessionId,
};
use kage_core::ids::{ApiKeyId, AuditEventId, PersonaId};
use uuid::Uuid;

use super::{begin_unbounded, page_limit, repository};
use crate::StoreError;
use crate::convert::{parse, to_i32, to_u32};

repository!(
    /// API keys. Only the hash of a key's secret is stored.
    ApiKeyRepo
);

struct ApiKeyRow {
    id: Uuid,
    name: String,
    secret_hash: Vec<u8>,
    scopes: Vec<String>,
    requests_per_minute: i32,
    max_concurrent: i32,
    daily_page_budget: Option<i32>,
    disabled_at: Option<jiff_sqlx::Timestamp>,
    created_at: Timestamp,
    last_used_at: Option<jiff_sqlx::Timestamp>,
}

impl TryFrom<ApiKeyRow> for ApiKey {
    type Error = StoreError;

    fn try_from(row: ApiKeyRow) -> Result<Self, StoreError> {
        const TABLE: &str = "api_keys";
        let secret_hash: [u8; 32] =
            row.secret_hash
                .try_into()
                .map_err(|bytes: Vec<u8>| StoreError::Corrupt {
                    table: TABLE,
                    column: "secret_hash",
                    reason: format!("{} bytes instead of 32", bytes.len()),
                })?;
        let scopes = row
            .scopes
            .iter()
            .map(|scope| parse::<Scope>((TABLE, "scopes"), scope))
            .collect::<Result<BTreeSet<_>, _>>()?;
        Ok(Self {
            id: ApiKeyId::from_uuid(row.id),
            name: row.name,
            secret_hash,
            scopes,
            limits: KeyLimits {
                requests_per_minute: to_u32(
                    (TABLE, "requests_per_minute"),
                    row.requests_per_minute,
                )?,
                max_concurrent: to_u32((TABLE, "max_concurrent"), row.max_concurrent)?,
                daily_page_budget: row
                    .daily_page_budget
                    .map(|budget| to_u32((TABLE, "daily_page_budget"), budget))
                    .transpose()?,
            },
            disabled_at: row.disabled_at.map(jiff_sqlx::Timestamp::to_jiff),
            created_at: row.created_at,
            last_used_at: row.last_used_at.map(jiff_sqlx::Timestamp::to_jiff),
        })
    }
}

impl ApiKeyRepo<'_> {
    /// Stores a new key.
    ///
    /// # Errors
    ///
    /// Fails when the query fails or a limit is out of range.
    pub async fn insert(&self, key: &ApiKey) -> Result<(), StoreError> {
        const TABLE: &str = "api_keys";
        let scopes: Vec<String> = key
            .scopes
            .iter()
            .map(|scope| scope.as_str().to_owned())
            .collect();
        sqlx::query!(
            "INSERT INTO api_keys (id, name, secret_hash, scopes, requests_per_minute,
                                   max_concurrent, daily_page_budget, disabled_at, created_at,
                                   last_used_at)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)",
            key.id.as_uuid(),
            key.name,
            key.secret_hash.as_slice(),
            &scopes,
            to_i32(
                (TABLE, "requests_per_minute"),
                key.limits.requests_per_minute
            )?,
            to_i32((TABLE, "max_concurrent"), key.limits.max_concurrent)?,
            key.limits
                .daily_page_budget
                .map(|budget| to_i32((TABLE, "daily_page_budget"), budget))
                .transpose()?,
            key.disabled_at.map(Timestamp::to_sqlx),
            key.created_at.to_sqlx(),
            key.last_used_at.map(Timestamp::to_sqlx),
        )
        .execute(self.pool)
        .await?;
        Ok(())
    }

    /// The key with this id.
    ///
    /// # Errors
    ///
    /// Fails when the query fails or the row does not parse.
    pub async fn get(&self, id: ApiKeyId) -> Result<Option<ApiKey>, StoreError> {
        sqlx::query_as!(
            ApiKeyRow,
            "SELECT id, name, secret_hash, scopes, requests_per_minute, max_concurrent,
                    daily_page_budget, disabled_at, created_at, last_used_at
             FROM api_keys WHERE id = $1",
            id.as_uuid(),
        )
        .fetch_optional(self.pool)
        .await?
        .map(ApiKey::try_from)
        .transpose()
    }

    /// Every key, oldest first.
    ///
    /// # Errors
    ///
    /// Fails when the query fails or a row does not parse.
    pub async fn list(&self) -> Result<Vec<ApiKey>, StoreError> {
        sqlx::query_as!(
            ApiKeyRow,
            "SELECT id, name, secret_hash, scopes, requests_per_minute, max_concurrent,
                    daily_page_budget, disabled_at, created_at, last_used_at
             FROM api_keys ORDER BY id",
        )
        .fetch_all(self.pool)
        .await?
        .into_iter()
        .map(ApiKey::try_from)
        .collect()
    }

    /// Disables a key at `at`, or enables it again with `None`. Returns
    /// whether the key exists.
    ///
    /// # Errors
    ///
    /// Fails when the query fails.
    pub async fn set_disabled(
        &self,
        id: ApiKeyId,
        at: Option<Timestamp>,
    ) -> Result<bool, StoreError> {
        let done = sqlx::query!(
            "UPDATE api_keys SET disabled_at = $2 WHERE id = $1",
            id.as_uuid(),
            at.map(Timestamp::to_sqlx),
        )
        .execute(self.pool)
        .await?;
        Ok(done.rows_affected() == 1)
    }

    /// Replaces a key's secret hash (rotation). Returns whether the key
    /// exists.
    ///
    /// # Errors
    ///
    /// Fails when the query fails.
    pub async fn set_secret_hash(
        &self,
        id: ApiKeyId,
        secret_hash: &[u8; 32],
    ) -> Result<bool, StoreError> {
        let done = sqlx::query!(
            "UPDATE api_keys SET secret_hash = $2 WHERE id = $1",
            id.as_uuid(),
            secret_hash.as_slice(),
        )
        .execute(self.pool)
        .await?;
        Ok(done.rows_affected() == 1)
    }

    /// Records that the key authenticated a request at `at`.
    ///
    /// # Errors
    ///
    /// Fails when the query fails.
    pub async fn touch(&self, id: ApiKeyId, at: Timestamp) -> Result<(), StoreError> {
        sqlx::query!(
            "UPDATE api_keys SET last_used_at = $2 WHERE id = $1",
            id.as_uuid(),
            at.to_sqlx(),
        )
        .execute(self.pool)
        .await?;
        Ok(())
    }
}

repository!(
    /// Sessions: handles that pin a key's requests to one persona.
    SessionRepo
);

struct SessionRow {
    api_key_id: Uuid,
    id: String,
    persona_id: Uuid,
    created_at: Timestamp,
    last_used_at: Timestamp,
    expires_at: Timestamp,
    domain: Option<String>,
}

impl TryFrom<SessionRow> for Session {
    type Error = StoreError;

    fn try_from(row: SessionRow) -> Result<Self, StoreError> {
        Ok(Self {
            id: parse::<SessionId>(("sessions", "id"), &row.id)?,
            api_key_id: ApiKeyId::from_uuid(row.api_key_id),
            persona_id: PersonaId::from_uuid(row.persona_id),
            created_at: row.created_at,
            last_used_at: row.last_used_at,
            expires_at: row.expires_at,
            domain: row.domain,
        })
    }
}

/// What storing a new session came to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Inserted {
    /// It is stored.
    New,
    /// The key has a session with this id already, and nothing was stored.
    Taken,
    /// The key has as many open sessions as it may have, and nothing was
    /// stored.
    Full {
        /// How many it has.
        open: u64,
    },
}

/// A key's sessions as a new one finds them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OpenSessions {
    /// How many are open. A session that expired, or whose persona was
    /// retired, has ended, whether the sweep removed it or not.
    pub open: u64,
    /// Whether the key has one with the new one's id, ended or not.
    pub taken: bool,
}

/// A persona of the open sessions for one site.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HeldPersona {
    /// The persona.
    pub persona: PersonaId,
    /// How many keys hold it for the site, without the key that has the
    /// most open sessions for the site, on any persona, or the keys that
    /// have as many.
    pub others: u64,
}

impl SessionRepo<'_> {
    /// The sessions of a key at `now`, as a new one under `id` finds them.
    /// Nothing is held: only [`Self::insert`]'s own count decides.
    ///
    /// # Errors
    ///
    /// Fails when the query fails.
    pub async fn of_key(
        &self,
        key: ApiKeyId,
        id: &SessionId,
        now: Timestamp,
    ) -> Result<OpenSessions, StoreError> {
        sessions_of(self.pool, key, id, now).await
    }

    /// Stores a new session of a key that has fewer than `most` open ones
    /// (F264). Counted and stored in one transaction that holds the key's
    /// row, so that sessions of one key opened at once never pass `most`
    /// together. What has ended by the new one's `created_at` is not
    /// counted ([`OpenSessions::open`]).
    ///
    /// # Errors
    ///
    /// Fails when a query fails.
    pub async fn insert(&self, session: &Session, most: u32) -> Result<Inserted, StoreError> {
        let mut transaction = self.pool.begin().await?;
        sqlx::query_scalar!(
            "SELECT id FROM api_keys WHERE id = $1 FOR NO KEY UPDATE",
            session.api_key_id.as_uuid(),
        )
        .fetch_optional(&mut *transaction)
        .await?;
        let OpenSessions { open, taken } = sessions_of(
            &mut *transaction,
            session.api_key_id,
            &session.id,
            session.created_at,
        )
        .await?;
        if taken {
            return Ok(Inserted::Taken);
        }
        if open >= u64::from(most) {
            return Ok(Inserted::Full { open });
        }
        sqlx::query!(
            "INSERT INTO sessions (api_key_id, id, persona_id, created_at, last_used_at, expires_at,
                                   domain)
             VALUES ($1, $2, $3, $4, $5, $6, $7)",
            session.api_key_id.as_uuid(),
            session.id.as_str(),
            session.persona_id.as_uuid(),
            session.created_at.to_sqlx(),
            session.last_used_at.to_sqlx(),
            session.expires_at.to_sqlx(),
            session.domain.as_deref(),
        )
        .execute(&mut *transaction)
        .await?;
        transaction.commit().await?;
        Ok(Inserted::New)
    }

    /// A key's session with this id, expired or not.
    ///
    /// # Errors
    ///
    /// Fails when the query fails or the row does not parse.
    pub async fn get(
        &self,
        api_key_id: ApiKeyId,
        id: &SessionId,
    ) -> Result<Option<Session>, StoreError> {
        sqlx::query_as!(
            SessionRow,
            "SELECT api_key_id, id, persona_id, created_at, last_used_at, expires_at, domain
             FROM sessions WHERE api_key_id = $1 AND id = $2",
            api_key_id.as_uuid(),
            id.as_str(),
        )
        .fetch_optional(self.pool)
        .await?
        .map(Session::try_from)
        .transpose()
    }

    /// Writes back a session's last use and expiry. Returns whether the
    /// session exists: one that was opened under the same id since `session`
    /// ended is another, and is left as it is (F607, F713).
    ///
    /// # Errors
    ///
    /// Fails when the query fails.
    pub async fn touch(&self, session: &Session) -> Result<bool, StoreError> {
        let done = sqlx::query!(
            "UPDATE sessions SET last_used_at = $3, expires_at = $4
             WHERE api_key_id = $1 AND id = $2 AND created_at = $5",
            session.api_key_id.as_uuid(),
            session.id.as_str(),
            session.last_used_at.to_sqlx(),
            session.expires_at.to_sqlx(),
            session.created_at.to_sqlx(),
        )
        .execute(self.pool)
        .await?;
        Ok(done.rows_affected() == 1)
    }

    /// Ends a session. Returns whether it existed.
    ///
    /// # Errors
    ///
    /// Fails when the query fails.
    pub async fn delete(&self, api_key_id: ApiKeyId, id: &SessionId) -> Result<bool, StoreError> {
        let done = sqlx::query!(
            "DELETE FROM sessions WHERE api_key_id = $1 AND id = $2",
            api_key_id.as_uuid(),
            id.as_str(),
        )
        .execute(self.pool)
        .await?;
        Ok(done.rows_affected() == 1)
    }

    /// Removes every session that has expired by `now`. Returns how many.
    ///
    /// # Errors
    ///
    /// Fails when the query fails.
    pub async fn delete_expired(&self, now: Timestamp) -> Result<u64, StoreError> {
        let mut transaction = begin_unbounded(self.pool).await?;
        let done = sqlx::query!("DELETE FROM sessions WHERE expires_at <= $1", now.to_sqlx())
            .execute(&mut *transaction)
            .await?;
        transaction.commit().await?;
        Ok(done.rows_affected())
    }

    /// Ends every session pinned to a persona: the persona was retired, and
    /// a session never moves to another one. Returns how many there were.
    ///
    /// # Errors
    ///
    /// Fails when the query fails.
    pub async fn delete_for_persona(&self, persona_id: PersonaId) -> Result<u64, StoreError> {
        let done = sqlx::query!(
            "DELETE FROM sessions WHERE persona_id = $1",
            persona_id.as_uuid()
        )
        .execute(self.pool)
        .await?;
        Ok(done.rows_affected())
    }

    /// How many sessions are pinned to a persona and have not expired by
    /// `now`: the persona's load from sessions.
    ///
    /// # Errors
    ///
    /// Fails when the query fails.
    pub async fn count_for_persona(
        &self,
        persona_id: PersonaId,
        now: Timestamp,
    ) -> Result<u64, StoreError> {
        let count = sqlx::query_scalar!(
            r#"SELECT count(*) AS "count!" FROM sessions WHERE persona_id = $1 AND expires_at > $2"#,
            persona_id.as_uuid(),
            now.to_sqlx(),
        )
        .fetch_one(self.pool)
        .await?;
        Ok(u64::try_from(count).unwrap_or(0))
    }

    /// The personas of the sessions of any key that were opened for a host
    /// of `site` (the site itself or a host below it) and have not expired
    /// by `now`. None of them may become the site's scout
    /// while anybody else can (spec §14; QA round four's F248), and then
    /// the first of them is the first to: those the fewest keys hold beside
    /// the key with the most such sessions, whose own count for nothing
    /// wherever they are (F264). A session's host that is an IPv6 address
    /// is stored in brackets (`[::1]`) and its site is the bare address
    /// (`::1`): the brackets are not compared (review of #113).
    ///
    /// # Errors
    ///
    /// Fails when the query fails.
    pub async fn personas_for_site(
        &self,
        site: &str,
        now: Timestamp,
    ) -> Result<Vec<HeldPersona>, StoreError> {
        let held = sqlx::query!(
            r#"SELECT persona_id,
                      count(DISTINCT api_key_id) FILTER (WHERE of_key < most) AS "others!"
               FROM (SELECT *, max(of_key) OVER () AS most
                     FROM (SELECT persona_id, api_key_id,
                                  count(*) OVER (PARTITION BY api_key_id) AS of_key
                           FROM sessions
                           WHERE expires_at > $2
                             AND (btrim(domain, '[]') = $1
                                  OR right(domain, length($1) + 1) = '.' || $1)) counted) held
               GROUP BY persona_id
               ORDER BY 2, 1"#,
            site,
            now.to_sqlx(),
        )
        .fetch_all(self.pool)
        .await?;
        Ok(held
            .into_iter()
            .map(|row| HeldPersona {
                persona: PersonaId::from_uuid(row.persona_id),
                others: u64::try_from(row.others).unwrap_or(0),
            })
            .collect())
    }
}

/// [`SessionRepo::of_key`], where `executor` reads.
async fn sessions_of(
    executor: impl sqlx::PgExecutor<'_>,
    key: ApiKeyId,
    id: &SessionId,
    now: Timestamp,
) -> Result<OpenSessions, StoreError> {
    let found = sqlx::query!(
        r#"SELECT count(*) FILTER (WHERE s.expires_at > $3 AND p.state <> 'retired') AS "open!",
                  count(*) FILTER (WHERE s.id = $2) > 0 AS "taken!"
           FROM sessions s JOIN personas p ON p.id = s.persona_id
           WHERE s.api_key_id = $1"#,
        key.as_uuid(),
        id.as_str(),
        now.to_sqlx(),
    )
    .fetch_one(executor)
    .await?;
    Ok(OpenSessions {
        open: u64::try_from(found.open).unwrap_or(0),
        taken: found.taken,
    })
}

repository!(
    /// The audit trail: every admin API call and CLI mutation (spec §19).
    AuditRepo
);

struct AuditRow {
    id: Uuid,
    at: Timestamp,
    actor: String,
    api_key_id: Option<Uuid>,
    action: String,
    target: Option<String>,
    outcome: String,
    details: serde_json::Value,
}

impl TryFrom<AuditRow> for AuditEvent {
    type Error = StoreError;

    fn try_from(row: AuditRow) -> Result<Self, StoreError> {
        const TABLE: &str = "audit_events";
        let actor = match (row.actor.as_str(), row.api_key_id) {
            ("api_key", Some(id)) => AuditActor::ApiKey(ApiKeyId::from_uuid(id)),
            // The key was deleted afterwards; the event stays, attributed to
            // the system rather than to nobody.
            ("api_key", None) | ("system", _) => AuditActor::System,
            ("cli", _) => AuditActor::Cli,
            (other, _) => {
                return Err(StoreError::Corrupt {
                    table: TABLE,
                    column: "actor",
                    reason: format!("unknown actor {other:?}"),
                });
            }
        };
        Ok(Self {
            id: AuditEventId::from_uuid(row.id),
            at: row.at,
            actor,
            action: row.action,
            target: row.target,
            outcome: parse::<AuditOutcome>((TABLE, "outcome"), &row.outcome)?,
            details: row.details,
        })
    }
}

impl AuditRepo<'_> {
    /// Appends an event.
    ///
    /// # Errors
    ///
    /// Fails when the query fails.
    pub async fn insert(&self, event: &AuditEvent) -> Result<(), StoreError> {
        sqlx::query!(
            "INSERT INTO audit_events (id, at, actor, api_key_id, action, target, outcome, details)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8)",
            event.id.as_uuid(),
            event.at.to_sqlx(),
            event.actor.kind(),
            event.actor.api_key_id().map(|id| id.as_uuid()),
            event.action,
            event.target,
            event.outcome.as_str(),
            event.details,
        )
        .execute(self.pool)
        .await?;
        Ok(())
    }

    /// Deletes every event older than `before`, the retention of the trail
    /// (`server.audit_retention_days`, F227), in batches of at most
    /// `batch` rows, each a statement of its own: a trail of millions of
    /// rows (an abused key's refusals) is never one long transaction that
    /// holds the writes of the events being added. Returns how many went.
    ///
    /// # Errors
    ///
    /// Fails when a query fails; what earlier batches deleted stays deleted.
    pub async fn delete_before(&self, before: Timestamp, batch: u32) -> Result<u64, StoreError> {
        let batch = i64::from(batch.max(1));
        let mut deleted = 0;
        loop {
            let done = sqlx::query!(
                "DELETE FROM audit_events WHERE id IN (
                     SELECT id FROM audit_events WHERE at < $1 LIMIT $2
                 )",
                before.to_sqlx(),
                batch,
            )
            .execute(self.pool)
            .await?;
            deleted += done.rows_affected();
            if done.rows_affected() < u64::try_from(batch).unwrap_or(u64::MAX) {
                return Ok(deleted);
            }
        }
    }

    /// A page of events, newest first. Pass the id of the last event of the
    /// previous page as `before` to continue.
    ///
    /// # Errors
    ///
    /// Fails when the query fails or a row does not parse.
    pub async fn list(
        &self,
        before: Option<AuditEventId>,
        limit: u32,
    ) -> Result<Vec<AuditEvent>, StoreError> {
        sqlx::query_as!(
            AuditRow,
            "SELECT id, at, actor, api_key_id, action, target, outcome, details
             FROM audit_events
             WHERE $1::uuid IS NULL OR id < $1
             ORDER BY id DESC
             LIMIT $2",
            before.map(|id| id.as_uuid()),
            page_limit(limit),
        )
        .fetch_all(self.pool)
        .await?
        .into_iter()
        .map(AuditEvent::try_from)
        .collect()
    }
}
