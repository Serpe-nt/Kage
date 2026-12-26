//! The `personas` and `persona_domain_state` tables.

use jiff::{Timestamp, civil};
use jiff_sqlx::ToSqlx as _;
use kage_core::domain::{CoolingReason, DomainBreaker, Persona, PersonaDomainState, PersonaState};
use kage_core::ids::{AttemptId, PersonaId, ProxyId};
use kage_core::outcome::Outcome;
use sqlx::PgConnection;
use uuid::Uuid;

use super::events::modify_breaker;
use super::{begin_booking, repository};
use crate::StoreError;
use crate::convert::{
    from_json, from_json_opt, parse, parse_opt, to_i32, to_json, to_json_opt, to_u32,
};

repository!(
    /// Personas: one long-lived synthetic user per proxy.
    PersonaRepo
);

struct PersonaRow {
    id: Uuid,
    proxy_id: Uuid,
    engine: String,
    claimed_os: String,
    browser_major: i32,
    seed: String,
    fingerprint: serde_json::Value,
    user_agent: String,
    hardware_concurrency: i32,
    wreq_profile: Option<String>,
    country: Option<String>,
    locale: String,
    languages: Vec<String>,
    timezone: String,
    geolocation: Option<serde_json::Value>,
    screen: serde_json::Value,
    tables_version: String,
    profile_dir: String,
    state: String,
    cooling_reason: Option<String>,
    warmup_visits: i32,
    warmed_at: Option<jiff_sqlx::Timestamp>,
    created_at: Timestamp,
    retired_at: Option<jiff_sqlx::Timestamp>,
    retire_reason: Option<String>,
    profile_archived_at: Option<jiff_sqlx::Timestamp>,
    profile_archive: Option<String>,
    profile_deleted_at: Option<jiff_sqlx::Timestamp>,
}

impl TryFrom<PersonaRow> for Persona {
    type Error = StoreError;

    fn try_from(row: PersonaRow) -> Result<Self, StoreError> {
        const TABLE: &str = "personas";
        Ok(Self {
            id: PersonaId::from_uuid(row.id),
            proxy_id: ProxyId::from_uuid(row.proxy_id),
            engine: parse((TABLE, "engine"), &row.engine)?,
            claimed_os: parse((TABLE, "claimed_os"), &row.claimed_os)?,
            browser_major: to_u32((TABLE, "browser_major"), row.browser_major)?,
            seed: parse((TABLE, "seed"), &row.seed)?,
            fingerprint: row.fingerprint,
            user_agent: row.user_agent,
            hardware_concurrency: to_u32(
                (TABLE, "hardware_concurrency"),
                row.hardware_concurrency,
            )?,
            wreq_profile: row.wreq_profile,
            country: parse_opt((TABLE, "country"), row.country.as_deref())?,
            locale: row.locale,
            languages: row.languages,
            timezone: row.timezone,
            geolocation: from_json_opt((TABLE, "geolocation"), row.geolocation)?,
            screen: from_json((TABLE, "screen"), row.screen)?,
            tables_version: row.tables_version,
            profile_dir: row.profile_dir,
            state: parse((TABLE, "state"), &row.state)?,
            cooling_reason: parse_opt((TABLE, "cooling_reason"), row.cooling_reason.as_deref())?,
            warmup_visits: to_u32((TABLE, "warmup_visits"), row.warmup_visits)?,
            warmed_at: row.warmed_at.map(jiff_sqlx::Timestamp::to_jiff),
            created_at: row.created_at,
            retired_at: row.retired_at.map(jiff_sqlx::Timestamp::to_jiff),
            retire_reason: row.retire_reason,
            profile_archived_at: row.profile_archived_at.map(jiff_sqlx::Timestamp::to_jiff),
            profile_archive: row.profile_archive,
            profile_deleted_at: row.profile_deleted_at.map(jiff_sqlx::Timestamp::to_jiff),
        })
    }
}

impl PersonaRepo<'_> {
    /// Stores a new persona.
    ///
    /// # Errors
    ///
    /// [`StoreError::Conflict`] when the proxy already has a persona that
    /// is not retired.
    pub async fn insert(&self, persona: &Persona) -> Result<(), StoreError> {
        const TABLE: &str = "personas";
        sqlx::query!(
            "INSERT INTO personas (id, proxy_id, engine, claimed_os, browser_major, seed,
                                   fingerprint, user_agent, hardware_concurrency, wreq_profile,
                                   country, locale, languages, timezone, geolocation, screen,
                                   tables_version, profile_dir, state, cooling_reason,
                                   warmup_visits, warmed_at, created_at, retired_at,
                                   retire_reason, profile_archived_at, profile_archive,
                                   profile_deleted_at)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17,
                     $18, $19, $20, $21, $22, $23, $24, $25, $26, $27, $28)",
            persona.id.as_uuid(),
            persona.proxy_id.as_uuid(),
            persona.engine.as_str(),
            persona.claimed_os.as_str(),
            to_i32((TABLE, "browser_major"), persona.browser_major)?,
            persona.seed.to_string(),
            persona.fingerprint,
            persona.user_agent,
            to_i32(
                (TABLE, "hardware_concurrency"),
                persona.hardware_concurrency
            )?,
            persona.wreq_profile,
            persona.country.map(|country| country.as_str().to_owned()),
            persona.locale,
            &persona.languages,
            persona.timezone,
            to_json_opt((TABLE, "geolocation"), persona.geolocation.as_ref())?,
            to_json((TABLE, "screen"), &persona.screen)?,
            persona.tables_version,
            persona.profile_dir,
            persona.state.as_str(),
            persona.cooling_reason.map(CoolingReason::as_str),
            to_i32((TABLE, "warmup_visits"), persona.warmup_visits)?,
            persona.warmed_at.map(Timestamp::to_sqlx),
            persona.created_at.to_sqlx(),
            persona.retired_at.map(Timestamp::to_sqlx),
            persona.retire_reason,
            persona.profile_archived_at.map(Timestamp::to_sqlx),
            persona.profile_archive,
            persona.profile_deleted_at.map(Timestamp::to_sqlx),
        )
        .execute(self.pool)
        .await?;
        Ok(())
    }

    /// The persona with this id.
    ///
    /// # Errors
    ///
    /// Fails when the query fails or the row does not parse.
    pub async fn get(&self, id: PersonaId) -> Result<Option<Persona>, StoreError> {
        sqlx::query_as!(
            PersonaRow,
            "SELECT id, proxy_id, engine, claimed_os, browser_major, seed, fingerprint,
                    user_agent, hardware_concurrency, wreq_profile, country, locale, languages,
                    timezone, geolocation, screen, tables_version, profile_dir, state,
                    cooling_reason, warmup_visits, warmed_at, created_at, retired_at,
                    retire_reason, profile_archived_at, profile_archive, profile_deleted_at
             FROM personas WHERE id = $1",
            id.as_uuid(),
        )
        .fetch_optional(self.pool)
        .await?
        .map(Persona::try_from)
        .transpose()
    }

    /// The persona that lives behind this proxy now: the one that is not
    /// retired. A proxy has at most one.
    ///
    /// # Errors
    ///
    /// Fails when the query fails or the row does not parse.
    pub async fn get_by_proxy(&self, proxy_id: ProxyId) -> Result<Option<Persona>, StoreError> {
        sqlx::query_as!(
            PersonaRow,
            "SELECT id, proxy_id, engine, claimed_os, browser_major, seed, fingerprint,
                    user_agent, hardware_concurrency, wreq_profile, country, locale, languages,
                    timezone, geolocation, screen, tables_version, profile_dir, state,
                    cooling_reason, warmup_visits, warmed_at, created_at, retired_at,
                    retire_reason, profile_archived_at, profile_archive, profile_deleted_at
             FROM personas WHERE proxy_id = $1 AND state <> 'retired'",
            proxy_id.as_uuid(),
        )
        .fetch_optional(self.pool)
        .await?
        .map(Persona::try_from)
        .transpose()
    }

    /// The persona of this proxy that was retired last, if it had one.
    ///
    /// # Errors
    ///
    /// Fails when the query fails or the row does not parse.
    pub async fn last_retired_by_proxy(
        &self,
        proxy_id: ProxyId,
    ) -> Result<Option<Persona>, StoreError> {
        sqlx::query_as!(
            PersonaRow,
            "SELECT id, proxy_id, engine, claimed_os, browser_major, seed, fingerprint,
                    user_agent, hardware_concurrency, wreq_profile, country, locale, languages,
                    timezone, geolocation, screen, tables_version, profile_dir, state,
                    cooling_reason, warmup_visits, warmed_at, created_at, retired_at,
                    retire_reason, profile_archived_at, profile_archive, profile_deleted_at
             FROM personas WHERE proxy_id = $1 AND state = 'retired'
             ORDER BY retired_at DESC, id DESC LIMIT 1",
            proxy_id.as_uuid(),
        )
        .fetch_optional(self.pool)
        .await?
        .map(Persona::try_from)
        .transpose()
    }

    /// Every persona, or only those in `state`, oldest first.
    ///
    /// # Errors
    ///
    /// Fails when the query fails or a row does not parse.
    pub async fn list(&self, state: Option<PersonaState>) -> Result<Vec<Persona>, StoreError> {
        sqlx::query_as!(
            PersonaRow,
            "SELECT id, proxy_id, engine, claimed_os, browser_major, seed, fingerprint,
                    user_agent, hardware_concurrency, wreq_profile, country, locale, languages,
                    timezone, geolocation, screen, tables_version, profile_dir, state,
                    cooling_reason, warmup_visits, warmed_at, created_at, retired_at,
                    retire_reason, profile_archived_at, profile_archive, profile_deleted_at
             FROM personas
             WHERE $1::text IS NULL OR state = $1
             ORDER BY id",
            state.map(PersonaState::as_str),
        )
        .fetch_all(self.pool)
        .await?
        .into_iter()
        .map(Persona::try_from)
        .collect()
    }

    /// Every persona that is not retired, oldest first.
    ///
    /// # Errors
    ///
    /// Fails when the query fails or a row does not parse.
    pub async fn list_live(&self) -> Result<Vec<Persona>, StoreError> {
        sqlx::query_as!(
            PersonaRow,
            "SELECT id, proxy_id, engine, claimed_os, browser_major, seed, fingerprint,
                    user_agent, hardware_concurrency, wreq_profile, country, locale, languages,
                    timezone, geolocation, screen, tables_version, profile_dir, state,
                    cooling_reason, warmup_visits, warmed_at, created_at, retired_at,
                    retire_reason, profile_archived_at, profile_archive, profile_deleted_at
             FROM personas
             WHERE state <> 'retired'
             ORDER BY id",
        )
        .fetch_all(self.pool)
        .await?
        .into_iter()
        .map(Persona::try_from)
        .collect()
    }

    /// Whether any persona still has something to end: it is live, or it is
    /// retired and its profile is not deleted yet (F510).
    ///
    /// # Errors
    ///
    /// Fails when the query fails.
    pub async fn any_to_end(&self) -> Result<bool, StoreError> {
        Ok(sqlx::query_scalar!(
            r#"SELECT EXISTS (SELECT 1 FROM personas WHERE profile_deleted_at IS NULL) AS "found!""#,
        )
        .fetch_one(self.pool)
        .await?)
    }

    /// Retired personas whose profile directory is still to be archived:
    /// retired at or before `retired_by`, oldest first.
    ///
    /// # Errors
    ///
    /// Fails when the query fails or a row does not parse.
    pub async fn list_archive_due(
        &self,
        retired_by: Timestamp,
    ) -> Result<Vec<Persona>, StoreError> {
        sqlx::query_as!(
            PersonaRow,
            "SELECT id, proxy_id, engine, claimed_os, browser_major, seed, fingerprint,
                    user_agent, hardware_concurrency, wreq_profile, country, locale, languages,
                    timezone, geolocation, screen, tables_version, profile_dir, state,
                    cooling_reason, warmup_visits, warmed_at, created_at, retired_at,
                    retire_reason, profile_archived_at, profile_archive, profile_deleted_at
             FROM personas
             WHERE state = 'retired' AND profile_archived_at IS NULL AND retired_at <= $1
             ORDER BY id",
            retired_by.to_sqlx(),
        )
        .fetch_all(self.pool)
        .await?
        .into_iter()
        .map(Persona::try_from)
        .collect()
    }

    /// Retired personas whose archive is still to be deleted: archived at or
    /// before `archived_by`, oldest first.
    ///
    /// # Errors
    ///
    /// Fails when the query fails or a row does not parse.
    pub async fn list_delete_due(
        &self,
        archived_by: Timestamp,
    ) -> Result<Vec<Persona>, StoreError> {
        sqlx::query_as!(
            PersonaRow,
            "SELECT id, proxy_id, engine, claimed_os, browser_major, seed, fingerprint,
                    user_agent, hardware_concurrency, wreq_profile, country, locale, languages,
                    timezone, geolocation, screen, tables_version, profile_dir, state,
                    cooling_reason, warmup_visits, warmed_at, created_at, retired_at,
                    retire_reason, profile_archived_at, profile_archive, profile_deleted_at
             FROM personas
             WHERE profile_archived_at IS NOT NULL AND profile_deleted_at IS NULL
               AND profile_archived_at <= $1
             ORDER BY id",
            archived_by.to_sqlx(),
        )
        .fetch_all(self.pool)
        .await?
        .into_iter()
        .map(Persona::try_from)
        .collect()
    }

    /// Reads one persona, lets `change` alter it, and writes it back, all
    /// in one transaction that holds the row lock. Concurrent callers, in
    /// this process or another (the CLI next to the server), therefore
    /// apply their changes one after the other, each to what the one before
    /// left.
    ///
    /// What can change: the state and its reason, what follows the geo
    /// record of the address (country, locale, languages, time zone,
    /// position), what an engine upgrade moves (browser major, wreq
    /// profile, user agent), the warm-up counters, and the retirement and
    /// archive marks. The identity (engine, system, seed, fingerprint,
    /// screen, profile directory) is written once and never again here; an
    /// engine upgrade moves the fingerprint's browser version with
    /// [`Self::upgrade_browser`] alone.
    ///
    /// Returns `None` when the persona does not exist; `change` is not
    /// called then.
    ///
    /// # Errors
    ///
    /// Fails when a query fails or the row does not parse; nothing is
    /// written in that case.
    pub async fn modify<T>(
        &self,
        id: PersonaId,
        change: impl FnOnce(&mut Persona) -> T,
    ) -> Result<Option<T>, StoreError> {
        let mut transaction = self.pool.begin().await?;
        let Some(mut persona) = lock_row(&mut transaction, id).await? else {
            return Ok(None);
        };
        let result = change(&mut persona);
        write(&mut transaction, &persona).await?;
        transaction.commit().await?;
        Ok(Some(result))
    }
}

/// What an engine upgrade moves of a persona (spec §6.2): the fingerprint
/// document as the engine's sidecar moved it to the new browser major, and
/// the columns that follow the major.
#[derive(Debug, Clone, PartialEq)]
pub struct BrowserUpgrade {
    /// The moved document, exactly as the sidecar answered it.
    pub fingerprint: serde_json::Value,
    /// The browser major it belongs to.
    pub browser_major: u32,
    /// The `User-Agent` of the moved document.
    pub user_agent: String,
    /// The wreq-util profile of the new major; `None` keeps the persona
    /// browser-only.
    pub wreq_profile: Option<String>,
}

/// A persona after [`PersonaRepo::upgrade_browser`].
#[derive(Debug, Clone, PartialEq)]
pub struct Upgraded {
    /// The persona as it is stored now.
    pub persona: Persona,
    /// Whether this call moved it: `false` when it was no longer of the
    /// major it was to be moved from.
    pub moved: bool,
}

impl PersonaRepo<'_> {
    /// Moves a persona to the browser major its engine runs, in one
    /// transaction under the row lock: the only write of a fingerprint after
    /// generation, and nothing else of the identity moves.
    ///
    /// The move is made only while the persona is still of `from_major`: a
    /// persona another process moved first is returned as it is stored,
    /// with [`Upgraded::moved`] false. Returns `None` when the persona does
    /// not exist.
    ///
    /// # Errors
    ///
    /// Fails when a query fails or the row does not parse; nothing is
    /// written in that case.
    pub async fn upgrade_browser(
        &self,
        id: PersonaId,
        from_major: u32,
        upgrade: &BrowserUpgrade,
    ) -> Result<Option<Upgraded>, StoreError> {
        const TABLE: &str = "personas";
        let mut transaction = self.pool.begin().await?;
        let Some(mut persona) = lock_row(&mut transaction, id).await? else {
            return Ok(None);
        };
        let moved = persona.browser_major == from_major;
        if moved {
            sqlx::query!(
                "UPDATE personas
                 SET fingerprint = $2, browser_major = $3, user_agent = $4, wreq_profile = $5
                 WHERE id = $1",
                id.as_uuid(),
                upgrade.fingerprint,
                to_i32((TABLE, "browser_major"), upgrade.browser_major)?,
                upgrade.user_agent,
                upgrade.wreq_profile,
            )
            .execute(&mut *transaction)
            .await?;
            persona.fingerprint = upgrade.fingerprint.clone();
            persona.browser_major = upgrade.browser_major;
            persona.user_agent.clone_from(&upgrade.user_agent);
            persona.wreq_profile.clone_from(&upgrade.wreq_profile);
        }
        transaction.commit().await?;
        Ok(Some(Upgraded { persona, moved }))
    }
}

/// Reads a persona and locks its row until the transaction ends.
async fn lock_row(
    connection: &mut PgConnection,
    id: PersonaId,
) -> Result<Option<Persona>, StoreError> {
    sqlx::query_as!(
        PersonaRow,
        "SELECT id, proxy_id, engine, claimed_os, browser_major, seed, fingerprint, user_agent,
                hardware_concurrency, wreq_profile, country, locale, languages, timezone,
                geolocation, screen, tables_version, profile_dir, state, cooling_reason,
                warmup_visits, warmed_at, created_at, retired_at, retire_reason,
                profile_archived_at, profile_archive, profile_deleted_at
         FROM personas WHERE id = $1 FOR UPDATE",
        id.as_uuid(),
    )
    .fetch_optional(connection)
    .await?
    .map(Persona::try_from)
    .transpose()
}

/// Writes every column of a persona that may change during its life.
async fn write(connection: &mut PgConnection, persona: &Persona) -> Result<(), StoreError> {
    const TABLE: &str = "personas";
    sqlx::query!(
        "UPDATE personas
         SET browser_major = $2, user_agent = $3, wreq_profile = $4, country = $5, locale = $6,
             languages = $7, timezone = $8, geolocation = $9, state = $10, cooling_reason = $11,
             warmup_visits = $12, warmed_at = $13, retired_at = $14, retire_reason = $15,
             profile_archived_at = $16, profile_archive = $17, profile_deleted_at = $18
         WHERE id = $1",
        persona.id.as_uuid(),
        to_i32((TABLE, "browser_major"), persona.browser_major)?,
        persona.user_agent,
        persona.wreq_profile,
        persona.country.map(|country| country.as_str().to_owned()),
        persona.locale,
        &persona.languages,
        persona.timezone,
        to_json_opt((TABLE, "geolocation"), persona.geolocation.as_ref())?,
        persona.state.as_str(),
        persona.cooling_reason.map(CoolingReason::as_str),
        to_i32((TABLE, "warmup_visits"), persona.warmup_visits)?,
        persona.warmed_at.map(Timestamp::to_sqlx),
        persona.retired_at.map(Timestamp::to_sqlx),
        persona.retire_reason,
        persona.profile_archived_at.map(Timestamp::to_sqlx),
        persona.profile_archive,
        persona.profile_deleted_at.map(Timestamp::to_sqlx),
    )
    .execute(connection)
    .await?;
    Ok(())
}

repository!(
    /// What each persona has done on each domain: cooldowns and counters.
    PersonaDomainStateRepo
);

struct DomainStateRow {
    persona_id: Uuid,
    domain: String,
    cooldown_until: Option<jiff_sqlx::Timestamp>,
    requests_today: i32,
    counter_day: Option<jiff_sqlx::Date>,
    last_request_at: Option<jiff_sqlx::Timestamp>,
    last_outcome: Option<String>,
    block_count_24h: i32,
    block_window_started_at: Option<jiff_sqlx::Timestamp>,
    led_by: Vec<Uuid>,
}

impl TryFrom<DomainStateRow> for PersonaDomainState {
    type Error = StoreError;

    fn try_from(row: DomainStateRow) -> Result<Self, StoreError> {
        const TABLE: &str = "persona_domain_state";
        Ok(Self {
            persona_id: PersonaId::from_uuid(row.persona_id),
            domain: row.domain,
            cooldown_until: row.cooldown_until.map(jiff_sqlx::Timestamp::to_jiff),
            requests_today: to_u32((TABLE, "requests_today"), row.requests_today)?,
            counter_day: row.counter_day.map(jiff_sqlx::Date::to_jiff),
            last_request_at: row.last_request_at.map(jiff_sqlx::Timestamp::to_jiff),
            last_outcome: parse_opt::<Outcome>(
                (TABLE, "last_outcome"),
                row.last_outcome.as_deref(),
            )?,
            block_count_24h: to_u32((TABLE, "block_count_24h"), row.block_count_24h)?,
            block_window_started_at: row
                .block_window_started_at
                .map(jiff_sqlx::Timestamp::to_jiff),
            led_by: row.led_by.into_iter().map(AttemptId::from_uuid).collect(),
        })
    }
}

impl PersonaDomainStateRepo<'_> {
    /// The state of one persona on one domain; `None` when it has never
    /// visited.
    ///
    /// # Errors
    ///
    /// Fails when the query fails or the row does not parse.
    pub async fn get(
        &self,
        persona_id: PersonaId,
        domain: &str,
    ) -> Result<Option<PersonaDomainState>, StoreError> {
        sqlx::query_as!(
            DomainStateRow,
            "SELECT persona_id, domain, cooldown_until, requests_today, counter_day,
                    last_request_at, last_outcome, block_count_24h, block_window_started_at,
                    led_by
             FROM persona_domain_state WHERE persona_id = $1 AND domain = $2",
            persona_id.as_uuid(),
            domain,
        )
        .fetch_optional(self.pool)
        .await?
        .map(PersonaDomainState::try_from)
        .transpose()
    }

    /// The state of every persona that has visited a domain.
    ///
    /// # Errors
    ///
    /// Fails when the query fails or a row does not parse.
    pub async fn list_for_domain(
        &self,
        domain: &str,
    ) -> Result<Vec<PersonaDomainState>, StoreError> {
        sqlx::query_as!(
            DomainStateRow,
            "SELECT persona_id, domain, cooldown_until, requests_today, counter_day,
                    last_request_at, last_outcome, block_count_24h, block_window_started_at,
                    led_by
             FROM persona_domain_state WHERE domain = $1 ORDER BY persona_id",
            domain,
        )
        .fetch_all(self.pool)
        .await?
        .into_iter()
        .map(PersonaDomainState::try_from)
        .collect()
    }

    /// Every domain one persona has visited, by domain.
    ///
    /// # Errors
    ///
    /// Fails when the query fails or a row does not parse.
    pub async fn list_for_persona(
        &self,
        persona_id: PersonaId,
    ) -> Result<Vec<PersonaDomainState>, StoreError> {
        sqlx::query_as!(
            DomainStateRow,
            "SELECT persona_id, domain, cooldown_until, requests_today, counter_day,
                    last_request_at, last_outcome, block_count_24h, block_window_started_at,
                    led_by
             FROM persona_domain_state WHERE persona_id = $1 ORDER BY domain",
            persona_id.as_uuid(),
        )
        .fetch_all(self.pool)
        .await?
        .into_iter()
        .map(PersonaDomainState::try_from)
        .collect()
    }

    /// Stores the state, replacing what was there for this persona and
    /// domain.
    ///
    /// Two writers that both read, change and `upsert` can overwrite each
    /// other; use [`PersonaDomainStateRepo::modify`] for a change that
    /// depends on what is stored, such as counting a request.
    ///
    /// # Errors
    ///
    /// Fails when the query fails or a counter is out of range.
    pub async fn upsert(&self, state: &PersonaDomainState) -> Result<(), StoreError> {
        let mut connection = self.pool.acquire().await?;
        write_state(&mut connection, state).await
    }

    /// Reads the state of one persona on one domain (a fresh one when it
    /// has never visited), lets `change` alter it, and writes it back, in
    /// one transaction that holds the row lock: two requests counted at
    /// the same moment are both counted.
    ///
    /// # Errors
    ///
    /// Fails when a query fails, the row does not parse or a counter is out
    /// of range (a database error when the persona does not exist); nothing
    /// is written in that case.
    pub async fn modify<T>(
        &self,
        persona_id: PersonaId,
        domain: &str,
        change: impl FnOnce(&mut PersonaDomainState) -> T,
    ) -> Result<T, StoreError> {
        let mut transaction = self.pool.begin().await?;
        let changed = modify_state(&mut transaction, persona_id, domain, change).await?;
        transaction.commit().await?;
        Ok(changed)
    }

    /// As [`Self::modify`], and in the same transaction as
    /// [`BreakerRepo::modify`](super::BreakerRepo::modify) the breaker of the
    /// domain: a change of the breaker that fails leaves the persona's state
    /// as it was (F460).
    ///
    /// # Errors
    ///
    /// As both; nothing is written in that case.
    pub async fn modify_with_breaker<T, B>(
        &self,
        persona_id: PersonaId,
        domain: &str,
        now: Timestamp,
        change: impl FnOnce(&mut PersonaDomainState) -> T,
        breaker: impl FnOnce(&mut DomainBreaker) -> B,
    ) -> Result<(T, B), StoreError> {
        let mut transaction = self.pool.begin().await?;
        let changed = modify_state(&mut transaction, persona_id, domain, change).await?;
        let told = modify_breaker(&mut transaction, domain, now, breaker).await?;
        transaction.commit().await?;
        Ok((changed, told))
    }

    /// As [`Self::modify`], for what an attempt said of the persona: the
    /// write waits as those of an answer do.
    ///
    /// # Errors
    ///
    /// As [`Self::modify`].
    pub async fn settle<T>(
        &self,
        persona_id: PersonaId,
        domain: &str,
        change: impl FnOnce(&mut PersonaDomainState) -> T,
    ) -> Result<T, StoreError> {
        let mut write = begin_booking(self.places).await?;
        let changed = modify_state(&mut write, persona_id, domain, change).await?;
        write.commit().await?;
        Ok(changed)
    }
}

async fn modify_state<T>(
    connection: &mut PgConnection,
    persona_id: PersonaId,
    domain: &str,
    change: impl FnOnce(&mut PersonaDomainState) -> T,
) -> Result<T, StoreError> {
    // The row must exist before it can be locked.
    sqlx::query!(
        "INSERT INTO persona_domain_state (persona_id, domain) VALUES ($1, $2)
             ON CONFLICT (persona_id, domain) DO NOTHING",
        persona_id.as_uuid(),
        domain,
    )
    .execute(&mut *connection)
    .await?;
    let mut state: PersonaDomainState = sqlx::query_as!(
        DomainStateRow,
        "SELECT persona_id, domain, cooldown_until, requests_today, counter_day,
                    last_request_at, last_outcome, block_count_24h, block_window_started_at,
                    led_by
             FROM persona_domain_state WHERE persona_id = $1 AND domain = $2 FOR UPDATE",
        persona_id.as_uuid(),
        domain,
    )
    .fetch_one(&mut *connection)
    .await?
    .try_into()?;
    let result = change(&mut state);
    write_state(connection, &state).await?;
    Ok(result)
}

async fn write_state(
    connection: &mut PgConnection,
    state: &PersonaDomainState,
) -> Result<(), StoreError> {
    const TABLE: &str = "persona_domain_state";
    sqlx::query!(
        "INSERT INTO persona_domain_state (persona_id, domain, cooldown_until, requests_today,
                                           counter_day, last_request_at, last_outcome,
                                           block_count_24h, block_window_started_at, led_by)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)
         ON CONFLICT (persona_id, domain) DO UPDATE
         SET cooldown_until = EXCLUDED.cooldown_until,
             requests_today = EXCLUDED.requests_today,
             counter_day = EXCLUDED.counter_day,
             last_request_at = EXCLUDED.last_request_at,
             last_outcome = EXCLUDED.last_outcome,
             block_count_24h = EXCLUDED.block_count_24h,
             block_window_started_at = EXCLUDED.block_window_started_at,
             led_by = EXCLUDED.led_by",
        state.persona_id.as_uuid(),
        state.domain,
        state.cooldown_until.map(Timestamp::to_sqlx),
        to_i32((TABLE, "requests_today"), state.requests_today)?,
        state.counter_day.map(civil::Date::to_sqlx),
        state.last_request_at.map(Timestamp::to_sqlx),
        state.last_outcome.map(Outcome::as_str),
        to_i32((TABLE, "block_count_24h"), state.block_count_24h)?,
        state.block_window_started_at.map(Timestamp::to_sqlx),
        &state
            .led_by
            .iter()
            .map(AttemptId::as_uuid)
            .collect::<Vec<_>>(),
    )
    .execute(connection)
    .await?;
    Ok(())
}
